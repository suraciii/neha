//! The schema 77 event facts read the same after `prune_events` advances
//! `floor_seq` past their events, after a pruned Space is opened again, and
//! after a transfer export/import strips the `events` table: a terminal Run's
//! Schedule lineage, enqueue time, locale, and end time; an Automation's prompt
//! author; a cold Subagent's Schedule lineage at delivery; a stopped Run's
//! steering Messages; and a User's removed Memory texts.
//!
//! `trust_core.rs` covers the Task origin facts (`external_taint`,
//! `origin_message`) the same way.

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;

use neha::id::Id;
use neha::memory::MemoryScope;
use neha::record::{Author, Event, EventDraft, EventKind, RunOrigin};
use neha::role::Role;
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_record::state::RunView;
use neha_record::store::RecordBackend as _;
use serde_json::json;

use crate::commands::fixtures::TestSpace;
use crate::commands::tests::test_support::primary_bot_fixture;

/// Opens a fixture Space on `root`. The caller keeps `root` alive, so the
/// Space can be opened again after the fixture is dropped.
async fn open_at(root: &Path) -> TestSpace {
    let home = crate::home::Home::open(root).expect("the home opens");
    TestSpace::builder()
        .open_home(home, tempfile::tempdir().unwrap())
        .await
}

/// Opens a Space whose Owner is a real account, as a transfer archive needs,
/// and returns it with that Owner's identifier.
async fn source_space(root: &Path) -> (TestSpace, Id) {
    let space = open_at(root).await;
    let owner = space
        .plane
        .identity
        .create_delegated_account(
            crate::seam::DELEGATED_ISSUER,
            "source-owner",
            "Ada",
            Role::Owner,
        )
        .await
        .expect("the source Space Owner account")
        .id;
    (space, owner)
}

/// Exports `space` into an in-memory archive.
async fn export_archive(space: &TestSpace) -> Vec<u8> {
    let export_dir = tempfile::tempdir().unwrap();
    let archive_path = export_dir.path().join("export.tar.gz");
    let meta = crate::transfer::SpaceExportMeta {
        space_id: space
            .plane
            .store
            .space_scope()
            .parse()
            .expect("the source Space identifier"),
        name: "Source".to_owned(),
        address: String::new(),
        schema_version: neha::schema::SCHEMA_VERSION,
        host_schema_version: crate::server::SPACE_EXPORT_HOST_SCHEMA_VERSION,
    };
    crate::transfer::export_sqlite_snapshot(
        &space.home.db_path(),
        &space.home.blobs_dir(),
        &meta,
        &archive_path,
    )
    .await
    .expect("the Space exports");
    std::fs::read(&archive_path).unwrap()
}

/// Imports `archive` into a fresh home and opens the imported Space.
async fn open_imported(archive: &[u8]) -> TestSpace {
    let holder = tempfile::tempdir().unwrap();
    let imported_home = holder.path().join("imported");
    crate::transfer::import_sqlite_archive(
        &imported_home,
        archive,
        Id::new(),
        "neha-host:imported-owner",
        "Imported",
    )
    .await
    .expect("the Space imports");
    let home = crate::home::Home::open(imported_home).unwrap();
    TestSpace::builder().open_home(home, holder).await
}

/// Exports `space`, imports the archive into a fresh home, and opens the
/// imported Space.
///
/// The import's debug-build async chain is deep. Boxing it keeps a test body
/// that also holds other fixtures within the 2 MiB stack a test thread gets
/// by default (`just test` grants 8 MiB for the same reason).
fn transfer(space: &TestSpace) -> Pin<Box<impl Future<Output = TestSpace> + '_>> {
    Box::pin(async move {
        let archive = export_archive(space).await;
        open_imported(&archive).await
    })
}

/// Prunes the whole recorded history and proves `floor_seq` moved past
/// `through`, so every event up to it is gone.
async fn prune_history_through(space: &TestSpace, through: Seq) {
    let future_now = Timestamp::from_microseconds(
        Timestamp::now()
            .as_microseconds()
            .saturating_add(10 * 86_400_000_000),
    )
    .unwrap();
    let report = space
        .plane
        .store
        .prune_events(1, 0, future_now)
        .await
        .expect("history prunes");
    assert!(
        report.floor_seq.as_i64() >= through.as_i64(),
        "floor_seq {:?} must cover the fact events through {:?}",
        report.floor_seq,
        through
    );
}

