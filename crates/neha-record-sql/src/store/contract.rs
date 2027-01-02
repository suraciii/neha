//! Backend-neutral storage contracts.
//!
//! Each backend supplies one fixture. The test bodies below use only the public
//! store handles and domain types, so a second backend reuses every case.

use std::collections::BTreeSet;
use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunOrigin, RunStatus};
use neha::seq::Seq;
use neha::surface::{LibraryPinKey, LibraryPinKind, ThinkingLevel};
use neha::time::Timestamp;
use neha::usage::Usage;
use neha_record::projection::{ProjectionTrust, RunScope};
use neha_record::state::State;
use serde_json::json;
use tempfile::TempDir;

use crate::store::archive::{ARCHIVE_RESUME_MICROS, WorkspaceArchiveRow, WorkspaceArchiveState};
use crate::store::background::{
    BackgroundProcessListQuery, BackgroundProcessRow, BackgroundProcessStatus,
};
use crate::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};
use crate::store::read::{
    AutomationBaselineRequest, BotReplyQuery, ConversationUserRunsQuery, HandoffBudgetRequest,
    HistoryAuthor, HistoryRequest, HistorySearchRequest, HistoryWindowRequest,
    PushNotificationRequest, RunListQuery, SubagentQuery, WakeupHydrationRequest,
};
use crate::store::{
    AppendRequest, ContinuationWrite, DigestWatermark, InboundClaim, MemberQuotaWrite, P2pPeer,
    P2pPeerKind, QuotaPolicyWrite, ReasoningRow, ReasoningWrite, RecordBackend, RoutingIds,
    RunMetadataWrite, SecretWrite, Store, StoreError, StoredChannelConnection,
    StoredPushSubscription, VaultValueWrite,
};
use neha_record::state::cold_read::ColdReadRequest;
use neha_record::store::MAX_LIBRARY_PINS_PER_SCOPE;

#[cfg(feature = "postgres")]
mod postgres_fixture;
mod sqlite_fixture;

pub(super) struct ContractStores {
    pub(super) store: Arc<Store>,
    _directory: TempDir,
    rebuild: RebuildMode,
}

/// The offline seq0 projection rebuild path a contract fixture supports. Both
/// backends retire runtime rebuild; fixtures use the explicit offline helper as
/// the parity oracle.
enum RebuildMode {
    SqliteOffline,
    #[cfg(feature = "postgres")]
    PostgresOffline {
        pool: sqlx::PgPool,
        space_id: Id,
    },
}

impl ContractStores {
    /// Rebuilds every projection table from seq0 through the fixture's
    /// supported path and returns the replayed state and cursor.
    pub(super) async fn rebuild_projections(&self) -> (State, Seq) {
        match &self.rebuild {
            RebuildMode::SqliteOffline => {
                let path = self
                    .store
                    .database_file()
                    .expect("SQLite record path")
                    .to_path_buf();
                let options = sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(path)
                    .busy_timeout(std::time::Duration::from_secs(5));
                let mut connection =
                    <sqlx::SqliteConnection as sqlx::Connection>::connect_with(&options)
                        .await
                        .unwrap();
                let mut tx = sqlx::Connection::begin(&mut connection).await.unwrap();
                let rebuilt = crate::store::projection_metadata::rebuild_projections_in_tx(
                    &mut crate::db::DbExec::Sqlite(&mut tx),
                )
                .await
                .unwrap();
                tx.commit().await.unwrap();
                rebuilt
            }
            #[cfg(feature = "postgres")]
            RebuildMode::PostgresOffline { pool, space_id } => {
                let mut tx = crate::db::ScopedPgTx::begin_space_tx(pool, *space_id)
                    .await
                    .unwrap();
                let rebuilt =
                    crate::store::projection_metadata::rebuild_projections_in_tx(&mut tx.exec())
                        .await
                        .unwrap();
                tx.commit().await.unwrap();
                rebuilt
            }
        }
    }
}

/// Runs `backfill_memory_tombstones` inside a transaction on the fixture's
/// backend, matching the schema-76 upgrade/contract path on both SQLite and
/// PostgreSQL.
async fn run_backfill_memory_tombstones(fixture: &ContractStores) {
    match &fixture.rebuild {
        RebuildMode::SqliteOffline => {
            let path = fixture
                .store
                .database_file()
                .expect("SQLite record path")
                .to_path_buf();
            let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path);
            let mut connection =
                <sqlx::SqliteConnection as sqlx::Connection>::connect_with(&options)
                    .await
                    .unwrap();
            let mut tx = sqlx::Connection::begin(&mut connection).await.unwrap();
            crate::projection::backfill_memory_tombstones(&mut crate::db::DbExec::Sqlite(&mut tx))
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        #[cfg(feature = "postgres")]
        RebuildMode::PostgresOffline { pool, space_id } => {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(pool, *space_id)
                .await
                .unwrap();
            crate::projection::backfill_memory_tombstones(&mut tx.exec())
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    }
}

/// Reads the canonical Question answer-context columns directly from the
/// projection table for one contract backend.
async fn question_answer_context(
    fixture: &ContractStores,
    question: Id,
) -> (Option<i64>, Option<String>) {
    match &fixture.rebuild {
        RebuildMode::SqliteOffline => {
            let path = fixture
                .store
                .database_file()
                .expect("SQLite record path")
                .to_path_buf();
            let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path);
            let mut connection =
                <sqlx::SqliteConnection as sqlx::Connection>::connect_with(&options)
                    .await
                    .unwrap();
            sqlx::query_as::<_, (Option<i64>, Option<String>)>(
                "SELECT answer_app_context_seq, answer_app_context_json \
                 FROM questions WHERE question_id = ?",
            )
            .bind(question.to_string())
            .fetch_one(&mut connection)
            .await
            .unwrap()
        }
        #[cfg(feature = "postgres")]
        RebuildMode::PostgresOffline { pool, space_id } => {
            let mut tx = crate::db::ScopedPgTx::begin_space_tx(pool, *space_id)
                .await
                .unwrap();
            let row = {
                let mut exec = tx.exec();
                let mut query = exec.sql();
                query
                    .push(
                        "SELECT answer_app_context_seq, answer_app_context_json \
                         FROM questions WHERE question_id = ",
                    )
                    .bind(question);
                exec.fetch_optional(query).await.unwrap().unwrap()
            };
            (
                row.get_opt_i64("answer_app_context_seq").unwrap(),
                row.get_opt_str("answer_app_context_json").unwrap(),
            )
        }
    }
}

pub(super) trait ContractFixture {
    /// Whether this fixture runs on PostgreSQL.
    const POSTGRES: bool = false;

    async fn open() -> ContractStores;

    /// Opens two distinct Spaces on the same backend (and same PostgreSQL
    /// schema/pool) to verify cross-Space isolation and RLS.
    async fn open_pair() -> (ContractStores, ContractStores);

    /// Returns why this backend cannot run in the current environment.
    fn skip_reason() -> Option<&'static str> {
        None
    }
}

fn event() -> EventDraft {
    let user = Id::new();
    EventDraft::new(
        EventKind::UserJoined,
        Author::User(user),
        json!({"display_name": "Ada", "is_admin": true}),
    )
}

fn reasoning_row(text: Option<&str>) -> ReasoningRow {
    let text = text.map(str::to_owned);
    ReasoningRow {
        text_bytes: text.as_ref().map_or(0, |text| text.len() as u64),
        text,
        preview: "A preview".to_owned(),
        omitted_bytes: 0,
        redacted: false,
    }
}

fn run_started(run: Id, user: Id) -> EventDraft {
    EventDraft::new(
        EventKind::RunStarted,
        Author::Bot(Id::new()),
        json!({
            "run": run,
            "chat": Id::new(),
            "bot": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
        }),
    )
    .acting(user)
}

fn run_finished(run: Id, user: Id) -> EventDraft {
    EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(Id::new()),
        json!({"run": run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
    )
    .acting(user)
}

async fn command_idempotency_and_fingerprint_conflicts<F: ContractFixture>() {
    let fixture = F::open().await;
    let command = Id::new();
    let first = fixture
        .store
        .append(
            AppendRequest::new(command, "command:v1", vec![event()])
                .with_result(json!({"ok": true})),
        )
        .await
        .unwrap();
    assert!(!first.existing);
    let before = fixture.store.last_seq().await.unwrap();

    let repeated = fixture
        .store
        .append(
            AppendRequest::new(command, "command:v1", vec![event()])
                .with_result(json!({"ok": true})),
        )
        .await
        .unwrap();
    assert!(repeated.existing);
    assert!(repeated.events.is_empty());
    assert_eq!(repeated.last_seq, first.last_seq);
    assert_eq!(repeated.result, first.result);
    assert_eq!(fixture.store.last_seq().await.unwrap(), before);

    let conflict = fixture
        .store
        .append(AppendRequest::new(command, "command:v2", vec![event()]))
        .await
        .unwrap_err();
    assert!(matches!(conflict, StoreError::IdempotencyConflict(id) if id == command));
    assert_eq!(fixture.store.last_seq().await.unwrap(), before);
}

async fn total_file_bytes_deduplicates_and_isolates_spaces<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    assert_eq!(first.store.total_file_bytes().await.unwrap(), 0);
    assert_eq!(second.store.total_file_bytes().await.unwrap(), 0);

    let first_owner = Id::new();
    let first_chat = Id::new();
    append_keyset_scope(
        &first,
        first_owner,
        Id::new(),
        Id::new(),
        first_chat,
        Id::new(),
    )
    .await;
    let second_owner = Id::new();
    let second_chat = Id::new();
    append_keyset_scope(
        &second,
        second_owner,
        Id::new(),
        Id::new(),
        second_chat,
        Id::new(),
    )
    .await;

    let shared = "a".repeat(64);
    let first_only = "b".repeat(64);
    let second_only = "c".repeat(64);
    for (fixture, owner, chat, sha, size) in [
        (&first, first_owner, first_chat, &shared, 10),
        (&first, first_owner, first_chat, &shared, 12),
        (&first, first_owner, first_chat, &first_only, 7),
        (&second, second_owner, second_chat, &shared, 100),
        (&second, second_owner, second_chat, &second_only, 5),
    ] {
        fixture
            .store
            .append(AppendRequest::new(
                Id::new(),
                "total-file-bytes",
                vec![EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": Id::new(),
                        "chat": chat,
                        "name": "notes.txt",
                        "media_type": "text/plain",
                        "size": size,
                        "sha256": sha,
                    }),
                )],
            ))
            .await
            .unwrap();
    }

    first.rebuild_projections().await;
    second.rebuild_projections().await;
    assert_eq!(
        first.store.total_file_bytes().await.unwrap(),
        19,
        "one SHA-256 counts once at MAX(size), plus the other digest"
    );
    assert_eq!(
        second.store.total_file_bytes().await.unwrap(),
        105,
        "the other Space's digest never enters this Space's total"
    );

    first
        .store
        .append(AppendRequest::new(
            Id::new(),
            "total-file-bytes:duplicate",
            vec![EventDraft::new(
                EventKind::FileAdded,
                Author::User(first_owner),
                json!({
                    "file": Id::new(),
                    "chat": first_chat,
                    "name": "duplicate.txt",
                    "media_type": "text/plain",
                    "size": 7,
                    "sha256": first_only,
                }),
            )],
        ))
        .await
        .unwrap();
    first.rebuild_projections().await;
    assert_eq!(first.store.total_file_bytes().await.unwrap(), 19);
}

async fn claimed_commands_settle_once<F: ContractFixture>() {
    let fixture = F::open().await;
    let command = Id::new();
    let actor = Id::new();
    assert!(
        fixture
            .store
            .claim_command(command, "effect:v1", actor)
            .await
            .unwrap()
            .is_none()
    );
    let pending = fixture
        .store
        .claim_command(command, "effect:v1", actor)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.fingerprint, "effect:v1");
    assert_eq!(pending.actor_id, Some(actor));
    assert!(pending.result.is_none());
    assert!(matches!(
        fixture
            .store
            .claim_command(command, "effect:v2", actor)
            .await,
        Err(StoreError::IdempotencyConflict(id)) if id == command
    ));

    fixture
        .store
        .settle_command(command, json!({"done": true}))
        .await
        .unwrap();
    fixture
        .store
        .settle_command(command, json!({"done": true}))
        .await
        .unwrap();
    let settled = fixture.store.command(command).await.unwrap().unwrap();
    assert_eq!(settled.result, Some(json!({"done": true})));
    assert_eq!(
        settled.actor_id,
        Some(actor),
        "settle keeps the claimed actor"
    );

    // A recorded result names its actor: the same actor replays cleanly, while
    // another caller is refused before fingerprint comparison and neither
    // replaces the result nor moves the actor.
    let recorded = Id::new();
    let other_actor = Id::new();
    fixture
        .store
        .record_command_result(recorded, "effect:recorded", actor, json!({"ok": true}))
        .await
        .unwrap();
    fixture
        .store
        .record_command_result(recorded, "effect:recorded", actor, json!({"ok": "retry"}))
        .await
        .unwrap();
    assert!(matches!(
        fixture
            .store
            .record_command_result(
                recorded,
                "effect:recorded",
                other_actor,
                json!({"ok": "later"}),
            )
            .await,
        Err(StoreError::CommandActorMismatch(id)) if id == recorded
    ));
    assert!(matches!(
        fixture
            .store
            .record_command_result(
                recorded,
                "effect:wrong-fp",
                other_actor,
                json!({"ok": "later"}),
            )
            .await,
        Err(StoreError::CommandActorMismatch(id)) if id == recorded
    ));
    assert!(matches!(
        fixture
            .store
            .claim_command(command, "effect:wrong-fp", other_actor)
            .await,
        Err(StoreError::CommandActorMismatch(id)) if id == command
    ));
    let row = fixture.store.command(recorded).await.unwrap().unwrap();
    assert_eq!(row.actor_id, Some(actor));
    assert_eq!(row.result, Some(json!({"ok": true})));
}

async fn restart_recovery_boot_count_dedupes_boots_and_window<F: ContractFixture>() {
    let fixture = F::open().await;
    let base = Timestamp::from_microseconds(2_000_000_000_000_000).unwrap();
    let boot_a = Id::new();
    let boot_b = Id::new();
    let boot_c = Id::new();
    for (boot, offset_seconds) in [(boot_a, 0_i64), (boot_a, 1), (boot_b, 2), (boot_c, 3)] {
        let at = Timestamp::from_microseconds(base.as_microseconds() + offset_seconds * 1_000_000)
            .unwrap();
        fixture
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("recover.restart:{boot}:{}:{}", Id::new(), Id::new()),
                    vec![event()],
                )
                .with_at(at),
            )
            .await
            .unwrap();
    }
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "recover.step:ignored:command", vec![event()])
                .with_at(Timestamp::from_microseconds(base.as_microseconds() + 4_000_000).unwrap()),
        )
        .await
        .unwrap();
    let reader = fixture.store.reader();
    let since = |seconds: i64| {
        Timestamp::from_microseconds(base.as_microseconds() + seconds * 1_000_000).unwrap()
    };
    assert_eq!(
        reader
            .recent_restart_recovery_boot_count(since(-1))
            .await
            .unwrap(),
        3,
        "three distinct boots count once each"
    );
    assert_eq!(
        reader
            .recent_restart_recovery_boot_count(since(0))
            .await
            .unwrap(),
        3
    );
    assert_eq!(
        reader
            .recent_restart_recovery_boot_count(since(2))
            .await
            .unwrap(),
        2,
        "older commands fall out of the window"
    );
    assert_eq!(
        reader
            .recent_restart_recovery_boot_count(since(3))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        reader
            .recent_restart_recovery_boot_count(since(4))
            .await
            .unwrap(),
        0
    );
}

async fn append_thread_identity(
    fixture: &ContractStores,
    owner: Id,
    computer: Id,
    bot: Id,
    chat: Id,
    at: Timestamp,
) {
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                format!("contract:thread-identity:{bot}"),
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
                ],
            )
            .with_at(at),
        )
        .await
        .unwrap();
}

async fn append_thread_group(
    fixture: &ContractStores,
    owner: Id,
    bot: Id,
    group: Id,
    root: Id,
    other_root: Id,
    at: Timestamp,
) {
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                format!("contract:thread-group:{group}"),
                vec![
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Ops"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupGrantSet,
                        Author::User(owner),
                        json!({
                            "group": group,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root, "chat": group, "text": "root"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": other_root, "chat": group, "text": "other root"}),
                    ),
                ],
            )
            .with_at(at),
        )
        .await
        .unwrap();
}

#[allow(clippy::too_many_arguments)]
async fn append_thread_run(
    fixture: &ContractStores,
    owner: Id,
    bot: Id,
    chat: Id,
    message: Id,
    run: Id,
    at: Timestamp,
    subagent: Option<(Id, Id)>,
) -> Seq {
    let command = Id::new();
    let mut queued = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": command,
        "message": message,
    });
    let mut started = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": command,
        "message": message,
    });
    if let Some((subagent, parent)) = subagent {
        queued["origin"] = json!("subagent");
        queued["subagent"] = json!(subagent);
        queued["subagent_title"] = json!("Helper");
        queued["subagent_parent"] = json!(parent);
        queued["input"] = json!("check");
        started["subagent"] = json!(subagent);
    }
    let appended = fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                format!("contract:thread-run:start:{run}"),
                vec![
                    EventDraft::new(EventKind::RunQueued, Author::Bot(bot), queued).acting(owner),
                    EventDraft::new(EventKind::RunStarted, Author::Bot(bot), started).acting(owner),
                ],
            )
            .with_at(at),
        )
        .await
        .unwrap();
    appended.events[0].seq
}

async fn finish_thread_run(
    fixture: &ContractStores,
    owner: Id,
    bot: Id,
    run: Id,
    status: &str,
    at: Timestamp,
) {
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                format!("contract:thread-run:finish:{run}:{status}"),
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "status": status,
                            "reply": null,
                            "usage": null,
                            "error": null,
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(at),
        )
        .await
        .unwrap();
}

async fn thread_has_newer_succeeded_run_matches_thread_rules<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    append_thread_identity(&first, owner, computer, bot, chat, history_at(10)).await;

    // Thread 1: a middle succeeded Run, a later failed Run, a Subagent Run, and
    // a succeeded Run in another Thread of the same Group.
    let group = Id::new();
    let root = Id::new();
    let other_root = Id::new();
    append_thread_group(&first, owner, bot, group, root, other_root, history_at(11)).await;
    let self_run = Id::new();
    let self_seq = append_thread_run(
        &first,
        owner,
        bot,
        group,
        root,
        self_run,
        history_at(20),
        None,
    )
    .await;
    finish_thread_run(&first, owner, bot, self_run, "failed", history_at(21)).await;
    let middle_run = Id::new();
    let middle_seq = append_thread_run(
        &first,
        owner,
        bot,
        group,
        root,
        middle_run,
        history_at(22),
        None,
    )
    .await;
    finish_thread_run(&first, owner, bot, middle_run, "succeeded", history_at(23)).await;
    let late_failed = Id::new();
    let late_seq = append_thread_run(
        &first,
        owner,
        bot,
        group,
        root,
        late_failed,
        history_at(24),
        None,
    )
    .await;
    finish_thread_run(&first, owner, bot, late_failed, "failed", history_at(25)).await;
    let subagent_run = Id::new();
    append_thread_run(
        &first,
        owner,
        bot,
        group,
        root,
        subagent_run,
        history_at(26),
        Some((Id::new(), late_failed)),
    )
    .await;
    finish_thread_run(
        &first,
        owner,
        bot,
        subagent_run,
        "succeeded",
        history_at(27),
    )
    .await;
    let other_thread_run = Id::new();
    append_thread_run(
        &first,
        owner,
        bot,
        group,
        other_root,
        other_thread_run,
        history_at(28),
        None,
    )
    .await;
    finish_thread_run(
        &first,
        owner,
        bot,
        other_thread_run,
        "succeeded",
        history_at(29),
    )
    .await;

    // Thread 2: an earlier-queued Run that finishes after the target Run.
    let group2 = Id::new();
    let root2 = Id::new();
    let other2 = Id::new();
    append_thread_group(&first, owner, bot, group2, root2, other2, history_at(30)).await;
    let early_run = Id::new();
    append_thread_run(
        &first,
        owner,
        bot,
        group2,
        root2,
        early_run,
        history_at(31),
        None,
    )
    .await;
    let target = Id::new();
    let target_seq = append_thread_run(
        &first,
        owner,
        bot,
        group2,
        root2,
        target,
        history_at(32),
        None,
    )
    .await;
    finish_thread_run(&first, owner, bot, target, "failed", history_at(33)).await;
    finish_thread_run(&first, owner, bot, early_run, "succeeded", history_at(34)).await;

    // Thread 3: only the queried Run succeeded, to prove self-exclusion.
    let group3 = Id::new();
    let root3 = Id::new();
    let other3 = Id::new();
    append_thread_group(&first, owner, bot, group3, root3, other3, history_at(35)).await;
    let self_only = Id::new();
    append_thread_run(
        &first,
        owner,
        bot,
        group3,
        root3,
        self_only,
        history_at(36),
        None,
    )
    .await;
    finish_thread_run(&first, owner, bot, self_only, "succeeded", history_at(37)).await;

    first.rebuild_projections().await;
    let reader = first.store.reader();

    assert!(
        !reader
            .thread_has_newer_succeeded_run(group3, root3, self_only, Seq::ZERO, history_at(0))
            .await
            .unwrap(),
        "the queried Run itself is excluded"
    );
    assert!(
        reader
            .thread_has_newer_succeeded_run(group, root, self_run, self_seq, history_at(21))
            .await
            .unwrap(),
        "a middle succeeded Run blocks even after a later failed Run"
    );
    assert!(
        !reader
            .thread_has_newer_succeeded_run(group, root, middle_run, middle_seq, history_at(23))
            .await
            .unwrap(),
        "the queried succeeded Run itself is excluded and no later Run succeeded"
    );
    assert!(
        reader
            .thread_has_newer_succeeded_run(group, root, self_run, self_seq, history_at(99))
            .await
            .unwrap(),
        "a newer succeeded Run counts by seq even before the since cutoff"
    );
    assert!(
        !reader
            .thread_has_newer_succeeded_run(group, root, late_failed, late_seq, history_at(25))
            .await
            .unwrap(),
        "subagent Runs and other Threads of the same Group are excluded"
    );
    assert!(
        reader
            .thread_has_newer_succeeded_run(group2, root2, target, target_seq, history_at(33))
            .await
            .unwrap(),
        "an earlier-queued Run that finished after the target counts by finished_at"
    );
    assert!(
        !reader
            .thread_has_newer_succeeded_run(group2, root2, target, target_seq, history_at(34))
            .await
            .unwrap(),
        "finished_at must be strictly greater than the target"
    );
    assert!(
        !second
            .store
            .reader()
            .thread_has_newer_succeeded_run(group, root, self_run, self_seq, history_at(21))
            .await
            .unwrap(),
        "the query is scoped to its own Space"
    );
}

/// A command's receipt names the User who ran it; a system append names no
/// one, and confirming another command's result never changes its actor.
async fn command_receipts_keep_their_actor_across_confirmations<F: ContractFixture>() {
    let fixture = F::open().await;
    let actor = Id::new();
    let command = Id::new();
    let confirmed = Id::new();
    fixture
        .store
        .append(AppendRequest::new(confirmed, "confirmed", vec![event()]))
        .await
        .unwrap();
    let appended = fixture
        .store
        .append(
            AppendRequest::new(command, "confirming", vec![event()])
                .with_actor(actor)
                .with_result(json!({"ok": true}))
                .with_confirmation(confirmed, json!({"done": true})),
        )
        .await
        .unwrap();
    assert!(!appended.existing);
    let receipt = fixture.store.command(command).await.unwrap().unwrap();
    assert_eq!(receipt.actor_id, Some(actor));
    assert_eq!(receipt.result, Some(json!({"ok": true})));
    let system = fixture.store.command(confirmed).await.unwrap().unwrap();
    assert_eq!(system.result, Some(json!({"done": true})));
    assert_eq!(
        system.actor_id, None,
        "a confirmation fills the result and never invents an actor"
    );

    // A matching actor replays the stored receipt; another actor or a system
    // append colliding with a user-owned row is refused before fingerprint check.
    let replayed = fixture
        .store
        .append(AppendRequest::new(command, "confirming", vec![event()]).with_actor(actor))
        .await
        .unwrap();
    assert!(replayed.existing);
    assert_eq!(replayed.result, Some(json!({"ok": true})));

    let other_actor = Id::new();
    assert!(matches!(
        fixture
            .store
            .append(
                AppendRequest::new(command, "different-fp", vec![event()])
                    .with_actor(other_actor),
            )
            .await,
        Err(StoreError::CommandActorMismatch(id)) if id == command
    ));
    assert!(matches!(
        fixture
            .store
            .append(AppendRequest::new(command, "confirming", vec![event()]))
            .await,
        Err(StoreError::CommandActorMismatch(id)) if id == command
    ));
    // A system command still replays for another system caller.
    let system_replay = fixture
        .store
        .append(AppendRequest::new(confirmed, "confirmed", vec![event()]))
        .await
        .unwrap();
    assert!(system_replay.existing);
    assert_eq!(system_replay.result, Some(json!({"done": true})));
}

async fn sequence_allocation_is_monotonic_and_unique<F: ContractFixture>() {
    let fixture = F::open().await;
    let mut tasks = Vec::new();
    for index in 0..16 {
        let store = fixture.store.clone();
        tasks.push(tokio::spawn(async move {
            store
                .append(AppendRequest::new(
                    Id::new(),
                    format!("sequence:{index}"),
                    vec![event()],
                ))
                .await
                .unwrap()
                .events[0]
                .seq
        }));
    }
    let mut sequences = Vec::new();
    for task in tasks {
        sequences.push(task.await.unwrap().as_i64());
    }
    sequences.sort_unstable();
    assert_eq!(sequences, (1..=16).collect::<Vec<_>>());
    assert_eq!(
        fixture.store.last_seq().await.unwrap(),
        Seq::from_i64(16).unwrap()
    );
}

async fn vault_and_event_changes_roll_back_together<F: ContractFixture>() {
    let fixture = F::open().await;
    let entry = Id::new();
    let owner = Id::new();
    let sealed = Id::new();
    let command = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(command, "vault:first", vec![event()]).with_vault_writes(vec![
                VaultValueWrite::Upsert {
                    entry,
                    owner,
                    sealed,
                    ciphertext: vec![1, 2, 3],
                },
            ]),
        )
        .await
        .unwrap();
    let before = fixture.store.last_seq().await.unwrap();
    let replacement = Id::new();

    fixture
        .store
        .refuse_next_append_before_commit_for_test("vault:rollback");
    let refused = fixture
        .store
        .append(
            AppendRequest::new(replacement, "vault:rollback", vec![event()]).with_vault_writes(
                vec![VaultValueWrite::Upsert {
                    entry,
                    owner: Id::new(),
                    sealed: Id::new(),
                    ciphertext: vec![4, 5, 6],
                }],
            ),
        )
        .await;
    assert!(refused.is_err());

    assert_eq!(fixture.store.last_seq().await.unwrap(), before);
    assert!(fixture.store.command(replacement).await.unwrap().is_none());
    let values = fixture.store.vault_values_for(&[entry]).await.unwrap();
    let stored = values.get(&entry).unwrap();
    assert_eq!(stored.owner, owner);
    assert_eq!(stored.sealed, sealed);
    assert_eq!(stored.ciphertext, vec![1, 2, 3]);
    let page = fixture.store.events_from(Seq::ZERO, 10).await.unwrap();
    assert_eq!(page.events.len(), 1);
}

async fn reasoning_and_metadata_commit_with_the_reply<F: ContractFixture>() {
    let fixture = F::open().await;
    let run = Id::new();
    let row = reasoning_row(Some("Consider the evidence."));
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:first", vec![event()])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(row.clone()),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "model-one".to_owned(),
                    thinking_level: Some(ThinkingLevel::High),
                }),
        )
        .await
        .unwrap();

    let stored = fixture.store.reasoning(run, 1).await.unwrap().unwrap();
    assert_eq!(stored.run, run);
    assert_eq!(stored.step, 1);
    assert_eq!(stored.row, row);
    let summaries = fixture
        .store
        .reasoning_summaries(run, &[1, 2])
        .await
        .unwrap();
    assert_eq!(summaries.len(), 1);
    let summary = &summaries[&1];
    assert!(summary.provided);
    assert!(!summary.redacted);
    assert_eq!(summary.preview, "A preview");
    assert_eq!(summary.text_bytes, row.text_bytes);
    assert_eq!(summary.omitted_bytes, 0);
    let metadata = fixture.store.run_metadata(&[run]).await.unwrap();
    let metadata = &metadata[&run];
    assert_eq!(metadata.model_name, "model-one");
    assert_eq!(metadata.thinking_level, Some(ThinkingLevel::High));
    assert!(metadata.has_reasoning);

    let replacement = ReasoningRow {
        text: None,
        preview: "Hidden".to_owned(),
        text_bytes: 0,
        omitted_bytes: 0,
        redacted: true,
    };
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:replace", vec![event()])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(replacement.clone()),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "model-two".to_owned(),
                    thinking_level: None,
                }),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.store.reasoning(run, 1).await.unwrap().unwrap().row,
        replacement
    );
    let summaries = fixture.store.reasoning_summaries(run, &[1]).await.unwrap();
    assert!(!summaries[&1].provided);
    assert!(summaries[&1].redacted);
    let metadata = fixture.store.run_metadata(&[run]).await.unwrap();
    assert_eq!(metadata[&run].model_name, "model-two");
    assert_eq!(metadata[&run].thinking_level, None);
    assert!(metadata[&run].has_reasoning);

    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:delete", vec![event()]).with_reasoning(
                ReasoningWrite {
                    run,
                    step: 1,
                    row: None,
                },
            ),
        )
        .await
        .unwrap();
    assert!(fixture.store.reasoning(run, 1).await.unwrap().is_none());
    assert!(
        fixture
            .store
            .reasoning_summaries(run, &[1])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!fixture.store.run_metadata(&[run]).await.unwrap()[&run].has_reasoning);
    let missing = Id::new();
    assert!(fixture.store.reasoning(missing, 1).await.unwrap().is_none());
    assert!(
        fixture
            .store
            .reasoning_summaries(run, &[])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(fixture.store.run_metadata(&[]).await.unwrap().is_empty());
}

async fn oversized_reasoning_rows_are_not_returned<F: ContractFixture>() {
    let fixture = F::open().await;
    let run = Id::new();
    let row = ReasoningRow {
        // A corrupt or hostile row: the stored body is over the limit while its
        // declared byte count is tiny. Reads must bound the body in SQL, not
        // materialize it and notice afterwards.
        text: Some("x".repeat(70 * 1024)),
        preview: "p".repeat(200),
        text_bytes: 1,
        omitted_bytes: 0,
        redacted: false,
    };
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:oversized", vec![event()]).with_reasoning(
                ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(row),
                },
            ),
        )
        .await
        .unwrap();

    let stored = fixture.store.reasoning(run, 1).await.unwrap().unwrap();
    assert_eq!(stored.row.text, None, "the oversized body is not returned");
    assert_eq!(stored.row.preview, "");
    let summaries = fixture.store.reasoning_summaries(run, &[1]).await.unwrap();
    let summary = &summaries[&1];
    assert!(!summary.provided);
    assert_eq!(summary.preview, "");
}

async fn reasoning_and_metadata_roll_back_with_the_append<F: ContractFixture>() {
    let fixture = F::open().await;
    let run = Id::new();
    let row = reasoning_row(Some("Original reasoning."));
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:original", vec![event()])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(row.clone()),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "original-model".to_owned(),
                    thinking_level: Some(ThinkingLevel::Low),
                }),
        )
        .await
        .unwrap();
    let before = fixture.store.last_seq().await.unwrap();
    let command = Id::new();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("reasoning:rollback");
    let refused = fixture
        .store
        .append(
            AppendRequest::new(command, "reasoning:rollback", vec![event()])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(reasoning_row(Some("Replacement reasoning."))),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "replacement-model".to_owned(),
                    thinking_level: Some(ThinkingLevel::Max),
                }),
        )
        .await;
    assert!(refused.is_err());
    assert_eq!(fixture.store.last_seq().await.unwrap(), before);
    assert!(fixture.store.command(command).await.unwrap().is_none());
    let events = fixture.store.events_from(Seq::ZERO, 10).await.unwrap();
    assert_eq!(events.events.len(), 1);
    assert_eq!(
        fixture.store.reasoning(run, 1).await.unwrap().unwrap().row,
        row
    );
    let metadata = fixture.store.run_metadata(&[run]).await.unwrap();
    assert_eq!(metadata[&run].model_name, "original-model");
    assert_eq!(metadata[&run].thinking_level, Some(ThinkingLevel::Low));
}

async fn reasoning_and_metadata_survive_finish_and_rebuild<F: ContractFixture>() {
    let fixture = F::open().await;
    let user = Id::new();
    let run = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(Id::new(), "reasoning:started", vec![run_started(run, user)])
                .with_reasoning(ReasoningWrite {
                    run,
                    step: 1,
                    row: Some(reasoning_row(Some("Durable reasoning."))),
                })
                .with_run_metadata(RunMetadataWrite {
                    run,
                    model_name: "durable-model".to_owned(),
                    thinking_level: Some(ThinkingLevel::Medium),
                }),
        )
        .await
        .unwrap();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "reasoning:finished",
            vec![run_finished(run, user)],
        ))
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .reasoning(run, 1)
            .await
            .unwrap()
            .unwrap()
            .row
            .text
            .as_deref(),
        Some("Durable reasoning.")
    );

    fixture.rebuild_projections().await;

    assert_eq!(
        fixture
            .store
            .reasoning(run, 1)
            .await
            .unwrap()
            .unwrap()
            .row
            .text
            .as_deref(),
        Some("Durable reasoning.")
    );
    let metadata = fixture.store.run_metadata(&[run]).await.unwrap();
    assert_eq!(metadata[&run].model_name, "durable-model");
    assert_eq!(metadata[&run].thinking_level, Some(ThinkingLevel::Medium));
    assert!(metadata[&run].has_reasoning);
}

async fn secrets_for_batches_duplicates_chunks_and_isolates_spaces<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    assert_ne!(first.store.space_scope(), second.store.space_scope());

    // 1. Empty slice returns an empty map without error.
    let empty = first.store.secrets_for(&[]).await.unwrap();
    assert!(empty.is_empty());

    // 2. Batch with present, absent, and duplicate names returns exact ciphertexts.
    first
        .store
        .put_secret("mcp:a".to_owned(), b"cipher-a".to_vec())
        .await
        .unwrap();
    first
        .store
        .put_secret("mcp:b".to_owned(), b"cipher-b".to_vec())
        .await
        .unwrap();
    let batch = first
        .store
        .secrets_for(&[
            "mcp:a".to_owned(),
            "mcp:missing".to_owned(),
            "mcp:a".to_owned(),
            "mcp:b".to_owned(),
            "mcp:b".to_owned(),
        ])
        .await
        .unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(
        batch.get("mcp:a").map(Vec::as_slice),
        Some(&b"cipher-a"[..])
    );
    assert_eq!(
        batch.get("mcp:b").map(Vec::as_slice),
        Some(&b"cipher-b"[..])
    );

    // 3. Cross-Space isolation (proving `Sql` scoping and PostgreSQL RLS on the
    // same `space_secrets` table).
    first
        .store
        .put_secret("mcp:shared".to_owned(), b"space-1-secret".to_vec())
        .await
        .unwrap();
    second
        .store
        .put_secret("mcp:shared".to_owned(), b"space-2-secret".to_vec())
        .await
        .unwrap();
    second
        .store
        .put_secret("mcp:only-second".to_owned(), b"second-only".to_vec())
        .await
        .unwrap();

    let first_view = first
        .store
        .secrets_for(&["mcp:shared".to_owned(), "mcp:only-second".to_owned()])
        .await
        .unwrap();
    assert_eq!(first_view.len(), 1);
    assert_eq!(
        first_view.get("mcp:shared").map(Vec::as_slice),
        Some(&b"space-1-secret"[..])
    );

    let second_view = second
        .store
        .secrets_for(&["mcp:shared".to_owned(), "mcp:a".to_owned()])
        .await
        .unwrap();
    assert_eq!(second_view.len(), 1);
    assert_eq!(
        second_view.get("mcp:shared").map(Vec::as_slice),
        Some(&b"space-2-secret"[..])
    );

    // 4. Multi-chunk batch (> 500 names) retrieves rows from both chunks.
    first
        .store
        .put_secret("chunk:0000".to_owned(), b"first-chunk".to_vec())
        .await
        .unwrap();
    first
        .store
        .put_secret("chunk:0504".to_owned(), b"second-chunk".to_vec())
        .await
        .unwrap();
    let chunk_names: Vec<String> = (0..505).map(|i| format!("chunk:{i:04}")).collect();
    let chunked = first.store.secrets_for(&chunk_names).await.unwrap();
    assert_eq!(chunked.len(), 2);
    assert_eq!(
        chunked.get("chunk:0000").map(Vec::as_slice),
        Some(&b"first-chunk"[..])
    );
    assert_eq!(
        chunked.get("chunk:0504").map(Vec::as_slice),
        Some(&b"second-chunk"[..])
    );
}

async fn secret_writes_commit_skip_replay_and_roll_back_atomically<F: ContractFixture>() {
    let fixture = F::open().await;
    let provider = Id::new();
    let server = Id::new();
    let user = Id::new();
    let provider_name = format!("provider:{provider}");
    let mcp_space = format!("mcp:{server}:space");
    let mcp_user = format!("mcp:{server}:{user}");
    let utf8_a = "pfx:日本語:a".to_owned();
    let utf8_b = "pfx:日本語:b".to_owned();
    let utf8_keep = "pfx:日本:keep".to_owned();

    // Commit Upsert writes atomically with an Event.
    let add_cmd = Id::new();
    let added = fixture
        .store
        .append(
            AppendRequest::new(add_cmd, "secret:add", vec![event()])
                .with_result(json!({"ok": true}))
                .with_secret_writes(vec![
                    SecretWrite::Upsert {
                        name: provider_name.clone(),
                        ciphertext: b"prov-v1".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: mcp_space.clone(),
                        ciphertext: b"mcp-space-v1".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: mcp_user.clone(),
                        ciphertext: b"mcp-user-v1".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: utf8_a.clone(),
                        ciphertext: b"utf8-a".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: utf8_b.clone(),
                        ciphertext: b"utf8-b".to_vec(),
                    },
                    SecretWrite::Upsert {
                        name: utf8_keep.clone(),
                        ciphertext: b"utf8-keep".to_vec(),
                    },
                ]),
        )
        .await
        .unwrap();
    assert!(!added.existing);
    let seq_after_add = fixture.store.last_seq().await.unwrap();
    assert_eq!(
        fixture.store.secret(&provider_name).await.unwrap(),
        Some(b"prov-v1".to_vec())
    );
    assert_eq!(
        fixture.store.secret(&mcp_space).await.unwrap(),
        Some(b"mcp-space-v1".to_vec())
    );

    // Replaying the same command skips secret_writes completely.
    let replayed = fixture
        .store
        .append(
            AppendRequest::new(add_cmd, "secret:add", vec![event()]).with_secret_writes(vec![
                SecretWrite::Delete {
                    name: provider_name.clone(),
                },
                SecretWrite::DeletePrefix {
                    prefix: format!("mcp:{server}:"),
                },
            ]),
        )
        .await
        .unwrap();
    assert!(replayed.existing);
    assert_eq!(fixture.store.last_seq().await.unwrap(), seq_after_add);
    assert_eq!(
        fixture.store.secret(&provider_name).await.unwrap(),
        Some(b"prov-v1".to_vec())
    );
    assert_eq!(
        fixture.store.secret(&mcp_space).await.unwrap(),
        Some(b"mcp-space-v1".to_vec())
    );

    // An injected failure before commit rolls back BOTH the Event and every SecretWrite.
    let rollback_cmd = Id::new();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("secret:rollback");
    assert!(
        fixture
            .store
            .append(
                AppendRequest::new(rollback_cmd, "secret:rollback", vec![event()])
                    .with_secret_writes(vec![
                        SecretWrite::Upsert {
                            name: provider_name.clone(),
                            ciphertext: b"prov-v2".to_vec(),
                        },
                        SecretWrite::Delete {
                            name: mcp_user.clone(),
                        },
                        SecretWrite::DeletePrefix {
                            prefix: "pfx:日本語:".to_owned(),
                        },
                    ]),
            )
            .await
            .is_err()
    );
    assert_eq!(fixture.store.last_seq().await.unwrap(), seq_after_add);
    assert!(fixture.store.command(rollback_cmd).await.unwrap().is_none());
    assert_eq!(
        fixture.store.secret(&provider_name).await.unwrap(),
        Some(b"prov-v1".to_vec())
    );
    assert_eq!(
        fixture.store.secret(&mcp_user).await.unwrap(),
        Some(b"mcp-user-v1".to_vec())
    );
    assert_eq!(
        fixture.store.secret(&utf8_a).await.unwrap(),
        Some(b"utf8-a".to_vec())
    );

    // Delete and DeletePrefix (both ASCII and multi-byte UTF-8) commit atomically.
    let delete_cmd = Id::new();
    let deleted = fixture
        .store
        .append(
            AppendRequest::new(delete_cmd, "secret:delete", vec![event()]).with_secret_writes(
                vec![
                    SecretWrite::Delete {
                        name: provider_name.clone(),
                    },
                    SecretWrite::DeletePrefix {
                        prefix: format!("mcp:{server}:"),
                    },
                    SecretWrite::DeletePrefix {
                        prefix: "pfx:日本語:".to_owned(),
                    },
                ],
            ),
        )
        .await
        .unwrap();
    assert!(!deleted.existing);
    assert_eq!(fixture.store.secret(&provider_name).await.unwrap(), None);
    assert_eq!(fixture.store.secret(&mcp_space).await.unwrap(), None);
    assert_eq!(fixture.store.secret(&mcp_user).await.unwrap(), None);
    assert_eq!(fixture.store.secret(&utf8_a).await.unwrap(), None);
    assert_eq!(fixture.store.secret(&utf8_b).await.unwrap(), None);
    assert_eq!(
        fixture.store.secret(&utf8_keep).await.unwrap(),
        Some(b"utf8-keep".to_vec()),
        "DeletePrefix must match character count, never delete shorter prefixes"
    );
}

async fn append_quota_policy_write_commits_skips_replay_and_rolls_back<F: ContractFixture>() {
    let fixture = F::open().await;
    let dep_model = Id::new();
    let admin = Id::new();
    fixture
        .store
        .set_quota_policy(&neha_record::store::rows::StoredQuotaPolicy {
            default_monthly_limit_micro_usd: Some(500_000),
            default_deployment_model: Some(dep_model),
            updated_at: 100,
            updated_by: Some(admin),
        })
        .await
        .unwrap();

    // Failure before commit rolls back BOTH the Event and the clear.
    let seq_before = fixture.store.last_seq().await.unwrap();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("policy:rollback");
    assert!(
        fixture
            .store
            .append(
                AppendRequest::new(Id::new(), "policy:rollback", vec![event()])
                    .with_quota_policy_write(QuotaPolicyWrite::ClearDefaultDeploymentModel {
                        updated_at: 200,
                        updated_by: Some(admin),
                    }),
            )
            .await
            .is_err()
    );
    assert_eq!(fixture.store.last_seq().await.unwrap(), seq_before);
    let policy = fixture.store.quota_policy().await.unwrap();
    assert_eq!(policy.default_deployment_model, Some(dep_model));
    assert_eq!(policy.default_monthly_limit_micro_usd, Some(500_000));

    // Commit clears default_deployment_model while preserving default_monthly_limit_micro_usd.
    let clear_cmd = Id::new();
    let cleared = fixture
        .store
        .append(
            AppendRequest::new(clear_cmd, "policy:clear", vec![event()]).with_quota_policy_write(
                QuotaPolicyWrite::ClearDefaultDeploymentModel {
                    updated_at: 300,
                    updated_by: Some(admin),
                },
            ),
        )
        .await
        .unwrap();
    assert!(!cleared.existing);
    let policy = fixture.store.quota_policy().await.unwrap();
    assert_eq!(policy.default_deployment_model, None);
    assert_eq!(policy.default_monthly_limit_micro_usd, Some(500_000));

    // Replay of the same command does not re-apply the clear.
    let other_dep = Id::new();
    fixture
        .store
        .set_quota_policy(&neha_record::store::rows::StoredQuotaPolicy {
            default_monthly_limit_micro_usd: Some(500_000),
            default_deployment_model: Some(other_dep),
            updated_at: 400,
            updated_by: Some(admin),
        })
        .await
        .unwrap();
    let replayed = fixture
        .store
        .append(
            AppendRequest::new(clear_cmd, "policy:clear", vec![event()]).with_quota_policy_write(
                QuotaPolicyWrite::ClearDefaultDeploymentModel {
                    updated_at: 500,
                    updated_by: Some(admin),
                },
            ),
        )
        .await
        .unwrap();
    assert!(replayed.existing);
    assert_eq!(
        fixture
            .store
            .quota_policy()
            .await
            .unwrap()
            .default_deployment_model,
        Some(other_dep)
    );
}

async fn command_quota_writes_commit_replay_conflict_and_roll_back<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let member = Id::new();
    let dep_model = Id::new();

    // Policy rollback leaves neither policy nor command row.
    let rolled_cmd = Id::new();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("quota-policy:rollback");
    assert!(
        fixture
            .store
            .set_quota_policy_with_command(
                QuotaPolicyWrite::SetDefaultMonthlyLimit {
                    monthly_limit_micro_usd: Some(1_000_000),
                    updated_at: 10,
                    updated_by: Some(owner),
                },
                rolled_cmd,
                "quota-policy:rollback",
                owner,
                json!({"default_monthly_limit_micro_usd": 1_000_000}),
            )
            .await
            .is_err()
    );
    assert!(fixture.store.command(rolled_cmd).await.unwrap().is_none());
    assert_eq!(
        fixture
            .store
            .quota_policy()
            .await
            .unwrap()
            .default_monthly_limit_micro_usd,
        None
    );

    // Commit monthly limit, then commit deployment default; neither clobbers the other.
    let limit_cmd = Id::new();
    assert!(
        fixture
            .store
            .set_quota_policy_with_command(
                QuotaPolicyWrite::SetDefaultMonthlyLimit {
                    monthly_limit_micro_usd: Some(1_000_000),
                    updated_at: 20,
                    updated_by: Some(owner),
                },
                limit_cmd,
                "quota-policy:limit",
                owner,
                json!({"limit": 1_000_000}),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .store
            .command(limit_cmd)
            .await
            .unwrap()
            .unwrap()
            .actor_id,
        Some(owner)
    );
    let dep_cmd = Id::new();
    assert!(
        fixture
            .store
            .set_quota_policy_with_command(
                QuotaPolicyWrite::SetDefaultDeploymentModel {
                    model: dep_model,
                    updated_at: 30,
                    updated_by: Some(owner),
                },
                dep_cmd,
                "quota-policy:dep",
                owner,
                json!({"default_model": dep_model}),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .store
            .command(dep_cmd)
            .await
            .unwrap()
            .unwrap()
            .actor_id,
        Some(owner)
    );
    let policy = fixture.store.quota_policy().await.unwrap();
    assert_eq!(policy.default_monthly_limit_micro_usd, Some(1_000_000));
    assert_eq!(policy.default_deployment_model, Some(dep_model));

    // Replaying limit_cmd skips mutation and returns the recorded result.
    let replay = fixture
        .store
        .set_quota_policy_with_command(
            QuotaPolicyWrite::SetDefaultMonthlyLimit {
                monthly_limit_micro_usd: Some(9_999_999),
                updated_at: 40,
                updated_by: Some(owner),
            },
            limit_cmd,
            "quota-policy:limit",
            owner,
            json!({"limit": 9_999_999}),
        )
        .await
        .unwrap()
        .expect("replay returns stored record");
    assert_eq!(replay.result, Some(json!({"limit": 1_000_000})));
    assert_eq!(
        fixture
            .store
            .quota_policy()
            .await
            .unwrap()
            .default_monthly_limit_micro_usd,
        Some(1_000_000)
    );

    // Reusing limit_cmd with a different fingerprint conflicts without mutating policy.
    assert!(matches!(
        fixture
            .store
            .set_quota_policy_with_command(
                QuotaPolicyWrite::SetDefaultMonthlyLimit {
                    monthly_limit_micro_usd: None,
                    updated_at: 50,
                    updated_by: Some(owner),
                },
                limit_cmd,
                "quota-policy:different",
                owner,
                json!({}),
            )
            .await,
        Err(StoreError::IdempotencyConflict(id)) if id == limit_cmd
    ));
    assert_eq!(
        fixture
            .store
            .quota_policy()
            .await
            .unwrap()
            .default_monthly_limit_micro_usd,
        Some(1_000_000)
    );

    // Member quota rollback leaves neither row nor command.
    let member_rollback = Id::new();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("member-quota:rollback");
    assert!(
        fixture
            .store
            .set_member_quota_with_command(
                MemberQuotaWrite::Upsert(neha_record::store::rows::StoredMemberQuota {
                    user_id: member,
                    mode: neha::surface::MemberQuotaMode::Custom,
                    monthly_limit_micro_usd: Some(250_000),
                    updated_at: 60,
                    updated_by: owner,
                }),
                member_rollback,
                "member-quota:rollback",
                owner,
                json!({"ok": true}),
            )
            .await
            .is_err()
    );
    assert!(
        fixture
            .store
            .command(member_rollback)
            .await
            .unwrap()
            .is_none()
    );
    assert!(fixture.store.member_quotas().await.unwrap().is_empty());

    // Member quota commit, replay, conflict, and atomic delete.
    let member_cmd = Id::new();
    assert!(
        fixture
            .store
            .set_member_quota_with_command(
                MemberQuotaWrite::Upsert(neha_record::store::rows::StoredMemberQuota {
                    user_id: member,
                    mode: neha::surface::MemberQuotaMode::Custom,
                    monthly_limit_micro_usd: Some(250_000),
                    updated_at: 70,
                    updated_by: owner,
                }),
                member_cmd,
                "member-quota:set",
                owner,
                json!({"member": member, "limit": 250_000}),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fixture
            .store
            .command(member_cmd)
            .await
            .unwrap()
            .unwrap()
            .actor_id,
        Some(owner)
    );
    let member_replay = fixture
        .store
        .set_member_quota_with_command(
            MemberQuotaWrite::Delete { user: member },
            member_cmd,
            "member-quota:set",
            owner,
            json!({"member": member, "limit": null}),
        )
        .await
        .unwrap()
        .expect("replay returns stored record");
    assert_eq!(
        member_replay.result,
        Some(json!({"member": member, "limit": 250_000}))
    );
    assert_eq!(fixture.store.member_quotas().await.unwrap().len(), 1);

    assert!(matches!(
        fixture
            .store
            .set_member_quota_with_command(
                MemberQuotaWrite::Delete { user: member },
                member_cmd,
                "member-quota:other",
                owner,
                json!({}),
            )
            .await,
        Err(StoreError::IdempotencyConflict(id)) if id == member_cmd
    ));
    assert_eq!(fixture.store.member_quotas().await.unwrap().len(), 1);

    let delete_cmd = Id::new();
    assert!(
        fixture
            .store
            .set_member_quota_with_command(
                MemberQuotaWrite::Delete { user: member },
                delete_cmd,
                "member-quota:delete",
                owner,
                json!({"deleted": true}),
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(fixture.store.member_quotas().await.unwrap().is_empty());
}

async fn master_key_first_write_converges<F: ContractFixture>() {
    let fixture = F::open().await;
    let scope = fixture.store.space_scope().to_owned();
    let (first, second) = tokio::join!(
        fixture
            .store
            .get_or_create_master_key(scope.clone(), vec![1, 2, 3]),
        fixture.store.get_or_create_master_key(scope, vec![4, 5, 6]),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first, second);
    assert!(first == vec![1, 2, 3] || first == vec![4, 5, 6]);
    assert_eq!(fixture.store.master_key().await.unwrap(), Some(first));
}

async fn push_subscription_replacement_is_atomic<F: ContractFixture>() {
    let fixture = F::open().await;
    let account = Id::new();
    let session = Id::new();
    let first = StoredPushSubscription {
        endpoint: "https://push.example/one".to_owned(),
        account_id: account.to_string(),
        session_id: Some(session.to_string()),
        p256dh: "key-one".to_owned(),
        auth: "auth-one".to_owned(),
        created_at: 10,
    };
    let mut second = StoredPushSubscription {
        endpoint: "https://push.example/two".to_owned(),
        account_id: account.to_string(),
        session_id: Some(session.to_string()),
        p256dh: "key-two".to_owned(),
        auth: "auth-two".to_owned(),
        created_at: 20,
    };
    fixture
        .store
        .save_push_subscriptions(vec![first.clone(), second.clone()])
        .await
        .unwrap();
    let stored = fixture.store.push_subscriptions().await.unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].endpoint, first.endpoint);
    assert_eq!(stored[1].endpoint, second.endpoint);

    fixture.store.fail_next_push_subscription_save_for_test();
    let mut failed = second.clone();
    failed.p256dh = "failed-rotation".to_owned();
    assert!(
        fixture
            .store
            .save_push_subscriptions(vec![failed])
            .await
            .is_err()
    );
    let stored = fixture.store.push_subscriptions().await.unwrap();
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].endpoint, first.endpoint);
    assert_eq!(stored[1].endpoint, second.endpoint);
    assert_eq!(stored[1].p256dh, "key-two");

    second.p256dh = "rotated".to_owned();
    second.created_at = 99;
    fixture
        .store
        .save_push_subscriptions(vec![second.clone()])
        .await
        .unwrap();
    let stored = fixture.store.push_subscriptions().await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].endpoint, second.endpoint);
    assert_eq!(stored[0].p256dh, "rotated");
    assert_eq!(stored[0].created_at, 20);
}

fn channel_connection(user: Id, kind: &str) -> StoredChannelConnection {
    StoredChannelConnection {
        id: Id::new(),
        user_id: user,
        channel_kind: kind.to_owned(),
        target_bot_id: Some(Id::new()),
        external_bot_id: "bot@external.example".to_owned(),
        external_user_id: "user@external.example".to_owned(),
        base_url: "https://channel.example".to_owned(),
        sync_cursor: "cursor-one".to_owned(),
        last_context_token: "context-one".to_owned(),
        last_inbound_at: Some(1_000),
        sync_mode: "smart".to_owned(),
        status: "active".to_owned(),
        token_generation: 1,
        paused_until: None,
        last_error: None,
        poller_pod_id: None,
        poller_lease_until: None,
        created_at: 100,
        updated_at: 100,
    }
}

async fn channel_connections_round_trip_and_unique_user<F: ContractFixture>() {
    let fixture = F::open().await;
    let alice = Id::new();
    let bob = Id::new();
    let mut first = channel_connection(alice, "weixin");
    fixture
        .store
        .save_channel_connection(first.clone())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_connection(first.id).await.unwrap(),
        Some(first.clone())
    );

    // The same channel kind may serve different Users.
    let second = channel_connection(bob, "weixin");
    fixture
        .store
        .save_channel_connection(second.clone())
        .await
        .unwrap();
    let stored = fixture.store.channel_connections().await.unwrap();
    assert_eq!(stored.len(), 2);
    assert!(stored.contains(&first));
    assert!(stored.contains(&second));

    // Saving the same identifier updates the row instead of conflicting.
    first.sync_cursor = "cursor-two".to_owned();
    first.updated_at = 200;
    fixture
        .store
        .save_channel_connection(first.clone())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_connection(first.id).await.unwrap(),
        Some(first.clone())
    );

    // One User owns one connection per kind: a row written with another
    // identifier replaces the old one instead of colliding on the unique key.
    let replacement = channel_connection(alice, "weixin");
    fixture
        .store
        .save_channel_connection(replacement.clone())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_connection(first.id).await.unwrap(),
        None
    );
    assert_eq!(fixture.store.channel_connections().await.unwrap().len(), 2);
    assert!(
        fixture
            .store
            .channel_connections()
            .await
            .unwrap()
            .contains(&replacement)
    );
}

async fn channel_reconnect_retires_the_previous_row_and_its_auxiliary_rows<F: ContractFixture>() {
    let fixture = F::open().await;
    let user = Id::new();
    let first = channel_connection(user, "weixin");
    let secret = neha_record::channel::secret_name(first.id);
    fixture
        .store
        .save_channel_connection_with_secret(first.clone(), secret.clone(), b"tok-1".to_vec())
        .await
        .unwrap();
    let run = Id::new();
    let approval = Id::new();
    fixture
        .store
        .record_channel_run_origin(run, first.id)
        .await
        .unwrap();
    fixture
        .store
        .mark_channel_inbound(first.id, "ext-1".to_owned(), "routed".to_owned(), 1)
        .await
        .unwrap();
    fixture
        .store
        .record_channel_approval_tag(first.id, approval, "#A1".to_owned(), 1)
        .await
        .unwrap();

    // A reconnect with a fresh identifier retires the row that holds the
    // unique key, with its sealed token and every auxiliary row, so the write
    // can never collide with the key.
    let second = channel_connection(user, "weixin");
    let new_secret = neha_record::channel::secret_name(second.id);
    fixture
        .store
        .save_channel_connection_with_secret(second.clone(), new_secret.clone(), b"tok-2".to_vec())
        .await
        .unwrap();

    assert_eq!(
        fixture.store.channel_connection(first.id).await.unwrap(),
        None
    );
    assert_eq!(fixture.store.secret(&secret).await.unwrap(), None);
    assert_eq!(fixture.store.channel_run_origin(run).await.unwrap(), None);
    assert!(
        !fixture
            .store
            .channel_inbound_seen(first.id, "ext-1".to_owned())
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .channel_approval_tag(first.id, approval)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        fixture.store.channel_connection(second.id).await.unwrap(),
        Some(second.clone())
    );
    assert_eq!(
        fixture.store.secret(&new_secret).await.unwrap().as_deref(),
        Some(&b"tok-2"[..])
    );

    // Another channel kind keeps its own row for the same User.
    let other_kind = channel_connection(user, "telegram");
    fixture
        .store
        .save_channel_connection(other_kind)
        .await
        .unwrap();
    assert_eq!(fixture.store.channel_connections().await.unwrap().len(), 2);
}

async fn channel_settings_update_target_and_mode_together<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();
    let target = Id::new();

    assert!(
        fixture
            .store
            .update_channel_settings(
                connection.id,
                Some(Some(target)),
                Some("wechat_only".to_owned()),
            )
            .await
            .unwrap()
    );
    let stored = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.target_bot_id, Some(target));
    assert_eq!(stored.sync_mode, "wechat_only");

    // A mode-only update keeps the target.
    assert!(
        fixture
            .store
            .update_channel_settings(connection.id, None, Some("smart".to_owned()))
            .await
            .unwrap()
    );
    let stored = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.target_bot_id, Some(target));
    assert_eq!(stored.sync_mode, "smart");

    // A cleared target is written as NULL.
    assert!(
        fixture
            .store
            .update_channel_settings(connection.id, Some(None), None)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .channel_connection(connection.id)
            .await
            .unwrap()
            .unwrap()
            .target_bot_id,
        None
    );

    // A missing row reports that it wrote nothing.
    assert!(
        !fixture
            .store
            .update_channel_settings(Id::new(), Some(Some(target)), None)
            .await
            .unwrap()
    );
}

async fn channel_terminal_run_origin_can_be_removed<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();
    let finished = Id::new();
    let running = Id::new();
    fixture
        .store
        .record_channel_run_origin(finished, connection.id)
        .await
        .unwrap();
    fixture
        .store
        .record_channel_run_origin(running, connection.id)
        .await
        .unwrap();

    fixture
        .store
        .delete_channel_run_origin(finished)
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_run_origin(finished).await.unwrap(),
        None
    );
    // Only that Run's row goes; another live Run keeps its origin.
    assert_eq!(
        fixture.store.channel_run_origin(running).await.unwrap(),
        Some(connection.id)
    );
}

async fn channel_connection_upsert_replaces_every_field<F: ContractFixture>() {
    let fixture = F::open().await;
    let original = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(original.clone())
        .await
        .unwrap();

    let replaced = StoredChannelConnection {
        id: original.id,
        user_id: Id::new(),
        channel_kind: "telegram".to_owned(),
        target_bot_id: None,
        external_bot_id: "other-bot@external.example".to_owned(),
        external_user_id: "other-user@external.example".to_owned(),
        base_url: "https://other.example".to_owned(),
        sync_cursor: "cursor-replaced".to_owned(),
        last_context_token: "context-replaced".to_owned(),
        last_inbound_at: Some(2_000),
        sync_mode: "wechat_only".to_owned(),
        status: "paused".to_owned(),
        token_generation: 9,
        paused_until: Some(3_000),
        last_error: Some("reauth required".to_owned()),
        poller_pod_id: Some("pod-one".to_owned()),
        poller_lease_until: Some(4_000),
        created_at: 500,
        updated_at: 600,
    };
    fixture
        .store
        .save_channel_connection(replaced.clone())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_connection(original.id).await.unwrap(),
        Some(replaced)
    );
    assert_eq!(fixture.store.channel_connections().await.unwrap().len(), 1);
}

async fn channel_run_origin_is_idempotent_and_deleted_with_connection<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();
    let run = Id::new();
    assert_eq!(fixture.store.channel_run_origin(run).await.unwrap(), None);

    fixture
        .store
        .record_channel_run_origin(run, connection.id)
        .await
        .unwrap();
    fixture
        .store
        .record_channel_run_origin(run, connection.id)
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_run_origin(run).await.unwrap(),
        Some(connection.id)
    );
    assert_eq!(
        fixture
            .store
            .delete_channel_run_origins(connection.id)
            .await
            .unwrap(),
        1
    );
    assert_eq!(fixture.store.channel_run_origin(run).await.unwrap(), None);

    // Deleting the connection removes its origins in the same transaction.
    fixture
        .store
        .record_channel_run_origin(run, connection.id)
        .await
        .unwrap();
    fixture
        .store
        .delete_channel_connection(connection.id)
        .await
        .unwrap();
    assert_eq!(fixture.store.channel_run_origin(run).await.unwrap(), None);
    assert_eq!(
        fixture
            .store
            .delete_channel_run_origins(connection.id)
            .await
            .unwrap(),
        0
    );
}

async fn channel_connection_claim_respects_lease<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();
    let lease_us = 60_000_000;
    let generation = connection.token_generation;
    let postgres = F::POSTGRES;

    assert!(
        fixture
            .store
            .claim_channel_connection(connection.id, generation, "pod-a", lease_us)
            .await
            .unwrap()
    );
    let claimed = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.poller_pod_id.as_deref(), Some("pod-a"));
    assert!(claimed.poller_lease_until.is_some());

    // A poller that loaded an older token generation never renews the lease.
    assert!(
        !fixture
            .store
            .claim_channel_connection(connection.id, generation + 1, "pod-a", lease_us)
            .await
            .unwrap()
    );

    // PostgreSQL fences a live lease; a single-process SQLite Space owns it.
    let contested = fixture
        .store
        .claim_channel_connection(connection.id, generation, "pod-b", lease_us)
        .await
        .unwrap();
    assert_eq!(contested, !postgres);
    let claimed = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        claimed.poller_pod_id.as_deref(),
        Some(if postgres { "pod-a" } else { "pod-b" })
    );

    // An expired lease is claimable by another Pod on either backend.
    let mut expired = claimed;
    expired.poller_lease_until = Some(Timestamp::now().as_microseconds() - 1_000_000);
    fixture
        .store
        .save_channel_connection(expired)
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .claim_channel_connection(connection.id, generation, "pod-b", lease_us)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .channel_connection(connection.id)
            .await
            .unwrap()
            .unwrap()
            .poller_pod_id
            .as_deref(),
        Some("pod-b")
    );

    // A disabled connection is never claimable.
    let mut disabled = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    disabled.status = "disabled".to_owned();
    fixture
        .store
        .save_channel_connection(disabled)
        .await
        .unwrap();
    assert!(
        !fixture
            .store
            .claim_channel_connection(connection.id, generation, "pod-c", lease_us)
            .await
            .unwrap()
    );
}

async fn channel_poll_release_requires_the_owner_and_generation<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();
    let generation = connection.token_generation;
    assert!(
        fixture
            .store
            .claim_channel_connection(connection.id, generation, "pod-a", 60_000_000)
            .await
            .unwrap()
    );

    // Another Pod or an older token generation may not release this lease.
    assert!(
        !fixture
            .store
            .release_channel_poll(connection.id, "pod-b", generation)
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .store
            .release_channel_poll(connection.id, "pod-a", generation + 1)
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .release_channel_poll(connection.id, "pod-a", generation)
            .await
            .unwrap()
    );
    let stored = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.poller_pod_id, None);
    assert_eq!(stored.poller_lease_until, None);

    // A released connection is claimable at once by another Pod.
    assert!(
        fixture
            .store
            .claim_channel_connection(connection.id, generation, "pod-b", 60_000_000)
            .await
            .unwrap()
    );
}

async fn channel_narrow_updates_respect_generation_and_track_inbound<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();

    // The cursor is owned by the poller and only advances for its lease.
    assert!(
        fixture
            .store
            .claim_channel_connection(
                connection.id,
                connection.token_generation,
                "pod-a",
                60_000_000
            )
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .update_channel_cursor(
                connection.id,
                connection.token_generation,
                "pod-a".to_owned(),
                "cursor-1".to_owned()
            )
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .store
            .update_channel_cursor(
                connection.id,
                connection.token_generation,
                "pod-b".to_owned(),
                "stale".to_owned()
            )
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .store
            .update_channel_cursor(
                connection.id,
                connection.token_generation + 1,
                "pod-a".to_owned(),
                "stale".to_owned()
            )
            .await
            .unwrap()
    );
    let stored = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.sync_cursor, "cursor-1");
    assert!(
        !fixture
            .store
            .update_channel_last_error(
                connection.id,
                connection.token_generation,
                "pod-b".to_owned(),
                Some("upstream_unreachable".to_owned()),
            )
            .await
            .unwrap(),
        "a Pod that does not hold the poller lease cannot write last_error"
    );
    assert!(
        fixture
            .store
            .update_channel_last_error(
                connection.id,
                connection.token_generation,
                "pod-a".to_owned(),
                Some("upstream_unreachable".to_owned()),
            )
            .await
            .unwrap()
    );
    let with_error = fixture
        .store
        .channel_connection(connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(with_error.status, "active");
    assert_eq!(
        with_error.last_error.as_deref(),
        Some("upstream_unreachable")
    );
    assert!(
        fixture
            .store
            .update_channel_last_error(
                connection.id,
                connection.token_generation,
                "pod-a".to_owned(),
                None,
            )
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .channel_connection(connection.id)
            .await
            .unwrap()
            .unwrap()
            .last_error,
        None
    );
    assert!(
        !fixture
            .store
            .update_channel_last_error(
                connection.id,
                connection.token_generation + 1,
                "pod-a".to_owned(),
                Some("upstream_unreachable".to_owned()),
            )
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .update_channel_status(
                connection.id,
                connection.token_generation,
                "paused".to_owned(),
                Some("testing".to_owned()),
                Some(1),
            )
            .await
            .unwrap()
    );
    // update_channel_last_error never overwrites non-active connections.
    assert!(
        !fixture
            .store
            .update_channel_last_error(
                connection.id,
                connection.token_generation,
                "pod-a".to_owned(),
                Some("upstream_unreachable".to_owned()),
            )
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .channel_connection(connection.id)
            .await
            .unwrap()
            .unwrap()
            .last_error
            .as_deref(),
        Some("testing")
    );
    assert!(
        !fixture
            .store
            .update_channel_status(
                connection.id,
                connection.token_generation + 1,
                "active".to_owned(),
                None,
                None,
            )
            .await
            .unwrap()
    );

    // The final tag assignment persists, so a restart cannot hand an old
    // card's number to a newer Approval.
    let approval_a = Id::new();
    let approval_b = Id::new();
    assert!(
        fixture
            .store
            .channel_approval_tag(connection.id, approval_a)
            .await
            .unwrap()
            .is_none()
    );
    fixture
        .store
        .record_channel_approval_tag(connection.id, approval_a, "#A100".to_owned(), 1)
        .await
        .unwrap();
    fixture
        .store
        .record_channel_approval_tag(connection.id, approval_b, "#A100".to_owned(), 1)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .channel_approval_tag(connection.id, approval_a)
            .await
            .unwrap()
            .as_deref(),
        Some("#A100")
    );
    assert!(
        fixture
            .store
            .channel_approval_tag(connection.id, approval_b)
            .await
            .unwrap()
            .is_none(),
        "a colliding tag does not steal another Approval"
    );
    fixture
        .store
        .record_channel_approval_tag(connection.id, approval_b, "#A101".to_owned(), 1)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .channel_approval_for_tag(connection.id, "#A100".to_owned())
            .await
            .unwrap(),
        Some(approval_a)
    );
    assert_eq!(
        fixture
            .store
            .channel_approval_for_tag(connection.id, "#A101".to_owned())
            .await
            .unwrap(),
        Some(approval_b)
    );

    // A pause resumes only after its deadline; an active row needs no resume.
    let now = neha::time::Timestamp::now().as_microseconds();
    assert!(
        fixture
            .store
            .resume_channel_inbound(connection.id, connection.token_generation, now)
            .await
            .unwrap(),
        "an expired pause resumes"
    );
    fixture
        .store
        .update_channel_status(
            connection.id,
            connection.token_generation,
            "paused".to_owned(),
            None,
            Some(now + 3_600_000_000),
        )
        .await
        .unwrap();
    assert!(
        !fixture
            .store
            .resume_channel_inbound(connection.id, connection.token_generation, now)
            .await
            .unwrap(),
        "a future pause stays paused"
    );

    // One external message routes at most once, then the connection delete
    // removes the marker with the row.
    assert!(
        !fixture
            .store
            .channel_inbound_seen(connection.id, "message-1".to_owned())
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .begin_channel_inbound(connection.id, "message-1".to_owned(), 1)
            .await
            .unwrap(),
        InboundClaim::Claimed
    );
    assert_eq!(
        fixture
            .store
            .begin_channel_inbound(connection.id, "message-1".to_owned(), 1)
            .await
            .unwrap(),
        InboundClaim::InflightPending,
        "a live inflight claim is pending, not finalized"
    );
    fixture
        .store
        .mark_channel_inbound(
            connection.id,
            "message-1".to_owned(),
            "routed".to_owned(),
            1,
        )
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .channel_inbound_seen(connection.id, "message-1".to_owned())
            .await
            .unwrap()
    );
    fixture
        .store
        .unmark_channel_inbound(connection.id, "message-1".to_owned())
        .await
        .unwrap();
    assert!(
        !fixture
            .store
            .channel_inbound_seen(connection.id, "message-1".to_owned())
            .await
            .unwrap()
    );
    fixture
        .store
        .mark_channel_inbound(
            connection.id,
            "message-1".to_owned(),
            "routed".to_owned(),
            1,
        )
        .await
        .unwrap();
    fixture
        .store
        .delete_channel_connection(connection.id)
        .await
        .unwrap();
    assert!(
        !fixture
            .store
            .channel_inbound_seen(connection.id, "message-1".to_owned())
            .await
            .unwrap()
    );
}

async fn channel_inbound_stale_inflight_can_be_reclaimed<F: ContractFixture>() {
    let fixture = F::open().await;
    let connection = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(connection.clone())
        .await
        .unwrap();
    let start = 1_700_000_000_000_000_i64;
    let stale = 3 * 60 * 1_000_000_i64;

    // An inflight claim blocks another delivery until the stale window passes.
    assert_eq!(
        fixture
            .store
            .begin_channel_inbound(connection.id, "message-stale".to_owned(), start)
            .await
            .unwrap(),
        InboundClaim::Claimed
    );
    assert_eq!(
        fixture
            .store
            .begin_channel_inbound(connection.id, "message-stale".to_owned(), start + stale - 1,)
            .await
            .unwrap(),
        InboundClaim::InflightPending,
        "a live inflight claim is pending"
    );

    // Once the claim is at least three minutes old a later poller takes it
    // over and refreshes the claim time.
    assert_eq!(
        fixture
            .store
            .begin_channel_inbound(connection.id, "message-stale".to_owned(), start + stale)
            .await
            .unwrap(),
        InboundClaim::Claimed,
        "a stale inflight claim is taken over"
    );
    assert_eq!(
        fixture
            .store
            .begin_channel_inbound(connection.id, "message-stale".to_owned(), start + stale + 1,)
            .await
            .unwrap(),
        InboundClaim::InflightPending,
        "the takeover restarts the stale window"
    );

    // A finalized receipt never expires, whether routed or dropped.
    fixture
        .store
        .mark_channel_inbound(
            connection.id,
            "message-stale".to_owned(),
            "routed".to_owned(),
            start + stale,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .begin_channel_inbound(
                connection.id,
                "message-stale".to_owned(),
                start + 10 * stale,
            )
            .await
            .unwrap(),
        InboundClaim::Finalized,
        "a routed receipt is never taken over"
    );
    fixture
        .store
        .mark_channel_inbound(
            connection.id,
            "message-dropped".to_owned(),
            "dropped".to_owned(),
            start,
        )
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .begin_channel_inbound(
                connection.id,
                "message-dropped".to_owned(),
                start + 10 * stale,
            )
            .await
            .unwrap(),
        InboundClaim::Finalized,
        "a dropped receipt is never taken over"
    );
}

async fn channel_delivered_cards_missed_notices_and_user_locales_round_trip<F: ContractFixture>() {
    let fixture = F::open().await;
    let user = Id::new();
    let conn = channel_connection(user, "weixin");
    let tg_conn = channel_connection(user, "telegram");
    fixture
        .store
        .save_channel_connection(conn.clone())
        .await
        .unwrap();
    fixture
        .store
        .save_channel_connection(tg_conn.clone())
        .await
        .unwrap();

    // 1. Delivered cards persist and index by both connection and (card_kind, card_id).
    let card_id = Id::new();
    let chat_id = Id::new();
    fixture
        .store
        .save_channel_delivered_cards(vec![
            crate::store::StoredChannelDeliveredCard {
                connection_id: conn.id,
                card_kind: "approval".to_owned(),
                card_id,
                chat_id,
                external_message_id: None,
                created_at: 100,
            },
            crate::store::StoredChannelDeliveredCard {
                connection_id: tg_conn.id,
                card_kind: "approval".to_owned(),
                card_id,
                chat_id,
                external_message_id: Some("9001".to_owned()),
                created_at: 101,
            },
        ])
        .await
        .unwrap();
    let by_conn = fixture
        .store
        .channel_delivered_cards_for_connection(conn.id)
        .await
        .unwrap();
    assert_eq!(by_conn.len(), 1);
    assert_eq!(by_conn[0].card_id, card_id);

    let by_card = fixture
        .store
        .channel_delivered_cards_for_card("approval".to_owned(), card_id)
        .await
        .unwrap();
    assert_eq!(by_card.len(), 2);
    assert!(
        by_card.iter().any(|row| row.connection_id == tg_conn.id
            && row.external_message_id.as_deref() == Some("9001"))
    );

    fixture
        .store
        .delete_channel_delivered_card("approval".to_owned(), card_id)
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .channel_delivered_cards_for_card("approval".to_owned(), card_id)
            .await
            .unwrap()
            .is_empty()
    );

    // 2. Missed notices stay bounded at max_per_connection and are removed by
    //    id only after a successful send.
    for index in 0..25_i64 {
        fixture
            .store
            .append_channel_missed_notice(
                crate::store::StoredChannelMissedNotice {
                    id: Id::new(),
                    connection_id: conn.id,
                    kind: "task".to_owned(),
                    summary: format!("Task #{index}"),
                    created_at: 1_000 + index,
                },
                20,
            )
            .await
            .unwrap();
    }
    let listed = fixture.store.channel_missed_notices(conn.id).await.unwrap();
    assert_eq!(listed.len(), 20, "bounded to newest 20 missed notices");
    assert_eq!(listed[0].summary, "Task #5");
    assert_eq!(listed[19].summary, "Task #24");
    // Reading alone never removes the notices.
    assert_eq!(
        fixture
            .store
            .channel_missed_notices(conn.id)
            .await
            .unwrap()
            .len(),
        20
    );
    // A concurrent append survives while the listed ids are deleted.
    let concurrent = Id::new();
    fixture
        .store
        .append_channel_missed_notice(
            crate::store::StoredChannelMissedNotice {
                id: concurrent,
                connection_id: conn.id,
                kind: "result".to_owned(),
                summary: "Task #25".to_owned(),
                created_at: 1_025,
            },
            20,
        )
        .await
        .unwrap();
    fixture
        .store
        .delete_channel_missed_notices(conn.id, listed.iter().map(|row| row.id).collect())
        .await
        .unwrap();
    let remaining = fixture.store.channel_missed_notices(conn.id).await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, concurrent);
    fixture
        .store
        .delete_channel_missed_notices(conn.id, vec![concurrent])
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .channel_missed_notices(conn.id)
            .await
            .unwrap()
            .is_empty(),
        "deleted notices are gone"
    );

    // 3. Disconnecting a user removes lingering delivered cards and missed notices.
    fixture
        .store
        .save_channel_delivered_cards(vec![crate::store::StoredChannelDeliveredCard {
            connection_id: conn.id,
            card_kind: "question".to_owned(),
            card_id: Id::new(),
            chat_id,
            external_message_id: None,
            created_at: 200,
        }])
        .await
        .unwrap();
    fixture
        .store
        .append_channel_missed_notice(
            crate::store::StoredChannelMissedNotice {
                id: Id::new(),
                connection_id: conn.id,
                kind: "result".to_owned(),
                summary: "cleanup check".to_owned(),
                created_at: 201,
            },
            20,
        )
        .await
        .unwrap();
    fixture
        .store
        .delete_channel_connections_for_user(user)
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .channel_delivered_cards_for_connection(conn.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        fixture
            .store
            .channel_missed_notices(conn.id)
            .await
            .unwrap()
            .is_empty()
    );

    // 4. User locales upsert, read, and delete cleanly.
    assert_eq!(fixture.store.user_locale(user).await.unwrap(), None);
    fixture
        .store
        .set_user_locale(user, "zh-CN".to_owned(), 500)
        .await
        .unwrap();
    assert_eq!(
        fixture.store.user_locale(user).await.unwrap().as_deref(),
        Some("zh-CN")
    );
    fixture
        .store
        .set_user_locale(user, "en-US".to_owned(), 600)
        .await
        .unwrap();
    assert_eq!(
        fixture.store.user_locale(user).await.unwrap().as_deref(),
        Some("en-US")
    );
    fixture.store.delete_user_locale(user).await.unwrap();
    assert_eq!(fixture.store.user_locale(user).await.unwrap(), None);
}

async fn delete_channel_connections_for_user_removes_rows<F: ContractFixture>() {
    let fixture = F::open().await;
    let user = Id::new();
    let other = Id::new();
    let first = channel_connection(user, "weixin");
    let second = channel_connection(user, "telegram");
    let foreign = channel_connection(other, "weixin");
    for connection in [&first, &second, &foreign] {
        fixture
            .store
            .save_channel_connection(connection.clone())
            .await
            .unwrap();
    }
    // A connection removed by a lifecycle end takes its sealed token and its
    // auxiliary rows with it; no `disabled` row keeps the unique key.
    let secret = neha_record::channel::secret_name(first.id);
    fixture
        .store
        .save_channel_connection_with_secret(first.clone(), secret.clone(), b"tok".to_vec())
        .await
        .unwrap();
    let run = Id::new();
    fixture
        .store
        .record_channel_run_origin(run, first.id)
        .await
        .unwrap();

    let mut removed = fixture
        .store
        .delete_channel_connections_for_user(user)
        .await
        .unwrap();
    removed.sort();
    let mut expected = vec![first.id, second.id];
    expected.sort();
    assert_eq!(removed, expected);
    assert!(
        fixture
            .store
            .delete_channel_connections_for_user(user)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fixture.store.channel_connection(first.id).await.unwrap(),
        None
    );
    assert_eq!(
        fixture.store.channel_connection(second.id).await.unwrap(),
        None
    );
    assert_eq!(fixture.store.secret(&secret).await.unwrap(), None);
    assert_eq!(fixture.store.channel_run_origin(run).await.unwrap(), None);
    assert_eq!(
        fixture
            .store
            .channel_connection(foreign.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "active"
    );
}

async fn channel_status_updates_enforce_allowed_transitions<F: ContractFixture>() {
    let fixture = F::open().await;

    // 1. Valid transitions: active -> paused -> paused -> active -> reauth_required.
    let active = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(active.clone())
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .update_channel_status(
                active.id,
                active.token_generation,
                "paused".to_owned(),
                Some("rate_limited".to_owned()),
                Some(10),
            )
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .update_channel_status(
                active.id,
                active.token_generation,
                "paused".to_owned(),
                Some("credentials_unavailable".to_owned()),
                Some(20),
            )
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .update_channel_status(
                active.id,
                active.token_generation,
                "active".to_owned(),
                None,
                None,
            )
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .update_channel_status(
                active.id,
                active.token_generation,
                "reauth_required".to_owned(),
                Some("stale_token".to_owned()),
                None,
            )
            .await
            .unwrap()
    );

    // 2. `reauth_required` refuses `paused` and `active`.
    assert!(
        !fixture
            .store
            .update_channel_status(
                active.id,
                active.token_generation,
                "paused".to_owned(),
                Some("rate_limited".to_owned()),
                Some(30),
            )
            .await
            .unwrap()
    );
    assert!(
        !fixture
            .store
            .update_channel_status(
                active.id,
                active.token_generation,
                "active".to_owned(),
                None,
                None,
            )
            .await
            .unwrap()
    );
    let stayed_reauth = fixture
        .store
        .channel_connection(active.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stayed_reauth.status, "reauth_required");
    assert_eq!(stayed_reauth.last_error.as_deref(), Some("stale_token"));

    // 3. `disabled` refuses `paused`, `reauth_required`, and `active`.
    let mut disabled = channel_connection(Id::new(), "telegram");
    disabled.status = "disabled".to_owned();
    disabled.last_error = Some("disconnected".to_owned());
    fixture
        .store
        .save_channel_connection(disabled.clone())
        .await
        .unwrap();
    for (target, err, paused_until) in [
        ("paused", Some("rate_limited"), Some(40)),
        ("reauth_required", Some("stale_token"), None),
        ("active", None, None),
    ] {
        assert!(
            !fixture
                .store
                .update_channel_status(
                    disabled.id,
                    disabled.token_generation,
                    target.to_owned(),
                    err.map(str::to_owned),
                    paused_until,
                )
                .await
                .unwrap(),
            "disabled -> {target} must be refused"
        );
    }
    let stayed_disabled = fixture
        .store
        .channel_connection(disabled.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stayed_disabled.status, "disabled");
    assert_eq!(stayed_disabled.last_error.as_deref(), Some("disconnected"));
}

/// The cursors one seeded history keeps for its assertions.
struct HistoryContract {
    chat: Id,
    thread_one: Id,
    thread_two: Id,
    message_one: Seq,
    message_two: Seq,
    message_three: Seq,
    message_four: Seq,
    message_five: Seq,
}

/// The fixed event time one seeded history uses, offset from the Unix epoch in
/// seconds so no assertion depends on the wall clock.
fn history_at(seconds: i64) -> Timestamp {
    Timestamp::from_microseconds(1_700_000_000_000_000 + seconds * 1_000_000).unwrap()
}

/// Appends one Message to the seeded Group and returns its cursor.
async fn append_history_message(
    store: &Store,
    fingerprint: &str,
    draft: EventDraft,
    at: Timestamp,
) -> Seq {
    store
        .append(AppendRequest::new(Id::new(), fingerprint.to_owned(), vec![draft]).with_at(at))
        .await
        .unwrap()
        .events[0]
        .seq
}

/// Seeds one Group whose Messages exercise every search and window filter.
async fn seed_history<F: ContractFixture>() -> (ContractStores, HistoryContract) {
    let fixture = F::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let other_group = Id::new();
    let (one, two, three, four, five, decoy) = (
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
        Id::new(),
    );
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "history:conversation",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "History"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": other_group, "owner": owner, "name": "Other"}),
                    ),
                ],
            )
            .with_at(history_at(0)),
        )
        .await
        .unwrap();
    let message_one = append_history_message(
        fixture.store.as_ref(),
        "history:message:one",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": one, "chat": group, "text": "Blue latte with oat milk"}),
        ),
        history_at(10),
    )
    .await;
    let message_two = append_history_message(
        fixture.store.as_ref(),
        "history:message:two",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            json!({
                "message": two,
                "chat": group,
                "text": "Served 部署 脚本 with a blue latte",
                "reply_to": one,
            }),
        )
        .acting(owner),
        history_at(20),
    )
    .await;
    let message_three = append_history_message(
        fixture.store.as_ref(),
        "history:message:three",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": three,
                "chat": group,
                "text": "部署 the 脚本 before the latte",
            }),
        ),
        history_at(30),
    )
    .await;
    let message_four = append_history_message(
        fixture.store.as_ref(),
        "history:message:four",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": four, "chat": group, "text": r#"mocha 100%_raw\path "quoted" 部署中"#}),
        ),
        history_at(40),
    )
    .await;
    let message_five = append_history_message(
        fixture.store.as_ref(),
        "history:message:five",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            json!({"message": five, "chat": group, "text": "blue skies ahead"}),
        )
        .acting(owner),
        history_at(50),
    )
    .await;
    // Matching words in another Conversation must never leak into search,
    // window, or Thread-activity queries on either backend.
    let _other_message = append_history_message(
        fixture.store.as_ref(),
        "history:message:other",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": decoy, "chat": other_group, "text": "Blue latte elsewhere"}),
        ),
        history_at(60),
    )
    .await;
    fixture.rebuild_projections().await;
    (
        fixture,
        HistoryContract {
            chat: group,
            thread_one: one,
            thread_two: three,
            message_one,
            message_two,
            message_three,
            message_four,
            message_five,
        },
    )
}

/// Returns one Group's Thread activity at one cursor (order unspecified).
async fn group_activity(store: &Store, group: Id, max_seq: Seq) -> Vec<(Id, Seq, u32)> {
    store
        .reader()
        .group_thread_activity(crate::store::read::ThreadActivityRequest { group, max_seq })
        .await
        .unwrap()
        .into_iter()
        .map(|activity| (activity.thread, activity.last_seq, activity.reply_count))
        .collect()
}

/// A Message whose File name holds the words matches even when its text does
/// not, and one page never skips the carrier.
async fn history_search_matches_a_file_name_on_its_carrier<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let group = Id::new();
    let other_group = Id::new();
    let file = Id::new();
    let one = Id::new();
    let two = Id::new();
    let three = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "history:file:setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Files"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": other_group, "owner": owner, "name": "OtherFiles"}),
                    ),
                ],
            )
            .with_at(history_at(0)),
        )
        .await
        .unwrap();
    let _message_one = append_history_message(
        fixture.store.as_ref(),
        "history:file:one",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": one, "chat": group, "text": "an attachment follows"}),
        ),
        history_at(10),
    )
    .await;
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "history:file:added",
                vec![EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file,
                        "chat": group,
                        "name": "quarterly-blue-latte-notes.md",
                        "media_type": "text/markdown",
                        "size": 12,
                        "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                    }),
                )],
            )
            .with_at(history_at(20)),
        )
        .await
        .unwrap();
    let message_two = append_history_message(
        fixture.store.as_ref(),
        "history:file:two",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": two, "chat": group, "text": "the attachment is here", "file": file}),
        ),
        history_at(30),
    )
    .await;
    let message_three = append_history_message(
        fixture.store.as_ref(),
        "history:file:three",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": three, "chat": group, "text": "blue latte without a file"}),
        ),
        history_at(40),
    )
    .await;
    // Reusing the same File id in another Conversation overwrites single-key
    // `files` but must leave `file_scopes` intact for `group`.
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "history:file:reused",
                vec![EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file,
                        "chat": other_group,
                        "name": "unrelated.txt",
                        "media_type": "text/plain",
                        "size": 12,
                        "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                    }),
                )],
            )
            .with_at(history_at(45)),
        )
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let max = fixture.store.last_seq().await.unwrap();

    // The carrier matches through its File name, newest first with the text
    // match after it.
    let request = history_search(group, max, &["blue", "latte"]);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [message_three, message_two]
    );
    // Cross-field splits (one word only in text, one only in filename) do not
    // match on either backend.
    let request = history_search(group, max, &["attachment", "notes"]);
    assert!(
        search_history(fixture.store.as_ref(), request)
            .await
            .is_empty()
    );
    // The carrier answers with its File so the Model can name it.
    let matches = fixture
        .store
        .reader()
        .search_conversation_history(history_search(group, max, &["notes"]))
        .await
        .unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].seq, message_two);
    assert_eq!(matches[0].file, Some(file));

    // A page never skips the carrier: the limit keeps the newest, and the
    // cursor reads the older carrier.
    let mut request = history_search(group, max, &["blue", "latte"]);
    request.limit = 1;
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [message_three]
    );
    let mut request = history_search(group, max, &["blue", "latte"]);
    request.limit = 1;
    request.before_seq = Some(message_three);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [message_two]
    );
}

/// Every `files_json` element participates in filename search, while the
/// legacy `file_id` remains a fallback and File search keeps the oldest carrier.
async fn history_and_file_search_resolve_every_attachment<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let group = Id::new();
    let first = Id::new();
    let second = Id::new();
    let carrier = Id::new();
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "history:multi-file:setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "MultiFile"}),
                    ),
                ],
            )
            .with_at(history_at(0)),
        )
        .await
        .unwrap();
    for (file, name, at) in [(first, "first.txt", 10), (second, "second-needle.txt", 20)] {
        fixture
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("history:multi-file:added:{file}"),
                    vec![EventDraft::new(
                        EventKind::FileAdded,
                        Author::User(owner),
                        json!({
                            "file": file,
                            "chat": group,
                            "name": name,
                            "media_type": "text/plain",
                            "size": 7,
                            "sha256": sha,
                        }),
                    )],
                )
                .with_at(history_at(at)),
            )
            .await
            .unwrap();
    }
    let carrier_seq = append_history_message(
        fixture.store.as_ref(),
        "history:multi-file:message",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": carrier,
                "chat": group,
                "text": "attached",
                "file": first,
                "files": [first, second],
            }),
        )
        .at_version(5),
        history_at(30),
    )
    .await;
    fixture.rebuild_projections().await;
    let max = fixture.store.last_seq().await.unwrap();

    let matches = fixture
        .store
        .reader()
        .search_conversation_history(history_search(group, max, &["needle"]))
        .await
        .unwrap();
    assert_eq!(matches.len(), 1, "the second filename finds its carrier");
    assert_eq!(matches[0].id, carrier);
    assert_eq!(matches[0].seq, carrier_seq);
    assert_eq!(matches[0].file_ids(), vec![first, second]);

    let found = fixture
        .store
        .reader()
        .search_files("needle", &[group], None, None, 10)
        .await
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].file.id, second);
    assert_eq!(
        found[0].carrier.as_ref().map(|message| message.id),
        Some(carrier),
        "File search resolves a carrier through files_json"
    );
    assert_eq!(
        found[0]
            .carrier
            .as_ref()
            .map(neha_record::state::MessageView::file_ids),
        Some(vec![first, second])
    );

    let files_only_carrier = Id::new();
    append_history_message(
        fixture.store.as_ref(),
        "history:multi-file:files-only",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": files_only_carrier,
                "chat": group,
                "text": "attached too",
                "files": [second],
            }),
        )
        .at_version(5),
        history_at(40),
    )
    .await;
    fixture.rebuild_projections().await;

    let found = fixture
        .store
        .reader()
        .search_files("needle", &[group], None, None, 10)
        .await
        .unwrap();
    assert_eq!(
        found[0].carrier.as_ref().map(|message| message.id),
        Some(carrier),
        "File search keeps the oldest carrier through files_json"
    );

    let message_hits = fixture
        .store
        .reader()
        .search_messages("attached", &[group], true, None, None, 10)
        .await
        .unwrap();
    assert_eq!(
        message_hits
            .iter()
            .map(|message| message.id)
            .collect::<Vec<_>>(),
        vec![files_only_carrier, carrier],
        "a files-only Message search accepts the additive files_json list"
    );
}

async fn history_thread_activity_stops_at_the_cutoff<F: ContractFixture>() {
    let (fixture, history) = seed_history::<F>().await;
    let group = history.chat;
    let max = fixture.store.last_seq().await.unwrap();

    // One root and one reply in the first Thread; each later root starts its
    // own Thread.
    let activity = group_activity(fixture.store.as_ref(), group, max).await;
    assert!(
        activity
            .iter()
            .any(|(thread, seq, count)| *thread == history.thread_one
                && *seq == history.message_two
                && *count == 1),
        "the first Thread holds its reply: {activity:?}"
    );
    assert!(
        activity
            .iter()
            .any(|(thread, seq, count)| *thread == history.thread_two
                && *seq == history.message_three
                && *count == 0),
        "the second Thread holds its root: {activity:?}"
    );
    assert_eq!(
        activity.len(),
        4,
        "every Thread root is listed: {activity:?}"
    );

    // A bound before the reply shows the Thread's older state, and a Thread
    // that did not exist yet is absent.
    let activity = group_activity(fixture.store.as_ref(), group, history.message_one).await;
    assert_eq!(
        activity,
        [(history.thread_one, history.message_one, 0)],
        "only the first Thread existed at the earlier cursor"
    );
    let activity = group_activity(fixture.store.as_ref(), group, history.message_three).await;
    assert!(
        activity
            .iter()
            .any(|(thread, seq, count)| *thread == history.thread_one
                && *seq == history.message_two
                && *count == 1),
        "the reply stays inside the bound: {activity:?}"
    );
    assert!(
        activity
            .iter()
            .any(|(thread, seq, _)| *thread == history.thread_two && *seq == history.message_three),
        "the second Thread's root is inside the bound: {activity:?}"
    );
    assert_eq!(
        activity.len(),
        2,
        "Threads recorded after the bound are absent: {activity:?}"
    );
}

fn history_search(chat: Id, max_seq: Seq, terms: &[&str]) -> HistorySearchRequest {
    HistorySearchRequest {
        chat,
        terms: terms.iter().map(|term| (*term).to_owned()).collect(),
        thread: None,
        author: None,
        since: None,
        until: None,
        before_seq: None,
        max_seq,
        limit: 20,
    }
}

async fn search_history(store: &Store, request: HistorySearchRequest) -> Vec<Seq> {
    store
        .reader()
        .search_conversation_history(request)
        .await
        .unwrap()
        .into_iter()
        .map(|message| message.seq)
        .collect()
}

fn history_window(chat: Id, max_seq: Seq, limit: usize) -> HistoryWindowRequest {
    HistoryWindowRequest {
        chat,
        thread: None,
        around_seq: None,
        after_seq: None,
        before_seq: None,
        max_seq,
        limit,
    }
}

async fn read_history(store: &Store, request: HistoryWindowRequest) -> Vec<Seq> {
    store
        .reader()
        .read_conversation_window(request)
        .await
        .unwrap()
        .into_iter()
        .map(|message| message.seq)
        .collect()
}

async fn history_search_holds_every_word_author_time_and_cursor<F: ContractFixture>() {
    let (fixture, history) = seed_history::<F>().await;
    let chat = history.chat;
    let max = fixture.store.last_seq().await.unwrap();

    // Every word must appear; the newest match comes first.
    let request = history_search(chat, max, &["blue", "latte"]);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_two, history.message_one]
    );
    let request = history_search(chat, max, &["latte"]);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [
            history.message_three,
            history.message_two,
            history.message_one
        ]
    );
    // No Message holds both words, so the AND fails even though each matches.
    let request = history_search(chat, max, &["blue", "mocha"]);
    assert!(
        search_history(fixture.store.as_ref(), request)
            .await
            .is_empty()
    );
    // Two-character words bypass the trigram prefilter and still match.
    let request = history_search(chat, max, &["部署", "脚本"]);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_three, history.message_two]
    );
    // LIKE wildcards, backslashes, quotes, and 3-char CJK trigrams match
    // literally on both SQLite FTS5 and PostgreSQL.
    let request = history_search(chat, max, &[r#"100%_raw\path"#, r#""quoted""#, "部署中"]);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_four]
    );
    // Unescaped `%` or `_` would match "blue" in message_one/two/five.
    for literal in ["bl%e", "bl_e"] {
        let request = history_search(chat, max, &[literal]);
        assert!(
            search_history(fixture.store.as_ref(), request)
                .await
                .is_empty(),
            "literal wildcard {literal:?} must not match as a LIKE pattern"
        );
    }

    // One writer kind at a time.
    let mut request = history_search(chat, max, &["blue"]);
    request.author = Some(HistoryAuthor::Bot);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_five, history.message_two]
    );
    let mut request = history_search(chat, max, &["blue"]);
    request.author = Some(HistoryAuthor::User);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_one]
    );

    // One Thread at a time.
    let mut request = history_search(chat, max, &["latte"]);
    request.thread = Some(history.thread_one);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_two, history.message_one]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.thread = Some(history.thread_two);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_three]
    );

    // Time bounds are inclusive microseconds.
    let mut request = history_search(chat, max, &["latte"]);
    request.since = Some(history_at(20));
    request.until = Some(history_at(30));
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_three, history.message_two]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.until = Some(history_at(10));
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_one]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.since = Some(history_at(30));
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_three]
    );

    // `before_seq` is strictly older; the Run cutoff is inclusive.
    let mut request = history_search(chat, max, &["latte"]);
    request.before_seq = Some(history.message_two);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_one]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.before_seq = Some(history.message_three);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_two, history.message_one]
    );
    let request = history_search(chat, history.message_two, &["latte"]);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_two, history.message_one]
    );
    let request = history_search(chat, history.message_one, &["latte"]);
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_one]
    );

    // The limit keeps the newest matches.
    let mut request = history_search(chat, max, &["latte"]);
    request.limit = 1;
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_three]
    );
    let mut request = history_search(chat, max, &["latte"]);
    request.limit = 2;
    assert_eq!(
        search_history(fixture.store.as_ref(), request).await,
        [history.message_three, history.message_two]
    );
}

async fn history_window_reads_around_after_before_and_the_cutoff<F: ContractFixture>() {
    let (fixture, history) = seed_history::<F>().await;
    let chat = history.chat;
    let max = fixture.store.last_seq().await.unwrap();

    // Around: half at or before the centre, the rest after it, ascending.
    let mut request = history_window(chat, max, 4);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [
            history.message_one,
            history.message_two,
            history.message_three,
            history.message_four
        ]
    );
    let mut request = history_window(chat, max, 3);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [
            history.message_two,
            history.message_three,
            history.message_four
        ]
    );
    // A one-Message window still holds the centre.
    let mut request = history_window(chat, max, 1);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [history.message_two]
    );
    let mut request = history_window(chat, max, 4);
    request.around_seq = Some(history.message_two);
    request.thread = Some(history.thread_one);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [history.message_one, history.message_two]
    );

    // After, ascending, optionally bounded above.
    let mut request = history_window(chat, max, 2);
    request.after_seq = Some(history.message_one);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [history.message_two, history.message_three]
    );
    let mut request = history_window(chat, max, 10);
    request.after_seq = Some(history.message_one);
    request.before_seq = Some(history.message_four);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [history.message_two, history.message_three]
    );

    // Before: the newest rows ending at the cursor, ascending.
    let mut request = history_window(chat, max, 2);
    request.before_seq = Some(history.message_three);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [history.message_one, history.message_two]
    );
    // Neither cursor: the newest Messages, ascending.
    let request = history_window(chat, max, 2);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [history.message_four, history.message_five]
    );

    // The Run cutoff bounds every window shape.
    let mut request = history_window(chat, history.message_three, 10);
    request.after_seq = Some(history.message_one);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [history.message_two, history.message_three]
    );
    let mut request = history_window(chat, history.message_three, 4);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [
            history.message_one,
            history.message_two,
            history.message_three
        ]
    );
    // A cutoff before the centre reads the last Messages before it.
    let mut request = history_window(chat, history.message_one, 4);
    request.around_seq = Some(history.message_two);
    assert_eq!(
        read_history(fixture.store.as_ref(), request).await,
        [history.message_one]
    );
}

async fn unsynced_deployment_spend_tracks_only_unsynced_deployment_rows<F: ContractFixture>() {
    let fixture = F::open().await;
    let user = Id::new();
    let provider = Id::new();
    let now = Timestamp::now();
    let row = |id: Id, scope, cost, synced| neha_record::store::rows::UsageRecordRow {
        id,
        idempotency_key: format!("contract:{id}"),
        created_at: now.as_microseconds(),
        month_key: now.utc_month_key(),
        day_key: now.date(),
        acting_user_id: user,
        bot_id: None,
        bot_name: None,
        run_id: None,
        call_kind: neha::usage::UsageCallKind::Chat,
        provider_scope: scope,
        provider_id: provider,
        provider_name: "Hosted".to_owned(),
        model_name: "hosted-pro".to_owned(),
        usage: neha::usage::Usage {
            uncached_input: 1_000,
            output: 500,
            ..neha::usage::Usage::default()
        },
        cost_micro_usd: cost,
        cache_savings_micro_usd: 0,
        pricing_status: neha::usage::PricingStatus::Priced,
        deployment_synced: synced,
    };

    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd(None)
            .await
            .unwrap(),
        0
    );
    let dep_unsynced_1 = Id::new();
    let dep_unsynced_2 = Id::new();
    let dep_synced = Id::new();
    let space_unsynced = Id::new();
    let personal_unsynced = Id::new();
    for entry in [
        row(
            dep_unsynced_1,
            neha::usage::ProviderScope::Deployment,
            120_000,
            false,
        ),
        row(
            dep_unsynced_2,
            neha::usage::ProviderScope::Deployment,
            80_000,
            false,
        ),
        row(
            dep_synced,
            neha::usage::ProviderScope::Deployment,
            500_000,
            true,
        ),
        row(
            space_unsynced,
            neha::usage::ProviderScope::Space,
            300_000,
            false,
        ),
        row(
            personal_unsynced,
            neha::usage::ProviderScope::Personal,
            400_000,
            false,
        ),
    ] {
        fixture.store.record_usage(&entry).await.unwrap();
    }
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd(None)
            .await
            .unwrap(),
        200_000
    );
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd(Some(user))
            .await
            .unwrap(),
        200_000
    );
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd(Some(Id::new()))
            .await
            .unwrap(),
        0
    );

    fixture
        .store
        .mark_deployment_usage_synced(dep_unsynced_1)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd(None)
            .await
            .unwrap(),
        80_000
    );

    fixture
        .store
        .mark_deployment_usage_synced(dep_unsynced_2)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd(None)
            .await
            .unwrap(),
        0
    );
}

fn billing_row(
    user: Id,
    provider: Id,
    run: Option<Id>,
    scope: neha::usage::ProviderScope,
    cost: u64,
    pricing: neha::usage::PricingStatus,
    created_at: i64,
) -> neha_record::store::rows::UsageRecordRow {
    neha_record::store::rows::UsageRecordRow {
        id: Id::new(),
        idempotency_key: format!("contract:billing:{}", Id::new()),
        created_at,
        month_key: "2026-12".to_owned(),
        day_key: "2026-12-10".to_owned(),
        acting_user_id: user,
        bot_id: None,
        bot_name: None,
        run_id: run,
        call_kind: neha::usage::UsageCallKind::Chat,
        provider_scope: scope,
        provider_id: provider,
        provider_name: "Provider".to_owned(),
        model_name: "model".to_owned(),
        usage: neha::usage::Usage {
            uncached_input: 100,
            output: 50,
            ..neha::usage::Usage::default()
        },
        cost_micro_usd: cost,
        cache_savings_micro_usd: cost / 10,
        pricing_status: pricing,
        deployment_synced: false,
    }
}

fn compute_billing_row(
    owner: Id,
    computer: Id,
    session: &str,
    scope: neha_record::store::rows::ComputeBillingScope,
    cost: u64,
    synced: bool,
    created_at: i64,
) -> neha_record::store::rows::ComputeUsageRecordRow {
    neha_record::store::rows::ComputeUsageRecordRow {
        id: Id::new(),
        idempotency_key: format!("compute:contract:{session}:0"),
        created_at,
        month_key: "2026-12".to_owned(),
        day_key: "2026-12-10".to_owned(),
        owner_user_id: owner,
        computer_id: computer,
        computer_name: "Default Computer".to_owned(),
        is_default: true,
        session_id: session.to_owned(),
        slice_index: 0,
        duration_seconds: 60,
        billing_scope: scope,
        rate_micro_usd_per_hour: 60_000,
        cost_micro_usd: cost,
        deployment_synced: synced,
    }
}

/// The Hosted Compute ledger keeps its idempotency key, merges with Model
/// spend in the month and unsynced sums, and marks Deployment rows synced.
async fn compute_ledger_merges_monthly_and_unsynced_spend<F: ContractFixture>() {
    use neha_record::store::rows::ComputeBillingScope;

    let fixture = F::open().await;
    let user = Id::new();
    let other_user = Id::new();
    let provider = Id::new();
    let model_space = billing_row(
        user,
        provider,
        None,
        neha::usage::ProviderScope::Space,
        100,
        neha::usage::PricingStatus::Priced,
        1_800_000_000_000_000,
    );
    let model_deployment_unsynced = billing_row(
        user,
        provider,
        None,
        neha::usage::ProviderScope::Deployment,
        200,
        neha::usage::PricingStatus::Priced,
        1_800_000_001_000_000,
    );
    let compute_deployment_unsynced = compute_billing_row(
        user,
        Id::new(),
        "session-a",
        ComputeBillingScope::Deployment,
        50,
        false,
        1_800_000_002_000_000,
    );
    let compute_space = compute_billing_row(
        user,
        Id::new(),
        "session-b",
        ComputeBillingScope::Space,
        30,
        true,
        1_800_000_003_000_000,
    );
    let compute_other = compute_billing_row(
        other_user,
        Id::new(),
        "session-c",
        ComputeBillingScope::Deployment,
        40,
        true,
        1_800_000_004_000_000,
    );
    for row in [&model_space, &model_deployment_unsynced] {
        fixture.store.record_usage(row).await.unwrap();
    }
    for row in [&compute_deployment_unsynced, &compute_space, &compute_other] {
        fixture
            .store
            .record_compute_usage(row.clone())
            .await
            .unwrap();
    }
    // A repeated idempotency key is the same ledger row, not a second charge.
    fixture
        .store
        .record_compute_usage(compute_deployment_unsynced.clone())
        .await
        .unwrap();

    let all = fixture
        .store
        .compute_usage_records(None, None)
        .await
        .unwrap();
    assert_eq!(
        all.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![
            compute_deployment_unsynced.id,
            compute_space.id,
            compute_other.id
        ]
    );
    assert_eq!(
        fixture
            .store
            .compute_usage_records(None, Some(user))
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        fixture
            .store
            .compute_usage_records(Some(compute_space.created_at), None)
            .await
            .unwrap()
            .len(),
        2
    );

    // SQL aggregate `compute_totals_by_member` matches the in-memory reference exact totals.
    let totals_all = fixture.store.compute_totals_by_member(None).await.unwrap();
    assert_eq!(
        totals_all,
        neha_record::billing::compute_totals_by_member(&all)
    );
    let since_rows = fixture
        .store
        .compute_usage_records(Some(compute_space.created_at), None)
        .await
        .unwrap();
    let totals_since = fixture
        .store
        .compute_totals_by_member(Some(compute_space.created_at))
        .await
        .unwrap();
    assert_eq!(
        totals_since,
        neha_record::billing::compute_totals_by_member(&since_rows)
    );

    // Space-shared Model spend (excluding Deployment-scoped rows) + Compute (when include_compute is true).
    assert_eq!(
        fixture
            .store
            .member_month_space_spend(user, "2026-12", true)
            .await
            .unwrap(),
        180
    );
    assert_eq!(
        fixture
            .store
            .member_month_space_spend(user, "2026-12", false)
            .await
            .unwrap(),
        100
    );
    let by_member = fixture
        .store
        .all_members_month_space_spend("2026-12", true)
        .await
        .unwrap();
    assert_eq!(by_member.get(&user), Some(&180));
    assert_eq!(by_member.get(&other_user), Some(&40));
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd(None)
            .await
            .unwrap(),
        250
    );
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd(Some(user))
            .await
            .unwrap(),
        250
    );
    let unsynced_compute = fixture.store.unsynced_compute_usage().await.unwrap();
    assert_eq!(unsynced_compute.len(), 1);
    assert_eq!(
        unsynced_compute
            .iter()
            .map(|row| row.cost_micro_usd)
            .sum::<u64>(),
        50
    );

    fixture
        .store
        .mark_compute_usage_synced(compute_deployment_unsynced.id)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .unsynced_deployment_spend_micro_usd(None)
            .await
            .unwrap(),
        200
    );
    assert!(
        fixture
            .store
            .unsynced_compute_usage()
            .await
            .unwrap()
            .is_empty()
    );

    // A legal hourly rate and a delayed slice exceed int32. A 32-bit column
    // would silently clamp the immutable row; the exact u64 must round-trip.
    let mut large = compute_billing_row(
        user,
        Id::new(),
        "session-large",
        ComputeBillingScope::Space,
        6_442_500_000,
        true,
        1_800_000_005_000_000,
    );
    large.slice_index = 3_000_000_000;
    large.duration_seconds = 7_731;
    large.rate_micro_usd_per_hour = 3_000_000_000;
    fixture
        .store
        .record_compute_usage(large.clone())
        .await
        .unwrap();
    let stored = fixture
        .store
        .compute_usage_records(None, Some(user))
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == large.id)
        .expect("the large Hosted Compute row");
    assert_eq!(stored.slice_index, 3_000_000_000);
    assert_eq!(stored.duration_seconds, 7_731);
    assert_eq!(stored.rate_micro_usd_per_hour, 3_000_000_000);
    assert_eq!(stored.cost_micro_usd, 6_442_500_000);
}

/// The immutable usage ledger, its aggregates, and the quota configuration are
/// byte-for-byte backend-neutral through the shared record contract.
async fn billing_ledger_aggregates_and_quota_configuration<F: ContractFixture>() {
    use neha::surface::MemberQuotaMode;
    use neha::usage::{PricingStatus, ProviderScope};
    use neha_record::store::rows::{StoredMemberQuota, StoredQuotaPolicy};

    let fixture = F::open().await;
    let user = Id::new();
    let other_user = Id::new();
    let provider = Id::new();
    let run_a = Id::new();
    let run_b = Id::new();
    let first = billing_row(
        user,
        provider,
        Some(run_a),
        ProviderScope::Space,
        100,
        PricingStatus::Priced,
        1_800_000_000_000_000,
    );
    let second = billing_row(
        user,
        provider,
        Some(run_a),
        ProviderScope::Deployment,
        250,
        PricingStatus::Unpriced,
        1_800_000_001_000_000,
    );
    let third = billing_row(
        other_user,
        provider,
        Some(run_b),
        ProviderScope::Personal,
        400,
        PricingStatus::Priced,
        1_800_000_002_000_000,
    );
    for row in [&first, &second, &third] {
        fixture.store.record_usage(row).await.unwrap();
    }
    // A repeated idempotency key is the same ledger row, not a second debit.
    fixture.store.record_usage(&second).await.unwrap();

    let all = fixture
        .store
        .usage_records(None, None, false)
        .await
        .unwrap();
    assert_eq!(
        all.iter().map(|row| row.id).collect::<Vec<_>>(),
        vec![first.id, second.id, third.id]
    );
    let space_provided = fixture
        .store
        .usage_records(Some(user), None, true)
        .await
        .unwrap();
    assert_eq!(space_provided.len(), 2, "personal rows are excluded");
    let since = fixture
        .store
        .usage_records(None, Some(third.created_at), false)
        .await
        .unwrap();
    assert_eq!(since.len(), 1);
    assert_eq!(since[0].id, third.id);

    // Space Member monthly limit tracks Space-scoped Providers only (never Deployment or Personal).
    assert_eq!(
        fixture
            .store
            .member_month_space_spend(user, "2026-12", true)
            .await
            .unwrap(),
        100
    );
    let by_member = fixture
        .store
        .all_members_month_space_spend("2026-12", true)
        .await
        .unwrap();
    assert_eq!(by_member.get(&user), Some(&100));
    assert_eq!(
        by_member.get(&other_user),
        None,
        "personal spend is not Member Space spend"
    );

    let costs = fixture
        .store
        .run_costs(&[run_a, run_b, Id::new()])
        .await
        .unwrap();
    let run_a_costs = costs.get(&run_a).expect("Run A costs");
    assert_eq!(run_a_costs.cost_micro_usd, 350);
    assert_eq!(run_a_costs.cache_savings_micro_usd, 35);
    assert_eq!(run_a_costs.unpriced_calls, 1);
    assert_eq!(
        run_a_costs.provider_scope,
        Some(ProviderScope::Deployment),
        "the ledger reports the lexicographically first scope"
    );
    assert_eq!(
        costs.get(&run_b).expect("Run B costs").provider_scope,
        Some(ProviderScope::Personal)
    );

    assert_eq!(
        fixture.store.quota_policy().await.unwrap(),
        StoredQuotaPolicy::default()
    );
    let policy = StoredQuotaPolicy {
        default_monthly_limit_micro_usd: Some(12_000_000),
        default_deployment_model: Some(Id::new()),
        updated_at: 1_800_000_003_000_000,
        updated_by: Some(user),
    };
    fixture.store.set_quota_policy(&policy).await.unwrap();
    assert_eq!(fixture.store.quota_policy().await.unwrap(), policy);

    let quota = StoredMemberQuota {
        user_id: other_user,
        mode: MemberQuotaMode::Custom,
        monthly_limit_micro_usd: Some(3_000_000),
        updated_at: 1_800_000_004_000_000,
        updated_by: user,
    };
    fixture.store.set_member_quota(&quota).await.unwrap();
    assert_eq!(fixture.store.member_quotas().await.unwrap(), vec![quota]);
    fixture.store.delete_member_quota(other_user).await.unwrap();
    assert!(fixture.store.member_quotas().await.unwrap().is_empty());
}

/// Schema 69 Bot cost totals: an inserted ledger row moves the summary once,
/// a repeated idempotency key never counts twice, Bot-less rows stay out, and
/// a projection rebuild lands on the same summary.
async fn bot_usage_cost_totals_follow_recorded_ledger<F: ContractFixture>() {
    use neha::usage::{PricingStatus, ProviderScope, UsageCallKind};

    let fixture = F::open().await;
    let user = Id::new();
    let bot = Id::new();
    let provider = Id::new();
    let now = 1_800_000_000_000_000_i64;
    const DAY: i64 = 24 * 60 * 60 * 1_000_000;
    let row = |key: &str, bot_id: Option<Id>, created_at: i64, cost: u64, savings: u64| {
        neha_record::store::rows::UsageRecordRow {
            id: Id::new(),
            idempotency_key: key.to_owned(),
            created_at,
            month_key: "2026-12".to_owned(),
            day_key: "2026-12-10".to_owned(),
            acting_user_id: user,
            bot_id,
            bot_name: bot_id.map(|_| "Scout".to_owned()),
            run_id: None,
            call_kind: UsageCallKind::Chat,
            provider_scope: ProviderScope::Space,
            provider_id: provider,
            provider_name: "Provider".to_owned(),
            model_name: "model".to_owned(),
            usage: Usage::default(),
            cost_micro_usd: cost,
            cache_savings_micro_usd: savings,
            pricing_status: PricingStatus::Priced,
            deployment_synced: false,
        }
    };
    for entry in [
        row("cost-old", Some(bot), now - 31 * DAY, 100, 10),
        row("cost-recent", Some(bot), now - DAY, 400, 40),
        // The same ledger row recorded twice is one call, not two.
        row("cost-recent", Some(bot), now - DAY, 400, 40),
        // A call without a Bot has no Bot cost summary.
        row("cost-unattributed", None, now - DAY, 50, 5),
    ] {
        fixture.store.record_usage(&entry).await.unwrap();
    }
    let expected = neha_record::store::rows::BotCostTotals {
        total_cost_micro_usd: 500,
        last_30_days_cost_micro_usd: 400,
        last_7_days_cost_micro_usd: 400,
        total_deployment_cost_micro_usd: 0,
        last_30_days_deployment_cost_micro_usd: 0,
        last_7_days_deployment_cost_micro_usd: 0,
        cache_savings_micro_usd: 50,
    };
    let costs = fixture
        .store
        .bot_usage_costs(user, None, now)
        .await
        .unwrap();
    assert_eq!(costs.len(), 1, "only the Bot-bearing ledger row counts");
    assert_eq!(costs[&bot], expected);

    fixture.rebuild_projections().await;
    assert_eq!(
        fixture
            .store
            .bot_usage_costs(user, Some(bot), now)
            .await
            .unwrap()
            .get(&bot),
        Some(&expected),
        "the rebuild derives the same cost totals from the ledger"
    );
}

/// A Message's whole File list survives the projection and loads into one
/// history snapshot, which is what the Model reads for that Message.
async fn projection_reads_serve_every_file_of_a_message<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let command = Id::new();
    let run = Id::new();
    let first = Id::new();
    let second = Id::new();
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "reads:message-files",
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
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": first,
                        "chat": chat,
                        "name": "first.txt",
                        "media_type": "text/plain",
                        "size": 3,
                        "sha256": sha,
                    }),
                ),
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": second,
                        "chat": chat,
                        "name": "second.pdf",
                        "media_type": "application/pdf",
                        "size": 4,
                        "sha256": sha,
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": message,
                        "chat": chat,
                        "text": "both",
                        "file": first,
                        "files": [first, second],
                    }),
                )
                .at_version(5),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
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
                        "command": command,
                        "message": message,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();
    let messages = reader
        .messages_after(chat, None, Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].file, Some(first));
    assert_eq!(messages[0].files, vec![first, second]);
    let scoped = reader
        .files_in_scope(chat, vec![first, second])
        .await
        .unwrap();
    assert_eq!(
        scoped.keys().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([first, second])
    );

    let cutoff = fixture.store.last_seq().await.unwrap();
    let snapshot = reader
        .history_snapshot(HistoryRequest {
            run,
            chat,
            thread: None,
            group: false,
            bot,
            acting: owner,
            after: Seq::ZERO,
            cutoff,
            run_seq: cutoff,
            subagent: None,
            message_ids: Vec::new(),
            run_ids: Vec::new(),
            include_subagent_catalog: false,
        })
        .await
        .unwrap();
    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(snapshot.files.len(), 2);
    assert_eq!(
        snapshot.model_text(&snapshot.messages[0]),
        format!(
            "both\n\n\
             [File id={first} name=\"first.txt\" type=text/plain size=3]\n\
             [File id={second} name=\"second.pdf\" type=application/pdf size=4]"
        )
    );
}

/// A queued `ProcessEvent` Run excludes `Author::User` Messages posted after
/// `run.seq` while still reading prior Bot replies up to `cutoff`, identically
/// on SQLite and PostgreSQL.
async fn process_event_history_snapshot_excludes_later_user_messages<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let m_anchor = Id::new();
    let m_later_user = Id::new();
    let m_later_bot = Id::new();
    let r_prior = Id::new();
    let r_proc = Id::new();
    let cmd_prior = Id::new();
    let cmd_proc = Id::new();

    fixture
        .store
        .append(AppendRequest::new(
            cmd_prior,
            "reads:proc-event-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer": computer, "owner": owner, "kind": "managed", "workspace": "/tmp/ws"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot": bot, "owner": owner, "name": "Dev", "chat": chat, "computer": computer}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m_anchor, "chat": chat, "text": "anchor request"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_prior, "bot": bot, "chat": chat, "command": cmd_prior, "message": m_anchor}),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    // Queue `ProcessEvent` Run before the newer User message arrives.
    fixture
        .store
        .append(AppendRequest::new(
            cmd_proc,
            "reads:proc-event-queue",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": r_proc,
                        "bot": bot,
                        "chat": chat,
                        "command": cmd_proc,
                        "message": m_anchor,
                        "origin": neha::record::RunOrigin::ProcessEvent,
                        "allow_silent": true,
                        "input": "[background process proc-1]\nStatus: exited(0)",
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let proc_seq = fixture.store.last_seq().await.unwrap();

    // Later User message queued after `r_proc`, plus an earlier Run's Bot reply.
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "reads:proc-event-later",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": m_later_user, "chat": chat, "text": "separate user prompt"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message": m_later_bot, "chat": chat, "text": "prior run reply", "run": r_prior}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_proc, "bot": bot, "chat": chat, "command": cmd_proc, "message": m_anchor}),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let cutoff = fixture.store.last_seq().await.unwrap();
    fixture.rebuild_projections().await;

    let snapshot = fixture
        .store
        .reader()
        .history_snapshot(HistoryRequest {
            run: r_proc,
            chat,
            thread: None,
            group: false,
            bot,
            acting: owner,
            after: Seq::ZERO,
            cutoff,
            run_seq: proc_seq,
            subagent: None,
            message_ids: Vec::new(),
            run_ids: Vec::new(),
            include_subagent_catalog: false,
        })
        .await
        .unwrap();
    let ids: Vec<Id> = snapshot.messages.iter().map(|m| m.id).collect();
    assert!(ids.contains(&m_anchor));
    assert!(ids.contains(&m_later_bot));
    assert!(
        !ids.contains(&m_later_user),
        "SQL history_snapshot must exclude User Messages posted after ProcessEvent run.seq"
    );
}

/// Every core `ReadRequest` variant the client path uses returns the rows the
/// append-only record describes, identically on SQLite and PostgreSQL.
async fn projection_reads_serve_the_recorded_corpus<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let message_one = Id::new();
    let message_two = Id::new();
    let file = Id::new();
    let task = Id::new();
    let run = Id::new();
    let page = Id::new();
    let computer = Id::new();
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "reads:corpus",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Reads"}),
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
                        "chat": group,
                    }),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message_one, "chat": group, "text": "first"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": message_two,
                        "chat": group,
                        "text": "second",
                        "reply_to": message_one,
                    }),
                ),
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": file,
                        "chat": group,
                        "name": "report.csv",
                        "media_type": "text/csv",
                        "size": 7,
                        "sha256": sha,
                    }),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": task,
                        "group": group,
                        "root_message": message_one,
                        "owner": owner,
                        "tags": [],
                        "needs": [],
                        "state": "ready",
                    }),
                ),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": message_one,
                    }),
                )
                .acting(owner),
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
                    EventKind::PageSaved,
                    Author::Bot(bot),
                    json!({
                        "page": page,
                        "version": 1,
                        "media_type": "text/html",
                        "size": 5,
                        "sha256": sha,
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    let messages = reader
        .messages_after(group, None, Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|message| message.id)
            .collect::<Vec<_>>(),
        vec![message_one, message_two]
    );
    assert_eq!(messages[1].reply_to, Some(message_one));

    let threads = reader.threads_for_group(group).await.unwrap();
    assert_eq!(
        threads
            .iter()
            .map(|thread| thread.thread.id)
            .collect::<Vec<_>>(),
        vec![message_one],
        "the reply folds into its anchor Message's Thread"
    );
    assert_eq!(threads[0].thread.reply_count, 1);

    let files = reader.files_page(group, None, 10).await.unwrap();
    assert_eq!(
        files.iter().map(|file| file.id).collect::<Vec<_>>(),
        vec![file]
    );
    assert_eq!(files[0].name, "report.csv");

    let tasks = reader.tasks_for_groups(&[group], false).await.unwrap();
    assert_eq!(
        tasks.iter().map(|task| task.task).collect::<Vec<_>>(),
        vec![task]
    );
    let ready = reader.tasks_for_groups(&[group], true).await.unwrap();
    assert_eq!(ready.len(), 1, "the ready Task remains readable");
    assert_eq!(reader.task_by_id(task).await.unwrap().unwrap().task, task);
    assert_eq!(
        reader
            .message_by_id(message_one)
            .await
            .unwrap()
            .unwrap()
            .text,
        "first"
    );
    let by_ids = reader
        .messages_by_ids(&[message_two, message_one, Id::new()])
        .await
        .unwrap();
    assert_eq!(
        by_ids.iter().map(|message| message.id).collect::<Vec<_>>(),
        vec![message_one, message_two]
    );
    assert_eq!(by_ids[0].text, "first");
    assert_eq!(by_ids[1].text, "second");
    assert!(reader.messages_by_ids(&[]).await.unwrap().is_empty());
    let stored_run = reader
        .run_by_id(run)
        .await
        .unwrap()
        .expect("the finished Run");
    assert_eq!(stored_run.status, neha::record::RunStatus::Succeeded);
    assert_eq!(reader.file_by_id(file).await.unwrap().unwrap().id, file);
    let stored_page = reader.page_by_id(page).await.unwrap().expect("the Page");
    assert_eq!(stored_page.id, page);
    assert_eq!(stored_page.title, "Report");
    let library = reader.page_library(bot).await.unwrap();
    assert_eq!(
        library.pages.iter().map(|page| page.id).collect::<Vec<_>>(),
        vec![page]
    );
}

/// A seq0 replay projects `page_public_links` from the public-link events
/// alone, identically on SQLite and PostgreSQL: an enable replaces the Page's
/// link, a revoke removes it only while it names the current token, events of
/// one replay batch coalesce in record order, and deleting the Page removes its
/// link. The reader answers one Page's link and the Space's whole list.
async fn page_public_links_follow_their_events_and_their_page<F: ContractFixture>() {
    let fixture = F::open().await;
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
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "links:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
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
        ))
        .await
        .unwrap();
    let reader = fixture.store.reader();
    fixture.rebuild_projections().await;
    assert!(
        reader.page_public_link(page).await.unwrap().is_none(),
        "a Page starts without a public link"
    );
    let append =
        |command: &str, drafts: Vec<EventDraft>| AppendRequest::new(Id::new(), command, drafts);
    let expected = |token_hash: &str, enabled_at: Timestamp, seq: i64| {
        Some(neha_record::store::PagePublicLinkRow {
            page,
            token_hash: token_hash.to_owned(),
            enabled_at,
            seq: Seq::from_i64(seq).unwrap(),
        })
    };

    fixture.rebuild_projections().await;
    // 1. An enable writes the link with the event's time and cursor.
    let first_at = Timestamp::from_microseconds(1_000_000_000).unwrap();
    fixture
        .store
        .append(append("links:enable", vec![enabled(page, &token('1'), owner)]).with_at(first_at))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let first = reader.page_public_link(page).await.unwrap();
    assert_eq!(first, expected(&token('1'), first_at, 8));

    fixture.rebuild_projections().await;
    // 2. A second enable replaces the link, and a late revoke that names the
    //    replaced token leaves the current link alone.
    let second_at = Timestamp::from_microseconds(2_000_000_000).unwrap();
    fixture
        .store
        .append(append("links:replace", vec![enabled(page, &token('2'), owner)]).with_at(second_at))
        .await
        .unwrap();
    fixture
        .store
        .append(append(
            "links:late-revoke",
            vec![revoked(page, &token('1'), owner)],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.page_public_link(page).await.unwrap(),
        expected(&token('2'), second_at, 9)
    );

    fixture.rebuild_projections().await;
    // 3. Inside one batch a revoke of the current token followed by an enable
    //    leaves the enabled link, and an enable followed by a revoke of that
    //    same token leaves nothing (the stored link goes with it).
    fixture
        .store
        .append(append(
            "links:revoke-then-enable",
            vec![
                revoked(page, &token('2'), owner),
                enabled(page, &token('3'), owner),
            ],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let third = reader
        .page_public_link(page)
        .await
        .unwrap()
        .expect("the re-enabled link");
    assert_eq!(third.token_hash, token('3'));
    fixture
        .store
        .append(append(
            "links:enable-then-revoke",
            vec![
                enabled(page, &token('4'), owner),
                revoked(page, &token('4'), owner),
            ],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert!(
        reader.page_public_link(page).await.unwrap().is_none(),
        "an enable and its revoke in one batch leave no link"
    );

    fixture.rebuild_projections().await;
    // 4. A revoke of the current token removes the stored link, and a revoke
    //    without any link is a harmless no-op.
    fixture
        .store
        .append(append(
            "links:enable-again",
            vec![enabled(page, &token('3'), owner)],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert!(reader.page_public_link(page).await.unwrap().is_some());
    fixture
        .store
        .append(append(
            "links:revoke",
            vec![revoked(page, &token('3'), owner)],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert!(reader.page_public_link(page).await.unwrap().is_none());
    fixture
        .store
        .append(append(
            "links:revoke-none",
            vec![revoked(page, &token('3'), owner)],
        ))
        .await
        .unwrap();
    assert!(reader.page_public_link(page).await.unwrap().is_none());

    fixture.rebuild_projections().await;
    // 5. Another Page's link is listed beside it, and deleting a Page removes
    //    its link with it.
    fixture
        .store
        .append(append(
            "links:two-pages",
            vec![
                enabled(page, &token('a'), owner),
                enabled(other_page, &token('b'), member),
            ],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let mut listed = reader.page_public_links().await.unwrap();
    listed.sort_by_key(|row| row.page);
    let mut pages = vec![other_page, page];
    pages.sort();
    assert_eq!(
        listed.iter().map(|row| row.page).collect::<Vec<_>>(),
        pages,
        "the listing names every Page that holds a link"
    );
    for row in &listed {
        assert_eq!(
            row.token_hash,
            if row.page == page {
                token('a')
            } else {
                token('b')
            }
        );
    }
    fixture
        .store
        .append(append(
            "links:delete-page",
            vec![EventDraft::new(
                EventKind::PageDeleted,
                Author::User(owner),
                json!({"page": page, "access": {"kind": "group"}}),
            )],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert!(
        reader.page_public_link(page).await.unwrap().is_none(),
        "a deleted Page takes its public link with it"
    );
    assert_eq!(reader.page_public_links().await.unwrap().len(), 1);

    // 6. A second replay from seq0 lands on the same rows.
    fixture.rebuild_projections().await;
    let rebuilt = reader.page_public_links().await.unwrap();
    assert_eq!(rebuilt.len(), 1);
    assert_eq!(rebuilt[0].page, other_page);
    assert_eq!(rebuilt[0].token_hash, token('b'));
}

/// A seq0 replay projects `bot_template_links` from the template-link events
/// alone, identically on SQLite and PostgreSQL: a publish creates or updates
/// the active link while keeping its first publication time, a revoke keeps a
/// tombstone (a revoke with no stored row creates none), a republish resets the
/// publication time, batch events coalesce in record order, and deleting the
/// Bot removes its row.
async fn bot_template_links_follow_their_events_and_their_bot<F: ContractFixture>() {
    let fixture = F::open().await;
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
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "template-links:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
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
        ))
        .await
        .unwrap();
    let reader = fixture.store.reader();
    let at = |seconds: i64| Timestamp::from_microseconds(seconds * 1_000_000).unwrap();
    let append =
        |command: &str, drafts: Vec<EventDraft>| AppendRequest::new(Id::new(), command, drafts);
    let expected = |token_hash: Option<&str>,
                    published_at: Timestamp,
                    updated_at: Timestamp,
                    revoked_at: Option<Timestamp>,
                    seq: Seq| {
        Some(neha_record::store::BotTemplateLinkRow {
            bot,
            token_hash: token_hash.map(str::to_owned),
            published_at,
            updated_at,
            revoked_at,
            seq,
        })
    };

    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        None,
        "a Bot starts without a template link"
    );

    // 1. A revoke with no stored row is ignored and creates no tombstone.
    fixture
        .store
        .append(append("template-links:revoke-none", vec![revoked()]).with_at(at(1)))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(reader.bot_template_link(bot).await.unwrap(), None);

    // 2. A publish writes the active link with the event's time and cursor.
    fixture
        .store
        .append(append("template-links:publish", vec![published(&token('1'))]).with_at(at(2)))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        expected(
            Some(&token('1')),
            at(2),
            at(2),
            None,
            Seq::from_i64(6).unwrap()
        )
    );

    // 3. Publishing again updates the digest, update time, and cursor but
    //    keeps the first publication time.
    fixture
        .store
        .append(append("template-links:update", vec![published(&token('2'))]).with_at(at(3)))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        expected(
            Some(&token('2')),
            at(2),
            at(3),
            None,
            Seq::from_i64(7).unwrap()
        )
    );

    // 4. A revoke clears the digest and keeps a tombstone whose publication
    //    time is unchanged; a second revoke refreshes the tombstone.
    fixture
        .store
        .append(append("template-links:revoke", vec![revoked()]).with_at(at(4)))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        expected(None, at(2), at(4), Some(at(4)), Seq::from_i64(8).unwrap())
    );
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        expected(None, at(2), at(4), Some(at(4)), Seq::from_i64(8).unwrap()),
        "a seq0 replay lands on the same tombstone"
    );
    fixture
        .store
        .append(append("template-links:revoke-again", vec![revoked()]).with_at(at(5)))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        expected(None, at(2), at(5), Some(at(5)), Seq::from_i64(9).unwrap())
    );

    // 5. Republishing a tombstone mints a fresh publication time.
    fixture
        .store
        .append(append("template-links:republish", vec![published(&token('3'))]).with_at(at(6)))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        expected(
            Some(&token('3')),
            at(6),
            at(6),
            None,
            Seq::from_i64(10).unwrap()
        )
    );

    // 6. Batch events coalesce in record order. On an active link, publish
    //    then revoke leaves a tombstone at the old publication time.
    fixture
        .store
        .append(
            append(
                "template-links:batch-publish-revoke",
                vec![published(&token('4')), revoked()],
            )
            .with_at(at(7)),
        )
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        expected(None, at(6), at(7), Some(at(7)), Seq::from_i64(12).unwrap())
    );
    //    A revoke then publish in one batch starts a fresh publication time.
    fixture
        .store
        .append(
            append(
                "template-links:batch-revoke-publish",
                vec![revoked(), published(&token('5'))],
            )
            .with_at(at(8)),
        )
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        expected(
            Some(&token('5')),
            at(8),
            at(8),
            None,
            Seq::from_i64(14).unwrap()
        )
    );
    //    Two publishes keep the first publication time and the last digest.
    fixture
        .store
        .append(
            append(
                "template-links:batch-publish-publish",
                vec![published(&token('6')), published(&token('7'))],
            )
            .with_at(at(9)),
        )
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        reader.bot_template_link(bot).await.unwrap(),
        expected(
            Some(&token('7')),
            at(8),
            at(9),
            None,
            Seq::from_i64(16).unwrap()
        )
    );

    // 7. Deleting the Bot removes its template link row.
    fixture
        .store
        .append(
            append(
                "template-links:delete-bot",
                vec![EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(owner),
                    json!({"bot": bot, "deleted_by": owner, "groups": []}),
                )],
            )
            .with_at(at(10)),
        )
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(reader.bot_template_link(bot).await.unwrap(), None);

    // 8. A second replay from seq0 leaves no link behind.
    fixture.rebuild_projections().await;
    assert_eq!(reader.bot_template_link(bot).await.unwrap(), None);
}

/// A deleted Bot removes the writable Pages it hosts while its read-only
/// archives survive. The deletion cold-reads the Bot's Pages as one snapshot
/// (`sql_pages_by_bot`), and a Page archived in the same batch is kept by
/// `PageBotDelete` even though its SQL row still reads `read_only = 0`.
async fn bot_deletion_keeps_read_only_page_archives<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let member = Id::new();
    let first_computer = Id::new();
    let second_computer = Id::new();
    let bot = Id::new();
    let survivor_bot = Id::new();
    let member_chat = Id::new();
    let owner_chat = Id::new();
    let writable = Id::new();
    let archived = Id::new();
    let survivor = Id::new();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "bot-pages:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Owner", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Member", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": first_computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/first",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": second_computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/second",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": bot,
                        "owner": owner,
                        "name": "Scout",
                        "computer": first_computer,
                        "chat": member_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": survivor_bot,
                        "owner": owner,
                        "name": "Keeper",
                        "computer": second_computer,
                        "chat": owner_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(owner),
                    json!({"bot": bot, "access": {"kind": "everyone"}}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(member),
                    json!({"chat": member_chat, "owner": member, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": owner_chat, "owner": owner, "bot": survivor_bot}),
                ),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": writable,
                        "owner": member,
                        "bot": bot,
                        "source_chat": member_chat,
                        "title": "Writable",
                    }),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(bot),
                    json!({
                        "page": archived,
                        "owner": member,
                        "bot": bot,
                        "source_chat": member_chat,
                        "title": "Archived",
                    }),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(survivor_bot),
                    json!({
                        "page": survivor,
                        "owner": owner,
                        "bot": survivor_bot,
                        "source_chat": owner_chat,
                        "title": "Survivor",
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();
    let (_, last_seq) = fixture.rebuild_projections().await;
    let reader = fixture.store.reader();
    for page in [writable, archived, survivor] {
        assert!(
            reader.page_by_id(page).await.unwrap().is_some(),
            "seed Page {page} projects"
        );
    }
    // The Bot's Page snapshot carries both hosted Pages and derived ACLs.
    let batch = reader
        .read_cold(ColdReadRequest {
            expected_seq: last_seq,
            sql_pages_by_bot: BTreeSet::from([bot]),
            ..ColdReadRequest::default()
        })
        .await
        .unwrap();
    assert!(!batch.stale);
    assert_eq!(
        batch.cold.pages.keys().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([writable, archived])
    );
    assert_eq!(
        batch
            .cold
            .page_acls
            .keys()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([writable, archived])
    );
    assert_eq!(batch.cold.page_acls[&archived].owner, member);
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "bot-pages:delete",
            vec![
                EventDraft::new(
                    EventKind::PageArchived,
                    Author::User(owner),
                    json!({"page": archived, "bot": bot, "archived_by": owner}),
                ),
                EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(owner),
                    json!({"bot": bot, "deleted_by": owner, "groups": []}),
                ),
            ],
        ))
        .await
        .unwrap();
    let (_, last_seq) = fixture.rebuild_projections().await;
    let reader = fixture.store.reader();
    assert!(
        reader.page_by_id(writable).await.unwrap().is_none(),
        "a writable Page of the deleted Bot is removed"
    );
    let batch = reader
        .read_cold(ColdReadRequest {
            expected_seq: last_seq,
            sql_pages_by_bot: BTreeSet::from([bot]),
            ..ColdReadRequest::default()
        })
        .await
        .unwrap();
    assert_eq!(
        batch.cold.pages.keys().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([archived])
    );
    assert!(batch.cold.page_acls[&archived].read_only);
    let kept = reader
        .page_by_id(archived)
        .await
        .unwrap()
        .expect("a read-only archive survives its Bot's deletion");
    assert!(kept.read_only);
    assert_eq!(kept.bot, bot);
    assert_eq!(kept.owner, member);
    assert!(
        reader.page_by_id(survivor).await.unwrap().is_some(),
        "another Bot's Page is untouched"
    );
}

async fn labs_override_rows(fixture: &ContractStores) -> Vec<(String, String, String, i64)> {
    let metadata = fixture.store.projection_metadata().await.unwrap();
    let Some(hot) = metadata.hot_projections else {
        return Vec::new();
    };
    let mut rows: Vec<_> = hot
        .labs_overrides
        .into_iter()
        .map(|row| (row.scope, row.user_id, row.flag_key, row.enabled))
        .collect();
    rows.sort();
    rows
}

async fn labs_overrides_follow_events_and_user_removal<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let member = Id::new();
    assert!(
        labs_override_rows(&fixture).await.is_empty(),
        "a fresh Space starts without labs overrides"
    );
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "labs:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::LabsFlagSet,
                    Author::User(owner),
                    json!({
                        "key": "retired_space_flag",
                        "scope": "space",
                        "enabled": true,
                    }),
                ),
                EventDraft::new(
                    EventKind::LabsFlagSet,
                    Author::User(owner),
                    json!({
                        "key": "test_user_lab",
                        "scope": "user",
                        "user": owner,
                        "enabled": true,
                    }),
                ),
                EventDraft::new(
                    EventKind::LabsFlagSet,
                    Author::User(member),
                    json!({
                        "key": "test_user_lab",
                        "scope": "user",
                        "user": member,
                        "enabled": false,
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let mut expected_seeded = vec![
        (
            "space".to_owned(),
            String::new(),
            "retired_space_flag".to_owned(),
            1,
        ),
        (
            "user".to_owned(),
            owner.to_string(),
            "test_user_lab".to_owned(),
            1,
        ),
        (
            "user".to_owned(),
            member.to_string(),
            "test_user_lab".to_owned(),
            0,
        ),
    ];
    expected_seeded.sort();
    assert_eq!(labs_override_rows(&fixture).await, expected_seeded);

    // Updating and resetting overrides updates/deletes rows on both backends.
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "labs:update-and-reset",
            vec![
                EventDraft::new(
                    EventKind::LabsFlagSet,
                    Author::User(owner),
                    json!({
                        "key": "retired_space_flag",
                        "scope": "space",
                        "enabled": false,
                    }),
                ),
                EventDraft::new(
                    EventKind::LabsFlagSet,
                    Author::User(owner),
                    json!({
                        "key": "test_user_lab",
                        "scope": "user",
                        "user": owner,
                        "enabled": null,
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let mut expected_updated = vec![
        (
            "space".to_owned(),
            String::new(),
            "retired_space_flag".to_owned(),
            0,
        ),
        (
            "user".to_owned(),
            member.to_string(),
            "test_user_lab".to_owned(),
            0,
        ),
    ];
    expected_updated.sort();
    assert_eq!(labs_override_rows(&fixture).await, expected_updated);

    // Removing a User deletes their User-scoped overrides while leaving Space
    // overrides intact.
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "labs:remove-member",
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(member),
                json!({"user": member, "owner": owner}),
            )],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        labs_override_rows(&fixture).await,
        vec![(
            "space".to_owned(),
            String::new(),
            "retired_space_flag".to_owned(),
            0,
        )]
    );
}

async fn approval_exception_rows(
    fixture: &ContractStores,
) -> Vec<(String, String, String, String, i64, i64)> {
    let metadata = fixture.store.projection_metadata().await.unwrap();
    let Some(hot) = metadata.hot_projections else {
        return Vec::new();
    };
    let mut rows: Vec<_> = hot
        .approval_exceptions
        .into_iter()
        .map(|row| {
            (
                row.user_id,
                row.id,
                row.effect,
                row.text,
                row.enabled,
                row.created_at,
            )
        })
        .collect();
    rows.sort_by(|left, right| {
        left.5
            .cmp(&right.5)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.0.cmp(&right.0))
    });
    rows
}

/// `approval_exceptions` projects its schema 59 events identically on SQLite
/// and PostgreSQL: a custom rule inserts, an enabled toggle updates it, the
/// built-in payments rule stores only its disabled override, a removal drops
/// the row, a removed User's rows cascade, and a seq0 rebuild lands on the same
/// table.
async fn approval_exceptions_follow_events_and_user_removal<F: ContractFixture>() {
    let fixture = F::open().await;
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
    assert!(
        approval_exception_rows(&fixture).await.is_empty(),
        "a fresh Space starts without approval exceptions"
    );
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "exceptions:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                added(owner, rule, "ask", "Confirm transfers", 100),
                added(member, member_rule, "allow", "Skip local reads", 101),
            ],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        approval_exception_rows(&fixture).await,
        vec![
            (
                owner.to_string(),
                rule.to_owned(),
                "ask".to_owned(),
                "Confirm transfers".to_owned(),
                1,
                100,
            ),
            (
                member.to_string(),
                member_rule.to_owned(),
                "allow".to_owned(),
                "Skip local reads".to_owned(),
                1,
                101,
            ),
        ]
    );
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "exceptions:toggle",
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
    fixture.rebuild_projections().await;
    assert_eq!(
        approval_exception_rows(&fixture).await,
        vec![
            (
                owner.to_string(),
                "builtin:payments".to_owned(),
                "ask".to_owned(),
                String::new(),
                0,
                0,
            ),
            (
                owner.to_string(),
                rule.to_owned(),
                "ask".to_owned(),
                "Confirm transfers".to_owned(),
                0,
                100,
            ),
            (
                member.to_string(),
                member_rule.to_owned(),
                "allow".to_owned(),
                "Skip local reads".to_owned(),
                1,
                101,
            ),
        ]
    );
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "exceptions:remove",
            vec![EventDraft::new(
                EventKind::ApprovalExceptionRemoved,
                Author::User(owner),
                json!({"user": owner, "id": rule}),
            )],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        approval_exception_rows(&fixture).await,
        vec![
            (
                owner.to_string(),
                "builtin:payments".to_owned(),
                "ask".to_owned(),
                String::new(),
                0,
                0,
            ),
            (
                member.to_string(),
                member_rule.to_owned(),
                "allow".to_owned(),
                "Skip local reads".to_owned(),
                1,
                101,
            ),
        ]
    );
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "exceptions:leave",
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(member),
                json!({"user": member, "owner": owner}),
            )],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    assert_eq!(
        approval_exception_rows(&fixture).await,
        vec![(
            owner.to_string(),
            "builtin:payments".to_owned(),
            "ask".to_owned(),
            String::new(),
            0,
            0,
        )]
    );

    let (rebuilt, _) = fixture.rebuild_projections().await;
    assert_eq!(
        approval_exception_rows(&fixture).await,
        vec![(
            owner.to_string(),
            "builtin:payments".to_owned(),
            "ask".to_owned(),
            String::new(),
            0,
            0,
        )],
        "a seq0 rebuild lands on the same approval_exceptions rows"
    );
    let owner_rules = rebuilt.approval_exceptions_of(owner);
    assert_eq!(owner_rules.len(), 1);
    assert_eq!(owner_rules[0].id, "builtin:payments");
    assert!(!owner_rules[0].enabled);
}

/// `library_pins` round-trips identically on SQLite and PostgreSQL: a pin
/// is idempotent, the per-scope limit refuses a new pin without writing, pins
/// are isolated by User, scope, and Space, and a rebuild leaves them alone
/// because they are not a projection of the record.
async fn library_pins_round_trip_cap_and_scope_isolation<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    let user = Id::new();
    let other = Id::new();
    let bot = Id::new();
    let board = Id::new();
    let file = Id::new();
    let page = Id::new();
    let at = |micros: i64| Timestamp::from_microseconds(micros).unwrap();
    async fn pin(
        store: &Store,
        user: Id,
        scope: Id,
        item_kind: LibraryPinKind,
        item_id: Id,
        pinned: bool,
        at: Timestamp,
    ) -> bool {
        store
            .set_library_pin(user, scope, item_kind, item_id, pinned, at)
            .await
            .unwrap()
    }
    let reader = first.store.reader();
    assert!(
        reader.library_pins(user, bot).await.unwrap().is_empty(),
        "a User starts without pins"
    );

    // 1. Pins are keyed by User and scope, newest pin first.
    for (actor, scope, item_kind, item_id, micros) in [
        (user, bot, LibraryPinKind::File, file, 10),
        (user, bot, LibraryPinKind::Page, page, 20),
        (user, board, LibraryPinKind::File, file, 30),
        (other, bot, LibraryPinKind::File, file, 40),
    ] {
        assert!(
            pin(
                &first.store,
                actor,
                scope,
                item_kind,
                item_id,
                true,
                at(micros)
            )
            .await
        );
    }
    assert_eq!(
        reader.library_pins(user, bot).await.unwrap(),
        vec![
            LibraryPinKey {
                item_kind: LibraryPinKind::Page,
                item_id: page
            },
            LibraryPinKey {
                item_kind: LibraryPinKind::File,
                item_id: file
            },
        ]
    );
    assert_eq!(
        reader.library_pins(user, board).await.unwrap(),
        vec![LibraryPinKey {
            item_kind: LibraryPinKind::File,
            item_id: file
        }]
    );
    assert_eq!(
        reader.library_pins(other, bot).await.unwrap(),
        vec![LibraryPinKey {
            item_kind: LibraryPinKind::File,
            item_id: file
        }],
        "the same item pinned by another User stays theirs"
    );

    // 2. Re-pinning moves the item to the front; unpinning is idempotent.
    assert!(
        pin(
            &first.store,
            user,
            bot,
            LibraryPinKind::File,
            file,
            true,
            at(50)
        )
        .await
    );
    assert_eq!(
        reader.library_pins(user, bot).await.unwrap(),
        vec![
            LibraryPinKey {
                item_kind: LibraryPinKind::File,
                item_id: file
            },
            LibraryPinKey {
                item_kind: LibraryPinKind::Page,
                item_id: page
            },
        ]
    );
    for _ in 0..2 {
        assert!(
            pin(
                &first.store,
                user,
                bot,
                LibraryPinKind::Page,
                page,
                false,
                at(60)
            )
            .await,
            "unpinning an absent pin still succeeds"
        );
    }
    assert_eq!(
        reader.library_pins(user, bot).await.unwrap(),
        vec![LibraryPinKey {
            item_kind: LibraryPinKind::File,
            item_id: file
        }]
    );

    // 3. The limit counts distinct keys per User and scope: the 51st new key
    //    is refused and nothing is written, a re-pin at the limit still works,
    //    and unpinning frees a slot.
    for index in 1..MAX_LIBRARY_PINS_PER_SCOPE {
        assert!(
            pin(
                &first.store,
                user,
                board,
                LibraryPinKind::File,
                Id::new(),
                true,
                at(100 + index as i64)
            )
            .await
        );
    }
    assert_eq!(
        reader.library_pins(user, board).await.unwrap().len(),
        MAX_LIBRARY_PINS_PER_SCOPE
    );
    let late = Id::new();
    assert!(
        !pin(
            &first.store,
            user,
            board,
            LibraryPinKind::Page,
            late,
            true,
            at(500)
        )
        .await,
        "a new pin past the limit is refused"
    );
    assert!(
        !reader
            .library_pins(user, board)
            .await
            .unwrap()
            .iter()
            .any(|pin| pin.item_id == late),
        "the refused pin wrote nothing"
    );
    assert!(
        pin(
            &first.store,
            user,
            board,
            LibraryPinKind::File,
            file,
            true,
            at(600)
        )
        .await,
        "re-pinning an existing key at the limit succeeds"
    );
    assert!(
        pin(
            &first.store,
            user,
            board,
            LibraryPinKind::File,
            file,
            false,
            at(700)
        )
        .await
    );
    assert!(
        pin(
            &first.store,
            user,
            board,
            LibraryPinKind::Page,
            late,
            true,
            at(800)
        )
        .await,
        "an unpin frees a slot"
    );
    assert_eq!(
        reader.library_pins(user, board).await.unwrap().len(),
        MAX_LIBRARY_PINS_PER_SCOPE
    );

    // 4. Another Space never sees these pins, and a rebuild keeps them.
    assert!(
        second
            .store
            .reader()
            .library_pins(user, bot)
            .await
            .unwrap()
            .is_empty(),
        "pins are isolated by Space"
    );
    first.rebuild_projections().await;
    assert_eq!(
        reader.library_pins(user, bot).await.unwrap().len(),
        1,
        "pins are stored beside the record, not projected from it"
    );
}

/// `digest_watermarks` round-trips identically on SQLite and PostgreSQL: a
/// watermark never moves backwards, each User's watermark stays theirs, a
/// projection rebuild leaves it alone, and removing the User clears it.
async fn digest_watermarks_round_trip_forward_only_and_user_removal<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    let user = Id::new();
    let other = Id::new();
    let seq = |value: i64| Seq::from_i64(value).unwrap();
    let at = |micros: i64| Timestamp::from_microseconds(micros).unwrap();
    let reader = first.store.reader();
    assert_eq!(
        reader.digest_watermark(user).await.unwrap(),
        None,
        "a User starts without a digest watermark"
    );
    let first_write = first
        .store
        .set_digest_watermark(user, seq(10), at(100))
        .await
        .unwrap();
    assert_eq!(
        first_write,
        DigestWatermark {
            seq: seq(10),
            at: at(100)
        }
    );
    assert_eq!(
        reader.digest_watermark(user).await.unwrap(),
        Some(first_write)
    );
    assert_eq!(
        reader.digest_watermark(other).await.unwrap(),
        None,
        "another User's watermark is theirs alone"
    );

    // A stale cursor keeps the newer cursor and the newer wall time.
    let stale = first
        .store
        .set_digest_watermark(user, seq(4), at(20))
        .await
        .unwrap();
    assert_eq!(stale, first_write);
    // The same cursor advances only the time; a later cursor moves the cursor
    // and keeps the newer time.
    let same = first
        .store
        .set_digest_watermark(user, seq(10), at(200))
        .await
        .unwrap();
    assert_eq!(
        same,
        DigestWatermark {
            seq: seq(10),
            at: at(200)
        }
    );
    let later = first
        .store
        .set_digest_watermark(user, seq(12), at(90))
        .await
        .unwrap();
    assert_eq!(
        later,
        DigestWatermark {
            seq: seq(12),
            at: at(200)
        }
    );
    assert_eq!(reader.digest_watermark(user).await.unwrap(), Some(later));

    // Another Space never sees the watermark, and a rebuild keeps it because
    // it is stored beside the record rather than projected from events.
    assert_eq!(
        second.store.reader().digest_watermark(user).await.unwrap(),
        None,
        "watermarks are isolated by Space"
    );
    first.rebuild_projections().await;
    assert_eq!(reader.digest_watermark(user).await.unwrap(), Some(later));

    // Removing a User clears their watermark.
    first
        .store
        .append(AppendRequest::new(
            Id::new(),
            "digest:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other),
                    json!({"display_name": "Grace", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Ada", "is_admin": false}),
                ),
            ],
        ))
        .await
        .unwrap();
    first.rebuild_projections().await;
    // Remove the User through a live projection, as a command does: the
    // projection writer cascades the auxiliary row beside the record.
    let projected = neha_record::store::ProjectedStore::open_with_clock(
        first.store.backend(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "digest:remove-member",
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(user),
                json!({"user": user, "owner": other}),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(
        reader.digest_watermark(user).await.unwrap(),
        None,
        "removing the User clears their digest watermark"
    );
}

async fn read_watermarks_round_trip_baseline_forward_only_manual_unread_and_user_removal<
    F: ContractFixture,
>() {
    let (first, second) = F::open_pair().await;
    let user = Id::new();
    let other = Id::new();
    let conv = Id::new();
    let thread_a = Id::new();
    let thread_b = Id::new();
    let seq = |value: i64| Seq::from_i64(value).unwrap();
    let at = |micros: i64| Timestamp::from_microseconds(micros).unwrap();
    let reader = first.store.reader();

    // Baseline initializes once and never moves on subsequent calls.
    let b1 = first
        .store
        .ensure_read_baseline(user, seq(5), at(100))
        .await
        .unwrap();
    assert_eq!(b1, seq(5));
    let b2 = first
        .store
        .ensure_read_baseline(user, seq(20), at(200))
        .await
        .unwrap();
    assert_eq!(b2, seq(5));

    // Conversation & Thread watermarks move forward-only and clear manual_unread.
    first
        .store
        .set_manual_unread(user, conv, None, true, at(150))
        .await
        .unwrap();
    let marked = first
        .store
        .set_read_watermark(user, conv, None, seq(12), at(160))
        .await
        .unwrap();
    assert_eq!(marked.read_seq, seq(12));
    assert!(!marked.manual_unread);
    let stale = first
        .store
        .set_read_watermark(user, conv, None, seq(8), at(170))
        .await
        .unwrap();
    assert_eq!(stale.read_seq, seq(12));

    // Manual unread toggle preserves the newer read_seq.
    let toggled = first
        .store
        .set_manual_unread(user, conv, None, true, at(180))
        .await
        .unwrap();
    assert_eq!(toggled.read_seq, seq(12));
    assert!(toggled.manual_unread);

    // Batch thread marks update multiple threads atomically regardless of input order.
    let mut unsorted = vec![(thread_b, seq(18)), (thread_a, seq(15))];
    if thread_b < thread_a {
        unsorted.reverse();
    }
    first
        .store
        .set_read_watermarks_batch(user, conv, unsorted, at(190))
        .await
        .unwrap();
    let rows = reader.read_watermarks(user).await.unwrap();
    assert!(
        rows.iter().any(|row| row.conversation.is_none()
            && row.thread.is_none()
            && row.read_seq == seq(5))
    );
    assert!(rows.iter().any(|row| {
        row.conversation == Some(conv)
            && row.thread == Some(thread_a)
            && row.read_seq == seq(15)
            && !row.manual_unread
    }));
    assert!(rows.iter().any(|row| {
        row.conversation == Some(conv)
            && row.thread == Some(thread_b)
            && row.read_seq == seq(18)
            && !row.manual_unread
    }));
    assert!(
        reader.read_watermarks(other).await.unwrap().is_empty(),
        "another User's read watermarks stay isolated"
    );

    // Space isolation + projection rebuild keeps read_watermarks intact.
    second
        .store
        .set_read_watermark(user, conv, None, seq(7), at(50))
        .await
        .unwrap();
    first.rebuild_projections().await;
    assert_eq!(reader.read_watermarks(user).await.unwrap().len(), 4);

    // Cross a SQLite write chunk and several read pages. A stale read must not
    // erase a newer cursor, and the baseline must not erase a manual marker.
    let manual = Id::new();
    let covered = Id::new();
    first
        .store
        .set_manual_unread(user, conv, Some(manual), true, at(210))
        .await
        .unwrap();
    let stale = first
        .store
        .set_read_watermark(user, conv, Some(covered), seq(3), at(215))
        .await
        .unwrap();
    assert_eq!(stale.read_seq, seq(5));
    let mut marks: Vec<_> = (0..501).map(|_| (Id::new(), seq(9))).collect();
    marks.extend([
        (thread_a, seq(1)),
        (thread_b, seq(23)),
        (thread_b, seq(4)),
        (covered, seq(5)),
    ]);
    let results = first
        .store
        .set_read_watermarks_batch(user, conv, marks, at(220))
        .await
        .unwrap();
    assert_eq!(results.len(), 504);
    for (thread, expected) in [(thread_a, 15), (thread_b, 23), (covered, 5)] {
        assert_eq!(
            results
                .iter()
                .find(|row| row.thread == Some(thread))
                .unwrap()
                .read_seq,
            seq(expected)
        );
    }
    first.store.set_read_batch_rows_for_test(100);
    let rows = reader.read_watermarks_for(user, Some(conv)).await.unwrap();
    assert_eq!(rows.len(), 506);
    assert!(
        rows.iter()
            .any(|row| row.thread == Some(manual) && row.manual_unread)
    );
    assert!(!rows.iter().any(|row| row.thread == Some(covered)));
    let other_conv = reader
        .read_watermarks_for(user, Some(Id::new()))
        .await
        .unwrap();
    assert_eq!(other_conv.len(), 1);
    assert_eq!(other_conv[0].conversation, None);

    // User removal cascades read_watermarks in `first` only.
    first
        .store
        .append(AppendRequest::new(
            Id::new(),
            "read-wm:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other),
                    json!({"display_name": "Grace", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Ada", "is_admin": false}),
                ),
            ],
        ))
        .await
        .unwrap();
    first.rebuild_projections().await;
    let projected = neha_record::store::ProjectedStore::open_with_clock(
        first.store.backend(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "read-wm:remove-member",
            vec![EventDraft::new(
                EventKind::UserRemoved,
                Author::User(user),
                json!({"user": user, "owner": other}),
            )],
        ))
        .await
        .unwrap();
    assert!(
        reader.read_watermarks(user).await.unwrap().is_empty(),
        "removing the User clears their read_watermarks"
    );
    assert_eq!(
        second
            .store
            .reader()
            .read_watermarks(user)
            .await
            .unwrap()
            .len(),
        1,
        "removing a User in one Space never touches another Space's read watermarks"
    );
}

/// Ordinary thread read watermarks are capped at the 2,000 highest-seq marks
/// while unconditionally keeping the baseline, conversation-level marks, and
/// manually-unread threads; permanent deletes cascade watermarks while
/// reversible Group/Board archiving preserves them.
async fn read_watermarks_cap_ordinary_threads_and_cascade_permanent_deletes<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let bot_chat = Id::new();
    let group = Id::new();
    let board = Id::new();
    let manual_thread = Id::new();

    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "read-wm-cap:seed",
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
                        "kind": "hosted",
                        "workspace": "/tmp/wm-cap",
                        "name": "Box",
                        "sharing": "exclusive",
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
                        "chat": bot_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": bot_chat, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "owner": owner,
                        "name": "Ops",
                    }),
                ),
                EventDraft::new(
                    EventKind::BoardCreated,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "owner": owner,
                        "name": "Roadmap",
                        "standalone": true,
                        "claimants": [],
                        "tags": [],
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let projected = neha_record::store::ProjectedStore::open_with_clock(
        fixture.store.backend(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    let reader = fixture.store.reader();

    // Seed baseline + conversation marks + 1 old manually-unread thread + 2,005
    // ordinary threads.
    let ts = |us| neha::time::Timestamp::from_microseconds(us).unwrap();
    let seq = |n| Seq::from_i64(n).unwrap();
    fixture
        .store
        .ensure_read_baseline(owner, seq(5), ts(100))
        .await
        .unwrap();
    fixture
        .store
        .set_read_watermark(owner, bot_chat, None, seq(20), ts(101))
        .await
        .unwrap();
    fixture
        .store
        .set_read_watermark(owner, group, None, seq(30), ts(102))
        .await
        .unwrap();
    fixture
        .store
        .set_read_watermark(owner, board, None, seq(40), ts(103))
        .await
        .unwrap();
    fixture
        .store
        .set_manual_unread(owner, group, Some(manual_thread), true, ts(104))
        .await
        .unwrap();

    let mut ordinary = Vec::with_capacity(2_005);
    for idx in 0..2_005_i64 {
        ordinary.push((Id::new(), seq(100 + idx)));
    }
    fixture
        .store
        .set_read_watermarks_batch(owner, group, ordinary.clone(), ts(200))
        .await
        .unwrap();

    let marks = reader.read_watermarks(owner).await.unwrap();
    // 1 baseline + 3 conversation marks + 1 manual_unread thread + 2,000 capped ordinary threads.
    assert_eq!(marks.len(), 2_005);
    assert!(
        marks
            .iter()
            .any(|m| m.conversation.is_none() && m.thread.is_none())
    );
    assert!(
        marks
            .iter()
            .any(|m| m.conversation == Some(bot_chat) && m.thread.is_none())
    );
    assert!(
        marks
            .iter()
            .any(|m| m.conversation == Some(group) && m.thread.is_none())
    );
    assert!(
        marks
            .iter()
            .any(|m| m.conversation == Some(board) && m.thread.is_none())
    );
    assert!(marks.iter().any(|m| {
        m.conversation == Some(group) && m.thread == Some(manual_thread) && m.manual_unread
    }));
    // The 5 lowest-seq ordinary threads are dropped; the 2,000 highest remain.
    for (dropped_thread, _) in &ordinary[..5] {
        assert!(!marks.iter().any(|m| m.thread == Some(*dropped_thread)));
    }
    for (kept_thread, _) in &ordinary[5..] {
        assert!(marks.iter().any(|m| m.thread == Some(*kept_thread)));
    }

    // Single-Conversation read is uncapped: returns baseline + group mark +
    // manual_unread thread + all 2,005 ordinary thread rows (2,008 total),
    // excluding other Conversations.
    let group_marks = reader
        .read_watermarks_for(owner, Some(group))
        .await
        .unwrap();
    assert_eq!(group_marks.len(), 2_008);
    assert!(
        group_marks
            .iter()
            .any(|m| m.conversation.is_none() && m.thread.is_none())
    );
    assert!(
        group_marks
            .iter()
            .any(|m| m.conversation == Some(group) && m.thread.is_none())
    );
    assert!(group_marks.iter().any(|m| {
        m.conversation == Some(group) && m.thread == Some(manual_thread) && m.manual_unread
    }));
    assert!(
        !group_marks
            .iter()
            .any(|m| { m.conversation == Some(bot_chat) || m.conversation == Some(board) })
    );
    for (thread, expected_seq) in &ordinary {
        assert!(
            group_marks.iter().any(|m| {
                m.conversation == Some(group)
                    && m.thread == Some(*thread)
                    && m.read_seq == *expected_seq
            }),
            "uncapped single-Conversation read must include thread {thread}"
        );
    }

    // Point-fetching the 5 capped-out threads returns their exact persisted rows.
    let capped_targets: Vec<(Id, Id)> =
        ordinary[..5].iter().map(|(tid, _)| (group, *tid)).collect();
    let fetched = reader
        .read_watermarks_for_threads(owner, capped_targets)
        .await
        .unwrap();
    assert_eq!(fetched.len(), 5);
    for (dropped_thread, expected_seq) in &ordinary[..5] {
        assert!(fetched.iter().any(|m| {
            m.conversation == Some(group)
                && m.thread == Some(*dropped_thread)
                && m.read_seq == *expected_seq
                && !m.manual_unread
        }));
    }
    assert!(
        reader
            .read_watermarks_for_threads(owner, Vec::new())
            .await
            .unwrap()
            .is_empty()
    );

    // Reversible Group/Board archiving preserves their read_watermarks.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "read-wm-cap:archive",
            vec![
                EventDraft::new(
                    EventKind::GroupArchived,
                    Author::User(owner),
                    json!({"group": group, "archived": true}),
                ),
                EventDraft::new(
                    EventKind::BoardArchived,
                    Author::User(owner),
                    json!({"board": board, "archived": true}),
                ),
            ],
        ))
        .await
        .unwrap();
    let after_archive = reader.read_watermarks(owner).await.unwrap();
    assert!(
        after_archive
            .iter()
            .any(|m| m.conversation == Some(group) && m.thread.is_none()),
        "GroupArchived must preserve read_watermarks"
    );
    assert!(
        after_archive
            .iter()
            .any(|m| m.conversation == Some(board) && m.thread.is_none()),
        "BoardArchived must preserve read_watermarks"
    );

    // Permanent deletions cascade read_watermarks for their conversations only.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "read-wm-cap:delete",
            vec![
                EventDraft::new(
                    EventKind::BotDeleted,
                    Author::User(owner),
                    json!({"bot": bot, "deleted_by": owner, "groups": []}),
                ),
                EventDraft::new(
                    EventKind::GroupDeleted,
                    Author::User(owner),
                    json!({"group": group, "deleted_by": owner, "members": [owner], "was_public": false}),
                ),
                EventDraft::new(
                    EventKind::BoardDeleted,
                    Author::User(owner),
                    json!({"board": board, "owner": owner, "members": [owner], "was_public": false}),
                ),
            ],
        ))
        .await
        .unwrap();
    let after_delete = reader.read_watermarks(owner).await.unwrap();
    assert_eq!(
        after_delete.len(),
        1,
        "BotDeleted/GroupDeleted/BoardDeleted clear conversation watermarks while keeping the baseline: {after_delete:?}"
    );
    assert!(after_delete[0].conversation.is_none() && after_delete[0].thread.is_none());
}

/// Batched read-state projection reads keep SQLite/PostgreSQL parity, find
/// mentions buried past >200 newer non-mention messages, skip `skill_save`
/// fallback cards, report bounded `participated_threads` with `complete`, and
/// point-read explicit Thread IDs via `threads_by_ids`.
async fn read_state_batched_queries_signals_past_200_participated_threads_and_threads_by_ids<
    F: ContractFixture,
>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let member = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group_a = Id::new();
    let group_b = Id::new();
    let chat_id = Id::new();

    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "read-state-batch:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({"computer": computer, "owner": owner, "kind": "managed", "workspace": "/tmp/ws"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({"bot": bot, "owner": owner, "name": "Scout", "chat": chat_id, "computer": computer}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": chat_id, "owner": owner, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group_a, "owner": owner, "name": "Alpha"}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group_b, "owner": owner, "name": "Beta"}),
                ),
            ],
        ))
        .await
        .unwrap();

    // 1. 1:1 Chat with a visible message followed by a `skill_save` card tests
    //    `latest_non_self_messages` batched query + rare fallback.
    let skill_save_card = json!({
        "kind": neha::record::SKILL_SAVE_CARD_KIND,
        "input": neha::record::SkillSaveCardReference {
            state: neha::record::SkillSaveCardState::Pending,
            draft: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_owned(),
            name: "demo-skill".to_owned(),
            title: "Demo".to_owned(),
            description: "Demo skill".to_owned(),
            summary_steps: vec!["Run demo".to_owned()],
            scope: neha::record::SkillLibrary::Bot,
            script_names: Vec::new(),
            reasons: vec![neha::record::SkillSaveReason::Space],
            skill: None,
            updated: false,
            snapshot: None,
        }
    });
    let chat_visible = Id::new();
    let chat_skill = Id::new();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "read-state-batch:chat-msgs",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({"message": chat_visible, "chat": chat_id, "text": "visible reply"}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": chat_skill,
                        "chat": chat_id,
                        "text": "",
                        "card": skill_save_card
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    // 2. Group A: root mention buried behind 205 newer non-mention roots (no 200 cap!).
    let mention_root = Id::new();
    let thread_root_member = Id::new();
    let thread_root_owner = Id::new();
    let thread_task_root = Id::new();
    let task_id = Id::new();
    let mut group_events = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(member),
            json!({
                "message": mention_root,
                "chat": group_a,
                "text": "hey @owner",
                "mentions": [owner]
            }),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": thread_root_owner, "chat": group_a, "text": "owner root"}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(member),
            json!({"message": thread_root_member, "chat": group_a, "text": "member root"}),
        ),
        // Owner replies in member's thread -> owner becomes participant.
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": Id::new(),
                "chat": group_a,
                "text": "joining in",
                "reply_to": thread_root_member
            }),
        ),
        // Task owned by owner in group_b bound to a member-authored thread.
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(member),
            json!({"message": thread_task_root, "chat": group_b, "text": "task thread"}),
        ),
        EventDraft::new(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": task_id,
                "group": group_b,
                "root_message": thread_task_root,
                "owner": owner,
                "state": "ready",
                "tags": [],
                "needs": []
            }),
        ),
        // Thread mention buried behind 205 newer non-mention replies + trailing skill_save card.
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(member),
            json!({
                "message": Id::new(),
                "chat": group_a,
                "text": "thread ping @owner",
                "reply_to": thread_root_member,
                "mentions": [owner]
            }),
        ),
    ];
    for i in 0..205 {
        group_events.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(member),
            json!({"message": Id::new(), "chat": group_a, "text": format!("ambient root {i}")}),
        ));
        group_events.push(EventDraft::new(
            EventKind::MessageAdded,
            Author::User(member),
            json!({
                "message": Id::new(),
                "chat": group_a,
                "text": format!("reply noise {i}"),
                "reply_to": thread_root_member
            }),
        ));
    }
    group_events.push(
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            json!({
                "message": Id::new(),
                "chat": group_a,
                "text": "",
                "reply_to": thread_root_member,
                "card": skill_save_card
            }),
        )
        .acting(member),
    );
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "read-state-batch:bulk",
            group_events,
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;

    let reader = fixture.store.reader();

    // LatestNonSelfMessages batched + fallback past skill_save.
    let latest = reader
        .latest_non_self_messages(owner, vec![chat_id, group_a], false)
        .await
        .unwrap();
    assert_eq!(latest.get(&chat_id).unwrap().text, "visible reply");
    assert!(latest.contains_key(&group_a));

    // UnreadRootSignals finds mention buried behind 205 non-mention roots.
    let root_signals = reader
        .unread_root_signals(owner, vec![(group_a, Seq::ZERO), (group_b, Seq::ZERO)])
        .await
        .unwrap();
    let sig_a = root_signals.get(&group_a).unwrap();
    assert!(sig_a.has_mention);
    assert_eq!(sig_a.latest_relevant.as_ref().unwrap().text, "hey @owner");
    assert!(!root_signals.get(&group_b).unwrap().has_mention);

    // UnreadThreadSignals finds mention buried behind 205 replies & skips skill_save fallback.
    let thread_signals = reader
        .unread_thread_signals(owner, vec![(group_a, thread_root_member, Seq::ZERO)])
        .await
        .unwrap();
    let tsig = thread_signals.get(&(group_a, thread_root_member)).unwrap();
    assert!(tsig.has_mention);
    assert_eq!(
        tsig.latest_non_self.as_ref().unwrap().text,
        "reply noise 204"
    );

    // RecentActiveThreads batched with per-group cap.
    let recent = reader
        .recent_active_threads(vec![group_a, group_b], Seq::ZERO, 2)
        .await
        .unwrap();
    assert_eq!(recent.get(&group_a).unwrap().len(), 2);
    assert_eq!(recent.get(&group_b).unwrap().len(), 1);

    // ThreadsByIds point-reads specific threads across groups.
    let fetched = reader
        .threads_by_ids(&[thread_root_owner, thread_task_root])
        .await
        .unwrap();
    let fetched_ids: std::collections::HashSet<Id> =
        fetched.iter().map(|snap| snap.thread.id).collect();
    assert!(fetched_ids.contains(&thread_root_owner));
    assert!(fetched_ids.contains(&thread_task_root));

    // ParticipatedThreads includes authored root, reply participant, and owned task.
    let participated = reader
        .participated_threads(owner, vec![group_a, group_b], 50)
        .await
        .unwrap();
    assert!(participated.complete);
    let a_set: std::collections::HashSet<Id> = participated
        .threads
        .get(&group_a)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    assert!(a_set.contains(&thread_root_owner));
    assert!(a_set.contains(&thread_root_member));
    let b_set: std::collections::HashSet<Id> = participated
        .threads
        .get(&group_b)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect();
    assert!(b_set.contains(&thread_task_root));

    // Truncation reports `complete == false`.
    let capped = reader
        .participated_threads(owner, vec![group_a, group_b], 2)
        .await
        .unwrap();
    assert!(!capped.complete);
    assert_eq!(capped.threads.values().map(Vec::len).sum::<usize>(), 2);
}

/// `p2p_peers` round-trips identically on SQLite and PostgreSQL: rows keep
/// creation order, an upsert replaces one endpoint, session/computer/owner
/// revocations are scoped and idempotent, a projection rebuild leaves peers
/// alone, an offline restore clears them, and Spaces stay isolated.
async fn p2p_peers_round_trip_revocation_scope_and_restore<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    let owner = Id::new();
    let other_owner = Id::new();
    let session = Id::new();
    let other_session = Id::new();
    let computer = Id::new();
    let at = |micros: i64| Timestamp::from_microseconds(micros).unwrap();
    let peer = |endpoint: &str,
                kind: P2pPeerKind,
                owner: Id,
                session: Option<Id>,
                computer: Option<Id>,
                created: i64| P2pPeer {
        peer_endpoint_id: endpoint.to_owned(),
        kind,
        owner_user_id: owner,
        session_id: session,
        computer_id: computer,
        device_name: format!("Device {endpoint}"),
        created_at: at(created),
        revoked_at: None,
    };

    assert!(first.store.p2p_peers().await.unwrap().is_empty());
    let session_peer = peer(
        "endpoint-session",
        P2pPeerKind::Client,
        owner,
        Some(session),
        None,
        20,
    );
    let other_session_peer = peer(
        "endpoint-other-session",
        P2pPeerKind::Client,
        owner,
        Some(other_session),
        None,
        10,
    );
    let unbound_peer = peer(
        "endpoint-unbound",
        P2pPeerKind::Client,
        other_owner,
        None,
        None,
        30,
    );
    let computer_peer = peer(
        "endpoint-computer",
        P2pPeerKind::Computer,
        owner,
        None,
        Some(computer),
        40,
    );
    for row in [
        &session_peer,
        &other_session_peer,
        &unbound_peer,
        &computer_peer,
    ] {
        first.store.upsert_p2p_peer(row.clone()).await.unwrap();
    }

    // Rows are ordered by creation time; the dyn backend handle reads the
    // same rows and keeps another Space empty.
    let listed = first.store.p2p_peers().await.unwrap();
    assert_eq!(
        listed,
        vec![
            other_session_peer.clone(),
            session_peer.clone(),
            unbound_peer.clone(),
            computer_peer.clone(),
        ]
    );
    assert_eq!(first.store.active_p2p_peers().await.unwrap(), listed);
    let backend: Arc<dyn RecordBackend> = first.store.backend();
    assert_eq!(backend.p2p_peers().await.unwrap(), listed);
    assert!(
        second.store.p2p_peers().await.unwrap().is_empty(),
        "peers are isolated by Space"
    );

    // An upsert replaces every column of the same endpoint.
    let mut renamed = session_peer.clone();
    renamed.device_name = "Renamed Laptop".to_owned();
    renamed.session_id = Some(other_session);
    first.store.upsert_p2p_peer(renamed.clone()).await.unwrap();
    assert_eq!(
        first
            .store
            .p2p_peers()
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.peer_endpoint_id == session_peer.peer_endpoint_id)
            .unwrap(),
        renamed
    );
    assert_eq!(
        first.store.p2p_peers().await.unwrap().len(),
        4,
        "an upsert replaces rather than duplicates the endpoint row"
    );

    // Revoking by session touches only that session's active peers; another
    // session of the same owner and other owners stay active.
    let revoked = first
        .store
        .revoke_p2p_peers_for_session(other_session, at(100))
        .await
        .unwrap();
    assert_eq!(
        revoked,
        vec![
            "endpoint-other-session".to_owned(),
            "endpoint-session".to_owned(),
        ]
    );
    let after_session = first.store.p2p_peers().await.unwrap();
    for endpoint in ["endpoint-other-session", "endpoint-session"] {
        let row = after_session
            .iter()
            .find(|row| row.peer_endpoint_id == endpoint)
            .unwrap();
        assert_eq!(row.revoked_at, Some(at(100)), "{endpoint}");
        assert!(!row.is_active(), "{endpoint}");
    }
    assert!(
        after_session
            .iter()
            .any(|row| row.peer_endpoint_id == "endpoint-unbound" && row.is_active()),
        "another owner's peer stays active"
    );
    assert!(
        after_session
            .iter()
            .any(|row| row.peer_endpoint_id == "endpoint-computer" && row.is_active()),
        "a peer bound only to a Computer stays active"
    );
    assert_eq!(
        first
            .store
            .revoke_p2p_peers_for_session(other_session, at(200))
            .await
            .unwrap(),
        Vec::<String>::new(),
        "a second session revocation is a no-op"
    );
    let after_second = first.store.p2p_peers().await.unwrap();
    assert_eq!(
        after_second
            .iter()
            .find(|row| row.peer_endpoint_id == "endpoint-session")
            .unwrap()
            .revoked_at,
        Some(at(100)),
        "an idempotent revocation keeps the original revocation time"
    );
    assert_eq!(first.store.active_p2p_peers().await.unwrap().len(), 2);

    // Revoking by computer touches only that Computer's active peers.
    assert_eq!(
        first
            .store
            .revoke_p2p_peers_for_computer(computer, at(110))
            .await
            .unwrap(),
        vec!["endpoint-computer".to_owned()]
    );
    assert_eq!(
        first
            .store
            .revoke_p2p_peers_for_computer(computer, at(210))
            .await
            .unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        first
            .store
            .active_p2p_peers()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.peer_endpoint_id)
            .collect::<Vec<_>>(),
        vec!["endpoint-unbound".to_owned()]
    );

    // A projection rebuild keeps the auxiliary rows beside the record.
    first.rebuild_projections().await;
    assert_eq!(
        first.store.p2p_peers().await.unwrap().len(),
        4,
        "peers are stored beside the record, not projected from it"
    );

    // Revoking by owner clears every remaining active peer of that owner while
    // another owner's peer survives.
    let owner_peer = peer(
        "endpoint-owner",
        P2pPeerKind::Client,
        owner,
        Some(session),
        None,
        50,
    );
    first.store.upsert_p2p_peer(owner_peer).await.unwrap();
    assert_eq!(
        first
            .store
            .revoke_p2p_peers_for_owner(owner, at(120))
            .await
            .unwrap(),
        vec!["endpoint-owner".to_owned()]
    );
    assert_eq!(
        first
            .store
            .revoke_p2p_peers_for_owner(owner, at(130))
            .await
            .unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        first
            .store
            .active_p2p_peers()
            .await
            .unwrap()
            .into_iter()
            .map(|row| (row.peer_endpoint_id, row.owner_user_id))
            .collect::<Vec<_>>(),
        vec![("endpoint-unbound".to_owned(), other_owner)]
    );

    // Another Space keeps its own rows, including a row with the same endpoint.
    let second_peer = peer(
        "endpoint-session",
        P2pPeerKind::Client,
        owner,
        Some(session),
        None,
        5,
    );
    second
        .store
        .upsert_p2p_peer(second_peer.clone())
        .await
        .unwrap();
    assert_eq!(second.store.p2p_peers().await.unwrap(), vec![second_peer]);
    assert_eq!(
        second
            .store
            .revoke_p2p_peers_for_session(session, at(300))
            .await
            .unwrap(),
        vec!["endpoint-session".to_owned()]
    );

    // Invalidating restored credentials clears every peer of the restored
    // Space and leaves another Space's rows alone.
    first.store.invalidate_restored_credentials().await.unwrap();
    assert!(
        first.store.p2p_peers().await.unwrap().is_empty(),
        "a restore invalidates every pre-restore P2P peer"
    );
    assert_eq!(
        second.store.p2p_peers().await.unwrap().len(),
        1,
        "another Space's peers survive a restore"
    );
}

/// Page title search matches case-insensitively on SQLite and PostgreSQL,
/// takes a LIKE pattern literally, and honors the Conversation and update
/// window; the caller still applies the search fold and the Page ACL.
async fn search_pages_matches_titles_case_insensitively<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let other_computer = Id::new();
    let bot = Id::new();
    let other_bot = Id::new();
    let chat = Id::new();
    let other_chat = Id::new();
    let group = Id::new();
    let report = Id::new();
    let notes = Id::new();
    let wild = Id::new();
    let umlaut = Id::new();
    let other_chat_page = Id::new();
    let other_bot_page = Id::new();
    let mut tie_ids = [Id::new(), Id::new()];
    tie_ids.sort();
    let [tie_low, tie_high] = tie_ids;
    let at = |seconds: i64| Timestamp::from_microseconds(seconds * 1_000_000).unwrap();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "page-search:seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Search"}),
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
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": other_computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace-2",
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
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": other_bot,
                        "owner": owner,
                        "name": "Rover",
                        "computer": other_computer,
                        "chat": other_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({"chat": other_chat, "owner": owner, "bot": other_bot}),
                ),
            ],
        ))
        .await
        .unwrap();
    for (page, page_bot, source_chat, title, seconds) in [
        (report, bot, group, "Quarterly Report", 10),
        (notes, bot, group, "quarterly notes", 20),
        (wild, bot, group, "100%_done checklist", 30),
        (umlaut, bot, group, "Übersicht Plan", 50),
        (other_chat_page, bot, chat, "Quarterly private", 40),
        (other_bot_page, other_bot, group, "Quarterly Rover", 25),
        (tie_high, bot, group, "Tiebreak item B", 60),
        (tie_low, bot, group, "Tiebreak item A", 60),
    ] {
        fixture
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("page-search:{page}"),
                    vec![
                        EventDraft::new(
                            EventKind::PageCreated,
                            Author::Bot(page_bot),
                            json!({
                                "page": page,
                                "owner": owner,
                                "bot": page_bot,
                                "source_chat": source_chat,
                                "title": title,
                            }),
                        )
                        .acting(owner),
                    ],
                )
                .with_at(at(seconds)),
            )
            .await
            .unwrap();
    }
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();
    let ids = |pages: Vec<neha::surface::PageView>| {
        pages.into_iter().map(|page| page.id).collect::<Vec<_>>()
    };

    assert_eq!(
        ids(reader
            .search_pages("quarterly", None, None, None, None, 100)
            .await
            .unwrap()),
        vec![other_chat_page, other_bot_page, notes, report],
        "case-insensitive substring, newest update first"
    );
    assert_eq!(
        ids(reader
            .search_pages("quarterly", Some(group), None, None, None, 100)
            .await
            .unwrap()),
        vec![other_bot_page, notes, report],
        "the Conversation filter narrows the read"
    );
    assert_eq!(
        ids(reader
            .search_pages("quarterly", None, Some(bot), None, None, 100)
            .await
            .unwrap()),
        vec![other_chat_page, notes, report],
        "the Bot filter pushes down to bot_id"
    );
    assert_eq!(
        ids(reader
            .search_pages("quarterly", None, Some(other_bot), None, None, 100)
            .await
            .unwrap()),
        vec![other_bot_page],
        "the Bot filter isolates the named Bot's Pages"
    );
    assert_eq!(
        ids(reader
            .search_pages(
                "quarterly",
                None,
                Some(bot),
                Some(at(15)),
                Some(at(35)),
                100
            )
            .await
            .unwrap()),
        vec![notes],
        "the update window is inclusive on both ends"
    );
    assert_eq!(
        ids(reader
            .search_pages("%_", None, None, None, None, 100)
            .await
            .unwrap()),
        vec![wild],
        "a LIKE wildcard in the needle is matched literally"
    );
    assert!(
        reader
            .search_pages("missing", None, None, None, None, 100)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        reader
            .search_pages("quarterly", None, None, None, None, 0)
            .await
            .unwrap()
            .is_empty(),
        "limit == 0 returns empty without querying"
    );
    assert_eq!(
        ids(reader
            .search_pages("quarterly", None, None, None, None, 2)
            .await
            .unwrap()),
        vec![other_chat_page, other_bot_page],
        "limit caps matching rows newest-first"
    );
    let first = reader
        .search_pages_after("quarterly", None, None, None, None, None, 2)
        .await
        .unwrap();
    assert_eq!(
        first.iter().map(|page| page.id).collect::<Vec<_>>(),
        vec![other_chat_page, other_bot_page]
    );
    let cursor = first.last().map(|page| (page.updated, page.id));
    assert_eq!(
        ids(reader
            .search_pages_after("quarterly", None, None, None, None, cursor, 2)
            .await
            .unwrap()),
        vec![notes, report],
        "a cursor continues after the previous page without gaps or duplicates"
    );
    assert_eq!(
        ids(reader
            .search_pages("tiebreak", None, None, None, None, 100)
            .await
            .unwrap()),
        vec![tie_low, tie_high],
        "equal updated timestamps break ties by page_id ASC"
    );
    let first = reader
        .search_pages_after("tiebreak", None, None, None, None, None, 1)
        .await
        .unwrap();
    assert_eq!(
        first.iter().map(|page| page.id).collect::<Vec<_>>(),
        vec![tie_low]
    );
    let cursor = first.last().map(|page| (page.updated, page.id));
    assert_eq!(
        ids(reader
            .search_pages_after("tiebreak", None, None, None, None, cursor, 1)
            .await
            .unwrap()),
        vec![tie_high],
        "an equal-timestamp cursor still advances by page_id"
    );
    assert!(
        ids(reader
            .search_pages("übersicht", None, None, None, None, 100)
            .await
            .unwrap())
        .contains(&umlaut),
        "the store never misses a non-ASCII title; the caller's fold decides"
    );
    assert_eq!(
        reader
            .search_pages("übersicht", None, None, None, None, 2)
            .await
            .unwrap()
            .len(),
        2,
        "limit caps candidate rows even for cased non-ASCII fallback queries"
    );
}

/// Message search (short <3-char and >=3-char FTS5 vs LIKE), SQL wildcard
/// escaping, conversation history author filters, and File search + carrier
/// resolution agree identically on SQLite and PostgreSQL.
async fn search_messages_and_files_respect_escapes_and_filters<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group_a = Id::new();
    let group_b = Id::new();
    let file_wild = Id::new();
    let file_decoy = Id::new();
    let file_unattached = Id::new();
    let file_other = Id::new();
    let msg_wild_user = Id::new();
    let msg_wild_second_carrier = Id::new();
    let msg_decoy_user = Id::new();
    let msg_bot_wild = Id::new();
    let msg_other_chat = Id::new();
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "search:setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/search"}),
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
                        json!({"group": group_a, "owner": owner, "name": "Alpha"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({"group": group_a, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group_b, "owner": owner, "name": "Beta"}),
                    ),
                ],
            )
            .with_at(history_at(0)),
        )
        .await
        .unwrap();

    for (index, (file, group, name, at)) in [
        (file_wild, group_a, "Q1_100%_report.csv", 15),
        (file_decoy, group_a, "Q1x100yzreport.csv", 16),
        (file_unattached, group_a, "100%_orphan.txt", 17),
        (file_other, group_b, "Q1_100%_other.csv", 18),
    ]
    .into_iter()
    .enumerate()
    {
        fixture
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("search:file:{index}"),
                    vec![EventDraft::new(
                        EventKind::FileAdded,
                        Author::User(owner),
                        json!({
                            "file": file,
                            "chat": group,
                            "name": name,
                            "media_type": "text/csv",
                            "size": 7,
                            "sha256": sha,
                        }),
                    )],
                )
                .with_at(history_at(at)),
            )
            .await
            .unwrap();
    }

    append_history_message(
        fixture.store.as_ref(),
        "search:msg:wild-user",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": msg_wild_user,
                "chat": group_a,
                "text": "100%_raw\\path say \"hi\" ab",
                "file": file_wild,
            }),
        ),
        history_at(20),
    )
    .await;
    append_history_message(
        fixture.store.as_ref(),
        "search:msg:second-carrier",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": msg_wild_second_carrier,
                "chat": group_a,
                "text": "second carrier for file",
                "file": file_wild,
            }),
        ),
        history_at(25),
    )
    .await;
    append_history_message(
        fixture.store.as_ref(),
        "search:msg:decoy",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": msg_decoy_user,
                "chat": group_a,
                "text": "100xyrawzpath plain text",
            }),
        ),
        history_at(30),
    )
    .await;
    append_history_message(
        fixture.store.as_ref(),
        "search:msg:bot",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(bot),
            json!({
                "message": msg_bot_wild,
                "chat": group_a,
                "text": "100%_raw\\path ab bot reply",
            }),
        )
        .acting(owner),
        history_at(40),
    )
    .await;
    let last_seq = append_history_message(
        fixture.store.as_ref(),
        "search:msg:other",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({
                "message": msg_other_chat,
                "chat": group_b,
                "text": "100%_raw\\path ab in other chat",
                "file": file_other,
            }),
        ),
        history_at(50),
    )
    .await;

    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    // Short (<3-char) and wildcard-only queries must treat %, _, and \ literally.
    for short in ["ab", "%", "_", "\\", "%_"] {
        let hits = reader
            .search_messages(short, &[group_a], false, None, None, 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![msg_bot_wild, msg_wild_user],
            "short query {short:?} diverged"
        );
    }

    // >=3-char queries exercise SQLite FTS5 trigram + instr vs PostgreSQL LIKE ESCAPE '\'.
    let fts_hits = reader
        .search_messages("100%_raw\\path", &[group_a], false, None, None, 10)
        .await
        .unwrap();
    assert_eq!(
        fts_hits.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![msg_bot_wild, msg_wild_user]
    );
    let quoted = reader
        .search_messages("say \"hi\"", &[group_a], false, None, None, 10)
        .await
        .unwrap();
    assert_eq!(
        quoted.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![msg_wild_user]
    );
    let cross_chat = reader
        .search_messages("100%_raw\\path", &[group_a, group_b], false, None, None, 10)
        .await
        .unwrap();
    assert_eq!(
        cross_chat.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![msg_other_chat, msg_bot_wild, msg_wild_user]
    );

    // files_only, since/until, limit, and empty-chat boundaries.
    let files_only = reader
        .search_messages("100%_raw\\path", &[group_a], true, None, None, 10)
        .await
        .unwrap();
    assert_eq!(
        files_only.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![msg_wild_user]
    );
    let bounded = reader
        .search_messages(
            "100%_raw\\path",
            &[group_a, group_b],
            false,
            Some(history_at(25)),
            Some(history_at(45)),
            10,
        )
        .await
        .unwrap();
    assert_eq!(
        bounded.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![msg_bot_wild]
    );
    let capped = reader
        .search_messages("100%_raw\\path", &[group_a, group_b], false, None, None, 1)
        .await
        .unwrap();
    assert_eq!(
        capped.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![msg_other_chat]
    );
    assert!(
        reader
            .search_messages("ab", &[], false, None, None, 10)
            .await
            .unwrap()
            .is_empty()
    );

    // Keyset cursor pagination walks every matching Message once, newest
    // first in `(seq, id)` order, on both dialects.
    let all_messages = reader
        .search_messages("100%_raw\\path", &[group_a, group_b], false, None, None, 10)
        .await
        .unwrap();
    let mut walked = Vec::new();
    let mut before = None;
    loop {
        let page = reader
            .search_messages_before(
                "100%_raw\\path",
                &[group_a, group_b],
                false,
                None,
                None,
                before,
                1,
            )
            .await
            .unwrap();
        let Some(last) = page.last() else {
            break;
        };
        assert!(page.len() <= 1, "a cursor page respects its limit");
        walked.push(last.id);
        before = Some((last.seq, last.id));
    }
    assert_eq!(
        walked,
        all_messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        "keyset Message pages cover every match once"
    );

    // Author filter (`instr` vs `position`) paired with wildcard + short terms.
    for (author, expected) in [
        (HistoryAuthor::User, vec![msg_wild_user]),
        (HistoryAuthor::Bot, vec![msg_bot_wild]),
    ] {
        let history = reader
            .search_conversation_history(HistorySearchRequest {
                chat: group_a,
                terms: vec!["100%_raw\\path".to_owned(), "ab".to_owned()],
                thread: None,
                author: Some(author),
                since: None,
                until: None,
                before_seq: None,
                max_seq: last_seq,
                limit: 10,
            })
            .await
            .unwrap();
        assert_eq!(
            history.iter().map(|m| m.id).collect::<Vec<_>>(),
            expected,
            "author filter {author:?} diverged"
        );
    }

    // File search: wildcard escaping, oldest carrier resolution, unattached file,
    // time window, and backslash escaping.
    let wild_files = reader
        .search_files("q1_100%_", &[group_a], None, None, 10)
        .await
        .unwrap();
    assert_eq!(wild_files.len(), 1);
    assert_eq!(wild_files[0].file.id, file_wild);
    assert_eq!(
        wild_files[0].carrier.as_ref().map(|m| m.id),
        Some(msg_wild_user),
        "carrier lookup must return the earliest carrier Message"
    );

    let orphan_files = reader
        .search_files("100%_orphan", &[group_a], None, None, 10)
        .await
        .unwrap();
    assert_eq!(orphan_files.len(), 1);
    assert_eq!(orphan_files[0].file.id, file_unattached);
    assert!(orphan_files[0].carrier.is_none());

    // File search cursor pages walk every matching File once on both dialects.
    let all_files = reader
        .search_files("q1", &[group_a, group_b], None, None, 10)
        .await
        .unwrap();
    let mut walked_files = Vec::new();
    let mut before = None;
    loop {
        let page = reader
            .search_files_before("q1", &[group_a, group_b], None, None, before, 1)
            .await
            .unwrap();
        let Some(last) = page.last() else {
            break;
        };
        assert!(page.len() <= 1, "a cursor page respects its limit");
        walked_files.push(last.file.id);
        before = Some((last.file.seq, last.file.id));
    }
    assert_eq!(
        walked_files,
        all_files.iter().map(|m| m.file.id).collect::<Vec<_>>(),
        "keyset File pages cover every match once"
    );

    let timed_files = reader
        .search_files(
            "q1_100%_",
            &[group_a, group_b],
            Some(history_at(17)),
            Some(history_at(20)),
            10,
        )
        .await
        .unwrap();
    assert_eq!(timed_files.len(), 1);
    assert_eq!(timed_files[0].file.id, file_other);
    assert_eq!(
        timed_files[0].carrier.as_ref().map(|m| m.id),
        Some(msg_other_chat)
    );

    assert!(
        reader
            .search_files("q1_100%\\", &[group_a, group_b], None, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        reader
            .search_files("q1", &[], None, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

/// Unified JSON-extracting projection reads (`Runs`, `Subagents`,
/// `PushNotifications`, and `AutomationBaseline`) behave identically across
/// SQLite (`json_*`) and PostgreSQL (`jsonb*` / `json_array_elements_text`).
async fn runs_subagents_tasks_notifications_and_baseline<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let editor = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let chat_msg = Id::new();
    let root_msg = Id::new();
    let reply_msg = Id::new();
    let bot_reply_msg = Id::new();
    let parent_run = Id::new();
    let active_main_run = Id::new();
    let child_done = Id::new();
    let child_active = Id::new();
    let sub_a = Id::new();
    let sub_b = Id::new();
    let task_done = Id::new();
    let task_active = Id::new();
    let task_blocker = Id::new();
    let task_ready_dep = Id::new();
    let task_still_blocked = Id::new();
    let work = Id::new();
    let baseline_run = Id::new();
    let baseline_action = Id::new();
    let sched_1 = history_at(100);
    let sha = "a".repeat(64);
    let plan_entries = json!([
        {"title": "Gather", "state": "done"},
        {"title": "Verify", "state": "done"},
    ]);

    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "runs-contract:setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(editor),
                        json!({"display_name": "Grace", "is_admin": false}),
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
                        json!({"group": group, "owner": owner, "name": "Ops"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({"group": group, "member": {"kind": "user", "id": editor}, "added_by": owner}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": chat_msg, "chat": chat, "text": "private root"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root_msg, "chat": group, "text": "group root"}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": reply_msg,
                            "chat": group,
                            "text": "thread reply",
                            "reply_to": root_msg,
                            "mentions": [owner],
                        }),
                    ),
                ],
            )
            .with_at(history_at(10)),
        )
        .await
        .unwrap();

    // Parent finished Run with read_file/write_file/list_files/shell actions,
    // Run metadata, and reasoning so `Runs(One|Ids|List)` exercise every join
    // and JSON path extract.
    let parent_cmd = Id::new();
    let act_read = Id::new();
    let act_write = Id::new();
    let act_list = Id::new();
    let act_shell = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "runs-contract:parent",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": parent_run, "chat": group, "bot": bot, "command": parent_cmd, "message": reply_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": parent_run, "chat": group, "bot": bot, "command": parent_cmd, "message": reply_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(bot),
                        json!({"run": parent_run, "step": 1, "tool_calls": 4}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": parent_run, "step": 1, "action": act_read, "tool": "read_file", "arguments": {"path": "/ws/a.txt"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": parent_run, "step": 1, "action": act_read, "tool": "read_file", "status": "succeeded", "output": "a"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": parent_run, "step": 1, "action": act_write, "tool": "write_file", "arguments": {"path": "/ws/b.txt", "content": "hi"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": parent_run, "step": 1, "action": act_write, "tool": "write_file", "status": "succeeded", "output": "ok"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": parent_run, "step": 1, "action": act_list, "tool": "list_files", "arguments": {"path": "/ws/dir"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": parent_run, "step": 1, "action": act_list, "tool": "list_files", "status": "succeeded", "output": "a.txt"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": parent_run, "step": 1, "action": act_shell, "tool": "shell", "arguments": {"command": "echo ok", "path": "/ws/ignored"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": parent_run, "step": 1, "action": act_shell, "tool": "shell", "status": "succeeded", "output": "ok"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({"message": bot_reply_msg, "chat": group, "text": "done", "reply_to": reply_msg, "run": parent_run}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": parent_run, "status": "succeeded", "reply": bot_reply_msg, "usage": null, "error": null}),
                    )
                    .acting(owner),
                ],
            )
            .with_at(history_at(20))
            .with_run_metadata(RunMetadataWrite {
                run: parent_run,
                model_name: "model-alpha".to_owned(),
                thinking_level: Some(ThinkingLevel::High),
            })
            .with_reasoning(ReasoningWrite {
                run: parent_run,
                step: 1,
                row: Some(reasoning_row(Some("Parent thought."))),
            }),
        )
        .await
        .unwrap();

    // Automation Watcher baseline + prompt updates (including a prompt-less pause).
    let baseline_cmd = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "runs-contract:standing",
                vec![
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": group,
                            "creator": owner,
                            "name": "Watch",
                            "trigger": {"kind": "watch", "command": "echo ok", "every_seconds": 300},
                            "prompt": "initial prompt",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::AutomationUpdated,
                        Author::Bot(bot),
                        json!({"work": work, "prompt": "updated prompt"}),
                    )
                    .acting(editor),
                    EventDraft::new(
                        EventKind::AutomationUpdated,
                        Author::Bot(bot),
                        json!({"work": work, "paused": true}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": baseline_run,
                            "chat": group,
                            "bot": bot,
                            "command": baseline_cmd,
                            "message": root_msg,
                            "origin": "automation",
                            "automation": work,
                            "quiet": true,
                            "automation_command": "echo ok",
                            "automation_interval": 300,
                            "automation_generation": 0,
                            "automation_scheduled_at": sched_1,
                            "automation_manual": false,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": baseline_run, "chat": group, "bot": bot, "command": baseline_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(bot),
                        json!({"run": baseline_run, "step": 1, "tool_calls": 1}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": baseline_run, "step": 1, "action": baseline_action, "tool": "shell", "arguments": {"command": "echo ok"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": baseline_run,
                            "step": 1,
                            "action": baseline_action,
                            "tool": "shell",
                            "status": "succeeded",
                            "output": "ok\n",
                            "shell": {
                                "exit_code": 0,
                                "stdout_sha256": sha,
                                "stdout": "ok\n",
                                "stdout_truncated": false,
                                "stdout_complete": true,
                            },
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": baseline_run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::AutomationFired,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "scheduled_at": sched_1,
                            "outcome": {"kind": "checked", "run": baseline_run},
                        }),
                    )
                    .acting(owner),
                ],
            )
            .with_at(history_at(25)),
        )
        .await
        .unwrap();

    // Active main Run + finished/active Subagents + Board Tasks with dependencies.
    let active_cmd = Id::new();
    let child_done_cmd = Id::new();
    let child_active_cmd = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "runs-contract:subagents-and-tasks",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": active_main_run, "chat": group, "bot": bot, "command": active_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": active_main_run, "chat": group, "bot": bot, "command": active_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": child_done,
                            "chat": group,
                            "bot": bot,
                            "command": child_done_cmd,
                            "message": reply_msg,
                            "origin": "subagent",
                            "subagent": sub_a,
                            "subagent_title": "Research",
                            "subagent_parent": parent_run,
                            "input": "check docs",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": child_done, "chat": group, "bot": bot, "command": child_done_cmd, "message": reply_msg, "subagent": sub_a}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(bot),
                        json!({
                            "run": child_done,
                            "step": 1,
                            "content": "planning",
                            "calls": [{
                                "call": "plan-1",
                                "tool": neha::tool::PLAN,
                                "arguments": {"entries": plan_entries},
                            }],
                            "usage": null,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunPlanned,
                        Author::Bot(bot),
                        json!({"run": child_done, "step": 1, "call": "plan-1", "entries": plan_entries}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(bot),
                        json!({"run": child_done, "step": 1, "tool_calls": 1}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(bot),
                        json!({"run": child_done, "step": 2, "tool_calls": 0}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(bot),
                        json!({"run": child_done, "step": 2, "content": "child result", "calls": [], "usage": null}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": child_done, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": child_active,
                            "chat": chat,
                            "bot": bot,
                            "command": child_active_cmd,
                            "message": chat_msg,
                            "origin": "subagent",
                            "subagent": sub_b,
                            "subagent_title": "Live",
                            "subagent_parent": parent_run,
                            "input": "still running",
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": child_active, "chat": chat, "bot": bot, "command": child_active_cmd, "message": chat_msg, "subagent": sub_b}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStep,
                        Author::Bot(bot),
                        json!({"run": child_active, "step": 1, "tool_calls": 0}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task": task_done, "group": group, "root_message": root_msg, "owner": owner, "tags": [], "needs": [], "state": "ready"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::Bot(bot),
                        json!({"task": task_done, "state": "claimed", "run": parent_run, "bot": bot, "by": bot}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::Bot(bot),
                        json!({"task": task_done, "state": "completed", "by": bot}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task": task_active, "group": group, "root_message": root_msg, "owner": owner, "tags": [], "needs": [], "state": "ready"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::Bot(bot),
                        json!({"task": task_active, "state": "claimed", "run": active_main_run, "bot": bot, "by": bot}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task": task_blocker, "group": group, "root_message": root_msg, "owner": owner, "tags": [], "needs": [], "state": "ready"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task": task_ready_dep, "group": group, "root_message": root_msg, "owner": owner, "tags": [], "needs": [task_active, task_done], "state": "waiting"}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task": task_still_blocked, "group": group, "root_message": root_msg, "owner": owner, "tags": [], "needs": [task_active, task_blocker], "state": "waiting"}),
                    ),
                ],
            )
            .with_at(history_at(30)),
        )
        .await
        .unwrap();

    let (_, last_seq) = fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    // 1. ReadRequest::Runs (One / Ids / Children / List) + action_path extraction.
    let one = reader.run_snapshot(parent_run).await.unwrap().unwrap();
    assert_eq!(one.run.actions.len(), 4);
    assert!(one.has_reasoning);
    let meta = one.metadata.as_ref().unwrap();
    assert_eq!(meta.model_name, "model-alpha");
    assert_eq!(meta.thinking_level, Some(ThinkingLevel::High));
    assert!(one.run.finished_at.is_some());

    let by_ids = reader.runs_by_ids(&[parent_run]).await.unwrap();
    assert_eq!(by_ids.watermark, last_seq);
    assert_eq!(by_ids.runs.len(), 1);
    let extracted_paths: Vec<(&str, Option<&str>)> = by_ids.runs[0]
        .action_tools
        .iter()
        .map(|tool| (tool.tool.as_str(), tool.path.as_deref()))
        .collect();
    assert_eq!(
        extracted_paths,
        vec![
            ("read_file", Some("/ws/a.txt")),
            ("write_file", Some("/ws/b.txt")),
            ("list_files", Some("/ws/dir")),
            ("shell", None),
        ]
    );
    let baseline_by_id = reader.runs_by_ids(&[baseline_run]).await.unwrap();
    assert_eq!(baseline_by_id.runs.len(), 1);
    let baseline_tool = &baseline_by_id.runs[0].action_tools[0];
    assert_eq!(baseline_tool.tool, "shell");
    assert_eq!(baseline_tool.status, neha::record::ActionStatus::Succeeded);
    assert_eq!(baseline_tool.command.as_deref(), Some("echo ok"));
    assert_eq!(baseline_tool.exit_code, Some(0));
    assert_eq!(baseline_tool.error, None);

    let group_children = reader
        .run_children(parent_run, owner, group, 10)
        .await
        .unwrap();
    assert_eq!(
        group_children
            .runs
            .iter()
            .map(|snap| snap.run.id)
            .collect::<Vec<_>>(),
        vec![child_done]
    );
    let chat_children = reader
        .run_children(parent_run, owner, chat, 10)
        .await
        .unwrap();
    assert_eq!(
        chat_children
            .runs
            .iter()
            .map(|snap| snap.run.id)
            .collect::<Vec<_>>(),
        vec![child_active]
    );

    let page = reader
        .run_page(RunListQuery {
            acting: owner,
            chats: vec![group],
            bot: Some(bot),
            chat: Some(group),
            thread: Some(root_msg),
            before_seq: None,
            terminal_limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(
        page.runs.iter().map(|snap| snap.run.id).collect::<Vec<_>>(),
        vec![baseline_run, parent_run, active_main_run]
    );
    let parent_in_page = page
        .runs
        .iter()
        .find(|snap| snap.run.id == parent_run)
        .unwrap();
    assert_eq!(parent_in_page.action_tools.len(), 4);
    assert_eq!(
        parent_in_page.action_tools[0].path.as_deref(),
        Some("/ws/a.txt")
    );
    assert_eq!(parent_in_page.action_tools[3].path, None);

    // 2. ReadRequest::Subagents (json_array_length vs jsonb_array_length, active_only, thread).
    let all_subs = reader
        .subagent_runs(SubagentQuery {
            bot: Some(bot),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        all_subs.runs.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![child_active, child_done]
    );
    let done_sub = all_subs.runs.iter().find(|r| r.id == child_done).unwrap();
    assert_eq!(done_sub.steps, 2);
    assert_eq!(done_sub.plan, 2);
    assert_eq!(done_sub.result.as_deref(), Some("child result"));
    assert_eq!(done_sub.title.as_deref(), Some("Research"));

    let active_subs = reader
        .subagent_runs(SubagentQuery {
            bot: Some(bot),
            active_only: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(active_subs.runs.len(), 1);
    assert_eq!(active_subs.runs[0].id, child_active);
    assert_eq!(active_subs.runs[0].steps, 0);
    assert_eq!(active_subs.runs[0].plan, 0);
    assert_eq!(active_subs.runs[0].result, None);
    assert_eq!(active_subs.runs[0].error, None);

    let thread_subs = reader
        .subagent_runs(SubagentQuery {
            chat: Some(group),
            bot: Some(bot),
            acting: Some(owner),
            thread: Some(Some(root_msg)),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        thread_subs.runs.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![child_done]
    );
    let chat_subs = reader
        .subagent_runs(SubagentQuery {
            chat: Some(chat),
            bot: Some(bot),
            acting: Some(owner),
            thread: Some(None),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        chat_subs.runs.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![child_active]
    );

    // 3. ReadRequest::PushNotifications (`json_extract`/`json_type` vs `jsonb`).
    let push = reader
        .push_notifications(PushNotificationRequest {
            runs: vec![parent_run],
            ..Default::default()
        })
        .await
        .unwrap();
    let push_run = &push.runs[&parent_run];
    assert_eq!(push_run.source_reply_to, Some(root_msg));
    assert_eq!(push_run.reply, Some(bot_reply_msg));
    assert_eq!(push_run.thread, Some(root_msg));
    assert!(!push_run.quiet);
    assert!(push.messages.contains_key(&root_msg));
    assert!(push.messages.contains_key(&bot_reply_msg));
    assert_eq!(push.messages[&reply_msg].mentions, vec![owner]);
    assert_eq!(push.bot_names.get(&bot).map(String::as_str), Some("Scout"));

    // 4. ReadRequest::AutomationBaseline.
    let baseline = reader
        .automation_baseline(AutomationBaselineRequest {
            work,
            current_run: Id::new(),
            command: Some("echo ok".to_owned()),
            interval: Some(300),
            generation: Some(0),
            manual: false,
            scheduled_at: history_at(400),
            seq: last_seq.next().unwrap(),
        })
        .await
        .unwrap()
        .expect("matching Watcher baseline");
    assert_eq!(baseline.exit_code, Some(0));
    assert_eq!(baseline.stdout, "ok\n");
    assert!(
        reader
            .automation_baseline(AutomationBaselineRequest {
                work,
                current_run: Id::new(),
                command: Some("echo ok".to_owned()),
                interval: Some(300),
                generation: Some(1),
                manual: false,
                scheduled_at: history_at(400),
                seq: last_seq.next().unwrap(),
            })
            .await
            .unwrap()
            .is_none()
    );

    // 5. Action summary SQL branches (failed shell + non-zero exit + UTF-8,
    // non-string command, MCP-owned shell, run_skill_script) on SQLite & PG.
    let summary_run = Id::new();
    let summary_cmd = Id::new();
    let failed_shell_act = Id::new();
    let non_string_shell_act = Id::new();
    let mcp_shell_act = Id::new();
    let skill_script_act = Id::new();
    let update_act = Id::new();
    let nul_shell_act = Id::new();
    let listed_act = Id::new();
    let process_start_act = Id::new();
    let process_read_act = Id::new();
    let app_windows_act = Id::new();
    let app_observe_act = Id::new();
    let app_act_act = Id::new();
    let browser_act_act = Id::new();
    let mcp_server = Id::new();
    let skill_id = Id::new();
    let large_listing = (0..1500)
        .map(|index| format!("file-{index}.txt"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(large_listing.len() > 4096);
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "runs-contract:action-summary-branches",
                vec![
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": summary_run, "chat": chat, "bot": bot, "command": summary_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "chat": chat, "bot": bot, "command": summary_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 1, "action": failed_shell_act, "tool": "shell", "arguments": {"command": "echo 沧州天气"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({
                            "run": summary_run,
                            "step": 1,
                            "action": failed_shell_act,
                            "tool": "shell",
                            "status": "failed",
                            "output": "",
                            "error": "exit status 2",
                            "shell": {
                                "exit_code": 2,
                                "stdout_sha256": sha,
                                "stdout": "",
                                "stdout_truncated": false,
                                "stdout_complete": true,
                            },
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 1, "action": non_string_shell_act, "tool": "shell", "arguments": {"command": {"nested": true}}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 1, "action": non_string_shell_act, "tool": "shell", "status": "failed", "output": "", "error": "invalid command"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 1, "action": mcp_shell_act, "tool": "shell", "server": mcp_server, "arguments": {"query": " \n\t ", "command": "mcp-arg"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 1, "action": mcp_shell_act, "tool": "shell", "server": mcp_server, "status": "succeeded", "output": "ok"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 1, "action": skill_script_act, "tool": "run_skill_script", "skill": skill_id, "script": "scripts/run.sh", "arguments": {}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 1, "action": skill_script_act, "tool": "run_skill_script", "status": "succeeded", "output": "ok"}),
                    )
                    .acting(owner),
                    // Rust JSON strings can contain an escaped NUL. A failed
                    // management action must not make the whole page unreadable.
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 2, "action": update_act, "tool": "space_update_bot", "arguments": {"bot": bot, "instructions": "one\0two"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 2, "action": update_act, "tool": "space_update_bot", "status": "failed", "output": ""}),
                    )
                    .acting(owner),
                    // The JSON extraction guard must keep a NUL-bearing
                    // arguments_json readable on both backends.
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 3, "action": nul_shell_act, "tool": "shell", "arguments": {"command": "echo one\0two", "summary": "安全说明"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 3, "action": nul_shell_act, "tool": "shell", "status": "succeeded", "output": "ok"}),
                    )
                    .acting(owner),
                    // A complete listing output above 4 KiB stays available
                    // for result hints.
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 3, "action": listed_act, "tool": "list_files", "arguments": {"path": "docs"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 3, "action": listed_act, "tool": "list_files", "status": "succeeded", "output": large_listing.clone()}),
                    )
                    .acting(owner),
                    // Vault-withheld or otherwise non-JSON process_start output
                    // stays free text instead of being cast to jsonb.
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 4, "action": process_start_act, "tool": "process_start", "arguments": {"command": "sleep 1", "label": "run tests"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 4, "action": process_start_act, "tool": "process_start", "status": "succeeded", "output": "the action ran, but its output was withheld"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 4, "action": process_read_act, "tool": "process_read", "arguments": {"session_id": "sess-1"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 4, "action": process_read_act, "tool": "process_read", "status": "succeeded", "output": "ok"}),
                    )
                    .acting(owner),
                    // App and browser tools carry their intent summary into
                    // `RunActionTool.intent` like the other broad tools.
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 5, "action": app_windows_act, "tool": "app_windows", "arguments": {"query": "notes", "summary": "find the log window"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 5, "action": app_windows_act, "tool": "app_windows", "status": "succeeded", "output": "[]"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 5, "action": app_observe_act, "tool": "app_observe", "arguments": {"app": "app-1", "summary": "observe the log window"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 5, "action": app_observe_act, "tool": "app_observe", "status": "succeeded", "output": "ok"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 5, "action": app_act_act, "tool": "app_act", "arguments": {"app": "app-1", "actions": [{"kind": "click", "target": "@obs-1:e2"}], "summary": "click refresh"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 5, "action": app_act_act, "tool": "app_act", "status": "succeeded", "output": "ok"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 5, "action": browser_act_act, "tool": "browser_act", "arguments": {"actions": [{"kind": "click", "target": "@e1"}], "summary": "open the report"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "step": 5, "action": browser_act_act, "tool": "browser_act", "status": "succeeded", "output": "ok"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": summary_run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                    )
                    .acting(owner),
                ],
            )
            .with_at(history_at(31)),
        )
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let summary_by_id = reader.runs_by_ids(&[summary_run]).await.unwrap();
    let summary_tools = &summary_by_id.runs[0].action_tools;
    assert_eq!(summary_tools.len(), 13);
    assert_eq!(summary_tools[4].instructions_bot, Some(bot));
    assert_eq!(summary_tools[0].status, neha::record::ActionStatus::Failed);
    assert_eq!(summary_tools[0].command.as_deref(), Some("echo 沧州天气"));
    assert_eq!(summary_tools[0].exit_code, Some(2));
    assert_eq!(summary_tools[0].error.as_deref(), Some("exit status 2"));
    assert_eq!(summary_tools[0].intent, None);
    assert_eq!(summary_tools[0].mcp_arg, None);

    assert_eq!(
        summary_tools[1].command, None,
        "non-string JSON arguments.command must resolve to None on both SQLite and PostgreSQL"
    );
    assert_eq!(summary_tools[2].server, Some(mcp_server));
    assert_eq!(
        summary_tools[2].command, None,
        "MCP tool named shell must not extract built-in shell command"
    );
    assert_eq!(
        summary_tools[2].mcp_arg.as_deref(),
        Some("mcp-arg"),
        "an MCP call keeps its fallback scalar without casting NUL-bearing text to jsonb"
    );
    assert_eq!(summary_tools[3].script.as_deref(), Some("scripts/run.sh"));
    assert_eq!(summary_tools[3].skill_arg, None);
    assert_eq!(
        summary_tools[4].intent, None,
        "a tool outside the summary extraction stays None even with NUL-bearing arguments"
    );
    assert_eq!(summary_tools[4].mcp_arg, None);
    assert_eq!(summary_tools[4].screen_kinds, None);
    assert_eq!(summary_tools[4].listing_output, None);
    assert!(
        summary_tools[..6]
            .iter()
            .all(|action| action.listing_output.is_none()),
        "only listing tools carry complete output"
    );
    assert_eq!(summary_tools[5].tool, "shell");
    assert_eq!(
        summary_tools[5].status,
        neha::record::ActionStatus::Succeeded
    );
    assert!(
        summary_tools[5].intent.is_none() || summary_tools[5].intent.as_deref() == Some("安全说明"),
        "a NUL-bearing arguments_json stays readable through the JSON guard"
    );
    assert_eq!(summary_tools[6].tool, "list_files");
    assert_eq!(summary_tools[6].path.as_deref(), Some("docs"));
    assert_eq!(
        summary_tools[6].listing_output.as_deref(),
        Some(large_listing.as_str()),
        "a complete listing above 4 KiB keeps its whole output for count hints"
    );
    assert_eq!(summary_tools[7].tool, "process_start");
    assert_eq!(
        summary_tools[7].process_session, None,
        "non-JSON process_start output must not fail the read or yield a session"
    );
    assert_eq!(summary_tools[8].tool, "process_read");
    assert_eq!(
        summary_tools[8].process_session.as_deref(),
        Some("sess-1"),
        "follow-up actions keep their session_id argument"
    );
    for (index, (tool, intent)) in [
        ("app_windows", "find the log window"),
        ("app_observe", "observe the log window"),
        ("app_act", "click refresh"),
        ("browser_act", "open the report"),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(summary_tools[9 + index].tool, tool);
        assert_eq!(
            summary_tools[9 + index].intent.as_deref(),
            Some(intent),
            "{tool} carries its summary as intent"
        );
    }
}

/// INT4-decoding projection reads, routing, cold read, projection metadata,
/// rebuild parity, continuations, secret CAS/prefix deletion, atomic channel
/// secret mutations, and offline restore credential invalidation agree across
/// SQLite and PostgreSQL.
async fn int4_projections_cold_read_metadata_and_aux_parity<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let handoff_computer = Id::new();
    let bot = Id::new();
    let handoff_bot = Id::new();
    let chat = Id::new();
    let handoff_chat = Id::new();
    let group = Id::new();
    let root_msg = Id::new();
    let reply_msg = Id::new();
    let handoff_msg = Id::new();
    let q_msg = Id::new();
    let file_id = Id::new();
    let task = Id::new();
    let page = Id::new();
    let work = Id::new();
    let finished_run = Id::new();
    let img_action = Id::new();
    let quiet_run = Id::new();
    let question_run = Id::new();
    let question = Id::new();
    let approval_run = Id::new();
    let approval_action = Id::new();
    let approval = Id::new();
    let running_run = Id::new();
    let queued_run = Id::new();
    let sched_1 = history_at(30);
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let image_sha = "1111111111111111111111111111111111111111111111111111111111111111";

    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "parity:setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/parity"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Primary", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": handoff_computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/parity-handoff"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": handoff_bot, "owner": owner, "name": "Specialist", "computer": handoff_computer, "chat": handoff_chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": handoff_chat, "owner": owner, "bot": handoff_bot}),
                    ),
                    EventDraft::new(
                        EventKind::GroupCreated,
                        Author::User(owner),
                        json!({"group": group, "owner": owner, "name": "Parity"}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": owner}),
                    ),
                    EventDraft::new(
                        EventKind::GroupMemberAdded,
                        Author::User(owner),
                        json!({"group": group, "member": {"kind": "bot", "id": handoff_bot}, "added_by": owner}),
                    ),
                ],
            )
            .with_at(history_at(10)),
        )
        .await
        .unwrap();

    let root_seq = append_history_message(
        fixture.store.as_ref(),
        "parity:root",
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": root_msg, "chat": group, "text": "root message"}),
        ),
        history_at(15),
    )
    .await;

    let finished_cmd = Id::new();
    let quiet_cmd = Id::new();
    let question_cmd = Id::new();
    let approval_cmd = Id::new();
    let running_cmd = Id::new();
    let queued_cmd = Id::new();
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "parity:corpus",
                vec![
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": reply_msg, "chat": group, "text": "human reply", "reply_to": root_msg}),
                    ),
                    EventDraft::new(
                        EventKind::FileAdded,
                        Author::User(owner),
                        json!({"file": file_id, "chat": group, "name": "spec.txt", "media_type": "text/plain", "size": 9, "sha256": sha}),
                    ),
                    EventDraft::new(
                        EventKind::TaskCreated,
                        Author::User(owner),
                        json!({"task": task, "group": group, "root_message": root_msg, "owner": owner, "tags": [], "needs": [], "state": "ready"}),
                    ),
                    EventDraft::new(
                        EventKind::PageCreated,
                        Author::Bot(bot),
                        json!({"page": page, "owner": owner, "bot": bot, "source_chat": group, "title": "Spec"}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::PageSaved,
                        Author::Bot(bot),
                        json!({"page": page, "version": 1, "media_type": "text/html", "size": 12, "sha256": sha}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::AutomationAdded,
                        Author::Bot(bot),
                        json!({
                            "work": work,
                            "bot": bot,
                            "conversation": group,
                            "creator": owner,
                            "name": "Check",
                            "trigger": {"kind": "watch", "command": "echo ok", "every_seconds": 300},
                            "prompt": "check",
                            "time_zone": "UTC",
                        }),
                    )
                    .acting(owner),
                    // 1. Finished Run with screenshot image and token usage.
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": finished_run, "chat": group, "bot": bot, "command": finished_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": finished_run, "chat": group, "bot": bot, "command": finished_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": handoff_msg,
                            "chat": group,
                            "text": "handing off",
                            "reply_to": root_msg,
                            "run": finished_run,
                            "runs": [Id::new()],
                            "mentions": [handoff_bot],
                            "handoff": {"root": root_msg, "hop": 1, "path": [bot, handoff_bot], "command": Id::new()},
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": finished_run, "step": 1, "action": img_action, "tool": "screenshot", "arguments": {}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionFinished,
                        Author::Bot(bot),
                        json!({"run": finished_run, "step": 1, "action": img_action, "tool": "screenshot", "status": "succeeded", "output": "", "image": image_sha}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({
                            "run": finished_run,
                            "status": "succeeded",
                            "reply": null,
                            "usage": {
                                "uncached_input": 100,
                                "cache_read": 20,
                                "cache_write": 5,
                                "output": 40,
                                "reasoning": 10,
                                "web_search_requests": 2,
                            },
                            "error": null,
                        }),
                    )
                    .acting(owner),
                    // 2. Quiet Automation check Run + firing row.
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": quiet_run,
                            "chat": group,
                            "bot": bot,
                            "command": quiet_cmd,
                            "message": root_msg,
                            "origin": "automation",
                            "automation": work,
                            "quiet": true,
                            "automation_command": "echo ok",
                            "automation_interval": 300,
                            "automation_generation": 0,
                            "automation_scheduled_at": sched_1,
                            "automation_manual": false,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": quiet_run, "chat": group, "bot": bot, "command": quiet_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": quiet_run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::AutomationFired,
                        Author::Bot(bot),
                        json!({"work": work, "scheduled_at": sched_1, "outcome": {"kind": "checked", "run": quiet_run}}),
                    )
                    .acting(owner),
                    // 3. Waiting Run parked on a Question.
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": question_run, "chat": group, "bot": bot, "command": question_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": question_run, "chat": group, "bot": bot, "command": question_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": q_msg,
                            "chat": group,
                            "text": "Need input",
                            "reply_to": root_msg,
                            "card": {"kind": "question", "question": question, "input": {"text": "Ship it?"}},
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::QuestionRequested,
                        Author::Bot(bot),
                        json!({
                            "question": question,
                            "message": q_msg,
                            "run": question_run,
                            "chat": group,
                            "bot": bot,
                            "acting": owner,
                            "step": 1,
                            "index": 0,
                            "call": "call-ask",
                            "input": {"text": "Ship it?"},
                        }),
                    )
                    .acting(owner),
                    // 4. Waiting Run parked on an undecided Approval.
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": approval_run, "chat": group, "bot": bot, "command": approval_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": approval_run, "chat": group, "bot": bot, "command": approval_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ActionStarted,
                        Author::Bot(bot),
                        json!({"run": approval_run, "step": 1, "action": approval_action, "tool": "shell", "arguments": {"command": "true"}}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::ApprovalRequested,
                        Author::Bot(bot),
                        json!({
                            "approval": approval,
                            "run": approval_run,
                            "bot": bot,
                            "computer": computer,
                            "chat": group,
                            "acting": owner,
                            "action": approval_action,
                            "index": 0,
                            "step": 1,
                            "call": "call-app",
                            "tool": "shell",
                            "arguments": {"command": "true"},
                            "summary": "shell: true",
                            "reason": "first_use_local",
                            "lasting_scope": null,
                            "cautions": ["not_undoable"],
                            "handoff": false,
                        }),
                    )
                    .acting(owner),
                    // 5. Running Run + Queued Run.
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": running_run, "chat": group, "bot": bot, "command": running_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": running_run, "chat": group, "bot": bot, "command": running_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({"run": queued_run, "chat": group, "bot": bot, "command": queued_cmd, "message": root_msg}),
                    )
                    .acting(owner),
                    // 6. Compaction boundary on the Group Thread.
                    EventDraft::new(
                        EventKind::ChatCompacted,
                        Author::Bot(bot),
                        json!({"chat": group, "thread": root_msg, "bot": bot, "up_to_seq": root_seq, "summary": "Thread summary"}),
                    )
                    .acting(owner),
                ],
            )
            .with_at(history_at(20)),
        )
        .await
        .unwrap();

    let (rebuilt_one, last_seq) = fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    // INT4-decoding projection reads.
    let questions = reader.questions_in(group, None).await.unwrap();
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].question, question);
    assert_eq!(questions[0].step, 1);
    assert!(!questions[0].expired);
    assert!(!questions[0].closed);
    assert_eq!(
        reader
            .question_by_id(question)
            .await
            .unwrap()
            .unwrap()
            .question,
        question
    );

    let stored_approval = reader.approval_by_id(approval).await.unwrap().unwrap();
    assert_eq!(stored_approval.approval, approval);
    assert_eq!(stored_approval.run, approval_run);
    assert_eq!(stored_approval.step, 1);

    let thread = reader.thread(Some(group), root_msg).await.unwrap().unwrap();
    assert_eq!(thread.id, root_msg);
    assert_eq!(thread.reply_count, 3);
    assert_eq!(
        reader.thread(None, root_msg).await.unwrap().unwrap().id,
        root_msg
    );

    let expected_usage = Usage {
        uncached_input: 100,
        cache_read: 20,
        cache_write: 5,
        output: 40,
        reasoning: 10,
        web_search_requests: 2,
    };
    let usages = reader.bot_usages(history_at(60)).await.unwrap();
    assert_eq!(usages[&bot].total, expected_usage);
    assert_eq!(usages[&bot].last_7_days, expected_usage);
    assert_eq!(usages[&bot].last_30_days, expected_usage);
    assert_eq!(
        reader.bot_usage(bot, history_at(60)).await.unwrap(),
        usages[&bot]
    );

    let identity = reader.run_identity(finished_run).await.unwrap().unwrap();
    assert_eq!(identity.id, finished_run);
    assert_eq!(identity.chat, group);
    assert_eq!(identity.thread, Some(root_msg));
    assert_eq!(identity.bot, bot);
    assert_eq!(identity.acting, owner);
    assert_eq!(identity.origin, RunOrigin::User);
    assert_eq!(identity.status, RunStatus::Succeeded);

    let action_img = reader
        .action_image(finished_run, img_action)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(action_img.run, finished_run);
    assert_eq!(action_img.digest.as_deref(), Some(image_sha));

    assert!(
        reader
            .bot_replied_since(BotReplyQuery {
                chat: group,
                thread: Some(root_msg),
                after: root_seq,
                upto: last_seq,
            })
            .await
            .unwrap()
    );
    assert!(
        !reader
            .bot_replied_since(BotReplyQuery {
                chat: group,
                thread: Some(root_msg),
                after: last_seq,
                upto: last_seq,
            })
            .await
            .unwrap()
    );

    assert_eq!(
        reader
            .handoff_count(HandoffBudgetRequest {
                chat: group,
                thread: Some(root_msg),
            })
            .await
            .unwrap(),
        1
    );

    let automation_history = reader.automation_history(work, 10).await.unwrap().unwrap();
    assert_eq!(automation_history.len(), 1);
    assert_eq!(automation_history[0].scheduled_at, sched_1);

    let wakeup = reader
        .wakeup_hydration(WakeupHydrationRequest {
            works: vec![(work, Some(sched_1))],
        })
        .await
        .unwrap();
    assert_eq!(wakeup.automation_firings.get(&work), Some(&vec![sched_1]));
    assert!(
        wakeup
            .quiet_runs
            .iter()
            .any(|row| row.run == quiet_run && row.work == work && row.scheduled_at == sched_1)
    );
    // An anchor strictly after `sched_1` excludes historical firings & quiet runs.
    let later_anchor = Timestamp::from_microseconds(sched_1.as_microseconds() + 1).unwrap();
    let skipped = reader
        .wakeup_hydration(WakeupHydrationRequest {
            works: vec![(work, Some(later_anchor))],
        })
        .await
        .unwrap();
    assert!(skipped.automation_firings.is_empty());
    assert!(skipped.quiet_runs.is_empty());
    // A paused recurring work (`None` anchor) keeps its automation_firings while
    // skipping quiet_runs.
    let paused = reader
        .wakeup_hydration(WakeupHydrationRequest {
            works: vec![(work, None)],
        })
        .await
        .unwrap();
    assert_eq!(paused.automation_firings.get(&work), Some(&vec![sched_1]));
    assert!(paused.quiet_runs.is_empty());
    // Empty work list (e.g., after AutomationRemoved) returns zero quiet runs.
    let removed = reader
        .wakeup_hydration(WakeupHydrationRequest { works: vec![] })
        .await
        .unwrap();
    assert!(removed.automation_firings.is_empty());
    assert!(removed.quiet_runs.is_empty());

    let scoped_files = reader.files_in_scope(group, vec![file_id]).await.unwrap();
    assert_eq!(scoped_files[&file_id].name, "spec.txt");
    assert!(
        reader
            .files_in_scope(chat, vec![file_id])
            .await
            .unwrap()
            .is_empty()
    );

    let compaction = reader
        .compaction(group, Some(root_msg), bot)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(compaction.up_to_seq, root_seq);
    assert_eq!(compaction.summary, "Thread summary");

    assert_eq!(
        reader.bot_affected_groups(handoff_bot).await.unwrap(),
        vec![group]
    );
    assert!(
        reader
            .bot_affected_groups(bot)
            .await
            .unwrap()
            .contains(&group)
    );

    let status_counts = reader.run_status_counts().await.unwrap();
    assert_eq!(
        (
            status_counts.queued,
            status_counts.running,
            status_counts.waiting
        ),
        (1, 1, 2)
    );
    let metrics = reader.projection_metrics().await.unwrap();
    assert_eq!(
        (
            metrics.queued,
            metrics.running,
            metrics.waiting,
            metrics.approvals_pending
        ),
        (1, 1, 2, 1)
    );
    assert_eq!(
        metrics
            .recent_runs
            .iter()
            .find(|r| r.id == finished_run)
            .unwrap()
            .usage,
        Some(expected_usage)
    );

    // routing_for.
    let routing = reader
        .routing_for(&RoutingIds {
            runs: vec![finished_run],
            approvals: vec![approval],
            tasks: vec![task],
            pages: vec![page],
            vault_requests: Vec::new(),
            messages: vec![root_msg],
        })
        .await
        .unwrap();
    assert_eq!(routing.runs[&finished_run].chat, group);
    assert_eq!(routing.runs[&finished_run].thread_id, Some(root_msg));
    assert_eq!(routing.message_threads.get(&root_msg), Some(&root_msg));
    assert_eq!(routing.approvals[&approval].run, approval_run);
    assert_eq!(routing.tasks[&task].group, group);
    assert_eq!(routing.pages[&page].owner, owner);
    assert!(!routing.pages[&page].read_only);

    // cold read (fresh hit + stale watermark).
    let bot_scope = RunScope::Bot {
        bot,
        chats: Vec::new(),
    };
    let mut cold_read_req = ColdReadRequest {
        expected_seq: last_seq,
        ..Default::default()
    };
    cold_read_req.file_ids.insert(file_id);
    cold_read_req.read_set.insert_file(file_id, group);
    cold_read_req.file_scopes.insert(group);
    cold_read_req.sql_messages.insert((root_msg, group));
    cold_read_req.sql_pages.insert(page);
    cold_read_req.sql_runs.insert(finished_run);
    cold_read_req.sql_questions.insert(question);
    cold_read_req
        .sql_automation_firing_occurrences
        .insert((work, sched_1));
    cold_read_req
        .sql_compactions
        .insert((group, Some(root_msg), bot));
    cold_read_req.sql_group_threads.insert((group, root_msg));
    cold_read_req.run_scopes.push(bot_scope.clone());

    let batch = reader.read_cold(cold_read_req).await.unwrap();
    assert!(!batch.stale);
    assert_eq!(batch.watermark, last_seq);
    assert!(batch.cold.files.get_keyed(&(file_id, group)).is_some());
    assert!(batch.cold.messages.get_first(root_msg, group).is_some());
    assert!(batch.cold.pages[&page].versions.contains_key(&1));
    assert_eq!(batch.cold.terminal_runs[&finished_run].actions.len(), 1);
    assert!(batch.cold.questions.contains_key(&question));
    assert_eq!(
        batch.cold.automation_firings.get(&work).map(Vec::len),
        Some(1)
    );
    assert!(
        batch
            .cold
            .compactions
            .contains_key(&(group, Some(root_msg), bot))
    );
    assert!(batch.cold.group_threads[&group].contains_key(&root_msg));
    assert_eq!(
        batch.cold.active_run_ids[&bot_scope],
        BTreeSet::from([queued_run, running_run, question_run, approval_run])
    );

    let stale = reader
        .read_cold(ColdReadRequest {
            expected_seq: Seq::ZERO,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(stale.stale);
    assert_eq!(stale.watermark, last_seq);

    // projection_metadata() + rebuild_projections() parity.
    let meta = fixture.store.projection_metadata().await.unwrap();
    assert_eq!(meta.last_seq, last_seq);
    assert_eq!(meta.trust(), ProjectionTrust::Trusted);

    let (rebuilt_two, rebuilt_seq) = fixture.rebuild_projections().await;
    assert_eq!(rebuilt_seq, last_seq);
    assert_eq!(rebuilt_two.users.len(), rebuilt_one.users.len());
    assert!(rebuilt_two.questions.contains_key(&question));
    assert!(reader.approval_by_id(approval).await.unwrap().is_some());
    assert_eq!(
        fixture.store.projection_metadata().await.unwrap().trust(),
        ProjectionTrust::Trusted
    );

    // continuation: write, replace, delete.
    let cont_v1 = neha::Continuation {
        protocol: "responses".to_owned(),
        provider: "openai".to_owned(),
        model: "gpt-test".to_owned(),
        state: json!({"id": "resp_1"}),
    };
    let cont_v2 = neha::Continuation {
        state: json!({"id": "resp_2"}),
        ..cont_v1.clone()
    };
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "parity:cont:v1",
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(owner),
                    json!({}),
                )],
            )
            .with_continuation(ContinuationWrite {
                run: running_run,
                step: 1,
                continuation: Some(cont_v1.clone()),
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.store.continuation(running_run, 1).await.unwrap(),
        Some(cont_v1)
    );
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "parity:cont:v2",
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(owner),
                    json!({}),
                )],
            )
            .with_continuation(ContinuationWrite {
                run: running_run,
                step: 1,
                continuation: Some(cont_v2.clone()),
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.store.continuation(running_run, 1).await.unwrap(),
        Some(cont_v2)
    );
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "parity:cont:del",
                vec![EventDraft::new(
                    EventKind::InvitationChanged,
                    Author::User(owner),
                    json!({}),
                )],
            )
            .with_continuation(ContinuationWrite {
                run: running_run,
                step: 1,
                continuation: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.store.continuation(running_run, 1).await.unwrap(),
        None
    );

    // replace_secret, get_or_create_secret, and UTF-8 prefix delete_secrets (substr INT4).
    assert_eq!(
        fixture
            .store
            .get_or_create_secret("pfx:a".to_owned(), b"v1".to_vec())
            .await
            .unwrap(),
        b"v1"
    );
    assert_eq!(
        fixture
            .store
            .get_or_create_secret("pfx:a".to_owned(), b"v2".to_vec())
            .await
            .unwrap(),
        b"v1"
    );
    assert!(
        !fixture
            .store
            .replace_secret("pfx:a", b"wrong", b"v2".to_vec())
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .replace_secret("pfx:a", b"v1", b"v2".to_vec())
            .await
            .unwrap()
    );
    assert_eq!(
        fixture.store.secret("pfx:a").await.unwrap().as_deref(),
        Some(&b"v2"[..])
    );
    for (name, bytes) in [
        ("pfx:日本語:1", &b"u1"[..]),
        ("pfx:日本語:2", &b"u2"[..]),
        ("pfx:日本:keep", &b"uk"[..]),
    ] {
        fixture
            .store
            .put_secret(name.to_owned(), bytes.to_vec())
            .await
            .unwrap();
    }
    fixture
        .store
        .delete_secrets("pfx:日本語:".to_owned())
        .await
        .unwrap();
    assert_eq!(fixture.store.secret("pfx:日本語:1").await.unwrap(), None);
    assert_eq!(fixture.store.secret("pfx:日本語:2").await.unwrap(), None);
    assert_eq!(
        fixture
            .store
            .secret("pfx:日本:keep")
            .await
            .unwrap()
            .as_deref(),
        Some(&b"uk"[..])
    );
    assert_eq!(
        fixture.store.secret("pfx:a").await.unwrap().as_deref(),
        Some(&b"v2"[..])
    );

    // Atomic channel connection + secret save/disable/delete.
    let conn1 = channel_connection(Id::new(), "weixin");
    let run_origin_1 = Id::new();
    let app_tag_1 = Id::new();
    fixture
        .store
        .save_channel_connection_with_secret(
            conn1.clone(),
            "chan:tok:1".to_owned(),
            b"tok-1".to_vec(),
        )
        .await
        .unwrap();
    fixture
        .store
        .record_channel_run_origin(run_origin_1, conn1.id)
        .await
        .unwrap();
    fixture
        .store
        .mark_channel_inbound(conn1.id, "ext-1".to_owned(), "routed".to_owned(), 100)
        .await
        .unwrap();
    fixture
        .store
        .record_channel_approval_tag(conn1.id, app_tag_1, "A1".to_owned(), 100)
        .await
        .unwrap();
    assert_eq!(
        fixture.store.secret("chan:tok:1").await.unwrap().as_deref(),
        Some(&b"tok-1"[..])
    );
    fixture
        .store
        .delete_channel_connection_with_secret(conn1.id, "chan:tok:1".to_owned())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_connection(conn1.id).await.unwrap(),
        None
    );
    assert_eq!(fixture.store.secret("chan:tok:1").await.unwrap(), None);
    assert_eq!(
        fixture
            .store
            .channel_run_origin(run_origin_1)
            .await
            .unwrap(),
        None
    );
    assert!(
        !fixture
            .store
            .channel_inbound_seen(conn1.id, "ext-1".to_owned())
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .channel_approval_tag(conn1.id, app_tag_1)
            .await
            .unwrap(),
        None
    );

    let conn2 = channel_connection(Id::new(), "weixin");
    let run_origin_2 = Id::new();
    fixture
        .store
        .save_channel_connection_with_secret(
            conn2.clone(),
            "chan:tok:2".to_owned(),
            b"tok-2".to_vec(),
        )
        .await
        .unwrap();
    fixture
        .store
        .record_channel_run_origin(run_origin_2, conn2.id)
        .await
        .unwrap();
    fixture
        .store
        .delete_channel_connection_with_secret(conn2.id, "chan:tok:2".to_owned())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.channel_connection(conn2.id).await.unwrap(),
        None
    );
    assert_eq!(fixture.store.secret("chan:tok:2").await.unwrap(), None);
    assert_eq!(
        fixture
            .store
            .channel_run_origin(run_origin_2)
            .await
            .unwrap(),
        None
    );

    // invalidate_restored_credentials() clears worker:* secrets while preserving provider:* secrets.
    fixture
        .store
        .put_secret("worker:ephemeral".to_owned(), b"bye".to_vec())
        .await
        .unwrap();
    fixture
        .store
        .put_secret("provider:keep".to_owned(), b"stay".to_vec())
        .await
        .unwrap();

    fixture
        .store
        .invalidate_restored_credentials()
        .await
        .unwrap();

    assert_eq!(
        fixture.store.secret("worker:ephemeral").await.unwrap(),
        None
    );
    assert_eq!(
        fixture
            .store
            .secret("provider:keep")
            .await
            .unwrap()
            .as_deref(),
        Some(&b"stay"[..])
    );
}

fn assert_resume_deadline(due: Option<Timestamp>, before: Timestamp, after: Timestamp) {
    let due = due.expect("an in-flight archive or restore has a resume deadline");
    assert!(
        due.as_microseconds() >= before.as_microseconds() + ARCHIVE_RESUME_MICROS,
        "resume deadline {due:?} must be at least the resume delay after {before:?}"
    );
    assert!(
        due.as_microseconds() <= after.as_microseconds() + ARCHIVE_RESUME_MICROS,
        "resume deadline {due:?} must be anchored to the wake instant, not the old deadline"
    );
}

fn background_row(computer: Id, bot: Id, chat: Id, owner_key: &str) -> BackgroundProcessRow {
    BackgroundProcessRow {
        computer_id: computer,
        session_id: "ps-session".to_owned(),
        bot_id: bot,
        chat_id: chat,
        thread_id: None,
        origin_message_id: Id::new(),
        origin_run_id: None,
        externally_tainted: false,
        acting_user_id: Id::new(),
        owner_key: owner_key.to_owned(),
        label: "dev server".to_owned(),
        command_summary: "npm run dev".to_owned(),
        cwd: "/work".to_owned(),
        pty: true,
        notify_on_exit: true,
        watch_id: None,
        watch_idle_secs: None,
        watch_max_secs: None,
        consecutive_auto_wakes: 0,
        status: BackgroundProcessStatus::Running,
        exit_code: None,
        created_at: 1_000,
        updated_at: 1_000,
        exited_at: None,
        expires_at: None,
        agent_tool: None,
        agent_session_id: None,
        conversation_snapshot: None,
    }
}

async fn workspace_archive_ledger_round_trips_and_gates_transitions<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    assert!(
        first
            .store
            .workspace_archive_multipart_writable()
            .await
            .unwrap(),
        "a current schema allows multipart Workspace archive uploads"
    );
    assert!(
        first
            .store
            .computer_workspace_archives()
            .await
            .unwrap()
            .is_empty()
    );
    let computer = Id::new();
    assert_eq!(
        first
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap(),
        None
    );
    // Archiving is off by default: an active row still yields no deadline.
    assert_eq!(first.store.earliest_archive_due_at().await.unwrap(), None);
    // Tracking writes are also skipped while archiving is off, so a default
    // deployment runs no extra transaction and writes no ledger row.
    first
        .store
        .record_workspace_awake(computer, 900)
        .await
        .unwrap();
    first
        .store
        .record_computer_unassigned(computer, 901)
        .await
        .unwrap();
    first
        .store
        .clear_computer_unassigned(computer, 902)
        .await
        .unwrap();
    assert_eq!(
        first
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap(),
        None,
        "archiving off leaves no ledger row for tracking writes"
    );
    assert!(
        first
            .store
            .computer_workspace_archives()
            .await
            .unwrap()
            .is_empty()
    );
    first.store.set_workspace_archive_idle_days(7);

    first
        .store
        .record_workspace_awake(computer, 1_000)
        .await
        .unwrap();
    let active = WorkspaceArchiveRow {
        multipart_upload_id: None,
        computer_id: computer,
        state: WorkspaceArchiveState::Active,
        last_awake_at: 1_000,
        unassigned_since: None,
        archive_generation: 0,
        object_key: None,
        sha256: None,
        bytes: None,
        updated_at: 1_000,
    };
    assert_eq!(
        first
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap(),
        Some(active.clone())
    );
    // Another Space never sees this archive ledger row.
    assert_eq!(
        second
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap(),
        None
    );
    assert!(
        second
            .store
            .computer_workspace_archives()
            .await
            .unwrap()
            .is_empty()
    );

    let day = 86_400_000_000_i64;
    let idle_due = Timestamp::from_microseconds(1_000 + 7 * day).unwrap();
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(idle_due)
    );
    assert_eq!(active.archive_due_at(7), Some(idle_due));
    assert_eq!(active.archive_due_at(0), None);

    // Removing the last Bot accelerates the deadline to that instant.
    first
        .store
        .record_computer_unassigned(computer, 2_000)
        .await
        .unwrap();
    assert_eq!(
        first
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap()
            .unassigned_since,
        Some(2_000)
    );
    // A repeated removal keeps the first instant.
    first
        .store
        .record_computer_unassigned(computer, 3_000)
        .await
        .unwrap();
    let row = first
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.unassigned_since, Some(2_000));
    assert_eq!(row.updated_at, 3_000);
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(2_000).unwrap())
    );

    // Assigning a new Bot clears the unassigned instant; the idle deadline
    // becomes authoritative again.
    first
        .store
        .clear_computer_unassigned(computer, 4_000)
        .await
        .unwrap();
    let row = first
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.unassigned_since, None);
    assert_eq!(row.updated_at, 4_000);
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(idle_due)
    );

    // Zero idle days disables archiving; always-on does too.
    first.store.set_workspace_archive_idle_days(0);
    assert_eq!(first.store.earliest_archive_due_at().await.unwrap(), None);
    first.store.set_workspace_archive_idle_days(7);
    first.store.set_workspace_archive_enabled(false);
    assert_eq!(first.store.earliest_archive_due_at().await.unwrap(), None);
    // Always-on keeps the existing row readable but skips new tracking writes.
    first
        .store
        .record_workspace_awake(computer, 4_500)
        .await
        .unwrap();
    let unchanged = first
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.last_awake_at, 1_000);
    assert_eq!(unchanged.updated_at, 4_000);
    first.store.set_workspace_archive_enabled(true);
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(idle_due)
    );

    // Archive start is a generation-checked active -> archiving transition.
    let pending_key = "spaces/s/workspaces/c/gen-1-abc.tar.gz";
    assert_eq!(
        first
            .store
            .begin_workspace_archive(computer, 5_000, pending_key)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        first
            .store
            .begin_workspace_archive(computer, 5_001, "spaces/s/workspaces/c/gen-1-late.tar.gz")
            .await
            .unwrap(),
        None,
        "a second archive start cannot reuse the active row"
    );
    let in_flight = first
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        in_flight.object_key,
        Some(pending_key.to_owned()),
        "the pending object key is durable before the transfer starts"
    );
    assert_eq!(in_flight.sha256, None);
    assert_eq!(in_flight.bytes, None);
    assert_eq!(in_flight.multipart_upload_id, None);
    // The multipart upload id is installed once for the matching in-flight
    // attempt; a stale generation, a different pending key, and a second
    // writer can never record or replace it.
    assert!(
        !first
            .store
            .set_workspace_archive_upload(computer, 0, pending_key, "wrong-generation")
            .await
            .unwrap(),
        "a stale generation cannot record an upload"
    );
    assert!(
        !first
            .store
            .set_workspace_archive_upload(
                computer,
                1,
                "spaces/s/workspaces/c/gen-1-other.tar.gz",
                "wrong-key",
            )
            .await
            .unwrap(),
        "a different pending object key cannot record an upload"
    );
    assert!(
        first
            .store
            .set_workspace_archive_upload(computer, 1, pending_key, "upload-1")
            .await
            .unwrap()
    );
    assert!(
        !first
            .store
            .set_workspace_archive_upload(computer, 1, pending_key, "upload-2")
            .await
            .unwrap(),
        "install-once CAS never replaces a recorded upload"
    );
    assert_eq!(
        first
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap()
            .multipart_upload_id
            .as_deref(),
        Some("upload-1"),
        "the recorded upload id is durable before the transfer runs"
    );
    let before = Timestamp::now();
    let in_flight_due = first.store.earliest_archive_due_at().await.unwrap();
    let after = Timestamp::now();
    assert_resume_deadline(in_flight_due, before, after);
    assert!(
        !first
            .store
            .complete_workspace_archive(computer, 0, "wrong".into(), "wrong".into(), 1, 6_000)
            .await
            .unwrap(),
        "a stale generation cannot complete the archive"
    );
    assert!(
        !first
            .store
            .complete_workspace_archive(
                computer,
                1,
                "spaces/s/workspaces/c/gen-1-other.tar.gz".into(),
                "abc123".into(),
                4_096,
                6_000,
            )
            .await
            .unwrap(),
        "a different pending object key cannot complete the archive"
    );
    assert!(
        first
            .store
            .complete_workspace_archive(
                computer,
                1,
                pending_key.to_owned(),
                "abc123".into(),
                4_096,
                6_000,
            )
            .await
            .unwrap()
    );
    let archived = first
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        archived.multipart_upload_id, None,
        "completing the archive clears the recorded multipart upload id"
    );
    assert_eq!(
        archived,
        WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Archived,
            last_awake_at: 1_000,
            unassigned_since: None,
            archive_generation: 1,
            object_key: Some(pending_key.to_owned()),
            sha256: Some("abc123".to_owned()),
            bytes: Some(4_096),
            updated_at: 6_000,
        }
    );
    assert_eq!(first.store.earliest_archive_due_at().await.unwrap(), None);

    // Restore is generation-free but single-flight on the archived state; a
    // failed restore returns to archived with the object metadata intact.
    assert!(
        first
            .store
            .begin_workspace_restore(computer, 7_000)
            .await
            .unwrap()
    );
    assert!(
        !first
            .store
            .begin_workspace_restore(computer, 7_001)
            .await
            .unwrap()
    );
    let before = Timestamp::now();
    let restoring_due = first.store.earliest_archive_due_at().await.unwrap();
    let after = Timestamp::now();
    assert_resume_deadline(restoring_due, before, after);
    let failed_restore = first
        .store
        .fail_workspace_restore(computer, false, 8_000)
        .await
        .unwrap()
        .expect("the restoring row rolled back to archived");
    assert_eq!(
        failed_restore,
        WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Archived,
            last_awake_at: 1_000,
            unassigned_since: None,
            archive_generation: 1,
            object_key: Some(pending_key.to_owned()),
            sha256: Some("abc123".to_owned()),
            bytes: Some(4_096),
            updated_at: 8_000,
        },
        "a failed restore returns the archived row with its object metadata intact"
    );
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        None,
        "an archived row schedules no wakeup"
    );
    assert_eq!(
        first
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap(),
        Some(failed_restore),
        "the failed restore's row is persisted in the ledger"
    );

    assert!(
        first
            .store
            .begin_workspace_restore(computer, 8_100)
            .await
            .unwrap()
    );
    assert!(
        first
            .store
            .complete_workspace_restore(computer, 9_000)
            .await
            .unwrap()
    );
    let restored = first
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        restored,
        WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: 9_000,
            unassigned_since: None,
            archive_generation: 1,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: 9_000,
        }
    );
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(9_000 + 7 * day).unwrap())
    );

    // A failed archive resets the durable archive clock so a cold Space does
    // not immediately retry the same failing Job.
    first
        .store
        .record_computer_unassigned(computer, 9_500)
        .await
        .unwrap();
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(9_500).unwrap()),
        "unassigned accelerates an active row immediately"
    );

    // A failed archive rolls active <- archiving and clears the partial
    // object metadata while keeping the incremented generation; it also
    // clears the unassigned instant and restarts the idle clock at the failure.
    let second_pending_key = "spaces/s/workspaces/c/gen-2-pending.tar.gz";
    assert_eq!(
        first
            .store
            .begin_workspace_archive(computer, 10_000, second_pending_key)
            .await
            .unwrap(),
        Some(2)
    );
    assert!(
        first
            .store
            .set_workspace_archive_upload(computer, 2, second_pending_key, "upload-2")
            .await
            .unwrap()
    );
    assert!(
        first
            .store
            .fail_workspace_archive(computer, 2, 11_000)
            .await
            .unwrap()
    );
    let rolled_back = first
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        rolled_back.multipart_upload_id, None,
        "failing the archive clears the recorded multipart upload id"
    );
    assert_eq!(
        rolled_back,
        WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: computer,
            state: WorkspaceArchiveState::Active,
            last_awake_at: 11_000,
            unassigned_since: None,
            archive_generation: 2,
            object_key: None,
            sha256: None,
            bytes: None,
            updated_at: 11_000,
        }
    );
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(11_000 + 7 * day).unwrap()),
        "a failed archive becomes due again only after the idle window"
    );
    first.store.set_workspace_archive_idle_days(0);
    assert_eq!(first.store.earliest_archive_due_at().await.unwrap(), None);
    first.store.set_workspace_archive_idle_days(7);

    // The full upsert writes the in-flight multipart upload id beside every
    // other field, then replaces all of them on the next write.
    let other = Id::new();
    let seeded = WorkspaceArchiveRow {
        multipart_upload_id: None,
        computer_id: other,
        state: WorkspaceArchiveState::Archived,
        last_awake_at: 20,
        unassigned_since: Some(21),
        archive_generation: 4,
        object_key: Some("gen-4.tar.gz".to_owned()),
        sha256: Some("digest".to_owned()),
        bytes: Some(99),
        updated_at: 22,
    };
    first
        .store
        .upsert_workspace_archive(seeded.clone())
        .await
        .unwrap();
    assert_eq!(
        first.store.computer_workspace_archive(other).await.unwrap(),
        Some(seeded)
    );
    let in_flight_upload = WorkspaceArchiveRow {
        multipart_upload_id: Some("upload-gen-5".to_owned()),
        computer_id: other,
        state: WorkspaceArchiveState::Archiving,
        last_awake_at: 25,
        unassigned_since: None,
        archive_generation: 5,
        object_key: Some("gen-5-pending.tar.gz".to_owned()),
        sha256: None,
        bytes: None,
        updated_at: 27,
    };
    first
        .store
        .upsert_workspace_archive(in_flight_upload.clone())
        .await
        .unwrap();
    assert_eq!(
        first.store.computer_workspace_archive(other).await.unwrap(),
        Some(in_flight_upload),
        "the full upsert persists the in-flight multipart upload id"
    );
    let replaced = WorkspaceArchiveRow {
        multipart_upload_id: None,
        computer_id: other,
        state: WorkspaceArchiveState::Active,
        last_awake_at: 30,
        unassigned_since: None,
        archive_generation: 5,
        object_key: None,
        sha256: None,
        bytes: None,
        updated_at: 31,
    };
    first
        .store
        .upsert_workspace_archive(replaced.clone())
        .await
        .unwrap();
    assert_eq!(
        first.store.computer_workspace_archive(other).await.unwrap(),
        Some(replaced)
    );
    assert_eq!(
        first
            .store
            .computer_workspace_archives()
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(30 + 7 * day).unwrap()),
        "the earliest active row wins across the ledger"
    );

    first
        .store
        .delete_computer_workspace_archive(other)
        .await
        .unwrap();
    assert_eq!(
        first.store.computer_workspace_archive(other).await.unwrap(),
        None
    );
    // Deleting an absent row is idempotent.
    first
        .store
        .delete_computer_workspace_archive(other)
        .await
        .unwrap();
    assert_eq!(
        first
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap()
            .state,
        WorkspaceArchiveState::Active,
        "deleting one row never removes another Computer's row"
    );

    // Deferring an active row advances its idle clock, clears the unassigned
    // shortcut, and preserves state, generation, and object metadata.
    let deferred = Id::new();
    first
        .store
        .record_workspace_awake(deferred, 1_000)
        .await
        .unwrap();
    first
        .store
        .upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: deferred,
            state: WorkspaceArchiveState::Active,
            last_awake_at: 1_000,
            unassigned_since: Some(2_000),
            archive_generation: 3,
            object_key: Some("keep-key".to_owned()),
            sha256: Some("keep-sha".to_owned()),
            bytes: Some(7),
            updated_at: 2_000,
        })
        .await
        .unwrap();
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(2_000).unwrap()),
        "an unassigned active row is due immediately"
    );
    assert!(
        first
            .store
            .defer_workspace_archive(deferred, 5_000)
            .await
            .unwrap()
    );
    let deferred_row = first
        .store
        .computer_workspace_archive(deferred)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        deferred_row,
        WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: deferred,
            state: WorkspaceArchiveState::Active,
            last_awake_at: 5_000,
            unassigned_since: None,
            archive_generation: 3,
            object_key: Some("keep-key".to_owned()),
            sha256: Some("keep-sha".to_owned()),
            bytes: Some(7),
            updated_at: 5_000,
        }
    );
    assert_eq!(
        first.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(5_000 + 7 * day).unwrap()),
        "defer moves the next archive attempt to the next idle window"
    );
    // Policy off and a missing row are both no-ops.
    first.store.set_workspace_archive_idle_days(0);
    assert!(
        !first
            .store
            .defer_workspace_archive(deferred, 6_000)
            .await
            .unwrap()
    );
    assert_eq!(
        first
            .store
            .computer_workspace_archive(deferred)
            .await
            .unwrap()
            .unwrap()
            .last_awake_at,
        5_000
    );
    first.store.set_workspace_archive_idle_days(7);
    assert!(
        !first
            .store
            .defer_workspace_archive(Id::new(), 6_000)
            .await
            .unwrap()
    );

    // Settling an archived reset removes the ledger row and settles the
    // command in one transaction; a missing command rolls both back.
    let reset_computer = Id::new();
    let reset_command = Id::new();
    assert!(
        first
            .store
            .claim_command(reset_command, "archive-reset:v1", Id::new())
            .await
            .unwrap()
            .is_none()
    );
    first
        .store
        .upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: reset_computer,
            state: WorkspaceArchiveState::Archived,
            last_awake_at: 1_000,
            unassigned_since: None,
            archive_generation: 1,
            object_key: Some("spaces/s/workspaces/c/gen-1.tar.gz".to_owned()),
            sha256: Some("abc".to_owned()),
            bytes: Some(9),
            updated_at: 2_000,
        })
        .await
        .unwrap();
    let reset_result = json!({"reset": "done"});
    assert!(
        first
            .store
            .settle_archived_reset(reset_computer, reset_command, reset_result.clone())
            .await
            .unwrap()
    );
    assert_eq!(
        first
            .store
            .computer_workspace_archive(reset_computer)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        first
            .store
            .command(reset_command)
            .await
            .unwrap()
            .unwrap()
            .result,
        Some(reset_result.clone())
    );
    // Repeating the call is idempotent and never overwrites the settled result.
    assert!(
        !first
            .store
            .settle_archived_reset(reset_computer, reset_command, json!({"reset": "again"}))
            .await
            .unwrap()
    );
    assert_eq!(
        first
            .store
            .command(reset_command)
            .await
            .unwrap()
            .unwrap()
            .result,
        Some(reset_result)
    );

    let rollback_computer = Id::new();
    first
        .store
        .upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: rollback_computer,
            state: WorkspaceArchiveState::Archived,
            last_awake_at: 1_000,
            unassigned_since: None,
            archive_generation: 1,
            object_key: Some("spaces/s/workspaces/c/gen-2.tar.gz".to_owned()),
            sha256: Some("def".to_owned()),
            bytes: Some(11),
            updated_at: 2_000,
        })
        .await
        .unwrap();
    let missing_command = Id::new();
    assert!(matches!(
        first
            .store
            .settle_archived_reset(rollback_computer, missing_command, json!({"reset": "missing"}))
            .await,
        Err(StoreError::UnclaimedCommand(id)) if id == missing_command
    ));
    assert!(
        first
            .store
            .computer_workspace_archive(rollback_computer)
            .await
            .unwrap()
            .is_some(),
        "a failed command settle rolls the ledger delete back"
    );
    // Clean up through the same atomic path.
    let cleanup_command = Id::new();
    assert!(
        first
            .store
            .claim_command(cleanup_command, "archive-reset:v2", Id::new())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        first
            .store
            .settle_archived_reset(rollback_computer, cleanup_command, json!({"reset": "ok"}))
            .await
            .unwrap()
    );
    // An already-settled command does not block ledger removal.
    let settled_command = Id::new();
    assert!(
        first
            .store
            .claim_command(settled_command, "archive-reset:v3", Id::new())
            .await
            .unwrap()
            .is_none()
    );
    first
        .store
        .settle_command(settled_command, json!({"first": true}))
        .await
        .unwrap();
    let settled_computer = Id::new();
    first
        .store
        .upsert_workspace_archive(WorkspaceArchiveRow {
            multipart_upload_id: None,
            computer_id: settled_computer,
            state: WorkspaceArchiveState::Archived,
            last_awake_at: 1_000,
            unassigned_since: None,
            archive_generation: 1,
            object_key: Some("spaces/s/workspaces/c/gen-3.tar.gz".to_owned()),
            sha256: Some("ghi".to_owned()),
            bytes: Some(13),
            updated_at: 2_000,
        })
        .await
        .unwrap();
    assert!(
        first
            .store
            .settle_archived_reset(settled_computer, settled_command, json!({"second": true}))
            .await
            .unwrap()
    );
    assert_eq!(
        first
            .store
            .computer_workspace_archive(settled_computer)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        first
            .store
            .command(settled_command)
            .await
            .unwrap()
            .unwrap()
            .result,
        Some(json!({"first": true})),
        "settling through the archived-reset path never overwrites a result"
    );
}

/// F10: rolling a failed restore back is one atomic compare-and-set. It only
/// matches `restoring`, optionally advances the generation in that same
/// statement, and never resurrects a deleted row or overwrites an active one.
async fn workspace_archive_restore_failure_is_one_cas<F: ContractFixture>() {
    let fixture = F::open().await;
    let store = fixture.store.as_ref();
    let computer = Id::new();
    let seeded = WorkspaceArchiveRow {
        multipart_upload_id: None,
        computer_id: computer,
        state: WorkspaceArchiveState::Restoring,
        last_awake_at: 1_000,
        unassigned_since: Some(1_500),
        archive_generation: 3,
        object_key: Some("spaces/s/workspaces/c/gen-3.tar.gz".to_owned()),
        sha256: Some("digest-3".to_owned()),
        bytes: Some(1_024),
        updated_at: 7_000,
    };
    store
        .upsert_workspace_archive(seeded.clone())
        .await
        .unwrap();

    // `bump_generation = false` rolls back to archived and keeps the
    // generation and every other field intact.
    let rolled_back = store
        .fail_workspace_restore(computer, false, 8_000)
        .await
        .unwrap()
        .expect("the restoring row rolled back to archived");
    assert_eq!(
        rolled_back,
        WorkspaceArchiveRow {
            state: WorkspaceArchiveState::Archived,
            updated_at: 8_000,
            ..seeded.clone()
        }
    );
    assert_eq!(
        store.computer_workspace_archive(computer).await.unwrap(),
        Some(rolled_back.clone())
    );

    // The state guard only matches `restoring`: an archived row is untouched.
    assert_eq!(
        store
            .fail_workspace_restore(computer, true, 8_100)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store.computer_workspace_archive(computer).await.unwrap(),
        Some(rolled_back)
    );

    // `bump_generation = true` archives and advances the generation in the
    // same statement.
    assert!(
        store
            .begin_workspace_restore(computer, 8_200)
            .await
            .unwrap()
    );
    let bumped = store
        .fail_workspace_restore(computer, true, 8_300)
        .await
        .unwrap()
        .expect("the restoring row rolled back to archived");
    assert_eq!(
        bumped,
        WorkspaceArchiveRow {
            state: WorkspaceArchiveState::Archived,
            archive_generation: 4,
            updated_at: 8_300,
            ..seeded.clone()
        }
    );
    assert_eq!(
        store.computer_workspace_archive(computer).await.unwrap(),
        Some(bumped)
    );

    // An active row is never overwritten by a stale restore failure.
    let active = WorkspaceArchiveRow {
        state: WorkspaceArchiveState::Active,
        last_awake_at: 8_400,
        unassigned_since: None,
        archive_generation: 4,
        object_key: None,
        sha256: None,
        bytes: None,
        updated_at: 8_400,
        ..seeded.clone()
    };
    store
        .upsert_workspace_archive(active.clone())
        .await
        .unwrap();
    assert_eq!(
        store
            .fail_workspace_restore(computer, true, 8_500)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store.computer_workspace_archive(computer).await.unwrap(),
        Some(active)
    );

    // A deleted row is never resurrected.
    store
        .delete_computer_workspace_archive(computer)
        .await
        .unwrap();
    assert_eq!(
        store
            .fail_workspace_restore(computer, true, 8_600)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store.computer_workspace_archive(computer).await.unwrap(),
        None
    );
}

async fn workspace_archive_activity_preserves_unassigned_since<F: ContractFixture>() {
    let fixture = F::open().await;
    fixture.store.set_workspace_archive_idle_days(7);
    let day = 86_400_000_000_i64;
    let computer = Id::new();
    let seeded = WorkspaceArchiveRow {
        multipart_upload_id: None,
        computer_id: computer,
        state: WorkspaceArchiveState::Active,
        last_awake_at: 1_000,
        unassigned_since: Some(2_000),
        archive_generation: 3,
        object_key: Some("pending-key".to_owned()),
        sha256: Some("pending-sha".to_owned()),
        bytes: Some(42),
        updated_at: 1_000,
    };
    fixture
        .store
        .upsert_workspace_archive(seeded.clone())
        .await
        .unwrap();
    assert_eq!(
        fixture.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(2_000).unwrap())
    );
    assert!(
        fixture
            .store
            .record_workspace_activity(computer, 5_000)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .computer_workspace_archive(computer)
            .await
            .unwrap()
            .unwrap(),
        WorkspaceArchiveRow {
            last_awake_at: 5_000,
            updated_at: 5_000,
            ..seeded.clone()
        },
        "activity moves only last_awake_at and updated_at"
    );
    assert_eq!(
        fixture.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(2_000).unwrap()),
        "the earlier unassigned shortcut still wins after activity"
    );

    // With a far-future unassigned shortcut, the idle window after the new
    // activity instant is the earlier deadline.
    let far_unassigned = 1_000_000_000_000_i64;
    fixture
        .store
        .upsert_workspace_archive(WorkspaceArchiveRow {
            last_awake_at: 1_000,
            unassigned_since: Some(far_unassigned),
            updated_at: 1_000,
            ..seeded.clone()
        })
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .record_workspace_activity(computer, 5_000)
            .await
            .unwrap()
    );
    let row = fixture
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.unassigned_since, Some(far_unassigned));
    assert_eq!(
        fixture.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(5_000 + 7 * day).unwrap()),
        "activity uses min(last_awake_at + idle_days, unassigned_since)"
    );

    // Concurrency simulation: a stop reads the row while unassigned_since is
    // NULL, a Bot removal writes Some(6_000), and the stop's atomic activity
    // update must preserve the new shortcut instead of restoring its stale row.
    fixture
        .store
        .upsert_workspace_archive(WorkspaceArchiveRow {
            last_awake_at: 5_000,
            unassigned_since: None,
            updated_at: 5_000,
            ..seeded.clone()
        })
        .await
        .unwrap();
    let stale_read = fixture
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stale_read.unassigned_since, None);
    fixture
        .store
        .record_computer_unassigned(computer, 6_000)
        .await
        .unwrap();
    assert!(
        fixture
            .store
            .record_workspace_activity(computer, 7_000)
            .await
            .unwrap()
    );
    let row = fixture
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.unassigned_since, Some(6_000));
    assert_eq!(row.last_awake_at, 7_000);
    assert_eq!(row.updated_at, 7_000);
    assert_eq!(row.object_key, seeded.object_key);
    assert_eq!(row.sha256, seeded.sha256);
    assert_eq!(row.bytes, seeded.bytes);
    assert_eq!(
        fixture.store.earliest_archive_due_at().await.unwrap(),
        Some(Timestamp::from_microseconds(6_000).unwrap())
    );

    // Policy off is a no-op; a missing row is also false and never creates one.
    fixture.store.set_workspace_archive_idle_days(0);
    assert!(
        !fixture
            .store
            .record_workspace_activity(computer, 8_000)
            .await
            .unwrap()
    );
    let row = fixture
        .store
        .computer_workspace_archive(computer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.last_awake_at, 7_000);
    assert_eq!(row.updated_at, 7_000);
    assert_eq!(fixture.store.earliest_archive_due_at().await.unwrap(), None);
    fixture.store.set_workspace_archive_idle_days(7);
    let absent = Id::new();
    assert!(
        !fixture
            .store
            .record_workspace_activity(absent, 9_000)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .computer_workspace_archive(absent)
            .await
            .unwrap(),
        None
    );
}

async fn background_processes_round_trip_and_cascade_deletes<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    assert_ne!(first.store.space_scope(), second.store.space_scope());
    assert!(
        first
            .store
            .background_processes_all()
            .await
            .unwrap()
            .is_empty()
    );

    let computer = Id::new();
    let other_computer = Id::new();
    let foreign_computer = Id::new();
    let bot = Id::new();
    let other_bot = Id::new();
    let chat = Id::new();
    let thread_chat = Id::new();
    let thread = Id::new();
    let origin_run = Id::new();
    let mut owned = background_row(computer, bot, chat, "owner-a");
    owned.origin_run_id = Some(origin_run);
    owned.conversation_snapshot = Some("{\"turns\":[]}".to_owned());
    first
        .store
        .insert_background_process(owned.clone())
        .await
        .unwrap();
    let mut threaded = background_row(other_computer, bot, thread_chat, "owner-b");
    threaded.thread_id = Some(thread);
    threaded.session_id = "ps-threaded".to_owned();
    threaded.created_at = 2_000;
    threaded.updated_at = 2_000;
    first
        .store
        .insert_background_process(threaded.clone())
        .await
        .unwrap();
    let mut foreign = background_row(foreign_computer, other_bot, chat, "owner-a");
    foreign.session_id = "ps-foreign".to_owned();
    first
        .store
        .insert_background_process(foreign.clone())
        .await
        .unwrap();
    // Another Space must never see rows that belong to this one, even when
    // every business key matches.
    assert_eq!(
        second
            .store
            .background_process(computer, "ps-session".to_owned())
            .await
            .unwrap(),
        None
    );
    assert!(
        second
            .store
            .background_processes_all()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        second
            .store
            .background_processes_for_chat(chat)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        second
            .store
            .background_processes_for_acting_user(owned.acting_user_id)
            .await
            .unwrap()
            .is_empty()
    );

    // Every column survives the round trip through the portable shape.
    assert_eq!(
        first
            .store
            .background_process(computer, "ps-session".to_owned())
            .await
            .unwrap(),
        Some(owned.clone())
    );
    // Summaries project `has_conversation_snapshot` without transferring the
    // snapshot JSON payload, and stay Space-scoped.
    assert!(
        second
            .store
            .background_processes_all_summaries()
            .await
            .unwrap()
            .is_empty()
    );
    let summaries = first
        .store
        .background_processes_all_summaries()
        .await
        .unwrap();
    assert_eq!(summaries.len(), 3);
    assert!(
        summaries
            .iter()
            .all(|summary| summary.row.conversation_snapshot.is_none()),
        "summary queries omit conversation_snapshot payloads"
    );
    let owned_summary = summaries
        .iter()
        .find(|summary| summary.row.session_id == "ps-session")
        .expect("owned summary");
    assert!(owned_summary.has_conversation_snapshot);
    let threaded_summary = summaries
        .iter()
        .find(|summary| summary.row.session_id == "ps-threaded")
        .expect("threaded summary");
    assert!(!threaded_summary.has_conversation_snapshot);
    let for_owner = first
        .store
        .background_processes_for_owner(bot, "owner-a".to_owned())
        .await
        .unwrap();
    assert_eq!(for_owner, vec![owned.clone()]);
    assert_eq!(
        first
            .store
            .background_processes_for_bot(bot)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        first
            .store
            .background_processes_for_computer(computer)
            .await
            .unwrap(),
        vec![owned.clone()]
    );
    // Bounded cascade queries filter in SQL and omit conversation_snapshot.
    let for_chat = first
        .store
        .background_processes_for_chat(chat)
        .await
        .unwrap();
    assert_eq!(for_chat.len(), 2);
    assert!(for_chat.iter().all(|row| row.chat_id == chat));
    assert!(
        for_chat
            .iter()
            .all(|row| row.conversation_snapshot.is_none()),
        "background_processes_for_chat must omit conversation_snapshot payloads"
    );
    let for_acting = first
        .store
        .background_processes_for_acting_user(owned.acting_user_id)
        .await
        .unwrap();
    assert_eq!(for_acting.len(), 1);
    assert_eq!(for_acting[0].session_id, owned.session_id);
    assert_eq!(for_acting[0].conversation_snapshot, None);
    assert_eq!(
        first.store.background_processes_all().await.unwrap().len(),
        3
    );

    // Rehydration from the Computer's answer replaces the row instead of
    // keeping a stale owner, label, or watch, while preserving `origin_run_id`
    // via COALESCE when the replacement omits it.
    let mut replaced = owned.clone();
    replaced.label = "reconnected".to_owned();
    replaced.watch_id = Some(7);
    replaced.watch_idle_secs = Some(30);
    replaced.watch_max_secs = Some(600);
    replaced.origin_run_id = None;
    replaced.updated_at = 1_500;
    first
        .store
        .insert_background_process(replaced.clone())
        .await
        .unwrap();
    let mut expected_replaced = replaced.clone();
    expected_replaced.origin_run_id = Some(origin_run);
    assert_eq!(
        first
            .store
            .background_process(computer, "ps-session".to_owned())
            .await
            .unwrap(),
        Some(expected_replaced)
    );

    // `externally_tainted` is monotonic: marking it survives subsequent upserts
    // carrying `externally_tainted = false`.
    first
        .store
        .mark_background_process_externally_tainted(computer, "ps-session".to_owned())
        .await
        .unwrap();
    let tainted_row = first
        .store
        .background_process(computer, "ps-session".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert!(tainted_row.externally_tainted);
    let mut untainted_upsert = replaced.clone();
    untainted_upsert.externally_tainted = false;
    untainted_upsert.updated_at = 1_600;
    first
        .store
        .insert_background_process(untainted_upsert)
        .await
        .unwrap();
    let after_upsert = first
        .store
        .background_process(computer, "ps-session".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert!(
        after_upsert.externally_tainted,
        "externally_tainted must stay true once marked"
    );
    assert_eq!(after_upsert.origin_run_id, Some(origin_run));

    first
        .store
        .update_background_process_watch(
            computer,
            "ps-session".to_owned(),
            Some(9),
            Some(20),
            Some(300),
        )
        .await
        .unwrap();
    let armed = first
        .store
        .background_process(computer, "ps-session".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (armed.watch_id, armed.watch_idle_secs, armed.watch_max_secs),
        (Some(9), Some(20), Some(300))
    );
    // A late fired frame for the old generation must not disarm a newer watch.
    first
        .store
        .update_background_process_watch(
            computer,
            "ps-session".to_owned(),
            Some(10),
            Some(40),
            Some(900),
        )
        .await
        .unwrap();
    assert_eq!(
        first
            .store
            .clear_background_process_watch(computer, "ps-session".to_owned(), 9)
            .await
            .unwrap(),
        0,
        "an older generation changes no row"
    );
    let rearmed = first
        .store
        .background_process(computer, "ps-session".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            rearmed.watch_id,
            rearmed.watch_idle_secs,
            rearmed.watch_max_secs
        ),
        (Some(10), Some(40), Some(900)),
        "the newer watch survives the late frame"
    );
    assert_eq!(
        first
            .store
            .clear_background_process_watch(computer, "ps-session".to_owned(), 10)
            .await
            .unwrap(),
        1
    );
    // Disarming via update_background_process_watch with `None` for
    // `watch_max_secs` must preserve the previously stored ceiling.
    first
        .store
        .update_background_process_watch(computer, "ps-session".to_owned(), None, None, None)
        .await
        .unwrap();
    let disarmed = first
        .store
        .background_process(computer, "ps-session".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            disarmed.watch_id,
            disarmed.watch_idle_secs,
            disarmed.watch_max_secs
        ),
        (None, None, Some(900)),
        "explicit disarm preserves the existing watch_max_secs ceiling"
    );
    assert_eq!(
        first
            .store
            .bump_background_process_auto_wakes(computer, "ps-session".to_owned())
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        first
            .store
            .bump_background_process_auto_wakes(computer, "ps-session".to_owned())
            .await
            .unwrap(),
        2
    );
    // The first exit observation fixes the instant; a later report without a
    // code keeps the recorded one, while a code that arrives later still lands.
    first
        .store
        .mark_background_process_exited(computer, "ps-session".to_owned(), Some(7), 5_000)
        .await
        .unwrap();
    first
        .store
        .mark_background_process_exited(computer, "ps-session".to_owned(), None, 6_000)
        .await
        .unwrap();
    let exited = first
        .store
        .background_process(computer, "ps-session".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exited.status, BackgroundProcessStatus::Exited);
    assert_eq!(exited.exit_code, Some(7));
    assert_eq!(exited.exited_at, Some(5_000));

    // A row is removed by its own identity, and another Computer's row stays.
    first
        .store
        .delete_background_process(computer, "ps-session".to_owned())
        .await
        .unwrap();
    first
        .store
        .delete_background_process(other_computer, "ps-threaded".to_owned())
        .await
        .unwrap();
    assert_eq!(
        first.store.background_processes_all().await.unwrap(),
        vec![foreign.clone()]
    );
    first
        .store
        .delete_background_process(foreign_computer, "ps-foreign".to_owned())
        .await
        .unwrap();
    assert_eq!(
        first
            .store
            .background_process(foreign_computer, "ps-foreign".to_owned())
            .await
            .unwrap(),
        None
    );
}

/// Builds one Chat/Thread/Computer-scoped list window query for the contract
/// tests; session and cursor reads are built inline.
fn list_window_query(
    chat: Option<Id>,
    thread: Option<Id>,
    computer: Option<Id>,
    acting_user: Id,
    resource_computers: Vec<Id>,
    ended_limit: usize,
) -> BackgroundProcessListQuery {
    BackgroundProcessListQuery {
        chat,
        thread,
        computer,
        acting_user,
        resource_computers,
        session: None,
        before: None,
        ended_limit,
    }
}

/// `background_process_list` reads a bounded window: every running row plus the
/// newest ended rows inside the caller's filter, and the acting-User predicate
/// keeps another member's newer ended rows out of a Chat-scoped window.
async fn background_processes_list_window_bounds_and_scopes<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    let computer = Id::new();
    let other_computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let other_chat = Id::new();
    let thread = Id::new();
    let acting = Id::new();
    let other_acting = Id::new();

    let mut running = background_row(computer, bot, chat, "running");
    running.session_id = "running-1".to_owned();
    running.acting_user_id = acting;
    running.created_at = 500;
    running.updated_at = 500;
    running.conversation_snapshot = Some("{\"turns\":[]}".to_owned());
    first
        .store
        .insert_background_process(running)
        .await
        .unwrap();
    let mut running_thread = background_row(computer, bot, chat, "running-thread");
    running_thread.session_id = "running-thread".to_owned();
    running_thread.thread_id = Some(thread);
    running_thread.acting_user_id = acting;
    running_thread.created_at = 600;
    running_thread.updated_at = 600;
    first
        .store
        .insert_background_process(running_thread)
        .await
        .unwrap();
    let mut running_elsewhere = background_row(other_computer, bot, chat, "running-elsewhere");
    running_elsewhere.session_id = "running-elsewhere".to_owned();
    running_elsewhere.acting_user_id = acting;
    running_elsewhere.created_at = 700;
    running_elsewhere.updated_at = 700;
    first
        .store
        .insert_background_process(running_elsewhere)
        .await
        .unwrap();

    // Ten ended rows of this member in `chat`, so the window must keep only
    // the newest few. The newest one carries the Thread so a Thread-scoped
    // window has an ended row to return too.
    for index in 0..10_i64 {
        let mut ended = background_row(computer, bot, chat, "ended");
        ended.session_id = format!("ended-{index}");
        ended.acting_user_id = acting;
        ended.status = BackgroundProcessStatus::Exited;
        ended.created_at = 1_000 + index;
        ended.updated_at = ended.created_at;
        ended.exited_at = Some(ended.created_at + 10);
        if index == 9 {
            ended.thread_id = Some(thread);
        }
        first.store.insert_background_process(ended).await.unwrap();
    }
    // A newer ended row by another member in the same Chat: a Chat-scoped
    // window filters by the acting User, so it must not take a slot.
    let mut other_ended = background_row(computer, bot, chat, "other-ended");
    other_ended.session_id = "other-ended".to_owned();
    other_ended.acting_user_id = other_acting;
    other_ended.status = BackgroundProcessStatus::Exited;
    other_ended.created_at = 5_000;
    other_ended.updated_at = 5_000;
    other_ended.exited_at = Some(5_010);
    first
        .store
        .insert_background_process(other_ended)
        .await
        .unwrap();
    let mut other_chat_ended = background_row(computer, bot, other_chat, "other-chat-ended");
    other_chat_ended.session_id = "other-chat-ended".to_owned();
    other_chat_ended.acting_user_id = acting;
    other_chat_ended.status = BackgroundProcessStatus::Exited;
    other_chat_ended.created_at = 6_000;
    other_chat_ended.updated_at = 6_000;
    first
        .store
        .insert_background_process(other_chat_ended)
        .await
        .unwrap();

    // Chat-scoped window: every running row in `chat` of this member (across
    // Computers) plus the newest three ended rows of this member.
    let chat_window_window = first
        .store
        .background_processes_list_window(list_window_query(
            Some(chat),
            None,
            None,
            acting,
            Vec::new(),
            3,
        ))
        .await
        .unwrap();
    let chat_window = chat_window_window.summaries.clone();
    assert_eq!(
        chat_window
            .iter()
            .map(|summary| summary.row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "running-elsewhere",
            "running-thread",
            "running-1",
            "ended-9",
            "ended-8",
            "ended-7"
        ],
        "a Chat-scoped window keeps every running row and the newest ended rows of the acting User"
    );
    assert!(
        chat_window_window.has_more_ended,
        "a window that stopped at its ended limit reports older ended rows"
    );
    assert!(
        chat_window
            .iter()
            .all(|summary| summary.row.conversation_snapshot.is_none()),
        "the list window never transfers conversation_snapshot payloads"
    );
    let snapshot_flags: Vec<(&str, bool)> = chat_window
        .iter()
        .map(|summary| {
            (
                summary.row.session_id.as_str(),
                summary.has_conversation_snapshot,
            )
        })
        .collect();
    assert!(
        snapshot_flags.contains(&("running-1", true)),
        "a row carrying a snapshot reports the flag: {snapshot_flags:?}"
    );
    assert!(
        snapshot_flags.contains(&("running-thread", false)),
        "a row without a snapshot reports false: {snapshot_flags:?}"
    );

    // Thread-scoped window: only rows of that Thread.
    let thread_window = first
        .store
        .background_processes_list_window(list_window_query(
            Some(chat),
            Some(thread),
            None,
            acting,
            Vec::new(),
            8,
        ))
        .await
        .unwrap()
        .summaries;
    assert_eq!(
        thread_window
            .iter()
            .map(|summary| summary.row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["running-thread", "ended-9"],
        "a Thread-scoped window keeps only that Thread's rows"
    );

    // Computer-scoped window: the Computer's owner also sees other Users'
    // resource rows, so the owner's own rows and the owned Computer's rows
    // share the ended window.
    let computer_window = first
        .store
        .background_processes_list_window(list_window_query(
            None,
            None,
            Some(computer),
            acting,
            vec![computer],
            2,
        ))
        .await
        .unwrap()
        .summaries;
    assert_eq!(
        computer_window
            .iter()
            .map(|summary| summary.row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "running-thread",
            "running-1",
            "other-chat-ended",
            "other-ended"
        ],
        "an owner's Computer-scoped window keeps the newest ended rows including resource lines"
    );
    // A caller who does not own the Computer sees only its own rows, so the
    // other member's newer ended row cannot take a slot in its window.
    let foreign_window = first
        .store
        .background_processes_list_window(list_window_query(
            None,
            None,
            Some(computer),
            other_acting,
            Vec::new(),
            2,
        ))
        .await
        .unwrap()
        .summaries;
    assert_eq!(
        foreign_window
            .iter()
            .map(|summary| summary.row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["other-ended"],
        "a non-owner's window keeps only its own rows"
    );
    // An unscoped window combines the caller's own rows across Computers with
    // the resource rows of the Computers the caller owns.
    let all_window = first
        .store
        .background_processes_list_window(list_window_query(
            None,
            None,
            None,
            acting,
            vec![computer],
            3,
        ))
        .await
        .unwrap()
        .summaries;
    assert_eq!(
        all_window
            .iter()
            .map(|summary| summary.row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "running-elsewhere",
            "running-thread",
            "running-1",
            "other-chat-ended",
            "other-ended",
            "ended-9"
        ],
        "an unscoped window keeps the caller's own rows and owned-Computers resource lines"
    );

    // An ended limit of zero keeps only the running rows.
    let running_only = first
        .store
        .background_processes_list_window(list_window_query(
            None,
            None,
            None,
            acting,
            vec![computer],
            0,
        ))
        .await
        .unwrap()
        .summaries;
    assert_eq!(
        running_only
            .iter()
            .map(|summary| summary.row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["running-elsewhere", "running-thread", "running-1"],
        "an ended limit of zero returns only running rows"
    );

    // A single-session lookup finds an ended row outside the ended window.
    let session_lookup = first
        .store
        .background_processes_list_window(BackgroundProcessListQuery {
            chat: Some(chat),
            thread: None,
            computer: None,
            acting_user: acting,
            resource_computers: Vec::new(),
            session: Some("ended-0".to_owned()),
            before: None,
            ended_limit: 8,
        })
        .await
        .unwrap()
        .summaries;
    assert_eq!(
        session_lookup
            .iter()
            .map(|summary| summary.row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["ended-0"],
        "a named session is read even when it is older than the ended window"
    );

    // The history cursor walks ended rows strictly older than the last one
    // already held, newest first.
    let older_window = first
        .store
        .background_processes_list_window(BackgroundProcessListQuery {
            chat: Some(chat),
            thread: None,
            computer: None,
            acting_user: acting,
            resource_computers: Vec::new(),
            session: None,
            before: Some((1_004, "ended-4".to_owned())),
            ended_limit: 8,
        })
        .await
        .unwrap();
    let older = older_window.summaries.clone();
    assert_eq!(
        older
            .iter()
            .map(|summary| summary.row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "running-elsewhere",
            "running-thread",
            "running-1",
            "ended-3",
            "ended-2",
            "ended-1",
            "ended-0"
        ],
        "the history cursor keeps every running row and only older ended rows"
    );
    assert!(
        !older_window.has_more_ended,
        "a history page with no older ended rows reports no more"
    );

    // The window stays Space-scoped.
    assert!(
        second
            .store
            .background_processes_list_window(list_window_query(
                None,
                None,
                None,
                Id::new(),
                Vec::new(),
                8
            ))
            .await
            .unwrap()
            .summaries
            .is_empty()
    );
}

/// `threads_for_group_page` walks a Group's Threads newest-first with an
/// activity cursor, applies the archive filter on every page, and still reads
/// the whole directory for a caller that names no limit.
async fn threads_for_group_page_walks_the_activity_cursor<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group = Id::new();
    append_keyset_scope(&fixture, owner, bot, computer, chat, group).await;

    let thread_ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
    let mut drafts: Vec<EventDraft> = thread_ids
        .iter()
        .enumerate()
        .map(|(index, message)| {
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": message,
                    "chat": group,
                    "text": format!("thread-{index}"),
                }),
            )
        })
        .collect();
    // Archive the oldest root so paging still excludes it while the archive
    // filter keeps working.
    drafts.push(EventDraft::new(
        EventKind::ThreadArchived,
        Author::User(owner),
        json!({"chat": group, "thread": thread_ids[0], "archived": true}),
    ));
    fixture
        .store
        .append(AppendRequest::new(Id::new(), "keyset:threads-page", drafts))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    let mut expected: Vec<Id> = thread_ids[1..].to_vec();
    expected.reverse();
    let mut walked = Vec::new();
    let mut before: Option<(Seq, Id)> = None;
    loop {
        let page = reader
            .threads_for_group_page(
                group,
                neha::surface::ArchiveFilter::Exclude,
                before,
                Some(2),
            )
            .await
            .unwrap();
        if page.is_empty() {
            break;
        }
        assert!(page.len() <= 2, "a page never exceeds its limit");
        let last = page.last().unwrap();
        walked.extend(page.iter().map(|snapshot| snapshot.thread.id));
        before = Some((last.thread.last_activity_seq, last.thread.id));
        if page.len() < 2 {
            break;
        }
    }
    assert_eq!(
        walked, expected,
        "the activity cursor walks every active Thread once, newest first"
    );
    let beyond = reader
        .threads_for_group_page(
            group,
            neha::surface::ArchiveFilter::Exclude,
            Some((Seq::ZERO, Id::new())),
            Some(2),
        )
        .await
        .unwrap();
    assert!(beyond.is_empty(), "a cursor at the oldest end reads no row");

    let archived = reader
        .threads_for_group_page(group, neha::surface::ArchiveFilter::Only, None, None)
        .await
        .unwrap();
    assert_eq!(
        archived
            .iter()
            .map(|snapshot| snapshot.thread.id)
            .collect::<Vec<_>>(),
        vec![thread_ids[0]],
        "the archive filter still applies to a page"
    );
    let all = reader
        .threads_for_group_page(group, neha::surface::ArchiveFilter::Include, None, None)
        .await
        .unwrap();
    let mut all_expected = thread_ids.clone();
    all_expected.reverse();
    assert_eq!(
        all.iter()
            .map(|snapshot| snapshot.thread.id)
            .collect::<Vec<_>>(),
        all_expected,
        "a caller with no limit still reads the whole directory newest-first"
    );
}

/// The schema 71 conversation columns round-trip, normalize on write, and
/// stitch only inside one permission domain.
async fn background_conversation_round_trips_and_stitches_one_domain<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    let computer = Id::new();
    let other_computer = Id::new();
    let bot = Id::new();
    let other_bot = Id::new();
    let chat = Id::new();
    let other_chat = Id::new();
    let thread = Id::new();
    let other_thread = Id::new();
    let acting = Id::new();
    let other_acting = Id::new();

    let mut first_turn = background_row(computer, bot, chat, "owner-a");
    first_turn.session_id = "turn-1".to_owned();
    first_turn.acting_user_id = acting;
    first_turn.agent_tool = Some("claude".to_owned());
    first_turn.agent_session_id = Some("session-abc123".to_owned());
    first_turn.conversation_snapshot = Some(r#"{"replies":["old"]}"#.to_owned());
    first_turn.created_at = 1_000;
    first_turn.updated_at = 1_000;
    first_turn.status = BackgroundProcessStatus::Exited;
    first_turn.exited_at = Some(1_500);
    first
        .store
        .insert_background_process(first_turn.clone())
        .await
        .unwrap();
    assert_eq!(
        first
            .store
            .background_process(computer, "turn-1".to_owned())
            .await
            .unwrap(),
        Some(first_turn.clone()),
        "the three conversation columns survive the round trip"
    );

    // A tool name this build does not know and a session id that is not a
    // shell-safe identifier are both dropped rather than stored.
    let mut untrusted = background_row(computer, bot, chat, "owner-a");
    untrusted.session_id = "untrusted".to_owned();
    untrusted.acting_user_id = acting;
    untrusted.agent_tool = Some("not-an-agent".to_owned());
    untrusted.agent_session_id = Some("bad; rm -rf /".to_owned());
    first
        .store
        .insert_background_process(untrusted)
        .await
        .unwrap();
    let stored = first
        .store
        .background_process(computer, "untrusted".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.agent_tool, None, "an unknown agent name is dropped");
    assert_eq!(
        stored.agent_session_id, None,
        "an unsafe session id is never stored"
    );

    // The other turns of the same business session, one under another acting
    // User and one in another Conversation, must never join the stitch.
    for (session, acting_user, chat_id, at) in [
        ("turn-2", acting, chat, 2_000_i64),
        ("turn-3", other_acting, chat, 3_000),
        ("turn-4", acting, other_chat, 4_000),
        ("turn-5", acting, chat, 5_000),
    ] {
        let mut row = background_row(computer, bot, chat_id, "owner-a");
        row.session_id = session.to_owned();
        row.acting_user_id = acting_user;
        row.agent_tool = Some("claude".to_owned());
        row.agent_session_id = Some("session-abc123".to_owned());
        row.conversation_snapshot = Some(format!(r#"{{"replies":["{session}"]}}"#));
        row.created_at = at;
        row.updated_at = at;
        row.status = BackgroundProcessStatus::Exited;
        row.exited_at = Some(at + 500);
        first.store.insert_background_process(row).await.unwrap();
    }
    // A same-domain row with no snapshot never answers a stitched turn.
    let mut snapshot_less = background_row(computer, bot, chat, "owner-a");
    snapshot_less.session_id = "turn-6".to_owned();
    snapshot_less.acting_user_id = acting;
    snapshot_less.agent_tool = Some("claude".to_owned());
    snapshot_less.agent_session_id = Some("session-abc123".to_owned());
    snapshot_less.created_at = 6_000;
    first
        .store
        .insert_background_process(snapshot_less)
        .await
        .unwrap();
    // The same session id on another Computer is another domain too.
    let mut foreign_computer = background_row(other_computer, bot, chat, "owner-a");
    foreign_computer.session_id = "turn-7".to_owned();
    foreign_computer.acting_user_id = acting;
    foreign_computer.agent_tool = Some("claude".to_owned());
    foreign_computer.agent_session_id = Some("session-abc123".to_owned());
    foreign_computer.conversation_snapshot = Some("{}".to_owned());
    foreign_computer.created_at = 7_000;
    foreign_computer.updated_at = 7_000;
    first
        .store
        .insert_background_process(foreign_computer)
        .await
        .unwrap();

    // Another tool can hand out the same session id. Its turns are not this
    // conversation's, and they must not fill the newest-turns window either.
    for (session, at) in [("turn-8", 8_000_i64), ("turn-9", 9_000)] {
        let mut row = background_row(computer, bot, chat, "owner-a");
        row.session_id = session.to_owned();
        row.acting_user_id = acting;
        row.agent_tool = Some("codex".to_owned());
        row.agent_session_id = Some("session-abc123".to_owned());
        row.conversation_snapshot = Some(format!(r#"{{"replies":["{session}"]}}"#));
        row.created_at = at;
        row.updated_at = at;
        row.status = BackgroundProcessStatus::Exited;
        row.exited_at = Some(at + 500);
        first.store.insert_background_process(row).await.unwrap();
    }
    // A row recorded before the tool column existed still answers.
    let mut legacy = background_row(computer, bot, chat, "owner-a");
    legacy.session_id = "turn-10".to_owned();
    legacy.acting_user_id = acting;
    legacy.agent_tool = None;
    legacy.agent_session_id = Some("session-abc123".to_owned());
    legacy.conversation_snapshot = Some(r#"{"replies":["turn-10"]}"#.to_owned());
    legacy.created_at = 10_000;
    legacy.updated_at = 10_000;
    legacy.status = BackgroundProcessStatus::Exited;
    legacy.exited_at = Some(10_500);
    first.store.insert_background_process(legacy).await.unwrap();

    // The Bot and the Group Thread narrow the domain the same way: a matching
    // session id under another Bot, in a real Thread, or without one must not
    // answer, and a `None` Thread must never match a row whose `thread_id` is
    // set. The newer rows here also sit ahead of the turns above in the newest-
    // first window, so a limit applied before the narrowing would crowd them
    // out.
    for (session, bot_id, thread_id, at) in [
        ("turn-11", other_bot, None, 11_000_i64),
        ("turn-12", bot, Some(thread), 12_000),
        ("turn-13", bot, Some(thread), 13_000),
        ("turn-14", bot, Some(other_thread), 14_000),
        ("turn-15", other_bot, Some(thread), 15_000),
    ] {
        let mut row = background_row(computer, bot_id, chat, "owner-a");
        row.session_id = session.to_owned();
        row.thread_id = thread_id;
        row.acting_user_id = acting;
        row.agent_tool = Some("claude".to_owned());
        row.agent_session_id = Some("session-abc123".to_owned());
        row.conversation_snapshot = Some(format!(r#"{{"replies":["{session}"]}}"#));
        row.created_at = at;
        row.updated_at = at;
        row.status = BackgroundProcessStatus::Exited;
        row.exited_at = Some(at + 500);
        first.store.insert_background_process(row).await.unwrap();
    }

    let domain = first
        .store
        .background_processes_for_conversation(
            computer,
            acting,
            chat,
            bot,
            None,
            "claude".to_owned(),
            "session-abc123".to_owned(),
            21,
        )
        .await
        .unwrap();
    let sessions: Vec<&str> = domain.iter().map(|row| row.session_id.as_str()).collect();
    assert_eq!(
        sessions,
        vec!["turn-1", "turn-2", "turn-5", "turn-10"],
        "only this Computer, acting User, Conversation, Bot, Thread, and coding agent join, oldest first, and only rows with a snapshot"
    );
    let codex_turns = first
        .store
        .background_processes_for_conversation(
            computer,
            acting,
            chat,
            bot,
            None,
            "codex".to_owned(),
            "session-abc123".to_owned(),
            21,
        )
        .await
        .unwrap();
    assert_eq!(
        codex_turns
            .iter()
            .map(|row| row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-8", "turn-9", "turn-10"],
        "the same session id under another tool answers other turns"
    );
    let other_bot_turns = first
        .store
        .background_processes_for_conversation(
            computer,
            acting,
            chat,
            other_bot,
            None,
            "claude".to_owned(),
            "session-abc123".to_owned(),
            21,
        )
        .await
        .unwrap();
    assert_eq!(
        other_bot_turns
            .iter()
            .map(|row| row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-11"],
        "another Bot is another domain, and a Threaded row answers no `None` Thread query"
    );
    let threaded_turns = first
        .store
        .background_processes_for_conversation(
            computer,
            acting,
            chat,
            bot,
            Some(thread),
            "claude".to_owned(),
            "session-abc123".to_owned(),
            21,
        )
        .await
        .unwrap();
    assert_eq!(
        threaded_turns
            .iter()
            .map(|row| row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-12", "turn-13"],
        "a `Some` Thread matches only that Thread, never rows without one"
    );
    let other_threaded_turns = first
        .store
        .background_processes_for_conversation(
            computer,
            acting,
            chat,
            bot,
            Some(other_thread),
            "claude".to_owned(),
            "session-abc123".to_owned(),
            21,
        )
        .await
        .unwrap();
    assert_eq!(
        other_threaded_turns
            .iter()
            .map(|row| row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-14"],
        "a Thread is part of the domain even when the Bot and Conversation match"
    );
    let limited = first
        .store
        .background_processes_for_conversation(
            computer,
            acting,
            chat,
            bot,
            None,
            "claude".to_owned(),
            "session-abc123".to_owned(),
            2,
        )
        .await
        .unwrap();
    assert_eq!(
        limited
            .iter()
            .map(|row| row.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-5", "turn-10"],
        "the narrowing applies before the window: the newer other-Bot and Threaded rows do not crowd out this domain's newest turns"
    );
    assert!(
        second
            .store
            .background_processes_for_conversation(
                computer,
                acting,
                chat,
                bot,
                None,
                "claude".to_owned(),
                "session-abc123".to_owned(),
                21,
            )
            .await
            .unwrap()
            .is_empty(),
        "another Space never answers this Space's turns"
    );

    // Recording a capture keeps an already recorded value when the caller has
    // nothing new, and a row that is already gone is a silent no-op.
    first
        .store
        .set_background_conversation(
            computer,
            "turn-6".to_owned(),
            Some("session-new".to_owned()),
            Some(r#"{"replies":["captured"]}"#.to_owned()),
        )
        .await
        .unwrap();
    let captured = first
        .store
        .background_process(computer, "turn-6".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(captured.agent_session_id.as_deref(), Some("session-new"));
    assert_eq!(
        captured.conversation_snapshot.as_deref(),
        Some(r#"{"replies":["captured"]}"#)
    );
    assert!(
        captured.updated_at > 6_000,
        "recording a capture moves updated_at"
    );
    first
        .store
        .set_background_conversation(computer, "turn-6".to_owned(), None, None)
        .await
        .unwrap();
    let kept = first
        .store
        .background_process(computer, "turn-6".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        kept.agent_session_id.as_deref(),
        Some("session-new"),
        "a later no-op capture keeps the recorded session id"
    );
    assert_eq!(
        kept.conversation_snapshot, captured.conversation_snapshot,
        "a later no-op capture keeps the recorded snapshot"
    );
    first
        .store
        .set_background_conversation(
            computer,
            "never-recorded".to_owned(),
            Some("session-new".to_owned()),
            Some("{}".to_owned()),
        )
        .await
        .unwrap();
    first
        .store
        .set_background_conversation(
            computer,
            "turn-6".to_owned(),
            Some("unsafe id".to_owned()),
            None,
        )
        .await
        .unwrap();
    let guarded = first
        .store
        .background_process(computer, "turn-6".to_owned())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        guarded.agent_session_id.as_deref(),
        Some("session-new"),
        "an unsafe session id is dropped instead of replacing the recorded one"
    );
}

async fn terminal_run_finished_at_survives_event_pruning<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let msg = Id::new();
    let run = Id::new();
    let run_cmd = Id::new();
    let started_at = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let finished_at = Timestamp::from_microseconds(1_700_000_042_123_456).unwrap();
    let later_at =
        Timestamp::from_microseconds(1_700_000_042_123_456 + 20 * 86_400 * 1_000_000).unwrap();

    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "finished-at:seed",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/ws"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Helper", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": msg, "chat": chat, "text": "hello"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": run_cmd,
                            "message": msg,
                            "origin": "user",
                            "quiet": false,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": run, "chat": chat, "bot": bot, "command": run_cmd, "message": msg}),
                    )
                    .acting(owner),
                ],
            )
            .with_at(started_at),
        )
        .await
        .unwrap();

    let finish_receipt = fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "finished-at:finish",
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                    )
                    .acting(owner),
                ],
            )
            .with_at(finished_at),
        )
        .await
        .unwrap();
    let finish_seq = finish_receipt.last_seq;

    // Append one much-newer event so retention pruning advances `floor_seq`
    // strictly past `finish_seq` while retaining only this single tail event.
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "finished-at:tail",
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

    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();
    let before = reader.run_snapshot(run).await.unwrap().unwrap();
    assert_eq!(before.run.finished_at, Some(finished_at));

    let pruned = fixture.store.prune_events(7, 1, later_at).await.unwrap();
    assert!(
        pruned.floor_seq >= finish_seq,
        "expected floor_seq ({:?}) to advance past finish_seq ({:?})",
        pruned.floor_seq,
        finish_seq
    );
    assert!(
        pruned.deleted_events > 0,
        "pruning must delete RunFinished event"
    );

    // Even after `events` rows <= `finish_seq` are physically deleted,
    // `runs.finished_at` keeps serving the exact terminal timestamp.
    let after_one = reader.run_snapshot(run).await.unwrap().unwrap();
    assert_eq!(
        after_one.run.finished_at,
        Some(finished_at),
        "run_snapshot must preserve finished_at after events pruning"
    );
    let after_ids = reader.runs_by_ids(&[run]).await.unwrap();
    assert_eq!(after_ids.runs.len(), 1);
    assert_eq!(
        after_ids.runs[0].run.finished_at,
        Some(finished_at),
        "runs_by_ids must preserve finished_at after events pruning"
    );
    let after_list = reader
        .run_page(RunListQuery {
            acting: owner,
            chats: vec![chat],
            bot: Some(bot),
            chat: Some(chat),
            thread: None,
            before_seq: None,
            terminal_limit: 10,
        })
        .await
        .unwrap();
    assert_eq!(after_list.runs.len(), 1);
    assert_eq!(
        after_list.runs[0].run.finished_at,
        Some(finished_at),
        "run_page must preserve finished_at after events pruning"
    );
}

async fn finished_run_preserves_decided_question_answer_app_context<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let root = Id::new();
    let run = Id::new();
    let command = Id::new();
    let question = Id::new();
    let card = Id::new();
    let answer = Id::new();
    let seed = fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "question-context:decide",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Owner", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/ws"}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({"bot": bot, "owner": owner, "name": "Helper", "computer": computer, "chat": chat}),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root, "chat": chat, "text": "hello"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": command,
                            "message": root,
                            "origin": "user",
                            "quiet": false,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({"run": run, "chat": chat, "bot": bot, "command": command, "message": root}),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(bot),
                        json!({
                            "message": card,
                            "chat": chat,
                            "text": "Continue?",
                            "run": run,
                            "card": {
                                "kind": "question",
                                "question": question,
                                "input": {"text": "Continue?"},
                            },
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::QuestionRequested,
                        Author::Bot(bot),
                        json!({
                            "question": question,
                            "message": card,
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "acting": owner,
                            "step": 1,
                            "index": 0,
                            "call": "call-answer",
                            "input": {"text": "Continue?"},
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({
                            "message": answer,
                            "chat": chat,
                            "text": "yes",
                            "run": run,
                            "app_context": [{
                                "message": card,
                                "text": "Edited the diagram.",
                            }],
                        }),
                    )
                    .at_version(3),
                    EventDraft::new(
                        EventKind::QuestionDecided,
                        Author::User(owner),
                        json!({
                            "question": question,
                            "run": run,
                            "user": owner,
                            "message": answer,
                            "decision": {"kind": "answered", "text": "yes"},
                        }),
                    )
                    .acting(owner),
                ],
            ),
        )
        .await
        .unwrap();
    let answer_seq = seed.last_seq.as_i64() - 1;
    fixture.rebuild_projections().await;
    let before = question_answer_context(&fixture, question).await;
    assert_eq!(
        before.0,
        Some(answer_seq),
        "the decided Question row carries its answer context cursor"
    );
    assert!(
        before
            .1
            .as_deref()
            .is_some_and(|json| json.contains("Edited the diagram.")),
        "the decided Question row carries its answer context: {:?}",
        before.1
    );

    // Append the finish batch through a live projection over the rows rebuilt
    // for the decide batch, matching two separate production appends.
    let projected = neha_record::store::ProjectedStore::open_with_clock(
        fixture.store.backend(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "question-context:finish",
            vec![EventDraft::new(
                EventKind::RunFinished,
                Author::Bot(bot),
                json!({"run": run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
            )
            .acting(owner)],
        ))
        .await
        .unwrap();
    let after = question_answer_context(&fixture, question).await;
    assert_eq!(
        after, before,
        "RunFinished must not rewrite an unchanged decided Question's answer context"
    );
    let reader = fixture.store.reader();
    let decided = reader
        .question_by_id(question)
        .await
        .unwrap()
        .expect("the decided Question keeps its row");
    assert!(decided.decision.is_some());
    assert!(!decided.closed);
    assert_eq!(
        reader
            .run_snapshot(run)
            .await
            .unwrap()
            .expect("the finished Run keeps its row")
            .run
            .status,
        RunStatus::Succeeded
    );
}

async fn finished_run_and_questions_move_cold_and_keep_canonical_rows<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let root = Id::new();
    let run = Id::new();
    let command = Id::new();
    let (decided, expired, pending) = (Id::new(), Id::new(), Id::new());
    let mut drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Owner", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/ws"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot": bot, "owner": owner, "name": "Helper", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": root, "chat": chat, "text": "hello"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command,
                "message": root,
                "origin": "user",
                "quiet": false,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({"run": run, "chat": chat, "bot": bot, "command": command, "message": root}),
        )
        .acting(owner),
    ];
    let ask = |question: Id, step: i64| {
        let message = Id::new();
        vec![
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": message,
                    "chat": chat,
                    "text": "Continue?",
                    "run": run,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": "Continue?"},
                    },
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::QuestionRequested,
                Author::Bot(bot),
                json!({
                    "question": question,
                    "message": message,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": step,
                    "index": 0,
                    "call": format!("call-{step}"),
                    "input": {"text": "Continue?"},
                }),
            )
            .acting(owner),
        ]
    };
    drafts.extend(ask(decided, 1));
    drafts.push(
        EventDraft::new(
            EventKind::QuestionDecided,
            Author::User(owner),
            json!({
                "question": decided,
                "run": run,
                "user": owner,
                "message": null,
                "decision": {"kind": "skipped"},
            }),
        )
        .acting(owner),
    );
    drafts.extend(ask(expired, 2));
    drafts.push(
        EventDraft::new(
            EventKind::QuestionExpired,
            Author::Bot(bot),
            json!({"question": expired, "run": run}),
        )
        .acting(owner),
    );
    drafts.extend(ask(pending, 3));
    drafts.push(
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run": run, "status": "succeeded", "reply": null, "usage": null, "error": null}),
        )
        .acting(owner),
    );

    fixture
        .store
        .append(AppendRequest::new(Id::new(), "cold-run:finish", drafts))
        .await
        .unwrap();

    let (rebuilt, _) = fixture.rebuild_projections().await;
    let reader = fixture.store.reader();
    let run_row = reader
        .run_snapshot(run)
        .await
        .unwrap()
        .expect("the finished Run keeps its canonical row")
        .run;
    assert_eq!(run_row.status, RunStatus::Succeeded);
    let decided_row = reader.question_by_id(decided).await.unwrap().unwrap();
    assert!(decided_row.decision.is_some());
    assert!(!decided_row.closed);
    let expired_row = reader.question_by_id(expired).await.unwrap().unwrap();
    assert!(expired_row.expired);
    assert!(!expired_row.closed);
    let pending_row = reader.question_by_id(pending).await.unwrap().unwrap();
    assert!(pending_row.closed);
    assert!(!pending_row.pending());
    let run_questions = reader.questions_for_runs(&[run]).await.unwrap();
    assert_eq!(run_questions.len(), 3);
    assert!(
        run_questions
            .iter()
            .any(|q| q.question == expired && q.expired)
    );

    assert!(!rebuilt.runs.contains_key(&run));
    for question in [decided, expired, pending] {
        assert!(!rebuilt.questions.contains_key(&question));
    }
    assert!(rebuilt.runs.values().all(|run| run.status.is_active()));
    assert!(
        rebuilt
            .questions
            .values()
            .all(|question| question.pending() || rebuilt.runs.contains_key(&question.run))
    );

    let mut replay = neha_record::state::ReplayState::default();
    fixture.store.replay(&mut replay).await.unwrap();
    assert_eq!(rebuilt.runs, replay.hot().runs);
    assert_eq!(rebuilt.questions, replay.hot().questions);
    assert!(!replay.hot().runs.contains_key(&run));
    assert!(replay.hot().questions.is_empty());
    assert_eq!(
        replay.cold().terminal_run_value(&run).map(|run| run.status),
        Some(RunStatus::Succeeded)
    );
    assert!(replay.cold().question_value(&decided).is_some());
    assert!(replay.cold().question_value(&expired).is_some());
    assert!(
        replay
            .cold()
            .question_value(&pending)
            .is_some_and(|question| question.closed)
    );
}

/// Appends the minimal owner, Computer, Bot, Chat, and Group keyset tests read.
async fn append_keyset_scope(
    fixture: &ContractStores,
    owner: Id,
    bot: Id,
    computer: Id,
    chat: Id,
    group: Id,
) {
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "keyset:scope",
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
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Keyset"}),
                ),
            ],
        ))
        .await
        .unwrap();
}

/// Keyset Page windows walk every Page once in `(updated DESC, page_id DESC)`
/// order, including equal update times and cursor exhaustion.
async fn page_windows_walk_every_page_once<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group = Id::new();
    append_keyset_scope(&fixture, owner, bot, computer, chat, group).await;
    let at = |seconds: i64| Timestamp::from_microseconds(seconds * 1_000_000).unwrap();
    let older = Id::new();
    let newer = Id::new();
    let ties = [Id::new(), Id::new(), Id::new()];
    let page_event = |page: Id, title: &str| {
        EventDraft::new(
            EventKind::PageCreated,
            Author::Bot(bot),
            json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": chat,
                "title": title,
            }),
        )
        .acting(owner)
    };
    fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "page-windows:ties",
                ties.iter().map(|page| page_event(*page, "Tie")).collect(),
            )
            .with_at(at(20)),
        )
        .await
        .unwrap();
    for (page, seconds, title) in [(older, 10, "Older"), (newer, 30, "Newer")] {
        fixture
            .store
            .append(
                AppendRequest::new(
                    Id::new(),
                    format!("page-windows:{page}"),
                    vec![page_event(page, title)],
                )
                .with_at(at(seconds)),
            )
            .await
            .unwrap();
    }
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    let mut tie_order = ties.to_vec();
    tie_order.sort_by_key(|page| std::cmp::Reverse(page.to_string()));
    let expected = vec![newer, tie_order[0], tie_order[1], tie_order[2], older];

    let mut by_chat = Vec::new();
    let mut after = None;
    loop {
        let window = reader.pages_by_chat_page(chat, after, 2).await.unwrap();
        assert!(window.pages.len() <= 2);
        by_chat.extend(window.pages.iter().map(|page| page.id));
        match window.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    assert_eq!(by_chat, expected);

    let mut by_owner = Vec::new();
    let mut after = None;
    loop {
        let window = reader.pages_by_owner_page(owner, after, 2).await.unwrap();
        assert!(window.pages.len() <= 2);
        by_owner.extend(window.pages.iter().map(|page| page.id));
        match window.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    assert_eq!(by_owner, expected);

    let mut by_bot = Vec::new();
    let mut after = None;
    loop {
        let window = reader.pages_by_bot_page(bot, after, 2).await.unwrap();
        assert!(window.pages.len() <= 2);
        by_bot.extend(window.pages.iter().map(|page| page.id));
        match window.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    assert_eq!(by_bot, expected);

    let zero = reader.pages_by_chat_page(chat, None, 0).await.unwrap();
    assert!(zero.pages.is_empty() && zero.next.is_none());
    let absent = reader
        .pages_by_owner_page(Id::new(), None, 2)
        .await
        .unwrap();
    assert!(absent.pages.is_empty() && absent.next.is_none());
}

/// Memory and Vault-use reads cross the per-statement row bound without
/// truncating or reordering any entry.
async fn memories_and_vault_uses_read_every_row_past_one_batch<F: ContractFixture>() {
    let batch_rows = 4;
    let fixture = F::open().await;
    fixture.store.set_read_batch_rows_for_test(batch_rows);
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group = Id::new();
    append_keyset_scope(&fixture, owner, bot, computer, chat, group).await;
    let total = batch_rows * 2 + 2;

    let memory_ids: Vec<Id> = (0..total).map(|_| Id::new()).collect();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "keyset:memories",
            memory_ids
                .iter()
                .enumerate()
                .map(|(index, memory)| {
                    EventDraft::new(
                        EventKind::MemoryAdded,
                        Author::Bot(bot),
                        json!({
                            "memory": memory,
                            "bot": bot,
                            "kind": "rule",
                            "scope": "owner",
                            "author": owner,
                            "author_bot": false,
                            "acting": owner,
                            "source": Id::new(),
                            "source_kind": "command",
                            "text": format!("memory-{index}"),
                        }),
                    )
                    .acting(owner)
                })
                .collect(),
        ))
        .await
        .unwrap();

    let entry_ids: Vec<Id> = (0..total).map(|_| Id::new()).collect();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "keyset:vault-uses",
            entry_ids
                .iter()
                .map(|entry| {
                    EventDraft::new(
                        EventKind::VaultUsed,
                        Author::Bot(bot),
                        json!({"entry": entry, "bot": bot, "computer": computer}),
                    )
                    .acting(owner)
                })
                .collect(),
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    let all_memories = reader.bot_memories(bot, false).await.unwrap();
    assert_eq!(
        all_memories
            .iter()
            .map(|memory| memory.memory)
            .collect::<Vec<_>>(),
        memory_ids
    );
    let active_memories = reader.bot_memories(bot, true).await.unwrap();
    assert_eq!(
        active_memories
            .iter()
            .map(|memory| memory.memory)
            .collect::<Vec<_>>(),
        memory_ids
    );

    let uses = reader.vault_uses_on_computer(computer).await.unwrap();
    let mut expected_entries = entry_ids.clone();
    expected_entries.sort_by_key(Id::to_string);
    assert_eq!(uses, expected_entries);
}

/// `user_removed_memories` returns only User-deleted entries in the exact
/// `(bot, scope, scope_id, acting)` scope, ignores Bot-initiated `forget`
/// removals, isolates private Owner/User tombstones, and lets one member's
/// re-add clear a tombstone another member left in a shared Group or Board.
async fn user_removed_memories_isolates_scope_ignores_bot_forgets_and_clears_on_readd<
    F: ContractFixture,
>() {
    use neha::memory::MemoryScope::{Board, Group, Owner, User};

    let ev = EventDraft::new;

    let fixture = F::open().await;
    let (owner, ou, bot) = (Id::new(), Id::new(), Id::new());
    let (computer, chat) = (Id::new(), Id::new());
    let (oc, group, og, board) = (Id::new(), Id::new(), Id::new(), Id::new());
    append_keyset_scope(&fixture, owner, bot, computer, chat, group).await;
    fixture.rebuild_projections().await;
    let projected = neha_record::store::ProjectedStore::open_with_clock(
        fixture.store.backend(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();

    // Real parents for the other User's Chat, another Group, and a standalone
    // Board whose Grants let both members post.
    let mut scope = Vec::new();
    let data = json!({"display_name": "Grace", "is_admin": false});
    scope.push(ev(EventKind::UserJoined, Author::User(ou), data));
    let data = json!({"bot": bot, "access": {"kind": "everyone"}});
    scope.push(ev(EventKind::BotAccessChanged, Author::User(owner), data));
    let data = json!({"chat": oc, "owner": ou, "bot": bot});
    scope.push(ev(EventKind::ChatCreated, Author::User(ou), data));
    let data = json!({"group": og, "owner": owner, "name": "Other"});
    scope.push(ev(EventKind::GroupCreated, Author::User(owner), data));
    let data = json!({"group": group, "member": {"kind": "user", "id": ou}, "added_by": owner});
    scope.push(ev(EventKind::GroupMemberAdded, Author::User(owner), data));
    let data = json!({"board": board, "owner": owner, "name": "Board", "standalone": true, "claimants": [], "tags": []});
    scope.push(ev(EventKind::BoardCreated, Author::User(owner), data));
    let data = json!({"board": board, "principal": {"kind": "user", "id": ou}, "role": "post"});
    scope.push(ev(EventKind::BoardGrantSet, Author::User(owner), data));
    let data = json!({"board": board, "principal": {"kind": "bot", "id": bot}, "role": "post"});
    scope.push(ev(EventKind::BoardGrantSet, Author::User(owner), data));
    let req = AppendRequest::new(Id::new(), "scope", scope);
    projected.append(req).await.unwrap();

    let (m1, m2, mf, mu) = (Id::new(), Id::new(), Id::new(), Id::new());
    let (mo, old, new) = (Id::new(), Id::new(), Id::new());
    let (g1, b1, g2, b2) = (Id::new(), Id::new(), Id::new(), Id::new());

    // One batch orders additions, removals, and a re-add: the last change for
    // a match key wins, so `new` clears `old`'s tombstone.
    let memory = vec![
        memory_added(m1, bot, "rule", Owner, None, owner, "Ask before deploying"),
        memory_added(m2, bot, "note", Owner, None, owner, "Prefers dark decks"),
        memory_added(mf, bot, "note", Owner, None, owner, "Old travel note"),
        memory_added(mu, bot, "rule", User, Some(oc), ou, "User rule"),
        memory_added(mo, bot, "note", Group, Some(og), owner, "Group note"),
        memory_added(old, bot, "rule", Owner, None, owner, "Use metric units"),
        memory_added(g1, bot, "rule", Group, Some(group), owner, "Friday ship"),
        memory_added(b1, bot, "note", Board, Some(board), owner, "Q4 goals"),
        memory_removed(m1, Author::User(owner), owner),
        memory_removed(old, Author::User(owner), owner),
        memory_removed(m2, Author::User(owner), owner),
        memory_removed(mf, Author::Bot(bot), owner),
        memory_removed(mu, Author::User(ou), ou),
        memory_removed(mo, Author::User(owner), owner),
        memory_removed(g1, Author::User(owner), owner),
        memory_removed(b1, Author::User(owner), owner),
        memory_added(new, bot, "rule", Owner, None, owner, "  USE metric units "),
    ];
    let req = AppendRequest::new(Id::new(), "memory", memory);
    projected.append(req).await.unwrap();

    let reader = fixture.store.reader();
    let removed = removed_texts(&reader, bot, Owner, None, owner, 20).await;
    assert_eq!(
        removed,
        vec![
            "Prefers dark decks".to_owned(),
            "Ask before deploying".to_owned()
        ],
        "newest first; Bot forgets, other Users/Bots, and re-adds leave no tombstone"
    );
    let removed = removed_texts(&reader, bot, Owner, None, ou, 20).await;
    assert!(removed.is_empty(), "owner tombstone is private");
    let removed = removed_texts(&reader, bot, User, Some(oc), ou, 20).await;
    assert_eq!(removed, vec!["User rule".to_owned()]);
    let removed = removed_texts(&reader, bot, User, Some(oc), owner, 20).await;
    assert!(removed.is_empty(), "private User tombstone stays private");
    let removed = removed_texts(&reader, bot, Group, Some(group), ou, 20).await;
    assert_eq!(
        removed,
        vec!["Friday ship".to_owned()],
        "shared across Group members"
    );
    let removed = removed_texts(&reader, bot, Group, Some(og), owner, 20).await;
    assert_eq!(
        removed,
        vec!["Group note".to_owned()],
        "Group scope is isolated"
    );
    let removed = removed_texts(&reader, bot, Board, Some(board), ou, 20).await;
    assert_eq!(
        removed,
        vec!["Q4 goals".to_owned()],
        "shared across Board members"
    );

    // A different member's re-add suppresses the shared tombstone for both.
    let readd = vec![
        memory_added(g2, bot, "rule", Group, Some(group), ou, "  FRIDAY ship "),
        memory_added(b2, bot, "note", Board, Some(board), ou, "  q4   GOALS "),
    ];
    let req = AppendRequest::new(Id::new(), "readd", readd);
    projected.append(req).await.unwrap();
    for acting in [owner, ou] {
        let removed = removed_texts(&reader, bot, Group, Some(group), acting, 20).await;
        assert!(removed.is_empty(), "shared Group re-add clears");
        let removed = removed_texts(&reader, bot, Board, Some(board), acting, 20).await;
        assert!(removed.is_empty(), "shared Board re-add clears");
    }
}

/// `backfill_memory_tombstones` excludes stale tombstones belonging to a solo
/// Group or solo Board that `UserRemoved` cascade-deleted without emitting
/// standalone `GroupDeleted` / `BoardDeleted` events, while preserving live
/// shared-Group tombstones.
async fn backfill_memory_tombstones_excludes_solo_group_and_board_deleted_by_user_removed<
    F: ContractFixture,
>() {
    use neha::memory::MemoryScope::{Board, Group};

    let ev = EventDraft::new;

    let fixture = F::open().await;
    let (owner, member, bot) = (Id::new(), Id::new(), Id::new());
    let (computer, chat, shared_group) = (Id::new(), Id::new(), Id::new());
    let (solo_group, solo_board) = (Id::new(), Id::new());
    append_keyset_scope(&fixture, owner, bot, computer, chat, shared_group).await;
    fixture.rebuild_projections().await;
    let projected = neha_record::store::ProjectedStore::open_with_clock(
        fixture.store.backend(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();

    projected
        .append(AppendRequest::new(
            Id::new(),
            "tombstone-backfill:setup",
            vec![
                ev(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                ev(
                    EventKind::BotAccessChanged,
                    Author::User(owner),
                    json!({"bot": bot, "access": {"kind": "everyone"}}),
                ),
                ev(
                    EventKind::GroupMemberAdded,
                    Author::User(owner),
                    json!({"group": shared_group, "member": {"kind": "user", "id": member}, "added_by": owner}),
                ),
                ev(
                    EventKind::GroupCreated,
                    Author::User(member),
                    json!({"group": solo_group, "owner": member, "name": "Solo Group"}),
                ),
                ev(
                    EventKind::GroupMemberAdded,
                    Author::User(member),
                    json!({"group": solo_group, "member": {"kind": "bot", "id": bot}, "added_by": member}),
                ),
                ev(
                    EventKind::BoardCreated,
                    Author::User(member),
                    json!({"board": solo_board, "owner": member, "name": "Solo Board", "standalone": true, "claimants": [], "tags": []}),
                ),
                ev(
                    EventKind::BoardGrantSet,
                    Author::User(member),
                    json!({"board": solo_board, "principal": {"kind": "bot", "id": bot}, "role": "post"}),
                ),
            ],
        ))
        .await
        .unwrap();

    let (m_solo_group, m_solo_board, m_shared_group) = (Id::new(), Id::new(), Id::new());
    projected
        .append(AppendRequest::new(
            Id::new(),
            "tombstone-backfill:memories",
            vec![
                memory_added(
                    m_solo_group,
                    bot,
                    "rule",
                    Group,
                    Some(solo_group),
                    member,
                    "solo group fact",
                ),
                memory_added(
                    m_solo_board,
                    bot,
                    "note",
                    Board,
                    Some(solo_board),
                    member,
                    "solo board note",
                ),
                memory_added(
                    m_shared_group,
                    bot,
                    "rule",
                    Group,
                    Some(shared_group),
                    owner,
                    "shared group rule",
                ),
                memory_removed(m_solo_group, Author::User(member), member),
                memory_removed(m_solo_board, Author::User(member), member),
                memory_removed(m_shared_group, Author::User(owner), owner),
            ],
        ))
        .await
        .unwrap();

    // Removing `member` cascade-deletes `solo_group` and `solo_board` without
    // emitting `GroupDeleted` or `BoardDeleted`.
    projected
        .append(AppendRequest::new(
            Id::new(),
            "tombstone-backfill:user-removed",
            vec![ev(
                EventKind::UserRemoved,
                Author::User(member),
                json!({"user": member, "owner": owner}),
            )],
        ))
        .await
        .unwrap();

    // Running the schema-76 backfill must not resurrect tombstones for the
    // cascade-deleted solo Group and solo Board, while keeping the live
    // shared-Group tombstone intact.
    run_backfill_memory_tombstones(&fixture).await;

    let reader = fixture.store.reader();
    assert!(
        removed_texts(&reader, bot, Group, Some(solo_group), owner, 20)
            .await
            .is_empty(),
        "solo Group deleted by UserRemoved must not leave a backfilled tombstone"
    );
    assert!(
        removed_texts(&reader, bot, Board, Some(solo_board), owner, 20)
            .await
            .is_empty(),
        "solo Board deleted by UserRemoved must not leave a backfilled tombstone"
    );
    assert_eq!(
        removed_texts(&reader, bot, Group, Some(shared_group), owner, 20).await,
        vec!["shared group rule".to_owned()],
        "live shared-Group tombstone must survive backfill"
    );
}

// Helpers shared by the two user_removed_memories contract cases.
fn memory_added(
    memory: Id,
    target_bot: Id,
    kind: &str,
    scope: neha::memory::MemoryScope,
    scope_id: Option<Id>,
    acting: Id,
    text: &str,
) -> EventDraft {
    let mut data = json!({
        "memory": memory, "bot": target_bot, "kind": kind, "scope": scope.as_str(),
        "author": if kind == "note" { target_bot } else { acting }, "author_bot": kind == "note",
        "acting": acting, "source": Id::new(), "source_kind": "run", "text": text, "replaces": [],
    });
    if let Some(scope_id) = scope_id {
        data["scope_id"] = json!(scope_id);
    }
    EventDraft::new(EventKind::MemoryAdded, Author::Bot(target_bot), data).acting(acting)
}

fn memory_removed(memory: Id, author: Author, acting: Id) -> EventDraft {
    EventDraft::new(EventKind::MemoryRemoved, author, json!({"memory": memory})).acting(acting)
}

async fn removed_texts(
    reader: &neha_record::store::StoreReader,
    bot: Id,
    scope: neha::memory::MemoryScope,
    scope_id: Option<Id>,
    acting: Id,
    limit: usize,
) -> Vec<String> {
    reader
        .user_removed_memories(bot, scope, scope_id, acting, limit)
        .await
        .unwrap()
}

/// `user_removed_memories` resolves a tombstone after pruning advances
/// `floor_seq` past every original Memory event, keeps it across other-Bot
/// history and deletions, restores it after a re-add and re-delete, and
/// clears it only on permanent deletion of its Bot, User, Group, or Board.
async fn user_removed_memories_survives_deep_history_cross_bot_deletions_and_readd_redelete<
    F: ContractFixture,
>() {
    use neha::memory::MemoryScope::{Board, Group, Owner, User};

    let ev = EventDraft::new;

    let fixture = F::open().await;
    let (owner, ou, bot, ob) = (Id::new(), Id::new(), Id::new(), Id::new());
    let (computer, oh, chat) = (Id::new(), Id::new(), Id::new());
    let (oc, obc, group, board) = (Id::new(), Id::new(), Id::new(), Id::new());
    append_keyset_scope(&fixture, owner, bot, computer, chat, group).await;
    fixture.rebuild_projections().await;
    let projected = neha_record::store::ProjectedStore::open_with_clock(
        fixture.store.backend(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();

    // Real parents for the other Bot, the other User, the main Group's members,
    // and the standalone Board holding the Board-scope tombstone.
    let mut scope = Vec::new();
    let data = json!({"display_name": "Grace", "is_admin": false});
    scope.push(ev(EventKind::UserJoined, Author::User(ou), data));
    let data = json!({"computer": oh, "owner": owner, "kind": "hosted", "workspace": "/tmp/o"});
    scope.push(ev(EventKind::ComputerCreated, Author::User(owner), data));
    let data = json!({"bot": ob, "owner": owner, "name": "Other", "computer": oh, "chat": obc});
    scope.push(ev(EventKind::BotCreated, Author::User(owner), data));
    let data = json!({"chat": obc, "owner": owner, "bot": ob});
    scope.push(ev(EventKind::ChatCreated, Author::User(owner), data));
    let data = json!({"bot": bot, "access": {"kind": "everyone"}});
    scope.push(ev(EventKind::BotAccessChanged, Author::User(owner), data));
    let data = json!({"chat": oc, "owner": ou, "bot": bot});
    scope.push(ev(EventKind::ChatCreated, Author::User(ou), data));
    let data = json!({"group": group, "member": {"kind": "user", "id": ou}, "added_by": owner});
    scope.push(ev(EventKind::GroupMemberAdded, Author::User(owner), data));
    let data = json!({"board": board, "owner": owner, "name": "Board", "standalone": true, "claimants": [], "tags": []});
    scope.push(ev(EventKind::BoardCreated, Author::User(owner), data));
    let data = json!({"board": board, "principal": {"kind": "user", "id": ou}, "role": "post"});
    scope.push(ev(EventKind::BoardGrantSet, Author::User(owner), data));
    let data = json!({"board": board, "principal": {"kind": "bot", "id": bot}, "role": "post"});
    scope.push(ev(EventKind::BoardGrantSet, Author::User(owner), data));
    let req = AppendRequest::new(Id::new(), "scope", scope);
    projected.append(req).await.unwrap();

    let (old, rd, esc) = (Id::new(), Id::new(), Id::new());
    let (mu, mg, mb) = (Id::new(), Id::new(), Id::new());
    let noise: Vec<Id> = (0..100).map(|_| Id::new()).collect();

    // The old events scan needed thousands of additions and 80 Space-wide
    // deletions to lose an old tombstone; the tombstone table indexes by scope,
    // so bounded noise above the read cap keeps that interference covered.
    let mut seed = vec![
        memory_added(old, bot, "note", Owner, None, owner, "Legacy pref"),
        memory_added(mu, bot, "rule", User, Some(oc), ou, "User durable rule"),
        memory_added(mg, bot, "rule", Group, Some(group), owner, "Group rule"),
        memory_added(mb, bot, "note", Board, Some(board), owner, "Board note"),
    ];
    for (index, memory) in noise.iter().enumerate() {
        let text = format!("other {index}");
        seed.push(memory_added(*memory, ob, "note", Owner, None, owner, &text));
    }
    let req = AppendRequest::new(Id::new(), "deep", seed);
    projected.append(req).await.unwrap();

    let mut removals = vec![
        memory_removed(old, Author::User(owner), owner),
        memory_removed(mu, Author::User(ou), ou),
        memory_removed(mg, Author::User(owner), owner),
        memory_removed(mb, Author::User(owner), owner),
    ];
    removals.extend(
        noise
            .iter()
            .map(|memory| memory_removed(*memory, Author::User(owner), owner)),
    );
    let req = AppendRequest::new(Id::new(), "removals", removals);
    let removed_seq = projected.append(req).await.unwrap().last_seq;

    let reader = fixture.store.reader();
    let removed = removed_texts(&reader, bot, Owner, None, owner, 0).await;
    assert!(removed.is_empty(), "a zero limit returns no tombstone");
    let removed = removed_texts(&reader, bot, Owner, None, owner, 20).await;
    assert_eq!(
        removed,
        vec!["Legacy pref".to_owned()],
        "other-Bot noise never evicts"
    );
    let removed = removed_texts(&reader, ob, Owner, None, owner, 20).await;
    assert_eq!(removed.len(), 20, "other Bot tombstones stay isolated");

    // Pruning removes every event through the removals; the tombstone table
    // still answers the same reads.
    let later_at =
        Timestamp::from_microseconds(Timestamp::now().as_microseconds() + 20 * 86_400 * 1_000_000)
            .unwrap();
    let data = json!({"message": Id::new(), "chat": chat, "text": "later"});
    let tail = vec![ev(EventKind::MessageAdded, Author::User(owner), data)];
    let req = AppendRequest::new(Id::new(), "tail", tail).with_at(later_at);
    projected.append(req).await.unwrap();
    let pruned = fixture.store.prune_events(7, 1, later_at).await.unwrap();
    assert!(
        pruned.floor_seq >= removed_seq,
        "floor_seq {pruned:?} < {removed_seq:?}"
    );
    assert!(pruned.deleted_events > 0, "pruning deletes events");
    let removed = removed_texts(&reader, bot, Owner, None, owner, 20).await;
    assert_eq!(
        removed,
        vec!["Legacy pref".to_owned()],
        "removal survives pruning"
    );
    let removed = removed_texts(&reader, bot, User, Some(oc), ou, 20).await;
    assert_eq!(removed, vec!["User durable rule".to_owned()]);
    let removed = removed_texts(&reader, bot, Group, Some(group), owner, 20).await;
    assert_eq!(removed, vec!["Group rule".to_owned()]);
    let removed = removed_texts(&reader, bot, Board, Some(board), owner, 20).await;
    assert_eq!(removed, vec!["Board note".to_owned()]);

    // Re-adding the normalized text suppresses the tombstone; deleting it
    // again restores it with the new entry's text.
    let item = memory_added(rd, bot, "note", Owner, None, owner, "LEGACY pref");
    let req = AppendRequest::new(Id::new(), "readd", vec![item]).with_at(later_at);
    projected.append(req).await.unwrap();
    let removed = removed_texts(&reader, bot, Owner, None, owner, 20).await;
    assert!(removed.is_empty(), "re-add clears tombstone");
    let redelete = vec![
        memory_removed(rd, Author::User(owner), owner),
        memory_added(esc, bot, "note", Owner, None, owner, r"jsonb \u0000"),
        memory_removed(esc, Author::User(owner), owner),
    ];
    let req = AppendRequest::new(Id::new(), "redelete", redelete).with_at(later_at);
    projected.append(req).await.unwrap();
    let expected_owner = vec![r"jsonb \u0000".to_owned(), "LEGACY pref".to_owned()];
    let removed = removed_texts(&reader, bot, Owner, None, owner, 20).await;
    assert_eq!(removed, expected_owner, "re-delete restores tombstone");

    // Permanent deletions cascade their own tombstones only.
    let data = json!({"user": ou, "owner": owner});
    let removed_user = vec![ev(EventKind::UserRemoved, Author::User(ou), data)];
    let req = AppendRequest::new(Id::new(), "user", removed_user).with_at(later_at);
    projected.append(req).await.unwrap();
    let removed = removed_texts(&reader, bot, User, Some(oc), ou, 20).await;
    assert!(removed.is_empty(), "User removal clears private tombstones");
    let removed = removed_texts(&reader, bot, Owner, None, owner, 20).await;
    assert_eq!(
        removed, expected_owner,
        "User removal keeps owner tombstones"
    );
    let removed = removed_texts(&reader, bot, Group, Some(group), owner, 20).await;
    assert_eq!(
        removed,
        vec!["Group rule".to_owned()],
        "shared tombstone survives"
    );

    let data =
        json!({"group": group, "deleted_by": owner, "members": [owner], "was_public": false});
    let group_deleted = vec![ev(EventKind::GroupDeleted, Author::User(owner), data)];
    let req = AppendRequest::new(Id::new(), "group", group_deleted).with_at(later_at);
    projected.append(req).await.unwrap();
    let removed = removed_texts(&reader, bot, Group, Some(group), owner, 20).await;
    assert!(removed.is_empty(), "Group deletion clears tombstones");
    let removed = removed_texts(&reader, bot, Board, Some(board), owner, 20).await;
    assert_eq!(
        removed,
        vec!["Board note".to_owned()],
        "Board survives Group deletion"
    );

    let data = json!({"board": board, "owner": owner, "members": [owner], "was_public": false});
    let board_deleted = vec![ev(EventKind::BoardDeleted, Author::User(owner), data)];
    let req = AppendRequest::new(Id::new(), "board", board_deleted).with_at(later_at);
    projected.append(req).await.unwrap();
    let removed = removed_texts(&reader, bot, Board, Some(board), owner, 20).await;
    assert!(removed.is_empty(), "Board deletion clears tombstones");
    let removed = removed_texts(&reader, bot, Owner, None, owner, 20).await;
    assert_eq!(
        removed, expected_owner,
        "Board deletion keeps private tombstones"
    );

    let data = json!({"bot": bot, "deleted_by": owner, "groups": []});
    let bot_deleted = vec![ev(EventKind::BotDeleted, Author::User(owner), data)];
    let req = AppendRequest::new(Id::new(), "bot", bot_deleted).with_at(later_at);
    projected.append(req).await.unwrap();
    let removed = removed_texts(&reader, bot, Owner, None, owner, 20).await;
    assert!(removed.is_empty(), "Bot deletion clears tombstones");
    let removed = removed_texts(&reader, ob, Owner, None, owner, 20).await;
    assert_eq!(removed.len(), 20, "other Bot tombstones survive");
}

/// Thread and Vault-request reads cross the per-statement row bound without
/// truncating or reordering any row.
async fn threads_and_vault_requests_read_every_row_past_one_batch<F: ContractFixture>() {
    let batch_rows = 4;
    let fixture = F::open().await;
    fixture.store.set_read_batch_rows_for_test(batch_rows);
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group = Id::new();
    append_keyset_scope(&fixture, owner, bot, computer, chat, group).await;
    let total = batch_rows * 2 + 2;

    let thread_ids: Vec<Id> = (0..total).map(|_| Id::new()).collect();
    let thread_drafts = thread_ids
        .iter()
        .enumerate()
        .map(|(index, message)| {
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": message,
                    "chat": group,
                    "text": format!("thread-{index}"),
                }),
            )
        })
        .collect();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "keyset:threads",
            thread_drafts,
        ))
        .await
        .unwrap();

    let request_ids: Vec<Id> = (0..total).map(|_| Id::new()).collect();
    let mut request_drafts = Vec::with_capacity(total * 2);
    for (index, request) in request_ids.iter().enumerate() {
        let run = Id::new();
        let command = Id::new();
        let message = Id::new();
        request_drafts.push(
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "command": command,
                    "message": message,
                }),
            )
            .acting(owner),
        );
        request_drafts.push(
            EventDraft::new(
                EventKind::VaultRequested,
                Author::Bot(bot),
                json!({
                    "request": request,
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "call-1",
                    "kind": "secret",
                    "name": format!("key-{index:04}"),
                    "label": "Site API key",
                    "purpose": "Use it to call the site.",
                }),
            )
            .acting(owner),
        );
    }
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "keyset:vault-requests",
            request_drafts,
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    let threads = reader.threads_for_group(group).await.unwrap();
    let mut expected_threads = thread_ids.clone();
    expected_threads.reverse();
    assert_eq!(
        threads
            .iter()
            .map(|thread| thread.thread.id)
            .collect::<Vec<_>>(),
        expected_threads
    );
    let requests = reader
        .vault_requests_in_chat(owner, group, None)
        .await
        .unwrap();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.request)
            .collect::<Vec<_>>(),
        request_ids
    );
}

/// A VaultSaved/VaultAnswered cold read chases the Run that owns the Vault
/// request, but only terminal Runs belong in `ColdSnapshot.terminal_runs`.
async fn vault_cold_read_never_returns_an_active_run_as_terminal<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let root = Id::new();
    let finished_command = Id::new();
    let finished = Id::new();
    let action = Id::new();
    let waiting_command = Id::new();
    let waiting = Id::new();
    let finished_request = Id::new();
    let waiting_request = Id::new();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Owner", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer": computer, "owner": owner, "kind": "hosted", "workspace": "/tmp/ws"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot": bot, "owner": owner, "name": "Helper", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": root, "chat": chat, "text": "hello"}),
        ),
        // A finished Run with an action and a Vault request.
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": finished,
                "chat": chat,
                "bot": bot,
                "command": finished_command,
                "message": root,
                "origin": "user",
                "quiet": false,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": finished,
                "chat": chat,
                "bot": bot,
                "command": finished_command,
                "message": root,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "run": finished,
                "step": 1,
                "action": action,
                "tool": "read_file",
                "arguments": {"path": "/ws/a.txt"},
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::VaultRequested,
            Author::Bot(bot),
            json!({
                "request": finished_request,
                "run": finished,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "call-finished",
                "kind": "secret",
                "name": "finished-key",
                "label": "Finished key",
                "purpose": "Finish the Run.",
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run": finished, "status": "succeeded", "reply": null, "usage": null, "error": null}),
        )
        .acting(owner),
        // An active Waiting Run with its own Vault request.
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": waiting,
                "chat": chat,
                "bot": bot,
                "command": waiting_command,
                "message": root,
                "origin": "user",
                "quiet": false,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": waiting,
                "chat": chat,
                "bot": bot,
                "command": waiting_command,
                "message": root,
            }),
        )
        .acting(owner),
        EventDraft::new(
            EventKind::VaultRequested,
            Author::Bot(bot),
            json!({
                "request": waiting_request,
                "run": waiting,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "call-waiting",
                "kind": "secret",
                "name": "waiting-key",
                "label": "Waiting key",
                "purpose": "Wait for the User.",
            }),
        )
        .acting(owner),
    ];
    fixture
        .store
        .append(AppendRequest::new(Id::new(), "vault-cold:runs", drafts))
        .await
        .unwrap();
    let (rebuilt, last_seq) = fixture.rebuild_projections().await;
    assert_eq!(
        rebuilt.runs.get(&waiting).map(|run| run.status),
        Some(RunStatus::Waiting),
        "the chasing Run stays active in Hot state"
    );
    assert!(
        !rebuilt.runs.contains_key(&finished),
        "the finished Run left Hot state"
    );
    let reader = fixture.store.reader();

    // VaultSaved names a pre-existing request, so the cold read chases that
    // request's Run into the terminal snapshot.
    let by_request = reader
        .read_cold(ColdReadRequest {
            expected_seq: last_seq,
            sql_vault_requests: BTreeSet::from([finished_request, waiting_request]),
            ..ColdReadRequest::default()
        })
        .await
        .unwrap();
    assert!(!by_request.stale);
    assert!(
        by_request.cold.terminal_runs.contains_key(&finished),
        "the terminal Run still loads with its actions"
    );
    assert_eq!(
        by_request.cold.terminal_runs[&finished].status,
        RunStatus::Succeeded
    );
    assert_eq!(
        by_request.cold.terminal_runs[&finished]
            .actions
            .iter()
            .filter(|candidate| candidate.id == action)
            .count(),
        1
    );
    assert!(
        !by_request.cold.terminal_runs.contains_key(&waiting),
        "VaultSaved must never load an active Waiting Run as a terminal Run"
    );
    assert!(
        by_request
            .read_set
            .contains::<neha_record::state::TerminalRuns>(&finished)
    );
    assert!(
        by_request
            .read_set
            .contains::<neha_record::state::TerminalRuns>(&waiting),
        "the cold read still names the active Run so an evicted Hot fallback is gated, not silently absent"
    );

    // VaultAnswered chases the same Run IDs by (run, step, call).
    let by_call = reader
        .read_cold(ColdReadRequest {
            expected_seq: last_seq,
            sql_vault_requests_by_call: BTreeSet::from([
                (finished, 1, "call-finished".to_owned()),
                (waiting, 1, "call-waiting".to_owned()),
            ]),
            ..ColdReadRequest::default()
        })
        .await
        .unwrap();
    assert!(!by_call.stale);
    assert!(by_call.cold.terminal_runs.contains_key(&finished));
    assert!(
        !by_call.cold.terminal_runs.contains_key(&waiting),
        "VaultAnswered must never load an active Waiting Run as a terminal Run"
    );
    assert!(
        by_call
            .read_set
            .contains::<neha_record::state::TerminalRuns>(&finished)
    );
    assert!(
        by_call
            .read_set
            .contains::<neha_record::state::TerminalRuns>(&waiting),
        "the cold read still names the active Run so an evicted Hot fallback is gated, not silently absent"
    );
}

#[allow(clippy::too_many_arguments)]
fn usage_summary_model_row(
    acting: Id,
    bot: Option<(Id, Option<&str>)>,
    run: Option<Id>,
    scope: neha::usage::ProviderScope,
    provider_id: Id,
    provider_name: &str,
    model: &str,
    day: &str,
    created_at: i64,
    usage: Usage,
    cost: u64,
    savings: u64,
    pricing: neha::usage::PricingStatus,
    call_kind: neha::usage::UsageCallKind,
) -> neha_record::store::rows::UsageRecordRow {
    let (bot_id, bot_name) = match bot {
        Some((id, name)) => (Some(id), name.map(str::to_owned)),
        None => (None, None),
    };
    neha_record::store::rows::UsageRecordRow {
        id: Id::new(),
        idempotency_key: format!("usage-summary:{}", Id::new()),
        created_at,
        month_key: day[..7].to_owned(),
        day_key: day.to_owned(),
        acting_user_id: acting,
        bot_id,
        bot_name,
        run_id: run,
        call_kind,
        provider_scope: scope,
        provider_id,
        provider_name: provider_name.to_owned(),
        model_name: model.to_owned(),
        usage,
        cost_micro_usd: cost,
        cache_savings_micro_usd: savings,
        pricing_status: pricing,
        deployment_synced: true,
    }
}

#[allow(clippy::too_many_arguments)]
fn usage_summary_compute_row(
    owner: Id,
    computer: Id,
    computer_name: &str,
    is_default: bool,
    session: &str,
    seconds: u64,
    cost: u64,
    created_at: i64,
    day: &str,
) -> neha_record::store::rows::ComputeUsageRecordRow {
    neha_record::store::rows::ComputeUsageRecordRow {
        id: Id::new(),
        idempotency_key: format!("compute:usage-summary:{}", Id::new()),
        created_at,
        month_key: day[..7].to_owned(),
        day_key: day.to_owned(),
        owner_user_id: owner,
        computer_id: computer,
        computer_name: computer_name.to_owned(),
        is_default,
        session_id: session.to_owned(),
        slice_index: 0,
        duration_seconds: seconds,
        billing_scope: neha_record::store::rows::ComputeBillingScope::Deployment,
        rate_micro_usd_per_hour: 60_000,
        cost_micro_usd: cost,
        deployment_synced: true,
    }
}

/// SQL-pushed `usage_summary` aggregation matches the row-based reference on
/// both backends, including private-Bot folding, Provider label cleaning,
/// multi-Day totals without reasoning tokens, and latest Computer snapshots.
async fn usage_summary_sql_aggregates_match_row_aggregation<F: ContractFixture>() {
    use std::collections::HashMap;

    use neha::surface::{UsagePeriod, UsageQueryScope};
    use neha::usage::{
        ComputePolicy, PricingStatus, ProviderScope, UsageCallKind, UsageKindFilter,
    };
    use neha_record::billing::{
        StoredQuotaPolicy, UsageSummaryQuery, aggregate_usage_summary,
        aggregate_usage_summary_from_sql,
    };
    use neha_record::state::ProviderView;

    let fixture = F::open().await;
    let caller = Id::new();
    let member = Id::new();
    let computer_a = Id::new();
    let computer_b = Id::new();
    let computer_private = Id::new();
    let group = Id::new();
    let visible_bot = Id::new();
    let private_bot = Id::new();
    let deleted_bot = Id::new();
    let provider_space = Id::new();
    let provider_deploy = Id::new();
    let provider_personal = Id::new();
    let provider_view =
        |id: Id, name: &str, owner: Option<Id>, scope: ProviderScope| ProviderView {
            id,
            protocol: "chat_completions".to_owned(),
            base_url: "https://example.invalid/v1".to_owned(),
            vendor: None,
            metadata_vendor: None,
            discovery_mode: None,
            name: Some(name.to_owned()),
            enabled: None,
            owner,
            scope,
        };
    let hosted = vec![provider_view(
        provider_deploy,
        "Hosted Deployment",
        None,
        ProviderScope::Deployment,
    )];
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "usage-summary:setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(caller),
                    json!({"display_name": "Caller", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(member),
                    json!({"display_name": "Member", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(caller),
                    json!({"group": group, "owner": caller, "name": "Summary"}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(caller),
                    json!({
                        "computer": computer_a,
                        "owner": caller,
                        "kind": "managed",
                        "workspace": "/tmp/summary",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(member),
                    json!({
                        "computer": computer_private,
                        "owner": member,
                        "kind": "managed",
                        "workspace": "/tmp/summary-private",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(member),
                    json!({
                        "bot": visible_bot,
                        "owner": member,
                        "name": "Shared",
                        "computer": computer_a,
                        "chat": group,
                    }),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(member),
                    json!({"bot": visible_bot, "access": {"kind": "named", "users": [caller]}}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(member),
                    json!({
                        "bot": private_bot,
                        "owner": member,
                        "name": "Hidden",
                        "computer": computer_private,
                        "chat": group,
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    let (mut state, _) = fixture.rebuild_projections().await;
    state.providers.insert(
        provider_space,
        provider_view(provider_space, "Space Provider", None, ProviderScope::Space),
    );
    state.providers.insert(
        provider_personal,
        provider_view(
            provider_personal,
            "Personal Provider",
            Some(caller),
            ProviderScope::Personal,
        ),
    );

    let r1 = Id::new();
    let r2 = Id::new();
    let r3 = Id::new();
    let r4 = Id::new();
    let r5 = Id::new();
    let r6 = Id::new();
    let rows = vec![
        usage_summary_model_row(
            caller,
            Some((visible_bot, Some("Old Shared"))),
            Some(r1),
            ProviderScope::Space,
            provider_space,
            "https://user:s3cret@api.example.invalid/v1?token=a",
            "alpha",
            "2026-12-10",
            1_000,
            Usage {
                uncached_input: 100,
                cache_read: 20,
                cache_write: 5,
                output: 30,
                reasoning: 40,
                web_search_requests: 2,
            },
            1_000,
            100,
            PricingStatus::Priced,
            UsageCallKind::Chat,
        ),
        usage_summary_model_row(
            caller,
            Some((visible_bot, Some("Shared"))),
            Some(r1),
            ProviderScope::Space,
            provider_space,
            "https://other@api.example.invalid/v1?key=b",
            "alpha",
            "2026-12-10",
            1_100,
            Usage {
                uncached_input: 200,
                cache_read: 10,
                cache_write: 5,
                output: 20,
                reasoning: 15,
                web_search_requests: 3,
            },
            500,
            50,
            PricingStatus::Priced,
            UsageCallKind::Chat,
        ),
        usage_summary_model_row(
            member,
            Some((private_bot, Some("Hidden"))),
            Some(r2),
            ProviderScope::Space,
            provider_space,
            "Space Provider",
            "beta",
            "2026-12-10",
            1_200,
            Usage {
                uncached_input: 50,
                cache_read: 10,
                output: 5,
                reasoning: 7,
                ..Usage::default()
            },
            700,
            0,
            PricingStatus::Unpriced,
            UsageCallKind::Group,
        ),
        usage_summary_model_row(
            caller,
            None,
            None,
            ProviderScope::Space,
            provider_space,
            "Space Provider",
            "beta",
            "2026-12-10",
            1_300,
            Usage {
                uncached_input: 10,
                output: 5,
                reasoning: 3,
                ..Usage::default()
            },
            200,
            0,
            PricingStatus::Priced,
            UsageCallKind::Automation,
        ),
        usage_summary_model_row(
            member,
            Some((private_bot, Some("Hidden"))),
            Some(r3),
            ProviderScope::Space,
            provider_space,
            "Space Provider",
            "beta",
            "2026-12-10",
            1_400,
            Usage {
                uncached_input: 5,
                output: 5,
                reasoning: 1,
                ..Usage::default()
            },
            100,
            0,
            PricingStatus::Priced,
            UsageCallKind::Chat,
        ),
        usage_summary_model_row(
            caller,
            Some((deleted_bot, Some("Gone Early"))),
            Some(r4),
            ProviderScope::Deployment,
            provider_deploy,
            "Hosted Deployment",
            "gamma",
            "2026-12-11",
            1_500,
            Usage {
                uncached_input: 300,
                cache_read: 50,
                cache_write: 25,
                output: 75,
                reasoning: 120,
                web_search_requests: 4,
            },
            900,
            30,
            PricingStatus::Priced,
            UsageCallKind::BoardTask,
        ),
        usage_summary_model_row(
            caller,
            Some((deleted_bot, Some("Gone Late"))),
            Some(r4),
            ProviderScope::Deployment,
            provider_deploy,
            "Hosted Deployment",
            "gamma",
            "2026-12-11",
            1_600,
            Usage {
                uncached_input: 10,
                output: 10,
                reasoning: 2,
                ..Usage::default()
            },
            100,
            0,
            PricingStatus::Priced,
            UsageCallKind::BoardTask,
        ),
        usage_summary_model_row(
            member,
            Some((deleted_bot, Some("Gone Member"))),
            Some(r5),
            ProviderScope::Space,
            provider_space,
            "Space Provider",
            "delta",
            "2026-12-11",
            1_700,
            Usage {
                uncached_input: 20,
                cache_read: 5,
                output: 5,
                reasoning: 4,
                ..Usage::default()
            },
            50,
            5,
            PricingStatus::Priced,
            UsageCallKind::Subagent,
        ),
        usage_summary_model_row(
            caller,
            None,
            Some(r6),
            ProviderScope::Personal,
            provider_personal,
            "Personal Provider",
            "epsilon",
            "2026-12-11",
            1_800,
            Usage {
                uncached_input: 1,
                cache_read: 1,
                cache_write: 1,
                output: 1,
                reasoning: 1,
                web_search_requests: 1,
            },
            300,
            0,
            PricingStatus::Priced,
            UsageCallKind::Chat,
        ),
        usage_summary_model_row(
            member,
            None,
            None,
            ProviderScope::Personal,
            provider_personal,
            "Personal Provider",
            "epsilon",
            "2026-12-11",
            1_900,
            Usage {
                uncached_input: 2,
                ..Usage::default()
            },
            400,
            0,
            PricingStatus::Priced,
            UsageCallKind::Chat,
        ),
    ];
    for row in &rows {
        fixture.store.record_usage(row).await.unwrap();
    }
    let compute_rows = vec![
        usage_summary_compute_row(
            caller,
            computer_a,
            "Old Name",
            false,
            "s1",
            60,
            30,
            2_000,
            "2026-12-11",
        ),
        usage_summary_compute_row(
            caller,
            computer_a,
            "New Name",
            true,
            "s1",
            40,
            20,
            3_000,
            "2026-12-11",
        ),
        usage_summary_compute_row(
            caller,
            computer_a,
            "Mid Name",
            false,
            "s2",
            10,
            10,
            2_500,
            "2026-12-12",
        ),
        usage_summary_compute_row(
            member,
            computer_b,
            "Snap B1",
            true,
            "s3",
            60,
            40,
            2_100,
            "2026-12-11",
        ),
        usage_summary_compute_row(
            member,
            computer_b,
            "Snap B2",
            false,
            "s3",
            20,
            20,
            2_200,
            "2026-12-12",
        ),
        usage_summary_compute_row(
            member,
            computer_b,
            "Snap B3",
            false,
            "s4",
            30,
            60,
            2_300,
            "2026-12-12",
        ),
    ];
    for row in &compute_rows {
        fixture
            .store
            .record_compute_usage(row.clone())
            .await
            .unwrap();
    }
    let month_spend = HashMap::from([(caller, 2_000u64), (member, 1_500u64)]);
    let compare = |scope: UsageQueryScope,
                   kind: UsageKindFilter,
                   query: UsageSummaryQuery,
                   since: Option<i64>| {
        let store = fixture.store.clone();
        let state = state.clone();
        let hosted = hosted.clone();
        let month_spend = month_spend.clone();
        async move {
            let mut old_rows = store
                .usage_records(query.acting_user, since, query.exclude_personal)
                .await
                .unwrap();
            if let Some(bot) = query.bot {
                old_rows.retain(|row| row.bot_id == Some(bot));
            }
            let old_compute = store
                .compute_usage_records(since, query.acting_user)
                .await
                .unwrap();
            let now = Timestamp::now();
            let expected = aggregate_usage_summary(
                scope,
                UsagePeriod::Month,
                kind,
                caller,
                &old_rows,
                &old_compute,
                &state,
                &hosted,
                &StoredQuotaPolicy::default(),
                &[],
                &month_spend,
                None,
                None,
                ComputePolicy::free(),
                now,
            );
            let aggregates = store.usage_summary_aggregates(query.clone()).await.unwrap();
            let actual = aggregate_usage_summary_from_sql(
                scope,
                UsagePeriod::Month,
                kind,
                caller,
                &aggregates,
                &state,
                &hosted,
                &StoredQuotaPolicy::default(),
                &[],
                &month_spend,
                None,
                None,
                ComputePolicy::free(),
                now,
            );
            assert_eq!(
                actual, expected,
                "SQL usage summary must equal the row-based reference"
            );
            actual
        }
    };

    let space_query = |bot: Option<Id>| UsageSummaryQuery {
        acting_user: None,
        since_micros: None,
        exclude_personal: true,
        exclude_deployment: false,
        bot,
        include_model: true,
        include_compute: true,
        include_member_breakdown: true,
    };
    let space = compare(
        UsageQueryScope::Space,
        UsageKindFilter::All,
        space_query(None),
        None,
    )
    .await;
    assert_eq!(space.call_count, 8);
    assert_eq!(space.model_cost_micro_usd, 3_550);
    assert_eq!(space.compute_cost_micro_usd, 180);
    assert_eq!(space.total_cost_micro_usd, 3_730);
    assert_eq!(space.compute_seconds, 220);
    assert_eq!(space.compute_sessions, 4);
    assert_eq!(space.usage.reasoning, 192);
    assert_eq!(space.usage.uncached_input, 695);
    assert_eq!(space.usage.web_search_requests, 9);
    let day = |day: &str| space.daily.iter().find(|point| point.day == day).unwrap();
    assert_eq!(day("2026-12-10").tokens, 480);
    assert_eq!(day("2026-12-11").tokens, 500);
    assert_eq!(day("2026-12-10").calls, 5);
    assert_eq!(day("2026-12-11").calls, 3);
    let by_bot = |bot_id: Option<Id>| {
        space
            .by_bot
            .iter()
            .find(|row| row.bot_id == bot_id)
            .unwrap()
    };
    let visible = by_bot(Some(visible_bot));
    assert_eq!(
        (visible.bot_name.as_str(), visible.deleted),
        ("Shared", false)
    );
    assert_eq!(
        (visible.runs, visible.calls, visible.cost_micro_usd),
        (1, 2, 1_500)
    );
    let gone = by_bot(Some(deleted_bot));
    assert_eq!((gone.bot_name.as_str(), gone.deleted), ("Gone Early", true));
    assert_eq!((gone.runs, gone.calls, gone.cost_micro_usd), (1, 2, 1_000));
    let folded = by_bot(None);
    assert_eq!(
        (folded.bot_name.as_str(), folded.deleted),
        ("Private Bots", false)
    );
    assert_eq!(
        (folded.runs, folded.calls, folded.cost_micro_usd),
        (3, 4, 1_050)
    );
    assert!(
        space
            .by_bot
            .iter()
            .all(|row| row.bot_id != Some(private_bot))
    );

    let token_model = |name: &str, model: &str| {
        space
            .by_model
            .iter()
            .find(|row| row.provider_name == name && row.model_name == model)
            .unwrap()
    };
    let cleaned = token_model("api.example.invalid", "alpha");
    assert_eq!(cleaned.provider_id, Some(provider_space));
    assert_eq!(
        (
            cleaned.calls,
            cleaned.cost_micro_usd,
            cleaned.cache_savings_micro_usd
        ),
        (2, 1_500, 150)
    );
    let hosted_row = token_model("Hosted Deployment", "gamma");
    assert_eq!(hosted_row.provider_id, Some(provider_deploy));
    assert_eq!((hosted_row.calls, hosted_row.cost_micro_usd), (2, 1_000));
    assert!(
        space
            .by_model
            .iter()
            .all(|row| !row.provider_name.contains("s3cret")
                && !row.provider_name.contains("token="))
    );
    let active_computer = space
        .by_computer
        .iter()
        .find(|row| row.computer_id == Some(computer_a))
        .unwrap();
    assert!(!active_computer.deleted);
    assert_eq!(
        (
            active_computer.sessions,
            active_computer.seconds,
            active_computer.cost_micro_usd
        ),
        (2, 110, 60)
    );
    let deleted_computer = space.by_computer.iter().find(|row| row.deleted).unwrap();
    assert_eq!(deleted_computer.computer_id, None);
    assert_eq!(deleted_computer.computer_name, "Snap B3");
    assert!(deleted_computer.is_default, "is_default ORs every slice");
    assert_eq!(
        (
            deleted_computer.sessions,
            deleted_computer.seconds,
            deleted_computer.cost_micro_usd
        ),
        (2, 110, 120)
    );
    let owner_member = space
        .by_member
        .iter()
        .find(|row| row.user_id == caller)
        .unwrap();
    assert_eq!(
        (
            owner_member.compute_cost_micro_usd,
            owner_member.compute_seconds,
            owner_member.compute_sessions
        ),
        (60, 110, 2)
    );

    let me_query = UsageSummaryQuery {
        acting_user: Some(caller),
        since_micros: None,
        exclude_personal: false,
        exclude_deployment: false,
        bot: None,
        include_model: true,
        include_compute: true,
        include_member_breakdown: false,
    };
    let me = compare(UsageQueryScope::Me, UsageKindFilter::All, me_query, None).await;
    assert_eq!(me.call_count, 6);
    assert_eq!(me.model_cost_micro_usd, 3_000);
    assert_eq!(me.personal_cost_micro_usd, 300);
    assert_eq!(me.compute_cost_micro_usd, 60);
    assert_eq!(me.compute_sessions, 2);
    assert_eq!(me.total_cost_micro_usd, 3_060);
    let me_unknown = me.by_bot.iter().find(|row| row.bot_id.is_none()).unwrap();
    assert_eq!(
        (me_unknown.bot_name.as_str(), me_unknown.deleted),
        ("Unknown", true)
    );
    assert_eq!(
        me.by_model
            .iter()
            .find(|row| row.model_name == "epsilon")
            .and_then(|row| row.provider_id),
        Some(provider_personal)
    );

    let filtered = compare(
        UsageQueryScope::Space,
        UsageKindFilter::All,
        space_query(Some(visible_bot)),
        None,
    )
    .await;
    assert_eq!(filtered.call_count, 2);
    assert_eq!(filtered.model_cost_micro_usd, 1_500);
    assert_eq!(filtered.compute_cost_micro_usd, 180);
    assert_eq!(filtered.compute_sessions, 4);

    let since = compare(
        UsageQueryScope::Space,
        UsageKindFilter::All,
        UsageSummaryQuery {
            since_micros: Some(1_500),
            ..space_query(None)
        },
        Some(1_500),
    )
    .await;
    assert_eq!(since.call_count, 3);
    assert_eq!(since.model_cost_micro_usd, 1_050);

    let models_only = compare(
        UsageQueryScope::Space,
        UsageKindFilter::Model,
        UsageSummaryQuery {
            include_compute: false,
            ..space_query(None)
        },
        None,
    )
    .await;
    assert_eq!(models_only.compute_cost_micro_usd, 0);
    assert!(models_only.by_computer.is_empty());

    let compute_only = compare(
        UsageQueryScope::Me,
        UsageKindFilter::Compute,
        UsageSummaryQuery {
            acting_user: Some(caller),
            since_micros: None,
            exclude_personal: false,
            exclude_deployment: false,
            bot: None,
            include_model: false,
            include_compute: true,
            include_member_breakdown: false,
        },
        None,
    )
    .await;
    assert_eq!(compute_only.total_cost_micro_usd, 60);
    assert_eq!(compute_only.call_count, 0);
    assert!(compute_only.by_model.is_empty());
}

/// Bounded Question and Vault-request listings return the newest window plus
/// every still-pending card, which is never truncated away.
async fn bounded_question_and_vault_lists_keep_pending_cards<F: ContractFixture>() {
    use neha_record::store::read::history_list_limit;

    let fixture = F::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group = Id::new();
    append_keyset_scope(&fixture, owner, bot, computer, chat, group).await;
    let root = Id::new();
    let questions: Vec<Id> = (0..4).map(|_| Id::new()).collect();
    let requests: Vec<Id> = (0..4).map(|_| Id::new()).collect();
    let mut drafts = vec![EventDraft::new(
        EventKind::MessageAdded,
        Author::User(owner),
        json!({"message": root, "chat": chat, "text": "root"}),
    )];
    for (index, question) in questions.iter().enumerate() {
        let run = Id::new();
        let command = Id::new();
        let card = Id::new();
        drafts.push(
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": root,
                }),
            )
            .acting(owner),
        );
        drafts.push(
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": root,
                }),
            )
            .acting(owner),
        );
        let text = format!("Question {index}?");
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(bot),
                json!({
                    "message": card,
                    "chat": chat,
                    "text": text,
                    "run": run,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": text},
                    },
                }),
            )
            .acting(owner),
        );
        drafts.push(
            EventDraft::new(
                EventKind::QuestionRequested,
                Author::Bot(bot),
                json!({
                    "question": question,
                    "message": card,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": format!("call-q-{index}"),
                    "input": {"text": text},
                }),
            )
            .acting(owner),
        );
        if index > 0 {
            drafts.push(
                EventDraft::new(
                    EventKind::QuestionDecided,
                    Author::User(owner),
                    json!({
                        "question": question,
                        "run": run,
                        "user": owner,
                        "message": null,
                        "decision": {"kind": "skipped"},
                    }),
                )
                .acting(owner),
            );
        }
    }
    for (index, request) in requests.iter().enumerate() {
        let run = Id::new();
        let command = Id::new();
        drafts.push(
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": root,
                }),
            )
            .acting(owner),
        );
        drafts.push(
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": command,
                    "message": root,
                }),
            )
            .acting(owner),
        );
        drafts.push(
            EventDraft::new(
                EventKind::VaultRequested,
                Author::Bot(bot),
                json!({
                    "request": request,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": format!("call-v-{index}"),
                    "kind": "secret",
                    "name": format!("vault-{index}"),
                    "label": "Site key",
                    "purpose": "Use it.",
                }),
            )
            .acting(owner),
        );
        if index > 0 {
            drafts.push(
                EventDraft::new(
                    EventKind::VaultDeclined,
                    Author::User(owner),
                    json!({"request": request, "run": run, "user": owner}),
                )
                .acting(owner),
            );
        }
    }
    fixture
        .store
        .append(AppendRequest::new(Id::new(), "bounded-cards", drafts))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    assert_eq!(history_list_limit(None), 200);
    assert_eq!(history_list_limit(Some(usize::MAX)), 500);
    assert_eq!(history_list_limit(Some(7)), 7);

    let listed = reader.questions_in(chat, Some(2)).await.unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|question| question.question)
            .collect::<Vec<_>>(),
        vec![questions[0], questions[2], questions[3]],
        "newest two plus the older pending card, deduplicated and oldest first"
    );
    assert!(listed[0].pending());
    assert!(!listed[1].pending() && !listed[2].pending());
    let all_questions = reader.questions_in(chat, None).await.unwrap();
    assert_eq!(
        all_questions
            .iter()
            .map(|question| question.question)
            .collect::<Vec<_>>(),
        questions
    );

    let listed = reader
        .vault_requests_in_chat(owner, chat, Some(2))
        .await
        .unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|request| request.request)
            .collect::<Vec<_>>(),
        vec![requests[0], requests[2], requests[3]],
        "newest two plus the older pending Vault card, deduplicated and oldest first"
    );
    assert!(listed[0].pending());
    assert!(!listed[1].pending() && !listed[2].pending());
    let all_requests = reader
        .vault_requests_in_chat(owner, chat, None)
        .await
        .unwrap();
    assert_eq!(
        all_requests
            .iter()
            .map(|request| request.request)
            .collect::<Vec<_>>(),
        requests
    );
}

/// Assignee projection walks every Task across keyset batches, and Outcome
/// pages stop at the terminal rows their cursor names.
async fn tasks_by_assignee_and_outcome_pages_walk_keyset_batches<F: ContractFixture>() {
    let batch_rows = 4;
    let fixture = F::open().await;
    fixture.store.set_read_batch_rows_for_test(batch_rows);
    let owner = Id::new();
    let bot = Id::new();
    let other_bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let group = Id::new();
    append_keyset_scope(&fixture, owner, bot, computer, chat, group).await;
    let root = Id::new();
    let mut drafts = vec![EventDraft::new(
        EventKind::MessageAdded,
        Author::User(owner),
        json!({"message": root, "chat": group, "text": "root"}),
    )];
    let assigned: Vec<Id> = (0..(batch_rows * 2 + 3)).map(|_| Id::new()).collect();
    for task in &assigned {
        drafts.push(EventDraft::new(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner,
                "assignee": bot,
                "tags": [],
                "needs": [],
                "state": "ready",
            }),
        ));
    }
    let other_assigned = Id::new();
    drafts.push(EventDraft::new(
        EventKind::TaskCreated,
        Author::User(owner),
        json!({
            "task": other_assigned,
            "group": group,
            "root_message": root,
            "owner": owner,
            "assignee": other_bot,
            "tags": [],
            "needs": [],
            "state": "ready",
        }),
    ));
    let terminal: Vec<Id> = (0..5).map(|_| Id::new()).collect();
    for (index, task) in terminal.iter().enumerate() {
        drafts.push(EventDraft::new(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner,
                "tags": [],
                "needs": [],
                "state": "ready",
            }),
        ));
        drafts.push(
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({
                    "task": task,
                    "state": "claimed",
                    "run": Id::new(),
                    "bot": bot,
                    "by": bot,
                }),
            )
            .acting(owner),
        );
        drafts.push(
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({
                    "task": task,
                    "state": if index % 2 == 0 { "completed" } else { "failed" },
                    "by": bot,
                }),
            )
            .acting(owner),
        );
    }
    fixture
        .store
        .append(AppendRequest::new(Id::new(), "keyset-tasks", drafts))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    let assignments = reader.tasks_by_assignee(bot).await.unwrap();
    assert_eq!(assignments.len(), assigned.len());
    let mut got: Vec<(Id, Id)> = assignments
        .iter()
        .map(|assignment| (assignment.task, assignment.group))
        .collect();
    let mut expected: Vec<(Id, Id)> = assigned.iter().map(|task| (*task, group)).collect();
    expected.sort();
    got.sort();
    assert_eq!(got, expected);
    assert!(
        assignments
            .windows(2)
            .all(|pair| pair[0].task < pair[1].task),
        "assignee keyset pages stay in task_id order"
    );
    assert!(
        reader
            .tasks_by_assignee(other_bot)
            .await
            .unwrap()
            .iter()
            .map(|assignment| assignment.task)
            .collect::<Vec<_>>()
            == vec![other_assigned]
    );

    let mut collected = Vec::new();
    let mut after = None;
    loop {
        let page = reader
            .terminal_tasks_page(vec![group], None, after, 2)
            .await
            .unwrap();
        assert!(page.len() <= 2);
        if page.is_empty() {
            break;
        }
        for task in &page {
            assert!(matches!(
                task.state,
                neha::record::TaskState::Completed | neha::record::TaskState::Failed
            ));
            collected.push((task.changed_seq, task.task));
        }
        if page.len() < 2 {
            break;
        }
        after = page.last().map(|task| (task.changed_seq, task.task));
    }
    assert_eq!(collected.len(), terminal.len());
    assert!(
        collected.windows(2).all(|pair| pair[0] > pair[1]),
        "keyset pages stay strictly ordered by (changed_seq DESC, task_id DESC)"
    );
    let mut unique: Vec<Id> = collected.iter().map(|(_, task)| *task).collect();
    unique.sort();
    let mut expected_terminal = terminal.clone();
    expected_terminal.sort();
    assert_eq!(unique, expected_terminal);

    let floor = Some(collected[2].0);
    let floored = reader
        .terminal_tasks_page(vec![group], floor, None, 32)
        .await
        .unwrap();
    assert_eq!(
        floored.iter().map(|task| task.task).collect::<Vec<_>>(),
        collected[..2]
            .iter()
            .map(|(_, task)| *task)
            .collect::<Vec<_>>()
    );
}

/// Outcome pages chunk readable Groups past SQLite's bind chunk and merge each
/// chunk's keyset page into the global newest-first order.
async fn outcome_pages_chunk_groups_past_the_sqlite_in_chunk_bound<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    append_keyset_scope(&fixture, owner, bot, computer, chat, Id::new()).await;

    // One more Group than one SQLite `IN` bind chunk holds, so the largest
    // sorted Group id lives alone in the second chunk.
    let unlisted = Id::new();
    let groups: Vec<Id> = (0..=crate::db::SQLITE_IN_CHUNK)
        .map(|_| Id::new())
        .collect();
    let mut sorted = groups.clone();
    sorted.sort_unstable();
    assert_eq!(sorted.len(), crate::db::SQLITE_IN_CHUNK + 1);
    let second_chunk_group = sorted[crate::db::SQLITE_IN_CHUNK];

    let groups_created = groups
        .iter()
        .chain(std::iter::once(&unlisted))
        .map(|group| {
            EventDraft::new(
                EventKind::GroupCreated,
                Author::User(owner),
                json!({"group": group, "owner": owner, "name": "Outcomes"}),
            )
        })
        .collect::<Vec<_>>();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "outcome-chunks:groups",
            groups_created,
        ))
        .await
        .unwrap();

    let (a, b, c, d) = (Id::new(), Id::new(), Id::new(), Id::new());
    let (x, y, unlisted_task) = (Id::new(), Id::new(), Id::new());
    let tasks = [
        (a, sorted[0]),
        (b, sorted[1]),
        (c, sorted[2]),
        (d, sorted[3]),
        (x, second_chunk_group),
        (y, second_chunk_group),
        (unlisted_task, unlisted),
    ];
    let roots: Vec<(Id, Id)> = [
        sorted[0],
        sorted[1],
        sorted[2],
        sorted[3],
        second_chunk_group,
        unlisted,
    ]
    .into_iter()
    .map(|group| (group, Id::new()))
    .collect();
    let root_for = |group: Id| {
        roots
            .iter()
            .find_map(|(known, root)| (*known == group).then_some(*root))
            .expect("task group has a root message")
    };
    let messages = roots
        .iter()
        .map(|(group, root)| {
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": root, "chat": group, "text": "root"}),
            )
        })
        .collect::<Vec<_>>();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "outcome-chunks:roots",
            messages,
        ))
        .await
        .unwrap();

    let created = tasks
        .iter()
        .map(|(task, group)| {
            EventDraft::new(
                EventKind::TaskCreated,
                Author::User(owner),
                json!({
                    "task": task,
                    "group": group,
                    "root_message": root_for(*group),
                    "owner": owner,
                    "tags": [],
                    "needs": [],
                    "state": "ready",
                }),
            )
        })
        .collect::<Vec<_>>();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "outcome-chunks:tasks",
            created,
        ))
        .await
        .unwrap();

    let claimed = tasks
        .iter()
        .map(|(task, _)| {
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({
                    "task": task,
                    "state": "claimed",
                    "run": Id::new(),
                    "bot": bot,
                    "by": bot,
                }),
            )
            .acting(owner)
        })
        .collect::<Vec<_>>();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "outcome-chunks:claimed",
            claimed,
        ))
        .await
        .unwrap();

    // Completing in this order interleaves the chunks while the newest Task
    // sits in a Group the reader cannot read.
    let completed = [a, x, b, y, c, d, unlisted_task]
        .into_iter()
        .map(|task| {
            EventDraft::new(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                json!({"task": task, "state": "completed", "by": bot}),
            )
            .acting(owner)
        })
        .collect::<Vec<_>>();
    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "outcome-chunks:completed",
            completed,
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    let mut collected = Vec::new();
    let mut after = None;
    loop {
        let page = reader
            .terminal_tasks_page(groups.clone(), None, after, 2)
            .await
            .unwrap();
        assert!(page.len() <= 2);
        if page.is_empty() {
            break;
        }
        for task in &page {
            collected.push((task.changed_seq, task.task));
        }
        if page.len() < 2 {
            break;
        }
        after = page.last().map(|task| (task.changed_seq, task.task));
    }
    assert_eq!(
        collected.iter().map(|(_, task)| *task).collect::<Vec<_>>(),
        vec![d, c, y, b, x, a],
        "pages walk every terminal Task once in global (changed_seq DESC, task_id DESC) order"
    );
    assert!(
        collected.windows(2).all(|pair| pair[0] > pair[1]),
        "keyset pages stay strictly ordered across chunks"
    );

    let first_page = reader
        .terminal_tasks_page(groups.clone(), None, None, 3)
        .await
        .unwrap();
    assert_eq!(
        first_page.iter().map(|task| task.task).collect::<Vec<_>>(),
        vec![d, c, y],
        "the page limit selects the newest rows across chunks, not the first chunk"
    );

    let floor = collected
        .iter()
        .find(|(_, task)| *task == b)
        .map(|(changed_seq, _)| *changed_seq)
        .expect("the completed B task was collected");
    let floored = reader
        .terminal_tasks_page(groups.clone(), Some(floor), None, 3)
        .await
        .unwrap();
    assert_eq!(
        floored.iter().map(|task| task.task).collect::<Vec<_>>(),
        vec![d, c, y],
        "the floor applies to every chunk"
    );

    assert!(
        reader
            .terminal_tasks_page(Vec::new(), None, None, 10)
            .await
            .unwrap()
            .is_empty(),
        "an empty Group list reads no Task"
    );
}

async fn conversation_user_runs_and_run_input_messages<F: ContractFixture>() {
    let fixture = F::open().await;
    let alice = Id::new();
    let bob = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let root_msg = Id::new();
    let bob_reply = Id::new();
    let sibling_root = Id::new();
    let alice_steer = Id::new();
    let alice_answer = Id::new();
    let q_card_answered = Id::new();
    let q_card_skipped = Id::new();
    let q_answered = Id::new();
    let q_skipped = Id::new();
    let r_alice_failed = Id::new();
    let r_bob_cancelled = Id::new();
    let r_proc_event = Id::new();
    let r_sibling_thread = Id::new();
    let r_active = Id::new();
    let r_subagent = Id::new();
    let subagent = Id::new();
    let r_board_task = Id::new();
    let r_delivery = Id::new();
    let r_automation = Id::new();
    let r_quiet = Id::new();
    let a_board = Id::new();

    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "conv-user-runs:setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(alice),
                    json!({"display_name": "Alice", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(bob),
                    json!({"display_name": "Bob", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(alice),
                    json!({"computer": computer, "owner": alice, "kind": "hosted", "workspace": "/tmp/ws"}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(alice),
                    json!({"bot": bot, "owner": alice, "name": "Scout", "computer": computer, "chat": chat}),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(alice),
                    json!({"chat": chat, "owner": alice, "bot": bot}),
                ),
                EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(alice),
                    json!({"group": group, "name": "Team", "owner": alice}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(alice),
                    json!({"group": group, "member": {"kind": "user", "id": bob}, "added_by": alice}),
                ),
                EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(alice),
                    json!({"group": group, "member": {"kind": "bot", "id": bot}, "added_by": alice}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": root_msg, "chat": group, "text": "alice root"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(bob),
                    json!({"message": bob_reply, "chat": group, "reply_to": root_msg, "text": "bob reply"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": sibling_root, "chat": group, "text": "sibling thread"}),
                ),
            ],
        ))
        .await
        .unwrap();

    // 1. Alice's terminal Failed User Run with a recorded tool action, one
    //    answered Question, one skipped Question, and one steer Message.
    let a1 = Id::new();
    let failed_append = fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "conv-user-runs:alice-failed",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_alice_failed, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_alice_failed, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": a1,
                        "run": r_alice_failed,
                        "step": 1,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/plan.md"},
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": a1,
                        "run": r_alice_failed,
                        "step": 1,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "ok",
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": q_card_answered,
                        "chat": group,
                        "reply_to": root_msg,
                        "text": "Which mode?",
                        "run": r_alice_failed,
                        "card": {
                            "kind": "question",
                            "question": q_answered,
                            "input": {"text": "Which mode?"},
                        },
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": q_answered,
                        "message": q_card_answered,
                        "run": r_alice_failed,
                        "chat": group,
                        "bot": bot,
                        "acting": alice,
                        "step": 1,
                        "index": 0,
                        "call": "q-1",
                        "input": {"text": "Which mode?"},
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": alice_answer, "chat": group, "reply_to": root_msg, "text": "fast mode"}),
                ),
                EventDraft::new(
                    EventKind::QuestionDecided,
                    Author::User(alice),
                    json!({
                        "question": q_answered,
                        "run": r_alice_failed,
                        "user": alice,
                        "message": alice_answer,
                        "decision": {"kind": "answered", "text": "fast mode"},
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": q_card_skipped,
                        "chat": group,
                        "reply_to": root_msg,
                        "text": "Optional?",
                        "run": r_alice_failed,
                        "card": {
                            "kind": "question",
                            "question": q_skipped,
                            "input": {"text": "Optional?"},
                        },
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": q_skipped,
                        "message": q_card_skipped,
                        "run": r_alice_failed,
                        "chat": group,
                        "bot": bot,
                        "acting": alice,
                        "step": 2,
                        "index": 0,
                        "call": "q-2",
                        "input": {"text": "Optional?"},
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::QuestionDecided,
                    Author::User(alice),
                    json!({
                        "question": q_skipped,
                        "run": r_alice_failed,
                        "user": alice,
                        "message": null,
                        "decision": {"kind": "skipped"},
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(alice),
                    json!({"message": alice_steer, "chat": group, "reply_to": root_msg, "text": "also check logs"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(alice),
                    json!({"run": r_alice_failed, "message": alice_steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_alice_failed, "status": "failed", "reply": null, "usage": null, "error": "boom"}),
                )
                .acting(alice),
            ],
        ))
        .await
        .unwrap();
    let after_alice_failed_seq = failed_append.last_seq;

    // 2. Non-user ProcessEvent run, sibling-thread run, Subagent run, and Bob's
    //    newer Cancelled User run (with an action) plus an active run.
    let a2 = Id::new();
    let bob_steer = Id::new();
    let second_append = fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "conv-user-runs:bob-and-noise",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_proc_event, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg, "origin": "process_event"}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_proc_event, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_proc_event, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_sibling_thread, "chat": group, "bot": bot, "command": Id::new(), "message": sibling_root}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_sibling_thread, "chat": group, "bot": bot, "command": Id::new(), "message": sibling_root}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_sibling_thread, "status": "cancelled", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": r_subagent,
                        "chat": group,
                        "bot": bot,
                        "command": Id::new(),
                        "message": root_msg,
                        "origin": "subagent",
                        "subagent": subagent,
                        "subagent_title": "Helper",
                        "subagent_parent": r_alice_failed,
                        "input": "check",
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_subagent, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg, "subagent": subagent}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_subagent, "status": "cancelled", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_bob_cancelled, "chat": group, "bot": bot, "command": Id::new(), "message": bob_reply}),
                )
                .acting(bob),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_bob_cancelled, "chat": group, "bot": bot, "command": Id::new(), "message": bob_reply}),
                )
                .acting(bob),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": a2,
                        "run": r_bob_cancelled,
                        "step": 1,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/bob.md"},
                    }),
                )
                .acting(bob),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": a2,
                        "run": r_bob_cancelled,
                        "step": 1,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "ok",
                    }),
                )
                .acting(bob),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(bob),
                    json!({"message": bob_steer, "chat": group, "reply_to": root_msg, "text": "bob steer"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(bob),
                    json!({"run": r_bob_cancelled, "message": bob_steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_bob_cancelled, "status": "cancelled", "reply": null, "usage": null, "error": null}),
                )
                .acting(bob),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_active, "chat": group, "bot": bot, "command": Id::new(), "message": bob_reply}),
                )
                .acting(bob),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_active, "chat": group, "bot": bot, "command": Id::new(), "message": bob_reply}),
                )
                .acting(bob),
            ],
        ))
        .await
        .unwrap();
    let third_append = fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "conv-user-runs:handoff-origins",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_delivery, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg, "origin": "subagent_delivery"}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_delivery, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_delivery, "status": "succeeded", "reply": null, "usage": null, "error": null}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_board_task, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg, "origin": "board_task"}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_board_task, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "action": a_board,
                        "run": r_board_task,
                        "step": 1,
                        "tool": "read_file",
                        "arguments": {"path": "/ws/board.md"},
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "action": a_board,
                        "run": r_board_task,
                        "step": 1,
                        "tool": "read_file",
                        "status": "succeeded",
                        "output": "ok",
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({
                        "run": r_board_task,
                        "status": "failed",
                        "reply": null,
                        "usage": null,
                        "error": "the Space stopped before the run finished: step 35's shell action never returned and cannot be verified",
                        "error_code": "interrupted",
                    }),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_automation, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg, "origin": "automation"}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_automation, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_automation, "status": "failed", "reply": null, "usage": null, "error": "automation failed"}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({"run": r_quiet, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg, "quiet": true}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({"run": r_quiet, "chat": group, "bot": bot, "command": Id::new(), "message": root_msg}),
                )
                .acting(alice),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": r_quiet, "status": "failed", "reply": null, "usage": null, "error": "quiet failed"}),
                )
                .acting(alice),
            ],
        ))
        .await
        .unwrap();
    let max_seq = second_append.last_seq;
    let handoff_max_seq = third_append.last_seq;
    fixture.rebuild_projections().await;
    let reader = fixture.store.reader();

    // Shared Group Thread (`acting: None`) returns both Bob's and Alice's
    // terminal User runs (excluding ProcessEvent, Subagent, sibling Thread, and
    // active runs). Because the newest run is Cancelled (not Failed), NO
    // action rows are loaded for either run.
    let shared = reader
        .conversation_user_runs(ConversationUserRunsQuery {
            chat: group,
            bot,
            thread: Some(root_msg),
            acting: None,
            before_seq: max_seq,
            limit: 10,
            include_handoff_origins: false,
        })
        .await
        .unwrap();
    assert_eq!(
        shared.runs.iter().map(|s| s.run.id).collect::<Vec<_>>(),
        vec![r_bob_cancelled, r_alice_failed],
        "acting=None returns only terminal User runs in this Thread, newest first"
    );
    assert!(
        shared.runs.iter().all(|s| s.action_tools.is_empty()),
        "action_tools stay unloaded when newest run is not Failed"
    );

    // Scoped to Alice (`acting: Some(alice)`): newest run is `r_alice_failed`
    // (Failed), so ONLY snapshots[0] lazily loads action_tools.
    let alice_only = reader
        .conversation_user_runs(ConversationUserRunsQuery {
            chat: group,
            bot,
            thread: Some(root_msg),
            acting: Some(alice),
            before_seq: max_seq,
            limit: 10,
            include_handoff_origins: false,
        })
        .await
        .unwrap();
    assert_eq!(
        alice_only.runs.iter().map(|s| s.run.id).collect::<Vec<_>>(),
        vec![r_alice_failed]
    );
    assert_eq!(alice_only.runs[0].action_tools.len(), 1);
    assert_eq!(
        alice_only.runs[0].action_tools[0].path.as_deref(),
        Some("/ws/plan.md")
    );

    // `before_seq` strictly filters by `COALESCE(started_seq, seq) < before_seq`.
    let before_bob = reader
        .conversation_user_runs(ConversationUserRunsQuery {
            chat: group,
            bot,
            thread: Some(root_msg),
            acting: None,
            before_seq: after_alice_failed_seq,
            limit: 10,
            include_handoff_origins: false,
        })
        .await
        .unwrap();
    assert_eq!(
        before_bob.runs.iter().map(|s| s.run.id).collect::<Vec<_>>(),
        vec![r_alice_failed]
    );
    assert_eq!(before_bob.runs[0].action_tools.len(), 1);

    // `include_handoff_origins: true` widens the scan to same-Thread unattended
    // handoff origins (`board_task`, `process_event`, `subagent_delivery`) while
    // still excluding `quiet`, `subagent`, `automation`, sibling Threads, and
    // active Runs. The newest included Failed Run still loads its action_tools.
    let with_handoffs = reader
        .conversation_user_runs(ConversationUserRunsQuery {
            chat: group,
            bot,
            thread: Some(root_msg),
            acting: None,
            before_seq: handoff_max_seq,
            limit: 10,
            include_handoff_origins: true,
        })
        .await
        .unwrap();
    assert_eq!(
        with_handoffs
            .runs
            .iter()
            .map(|s| s.run.id)
            .collect::<Vec<_>>(),
        vec![
            r_board_task,
            r_delivery,
            r_bob_cancelled,
            r_proc_event,
            r_alice_failed,
        ],
        "handoff origins join the Thread history while quiet, automation, subagent, sibling-thread, and active runs stay out"
    );
    assert_eq!(with_handoffs.runs[0].action_tools.len(), 1);
    assert_eq!(
        with_handoffs.runs[0].action_tools[0].path.as_deref(),
        Some("/ws/board.md")
    );
    let trace_runs = reader
        .conversation_user_trace_runs(ConversationUserRunsQuery {
            chat: group,
            bot,
            thread: Some(root_msg),
            acting: None,
            before_seq: handoff_max_seq,
            limit: 10,
            include_handoff_origins: true,
        })
        .await
        .unwrap();
    assert_eq!(
        trace_runs.runs.iter().map(|s| s.run.id).collect::<Vec<_>>(),
        with_handoffs
            .runs
            .iter()
            .map(|s| s.run.id)
            .collect::<Vec<_>>(),
        "the trace reader returns the same Runs"
    );
    assert!(
        trace_runs.runs.iter().all(|s| s.action_tools.is_empty()),
        "the trace reader skips the failed-Run handoff action summaries"
    );

    // `RunInputMessages` returns both answered Question messages and steered
    // messages across multiple Runs in one read, ignoring skipped Questions and
    // steers outside `(min_seq, max_seq]`.
    let inputs = reader
        .run_input_messages(vec![r_alice_failed, r_bob_cancelled], Seq::ZERO, max_seq)
        .await
        .unwrap();
    assert_eq!(
        inputs.get(&r_alice_failed).cloned().unwrap_or_default(),
        vec![alice_answer, alice_steer],
        "answered Question and steer are returned; skipped Question is ignored"
    );
    assert_eq!(
        inputs.get(&r_bob_cancelled).cloned().unwrap_or_default(),
        vec![bob_steer]
    );

    // Narrowing `max_seq` to `after_alice_failed_seq` excludes Bob's later steer.
    let narrowed = reader
        .run_input_messages(
            vec![r_alice_failed, r_bob_cancelled],
            Seq::ZERO,
            after_alice_failed_seq,
        )
        .await
        .unwrap();
    assert_eq!(
        narrowed.get(&r_alice_failed).cloned().unwrap_or_default(),
        vec![alice_answer, alice_steer]
    );
    assert!(
        !narrowed.contains_key(&r_bob_cancelled),
        "steers past max_seq must not be returned"
    );
    assert!(
        reader
            .run_input_messages(Vec::new(), Seq::ZERO, max_seq)
            .await
            .unwrap()
            .is_empty()
    );
}

/// The canonical tables hydrated at `last_seq` must reproduce the live Hot
/// `State` after planned writes, without replaying `events`.
async fn run_traces_batch_bounds_each_partition_and_keeps_order<F: ContractFixture>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let first_message = Id::new();
    let second_message = Id::new();
    let first_run = Id::new();
    let second_run = Id::new();
    let mut drafts = vec![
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
            json!({"message": first_message, "chat": chat, "text": "first"}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": second_message, "chat": chat, "text": "second"}),
        ),
    ];
    for (run, message, tool) in [
        (first_run, first_message, "read_file"),
        (second_run, second_message, "shell"),
    ] {
        drafts.push(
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
        );
        drafts.push(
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
        );
        for step in 1..=4u32 {
            let action = Id::new();
            drafts.push(
                EventDraft::new(
                    EventKind::ActionStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": step,
                        "action": action,
                        "tool": tool,
                        "arguments": {"path": format!("/ws/{step}.txt")},
                    }),
                )
                .acting(owner),
            );
            drafts.push(
                EventDraft::new(
                    EventKind::ActionFinished,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "step": step,
                        "action": action,
                        "tool": tool,
                        "status": "succeeded",
                        "output": format!("output-{step}"),
                    }),
                )
                .acting(owner),
            );
        }
        drafts.push(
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
        );
    }
    fixture
        .store
        .append(AppendRequest::new(Id::new(), "run-traces:setup", drafts))
        .await
        .unwrap();
    fixture.rebuild_projections().await;

    let reader = fixture.store.reader();
    assert!(
        reader.run_traces(&[], 2).await.unwrap().runs.is_empty(),
        "an empty Run slice reads nothing"
    );
    let traces = reader
        .run_traces(&[first_run, Id::new(), second_run], 2)
        .await
        .unwrap();
    assert_eq!(traces.runs.len(), 2, "unknown Run ids are ignored");
    for (run, tool) in [(first_run, "read_file"), (second_run, "shell")] {
        let trace = traces
            .runs
            .iter()
            .find(|snapshot| snapshot.run.id == run)
            .expect("the Run trace");
        assert_eq!(
            trace
                .run
                .actions
                .iter()
                .map(|action| action.step)
                .collect::<Vec<_>>(),
            vec![3, 4],
            "each Run keeps only its newest action_limit actions in ascending order"
        );
        assert!(
            trace.run.actions.iter().all(|action| action.tool == tool),
            "the partition keeps each Run's actions separate"
        );
        assert!(
            trace.run.steps.is_empty() && trace.run.plan.is_empty(),
            "the batch trace read returns the Run summary columns"
        );
    }
}

async fn hydrate_matches_live_state_after_writes<F: ContractFixture>() {
    let fixture = F::open().await;
    let projected = crate::store::ProjectedStore::open_with_clock(
        fixture.store.backend(),
        std::sync::Arc::new(crate::store::SystemClock),
    )
    .await
    .unwrap();
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let message = Id::new();
    let task = Id::new();
    projected
        .append(AppendRequest::new(
            Id::new(),
            "hydrate-parity".to_owned(),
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
                        "kind": "local",
                        "workspace": "/tmp/hydrate",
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
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Hydrate"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": group, "text": "hydrate"}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": task,
                        "group": group,
                        "root_message": message,
                        "owner": owner,
                        "state": "ready",
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    let metadata = fixture.store.projection_metadata().await.unwrap();
    let hydrated = neha_record::entities::hydrate_hot_state(
        metadata
            .hot_projections
            .as_ref()
            .expect("the open metadata loads canonical Hot rows"),
    )
    .unwrap();
    let live = projected.shared_state().read().unwrap().clone();
    neha_record::entities::verify_hot_state_parity(&hydrated, &live).unwrap();
    drop(projected);
}

/// `in_progress_tasks_for_groups` filters strictly to `claimed` and `in_progress`
/// Tasks in SQL across every `TaskState` and respects the requested Group set.
async fn in_progress_tasks_for_groups_filters_strictly_to_claimed_and_in_progress<
    F: ContractFixture,
>() {
    let fixture = F::open().await;
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let group = Id::new();
    let other_group = Id::new();

    let draft_task = Id::new();
    let waiting_task = Id::new();
    let ready_task = Id::new();
    let claimed_task = Id::new();
    let in_progress_task = Id::new();
    let blocked_task = Id::new();
    let completed_task = Id::new();
    let failed_task = Id::new();
    let canceled_task = Id::new();
    let other_in_progress_task = Id::new();

    let mut drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({"computer": computer, "owner": owner, "kind": "local", "workspace": "/tmp/ws"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(owner),
            json!({"bot": bot, "owner": owner, "name": "Dev", "computer": computer, "chat": Id::new()}),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": group, "owner": owner, "name": "Group A"}),
        ),
        EventDraft::new(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
        ),
        EventDraft::new(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": other_group, "owner": owner, "name": "Group B"}),
        ),
    ];

    let claimed_run = Id::new();
    let mut add_task =
        |grp: Id, task_id: Id, initial: &str, transition: Option<serde_json::Value>| {
            let root = Id::new();
            drafts.push(EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({"message": root, "chat": grp, "text": format!("task {initial}")}),
            ));
            drafts.push(
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(owner),
                    json!({
                        "task": task_id,
                        "group": grp,
                        "root_message": root,
                        "owner": owner,
                        "assignee": bot,
                        "tags": [],
                        "needs": [],
                        "state": initial,
                    }),
                )
                .at_version(2),
            );
            if let Some(transition_data) = transition {
                if transition_data
                    .get("run")
                    .and_then(|v| v.as_str())
                    .is_some()
                {
                    drafts.push(
                        EventDraft::new(
                            EventKind::RunQueued,
                            Author::Bot(bot),
                            json!({
                                "run": claimed_run,
                                "chat": grp,
                                "bot": bot,
                                "command": Id::new(),
                                "message": root,
                            }),
                        )
                        .acting(owner),
                    );
                }
                drafts.push(EventDraft::new(
                    EventKind::TaskStateChanged,
                    Author::User(owner),
                    transition_data,
                ));
            }
        };

    add_task(group, draft_task, "draft", None);
    add_task(group, waiting_task, "waiting", None);
    add_task(group, ready_task, "ready", None);
    add_task(
        group,
        claimed_task,
        "ready",
        Some(json!({
            "task": claimed_task,
            "state": "claimed",
            "run": claimed_run,
            "bot": bot,
            "by": owner,
        })),
    );
    add_task(group, in_progress_task, "in_progress", None);
    add_task(
        group,
        blocked_task,
        "in_progress",
        Some(json!({
            "task": blocked_task,
            "state": "blocked",
            "reason": "waiting on approval",
            "by": owner,
        })),
    );
    add_task(
        group,
        completed_task,
        "in_progress",
        Some(json!({"task": completed_task, "state": "completed", "by": owner})),
    );
    add_task(
        group,
        failed_task,
        "in_progress",
        Some(json!({"task": failed_task, "state": "failed", "by": owner})),
    );
    add_task(
        group,
        canceled_task,
        "in_progress",
        Some(json!({"task": canceled_task, "state": "canceled", "by": owner})),
    );
    add_task(other_group, other_in_progress_task, "in_progress", None);

    fixture
        .store
        .append(AppendRequest::new(
            Id::new(),
            "in-progress-tasks-filter",
            drafts,
        ))
        .await
        .unwrap();
    fixture.rebuild_projections().await;

    let reader = fixture.store.reader();
    assert!(
        reader
            .in_progress_tasks_for_groups(&[])
            .await
            .unwrap()
            .is_empty()
    );

    let active_in_group: BTreeSet<Id> = reader
        .in_progress_tasks_for_groups(&[group])
        .await
        .unwrap()
        .into_iter()
        .map(|task| task.task)
        .collect();
    assert_eq!(
        active_in_group,
        BTreeSet::from([claimed_task, in_progress_task]),
        "only claimed and in_progress tasks in the requested group should match"
    );

    let active_both: BTreeSet<Id> = reader
        .in_progress_tasks_for_groups(&[group, other_group])
        .await
        .unwrap()
        .into_iter()
        .map(|task| task.task)
        .collect();
    assert_eq!(
        active_both,
        BTreeSet::from([claimed_task, in_progress_task, other_in_progress_task])
    );
}

async fn deferred_wakes_round_trip_claim_cancel_and_cascade_deletes<F: ContractFixture>() {
    let fixture = F::open().await;
    let wakes = &fixture.store;

    let bot_a = Id::new();
    let bot_b = Id::new();
    let chat_1 = Id::new();
    let chat_2 = Id::new();
    let thread_1 = Id::new();
    let user_a = Id::new();
    let user_b = Id::new();
    let run_1 = Id::new();
    let run_2 = Id::new();
    let msg_1 = Id::new();
    let automation_id = Id::new();

    let t0 = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let due_1 = Timestamp::from_microseconds(1_700_000_060_000_000).unwrap();
    let due_2 = Timestamp::from_microseconds(1_700_000_120_000_000).unwrap();
    let due_3 = Timestamp::from_microseconds(1_700_000_180_000_000).unwrap();

    // Upsert with non-zero INT4 flags and consecutive_wakes, plus automation origin.
    let first = DeferredWakeRow {
        bot_id: bot_a,
        chat_id: chat_1,
        thread_id: Some(thread_1),
        acting_user_id: user_a,
        origin_run_id: run_1,
        origin_message_id: msg_1,
        origin_automation_id: Some(automation_id),
        origin_attended: true,
        externally_tainted: true,
        reason: "check CI status".to_owned(),
        due_at: Some(due_1),
        consecutive_wakes: 2,
        status: DeferredWakeStatus::Pending,
        created_at: t0,
        updated_at: t0,
    };
    wakes.upsert_deferred_wake(first.clone()).await.unwrap();

    // Decode every INT4 and BIGINT field cleanly on both SQLite and PostgreSQL.
    assert_eq!(
        wakes
            .deferred_wake(bot_a, chat_1, Some(thread_1))
            .await
            .unwrap(),
        Some(first.clone())
    );
    assert!(
        wakes
            .has_pending_deferred_wake_for_automation(automation_id)
            .await
            .unwrap()
    );
    assert!(
        !wakes
            .has_pending_deferred_wake_for_automation(Id::new())
            .await
            .unwrap()
    );

    // Second wake in the same chat (no thread) and third in another chat.
    let second = DeferredWakeRow {
        bot_id: bot_b,
        chat_id: chat_1,
        thread_id: None,
        acting_user_id: user_a,
        origin_run_id: run_2,
        origin_message_id: msg_1,
        origin_automation_id: None,
        origin_attended: false,
        externally_tainted: false,
        reason: "follow up".to_owned(),
        due_at: Some(due_2),
        consecutive_wakes: 0,
        status: DeferredWakeStatus::Pending,
        created_at: t0,
        updated_at: t0,
    };
    let third = DeferredWakeRow {
        bot_id: bot_a,
        chat_id: chat_2,
        thread_id: None,
        acting_user_id: user_b,
        origin_run_id: run_2,
        origin_message_id: msg_1,
        origin_automation_id: None,
        origin_attended: true,
        externally_tainted: false,
        reason: "other chat".to_owned(),
        due_at: Some(due_3),
        consecutive_wakes: 1,
        status: DeferredWakeStatus::Pending,
        created_at: t0,
        updated_at: t0,
    };
    wakes.upsert_deferred_wake(second.clone()).await.unwrap();
    wakes.upsert_deferred_wake(third.clone()).await.unwrap();

    assert_eq!(
        wakes
            .pending_deferred_wakes_for_scope(chat_1, Some(thread_1))
            .await
            .unwrap(),
        vec![first.clone()]
    );
    assert_eq!(
        wakes.pending_deferred_wakes_for_chat(chat_1).await.unwrap(),
        vec![first.clone(), second.clone()]
    );
    assert_eq!(
        wakes.earliest_deferred_wake_due_at().await.unwrap(),
        Some(due_1)
    );
    assert_eq!(
        wakes.earliest_deferred_wake_due_after(due_1).await.unwrap(),
        Some(due_2)
    );
    assert_eq!(
        wakes.due_deferred_wakes(due_1).await.unwrap(),
        vec![first.clone()]
    );

    // Claiming transitions to Fired, clears due_at, and increments consecutive_wakes.
    let claimed = wakes
        .claim_due_deferred_wake(bot_a, chat_1, Some(thread_1), due_1, due_1)
        .await
        .unwrap()
        .expect("due wake must be claimed");
    assert_eq!(claimed.status, DeferredWakeStatus::Fired);
    assert_eq!(claimed.due_at, None);
    assert_eq!(claimed.consecutive_wakes, 3);
    assert!(claimed.origin_attended);
    assert!(claimed.externally_tainted);
    assert!(
        !wakes
            .has_pending_deferred_wake_for_automation(automation_id)
            .await
            .unwrap()
    );

    // Cancelling deletes consecutive_wakes == 0 rows and marks > 0 rows Cancelled.
    assert_eq!(
        wakes
            .cancel_pending_deferred_wakes(chat_1, None, None, None, due_2)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        wakes.deferred_wake(bot_b, chat_1, None).await.unwrap(),
        None
    );

    assert_eq!(
        wakes
            .cancel_pending_deferred_wakes(chat_2, None, None, None, due_2)
            .await
            .unwrap(),
        1
    );
    let cancelled = wakes
        .deferred_wake(bot_a, chat_2, None)
        .await
        .unwrap()
        .expect("non-zero consecutive_wakes row stays Cancelled");
    assert_eq!(cancelled.status, DeferredWakeStatus::Cancelled);
    assert_eq!(cancelled.due_at, None);
    assert_eq!(cancelled.consecutive_wakes, 1);

    // Scope reset and cascade deletes clear remaining rows cleanly.
    assert_eq!(
        wakes
            .reset_deferred_wakes_for_scope(chat_1, Some(thread_1))
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        wakes.delete_deferred_wakes_for_user(user_b).await.unwrap(),
        1
    );
    assert_eq!(wakes.earliest_deferred_wake_due_at().await.unwrap(), None);
}

async fn follower_cursors_round_trip_forward_only_and_isolate_spaces<F: ContractFixture>() {
    let (first, second) = F::open_pair().await;
    let push = first.store.follower_cursor("push").await.unwrap();
    assert_eq!(push, None);
    assert_eq!(
        first
            .store
            .follower_cursor("channel_outbound")
            .await
            .unwrap(),
        None
    );

    first
        .store
        .set_follower_cursor("push", Seq::from_i64(7).unwrap())
        .await
        .unwrap();
    assert_eq!(
        first.store.follower_cursor("push").await.unwrap(),
        Some(Seq::from_i64(7).unwrap())
    );
    assert_eq!(
        first
            .store
            .follower_cursor("channel_outbound")
            .await
            .unwrap(),
        None,
        "followers keep independent cursors"
    );
    first
        .store
        .set_follower_cursor("channel_outbound", Seq::from_i64(3).unwrap())
        .await
        .unwrap();
    assert_eq!(
        first
            .store
            .follower_cursor("channel_outbound")
            .await
            .unwrap(),
        Some(Seq::from_i64(3).unwrap())
    );

    // A stale writer can never move the persisted cursor backwards.
    first
        .store
        .set_follower_cursor("push", Seq::from_i64(2).unwrap())
        .await
        .unwrap();
    assert_eq!(
        first.store.follower_cursor("push").await.unwrap(),
        Some(Seq::from_i64(7).unwrap())
    );
    first
        .store
        .set_follower_cursor("push", Seq::from_i64(9).unwrap())
        .await
        .unwrap();
    assert_eq!(
        first.store.follower_cursor("push").await.unwrap(),
        Some(Seq::from_i64(9).unwrap())
    );
    // Multi-digit cursors compare numerically, not as text.
    first
        .store
        .set_follower_cursor("push", Seq::from_i64(10).unwrap())
        .await
        .unwrap();
    assert_eq!(
        first.store.follower_cursor("push").await.unwrap(),
        Some(Seq::from_i64(10).unwrap())
    );
    first
        .store
        .set_follower_cursor("push", Seq::from_i64(9).unwrap())
        .await
        .unwrap();
    assert_eq!(
        first.store.follower_cursor("push").await.unwrap(),
        Some(Seq::from_i64(10).unwrap()),
        "a stale multi-digit writer cannot rewind 10 to 9"
    );

    // Another Space never reads this Space's follower cursor.
    assert_eq!(second.store.follower_cursor("push").await.unwrap(), None);
}

async fn channel_inbound_receipts_prune_after_ttl<F: ContractFixture>() {
    let (fixture, other) = F::open_pair().await;
    let conn = channel_connection(Id::new(), "weixin");
    fixture
        .store
        .save_channel_connection(conn.clone())
        .await
        .unwrap();
    let other_conn = channel_connection(Id::new(), "weixin");
    other
        .store
        .save_channel_connection(other_conn.clone())
        .await
        .unwrap();
    let now = Timestamp::from_microseconds(10_000_000_000_000).unwrap();
    let day_us = 86_400_000_000_i64;
    let old = now.as_microseconds() - 8 * day_us;
    let fresh = now.as_microseconds() - 6 * day_us;
    fixture
        .store
        .mark_channel_inbound(conn.id, "old".to_owned(), "routed".to_owned(), old)
        .await
        .unwrap();
    fixture
        .store
        .mark_channel_inbound(conn.id, "fresh".to_owned(), "routed".to_owned(), fresh)
        .await
        .unwrap();
    other
        .store
        .mark_channel_inbound(other_conn.id, "old".to_owned(), "routed".to_owned(), old)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .prune_expired_channel_inbound(0, now)
            .await
            .unwrap(),
        0,
        "zero TTL disables pruning"
    );
    assert!(
        fixture
            .store
            .channel_inbound_seen(conn.id, "old".to_owned())
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .prune_expired_channel_inbound(7, now)
            .await
            .unwrap(),
        1
    );
    assert!(
        !fixture
            .store
            .channel_inbound_seen(conn.id, "old".to_owned())
            .await
            .unwrap()
    );
    assert!(
        fixture
            .store
            .channel_inbound_seen(conn.id, "fresh".to_owned())
            .await
            .unwrap()
    );
    assert!(
        other
            .store
            .channel_inbound_seen(other_conn.id, "old".to_owned())
            .await
            .unwrap(),
        "another Space's receipts are untouched"
    );
}

async fn deferred_wake_claim_commits_with_run_queued_atomically<F: ContractFixture>() {
    let fixture = F::open().await;
    let bot = Id::new();
    let chat = Id::new();
    let user = Id::new();
    let origin_run = Id::new();
    let origin_message = Id::new();
    let due = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    let now = Timestamp::from_microseconds(1_700_000_060_000_000).unwrap();
    fixture
        .store
        .upsert_deferred_wake(DeferredWakeRow {
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            acting_user_id: user,
            origin_run_id: origin_run,
            origin_message_id: origin_message,
            origin_automation_id: None,
            origin_attended: true,
            externally_tainted: false,
            reason: "check later".to_owned(),
            due_at: Some(due),
            consecutive_wakes: 0,
            status: DeferredWakeStatus::Pending,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let queued = |run: Id, command: Id| {
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command,
                "message": origin_message,
            }),
        )
        .acting(user)
    };
    let claim = crate::store::DeferredWakeClaim {
        bot,
        chat,
        thread: None,
        expected_due_at: due,
        now,
    };
    let before = fixture.store.last_seq().await.unwrap();
    let command = Id::new();
    fixture
        .store
        .refuse_next_append_before_commit_for_test("wake:atomic");
    let refused = fixture
        .store
        .append(
            AppendRequest::new(command, "wake:atomic", vec![queued(Id::new(), command)])
                .with_deferred_wake_claim(claim.clone()),
        )
        .await;
    assert!(matches!(
        refused,
        Err(StoreError::Corrupt(_) | StoreError::Database(_))
    ));
    assert_eq!(fixture.store.last_seq().await.unwrap(), before);
    let still_pending = fixture
        .store
        .deferred_wake(bot, chat, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(still_pending.status, DeferredWakeStatus::Pending);
    assert_eq!(still_pending.due_at, Some(due));
    assert_eq!(still_pending.consecutive_wakes, 0);

    // The same transaction commits both the claim and the RunQueued event.
    fixture
        .store
        .append(
            AppendRequest::new(command, "wake:atomic", vec![queued(Id::new(), command)])
                .with_deferred_wake_claim(claim.clone()),
        )
        .await
        .unwrap();
    let fired = fixture
        .store
        .deferred_wake(bot, chat, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fired.status, DeferredWakeStatus::Fired);
    assert_eq!(fired.due_at, None);
    assert_eq!(fired.consecutive_wakes, 1);

    // A second claim after the wake fired fails and writes no event.
    let after = fixture.store.last_seq().await.unwrap();
    let duplicate = fixture
        .store
        .append(
            AppendRequest::new(
                Id::new(),
                "wake:duplicate",
                vec![queued(Id::new(), Id::new())],
            )
            .with_deferred_wake_claim(claim),
        )
        .await;
    assert!(matches!(
        duplicate,
        Err(StoreError::DeferredWakeUnavailable)
    ));
    assert_eq!(fixture.store.last_seq().await.unwrap(), after);
}

macro_rules! contract_tests {
    ($module:ident, $fixture:ty) => {
        mod $module {
            use super::*;

            fn skip_reason() -> Option<&'static str> {
                <$fixture as ContractFixture>::skip_reason()
            }

            macro_rules! contract_case {
                ($name:ident) => {
                    #[tokio::test]
                    async fn $name() {
                        if let Some(reason) = skip_reason() {
                            eprintln!("skipping PostgreSQL contract: {reason}");
                            return;
                        }
                        super::$name::<$fixture>().await;
                    }
                };
            }

            contract_case!(command_idempotency_and_fingerprint_conflicts);

            contract_case!(total_file_bytes_deduplicates_and_isolates_spaces);

            contract_case!(claimed_commands_settle_once);
            contract_case!(restart_recovery_boot_count_dedupes_boots_and_window);
            contract_case!(thread_has_newer_succeeded_run_matches_thread_rules);
            contract_case!(command_receipts_keep_their_actor_across_confirmations);

            contract_case!(sequence_allocation_is_monotonic_and_unique);

            contract_case!(vault_and_event_changes_roll_back_together);

            contract_case!(reasoning_and_metadata_commit_with_the_reply);

            contract_case!(oversized_reasoning_rows_are_not_returned);

            contract_case!(reasoning_and_metadata_roll_back_with_the_append);

            contract_case!(reasoning_and_metadata_survive_finish_and_rebuild);

            contract_case!(secrets_for_batches_duplicates_chunks_and_isolates_spaces);

            contract_case!(secret_writes_commit_skip_replay_and_roll_back_atomically);

            contract_case!(append_quota_policy_write_commits_skips_replay_and_rolls_back);

            contract_case!(command_quota_writes_commit_replay_conflict_and_roll_back);

            contract_case!(master_key_first_write_converges);

            contract_case!(push_subscription_replacement_is_atomic);

            contract_case!(channel_connections_round_trip_and_unique_user);

            contract_case!(channel_connection_upsert_replaces_every_field);

            contract_case!(channel_reconnect_retires_the_previous_row_and_its_auxiliary_rows);

            contract_case!(channel_settings_update_target_and_mode_together);

            contract_case!(channel_terminal_run_origin_can_be_removed);

            contract_case!(channel_run_origin_is_idempotent_and_deleted_with_connection);

            contract_case!(channel_connection_claim_respects_lease);

            contract_case!(channel_poll_release_requires_the_owner_and_generation);

            contract_case!(channel_narrow_updates_respect_generation_and_track_inbound);

            contract_case!(channel_inbound_stale_inflight_can_be_reclaimed);

            contract_case!(delete_channel_connections_for_user_removes_rows);
            contract_case!(channel_status_updates_enforce_allowed_transitions);
            contract_case!(channel_delivered_cards_missed_notices_and_user_locales_round_trip);

            contract_case!(background_processes_round_trip_and_cascade_deletes);
            contract_case!(background_processes_list_window_bounds_and_scopes);

            contract_case!(background_conversation_round_trips_and_stitches_one_domain);

            contract_case!(workspace_archive_ledger_round_trips_and_gates_transitions);

            contract_case!(workspace_archive_restore_failure_is_one_cas);

            contract_case!(workspace_archive_activity_preserves_unassigned_since);

            contract_case!(history_search_holds_every_word_author_time_and_cursor);

            contract_case!(history_window_reads_around_after_before_and_the_cutoff);

            contract_case!(history_search_matches_a_file_name_on_its_carrier);

            contract_case!(history_and_file_search_resolve_every_attachment);

            contract_case!(history_thread_activity_stops_at_the_cutoff);

            contract_case!(unsynced_deployment_spend_tracks_only_unsynced_deployment_rows);

            contract_case!(billing_ledger_aggregates_and_quota_configuration);

            contract_case!(bot_usage_cost_totals_follow_recorded_ledger);

            contract_case!(compute_ledger_merges_monthly_and_unsynced_spend);

            contract_case!(process_event_history_snapshot_excludes_later_user_messages);
            contract_case!(projection_reads_serve_the_recorded_corpus);

            contract_case!(hydrate_matches_live_state_after_writes);

            contract_case!(projection_reads_serve_every_file_of_a_message);

            contract_case!(page_public_links_follow_their_events_and_their_page);

            contract_case!(bot_template_links_follow_their_events_and_their_bot);

            contract_case!(bot_deletion_keeps_read_only_page_archives);

            contract_case!(library_pins_round_trip_cap_and_scope_isolation);
            contract_case!(digest_watermarks_round_trip_forward_only_and_user_removal);
            contract_case!(
                read_watermarks_round_trip_baseline_forward_only_manual_unread_and_user_removal
            );
            contract_case!(read_watermarks_cap_ordinary_threads_and_cascade_permanent_deletes);
            contract_case!(
                read_state_batched_queries_signals_past_200_participated_threads_and_threads_by_ids
            );
            contract_case!(p2p_peers_round_trip_revocation_scope_and_restore);
            contract_case!(approval_exceptions_follow_events_and_user_removal);
            contract_case!(labs_overrides_follow_events_and_user_removal);

            contract_case!(search_pages_matches_titles_case_insensitively);

            contract_case!(search_messages_and_files_respect_escapes_and_filters);

            contract_case!(runs_subagents_tasks_notifications_and_baseline);

            contract_case!(finished_run_and_questions_move_cold_and_keep_canonical_rows);
            contract_case!(finished_run_preserves_decided_question_answer_app_context);

            contract_case!(terminal_run_finished_at_survives_event_pruning);

            contract_case!(int4_projections_cold_read_metadata_and_aux_parity);

            contract_case!(page_windows_walk_every_page_once);

            contract_case!(memories_and_vault_uses_read_every_row_past_one_batch);
            contract_case!(
                user_removed_memories_isolates_scope_ignores_bot_forgets_and_clears_on_readd
            );
            contract_case!(
                user_removed_memories_survives_deep_history_cross_bot_deletions_and_readd_redelete
            );
            contract_case!(
                backfill_memory_tombstones_excludes_solo_group_and_board_deleted_by_user_removed
            );

            contract_case!(threads_and_vault_requests_read_every_row_past_one_batch);
            contract_case!(threads_for_group_page_walks_the_activity_cursor);

            contract_case!(vault_cold_read_never_returns_an_active_run_as_terminal);

            contract_case!(usage_summary_sql_aggregates_match_row_aggregation);

            contract_case!(bounded_question_and_vault_lists_keep_pending_cards);

            contract_case!(tasks_by_assignee_and_outcome_pages_walk_keyset_batches);

            contract_case!(outcome_pages_chunk_groups_past_the_sqlite_in_chunk_bound);

            contract_case!(conversation_user_runs_and_run_input_messages);
            contract_case!(run_traces_batch_bounds_each_partition_and_keeps_order);

            contract_case!(
                in_progress_tasks_for_groups_filters_strictly_to_claimed_and_in_progress
            );

            contract_case!(deferred_wakes_round_trip_claim_cancel_and_cascade_deletes);

            contract_case!(follower_cursors_round_trip_forward_only_and_isolate_spaces);
            contract_case!(channel_inbound_receipts_prune_after_ttl);
            contract_case!(deferred_wake_claim_commits_with_run_queued_atomically);
        }
    };
}

contract_tests!(sqlite, sqlite_fixture::SqliteFixture);
#[cfg(feature = "postgres")]
contract_tests!(postgres, postgres_fixture::PostgresFixture);
