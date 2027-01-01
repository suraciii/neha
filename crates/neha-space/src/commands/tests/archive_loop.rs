//! `archive_loop`: seven-day silent auto-archive of finished Tasks.

use std::sync::Arc;
use std::time::Duration;

use super::super::archive_loop::{
    ARCHIVE_AFTER, MAX_ARCHIVES_PER_ROUND, force_archive_unwritable_for_test, run_round,
    run_round_in, spawn_with_halt,
};
use super::super::fixtures::TestSpace;
use super::test_support::*;
use crate::commands::command_root;
use crate::workers::{DeferredComputerWake, WorkerConfig, WorkerRuntime};
use neha::id::Id;
use neha::record::{Event, TaskState};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha_record::clock::{Clock as _, ManualClock};
use neha_record::state::{TaskView, ThreadView};
use neha_record_sql::store::background::{BackgroundProcessRow, BackgroundProcessStatus};
use neha_record_sql::store::deferred_wake::{DeferredWakeRow, DeferredWakeStatus};

const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;

struct World {
    space: TestSpace,
    clock: Arc<ManualClock>,
    owner: Id,
    member: Id,
    bot: Id,
    computer: Id,
    group: Id,
    board: Id,
    now: Timestamp,
}

impl World {
    async fn open() -> Self {
        let clock = Arc::new(ManualClock::default());
        let space = TestSpace::builder().clock(clock.clone()).open().await;
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let computer = Id::new();
        let group = Id::new();
        let board = Id::new();
        let now = clock.now();
        append(
            &space,
            now,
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
                    EventKind::GroupCreated,
                    Author::User(owner),
                    json!({"group": group, "owner": owner, "name": "Launch"}),
                ),
                EventDraft::new(
                    EventKind::GroupGrantSet,
                    Author::User(owner),
                    json!({
                        "group": group,
                        "principal": {"kind": "user", "id": member},
                        "role": "read",
                    }),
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
                EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "principal": {"kind": "bot", "id": bot},
                        "role": "post",
                    }),
                ),
            ],
        )
        .await;
        Self {
            space,
            clock,
            owner,
            member,
            bot,
            computer,
            group,
            board,
            now,
        }
    }

    fn days_ago(&self, days: i64) -> Timestamp {
        Timestamp::from_microseconds(self.now.as_microseconds() - days * DAY_MICROS).unwrap()
    }

    async fn create_task(
        &self,
        container: Id,
        title: &str,
        created_at: Timestamp,
        terminal_at: Option<Timestamp>,
        terminal_state: &str,
    ) -> (Id, Id) {
        let task = Id::new();
        let root = Id::new();
        append(
            &self.space,
            created_at,
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(self.owner),
                    json!({"message": root, "chat": container, "text": title}),
                ),
                EventDraft::new(
                    EventKind::TaskCreated,
                    Author::User(self.owner),
                    json!({
                        "task": task,
                        "group": container,
                        "root_message": root,
                        "title": title,
                        "owner": self.owner,
                        "assignee": null,
                        "tags": [],
                        "needs": [],
                        "state": "ready",
                    }),
                )
                .at_version(2),
            ],
        )
        .await;
        if let Some(at) = terminal_at {
            append(
                &self.space,
                at,
                vec![
                    EventDraft::new(
                        EventKind::TaskStateChanged,
                        Author::User(self.owner),
                        json!({"task": task, "state": terminal_state, "by": self.owner}),
                    )
                    .at_version(2),
                ],
            )
            .await;
        }
        (task, root)
    }

    async fn task(&self, task: Id) -> TaskView {
        self.space
            .plane
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("the Task exists")
    }

    async fn thread(&self, chat: Id, thread: Id) -> ThreadView {
        self.space
            .plane
            .store
            .reader()
            .thread(Some(chat), thread)
            .await
            .unwrap()
            .expect("the Thread exists")
    }

    async fn archived_events(&self) -> Vec<Event> {
        self.space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events
            .into_iter()
            .filter(|event| event.kind == EventKind::ThreadArchived)
            .collect()
    }

    async fn event_count(&self) -> usize {
        self.space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events
            .len()
    }

    fn space_id(&self) -> Id {
        self.space.plane.space_id.parse().unwrap()
    }
}