/// The facts one terminal Run carries, read the way production reads them.
#[derive(Debug, PartialEq)]
struct RunFacts {
    origin_automation: Option<Id>,
    queued_at: Option<Timestamp>,
    locale: Option<String>,
    finished_at: Option<Timestamp>,
    last_run_locale: Option<String>,
    queued_lineage: Option<Id>,
    prompt_author: Option<Id>,
}

async fn run_facts(
    space: &TestSpace,
    run: Id,
    chat: Id,
    acting: Id,
    queued_seq: Seq,
    work: Id,
) -> RunFacts {
    let reader = space.plane.store.reader();
    let view = reader
        .run_by_id(run)
        .await
        .unwrap()
        .expect("the terminal Run row");
    let prompt_author = {
        let state = space.plane.state.read().expect("the Space state");
        state
            .automation
            .get(&work)
            .and_then(|work| work.prompt_author)
    };
    RunFacts {
        origin_automation: view.origin_automation,
        queued_at: view.queued_at,
        locale: view.locale,
        finished_at: view.finished_at,
        last_run_locale: reader.last_run_locale(chat, acting).await.unwrap(),
        queued_lineage: reader.run_origin_automation(run, queued_seq).await.unwrap(),
        prompt_author,
    }
}

fn automation_added(work: Id, bot: Id, conversation: Id, owner: Id) -> EventDraft {
    EventDraft::new(
        EventKind::AutomationAdded,
        Author::Bot(bot),
        json!({
            "work": work,
            "bot": bot,
            "conversation": conversation,
            "creator": owner,
            "name": "Daily",
            "trigger": {"kind": "schedule", "every_seconds": 300},
            "prompt": "run the check",
            "time_zone": "UTC",
        }),
    )
    .acting(owner)
}

fn run_queued_event(events: &[Event], run: Id) -> &Event {
    events
        .iter()
        .find(|event| event.kind == EventKind::RunQueued && event.data["run"] == json!(run))
        .expect("the RunQueued event")
}

/// A terminal scheduled Run keeps its Schedule lineage, enqueue time, locale,
/// and end time, and its Automation keeps the prompt's author, after the
/// events are pruned, after the pruned Space is opened again, and after a
/// transfer.
#[tokio::test]
async fn a_terminal_runs_event_facts_survive_pruning_and_transfer() {
    let root = tempfile::tempdir().unwrap();
    let (space, owner) = source_space(root.path()).await;
    let (owner, bot, chat, run, members) =
        primary_bot_fixture(&space, owner, "Ada", true, &[("Grace", false)]).await;
    let member = members[0];
    let work = Id::new();
    let scheduled = Id::new();
    let anchor = Id::new();
    let events = space
        .record_events(
            Id::new(),
            "terminal-run-facts",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "succeeded", "subagents_pending": false}),
                )
                .acting(owner),
                automation_added(work, bot, chat, owner),
                // A prompt edited by another User records that User as its
                // author, so a hydrate cannot re-derive the fact from the
                // creator.
                EventDraft::new(
                    EventKind::AutomationUpdated,
                    Author::Bot(bot),
                    json!({"work": work, "prompt": "updated prompt"}),
                )
                .acting(member),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": scheduled,
                        "chat": chat,
                        "bot": bot,
                        "command": scheduled,
                        "message": anchor,
                        "origin": "automation",
                        "automation": work,
                        "locale": "zh-CN",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": scheduled,
                        "chat": chat,
                        "bot": bot,
                        "command": scheduled,
                        "message": anchor,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": scheduled, "status": "succeeded", "subagents_pending": false}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let queued = run_queued_event(&events, scheduled);
    let finished = events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(scheduled))
        .expect("the RunFinished event");
    let expected = RunFacts {
        origin_automation: Some(work),
        queued_at: Some(queued.at),
        locale: Some("zh-CN".to_owned()),
        finished_at: Some(finished.at),
        last_run_locale: Some("zh-CN".to_owned()),
        queued_lineage: Some(work),
        prompt_author: Some(member),
    };
    assert_eq!(
        run_facts(&space, scheduled, chat, owner, queued.seq, work).await,
        expected
    );

    prune_history_through(&space, events.last().unwrap().seq).await;
    assert_eq!(
        run_facts(&space, scheduled, chat, owner, queued.seq, work).await,
        expected,
        "pruning keeps every fact"
    );

    // A cold open hydrates the author from `standing_works` alone: no event
    // is left to fall back on.
    drop(space);
    let reopened = open_at(root.path()).await;
    assert_eq!(
        run_facts(&reopened, scheduled, chat, owner, queued.seq, work).await,
        expected,
        "a cold open keeps every fact"
    );

    let imported = transfer(&reopened).await;
    assert_eq!(
        run_facts(&imported, scheduled, chat, owner, queued.seq, work).await,
        expected,
        "a transfer keeps every fact"
    );
}