async fn append(space: &TestSpace, at: Timestamp, drafts: Vec<EventDraft>) -> Vec<Event> {
    space
        .plane
        .store
        .append(
            AppendRequest::new(Id::new(), format!("archive-loop:{}", Id::new()), drafts)
                .with_at(at),
        )
        .await
        .unwrap()
        .events
}

async fn round(space: &TestSpace, limit: usize) -> super::super::archive_loop::RoundReport {
    command_root(run_round(&space.plane, limit)).await
}

#[tokio::test(flavor = "multi_thread")]
async fn archives_due_terminal_tasks_with_owner_auto_events_and_clears_unread() {
    let world = World::open().await;
    let old = world.days_ago(10);
    let (task, root) = world
        .create_task(
            world.group,
            "Completed ten days ago",
            old,
            Some(old),
            "completed",
        )
        .await;
    let (board_task, board_root) = world
        .create_task(
            world.board,
            "Canceled ten days ago",
            old,
            Some(old),
            "canceled",
        )
        .await;
    let thread_before = world.thread(world.group, root).await;
    world
        .space
        .plane
        .store
        .set_read_watermark(
            world.member,
            world.group,
            Some(root),
            Seq::from_i64(1).unwrap(),
            world.now,
        )
        .await
        .unwrap();
    world
        .space
        .plane
        .store
        .set_manual_unread(world.member, world.group, Some(root), true, world.now)
        .await
        .unwrap();
    let before_events = world.archived_events().await.len();
    let before_event_count = world.event_count().await;

    let report = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    assert_eq!(report.archived, 2, "{report:?}");
    assert!(!report.stop);

    let archived = world.thread(world.group, root).await;
    let task_view = world.task(task).await;
    assert_eq!(archived.archived_at, Some(world.now));
    assert_eq!(task_view.archived_at, Some(world.now));
    assert_eq!(task_view.state, TaskState::Completed);
    let board_thread = world.thread(world.board, board_root).await;
    let board_task_view = world.task(board_task).await;
    assert_eq!(board_thread.archived_at, Some(world.now));
    assert_eq!(board_task_view.archived_at, Some(world.now));
    assert_eq!(board_task_view.state, TaskState::Canceled);

    let events = world.archived_events().await;
    assert_eq!(events.len(), before_events + 2);
    assert_eq!(
        world.event_count().await,
        before_event_count + 2,
        "auto-archive writes no system Message or extra event"
    );
    for event in &events[before_events..] {
        assert_eq!(event.author, Author::User(world.owner));
        assert_eq!(event.acting, None);
        assert_eq!(event.data["archived"], json!(true));
        assert_eq!(event.data["source"], json!("auto"));
    }
    let archived_set = &events[before_events..];
    assert!(archived_set.iter().any(
        |event| event.data["chat"] == json!(world.group) && event.data["thread"] == json!(root)
    ));
    assert!(archived_set.iter().any(|event| {
        event.data["chat"] == json!(world.board) && event.data["thread"] == json!(board_root)
    }));
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::ThreadArchived)
            .count(),
        2,
        "only the two archive events were written"
    );

    // Unread is cleared atomically for the Space User in the same transaction.
    let marks = world
        .space
        .plane
        .store
        .reader()
        .read_watermarks(world.member)
        .await
        .unwrap();
    let mark = marks
        .iter()
        .find(|mark| mark.conversation == Some(world.group) && mark.thread == Some(root))
        .expect("the archived Thread keeps a read watermark");
    assert_eq!(mark.read_seq, thread_before.last_activity_seq);
    assert!(!mark.manual_unread);
}