/// The cold Subagent row's Schedule lineage, read from the column and through
/// the `RunQueued` cursor the delivery path used to read from events.
async fn cold_lineage(space: &TestSpace, child: Id, queued_seq: Seq) -> (Option<Id>, Option<Id>) {
    let reader = space.plane.store.reader();
    let cold = reader
        .run_by_id(child)
        .await
        .unwrap()
        .expect("the cold Subagent row");
    (
        cold.origin_automation,
        reader
            .run_origin_automation(child, queued_seq)
            .await
            .unwrap(),
    )
}

/// A stopped Run's steering Messages below `cutoff`.
async fn steers(space: &TestSpace, run: Id, cutoff: Seq) -> HashMap<Id, Vec<Id>> {
    space
        .plane
        .store
        .reader()
        .run_input_messages(vec![run], Seq::ZERO, cutoff)
        .await
        .unwrap()
}

/// The Memory texts the User removed in the Bot's Owner scope, newest first.
async fn removed(space: &TestSpace, bot: Id, acting: Id) -> Vec<String> {
    space
        .plane
        .store
        .reader()
        .user_removed_memories(bot, MemoryScope::Owner, None, acting, 10)
        .await
        .unwrap()
}

/// Delivers one finished cold Subagent through the production delivery path
/// and returns the delivery Run it queued.
async fn deliver_cold_child(space: &TestSpace, bot: Id, child: Id) -> RunView {
    let cold = space
        .plane
        .store
        .reader()
        .run_by_id(child)
        .await
        .unwrap()
        .expect("the cold Subagent");
    neha_bot::run::enqueue_delivery_for_test(space.deps(), bot, &cold)
        .await
        .expect("the delivery enqueues");
    let state = space.plane.state.read().expect("the Space state");
    state
        .runs
        .values()
        .find(|view| view.origin == RunOrigin::SubagentDelivery)
        .cloned()
        .expect("the delivery Run")
}