#[tokio::test(flavor = "multi_thread")]
async fn skips_recent_active_plain_and_archived_container_tasks() {
    let world = World::open().await;
    let old = world.days_ago(10);
    let recent = world.days_ago(1);
    let recent_reply = world.days_ago(2);

    // Completed only one day ago: still inside the 7-day window.
    let (recent_task, _) = world
        .create_task(
            world.group,
            "Completed yesterday",
            old,
            Some(recent),
            "completed",
        )
        .await;
    // Completed ten days ago, but a human reply reset last_activity.
    let (replied_task, replied_root) = world
        .create_task(
            world.group,
            "Completed long ago with a reply",
            old,
            Some(old),
            "completed",
        )
        .await;
    append(
        &world.space,
        recent_reply,
        vec![EventDraft::new(
            EventKind::MessageAdded,
            Author::User(world.owner),
            json!({
                "message": Id::new(),
                "chat": world.group,
                "reply_to": replied_root,
                "text": "one more thought",
            }),
        )],
    )
    .await;
    // A non-terminal Task never auto-archives.
    let (ready_task, _) = world
        .create_task(world.group, "Still ready", old, None, "ready")
        .await;
    // A plain Thread without a Task never auto-archives.
    let plain_thread = Id::new();
    append(
        &world.space,
        old,
        vec![EventDraft::new(
            EventKind::MessageAdded,
            Author::User(world.owner),
            json!({"message": plain_thread, "chat": world.group, "text": "plain discussion"}),
        )],
    )
    .await;
    // A finished Task in an archived Board is skipped.
    let (archived_container_task, archived_container_root) = world
        .create_task(
            world.board,
            "In an archived Board",
            old,
            Some(old),
            "completed",
        )
        .await;
    append(
        &world.space,
        recent,
        vec![EventDraft::new(
            EventKind::BoardArchived,
            Author::User(world.owner),
            json!({"board": world.board, "archived": true}),
        )],
    )
    .await;

    let report = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    assert_eq!(report.archived, 0, "{report:?}");
    assert!(world.archived_events().await.is_empty());
    assert!(world.task(recent_task).await.archived_at.is_none());
    assert!(world.task(replied_task).await.archived_at.is_none());
    assert!(world.task(ready_task).await.archived_at.is_none());
    assert!(
        world
            .thread(world.group, plain_thread)
            .await
            .archived_at
            .is_none()
    );
    assert!(
        world
            .task(archived_container_task)
            .await
            .archived_at
            .is_none()
    );
    assert!(
        world
            .thread(world.board, archived_container_root)
            .await
            .archived_at
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn skips_threads_with_active_runs_and_running_notify_processes() {
    let world = World::open().await;
    let old = world.days_ago(10);
    let (running_task, running_root) = world
        .create_task(
            world.group,
            "Completed with active Run",
            old,
            Some(old),
            "completed",
        )
        .await;
    let run = Id::new();
    let approval = Id::new();
    append(
        &world.space,
        old,
        vec![
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(world.bot),
                json!({
                    "run": run,
                    "chat": world.group,
                    "bot": world.bot,
                    "command": run,
                    "message": running_root,
                    "settles_command": false,
                    "origin": "user",
                }),
            )
            .acting(world.owner),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(world.bot),
                json!({
                    "run": run,
                    "chat": world.group,
                    "bot": world.bot,
                    "command": run,
                    "message": running_root,
                }),
            )
            .acting(world.owner),
            EventDraft::new(
                EventKind::ApprovalRequested,
                Author::Bot(world.bot),
                json!({
                    "approval": approval,
                    "run": run,
                    "bot": world.bot,
                    "computer": world.computer,
                    "chat": world.group,
                    "acting": world.owner,
                    "action": Id::new(),
                    "index": 0,
                    "step": 1,
                    "call": "call-approval",
                    "tool": "shell",
                    "arguments": {"command": "true"},
                    "summary": "run a shell command",
                    "reason": "rule",
                    "cautions": [],
                    "expires_at": "2030-01-01T00:00:00Z",
                }),
            )
            .acting(world.owner),
        ],
    )
    .await;
    let (process_task, process_root) = world
        .create_task(
            world.group,
            "Completed with running process",
            old,
            Some(old),
            "completed",
        )
        .await;
    let owner_key =
        neha_bot::process_events::owner_key(world.group, Some(process_root), world.owner);
    world
        .space
        .plane
        .store
        .processes()
        .insert_background_process(BackgroundProcessRow {
            computer_id: world.computer,
            session_id: "bg-archive-loop".to_owned(),
            bot_id: world.bot,
            chat_id: world.group,
            thread_id: Some(process_root),
            origin_message_id: process_root,
            origin_run_id: None,
            externally_tainted: false,
            acting_user_id: world.owner,
            owner_key,
            label: "codex · release".to_owned(),
            command_summary: "codex exec 'release'".to_owned(),
            cwd: "/tmp/workspace".to_owned(),
            pty: false,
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
        })
        .await
        .unwrap();

    let report = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    assert_eq!(report.archived, 0, "{report:?}");
    assert!(world.task(running_task).await.archived_at.is_none());
    assert!(world.task(process_task).await.archived_at.is_none());
    assert!(
        world
            .thread(world.group, running_root)
            .await
            .archived_at
            .is_none()
    );
    assert!(
        world
            .thread(world.group, process_root)
            .await
            .archived_at
            .is_none()
    );
    assert!(world.archived_events().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn caps_each_round_and_is_idempotent() {
    let world = World::open().await;
    let old = world.days_ago(10);
    let mut tasks = Vec::new();
    for index in 0..(MAX_ARCHIVES_PER_ROUND + 1) {
        let (task, root) = world
            .create_task(
                world.group,
                &format!("Finished task {index}"),
                old,
                Some(old),
                "completed",
            )
            .await;
        tasks.push((task, root));
    }
    let first = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    assert_eq!(first.archived, MAX_ARCHIVES_PER_ROUND, "{first:?}");
    assert_eq!(world.archived_events().await.len(), MAX_ARCHIVES_PER_ROUND);
    let mut remaining = 0;
    for (task, _) in &tasks {
        if world.task(*task).await.archived_at.is_none() {
            remaining += 1;
        }
    }
    assert_eq!(remaining, 1);

    let second = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    assert_eq!(second.archived, 1, "{second:?}");
    assert_eq!(
        world.archived_events().await.len(),
        MAX_ARCHIVES_PER_ROUND + 1
    );
    let third = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    assert_eq!(third.archived, 0, "{third:?}");
    assert_eq!(
        world.archived_events().await.len(),
        MAX_ARCHIVES_PER_ROUND + 1,
        "a repeated sweep never writes a duplicate archive event"
    );
    for (task, root) in tasks {
        assert!(world.task(task).await.archived_at.is_some());
        assert!(world.thread(world.group, root).await.archived_at.is_some());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn skips_silently_while_the_postgres_archive_write_gate_is_closed() {
    let world = World::open().await;
    let old = world.days_ago(10);
    let (task, root) = world
        .create_task(
            world.group,
            "Blocked by N-1 gate",
            old,
            Some(old),
            "completed",
        )
        .await;
    force_archive_unwritable_for_test(world.space_id(), true);
    let report = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    force_archive_unwritable_for_test(world.space_id(), false);
    assert_eq!(report.archived, 0, "{report:?}");
    assert_eq!(report.skipped, 0);
    assert!(!report.stop);
    assert!(world.archived_events().await.is_empty());
    assert!(world.task(task).await.archived_at.is_none());
    assert!(world.thread(world.group, root).await.archived_at.is_none());

    let reopened = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    assert_eq!(reopened.archived, 1, "{reopened:?}");
    assert_eq!(world.archived_events().await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn clears_worker_deferred_wakes_for_archived_threads() {
    let world = World::open().await;
    let old = world.days_ago(10);
    let (task, root) = world
        .create_task(world.group, "Wake left behind", old, Some(old), "completed")
        .await;
    let worker = WorkerRuntime::new(WorkerConfig::for_test(
        "http://127.0.0.1:9",
        "secret",
        false,
        Duration::from_secs(3_600),
    ))
    .unwrap();
    worker
        .hand_off_queued_run_to_background(
            world.computer,
            DeferredComputerWake {
                computer: world.computer,
                chat_id: world.group,
                bot_id: world.bot,
                acting_user_id: world.owner,
                origin_message_id: root,
                thread_id: Some(root),
                locale: None,
                session_time_zone: None,
                yielded_run_id: Id::new(),
                created_at: std::time::Instant::now(),
            },
        )
        .expect("the worker accepts a background hand-off")
        .commit();
    assert!(worker.has_deferred_wakes(world.computer));
    assert!(worker.has_background_wake(world.computer));
    let context = world.space.context_with_worker(&worker);
    let report = command_root(run_round_in(&context.board_env(), MAX_ARCHIVES_PER_ROUND)).await;
    assert_eq!(report.archived, 1, "{report:?}");
    assert!(world.task(task).await.archived_at.is_some());
    assert!(
        !worker.has_deferred_wakes(world.computer),
        "auto-archive clears the worker's deferred wake for the Thread"
    );
    assert!(!worker.has_background_wake(world.computer));
}

#[tokio::test(flavor = "multi_thread")]
async fn skips_threads_with_pending_deferred_wakes() {
    let world = World::open().await;
    let old = world.days_ago(10);
    let (task, root) = world
        .create_task(
            world.group,
            "Pending wake scope",
            old,
            Some(old),
            "completed",
        )
        .await;
    world
        .space
        .plane
        .store
        .deferred_wakes()
        .upsert_deferred_wake(DeferredWakeRow {
            bot_id: world.bot,
            chat_id: world.group,
            thread_id: Some(root),
            acting_user_id: world.owner,
            origin_run_id: Id::new(),
            origin_message_id: root,
            origin_automation_id: None,
            origin_attended: true,
            externally_tainted: false,
            reason: "check status".to_owned(),
            due_at: Some(
                Timestamp::from_microseconds(world.now.as_microseconds() + 60_000_000).unwrap(),
            ),
            consecutive_wakes: 0,
            status: DeferredWakeStatus::Pending,
            created_at: world.now,
            updated_at: world.now,
        })
        .await
        .unwrap();
    let report = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    assert_eq!(report.archived, 0, "{report:?}");
    assert_eq!(report.skipped, 1, "{report:?}");
    assert!(world.task(task).await.archived_at.is_none());
    assert!(world.thread(world.group, root).await.archived_at.is_none());
    let remaining = world
        .space
        .plane
        .store
        .deferred_wakes()
        .pending_deferred_wakes_for_scope(world.group, Some(root))
        .await
        .unwrap();
    assert!(
        !remaining.is_empty(),
        "the D2 guard keeps a Thread with a pending deferred wake active"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_sweep_runs_immediately_then_hourly_and_stops_on_signal() {
    let world = World::open().await;
    let old = world.days_ago(10);
    let (startup_task, startup_root) = world
        .create_task(world.group, "Due at startup", old, Some(old), "completed")
        .await;
    let (sender, receiver) = tokio::sync::broadcast::channel(4);
    let handle = spawn_with_halt(Arc::clone(&world.space.plane), receiver, None)
        .await
        .unwrap();
    assert!(world.task(startup_task).await.archived_at.is_some());
    assert!(
        world
            .thread(world.group, startup_root)
            .await
            .archived_at
            .is_some()
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        while world.clock.sleepers() == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the hourly sweep armed its timer");
    let (later_task, later_root) = world
        .create_task(
            world.group,
            "Due on the next sweep",
            old,
            Some(old),
            "completed",
        )
        .await;
    world.clock.advance(Duration::from_secs(60 * 60));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if world.task(later_task).await.archived_at.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the periodic sweep archives a newly due Task");
    assert!(
        world
            .thread(world.group, later_root)
            .await
            .archived_at
            .is_some()
    );
    let _ = sender.send(());
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("the sweep stops when the stopping broadcast fires")
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_halt_prevents_the_startup_sweep() {
    let world = World::open().await;
    let old = world.days_ago(10);
    let (task, root) = world
        .create_task(world.group, "Held by halt", old, Some(old), "completed")
        .await;
    let (sender, receiver) = tokio::sync::broadcast::channel(4);
    let halt: super::super::archive_loop::StartupHalt = Arc::new(|| true);
    let handle = spawn_with_halt(Arc::clone(&world.space.plane), receiver, Some(halt))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("the halted sweep exits immediately")
        .unwrap();
    assert!(world.task(task).await.archived_at.is_none());
    assert!(world.thread(world.group, root).await.archived_at.is_none());
    assert!(world.archived_events().await.is_empty());
    let _ = sender;
}

#[tokio::test(flavor = "multi_thread")]
async fn archive_threshold_is_seven_days() {
    assert_eq!(ARCHIVE_AFTER, Duration::from_secs(7 * 24 * 60 * 60));
    let world = World::open().await;
    let just_under =
        Timestamp::from_microseconds(world.now.as_microseconds() - 7 * DAY_MICROS + 1_000_000)
            .unwrap();
    let (fresh_task, _) = world
        .create_task(
            world.group,
            "Six days and change",
            world.days_ago(10),
            Some(just_under),
            "completed",
        )
        .await;
    let exact = world.days_ago(7);
    let (due_task, _) = world
        .create_task(
            world.group,
            "Exactly seven days",
            world.days_ago(10),
            Some(exact),
            "completed",
        )
        .await;
    let report = round(&world.space, MAX_ARCHIVES_PER_ROUND).await;
    assert_eq!(report.archived, 1, "{report:?}");
    assert!(world.task(fresh_task).await.archived_at.is_none());
    assert!(world.task(due_task).await.archived_at.is_some());
}