/// A finished Subagent of a scheduled Run that left Hot state keeps its
/// OwnerSchedule lineage when its delivery is enqueued after the events are
/// pruned, and after a transfer.
#[tokio::test]
async fn a_cold_subagent_delivery_keeps_its_schedule_lineage_after_pruning_and_transfer() {
    let root = tempfile::tempdir().unwrap();
    let (space, owner) = source_space(root.path()).await;
    let (owner, bot, chat, run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    let work = Id::new();
    let scheduled = Id::new();
    let child = Id::new();
    let anchor = Id::new();
    let events = space
        .record_events(
            Id::new(),
            "cold-schedule-lineage",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "succeeded", "subagents_pending": false}),
                )
                .acting(owner),
                automation_added(work, bot, chat, owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": scheduled,
                        "chat": chat,
                        "bot": bot,
                        "command": scheduled,
                        "message": anchor,
                        "origin": "automation",
                        "automation": work,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": scheduled,
                        "chat": chat,
                        "bot": bot,
                        "command": scheduled,
                        "message": anchor,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": child,
                        "chat": chat,
                        "bot": bot,
                        "command": child,
                        "message": anchor,
                        "settles_command": false,
                        "origin": "subagent",
                        "subagent": Id::new(),
                        "subagent_title": "Research",
                        "subagent_parent": scheduled,
                        "input": "Collect metrics",
                        "origin_automation": work,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": child,
                        "chat": chat,
                        "bot": bot,
                        "command": child,
                        "message": anchor,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": scheduled, "status": "succeeded", "subagents_pending": true}),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    Author::Bot(bot),
                    json!({
                        "run": child,
                        "step": 1,
                        "content": "metrics collected",
                        "calls": [],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": child, "status": "succeeded", "subagents_pending": false}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let queued = run_queued_event(&events, child);
    let lineage = (Some(work), Some(work));
    assert_eq!(cold_lineage(&space, child, queued.seq).await, lineage);

    prune_history_through(&space, events.last().unwrap().seq).await;
    assert_eq!(
        cold_lineage(&space, child, queued.seq).await,
        lineage,
        "pruning keeps the cold lineage"
    );

    // The archive holds no delivery yet, so the imported Space enqueues its own.
    let imported = transfer(&space).await;
    assert_eq!(
        cold_lineage(&imported, child, queued.seq).await,
        lineage,
        "a transfer keeps the cold lineage"
    );

    let delivery = deliver_cold_child(&space, bot, child).await;
    assert_eq!(
        delivery.origin_automation,
        Some(work),
        "a delivery after pruning inherits the owner's Schedule"
    );
    let delivery = deliver_cold_child(&imported, bot, child).await;
    assert_eq!(
        delivery.origin_automation,
        Some(work),
        "a delivery after transfer inherits the owner's Schedule"
    );
}

/// A stopped Run's steering Messages read the same after the `RunSteered`
/// events are pruned and after a transfer.
#[tokio::test]
async fn a_stopped_runs_steers_survive_pruning_and_transfer() {
    let root = tempfile::tempdir().unwrap();
    let (space, owner) = source_space(root.path()).await;
    let (owner, bot, chat, run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    let steer = Id::new();
    let events = space
        .record_events(
            Id::new(),
            "stopped-run-steer",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": steer, "chat": chat, "text": "also check the logs"}),
                ),
                EventDraft::new(
                    EventKind::RunSteered,
                    Author::User(owner),
                    json!({"run": run, "message": steer}),
                ),
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": run, "status": "cancelled", "subagents_pending": false}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let cutoff = events.last().unwrap().seq;
    let expected = [(run, vec![steer])].into_iter().collect();
    assert_eq!(steers(&space, run, cutoff).await, expected);

    prune_history_through(&space, cutoff).await;
    assert_eq!(
        steers(&space, run, cutoff).await,
        expected,
        "pruning keeps the steer"
    );

    let imported = transfer(&space).await;
    assert_eq!(
        steers(&imported, run, cutoff).await,
        expected,
        "a transfer keeps the steer"
    );
}

/// A Memory the User removed stays removed after the `MemoryRemoved` event is
/// pruned and after a transfer.
#[tokio::test]
async fn a_user_removed_memory_survives_pruning_and_transfer() {
    let root = tempfile::tempdir().unwrap();
    let (space, owner) = source_space(root.path()).await;
    let (owner, bot, _chat, _run, _) = primary_bot_fixture(&space, owner, "Ada", true, &[]).await;
    let memory = Id::new();
    let events = space
        .record_events(
            Id::new(),
            "removed-memory",
            vec![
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
                        "source_kind": "run",
                        "text": "remember harbor",
                        "replaces": [],
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MemoryRemoved,
                    Author::User(owner),
                    json!({"memory": memory}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    assert_eq!(removed(&space, bot, owner).await, ["remember harbor"]);

    prune_history_through(&space, events.last().unwrap().seq).await;
    assert_eq!(
        removed(&space, bot, owner).await,
        ["remember harbor"],
        "pruning keeps the tombstone"
    );

    let imported = transfer(&space).await;
    assert_eq!(
        removed(&imported, bot, owner).await,
        ["remember harbor"],
        "a transfer keeps the tombstone"
    );
}
