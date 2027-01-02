//! Board Task blocking semantics and atomic `neha.task.state_changed` writes
//! through the real Space server, WebSocket command surface, and Hosted worker.

use std::time::Duration;

use neha::record::{Event, EventKind, GroupPrincipal, GroupRole, RunFinished};
use neha::surface::{CommandCall, GroupCreate};
use serde_json::{Value, json};

use super::*;

pub(super) async fn create_group_with_bot(socket: &mut Socket, bot: Id, users: Vec<Id>) -> Id {
    let created = command(
        socket,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            description: None,
            name: "Board Ops".to_owned(),
            users,
            bots: vec![bot],
            public: false,
        }),
    )
    .await;
    id_of(&created["group"])
}

async fn standalone_board(
    socket: &mut Socket,
    bots: Vec<Id>,
    claimants: Vec<Id>,
    tags: Vec<String>,
) -> Id {
    let created = command(
        socket,
        Id::new(),
        CommandCall::BoardCreate {
            description: None,
            name: "Board Ops".to_owned(),
            users: Vec::new(),
            bots,
            claimants,
            tags,
            public: false,
        },
    )
    .await;
    id_of(&created["board"])
}

#[tokio::test(flavor = "multi_thread")]
async fn board_command_edges_refuse_empty_updates_and_replay_deletion_tails_once() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider) = scripted_provider(vec![text("unused")]).await;
    let (victim, _, _) = tool_bot(&mut socket, base).await;
    let (victim2, _, _) = hosted_bot(&mut socket).await;
    let (other, _, _) = hosted_bot(&mut socket).await;

    // An update that names no field is refused and records nothing.
    let empty = standalone_board(&mut socket, Vec::new(), Vec::new(), Vec::new()).await;
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BoardUpdate {
            description: None,
            clear_description: false,
            board: empty,
            name: None,
            claimants: None,
            tags: None,
        },
    )
    .await;
    assert!(
        matches!(
            refused,
            Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("a Board update changes")
        ),
        "an update that names no field is refused: {refused:?}"
    );
    let events = live_record(&running).await;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::BoardUpdated
                && event.data["board"] == json!(empty)),
        "the refusal records no BoardUpdated event"
    );
    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::BoardShow { board: empty },
    )
    .await;
    assert_eq!(shown["name"], json!("Board Ops"));

    // A Board update can set and explicitly clear its description.
    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardUpdate {
            description: Some("Release notes".to_owned()),
            clear_description: false,
            board: empty,
            name: None,
            claimants: None,
            tags: None,
        },
    )
    .await;
    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::BoardShow { board: empty },
    )
    .await;
    assert_eq!(shown["description"], json!("Release notes"));
    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardUpdate {
            description: None,
            clear_description: true,
            board: empty,
            name: None,
            claimants: None,
            tags: None,
        },
    )
    .await;
    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::BoardShow { board: empty },
    )
    .await;
    assert!(
        shown.get("description").is_none(),
        "clearing the description removes it: {shown}"
    );
    let events = live_record(&running).await;
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::BoardUpdated
                && event.data["board"] == json!(empty)
                && event.data["clear_description"] == json!(true)
        }),
        "the clear is recorded explicitly: {events:?}"
    );

    // A replayed deletion schedules only the Boards it changed.
    let _changed = standalone_board(&mut socket, vec![victim], vec![victim], vec![]).await;
    let unrelated = standalone_board(&mut socket, vec![other], vec![], vec![]).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: unrelated,
            title: None,
            text: "unrelated work".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    assert_eq!(task_show(&mut socket, task).await["state"], "ready");
    // Add the Bot as a claimant without letting that command schedule the
    // Board; only a later Bot deletion replay could wake it.
    neha_space::test_support::commands::fail_board_schedule_for_test(unrelated);
    let added = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BoardUpdate {
            description: None,
            clear_description: false,
            board: unrelated,
            name: None,
            claimants: Some(vec![other]),
            tags: None,
        },
    )
    .await;
    assert!(
        added.is_err(),
        "the claimant update commits without scheduling"
    );
    assert_eq!(task_show(&mut socket, task).await["state"], "ready");

    let command_id = Id::new();
    command(
        &mut socket,
        command_id,
        CommandCall::BotDelete { bot: victim },
    )
    .await;
    // The retry replays the recorded deletion; it must schedule the Boards
    // that deletion changed, never an unrelated one.
    command(
        &mut socket,
        command_id,
        CommandCall::BotDelete { bot: victim },
    )
    .await;
    let shown = task_show(&mut socket, task).await;
    assert_eq!(
        shown["state"], "ready",
        "an unrelated Board keeps its Task waiting"
    );
    assert_eq!(shown["active_run"], json!(null));

    // A retried deletion still clears its channel target and keeps the
    // connection as a follower of the Primary Bot.
    let board = standalone_board(&mut socket, vec![victim2], vec![victim2], vec![]).await;
    let connection = neha_space::test_support::server::seed_channel_target_for_test(
        &running,
        Id::new(),
        victim2,
    )
    .await;
    assert!(
        neha_space::test_support::server::channel_target_exists_for_test(&running, connection)
            .await
    );
    neha_space::test_support::commands::fail_board_schedule_for_test(board);
    let command_id = Id::new();
    let first = try_command(
        &mut socket,
        command_id,
        CommandCall::BotDelete { bot: victim2 },
    )
    .await;
    assert!(
        first.is_err(),
        "the Board schedule failed after the deletion committed"
    );
    command(
        &mut socket,
        command_id,
        CommandCall::BotDelete { bot: victim2 },
    )
    .await;
    assert!(
        neha_space::test_support::server::channel_target_exists_for_test(&running, connection)
            .await,
        "a retried deletion keeps the channel connection and clears its target"
    );

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_board_claims_a_task_replies_in_its_thread_and_answers_a_follow_up() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, gates, _) =
        gated_provider(vec![hold("work complete"), text("follow-up complete")]).await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let board = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;
    let (task, root, run) = create_task_claimed(&mut socket, board, None, "report").await;
    wait_status(&mut socket, run, "running").await;
    assert_eq!(task_show(&mut socket, task).await["claimed_by"], json!(bot));
    gates[0].open();
    wait_task_state(&mut socket, task, "in_progress").await;
    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: board,
            text: "one more".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: Some(root),
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            in_flight_mode: None,
            app_context: vec![],
            locale: None,
        }),
    )
    .await;
    wait_status(&mut socket, id_of(&sent["run"]), "succeeded").await;
    let history = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ConversationRead {
            conversation: board,
            from: None,
            thread: Some(root),
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        },
    )
    .await;
    let rows = history.as_array().unwrap();
    assert!(rows.iter().all(|row| row["thread_id"] == json!(root)));
    assert_eq!(
        rows.iter()
            .map(|row| row["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["report", "work complete", "one more", "follow-up complete"]
    );
    assert_eq!(
        task_states(&task_state_events(&running, task).await),
        ["claimed", "in_progress"]
    );
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_board_claims_require_its_own_tags_claimants_and_bot_grants() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, gates, _) = gated_provider(vec![hold("board reply")]).await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, vec![]).await;
    let tags = vec!["ops".to_owned()];
    let no_grant = standalone_board(&mut socket, vec![], vec![bot], tags.clone()).await;
    let no_claim = standalone_board(&mut socket, vec![bot], vec![], tags.clone()).await;
    let board = standalone_board(&mut socket, vec![bot], vec![bot], tags.clone()).await;
    let create = |group, tags| CommandCall::TaskCreate {
        group,
        tags,
        assignee: None,
        title: None,
        text: "same work".to_owned(),
        state: None,
        start_run: None,
        needs: vec![],
        file_ids: None,
        source_chat: None,
    };
    // A plain Group refuses an unassigned Task outright.
    let refused = try_command(&mut socket, Id::new(), create(group, tags.clone()))
        .await
        .unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidArgument);
    let mut untouched = Vec::new();
    for (id, labels) in [
        (no_grant, tags.clone()),
        (no_claim, tags.clone()),
        (board, vec!["other".to_owned()]),
    ] {
        let created = command(&mut socket, Id::new(), create(id, labels)).await;
        untouched.push(id_of(&created["task"]));
    }
    let created = command(&mut socket, Id::new(), create(board, tags)).await;
    let task = id_of(&created["task"]);
    wait_task_state(&mut socket, task, "claimed").await;
    gates[0].open();
    wait_task_state(&mut socket, task, "in_progress").await;
    for task in untouched {
        assert_eq!(task_show(&mut socket, task).await["state"], "ready");
        assert!(task_state_events(&running, task).await.is_empty());
    }
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_board_archive_stops_parent_and_child_and_restore_reclaims_the_task() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, gates, _) = gated_provider(vec![
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title":"Research", "prompt":"Find X"}),
        ),
        hold("parent"),
        hold("child"),
        text("restored"),
    ])
    .await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let board = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;
    let (task, _, parent) = create_task_claimed(&mut socket, board, None, "research X").await;
    let child = wait_for_subagents(&running, board, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardArchive {
            board,
            archived: true,
        },
    )
    .await;
    for run in [parent, child] {
        wait_status(&mut socket, run, "cancelled").await;
    }
    assert_eq!(task_show(&mut socket, task).await["state"], "ready");
    for gate in &gates {
        gate.open();
    }
    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardArchive {
            board,
            archived: false,
        },
    )
    .await;
    wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(
        task_states(&task_state_events(&running, task).await),
        ["claimed", "ready", "claimed", "in_progress"]
    );
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_board_archive_with_succeeded_parent_and_running_child_returns_task_to_ready() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    // Parent spawns child and finishes immediately (subagents_pending: true)
    // while child is held running. Archiving must return task1 to Ready (NOT
    // Completed) and keep dependent task2 Waiting.
    let (base, provider, _parent_gates, child_gates, _) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title":"Research", "prompt":"Find X"}),
            ),
            text("parent done waiting on child"),
            text("reclaimed task1 complete"),
            text("downstream task2 complete"),
        ],
        vec![hold("child still running")],
    )
    .await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let board = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;
    let (task1, _, parent) = create_task_claimed(&mut socket, board, None, "research X").await;
    let task2_created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "publish X".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: vec![task1],
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task2 = id_of(&task2_created["task"]);
    assert_eq!(task_show(&mut socket, task2).await["state"], "waiting");

    let child = wait_for_subagents(&running, board, 1).await[0];
    wait_status(&mut socket, parent, "succeeded").await;
    wait_status(&mut socket, child, "running").await;
    assert_eq!(task_show(&mut socket, task1).await["state"], "claimed");

    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardArchive {
            board,
            archived: true,
        },
    )
    .await;
    wait_status(&mut socket, child, "cancelled").await;
    assert_eq!(
        task_show(&mut socket, task1).await["state"],
        "ready",
        "archiving with a succeeded parent and running child must return Task to ready, not completed"
    );
    assert_eq!(
        task_show(&mut socket, task2).await["state"],
        "waiting",
        "downstream Task must stay waiting when upstream was archived mid-Subagent"
    );
    for gate in &child_gates {
        gate.open();
    }
    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardArchive {
            board,
            archived: false,
        },
    )
    .await;
    wait_task_state(&mut socket, task1, "in_progress").await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::TaskComplete {
            task: task1,
            summary: None,
        },
    )
    .await;
    wait_task_state(&mut socket, task2, "in_progress").await;
    assert_eq!(
        task_states(&task_state_events(&running, task1).await),
        ["claimed", "ready", "claimed", "in_progress", "completed"]
    );
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standalone_board_canvas_edit_tool_saves_overview_for_a_manager() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider) = scripted_provider(vec![
        tool(
            neha_loop::tools::CANVAS_EDIT,
            json!({"expected_revision": 0, "new_text": "Project plan"}),
        ),
        tool(neha_loop::tools::CANVAS_READ, json!({})),
        text("saved"),
    ])
    .await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let board = standalone_board(&mut socket, vec![bot], vec![], vec![]).await;
    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: board,
            text: "save a plan".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: None,
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            in_flight_mode: None,
            app_context: vec![],
            locale: None,
        }),
    )
    .await;
    let run = id_of(&sent["run"]);
    wait_status(&mut socket, run, "succeeded").await;
    let shown = command(&mut socket, Id::new(), CommandCall::BoardShow { board }).await;
    assert_eq!(
        shown["canvas"]["updated_by"],
        json!(neha::record::Author::Bot(bot))
    );
    assert_eq!(shown["canvas"]["content"], "Project plan");
    let answers = run_events(&running, run, EventKind::MemoryAnswered).await;
    assert!(answers.iter().any(|answer| {
        answer.data["answer"]
            .as_str()
            .is_some_and(|answer| answer.contains("Project plan"))
    }));
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_standalone_board_task_stops_its_parent_and_child_runs() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, _gates, _) = gated_provider(vec![
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title":"Research", "prompt":"Find X"}),
        ),
        hold("parent"),
        hold("child"),
    ])
    .await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let board = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;
    let (task, _, parent) = create_task_claimed(&mut socket, board, None, "research X").await;
    let child = wait_for_subagents(&running, board, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    command(&mut socket, Id::new(), CommandCall::TaskCancel { task }).await;
    for run in [parent, child] {
        wait_status(&mut socket, run, "cancelled").await;
    }
    assert_eq!(task_show(&mut socket, task).await["state"], "canceled");
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

async fn create_assigned_task(socket: &mut Socket, group: Id, bot: Id, text: &str) -> (Id, Id, Id) {
    create_task_claimed(socket, group, Some(bot), text).await
}

/// Creates a Task as the socket's User, with the Board claiming it for
/// `assignee` or for a claimant, and waits for the claim.
async fn create_task_claimed(
    socket: &mut Socket,
    group: Id,
    assignee: Option<Id>,
    text: &str,
) -> (Id, Id, Id) {
    let created = command(
        socket,
        Id::new(),
        CommandCall::TaskCreate {
            group,
            title: None,
            text: text.to_owned(),
            state: None,
            start_run: None,
            assignee,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    let root_message = id_of(&created["message"]);
    // A Task is claimed by the scheduler, which runs after the creating
    // command; wait for the claim instead of racing it.
    for _ in 0..500 {
        let shown = command(socket, Id::new(), CommandCall::TaskShow { task }).await;
        if !shown["active_run"].is_null() {
            return (task, root_message, id_of(&shown["active_run"]));
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("Task {task} was never claimed");
}

async fn task_show(socket: &mut Socket, task: Id) -> Value {
    command(socket, Id::new(), CommandCall::TaskShow { task }).await
}

async fn task_state_events(running: &Running, task: Id) -> Vec<Event> {
    live_record(running)
        .await
        .into_iter()
        .filter(|event| {
            event.kind == EventKind::TaskStateChanged && event.data["task"] == json!(task)
        })
        .collect()
}

fn task_states(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| event.data["state"].as_str())
        .collect()
}

/// Waits for every Subagent Run of one Conversation and returns them in start
/// order.
/// Polling budget for a test that waits on a live server.
///
/// A loaded CI runner can take longer than five seconds to settle. This is a
/// hang guard, not a latency budget; a passing case returns as soon as it sees
/// the expected state.
const WAIT_STEPS: usize = 3_000;

async fn wait_for_subagents(running: &Running, chat: Id, count: usize) -> Vec<Id> {
    for _ in 0..WAIT_STEPS {
        {
            let state = running.test_fields().state.read().unwrap();
            let mut runs = state
                .runs
                .values()
                .filter(|run| run.chat == chat && run.subagent.is_some())
                .collect::<Vec<_>>();
            runs.sort_by_key(|run| run.seq);
            if runs.len() >= count {
                return runs.into_iter().map(|run| run.id).collect();
            }
        }
        let mut replayed = neha_record::state::ReplayState::default();
        running
            .test_fields()
            .store
            .replay(&mut replayed)
            .await
            .unwrap();
        let mut runs = replayed
            .all_runs()
            .filter(|run| run.chat == chat && run.subagent.is_some())
            .collect::<Vec<_>>();
        runs.sort_by_key(|run| run.seq);
        if runs.len() >= count {
            return runs.into_iter().map(|run| run.id).collect();
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("fewer than {count} Subagent Runs appeared");
}

/// Waits for the Task to reach `state` and returns it.
async fn wait_task_state(socket: &mut Socket, task: Id, state: &str) -> Value {
    for _ in 0..WAIT_STEPS {
        let shown = task_show(socket, task).await;
        if shown["state"] == json!(state) {
            return shown;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!(
        "Task {task} never became {state}: {:?}",
        task_show(socket, task).await["state"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn board_task_passive_take_control_keeps_task_claimed_and_completes() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("screenshot", json!({})),
        text("setup done"),
        tool("screenshot", json!({})),
        tool("screenshot", json!({})),
        text("task complete"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // A Hosted screen runs without a consent, so the setup run needs no card.
    let setup = run_of(&submit(&mut socket, chat, "prepare screen", None).await);
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, setup).await["status"], "succeeded");

    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;

    // Proactively claim the Screen before the Board Task Run starts its screen action.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected control mode claimed, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "capture screen").await;
    let waiting = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control");
    assert!(waiting["waiting"]["answer"].is_null());

    // Passive Take control must NOT move the Board Task to blocked.
    let shown = task_show(&mut socket, task).await;
    assert_eq!(shown["state"], "claimed");
    assert_eq!(shown["active_run"], json!(run));
    let before_release = task_state_events(&running, task).await;
    assert_eq!(task_states(&before_release), vec!["claimed"]);

    // I'm done resumes the Run without emitting a spurious TaskStateChanged.
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected control mode released, got {other:?}"),
    }
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let completed = task_show(&mut socket, task).await;
    assert_eq!(completed["state"], "in_progress");
    assert!(completed["active_run"].is_null());
    let events = task_state_events(&running, task).await;
    assert_eq!(
        task_states(&events),
        vec!["claimed", "in_progress"],
        "passive Take control never transitions a Task through blocked: {events:?}"
    );
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].data["reason"], "control");

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_task_control_request_take_control_and_done_transitions_and_completes() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "request_control",
            json!({"reason": "Sign in to the dashboard, then tell me."}),
        ),
        text("all done"),
    ])
    .await;
    let (bot, _chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;

    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "sign in flow").await;
    let waiting = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control_request");
    let request = id_of(&waiting["waiting"]["request"]);

    // Control request Card moves Task Claimed -> Blocked in the same transaction as RunWaiting.
    let blocked_task = task_show(&mut socket, task).await;
    assert_eq!(blocked_task["state"], "blocked");
    assert_eq!(blocked_task["active_run"], json!(run));
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    let state_events = task_state_events(&running, task).await;
    assert_eq!(task_states(&state_events), vec!["claimed", "blocked"]);
    assert_eq!(
        state_events[1].command, waits[0].command,
        "TaskStateChanged(Blocked) commits with RunWaiting(Takeover)"
    );
    assert_eq!(blocked_task["changed_seq"], json!(state_events[1].seq));

    // Take control keeps the Task blocked, including once the viewer claims the Screen.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    let accepted = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlDecide {
            run,
            request,
            take_control: true,
            handled: None,
        },
    )
    .await;
    assert_eq!(accepted["status"], "taking_control");
    assert_eq!(task_show(&mut socket, task).await["state"], "blocked");

    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected control claimed, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    assert_eq!(task_show(&mut socket, task).await["state"], "blocked");
    assert_eq!(
        task_states(&task_state_events(&running, task).await),
        vec!["claimed", "blocked"]
    );

    // I'm done moves Blocked -> Claimed in the same transaction as RunResumed(ControlRequestAccepted),
    // and the Run finishes cleanly with Completed.
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected control released, got {other:?}"),
    }
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let final_task = task_show(&mut socket, task).await;
    assert_eq!(final_task["state"], "in_progress");
    assert!(final_task["active_run"].is_null());

    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].data["reason"], "control_request_accepted");
    let state_events = task_state_events(&running, task).await;
    assert_eq!(
        task_states(&state_events),
        vec!["claimed", "blocked", "claimed", "in_progress"]
    );
    assert_eq!(
        state_events[2].command, resumed[0].command,
        "TaskStateChanged(Claimed) commits with RunResumed(ControlRequestAccepted)"
    );

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_task_control_request_not_now_withdrawal_and_restart_recovery_unblock_task() {
    let dir = tempfile::tempdir().unwrap();
    let (supervisor, tokens, supervisor_task) = worker_supervisor().await;
    let running = start_with_worker_config(
        test_home(dir.path()),
        0,
        Some(neha_space::workers::WorkerConfig::for_test(
            supervisor.clone(),
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let (mut socket, owner) = admin(&running, "").await;
    let (base, provider_task) = scripted_provider(vec![
        tool("request_control", json!({"reason": "Step one sign-in."})),
        tool("request_control", json!({"reason": "Step two sign-in."})),
        tool("request_control", json!({"reason": "Step three sign-in."})),
        text("recovered and completed"),
    ])
    .await;
    let (bot, _chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown_bot = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer = id_of(&shown_bot["computer"]["id"]);
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;

    let (task, _root, run) =
        create_assigned_task(&mut socket, group, bot, "three-step control").await;

    // 1. Not now transitions Blocked -> Claimed atomically with RunResumed(ControlRequestDeclined).
    let waiting = wait_status(&mut socket, run, "waiting").await;
    let first_request = id_of(&waiting["waiting"]["request"]);
    assert_eq!(task_show(&mut socket, task).await["state"], "blocked");
    let declined = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlDecide {
            run,
            request: first_request,
            take_control: false,
            handled: None,
        },
    )
    .await;
    assert_eq!(declined["status"], "declined");

    // 2. Accepting Take control without claiming, then releasing ("I'm done"), withdraws and
    // transitions Blocked -> Claimed atomically with RunResumed(ControlRequestDeclined).
    let second_request = loop {
        let shown = wait_status(&mut socket, run, "waiting").await;
        let candidate = id_of(&shown["waiting"]["request"]);
        if candidate != first_request {
            break candidate;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(task_show(&mut socket, task).await["state"], "blocked");
    command(
        &mut socket,
        Id::new(),
        CommandCall::ControlDecide {
            run,
            request: second_request,
            take_control: true,
            handled: None,
        },
    )
    .await;
    assert_eq!(task_show(&mut socket, task).await["state"], "blocked");
    let withdrawn = command(&mut socket, Id::new(), CommandCall::ControlRelease { bot }).await;
    assert_eq!(withdrawn["action"], "withdrawn");

    // 3. Accepting Take control, claiming the Screen, and restarting the Space recovers the Run
    // and moves Blocked -> Claimed atomically with RunResumed(ControlRequestAccepted), then completes.
    let third_request = loop {
        let shown = wait_status(&mut socket, run, "waiting").await;
        let candidate = id_of(&shown["waiting"]["request"]);
        if candidate != first_request && candidate != second_request {
            break candidate;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(task_show(&mut socket, task).await["state"], "blocked");
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ControlDecide {
            run,
            request: third_request,
            take_control: true,
            handled: None,
        },
    )
    .await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected control claimed before restart, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    assert_eq!(task_show(&mut socket, task).await["state"], "blocked");

    let root = running.server_home();
    viewer.close(None).await.ok();
    tokens.lock().unwrap().clear();
    socket.close(None).await.unwrap();
    device.close(None).await.ok();
    running.shutdown().await;

    let restarted = start_with_worker_config(
        test_home(&root),
        0,
        Some(neha_space::workers::WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let mut socket = open_socket(&restarted, &owner).await;
    let device = connect_worker(&restarted, &tokens, computer).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let final_task = task_show(&mut socket, task).await;
    assert_eq!(final_task["state"], "in_progress");
    assert!(final_task["active_run"].is_null());

    let resumed = run_events(&restarted, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 3);
    assert_eq!(resumed[0].data["reason"], "control_request_declined");
    assert_eq!(resumed[1].data["reason"], "control_request_declined");
    assert_eq!(resumed[2].data["reason"], "control_request_accepted");

    let state_events = task_state_events(&restarted, task).await;
    assert_eq!(
        task_states(&state_events),
        vec![
            "claimed",
            "blocked",
            "claimed",
            "blocked",
            "claimed",
            "blocked",
            "claimed",
            "in_progress",
        ]
    );
    assert_eq!(state_events[2].command, resumed[0].command);
    assert_eq!(state_events[4].command, resumed[1].command);
    assert_eq!(state_events[6].command, resumed[2].command);

    finish_worker(
        &mut socket,
        device,
        provider_task,
        supervisor_task,
        restarted,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_task_question_answered_by_group_message_unblocks_task() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "ask_user",
            json!({
                "text": "Which target environment?",
                "options": ["Staging", "Production"],
            }),
        ),
        text("Deploying to Staging."),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;

    let (task, root_message, run) =
        create_assigned_task(&mut socket, group, bot, "deploy build").await;
    wait_status(&mut socket, run, "waiting").await;

    let blocked = task_show(&mut socket, task).await;
    assert_eq!(blocked["state"], "blocked");
    let blocked_seq: Seq = serde_json::from_value(blocked["changed_seq"].clone()).unwrap();
    let requested = run_events(&running, run, EventKind::QuestionRequested).await;
    assert_eq!(requested.len(), 1);
    assert!(
        requested[0].data["expires_at"].is_null(),
        "Board Task Questions have no 30-minute unattended expiry"
    );

    // Answer the Question by sending a regular Group Thread Message (dispatch/send.rs).
    command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "Use Staging".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: Some(root_message),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;

    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let completed = task_show(&mut socket, task).await;
    assert_eq!(completed["state"], "in_progress");

    let decided = run_events(&running, run, EventKind::QuestionDecided).await;
    assert_eq!(decided.len(), 1);
    let state_events = task_state_events(&running, task).await;
    assert_eq!(
        task_states(&state_events),
        vec!["claimed", "blocked", "claimed", "in_progress"]
    );
    assert_eq!(
        state_events[2].command, decided[0].command,
        "TaskStateChanged(Claimed) commits in the same transaction as QuestionDecided via MessageSend"
    );
    assert!(state_events[2].seq > blocked_seq);

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_task_credential_request_blocks_saves_and_declines() {
    let (_dir, running, invite) = running().await;
    let (mut owner_socket, _owner_token) = admin(&running, &invite).await;
    let member_joined = join(&running, &invite, "member", "pw").await;
    let member_id = id_of(&member_joined["account"]["id"]);
    let member_token = member_joined["token"].as_str().unwrap().to_owned();
    let mut member_socket = open_socket(&running, &member_token).await;

    let (base, provider_task) = scripted_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "Deploy token",
                "purpose": "Push the package",
                "kind": "secret",
                "name": "deploy-token",
            }),
        ),
        text("published"),
        tool(
            "request_credential",
            json!({
                "label": "Signing key",
                "purpose": "Sign the artifact",
                "kind": "secret",
                "name": "signing-key",
            }),
        ),
        text("declined and continued"),
        tool(
            "request_credential",
            json!({
                "label": "Release key",
                "purpose": "Sign the release",
                "kind": "secret",
                "name": "release-key",
            }),
        ),
        text("used the grant"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut owner_socket, base).await;
    let group = create_group_with_bot(&mut owner_socket, bot, vec![member_id]).await;
    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::GroupGrantSet {
            group,
            principal: GroupPrincipal::User { id: member_id },
            role: GroupRole::Post,
        },
    )
    .await;

    // Task 1: VaultRequested -> Blocked; non-owner Group writer is forbidden; VaultSaved -> Claimed -> Completed.
    let (task_save, _root, run_save) =
        create_assigned_task(&mut owner_socket, group, bot, "publish package").await;
    let waiting = wait_status(&mut owner_socket, run_save, "waiting").await;
    let save_request = id_of(&waiting["vault_request"]);

    assert_eq!(
        task_show(&mut owner_socket, task_save).await["state"],
        "blocked"
    );
    let vault_reqs = run_events(&running, run_save, EventKind::VaultRequested).await;
    assert_eq!(vault_reqs.len(), 1);
    assert!(
        vault_reqs[0].data["expires_at"].is_null(),
        "Board Task Credential requests have no 30-minute unattended expiry"
    );
    let save_events = task_state_events(&running, task_save).await;
    assert_eq!(task_states(&save_events), vec!["claimed", "blocked"]);
    assert_eq!(save_events[1].command, vault_reqs[0].command);

    // Another Group member with Post cannot save or decline the Acting User's Credential request.
    let forbidden_save = try_command(
        &mut member_socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request: save_request,
            value: "not-allowed".to_owned().into(),
        },
    )
    .await
    .expect_err("only the Acting User may save a Credential request");
    assert_eq!(forbidden_save.0, ErrorCode::Forbidden);
    let forbidden_decline = try_command(
        &mut member_socket,
        Id::new(),
        CommandCall::VaultDecline {
            request: save_request,
        },
    )
    .await
    .expect_err("only the Acting User may decline a Credential request");
    assert_eq!(forbidden_decline.0, ErrorCode::Forbidden);

    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request: save_request,
            value: "tok-secret-123".to_owned().into(),
        },
    )
    .await;
    assert_eq!(
        wait_run(&mut owner_socket, run_save).await["status"],
        "succeeded"
    );
    assert_eq!(
        task_show(&mut owner_socket, task_save).await["state"],
        "in_progress"
    );
    let saved_events = live_record(&running)
        .await
        .into_iter()
        .filter(|event| {
            event.kind == EventKind::VaultSaved && event.data["request"] == json!(save_request)
        })
        .collect::<Vec<_>>();
    assert_eq!(saved_events.len(), 1);
    let save_state_events = task_state_events(&running, task_save).await;
    assert_eq!(
        task_states(&save_state_events),
        vec!["claimed", "blocked", "claimed", "in_progress"]
    );
    assert_eq!(save_state_events[2].command, saved_events[0].command);

    // Task 2: VaultRequested -> Blocked; VaultDeclined resumes the Run, which
    // answers its call with the refusal and completes the Task.
    let (task_decline, _root, run_decline) =
        create_assigned_task(&mut owner_socket, group, bot, "sign artifact").await;
    let waiting = wait_status(&mut owner_socket, run_decline, "waiting").await;
    let decline_request = id_of(&waiting["vault_request"]);
    assert_eq!(
        task_show(&mut owner_socket, task_decline).await["state"],
        "blocked"
    );

    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::VaultDecline {
            request: decline_request,
        },
    )
    .await;
    assert_eq!(
        wait_run(&mut owner_socket, run_decline).await["status"],
        "succeeded"
    );
    let completed_task = task_show(&mut owner_socket, task_decline).await;
    assert_eq!(completed_task["state"], "in_progress");
    assert!(completed_task["active_run"].is_null());

    let declined_events = run_events(&running, run_decline, EventKind::VaultDeclined).await;
    assert_eq!(declined_events.len(), 1, "the decline is recorded once");
    let finished_events = run_events(&running, run_decline, EventKind::RunFinished).await;
    let answers = run_events(&running, run_decline, EventKind::VaultAnswered).await;
    assert_eq!(answers.len(), 1, "the Bot reads the refusal");
    assert_eq!(
        answers[0].data["answer"],
        json!("The user declined to provide the credential \"signing-key\".")
    );
    let decline_state_events = task_state_events(&running, task_decline).await;
    // The decline resumes the Run: blocked becomes claimed in the decline's
    // own transaction, and the completion follows when the Run ends.
    assert_eq!(
        task_states(&decline_state_events),
        vec!["claimed", "blocked", "claimed", "in_progress"]
    );
    assert_eq!(
        decline_state_events[2].command, declined_events[0].command,
        "TaskStateChanged(Claimed) commits with VaultDeclined"
    );
    assert_eq!(decline_state_events[3].command, finished_events[0].command);

    // Task 3: VaultRequested -> Blocked; a grant of an entry the User already
    // holds resumes the Run the same way, in the grant's own transaction.
    let entry = save_secret(
        &mut owner_socket,
        "shared-release",
        "Shared release key",
        "Sign the release",
        "sk-granted-by-the-owner",
    )
    .await;
    // The entry is the User's, but the Bot may not read it by itself.
    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: None,
            hint: None,
            bots: Some(VaultBots::Chosen(Vec::new())),
            values: None,
            expected_bots: None,
        }),
    )
    .await;
    let (task_grant, _root, run_grant) =
        create_assigned_task(&mut owner_socket, group, bot, "sign the release").await;
    let waiting = wait_status(&mut owner_socket, run_grant, "waiting").await;
    let grant_request = id_of(&waiting["vault_request"]);
    assert_eq!(
        task_show(&mut owner_socket, task_grant).await["state"],
        "blocked"
    );
    let granted = command(
        &mut owner_socket,
        Id::new(),
        CommandCall::VaultSubmitScoped(neha::surface::VaultSubmission {
            request: grant_request,
            value: None,
            secrets: None,
            values: None,
            grant: Some(neha::surface::VaultGrant {
                entry,
                persistent: false,
            }),
            ephemeral: false,
        }),
    )
    .await;
    assert_eq!(granted["granted"], json!(true));
    assert_eq!(
        wait_run(&mut owner_socket, run_grant).await["status"],
        "succeeded"
    );
    assert_eq!(
        task_show(&mut owner_socket, task_grant).await["state"],
        "in_progress"
    );
    let granted_events: Vec<Event> = live_record(&running)
        .await
        .into_iter()
        .filter(|event| {
            event.kind == EventKind::VaultRequestGranted
                && event.data["request"] == json!(grant_request)
        })
        .collect();
    assert_eq!(granted_events.len(), 1);
    let grant_state_events = task_state_events(&running, task_grant).await;
    assert_eq!(
        task_states(&grant_state_events),
        vec!["claimed", "blocked", "claimed", "in_progress"]
    );
    assert_eq!(
        grant_state_events[2].command, granted_events[0].command,
        "TaskStateChanged(Claimed) commits with VaultRequestGranted"
    );

    member_socket.close(None).await.unwrap();
    owner_socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_task_space_management_approval_blocks_and_resolves() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tools(&[("load_tools", json!({"tools": ["space_create_bot"]}))]),
        tool("space_create_bot", json!({"name": "Created By Task"})),
        text("created the bot"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    make_primary_historically(&running, bot).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;

    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "create a bot").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert!(
        approval["expires_at"].is_null(),
        "Board Task Space management Approvals have no 30-minute unattended expiry"
    );

    assert_eq!(task_show(&mut socket, task).await["state"], "blocked");
    let requested = run_events(&running, run, EventKind::ApprovalRequested).await;
    let state_events = task_state_events(&running, task).await;
    assert_eq!(task_states(&state_events), vec!["claimed", "blocked"]);
    assert_eq!(
        state_events[1].command, requested[0].command,
        "TaskStateChanged(Blocked) commits with SpaceManagement ApprovalRequested"
    );

    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(task_show(&mut socket, task).await["state"], "in_progress");

    let decided = run_events(&running, run, EventKind::ApprovalDecided).await;
    let state_events = task_state_events(&running, task).await;
    assert_eq!(
        task_states(&state_events),
        vec!["claimed", "blocked", "claimed", "in_progress"]
    );
    assert_eq!(state_events[2].command, decided[0].command);

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_rule_never_covers_an_unattended_management_write() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tools(&[("load_tools", json!({"tools": ["space_create_bot"]}))]),
        tool("space_create_bot", json!({"name": "Unattended"})),
        text("created anyway"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    make_primary_historically(&running, bot).await;
    // An Allow rule the User wrote by hand must not answer a Run the Board
    // started: an unattended management write always asks.
    command(
        &mut socket,
        Id::new(),
        add_rule(
            bot,
            neha::record::RuleEffect::Allow,
            "space_create_bot",
            None,
            None,
        ),
    )
    .await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (_task, _root, run) = create_assigned_task(&mut socket, group, bot, "create a bot").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "space_management");
    assert!(
        approval["lasting_scope"].is_null(),
        "an unattended card offers no lasting answer: {approval}"
    );
    // A client that asks for a lasting answer anyway is refused before any
    // rule is written, and the card keeps waiting.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: id_of(&approval["approval"]),
            allow: true,
            lasting: true,
            outgoing_draft: None,
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("lasting") || message.contains("only allows this one time")),
        "{refused:?}"
    );
    assert!(
        approval_for_run(&mut socket, run).await["decided"].is_null(),
        "the refused answer leaves the card waiting"
    );
    let rules = live_record(&running)
        .await
        .into_iter()
        .filter(|event| {
            event.kind == EventKind::RuleAdded && event.data["tool"] == json!("space_create_bot")
        })
        .count();
    assert_eq!(rules, 1, "the manual rule is the only one");

    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn multiuser_group_board_task_credentials_and_control_request_boundaries() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut owner_socket, _owner_token) = admin(&running, &invite).await;
    let member_joined = join(&running, &invite, "member", "pw").await;
    let member_id = id_of(&member_joined["account"]["id"]);
    let member_token = member_joined["token"].as_str().unwrap().to_owned();
    let mut member_socket = open_socket(&running, &member_token).await;

    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "request_credential",
            json!({
                "label": "Member token",
                "purpose": "Push member release",
                "kind": "secret",
                "name": "member-release-token",
            }),
        ),
        text("saved member secret"),
        tool(
            "request_credential",
            json!({
                "label": "Second secret",
                "purpose": "Sign member build",
                "kind": "secret",
                "name": "member-sign-key",
            }),
        ),
        tool(
            "request_control",
            json!({"reason": "Should not be offered to non-owner"}),
        ),
        text("continued without takeover"),
    ])
    .await;
    let (bot, _chat, device) = worker_bot(&mut owner_socket, &running, &tokens, base, true).await;

    // Confirm User A's Bot is owner_only (User B has no direct Bot access).
    let bot_hidden = try_command(&mut member_socket, Id::new(), CommandCall::BotShow { bot })
        .await
        .expect_err("member has no direct access to owner_only Bot");
    assert_eq!(bot_hidden.0, ErrorCode::NotFound);

    // User A creates a Group with User B (Post) and attaches a Board whose claimant is the Bot.
    let group = create_group_with_bot(&mut owner_socket, bot, vec![member_id]).await;
    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::GroupGrantSet {
            group,
            principal: GroupPrincipal::User { id: member_id },
            role: GroupRole::Post,
        },
    )
    .await;
    let board = id_of(
        &command(
            &mut owner_socket,
            Id::new(),
            CommandCall::BoardCreate {
                description: None,
                name: "Shared Board".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                public: false,
                claimants: vec![bot],
                tags: Vec::new(),
            },
        )
        .await["board"],
    );
    crate::legacy_attachment(&running, group, board).await;

    // Helper: User B creates a Task claimed by User A's owner_only claimant Bot via the Board.
    // Reads the Run ID from the `claimed` TaskStateChanged event so a fast-completing Task
    // (whose `active_run` has already cleared to null) is still observed deterministically.
    let create_member_task = async |member_socket: &mut Socket, text: &str| -> (Id, Id) {
        let created = command(
            member_socket,
            Id::new(),
            CommandCall::TaskCreate {
                group,
                title: None,
                text: text.to_owned(),
                state: None,
                start_run: None,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            },
        )
        .await;
        let task = id_of(&created["task"]);
        let run = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let events = task_state_events(&running, task).await;
                if let Some(claimed) = events
                    .iter()
                    .find(|event| event.data["state"] == json!("claimed"))
                {
                    break id_of(&claimed.data["run"]);
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("Board claimant Bot claims User B's Task");
        (task, run)
    };

    // 1. User B's Task requests a Credential: User A (Bot owner) gets Forbidden, while User B
    // (Acting User / Task owner, without direct Bot access) can save it and unblock the Task.
    let (task_save, run_save) = create_member_task(&mut member_socket, "ship member release").await;
    let waiting = wait_status(&mut member_socket, run_save, "waiting").await;
    let save_request = id_of(&waiting["vault_request"]);
    assert_eq!(
        task_show(&mut member_socket, task_save).await["state"],
        "blocked"
    );

    let owner_save = try_command(
        &mut owner_socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request: save_request,
            value: "wrong-owner".to_owned().into(),
        },
    )
    .await
    .expect_err("Bot owner cannot save another Acting User's Credential request");
    assert_eq!(owner_save.0, ErrorCode::Forbidden);
    let owner_decline = try_command(
        &mut owner_socket,
        Id::new(),
        CommandCall::VaultDecline {
            request: save_request,
        },
    )
    .await
    .expect_err("Bot owner cannot decline another Acting User's Credential request");
    assert_eq!(owner_decline.0, ErrorCode::Forbidden);

    command(
        &mut member_socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request: save_request,
            value: "member-secret-value".to_owned().into(),
        },
    )
    .await;
    assert_eq!(
        wait_run(&mut member_socket, run_save).await["status"],
        "succeeded"
    );
    assert_eq!(
        task_show(&mut member_socket, task_save).await["state"],
        "in_progress"
    );

    // 2. User B declines a Credential request on User A's owner_only claimant Bot.
    // The decline ends the Card, not the Run: the Bot reads the refusal and the
    // Task completes.
    let (task_decline, run_decline) =
        create_member_task(&mut member_socket, "sign member build").await;
    let waiting = wait_status(&mut member_socket, run_decline, "waiting").await;
    let decline_request = id_of(&waiting["vault_request"]);
    assert_eq!(
        task_show(&mut member_socket, task_decline).await["state"],
        "blocked"
    );

    command(
        &mut member_socket,
        Id::new(),
        CommandCall::VaultDecline {
            request: decline_request,
        },
    )
    .await;
    assert_eq!(
        wait_run(&mut member_socket, run_decline).await["status"],
        "succeeded"
    );
    let completed_task = task_show(&mut member_socket, task_decline).await;
    assert_eq!(completed_task["state"], "in_progress");
    assert!(completed_task["active_run"].is_null());

    // 3. Hosted request_control is NOT offered to non-owner User B (so User B cannot be
    // stranded in an unclaimable Control request).
    let requests_before = recorded.lock().unwrap().len();
    let (task_takeover, run_takeover) =
        create_member_task(&mut member_socket, "use hosted screen").await;
    assert_eq!(
        wait_run(&mut member_socket, run_takeover).await["status"],
        "succeeded"
    );
    assert_eq!(
        task_show(&mut member_socket, task_takeover).await["state"],
        "in_progress"
    );
    assert_eq!(
        task_states(&task_state_events(&running, task_takeover).await),
        vec!["claimed", "in_progress"],
        "refused request_control must not block the Task"
    );
    assert!(
        run_events(&running, run_takeover, EventKind::RunWaiting)
            .await
            .is_empty(),
        "unoffered request_control writes no RunWaiting"
    );
    let offered_tools: Vec<String> = {
        let requests = recorded.lock().unwrap();
        let req = &requests[requests_before];
        req["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["function"]["name"].as_str().map(ToOwned::to_owned))
            .collect()
    };
    assert!(
        offered_tools.iter().any(|name| name == "screenshot"),
        "Hosted screen tools stay offered: {offered_tools:?}"
    );
    assert!(
        !offered_tools.iter().any(|name| name == "request_control"),
        "Hosted request_control must not be offered to a non-owner Acting User: {offered_tools:?}"
    );

    member_socket.close(None).await.unwrap();
    finish_worker(
        &mut owner_socket,
        device,
        provider_task,
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_task_holds_settlement_for_parallel_subagents_and_a_child_approval() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    // The parent spawns two children in one step, then holds its next turn.
    // Each child asks before its shell runs, and every later turn is a silent
    // success, so the delivery Runs settle the Task without extra script.
    let (base, provider_task, gates, _child_gates, _recorded) = subagent_gated_provider(
        vec![
            tools(&[
                (
                    neha_loop::tools::SUBAGENT_SPAWN,
                    json!({"title": "A", "prompt": "Find A"}),
                ),
                (
                    neha_loop::tools::SUBAGENT_SPAWN,
                    json!({"title": "B", "prompt": "Find B"}),
                ),
            ]),
            hold("the parent finished its turn"),
            text("settled"),
        ],
        vec![
            tool("shell", json!({"command": "printf child-a"})),
            tool("shell", json!({"command": "printf child-b"})),
            text(neha_loop::silent::NO_REPLY),
        ],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    // The User asks before any shell action, so a child's shell becomes a card.
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) =
        create_assigned_task(&mut socket, group, bot, "research two leads").await;
    let dependent = id_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::TaskCreate {
                group,
                title: None,
                text: "use the findings".to_owned(),
                state: None,
                start_run: None,
                assignee: Some(bot),
                tags: Vec::new(),
                needs: vec![task],
                file_ids: None,
                source_chat: None,
            },
        )
        .await["task"],
    );

    let children = wait_for_subagents(&running, group, 2).await;
    let mut approvals = Vec::new();
    for _ in 0..WAIT_STEPS {
        let pending = approvals_in(&mut socket, None)
            .await
            .into_iter()
            .filter(|view| {
                children
                    .contains(&serde_json::from_value::<Id>(view["run"].clone()).expect("a run id"))
            })
            .collect::<Vec<_>>();
        if pending.len() == 2 {
            approvals = pending;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        approvals.len(),
        2,
        "both children ask before they run shell"
    );

    // A child's card blocks the Task and never becomes its binding.
    let blocked = wait_task_state(&mut socket, task, "blocked").await;
    assert_eq!(blocked["active_run"], json!(run));
    for approval in &approvals {
        assert!(
            approval["expires_at"].is_null(),
            "a Board Task Subagent's Approval has no unattended expiry: {approval}"
        );
    }

    // The parent ends while both children wait: the Task keeps its claim and
    // the parent Run's binding.
    gates[0].open();
    wait_status(&mut socket, run, "succeeded").await;
    let still = task_show(&mut socket, task).await;
    assert_eq!(still["state"], "blocked");
    assert_eq!(
        still["active_run"],
        json!(run),
        "the ended parent Run keeps the binding while children wait"
    );

    // One answer leaves the other child's card pending: the Task stays blocked.
    decide_approval(&mut socket, id_of(&approvals[0]["approval"]), true, false).await;
    assert_eq!(
        task_show(&mut socket, task).await["state"],
        "blocked",
        "one answered card does not reclaim the Task while a child still waits"
    );

    // The last answer reclaims it, and the deliveries settle it.
    decide_approval(&mut socket, id_of(&approvals[1]["approval"]), true, false).await;
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));
    let state_events = task_state_events(&running, task).await;
    let states = task_states(&state_events);
    assert_eq!(states.first(), Some(&"claimed"));
    assert!(states.contains(&"blocked"));
    assert_eq!(states.last(), Some(&"in_progress"));
    let claimed_runs: Vec<Option<Id>> = state_events
        .iter()
        .filter(|event| event.data["state"] == json!("claimed"))
        .map(|event| serde_json::from_value(event.data["run"].clone()).ok())
        .collect();
    assert!(
        claimed_runs.contains(&Some(run)),
        "the parent Run keeps the binding through the child cards"
    );
    assert!(
        claimed_runs.iter().flatten().any(|bound| *bound != run),
        "a delivery Run takes the settlement over before the end"
    );
    let settled = state_events.last().expect("the Task settled");
    assert_eq!(settled.data["run"], json!(null));

    // Only explicit completion unlocks the Task that waited for it.
    assert_eq!(
        task_show(&mut socket, dependent).await["state"],
        "waiting",
        "an in-progress upstream does not unlock its dependent"
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::TaskComplete {
            task,
            summary: None,
        },
    )
    .await;
    let dependent = wait_task_state(&mut socket, dependent, "in_progress").await;
    assert_eq!(dependent["active_run"], json!(null));

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_assigned_board_task_runs_even_when_its_bot_is_not_a_claimant() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider) = scripted_provider(vec![text("assigned work")]).await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    // The Board filters unassigned claimants by the `ops` tag; an assignee
    // runs its Task whatever the labels and whatever the claimant list says.
    let board = standalone_board(&mut socket, vec![bot], vec![], vec!["ops".to_owned()]).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "report".to_owned(),
            state: None,
            start_run: None,
            assignee: Some(bot),
            tags: vec!["other".to_owned()],
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    // Only a Run the Board scheduled can move the Task to `completed`.
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["state"], "in_progress");
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_grant_a_claimant_or_a_tag_change_wakes_a_ready_board_task() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider) =
        scripted_provider(vec![text("first"), text("second"), text("third")]).await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let claimant_board = standalone_board(&mut socket, vec![bot], vec![], vec![]).await;
    let grant_board = standalone_board(&mut socket, vec![], vec![bot], vec![]).await;
    let tag_board =
        standalone_board(&mut socket, vec![bot], vec![bot], vec!["ops".to_owned()]).await;
    let create = |board: Id, tags: Vec<String>| CommandCall::TaskCreate {
        group: board,
        title: None,
        text: "work".to_owned(),
        state: None,
        start_run: None,
        assignee: None,
        tags,
        needs: Vec::new(),
        file_ids: None,
        source_chat: None,
    };
    let claimant_task =
        id_of(&command(&mut socket, Id::new(), create(claimant_board, Vec::new())).await["task"]);
    let grant_task =
        id_of(&command(&mut socket, Id::new(), create(grant_board, Vec::new())).await["task"]);
    let tag_task =
        id_of(&command(&mut socket, Id::new(), create(tag_board, Vec::new())).await["task"]);
    for task in [claimant_task, grant_task, tag_task] {
        assert_eq!(
            task_show(&mut socket, task).await["state"],
            "ready",
            "the Task waits for the candidate set it is not in"
        );
    }

    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardUpdate {
            description: None,
            clear_description: false,
            board: claimant_board,
            name: None,
            claimants: Some(vec![bot]),
            tags: None,
        },
    )
    .await;
    wait_task_state(&mut socket, claimant_task, "in_progress").await;

    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardGrantSet {
            board: grant_board,
            principal: GroupPrincipal::Bot { id: bot },
            role: GroupRole::Post,
        },
    )
    .await;
    wait_task_state(&mut socket, grant_task, "in_progress").await;

    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardUpdate {
            description: None,
            clear_description: false,
            board: tag_board,
            name: None,
            claimants: None,
            tags: Some(Vec::new()),
        },
    )
    .await;
    wait_task_state(&mut socket, tag_task, "in_progress").await;

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Creates an unassigned Task and checks the Board could not claim it yet.
async fn ready_task(socket: &mut Socket, board: Id, text: &str) -> Id {
    let created = command(
        socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: text.to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    assert_eq!(
        task_show(socket, task).await["state"],
        "ready",
        "the Board's only claimant is busy, so the Task waits"
    );
    task
}

/// Returns the Bots that claimed one Task, in record order.
async fn claimers(running: &Running, task: Id) -> Vec<Value> {
    task_state_events(running, task)
        .await
        .iter()
        .filter(|event| event.data["state"] == json!("claimed"))
        .map(|event| event.data["bot"].clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claimant_busy_elsewhere_claims_the_ready_task_once_its_run_ends() {
    #[derive(Debug)]
    enum Busy {
        ChatAnswers,
        ChatStopped,
        OtherBoard,
    }
    for busy in [Busy::ChatAnswers, Busy::ChatStopped, Busy::OtherBoard] {
        let (_dir, running, invite) = running().await;
        let (mut socket, _owner) = admin(&running, &invite).await;
        // Fill all 3 concurrent Main slots (default `max_concurrent_runs_per_bot = 3`)
        // in other Conversations so the target Board's Task waits at the cap
        // until one of those Runs finishes or is stopped.
        let (base, provider, gates, recorded) = gated_provider(vec![
            hold("slot 1 done"),
            hold("slot 2 done"),
            hold("slot 3 done"),
            text("board work done"),
        ])
        .await;
        let (bot, chat, _) = tool_bot(&mut socket, base).await;
        let board = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;
        let other_a = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;
        let other_b = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;
        // Start slot 1 (the Run we will finish or stop) in Chat or a third Board.
        let elsewhere = match busy {
            Busy::ChatAnswers | Busy::ChatStopped => {
                run_of(&submit(&mut socket, chat, "hello", None).await)
            }
            Busy::OtherBoard => {
                let other_c = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;
                create_task_claimed(&mut socket, other_c, None, "slot 1")
                    .await
                    .2
            }
        };
        wait_status(&mut socket, elsewhere, "running").await;
        wait_for_requests(&recorded, 1).await;
        // Fill slots 2 and 3 on two other Boards.
        let slot2 = create_task_claimed(&mut socket, other_a, None, "slot 2")
            .await
            .2;
        wait_status(&mut socket, slot2, "running").await;
        wait_for_requests(&recorded, 2).await;
        let slot3 = create_task_claimed(&mut socket, other_b, None, "slot 3")
            .await
            .2;
        wait_status(&mut socket, slot3, "running").await;
        wait_for_requests(&recorded, 3).await;

        let task = ready_task(&mut socket, board, "fourth").await;
        match busy {
            Busy::ChatStopped => {
                command(
                    &mut socket,
                    Id::new(),
                    CommandCall::RunStop { run: elsewhere },
                )
                .await;
                gates[0].open();
            }
            Busy::ChatAnswers | Busy::OtherBoard => {
                gates[0].open();
                wait_status(&mut socket, elsewhere, "succeeded").await;
            }
        }
        wait_task_state(&mut socket, task, "in_progress").await;
        assert_eq!(
            claimers(&running, task).await,
            [json!(bot)],
            "{busy:?}: the freed claimant takes the Task without another Board event"
        );
        gates[1].open();
        gates[2].open();
        provider.abort();
        socket.close(None).await.unwrap();
        running.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_claims_a_ready_task_for_an_idle_claimant() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider) = scripted_provider(vec![text("board work done")]).await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let board = standalone_board(&mut socket, vec![bot], Vec::new(), Vec::new()).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "report".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    // The claimant joins, but the crash takes the scheduling pass with it.
    neha_space::test_support::commands::fail_board_schedule_for_test(board);
    let added = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BoardUpdate {
            description: None,
            clear_description: false,
            board,
            name: None,
            claimants: Some(vec![bot]),
            tags: None,
        },
    )
    .await;
    assert!(added.is_err(), "the claimant update commits unscheduled");
    let shown = task_show(&mut socket, task).await;
    assert_eq!(shown["state"], "ready");
    assert_eq!(shown["active_run"], json!(null));

    let (running, mut socket) = restart_board_space(running, socket).await;
    wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(claimers(&running, task).await, [json!(bot)]);
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_released_task_goes_to_an_idle_claimant_while_its_run_continues() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, gates, _recorded, script) = gated_provider_with_script(vec![
        hold_tool(neha_loop::tools::TASK_LIST, json!({})),
        text("replaced by the release below"),
        hold("the releasing Run keeps working"),
        text("the other claimant finished"),
    ])
    .await;
    let (first, _, _) = tool_bot(&mut socket, base).await;
    let (second, _, _) = hosted_bot(&mut socket).await;
    let board = standalone_board(
        &mut socket,
        vec![first, second],
        vec![first, second],
        Vec::new(),
    )
    .await;
    let (task, _root, run) = create_task_claimed(&mut socket, board, None, "report").await;
    let holder = task_show(&mut socket, task).await["claimed_by"].clone();
    let other = if holder == json!(first) {
        second
    } else {
        first
    };
    script.lock().unwrap()[1] = ScriptedReply::Tool {
        name: neha_loop::tools::TASK_RELEASE.to_owned(),
        arguments: json!({"task": task}),
    };
    gates[0].open();
    wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(
        claimers(&running, task).await,
        [holder, json!(other)],
        "the idle claimant takes the released Task at once"
    );
    assert_eq!(
        show_run(&mut socket, run).await["status"],
        "running",
        "the releasing Run is still working"
    );
    gates[1].open();
    wait_status(&mut socket, run, "succeeded").await;
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_an_assigned_bot_clears_its_board_task_for_a_claimant() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 1\n").await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    // Both Bots use the Space's Model, so one scripted Provider answers both.
    let (base, provider, gates, recorded) =
        gated_provider(vec![hold("busy"), text("rescued")]).await;
    let (victim, _victim_chat, _) = tool_bot(&mut socket, base).await;
    let (rescuer, _, _) = hosted_bot(&mut socket).await;
    let board = standalone_board(
        &mut socket,
        vec![victim, rescuer],
        vec![victim, rescuer],
        vec![],
    )
    .await;
    // With `max_concurrent_runs_per_bot = 1`, a Bot already working a Task on
    // this Board cannot claim a second Task, so its second assigned Task waits
    // on it.
    let (_, _, busy) = create_task_claimed(&mut socket, board, Some(victim), "hold").await;
    wait_status(&mut socket, busy, "running").await;
    wait_for_requests(&recorded, 1).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "victim work".to_owned(),
            state: None,
            start_run: None,
            assignee: Some(victim),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    let waiting = task_show(&mut socket, task).await;
    assert_eq!(waiting["state"], "ready");
    assert_eq!(waiting["assignee"], json!(victim));

    command(
        &mut socket,
        Id::new(),
        CommandCall::BotDelete { bot: victim },
    )
    .await;
    // The delete stops the held Run; release its Provider request so the
    // Space Computer can serve the claimant's Run.
    gates[0].open();
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(
        completed["assignee"],
        json!(null),
        "the deleted Bot is no longer the assignee"
    );
    assert!(
        task_state_events(&running, task).await.iter().any(|event| {
            event.data["state"] == json!("claimed") && event.data["bot"] == json!(rescuer)
        }),
        "an idle claimant takes the released Task"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BoardShow { board }).await;
    assert!(
        !shown["claimants"]
            .as_array()
            .unwrap()
            .contains(&json!(victim))
    );
    assert!(
        !shown["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|grant| grant["member"]["id"] == json!(victim))
    );

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_bot_deletion_still_wakes_its_board() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 1\n").await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, gates, recorded) =
        gated_provider(vec![hold("victim"), hold("rescuer"), text("rescued")]).await;
    let (victim, _victim_chat, _) = tool_bot(&mut socket, base).await;
    let (rescuer, _rescuer_chat, _) = hosted_bot(&mut socket).await;
    let board = standalone_board(
        &mut socket,
        vec![victim, rescuer],
        vec![victim, rescuer],
        vec![],
    )
    .await;
    // With `max_concurrent_runs_per_bot = 1`, both Bots hold their single
    // slot, so a third assigned Task has no eligible Bot and stays ready.
    // Wait for the victim to take gates[0] before starting the rescuer on gates[1].
    let (_, _, victim_run) =
        create_task_claimed(&mut socket, board, Some(victim), "hold victim").await;
    wait_status(&mut socket, victim_run, "running").await;
    wait_for_requests(&recorded, 1).await;
    let (_, _, rescuer_run) =
        create_task_claimed(&mut socket, board, Some(rescuer), "hold rescuer").await;
    wait_status(&mut socket, rescuer_run, "running").await;
    wait_for_requests(&recorded, 2).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "victim work".to_owned(),
            state: None,
            start_run: None,
            assignee: Some(victim),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    assert_eq!(task_show(&mut socket, task).await["state"], "ready");

    let command_id = Id::new();
    command(
        &mut socket,
        command_id,
        CommandCall::BotDelete { bot: victim },
    )
    .await;
    // The deletion's own scheduling found the rescuer busy.
    assert_eq!(task_show(&mut socket, task).await["state"], "ready");
    gates[1].open();
    wait_status(&mut socket, rescuer_run, "succeeded").await;
    // A retry of the recorded deletion repeats its scheduling tail.
    command(
        &mut socket,
        command_id,
        CommandCall::BotDelete { bot: victim },
    )
    .await;
    wait_task_state(&mut socket, task, "in_progress").await;

    gates[0].open();
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_legacy_attached_board_still_honors_its_tag_filter() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider) = scripted_provider(vec![text("legacy match")]).await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let board = id_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::BoardCreate {
                description: None,
                name: "Legacy Board".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                claimants: vec![bot],
                tags: vec!["ops".to_owned()],
                public: false,
            },
        )
        .await["board"],
    );
    crate::legacy_attachment(&running, group, board).await;
    let create = |text: &str, tags: Vec<String>| CommandCall::TaskCreate {
        group,
        title: None,
        text: text.to_owned(),
        state: None,
        start_run: None,
        assignee: None,
        tags,
        needs: Vec::new(),
        file_ids: None,
        source_chat: None,
    };
    let mismatched = id_of(
        &command(
            &mut socket,
            Id::new(),
            create("keep waiting", vec!["other".to_owned()]),
        )
        .await["task"],
    );
    let shown = task_show(&mut socket, mismatched).await;
    assert_eq!(
        shown["state"], "ready",
        "the attached Board's tag filter still applies"
    );
    assert_eq!(shown["active_run"], json!(null));

    // The same path still claims a Task whose labels match, so the refusal
    // above is the tag filter rather than a disabled scheduler.
    let matching = id_of(
        &command(
            &mut socket,
            Id::new(),
            create("legacy work", vec!["ops".to_owned()]),
        )
        .await["task"],
    );
    wait_task_state(&mut socket, matching, "in_progress").await;
    assert_eq!(task_show(&mut socket, mismatched).await["state"], "ready");

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_committed_board_update_wakes_its_task_when_the_retry_runs() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider) = scripted_provider(vec![text("woken by retry")]).await;
    let (bot, _, _) = tool_bot(&mut socket, base).await;
    let board = standalone_board(&mut socket, vec![bot], vec![], vec![]).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "wait for retry".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    assert_eq!(task_show(&mut socket, task).await["state"], "ready");

    // The command commits its BoardUpdated, then its follow-up scheduling
    // fails. The retry replays the record and must repeat that tail.
    neha_space::test_support::commands::fail_board_schedule_for_test(board);
    let command_id = Id::new();
    let update = || CommandCall::BoardUpdate {
        description: None,
        clear_description: false,
        board,
        name: None,
        claimants: Some(vec![bot]),
        tags: None,
    };
    let first = try_command(&mut socket, command_id, update()).await;
    assert!(
        first.is_err(),
        "the Board schedule failed after the command committed"
    );
    command(&mut socket, command_id, update()).await;
    wait_task_state(&mut socket, task, "in_progress").await;

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_results_never_reach_the_channel_while_answerable_waiting_cards_pass() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider) = scripted_provider(vec![
        text("chat answer"),
        tool(
            neha_loop::tools::ASK_USER,
            json!({"text": "Approve?", "options": ["yes", "no"]}),
        ),
        tool(
            neha_loop::tools::ASK_USER,
            json!({"text": "Chat question?", "options": ["yes", "no"]}),
        ),
    ])
    .await;
    let (bot, chat, _) = tool_bot(&mut socket, base).await;
    let server = neha_space::test_support::server::server_for_test(&running);

    // A private Chat result still resolves, so the result refusal below is
    // about the Conversation, not about the delivery code being idle.
    let sent = submit(&mut socket, chat, "chat work", None).await;
    let chat_run = run_of(&sent);
    wait_status(&mut socket, chat_run, "succeeded").await;
    let events = live_record(&running).await;
    let finished = events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(chat_run))
        .expect("the Chat Run ends");
    let data: RunFinished = serde_json::from_value(finished.data.clone()).unwrap();
    assert_eq!(
        neha_space::server::channel_outbound::finished_run_for_test(server, &data).await,
        Some((chat, bot))
    );

    let board = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;
    let (task, _root, run) = create_task_claimed(&mut socket, board, None, "ask the owner").await;
    wait_status(&mut socket, run, "waiting").await;

    let events = live_record(&running).await;
    let waiting = events
        .iter()
        .find(|event| {
            event.kind == EventKind::QuestionRequested && event.data["chat"] == json!(board)
        })
        .expect("the Board Task asks a Question");
    assert!(
        neha_space::server::channel_outbound::deliver_waiting_for_test(server, waiting).await,
        "the waiting permission gate admits a Board Question for its answerable owner"
    );

    // A private Chat waiting card passes the same gate.
    let sent = submit(&mut socket, chat, "chat question", None).await;
    let chat_question = run_of(&sent);
    wait_status(&mut socket, chat_question, "waiting").await;
    let events = live_record(&running).await;
    let waiting = events
        .iter()
        .find(|event| {
            event.kind == EventKind::QuestionRequested && event.data["chat"] == json!(chat)
        })
        .expect("the Chat Run asks a Question");
    assert!(
        neha_space::server::channel_outbound::deliver_waiting_for_test(server, waiting).await,
        "the gate admits a private Chat Question for its acting User"
    );

    command(&mut socket, Id::new(), CommandCall::TaskCancel { task }).await;
    wait_status(&mut socket, run, "cancelled").await;
    let events = live_record(&running).await;
    let finished = events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run))
        .expect("the cancelled Board Run ends");
    let data: RunFinished = serde_json::from_value(finished.data.clone()).unwrap();
    assert!(
        neha_space::server::channel_outbound::finished_run_for_test(server, &data)
            .await
            .is_none(),
        "a Board Run's result never reaches the channel"
    );

    command(
        &mut socket,
        Id::new(),
        CommandCall::RunStop { run: chat_question },
    )
    .await;

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Waits until the scripted Provider has received `count` requests, so a test
/// releases a paused child only after a parent's request is in flight.
async fn wait_for_requests(recorded: &std::sync::Arc<std::sync::Mutex<Vec<Value>>>, count: usize) {
    for _ in 0..500 {
        if recorded.lock().unwrap().len() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the Provider received fewer than {count} requests");
}

/// Makes the Bot ask before its shell runs, so a child's shell becomes a card.
async fn ask_before_shell(socket: &mut Socket, bot: Id) {
    command(
        socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
}

/// Whether a card still waits for a person.
async fn card_waits(socket: &mut Socket, approval: Id) -> bool {
    approvals_in(socket, None)
        .await
        .iter()
        .any(|view| view["approval"] == json!(approval))
}

/// Asserts that a Task settled with its parent's end while a child's card was
/// pending: the child and its card close in the same transaction, and no lane
/// or delivery is left behind.
async fn assert_settled_over_a_child_card(
    running: &Running,
    socket: &mut Socket,
    task: Id,
    run: Id,
    child: Id,
    card: &Value,
    state: &str,
) {
    assert_eq!(
        wait_status(socket, child, "cancelled").await["status"],
        "cancelled"
    );
    let events = live_record(running).await;
    let parent_end = events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunFinished
                && event.data["run"] == json!(run)
                && event.data["status"] != json!("succeeded")
        })
        .expect("the parent Run ended");
    let child_end = events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(child))
        .expect("the child Run ended");
    let transition = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskStateChanged
                && event.data["task"] == json!(task)
                && event.data["state"] == json!(state)
        })
        .expect("the Task settled");
    assert_eq!(
        child_end.command, parent_end.command,
        "the child ends in the transaction that ended its parent"
    );
    assert_eq!(
        transition.command, parent_end.command,
        "the Task settles in the transaction that ended its parent"
    );
    assert!(
        transition.data.get("run").is_none_or(Value::is_null),
        "the settlement releases the binding"
    );
    let settled = task_show(socket, task).await;
    if state == "ready" {
        // Ending the parent also ends its child, so the Bot can become free
        // and the Board may immediately claim the still-ready Task again and
        // carry it on. The stopped binding is released and never comes back.
        assert_ne!(
            settled["active_run"],
            json!(run),
            "the stopped binding is no longer the Task's active Run"
        );
        if settled["state"] == json!("ready") {
            assert_eq!(settled["active_run"], json!(null));
        }
    } else {
        assert_eq!(settled["state"], json!(state));
        assert_eq!(settled["active_run"], json!(null));
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RunFinished)
            .filter(|event| event.data["run"] == json!(child))
            .count(),
        1,
        "the child ends once"
    );
    assert!(
        !card_waits(socket, id_of(&card["approval"])).await,
        "the card of a cancelled child closes with the Task"
    );
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            !state
                .runs
                .values()
                .any(|run| run.subagent.is_some() && run.status.is_active()),
            "no Subagent lane outlives the settled Task"
        );
    }
    assert!(
        !live_record(running)
            .await
            .iter()
            .any(|event| event.kind == EventKind::RunQueued
                && event.data["origin"] == json!("subagent_delivery")),
        "a settled Task queues no delivery"
    );
}

/// Drives a Task until its child's Approval Card is the only wait left: the
/// parent keeps working, and the child's start waits until the parent's next
/// request reached the Provider.
async fn block_on_the_childs_card(
    running: &Running,
    socket: &mut Socket,
    recorded: &std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
    gates: &[Gate],
    bot: Id,
    group: Id,
) -> (Id, Id, Id, Value) {
    let (task, _root, run) = create_assigned_task(socket, group, bot, "research X").await;
    wait_status(socket, run, "running").await;
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    reach_start_pause(&child_pause).await;
    // The parent's next request is in flight and held, so the child's first
    // request can never take its place in the script.
    wait_for_requests(recorded, 2).await;
    child_pause.release();
    gates[2].open();
    let child = wait_for_subagents(running, group, 1).await[0];
    let card = child_approval(socket, child).await;
    let blocked = wait_task_state(socket, task, "blocked").await;
    assert_eq!(blocked["active_run"], json!(run));
    (task, run, child, card)
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_parent_pauses_a_task_blocked_on_its_childs_card() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        hold("the parent still works"),
        hold_tool("shell", json!({"command": "printf child"})),
        text(neha_loop::silent::NO_REPLY),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    ask_before_shell(&mut socket, bot).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, run, child, card) =
        block_on_the_childs_card(&running, &mut socket, &recorded, &gates, bot, group).await;

    // The Task owner stops the parent while the child's card has no answer.
    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    assert_settled_over_a_child_card(&running, &mut socket, task, run, child, &card, "paused")
        .await;
    let state_events = task_state_events(&running, task).await;
    let states = task_states(&state_events);
    assert_eq!(
        states,
        vec!["claimed", "blocked", "paused"],
        "the Task pauses and waits for the User to continue"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_parent_fails_a_task_blocked_on_its_childs_card() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        hold_stream_error("server_error", "the provider stopped"),
        hold_tool("shell", json!({"command": "printf child"})),
        // Any later request fails the same way, so a retried parent cannot
        // succeed by reading the child's reply.
        ScriptedReply::StreamError {
            code: "server_error".to_owned(),
            message: "the provider stopped".to_owned(),
        },
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    ask_before_shell(&mut socket, bot).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, run, child, card) =
        block_on_the_childs_card(&running, &mut socket, &recorded, &gates, bot, group).await;

    // The parent's in-flight request fails on its own while the child's card
    // has no answer.
    gates[1].open();
    assert_eq!(
        wait_status(&mut socket, run, "failed").await["status"],
        "failed"
    );
    assert_settled_over_a_child_card(&running, &mut socket, task, run, child, &card, "failed")
        .await;
    assert_eq!(
        task_states(&task_state_events(&running, task).await),
        vec!["claimed", "blocked", "failed"],
        "the Task fails without a reclaim on the way"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// The subagent id behind one child Run.
async fn subagent_of(running: &Running, child: Id) -> Id {
    for _ in 0..500 {
        {
            let state = running.test_fields().state.read().unwrap();
            if let Some(subagent) = state.runs.get(&child).and_then(|run| run.subagent) {
                return subagent;
            }
        }
        let mut replayed = neha_record::state::ReplayState::default();
        running
            .test_fields()
            .store
            .replay(&mut replayed)
            .await
            .unwrap();
        if let Some(subagent) = replayed.run_record(child).and_then(|run| run.subagent) {
            return subagent;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("no Subagent appeared for run {child}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_a_board_task_claimed_until_its_subagent_delivers() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
            text("still working"),
        ],
        vec![hold("the child finished")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    wait_status(&mut socket, run, "succeeded").await;
    let claimed = task_show(&mut socket, task).await;
    assert_eq!(claimed["state"], "claimed");
    assert_eq!(claimed["active_run"], json!(run));

    // Restart the Space while the child still runs. The Task is not done.
    let home = running.test_fields().home.clone();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let running = crate::start(home, 0).await.unwrap();
    let token = login_client(&running, "Ada", "cli", "restart-hold").await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut socket = open_socket(&running, &token).await;

    let held = task_show(&mut socket, task).await;
    assert_eq!(
        held["state"], "claimed",
        "a restart must not settle a Task whose Subagent still works"
    );
    assert_eq!(held["active_run"], json!(run));
    {
        // Hot state keeps tasks evicted; SQL projection holds the bound Task.
        let stored = running
            .test_fields()
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("Task stays in tasks");
        assert_eq!(stored.state, neha::record::TaskState::Claimed);
        assert_eq!(stored.active_run, Some(run));
    }

    // The held child answer arrives after the restart: it delivers and settles.
    gates[0].open();
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn canceling_a_board_task_stops_the_subagent_of_an_ended_parent_run() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, _child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
        ],
        vec![hold("the child finished")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    // The parent Run is already terminal, so cancel must not need it in Hot.
    wait_status(&mut socket, run, "succeeded").await;

    let canceled = command(&mut socket, Id::new(), CommandCall::TaskCancel { task }).await;
    assert_eq!(canceled["state"], "canceled");
    assert_eq!(
        wait_status(&mut socket, child, "cancelled").await["status"],
        "cancelled",
        "cancel stops the Task's active Subagent in the same transaction"
    );
    let canceled_task = task_show(&mut socket, task).await;
    assert_eq!(canceled_task["state"], "canceled");
    assert_eq!(canceled_task["active_run"], json!(null));

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_bound_run_stops_the_board_tasks_subagent() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        hold("the parent never finishes"),
        hold("the child never finishes"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, child, "running").await;

    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(
        wait_status(&mut socket, child, "cancelled").await["status"],
        "cancelled",
        "stopping a Board Task Run stops its child lanes"
    );
    let events = live_record(&running).await;
    let released = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskStateChanged
                && event.data["task"] == json!(task)
                && event.data["state"] == json!("paused")
        })
        .expect("the stopped binding pauses the Task");
    let parent_end = events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunFinished
                && event.data["run"] == json!(run)
                && event.data["status"] != json!("succeeded")
        })
        .expect("the bound Run ended");
    assert_eq!(
        released.command, parent_end.command,
        "the Task pauses in the transaction that ended its binding"
    );
    // The stopped Run is no longer the Task's binding, and a paused Task waits
    // for the User instead of being claimed again.
    let settled = task_show(&mut socket, task).await;
    assert_eq!(
        settled["state"],
        json!("paused"),
        "the stopped binding pauses the Task: {settled}"
    );
    assert_eq!(
        settled["active_run"],
        json!(null),
        "the paused Task holds no binding: {settled}"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_stopped_subagent_settles_a_board_task_instead_of_stranding_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, _child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
        ],
        vec![hold("the child never finishes")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    wait_status(&mut socket, run, "succeeded").await;
    let subagent = subagent_of(&running, child).await;
    // The stop is decided against the record, not a stale projection: the
    // parent Run already ended and left Hot while its child still worked.
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            state
                .runs
                .get(&run)
                .is_none_or(|run| run.status.is_terminal())
        );
    }

    command(
        &mut socket,
        Id::new(),
        CommandCall::SubagentStop { subagent },
    )
    .await;
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(
        completed["active_run"],
        json!(null),
        "a stopped last child still settles its Task from the parent's success"
    );
    assert_eq!(
        wait_status(&mut socket, child, "cancelled").await["status"],
        "cancelled"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exhausted_delivery_budget_fails_the_board_task_with_a_reason() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_subagent_deliveries = 1\n").await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    // Two children: the first delivery spends the only wake-up, then the second
    // child's answer has no delivery left and the Task must fail cleanly.
    let (base, provider_task, _parent_gates, gates, _recorded) = subagent_gated_provider(
        vec![
            tools(&[
                (
                    neha_loop::tools::SUBAGENT_SPAWN,
                    json!({"title": "A", "prompt": "Find A"}),
                ),
                (
                    neha_loop::tools::SUBAGENT_SPAWN,
                    json!({"title": "B", "prompt": "Find B"}),
                ),
            ]),
            text("the parent finished its turn"),
            text(neha_loop::silent::NO_REPLY),
        ],
        vec![hold("a child finished"), hold("another child finished")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let children = wait_for_subagents(&running, group, 2).await;
    wait_status(&mut socket, run, "succeeded").await;

    // The first delivery must have spent the only wake-up before the second
    // child can end; otherwise the two children could be delivered together.
    gates[0].open();
    let mut delivered = false;
    for _ in 0..500 {
        let reader = running.test_fields().store.reader();
        for child in &children {
            if reader
                .run_by_id(*child)
                .await
                .unwrap()
                .is_some_and(|child| child.delivered)
            {
                delivered = true;
            }
        }
        if delivered {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        delivered,
        "the first delivery consumed a child before the budget ran out"
    );
    gates[1].open();
    let failed = wait_task_state(&mut socket, task, "failed").await;
    assert_eq!(failed["active_run"], json!(null));
    let events = task_state_events(&running, task).await;
    let settled = events.last().expect("the Task settled");
    assert_eq!(settled.data["state"], json!("failed"));
    let reason = settled.data["reason"].as_str().unwrap_or_default();
    assert!(
        reason.contains("wake-ups"),
        "the failure names the exhausted delivery budget: {reason}"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Restarts the Space on the same record and returns the new server/socket.
async fn restart_board_space(running: Running, mut socket: Socket) -> (Running, Socket) {
    let home = running.test_fields().home.clone();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let running = crate::start(home, 0).await.unwrap();
    let token = login_client(&running, "Ada", "cli", "board-restart").await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let socket = open_socket(&running, &token).await;
    (running, socket)
}

/// Waits for the card one child Run asked.
async fn child_approval(socket: &mut Socket, child: Id) -> Value {
    for _ in 0..500 {
        if let Some(found) = approvals_in(socket, None)
            .await
            .into_iter()
            .find(|view| view["run"] == json!(child))
        {
            return found;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("run {child} never asked for an approval");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_a_blocked_task_blocked_until_its_child_approval_is_answered() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, _child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
            text(neha_loop::silent::NO_REPLY),
        ],
        vec![
            tool("shell", json!({"command": "printf child"})),
            text(neha_loop::silent::NO_REPLY),
        ],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    let approval = child_approval(&mut socket, child).await;
    wait_status(&mut socket, run, "succeeded").await;
    wait_task_state(&mut socket, task, "blocked").await;

    let (running, mut socket) = restart_board_space(running, socket).await;
    {
        // The restart settles nothing: SQL tasks still binds the Task to
        // its ended parent, and the child's card still waits.
        let stored = running
            .test_fields()
            .store
            .reader()
            .task_by_id(task)
            .await
            .unwrap()
            .expect("Task stays in tasks");
        assert_eq!(stored.state, neha::record::TaskState::Blocked);
        assert_eq!(stored.active_run, Some(run));
    }
    assert_eq!(task_show(&mut socket, task).await["state"], "blocked");

    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    assert_eq!(
        wait_task_state(&mut socket, task, "in_progress").await["active_run"],
        json!(null)
    );
    assert_eq!(
        wait_status(&mut socket, child, "succeeded").await["status"],
        "succeeded"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_last_waiting_subagent_completes_its_board_task() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, _child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
            text(neha_loop::silent::NO_REPLY),
        ],
        vec![
            tool("shell", json!({"command": "printf child"})),
            text(neha_loop::silent::NO_REPLY),
        ],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    let _approval = child_approval(&mut socket, child).await;
    wait_status(&mut socket, run, "succeeded").await;
    wait_task_state(&mut socket, task, "blocked").await;
    let subagent = subagent_of(&running, child).await;

    command(
        &mut socket,
        Id::new(),
        CommandCall::SubagentStop { subagent },
    )
    .await;
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(
        completed["active_run"],
        json!(null),
        "the stopped child is the Task's last live path, so its Task settles"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_user_message_does_not_consume_the_last_subagent_result() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
            text("still working"),
        ],
        vec![hold("the child finished")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    wait_status(&mut socket, run, "succeeded").await;

    // The ordinary User Run is held before it starts, so the child reaches its
    // terminal state first: the queued User Run is the challenger that could
    // steal the answer if the Task's claim did not own it.
    let user_pause = neha_space::test_support::server::pause_start_for_test(bot);
    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "any progress?".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: Some(root),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let user_run = run_of(&sent);
    reach_start_pause(&user_pause).await;
    gates[0].open();
    wait_status(&mut socket, child, "succeeded").await;
    assert!(
        !running
            .test_fields()
            .store
            .reader()
            .run_by_id(child)
            .await
            .unwrap()
            .is_some_and(|child| child.delivered),
        "a queued ordinary Run reads nothing before it starts"
    );
    user_pause.release();

    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));
    wait_status(&mut socket, user_run, "succeeded").await;
    // The delivery Run is the consumer, never the User Run that started first.
    let consuming: Vec<Id> = live_record(&running)
        .await
        .iter()
        .filter(|event| {
            event.kind == EventKind::RunReply
                && event.data["consumed_deliveries"]
                    .as_array()
                    .is_some_and(|consumed| consumed.contains(&json!(child)))
        })
        .filter_map(|event| serde_json::from_value(event.data["run"].clone()).ok())
        .collect();
    assert_eq!(
        consuming.len(),
        1,
        "one Run consumes the child: {consuming:?}"
    );
    assert_ne!(consuming[0], user_run);
    let consumer = live_record(&running)
        .await
        .into_iter()
        .find(|event| {
            event.kind == EventKind::RunQueued && event.data["run"] == json!(consuming[0])
        })
        .expect("the consumer's queue entry exists");
    assert_eq!(consumer.data["origin"], json!("subagent_delivery"));

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_the_bot_releases_the_task_it_claimed_and_stops_its_subagent() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, _child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
        ],
        vec![hold("the child finished")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    wait_status(&mut socket, run, "succeeded").await;

    // The parent ended and left a child working: the Task's claim still names
    // the deleted Bot's Run.
    command(&mut socket, Id::new(), CommandCall::BotDelete { bot }).await;
    let released = wait_task_state(&mut socket, task, "ready").await;
    assert_eq!(released["active_run"], json!(null));
    // Deleting the Bot removes its Runs with it, so the record is where the
    // child's cancelled end is read.
    let stopped = live_record(&running).await.iter().any(|event| {
        event.kind == EventKind::RunFinished
            && event.data["run"] == json!(child)
            && event.data["status"] == json!("cancelled")
    });
    assert!(
        stopped,
        "deleting the Bot stops the child lanes of its Task"
    );
    // Every Run ends once, and every unfinished Action ends once: the delete
    // has one owner for the traversal instead of two.
    let events = live_record(&running).await;
    let mut ended_runs: Vec<Id> = events
        .iter()
        .filter(|event| event.kind == EventKind::RunFinished)
        .filter_map(|event| serde_json::from_value(event.data["run"].clone()).ok())
        .collect();
    ended_runs.sort_unstable();
    let mut unique = ended_runs.clone();
    unique.dedup();
    assert_eq!(ended_runs, unique, "a Run ends at most once");
    let mut ended_actions: Vec<(Id, Id)> = events
        .iter()
        .filter(|event| event.kind == EventKind::ActionFinished)
        .filter_map(|event| {
            Some((
                serde_json::from_value(event.data["run"].clone()).ok()?,
                serde_json::from_value(event.data["action"].clone()).ok()?,
            ))
        })
        .collect();
    ended_actions.sort_unstable();
    let mut unique = ended_actions.clone();
    unique.dedup();
    assert_eq!(ended_actions, unique, "an Action ends at most once");

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Waits until the Bot's pump reaches one installed start pause.
async fn reach_start_pause(pause: &neha_record::pause::PauseGuard<neha::id::Id>) {
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches the child's start pause");
}

#[tokio::test(flavor = "multi_thread")]
async fn task_fail_and_release_cancel_the_subagent_in_the_same_transaction() {
    for release_task in [false, true] {
        let (_dir, running, invite) = running().await;
        let (mut socket, _owner) = admin(&running, &invite).await;
        let (base, provider_task, gates, _recorded, script) = gated_provider_with_script(vec![
            hold_tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("pending"),
            text(neha_loop::silent::NO_REPLY),
        ])
        .await;
        let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
        let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
        let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
        wait_status(&mut socket, run, "running").await;
        // The parent's second reply names the Task once it exists.
        {
            let tool = if release_task {
                neha_loop::tools::TASK_RELEASE
            } else {
                neha_loop::tools::TASK_FAIL
            };
            let mut arguments = json!({"task": task});
            if !release_task {
                arguments["reason"] = json!("the task is not needed");
            }
            script.lock().unwrap()[1] = ScriptedReply::Tool {
                name: tool.to_owned(),
                arguments,
            };
        }
        // The child stops before its first Model call, so only the parent's
        // next request is in flight when the settle is written.
        let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
        gates[0].open();
        reach_start_pause(&child_pause).await;
        let expected = if release_task { "ready" } else { "failed" };
        let settled = wait_task_state(&mut socket, task, expected).await;
        assert_eq!(settled["active_run"], json!(null));
        child_pause.release();

        // The settle and the child's end share one transaction: same command.
        let events = live_record(&running).await;
        let settled_at = events
            .iter()
            .rev()
            .find(|event| {
                event.kind == EventKind::TaskStateChanged
                    && event.data["task"] == json!(task)
                    && event.data["state"] == json!(expected)
            })
            .expect("the Task settled");
        let child_end = events
            .iter()
            .find(|event| {
                event.kind == EventKind::RunFinished
                    && event.data["status"] == json!("cancelled")
                    && event.data["run"] != json!(run)
            })
            .expect("the child Run ends in the same transaction");
        assert_eq!(
            child_end.command, settled_at.command,
            "the child's cancelled end commits with the Task settlement"
        );
        assert_ne!(child_end.data["run"], json!(null));

        provider_task.abort();
        socket.close(None).await.unwrap();
        running.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_released_run_cannot_spawn_another_subagent() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    // The parent's own turn holds at the spawn, and its next request holds at a
    // tool call with fixed arguments, so the test can name the Subagent in the
    // follow-up call without racing a reply the parent is already reading.
    let (base, provider_task, gates, _recorded, script) = gated_provider_with_script(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        hold_tool(neha_loop::tools::SUBAGENT_LIST, json!({})),
        text(neha_loop::silent::NO_REPLY),
        text(neha_loop::silent::NO_REPLY),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    wait_status(&mut socket, run, "running").await;
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    reach_start_pause(&child_pause).await;
    // The parent asks for a follow-up of the Subagent that already exists, and
    // another Subagent, after the release. Both must be refused.
    let child = wait_for_subagents(&running, group, 1).await[0];
    let subagent = subagent_of(&running, child).await;
    {
        // The parent sits on the list call, so these steps are still unread.
        let mut script = script.lock().unwrap();
        script[2] = ScriptedReply::Tool {
            name: neha_loop::tools::TASK_RELEASE.to_owned(),
            arguments: json!({"task": task}),
        };
        script[3] = ScriptedReply::Tool {
            name: neha_loop::tools::SUBAGENT_SPAWN.to_owned(),
            arguments: json!({"title": "Again", "prompt": "Find Y"}),
        };
        script.push(ScriptedReply::Tool {
            name: neha_loop::tools::SUBAGENT_SEND.to_owned(),
            arguments: json!({"subagent": subagent, "message": "keep going"}),
        });
        script.push(text("released"));
        script.push(text("released"));
    }
    gates[1].open();
    wait_task_state(&mut socket, task, "ready").await;
    child_pause.release();
    // The parent asks for another Subagent after the release.
    wait_status(&mut socket, run, "succeeded").await;

    let events = live_record(&running).await;
    let children: Vec<_> = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::RunQueued && event.data["origin"] == json!("subagent")
        })
        .collect();
    assert_eq!(
        children.len(),
        1,
        "a released Run cannot spawn another Subagent: {children:?}"
    );
    // A Subagent tool call's answer is recorded as `SubagentAnswered`, one per
    // call: the refused spawn and the refused follow-up must be two of them.
    let refusals: Vec<(u32, String)> = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::SubagentAnswered
                && event.data["run"] == json!(run)
                && event.data["answer"]
                    .as_str()
                    .is_some_and(|answer| answer.contains("no longer owns its Board Task"))
        })
        .filter_map(|event| {
            Some((
                event.data["step"].as_u64()? as u32,
                event.data["call"].as_str()?.to_owned(),
            ))
        })
        .collect();
    assert_eq!(
        refusals.len(),
        2,
        "the refused spawn and the refused follow-up are two calls: {refusals:?}"
    );
    assert_ne!(
        refusals[0].0, refusals[1].0,
        "the two refusals answer different steps: {refusals:?}"
    );
    let children_after: Vec<Id> = live_record(&running)
        .await
        .iter()
        .filter(|event| {
            event.kind == EventKind::RunQueued && event.data["origin"] == json!("subagent")
        })
        .filter_map(|event| serde_json::from_value(event.data["subagent"].clone()).ok())
        .collect();
    assert_eq!(
        children_after.len(),
        1,
        "the stale follow-up opened no new lane: {children_after:?}"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn answering_the_parent_card_first_keeps_the_blocked_task_blocked() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, _recorded) = gated_provider(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        hold_tool("shell", json!({"command": "printf parent"})),
        hold_tool("shell", json!({"command": "printf child"})),
        text("parent done"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    wait_status(&mut socket, run, "running").await;

    // The child stops before its first Model call while the parent takes the
    // next scripted reply, so the two cards land deterministically.
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    reach_start_pause(&child_pause).await;
    gates[1].open();
    let parent_card = child_approval(&mut socket, run).await;
    child_pause.release();
    gates[2].open();
    let child = wait_for_subagents(&running, group, 1).await[0];
    let child_card = child_approval(&mut socket, child).await;
    let blocked = wait_task_state(&mut socket, task, "blocked").await;
    assert_eq!(blocked["active_run"], json!(run));

    // Answering the parent first leaves the child's card pending.
    decide_approval(&mut socket, id_of(&parent_card["approval"]), true, false).await;
    let still = task_show(&mut socket, task).await;
    assert_eq!(
        still["state"], "blocked",
        "the Task stays blocked while the child's card is unanswered"
    );
    assert_eq!(still["active_run"], json!(run));

    // The child's answer is the last wait, so the Task reclaims and finishes.
    decide_approval(&mut socket, id_of(&child_card["approval"]), true, false).await;
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));
    let state_events = task_state_events(&running, task).await;
    let states = task_states(&state_events);
    assert_eq!(states.first(), Some(&"claimed"));
    assert!(states.contains(&"blocked"));
    assert_eq!(states.last(), Some(&"in_progress"));

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_natural_provider_failure_cancels_the_subagent_in_the_same_transaction() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, _recorded) = gated_provider(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        ScriptedReply::StreamError {
            code: "server_error".to_owned(),
            message: "the provider stopped".to_owned(),
        },
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    wait_status(&mut socket, run, "running").await;

    // Only the parent's failing request is in flight: the child is held before
    // its first Model call.
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    reach_start_pause(&child_pause).await;
    assert_eq!(
        wait_status(&mut socket, run, "failed").await["status"],
        "failed"
    );
    let failed = wait_task_state(&mut socket, task, "failed").await;
    assert_eq!(failed["active_run"], json!(null));
    child_pause.release();

    // The failure and the child's cancelled end commit together, and no lane
    // is left working after it.
    let events = live_record(&running).await;
    let parent_end = events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunFinished
                && event.data["run"] == json!(run)
                && event.data["status"] == json!("failed")
        })
        .expect("the parent Run failed");
    let child_end = events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunFinished
                && event.data["status"] == json!("cancelled")
                && event.data["run"] != json!(run)
        })
        .expect("the child ends with the failure");
    assert_eq!(child_end.command, parent_end.command);
    for _ in 0..500 {
        let active = {
            let state = running.test_fields().state.read().unwrap();
            state
                .runs
                .values()
                .any(|run| run.subagent.is_some() && run.status.is_active())
        };
        if !active {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            !state
                .runs
                .values()
                .any(|run| run.subagent.is_some() && run.status.is_active()),
            "a failed Run leaves no Subagent lane working"
        );
    }

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Creates a Group with two Bots and one extra User.
async fn create_group_with_bots(socket: &mut Socket, bots: Vec<Id>, users: Vec<Id>) -> Id {
    let created = command(
        socket,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            description: None,
            name: "Board Ops".to_owned(),
            users,
            bots,
            public: false,
        }),
    )
    .await;
    id_of(&created["group"])
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_run_waiting_in_the_thread_does_not_block_the_task() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, parent_gates, _child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
            hold_tool("shell", json!({"command": "printf ordinary"})),
            text("ordinary done"),
        ],
        vec![hold("the child never finishes")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
    let (task, root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    wait_status(&mut socket, run, "succeeded").await;
    assert_eq!(task_show(&mut socket, task).await["state"], "claimed");

    // An ordinary User Run of the same Thread asks for an action of its own.
    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "also check this".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: Some(root),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let ordinary = run_of(&sent);
    parent_gates[0].open();
    let card = child_approval(&mut socket, ordinary).await;

    // The request belongs to the ordinary Run, not to the Task's claim: it
    // neither blocks the Task nor keeps it from completing later.
    let still = task_show(&mut socket, task).await;
    assert_eq!(
        still["state"], "claimed",
        "an ordinary Run of the Thread cannot block a Board Task"
    );
    assert_eq!(still["active_run"], json!(run));
    assert!(
        task_states(&task_state_events(&running, task).await) == vec!["claimed"],
        "the Task never entered blocked"
    );

    // Let the ordinary Run answer and finish: its next request reads a silent
    // success once the approved action ran.
    decide_approval(&mut socket, id_of(&card["approval"]), true, false).await;
    wait_status(&mut socket, ordinary, "succeeded").await;

    // Stopping the last child settles the Task from its parent's success.
    let subagent = subagent_of(&running, child).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::SubagentStop { subagent },
    )
    .await;
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_manage_stop_covers_only_the_binding_claim() {
    let (_dir, running, invite) = running().await;
    let (mut owner_socket, _owner) = admin(&running, &invite).await;
    let manager = join(&running, &invite, "manager", "pw").await;
    let manager_id = id_of(&manager["account"]["id"]);
    let manager_token = manager["token"].as_str().unwrap().to_owned();
    let mut manager_socket = open_socket(&running, &manager_token).await;
    let (base, provider_task, gates, _recorded) = gated_provider(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        hold("the parent never finishes"),
        hold("the child never finishes"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut owner_socket, base).await;
    let second =
        id_of(&command(&mut owner_socket, Id::new(), add_bot("Second", None)).await["bot"]["id"]);
    let group =
        create_group_with_bots(&mut owner_socket, vec![bot, second], vec![manager_id]).await;
    // The manager holds Board Manage while owning neither Bot: Board authority
    // over a Task's Run must not widen into the Thread.
    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::GroupGrantSet {
            group,
            principal: GroupPrincipal::User { id: manager_id },
            role: GroupRole::Manage,
        },
    )
    .await;
    let (task, root, run) = create_assigned_task(&mut owner_socket, group, bot, "research X").await;
    wait_status(&mut owner_socket, run, "running").await;
    gates[0].open();
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut owner_socket, child, "running").await;

    // The owner's User Run queues behind the parent, and the other Bot runs
    // beside it in the same Thread. Neither belongs to the Task's claim.
    let queued = run_of(
        &command(
            &mut owner_socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group,
                text: "any progress?".to_owned(),
                file: None,
                files: Vec::new(),
                reply_to: Some(root),
                cwd: None,
                cwd_writable: None,
                mentions: vec![bot],
                all_bots: false,
                in_flight_mode: Some(neha::record::InFlightMode::Queue),
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await,
    );
    let other = run_of(
        &command(
            &mut owner_socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group,
                text: "second bot, take a look".to_owned(),
                file: None,
                files: Vec::new(),
                reply_to: Some(root),
                cwd: None,
                cwd_writable: None,
                mentions: vec![second],
                all_bots: false,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await,
    );
    wait_status(&mut owner_socket, other, "running").await;

    // Manage cannot stop a Run outside the Task's claim: the queued ordinary
    // Run, the other Bot's Run, or the Task's own Subagent.
    let subagent = subagent_of(&running, child).await;
    for target in [queued, other] {
        let denied = try_command(
            &mut manager_socket,
            Id::new(),
            CommandCall::RunStop { run: target },
        )
        .await
        .expect_err("Board Manage authority covers only the Task's binding claim");
        assert_eq!(denied.0, ErrorCode::NotFound);
    }
    let denied = try_command(
        &mut manager_socket,
        Id::new(),
        CommandCall::SubagentStop { subagent },
    )
    .await
    .expect_err("a Subagent stops through its parent or the Task cascade, not Manage");
    assert_eq!(denied.0, ErrorCode::NotFound);

    // The binding Run is the Task's claim, so the same authority stops it.
    let stopped = command(&mut manager_socket, Id::new(), CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(
        wait_task_state(&mut owner_socket, task, "paused").await["state"],
        "paused"
    );
    assert_eq!(
        wait_status(&mut owner_socket, child, "cancelled").await["status"],
        "cancelled",
        "stopping the claim ends its Subagent lanes with it"
    );

    provider_task.abort();
    owner_socket.close(None).await.unwrap();
    manager_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_parent_is_claimed_back_when_its_last_child_card_is_answered() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, parent_gates, child_gates, _recorded) = subagent_gated_provider(
        vec![
            hold_tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            hold("the parent still runs"),
            text(neha_loop::silent::NO_REPLY),
        ],
        vec![
            hold_tool("shell", json!({"command": "printf child"})),
            text(neha_loop::silent::NO_REPLY),
        ],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    wait_status(&mut socket, run, "running").await;

    // Both queues stay held until the parent spawns the child; parent and child
    // draw from separate queues, so the parent keeps running while the child asks.
    parent_gates[0].open();
    let child = wait_for_subagents(&running, group, 1).await[0];
    child_gates[0].open();
    let card = child_approval(&mut socket, child).await;
    let blocked = wait_task_state(&mut socket, task, "blocked").await;
    assert_eq!(blocked["active_run"], json!(run));

    // The parent is still working, so the answered card alone must claim the
    // Task back in the answering command's own transaction.
    decide_approval(&mut socket, id_of(&card["approval"]), true, false).await;
    let claimed = wait_task_state(&mut socket, task, "claimed").await;
    assert_eq!(claimed["active_run"], json!(run));
    let events = task_state_events(&running, task).await;
    let claim = events.last().expect("the claim was recorded");
    assert_eq!(claim.data["state"], json!("claimed"));
    let decided = live_record(&running)
        .await
        .into_iter()
        .find(|event| {
            event.kind == EventKind::ApprovalDecided && event.data["approval"] == card["approval"]
        })
        .expect("the approval was answered");
    assert_eq!(
        claim.command, decided.command,
        "the claim commits in the answering command's own transaction"
    );

    parent_gates[1].open();
    wait_status(&mut socket, run, "succeeded").await;
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_canceled_task_does_not_redeliver_after_a_restart() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
            text("still working"),
        ],
        vec![hold("the child finished")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    wait_status(&mut socket, run, "succeeded").await;

    // Pause the delivery Run's start: its queue entry exists but it never
    // began, which is the one window a cancel has to close.
    let pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    wait_status(&mut socket, child, "succeeded").await;
    reach_start_pause(&pause).await;

    let canceled = command(&mut socket, Id::new(), CommandCall::TaskCancel { task }).await;
    assert_eq!(canceled["state"], "canceled");
    pause.release();

    let (running, mut socket) = restart_board_space(running, socket).await;
    let deliveries = |events: Vec<Event>| {
        events
            .into_iter()
            .filter(|event| {
                event.kind == EventKind::RunQueued
                    && event.data["origin"] == json!("subagent_delivery")
            })
            .count()
    };
    assert_eq!(deliveries(live_record(&running).await), 1);
    // Give the restarted queue room to reconcile before the second count.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        deliveries(live_record(&running).await),
        1,
        "a canceled claim queues no second delivery after a restart"
    );
    assert_eq!(task_show(&mut socket, task).await["state"], "canceled");
    assert!(
        !running
            .test_fields()
            .store
            .reader()
            .run_by_id(child)
            .await
            .unwrap()
            .is_some_and(|child| child.delivered),
        "the canceled claim's child result stays unread"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_binding_can_be_stopped_to_pause_the_task_and_end_its_children() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, _child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent finished its turn"),
        ],
        vec![hold("the child never finishes")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, child, "running").await;
    wait_status(&mut socket, run, "succeeded").await;

    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(
        wait_task_state(&mut socket, task, "paused").await["state"],
        "paused",
        "stopping a finished binding pauses the Task until the User continues"
    );
    assert_eq!(
        wait_status(&mut socket, child, "cancelled").await["status"],
        "cancelled"
    );
    let cancelled_binding = live_record(&running).await.iter().any(|event| {
        event.kind == EventKind::RunFinished
            && event.data["run"] == json!(run)
            && event.data["status"] == json!("cancelled")
    });
    assert!(
        !cancelled_binding,
        "the Run keeps its recorded end; the Task pauses instead"
    );
    assert_eq!(
        live_record(&running)
            .await
            .iter()
            .filter(|event| {
                event.kind == EventKind::RunFinished && event.data["run"] == json!(run)
            })
            .count(),
        1
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_task_gets_a_fresh_delivery_budget() {
    let (_dir, running, _invite) =
        running_with_config("[limits]\nmax_subagent_deliveries = 1\n").await;
    let (mut socket, _owner) = admin(&running, "").await;
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![
        tools(&[(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "A", "prompt": "Find A"}),
        )]),
        text("first turn"),
        text(neha_loop::silent::NO_REPLY),
        text(neha_loop::silent::NO_REPLY),
        tools(&[(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "B", "prompt": "Find B"}),
        )]),
        text("second turn"),
        text(neha_loop::silent::NO_REPLY),
        text(neha_loop::silent::NO_REPLY),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, _run) = create_assigned_task(&mut socket, group, bot, "research X").await;

    // The first claim spends the only wake-up and stops in progress.
    wait_task_state(&mut socket, task, "in_progress").await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::TaskComplete {
            task,
            summary: None,
        },
    )
    .await;

    // Reopening starts a new claim, whose budget must start with it: the old
    // claim's delivery cannot exhaust the new one.
    command(&mut socket, Id::new(), CommandCall::TaskReopen { task }).await;
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));
    assert_eq!(
        live_record(&running)
            .await
            .iter()
            .filter(|event| {
                event.kind == EventKind::RunQueued
                    && event.data["origin"] == json!("subagent_delivery")
            })
            .count(),
        2,
        "each claim delivers its own child instead of inheriting a spent budget"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_undelivered_result_does_not_starve_the_new_claim_delivery() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    // The first claim's child ends while its parent still runs; the parent then
    // fails the Task, so the child's result stays unread. The reopened claim
    // must still deliver its own child.
    let (base, provider_task, parent_gates, child_gates, _recorded, script) =
        subagent_gated_provider_with_script(
            vec![
                hold_tool(
                    neha_loop::tools::SUBAGENT_SPAWN,
                    json!({"title": "First", "prompt": "Find first"}),
                ),
                hold_tool(
                    neha_loop::tools::TASK_FAIL,
                    json!({"task": Id::new(), "reason": "stale"}),
                ),
                text("failed as requested"),
                tool(
                    neha_loop::tools::SUBAGENT_SPAWN,
                    json!({"title": "Second", "prompt": "Find second"}),
                ),
                text("second parent turn"),
                text(neha_loop::silent::NO_REPLY),
            ],
            vec![
                hold("first child finished"),
                text(neha_loop::silent::NO_REPLY),
            ],
        )
        .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    wait_status(&mut socket, run, "running").await;
    // The parent's second request names the Task it is about to fail.
    script.lock().unwrap()[1] = hold_tool(
        neha_loop::tools::TASK_FAIL,
        json!({"task": task, "reason": "stale"}),
    );

    // Let the parent spawn its child and pause before failing the Task so the
    // child finishes first and its result remains unread when the Task fails.
    parent_gates[0].open();
    let first = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, first, "running").await;
    child_gates[0].open();
    wait_status(&mut socket, first, "succeeded").await;
    parent_gates[1].open();
    wait_task_state(&mut socket, task, "failed").await;
    wait_status(&mut socket, run, "succeeded").await;

    // Reopen: the Board claims the Task again with a new Run whose child must
    // reach its own delivery despite the stale result ahead of it.
    command(
        &mut socket,
        Id::new(),
        CommandCall::TaskComplete {
            task,
            summary: None,
        },
    )
    .await;
    command(&mut socket, Id::new(), CommandCall::TaskReopen { task }).await;
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));
    let children: Vec<Id> = wait_for_subagents(&running, group, 2).await;
    let store = running.test_fields().store.clone();
    let first_run = store
        .reader()
        .run_by_id(children[0])
        .await
        .unwrap()
        .unwrap();
    let second_run = store
        .reader()
        .run_by_id(children[1])
        .await
        .unwrap()
        .unwrap();
    assert!(
        !first_run.delivered,
        "the ended claim's result stays unread"
    );
    assert!(second_run.delivered, "the new claim delivers its own child");

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_run_consumes_its_own_subagent_after_the_task_ends() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![
        tools(&[(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Task child", "prompt": "Find X"}),
        )]),
        text("the task parent finished"),
        text(neha_loop::silent::NO_REPLY),
        text(neha_loop::silent::NO_REPLY),
        tools(&[(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Ordinary child", "prompt": "Find Y"}),
        )]),
        text("the ordinary parent finished"),
        text(neha_loop::silent::NO_REPLY),
        text(neha_loop::silent::NO_REPLY),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (task, root, _run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    wait_task_state(&mut socket, task, "in_progress").await;
    let before_events = task_state_events(&running, task).await;
    let states_before = task_states(&before_events);

    // The Task is over, so the Thread is ordinary again: a User Run starts a
    // Subagent of its own and reads its result without touching the Task.
    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "one more look".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: Some(root),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let ordinary = run_of(&sent);
    let children = wait_for_subagents(&running, group, 2).await;
    let own = children[1];
    for _ in 0..500 {
        let delivered = running
            .test_fields()
            .store
            .reader()
            .run_by_id(own)
            .await
            .unwrap()
            .is_some_and(|child| child.delivered);
        if delivered {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        running
            .test_fields()
            .store
            .reader()
            .run_by_id(own)
            .await
            .unwrap()
            .is_some_and(|child| child.delivered),
        "the ordinary Run reads its own child's result"
    );
    wait_status(&mut socket, ordinary, "succeeded").await;
    let after_events = task_state_events(&running, task).await;
    assert_eq!(
        task_states(&after_events),
        states_before,
        "the ended Task records no further transition"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_promoted_task_keeps_an_ordinary_run_and_its_child_out_of_the_claim() {
    let (_dir, running, _invite) =
        running_with_config("[limits]\nmax_concurrent_subagents = 1\n").await;
    let (mut socket, _owner) = admin(&running, "").await;
    let (base, provider_task, parent_gates, child_gates, _recorded) = subagent_gated_provider(
        vec![
            hold_tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Ordinary", "prompt": "Find ordinary"}),
            ),
            text("the ordinary parent finished"),
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Claimed", "prompt": "Find claimed"}),
            ),
            text("the claimed parent finished"),
            text(neha_loop::silent::NO_REPLY),
        ],
        vec![
            hold("the ordinary child finished"),
            hold("the claimed child finished"),
        ],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;

    // A plain User Run spawns a child first; only then does its root become a
    // Task. That Run and its child stay outside the Task's claim.
    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "root becomes a task".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: None,
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: true,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let ordinary = run_of(&sent);
    let root = id_of(&sent["message"]);
    wait_status(&mut socket, ordinary, "running").await;
    parent_gates[0].open();
    wait_status(&mut socket, ordinary, "succeeded").await;
    let ordinary_child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut socket, ordinary_child, "running").await;

    let promoted = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskPromote {
            message: root,
            board: None,
            title: None,
            state: None,
            assignee: Some(bot),
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await;
    let task = id_of(&promoted["task"]);
    let claimed = wait_task_state(&mut socket, task, "claimed").await;
    let claim_run = id_of(&claimed["active_run"]);
    assert_ne!(claim_run, ordinary, "the Task claims a fresh Run");
    wait_status(&mut socket, claim_run, "succeeded").await;
    let claimed_child = wait_for_subagents(&running, group, 2).await[1];

    // The claim's own child is queued behind the ordinary child (one Subagent
    // lane) and ends after it. Releasing the ordinary child first wakes an
    // ordinary delivery: it names no predecessor, so it cannot continue the
    // Task's claim, and the Task keeps its binding.
    child_gates[0].open();
    wait_status(&mut socket, ordinary_child, "succeeded").await;
    let ordinary_delivery = wait_for_delivery(&running, group, None).await;
    assert_ne!(
        ordinary_delivery, claim_run,
        "the ordinary result wakes an ordinary delivery, not the Task"
    );
    assert_eq!(
        wait_for_consumer(&running, ordinary_child).await,
        ordinary_delivery,
        "the ordinary delivery reads the ordinary child"
    );
    let still = task_show(&mut socket, task).await;
    assert_eq!(still["state"], "claimed");
    assert_eq!(still["active_run"], json!(claim_run));

    // The claim's child then finishes, and a delivery whose predecessor is the
    // binding continues it and settles the Task.
    wait_status(&mut socket, claimed_child, "running").await;
    child_gates[1].open();
    let claim_delivery = wait_for_delivery(&running, group, Some(claim_run)).await;
    assert_eq!(
        wait_for_consumer(&running, claimed_child).await,
        claim_delivery,
        "the claim's delivery reads the claim's child"
    );
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));
    assert_ne!(
        claim_delivery, ordinary_delivery,
        "the claim's result has its own delivery"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Waits for the Run whose reply names `child` in `consumed_deliveries`.
async fn wait_for_consumer(running: &Running, child: Id) -> Id {
    for _ in 0..1_500 {
        let found = live_record(running).await.iter().find_map(|event| {
            let consumed = event.kind == EventKind::RunReply
                && event.data["consumed_deliveries"]
                    .as_array()
                    .is_some_and(|consumed| consumed.contains(&json!(child)));
            consumed
                .then(|| serde_json::from_value(event.data["run"].clone()).ok())
                .flatten()
        });
        if let Some(found) = found {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no Run consumed {child}");
}

/// Waits for one delivery Run whose recorded predecessor is `parent`.
async fn wait_for_delivery(running: &Running, group: Id, parent: Option<Id>) -> Id {
    for _ in 0..1_500 {
        let found = live_record(running).await.iter().find_map(|event| {
            let matches = event.kind == EventKind::RunQueued
                && event.data["origin"] == json!("subagent_delivery")
                && event.data["chat"] == json!(group)
                && match parent {
                    Some(parent) => event.data["subagent_parent"] == json!(parent),
                    None => event.data["subagent_parent"].is_null(),
                };
            matches
                .then(|| serde_json::from_value(event.data["run"].clone()).ok())
                .flatten()
        });
        if let Some(found) = found {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no delivery for {parent:?} appeared");
}

/// The delivery Runs the record holds, in queue order.
async fn delivery_runs(running: &Running) -> Vec<Id> {
    live_record(running)
        .await
        .iter()
        .filter(|event| {
            event.kind == EventKind::RunQueued && event.data["origin"] == json!("subagent_delivery")
        })
        .filter_map(|event| serde_json::from_value(event.data["run"].clone()).ok())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_message_resets_a_board_tasks_delivery_budget() {
    let (_dir, running, _invite) =
        running_with_config("[limits]\nmax_subagent_deliveries = 1\n").await;
    let (mut socket, _owner) = admin(&running, "").await;
    // The Task's parent spawns the first child and ends; the one delivery
    // spawns the second child; a second delivery reads that child's result.
    // Every later turn is a silent success.
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "First", "prompt": "Find first"}),
        ),
        text("the parent finished its turn"),
        text("the first child finished"),
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Second", "prompt": "Find second"}),
        ),
        text("done"),
        text("done"),
        text("done"),
        text("done"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    // The parent's first reply is held, so the Task is still bound to the
    // parent when the claim is read.
    let (task, root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;
    gates[0].open();

    // The first delivery spent the only wake-up and holds its next request.
    wait_for_requests(&recorded, 4).await;
    wait_status(&mut socket, run, "succeeded").await;
    let first_delivery = delivery_runs(&running).await[0];
    let claimed = task_show(&mut socket, task).await;
    assert_eq!(claimed["state"], "claimed");
    assert_eq!(claimed["active_run"], json!(first_delivery));

    // A User Message in the Task's Thread starts the count over, before the
    // second child exists.
    command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "any progress?".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: Some(root),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    gates[1].open();
    let children = wait_for_subagents(&running, group, 2).await;
    wait_status(&mut socket, children[1], "succeeded").await;

    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));
    assert_eq!(
        delivery_runs(&running).await.len(),
        2,
        "the Task delivered once before and once after the User Message"
    );
    assert!(
        running
            .test_fields()
            .store
            .reader()
            .run_by_id(children[1])
            .await
            .unwrap()
            .is_some_and(|child| child.delivered),
        "the second child's result reached the Task"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// The Account behind one joined Member's token.
async fn account_of(running: &Running, token: &str) -> neha_space::identity::Account {
    neha_space::test_support::server::authenticated(running, token)
        .await
        .account
}

/// Points a User's Primary slot at `bot` through a historical record event,
/// as records written before the slot was fixed did.
async fn make_primary_historically(running: &Running, bot: Id) {
    let owner = running.test_fields().state.read().unwrap().bots[&bot].owner;
    running
        .append_for_test(neha_record_sql::store::AppendRequest::new(
            Id::new(),
            format!("legacy-primary:{bot}"),
            vec![neha::record::EventDraft::new(
                EventKind::UserPrimaryBotSet,
                neha::record::Author::User(owner),
                json!({"user": owner, "bot": bot}),
            )],
        ))
        .await
        .unwrap();
}

/// Reads a Task until the Board bound a Run to it.
async fn wait_task_claimed(socket: &mut Socket, task: Id) -> Id {
    for _ in 0..500 {
        let shown = task_show(socket, task).await;
        if !shown["active_run"].is_null() {
            return id_of(&shown["active_run"]);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Task {task} was never claimed");
}

/// The TaskStateChanged events of one Task, in record order.
fn task_transitions(events: &[Event], task: Id) -> Vec<&Event> {
    events
        .iter()
        .filter(|event| {
            event.kind == EventKind::TaskStateChanged && event.data["task"] == json!(task)
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_departing_member_cancels_the_task_they_own_on_another_users_bot() {
    let (_dir, running, invite) = running().await;
    let (mut owner_socket, _owner) = admin(&running, &invite).await;
    let member = join(&running, &invite, "member", "pw").await;
    let member_id = id_of(&member["account"]["id"]);
    let member_token = member["token"].as_str().unwrap().to_owned();
    let mut member_socket = open_socket(&running, &member_token).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        text("the member's Task is done"),
        hold("the member's child keeps working"),
        hold("the owner's Task keeps working"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut owner_socket, base).await;
    let group = create_group_with_bot(&mut owner_socket, bot, vec![member_id]).await;
    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::GroupGrantSet {
            group,
            principal: GroupPrincipal::User { id: member_id },
            role: GroupRole::Post,
        },
    )
    .await;
    // The owner's Bot is a Board claimant, so a Task the member owns is
    // claimed by a Bot the member does not own.
    let board = id_of(
        &command(
            &mut owner_socket,
            Id::new(),
            CommandCall::BoardCreate {
                description: None,
                name: "Shared Board".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                public: false,
                claimants: vec![bot],
                tags: Vec::new(),
            },
        )
        .await["board"],
    );
    crate::legacy_attachment(&running, group, board).await;

    let created = command(
        &mut member_socket,
        Id::new(),
        CommandCall::TaskCreate {
            group,
            title: None,
            text: "the member's task".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let member_task = id_of(&created["task"]);
    let member_run = wait_task_claimed(&mut member_socket, member_task).await;
    wait_status(&mut member_socket, member_run, "running").await;

    // The member's Task ends its parent and keeps only a working child: its
    // claim now waits on that child alone.
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    reach_start_pause(&child_pause).await;
    wait_for_requests(&recorded, 2).await;
    child_pause.release();
    wait_status(&mut member_socket, member_run, "succeeded").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    wait_status(&mut member_socket, child, "running").await;
    let claimed = task_show(&mut member_socket, member_task).await;
    assert_eq!(claimed["state"], "claimed");
    assert_eq!(claimed["active_run"], json!(member_run));

    // The owner's own Task works on the same Bot beside it.
    let (owner_task, _root, owner_run) =
        create_assigned_task(&mut owner_socket, group, bot, "the owner's task").await;
    wait_status(&mut owner_socket, owner_run, "running").await;

    // The member leaves: their claimed Task is canceled, with its child
    // stopped, while the owner's Task is untouched.
    let impact = neha_space::test_support::server::departure_impact(&running, member_id).await;
    assert_eq!(
        impact.open_tasks_to_cancel,
        Some(1),
        "the claimed Task the Member owns in the Group they lose Post in is canceled: {impact:?}"
    );
    let leaving = account_of(&running, &member_token).await;
    neha_space::test_support::server::remove_account(&running, &leaving, 1)
        .await
        .unwrap();
    let canceled = wait_task_state(&mut owner_socket, member_task, "canceled").await;
    assert_eq!(canceled["active_run"], json!(null));
    // The member's Runs are read from the record: the member no longer signs
    // in, and nobody else acts for them.
    let events = live_record(&running).await;
    let transitions = task_transitions(&events, member_task);
    let cancel = transitions.last().expect("the Task was canceled");
    assert_eq!(cancel.data["state"], json!("canceled"));
    assert_eq!(cancel.data["reason"], json!("owner left the Space"));
    assert!(
        transitions
            .iter()
            .all(|event| event.data["state"] != json!("ready")),
        "the Task never becomes ready: {transitions:?}"
    );
    assert_eq!(
        transitions
            .iter()
            .filter(|event| event.data["state"] == json!("canceled"))
            .count(),
        1,
        "the membership commit does not cancel it a second time"
    );
    let cleared = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskUpdated
                && event.data["task"] == json!(member_task)
                && event.data["clear_assignee"] == json!(true)
        })
        .expect("the canceled Task clears its assignee");
    assert_eq!(
        cleared.command, cancel.command,
        "the clear and cancel are written by the stop transaction"
    );
    let child_end = events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(child))
        .expect("the child ended");
    assert_eq!(child_end.data["status"], json!("cancelled"));
    assert_eq!(
        child_end.command, cancel.command,
        "the child stops in the transaction that cancels the Task"
    );
    let untouched = task_show(&mut owner_socket, owner_task).await;
    assert_eq!(
        untouched["state"], "claimed",
        "another member's Task keeps its claim"
    );
    assert_eq!(untouched["active_run"], json!(owner_run));
    assert_eq!(
        wait_status(&mut owner_socket, owner_run, "running").await["status"],
        "running",
        "another member's Run keeps working"
    );

    member_socket.close(None).await.unwrap();
    provider_task.abort();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_departing_member_cancels_a_task_claimed_after_the_first_stop() {
    let (_dir, running, invite) = running().await;
    let (mut owner_socket, _owner) = admin(&running, &invite).await;
    let member = join(&running, &invite, "member", "pw").await;
    let member_id = id_of(&member["account"]["id"]);
    let member_token = member["token"].as_str().unwrap().to_owned();
    let mut member_socket = open_socket(&running, &member_token).await;
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![hold("working")]).await;
    let (bot, _chat, _computer) = tool_bot(&mut owner_socket, base).await;
    let group = shared_board(&running, &mut owner_socket, member_id, bot).await;

    // Pause the departure after its first stop, while the Member is still
    // recorded and therefore still holds Post in the Group.
    let pause = neha_space::test_support::server::pause_member_leave(member_id);
    let running = std::sync::Arc::new(running);
    let leaving = account_of(&running, &member_token).await;
    let departing = std::sync::Arc::clone(&running);
    let departure = tokio::spawn(async move {
        neha_space::test_support::server::remove_account(&departing, &leaving, 1).await
    });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the departure stopped the Member's Runs");

    // The Board scheduler claims a new Task the Member owns in the container
    // they will lose Post in before the final membership commit.
    let created = command(
        &mut member_socket,
        Id::new(),
        CommandCall::TaskCreate {
            group,
            title: None,
            text: "a late task".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let late_task = id_of(&created["task"]);
    let late_run = wait_task_claimed(&mut member_socket, late_task).await;
    wait_status(&mut member_socket, late_run, "running").await;
    pause.release();
    tokio::time::timeout(Duration::from_secs(10), departure)
        .await
        .expect("the departure finished")
        .unwrap()
        .unwrap();
    let running = std::sync::Arc::try_unwrap(running).ok().unwrap();

    let canceled = wait_task_state(&mut owner_socket, late_task, "canceled").await;
    assert_eq!(canceled["active_run"], json!(null));
    let events = live_record(&running).await;
    let transitions = task_transitions(&events, late_task);
    let states: Vec<Value> = transitions
        .iter()
        .map(|event| event.data["state"].clone())
        .collect();
    assert_eq!(
        states,
        vec![json!("claimed"), json!("canceled")],
        "the late claim is canceled without becoming ready: {states:?}"
    );
    let cancel = transitions.last().expect("the late Task was canceled");
    assert_eq!(cancel.data["reason"], json!("owner left the Space"));
    let run_end = events
        .iter()
        .find(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(late_run))
        .expect("the late Run ended");
    assert_eq!(run_end.data["status"], json!("cancelled"));
    assert_eq!(
        run_end.command, cancel.command,
        "the final stop cancels the late claim in one transaction"
    );
    let removed_seq = events
        .iter()
        .find(|event| event.kind == EventKind::UserRemoved)
        .expect("the departure commits UserRemoved")
        .seq;
    assert!(cancel.seq < removed_seq, "cancel precedes UserRemoved");
    assert!(run_end.seq < removed_seq, "Run stop precedes UserRemoved");

    member_socket.close(None).await.unwrap();
    provider_task.abort();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_departing_members_release_does_not_reset_a_task_that_settled_first() {
    let (_dir, running, invite) = running().await;
    let (mut owner_socket, _owner) = admin(&running, &invite).await;
    let member = join(&running, &invite, "owner-of-a-bot", "pw").await;
    let member_id = id_of(&member["account"]["id"]);
    let member_token = member["token"].as_str().unwrap().to_owned();
    let mut member_socket = open_socket(&running, &member_token).await;
    let (base, provider_task, gates, recorded, script) = gated_provider_with_script(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        text("the parent is done"),
        hold_tool("shell", json!({"command": "printf child"})),
        text(neha_loop::silent::NO_REPLY),
        text(neha_loop::silent::NO_REPLY),
        text(neha_loop::silent::NO_REPLY),
    ])
    .await;
    command(&mut owner_socket, Id::new(), provider_add(base)).await;
    // The member owns the Bot as well as the Task it works on.
    let bot = id_of(
        &command(
            &mut member_socket,
            Id::new(),
            CommandCall::BotCreate(BotCreate {
                description: None,
                name: "Member Bot".to_owned(),
                computer: None,
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
            }),
        )
        .await["bot"]["id"],
    );
    command(
        &mut member_socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
    // The member owns the Group too; the owner stays as its manager.
    let owner = account_of(&running, &_owner).await;
    let group = create_group_with_bot(&mut member_socket, bot, vec![owner.id]).await;
    command(
        &mut member_socket,
        Id::new(),
        CommandCall::GroupGrantSet {
            group,
            principal: GroupPrincipal::User { id: owner.id },
            role: GroupRole::Manage,
        },
    )
    .await;
    let created = command(
        &mut member_socket,
        Id::new(),
        CommandCall::TaskCreate {
            group,
            title: None,
            text: "the member's own task".to_owned(),
            state: None,
            start_run: None,
            assignee: Some(bot),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    script.lock().unwrap()[4] = ScriptedReply::Tool {
        name: neha_loop::tools::TASK_COMPLETE.to_owned(),
        arguments: json!({"task": task}),
    };
    let parent = wait_task_claimed(&mut member_socket, task).await;
    wait_status(&mut member_socket, parent, "running").await;
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    reach_start_pause(&child_pause).await;
    wait_for_requests(&recorded, 2).await;
    child_pause.release();
    wait_status(&mut member_socket, parent, "succeeded").await;
    let child = wait_for_subagents(&running, group, 1).await[0];
    gates[1].open();
    // The member is the child's Acting User, so their own socket reads and
    // answers the card while the departure waits.
    let card = child_approval(&mut member_socket, child).await;
    wait_task_state(&mut member_socket, task, "blocked").await;

    // The departure reads the blocked claim, then waits: the claim settles in
    // that window, so the release has to re-verify what it read.
    let pause = neha_space::test_support::server::pause_claim_release(member_id);
    let running = std::sync::Arc::new(running);
    let leaving = account_of(&running, &member_token).await;
    let departing = std::sync::Arc::clone(&running);
    let departure = tokio::spawn(async move {
        neha_space::test_support::server::remove_account(&departing, &leaving, 1).await
    });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the departure read the claim and paused");
    decide_approval(&mut member_socket, id_of(&card["approval"]), true, false).await;
    let completed = wait_task_state(&mut member_socket, task, "completed").await;
    assert_eq!(completed["active_run"], json!(null));
    pause.release();
    tokio::time::timeout(Duration::from_secs(10), departure)
        .await
        .expect("the departure finished")
        .unwrap()
        .unwrap();
    let running = std::sync::Arc::try_unwrap(running).ok().unwrap();

    let settled = task_show(&mut owner_socket, task).await;
    assert_eq!(
        settled["state"], "completed",
        "a claim that settled before the release keeps its settlement"
    );
    assert_eq!(settled["active_run"], json!(null));
    let states: Vec<Value> = task_transitions(&live_record(&running).await, task)
        .iter()
        .map(|event| event.data["state"].clone())
        .collect();
    assert_eq!(
        states,
        vec![
            json!("claimed"),
            json!("blocked"),
            json!("claimed"),
            // The delivery Run takes the binding before the completion.
            json!("claimed"),
            json!("completed")
        ],
        "the completed Task records no release: {states:?}"
    );

    member_socket.close(None).await.unwrap();
    provider_task.abort();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A Group whose Board claimant is `bot`, which `member` may post to.
async fn shared_board(running: &Running, owner_socket: &mut Socket, member_id: Id, bot: Id) -> Id {
    let group = create_group_with_bot(owner_socket, bot, vec![member_id]).await;
    command(
        owner_socket,
        Id::new(),
        CommandCall::GroupGrantSet {
            group,
            principal: GroupPrincipal::User { id: member_id },
            role: GroupRole::Post,
        },
    )
    .await;
    let board = id_of(
        &command(
            owner_socket,
            Id::new(),
            CommandCall::BoardCreate {
                description: None,
                name: "Shared Board".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                public: false,
                claimants: vec![bot],
                tags: Vec::new(),
            },
        )
        .await["board"],
    );
    crate::legacy_attachment(running, group, board).await;
    group
}

#[tokio::test(flavor = "multi_thread")]
async fn board_stop_authority_ends_with_the_binding() {
    let (_dir, running, invite) = running().await;
    let (mut owner_socket, _owner) = admin(&running, &invite).await;
    let member = join(&running, &invite, "member", "pw").await;
    let member_id = id_of(&member["account"]["id"]);
    let member_token = member["token"].as_str().unwrap().to_owned();
    let mut member_socket = open_socket(&running, &member_token).await;
    let manager = join(&running, &invite, "manager", "pw").await;
    let manager_id = id_of(&manager["account"]["id"]);
    let manager_token = manager["token"].as_str().unwrap().to_owned();
    let mut manager_socket = open_socket(&running, &manager_token).await;
    let (base, provider_task, gates, recorded, script) = gated_provider_with_script(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        text("pending"),
        hold("the released parent keeps its turn"),
        hold("the child keeps working"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut owner_socket, base).await;
    let group = shared_board(&running, &mut owner_socket, member_id, bot).await;
    command(
        &mut owner_socket,
        Id::new(),
        CommandCall::GroupGrantSet {
            group,
            principal: GroupPrincipal::User { id: manager_id },
            role: GroupRole::Manage,
        },
    )
    .await;

    // The member's Task runs on the owner's Bot and releases itself from the
    // Bot's own tool call; the Run keeps its turn.
    let created = command(
        &mut member_socket,
        Id::new(),
        CommandCall::TaskCreate {
            group,
            title: None,
            text: "a task that is released".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    script.lock().unwrap()[1] = ScriptedReply::Tool {
        name: neha_loop::tools::TASK_RELEASE.to_owned(),
        arguments: json!({"task": task}),
    };
    let run = wait_task_claimed(&mut member_socket, task).await;
    wait_status(&mut member_socket, run, "running").await;
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    reach_start_pause(&child_pause).await;
    wait_for_requests(&recorded, 3).await;
    child_pause.release();
    let released = wait_task_state(&mut member_socket, task, "ready").await;
    assert_eq!(released["active_run"], json!(null));
    assert_eq!(
        wait_status(&mut member_socket, run, "running").await["status"],
        "running",
        "the released Run keeps working"
    );
    let before = task_state_events(&running, task).await.len();

    // Board Manage may not stop a Run that is no longer a Task's binding. (The
    // Bot's owner keeps the ordinary exception for a User their Bot does not
    // admit, which is not Board authority.)
    let denied = try_command(&mut manager_socket, Id::new(), CommandCall::RunStop { run })
        .await
        .expect_err("Board stop authority covers only a current binding");
    assert_eq!(denied.0, ErrorCode::NotFound);
    assert_eq!(
        wait_status(&mut member_socket, run, "running").await["status"],
        "running"
    );

    // The User the Run acts for stops it under the ordinary rule.
    let stopped = command(&mut member_socket, Id::new(), CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    let after_events = task_state_events(&running, task).await;
    let after_states: Vec<Value> = after_events
        .iter()
        .map(|event| event.data["state"].clone())
        .collect();
    // Stopping the released Run also ends its child Subagent, so the Bot can
    // become free and the Board may claim the still-ready Task again. That new
    // claim is not a transition of the stopped binding; the stop itself never
    // fails, completes, or releases the Task.
    assert!(
        after_events.len() <= before + 1,
        "stopping a released Run adds at most a fresh claim: {after_states:?}"
    );
    assert!(
        after_states[before..]
            .iter()
            .all(|state| state == "claimed"),
        "stopping a released Run does not fail or settle the Task: {after_states:?}"
    );
    let current = task_show(&mut owner_socket, task).await;
    if after_events.len() == before {
        // A fresh claim may land between the two reads after the event list
        // was taken; either way the stopped binding is not active.
        assert!(
            (current["state"] == json!("ready") && current["active_run"].is_null())
                || (current["state"] == json!("claimed")
                    && current["active_run"].is_string()
                    && current["active_run"] != json!(run)),
            "a released Task is ready or freshly claimed: {current}"
        );
    } else {
        let claimed = after_events.last().expect("the fresh claim event");
        assert_eq!(current["state"], json!("claimed"));
        assert_eq!(current["active_run"], claimed.data["run"]);
        assert_ne!(
            current["active_run"],
            json!(run),
            "a new Run owns the claim"
        );
    }
    let subagent = subagent_of(&running, wait_for_subagents(&running, group, 1).await[0]).await;
    command(
        &mut member_socket,
        Id::new(),
        CommandCall::SubagentStop { subagent },
    )
    .await;

    manager_socket.close(None).await.unwrap();
    member_socket.close(None).await.unwrap();
    provider_task.abort();
    owner_socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// The recorded answer of one Run's Subagent tool calls.
async fn subagent_tool_answers(running: &Running, run: Id) -> Vec<String> {
    live_record(running)
        .await
        .iter()
        .filter(|event| {
            event.kind == EventKind::SubagentAnswered && event.data["run"] == json!(run)
        })
        .filter_map(|event| event.data["answer"].as_str().map(ToOwned::to_owned))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn subagent_stop_answers_only_to_the_lanes_own_claim() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded, script) = gated_provider_with_script(vec![
        // The ordinary parent spawns its child, then ends.
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Ordinary", "prompt": "Find ordinary"}),
        ),
        text("the ordinary parent finished"),
        hold("the ordinary child keeps working"),
        // The Task's Run tries to stop the ordinary child, then spawns its own.
        hold_tool(
            neha_loop::tools::SUBAGENT_STOP,
            json!({"subagent": Id::new()}),
        ),
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Claimed", "prompt": "Find claimed"}),
        ),
        text("the claimed parent finished"),
        hold("the claimed child keeps working"),
        // A later ordinary Run tries to stop the Task's child.
        hold_tool(
            neha_loop::tools::SUBAGENT_STOP,
            json!({"subagent": Id::new()}),
        ),
        text("nothing to stop"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;

    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "an ordinary thread".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: None,
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: true,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let ordinary = run_of(&sent);
    let root = id_of(&sent["message"]);
    wait_status(&mut socket, ordinary, "running").await;
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    reach_start_pause(&child_pause).await;
    wait_for_requests(&recorded, 2).await;
    child_pause.release();
    wait_status(&mut socket, ordinary, "succeeded").await;
    let children = wait_for_subagents(&running, group, 1).await;
    let ordinary_child = children[0];
    wait_status(&mut socket, ordinary_child, "running").await;
    // Wait until the ordinary child claims script[2] before launching claim_run,
    // otherwise the two concurrent runs race for script[2] vs script[3].
    wait_for_requests(&recorded, 3).await;
    let ordinary_lane = subagent_of(&running, ordinary_child).await;

    // The thread's root becomes a Task: its Run may not reach the ordinary
    // child that was already there.
    script.lock().unwrap()[3] = hold_tool(
        neha_loop::tools::SUBAGENT_STOP,
        json!({"subagent": ordinary_lane}),
    );
    let promoted = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskPromote {
            message: root,
            board: None,
            title: None,
            state: None,
            assignee: Some(bot),
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await;
    let task = id_of(&promoted["task"]);
    let claim_run = wait_task_claimed(&mut socket, task).await;
    wait_for_requests(&recorded, 4).await;
    // Gates are numbered by held reply: the Task's Run's stop, then its spawn.
    gates[2].open();
    wait_for_requests(&recorded, 5).await;
    assert!(
        subagent_tool_answers(&running, claim_run)
            .await
            .iter()
            .any(|answer| answer.contains("does not belong")),
        "the Task's Run is refused the ordinary lane"
    );
    assert_eq!(
        wait_status(&mut socket, ordinary_child, "running").await["status"],
        "running",
        "a Task's Run does not stop an ordinary Subagent"
    );

    // Its own child then works past the parent's end.
    let claimed_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[3].open();
    reach_start_pause(&claimed_pause).await;
    wait_for_requests(&recorded, 6).await;
    claimed_pause.release();
    wait_status(&mut socket, claim_run, "succeeded").await;
    let children = wait_for_subagents(&running, group, 2).await;
    let claimed_child = children[1];
    wait_status(&mut socket, claimed_child, "running").await;
    // Wait until the claimed child claims script[6] before launching the later
    // ordinary run, otherwise they race for script[6] vs script[7].
    wait_for_requests(&recorded, 7).await;
    let claimed_lane = subagent_of(&running, claimed_child).await;
    let claimed = task_show(&mut socket, task).await;
    assert_eq!(claimed["state"], "claimed");
    assert_eq!(claimed["active_run"], json!(claim_run));

    // An ordinary Run of the same User and Thread may not stop it either.
    script.lock().unwrap()[7] = hold_tool(
        neha_loop::tools::SUBAGENT_STOP,
        json!({"subagent": claimed_lane}),
    );
    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "stop that child".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: Some(root),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let later = run_of(&sent);
    wait_for_requests(&recorded, 8).await;
    gates[5].open();
    wait_status(&mut socket, later, "succeeded").await;
    assert!(
        subagent_tool_answers(&running, later)
            .await
            .iter()
            .any(|answer| answer.contains("does not belong")),
        "an ordinary Run is refused a Task's child"
    );
    assert_eq!(
        wait_status(&mut socket, claimed_child, "running").await["status"],
        "running"
    );
    let still = task_show(&mut socket, task).await;
    assert_eq!(still["state"], "claimed");
    assert_eq!(still["active_run"], json!(claim_run));

    // The User's own Stop keeps its authority over either Subagent.
    command(
        &mut socket,
        Id::new(),
        CommandCall::SubagentStop {
            subagent: claimed_lane,
        },
    )
    .await;
    assert_eq!(
        wait_status(&mut socket, claimed_child, "cancelled").await["status"],
        "cancelled"
    );
    let completed = wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(completed["active_run"], json!(null));
    command(
        &mut socket,
        Id::new(),
        CommandCall::SubagentStop {
            subagent: ordinary_lane,
        },
    )
    .await;

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_child_of_an_ended_parent_asks_without_an_expiry() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        text("the parent finished its turn"),
        hold_tool("shell", json!({"command": "printf child"})),
        text(neha_loop::silent::NO_REPLY),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    ask_before_shell(&mut socket, bot).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let (_task, _root, run) = create_assigned_task(&mut socket, group, bot, "research X").await;

    // The parent ends and leaves Hot state before its child asks anything.
    wait_status(&mut socket, run, "running").await;
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    reach_start_pause(&child_pause).await;
    wait_for_requests(&recorded, 2).await;
    child_pause.release();
    wait_status(&mut socket, run, "succeeded").await;
    let children = wait_for_subagents(&running, group, 1).await;
    let child = children[0];
    {
        let state = running.test_fields().state.read().unwrap();
        assert!(
            !state.runs.contains_key(&run),
            "the ended parent left Hot state"
        );
    }

    // Only now does the child ask: its parent is no longer resident, and the
    // claim is read from the record.
    gates[1].open();
    let card = child_approval(&mut socket, child).await;
    assert!(
        card["expires_at"].is_null(),
        "a Board Task Subagent's Approval has no unattended expiry: {card}"
    );
    let requested = live_record(&running)
        .await
        .into_iter()
        .find(|event| {
            event.kind == EventKind::ApprovalRequested && event.data["run"] == json!(child)
        })
        .expect("the child asked");
    assert!(
        requested.data["expires_at"].is_null(),
        "the record carries no deadline: {}",
        requested.data["expires_at"]
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_completes_a_board_task_while_conversing_in_chat() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, gates, recorded) =
        gated_provider(vec![hold("chat reply"), text("board done")]).await;
    let (bot, chat, _) = tool_bot(&mut socket, base).await;
    let board = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;

    // Hold the Bot mid-turn in its 1:1 Chat.
    let chat_run = run_of(&submit(&mut socket, chat, "chat question", None).await);
    wait_status(&mut socket, chat_run, "running").await;
    wait_for_requests(&recorded, 1).await;

    // While the Chat Run is still held, the same Bot claims and completes a
    // Ready Task on the standalone Board concurrently.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "board work".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    wait_task_state(&mut socket, task, "in_progress").await;
    assert_eq!(claimers(&running, task).await, [json!(bot)]);
    assert_eq!(
        show_run(&mut socket, chat_run).await["status"],
        "running",
        "the Chat Run stayed in flight while the Board Task finished"
    );

    gates[0].open();
    wait_status(&mut socket, chat_run, "succeeded").await;
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn board_spreads_ready_tasks_to_claimant_with_fewest_active_lanes() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, gates, recorded) = gated_provider(vec![
        hold("bot_a chat"),
        hold("task 1 on bot_b"),
        text("task 2 on bot_a"),
    ])
    .await;
    let (bot_a, bot_a_chat, _) = tool_bot(&mut socket, base).await;
    let (bot_b, _, _) = hosted_bot(&mut socket).await;
    let board = standalone_board(&mut socket, vec![bot_a, bot_b], vec![bot_a, bot_b], vec![]).await;

    // Give bot_a 1 active Main lane in its 1:1 Chat; bot_b has 0 active lanes.
    let chat_run = run_of(&submit(&mut socket, bot_a_chat, "busy chat", None).await);
    wait_status(&mut socket, chat_run, "running").await;
    wait_for_requests(&recorded, 1).await;

    // Unassigned Task 1 prefers bot_b because 0 active Main lanes < 1.
    let (task1, _, run1) = create_task_claimed(&mut socket, board, None, "first task").await;
    wait_status(&mut socket, run1, "running").await;
    wait_for_requests(&recorded, 2).await;
    assert_eq!(
        claimers(&running, task1).await,
        [json!(bot_b)],
        "the claimant with fewer active Main lanes wins the first Ready Task"
    );

    // While bot_b holds Task 1 on this Board, Task 2 goes to bot_a (still
    // below its per-Bot concurrency cap and idle on this Board).
    let created2 = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "second task".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task2 = id_of(&created2["task"]);
    wait_task_state(&mut socket, task2, "in_progress").await;
    assert_eq!(
        claimers(&running, task2).await,
        [json!(bot_a)],
        "the second Ready Task spreads to the other available claimant"
    );

    gates[1].open();
    wait_task_state(&mut socket, task1, "in_progress").await;
    gates[0].open();
    wait_status(&mut socket, chat_run, "succeeded").await;

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_queued_board_task_run_pauses_the_task_instead_of_reassigning_it() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 1\n").await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, _gates, _recorded) = gated_provider(vec![text("claimed by bot b")]).await;
    let (bot_a, _, _) = tool_bot(&mut socket, base).await;
    let (bot_b, _, _) = hosted_bot(&mut socket).await;
    let board = standalone_board(&mut socket, vec![bot_a], vec![bot_a], vec![]).await;

    // Pause bot_a before its Board Task Run starts so it stays Queued.
    let pause = neha_space::test_support::server::pause_start_for_test(bot_a);
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "hand off to another claimant".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    let run_a = id_of(&wait_task_state(&mut socket, task, "claimed").await["active_run"]);
    reach_start_pause(&pause).await;
    assert_eq!(show_run(&mut socket, run_a).await["status"], "queued");

    // Replace claimants with bot_b so bot_a can no longer reclaim this Task.
    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardGrantSet {
            board,
            principal: GroupPrincipal::Bot { id: bot_b },
            role: GroupRole::Post,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardUpdate {
            board,
            name: None,
            claimants: Some(vec![bot_b]),
            tags: None,
            description: None,
            clear_description: false,
        },
    )
    .await;

    // Stopping bot_a's Queued Run pauses the Task; idle claimant bot_b must
    // not pick up stopped work until the User continues it.
    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run: run_a }).await;
    assert_eq!(stopped["status"], "cancelled");
    pause.release();

    assert_eq!(
        wait_task_state(&mut socket, task, "paused").await["state"],
        "paused"
    );
    assert_eq!(
        claimers(&running, task).await,
        [json!(bot_a)],
        "a paused Task is never auto-claimed by another idle claimant"
    );

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fail_stale_runs_preserves_resumable_run_parked_at_concurrency_cap() {
    use neha_space::test_support::expiry::{Clock, ManualClock};
    use neha_space::test_support::server::start_with_clock;
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[limits]\nmax_concurrent_runs_per_bot = 1\n",
    )
    .unwrap();
    let clock = Arc::new(ManualClock::default());
    // Align ManualClock with wall-clock Timestamp::now() before any Run starts
    // so both `chat_run`'s 24h budget_deadline and `canary_run`'s started_at
    // share the same epoch.
    let align_us = (neha::time::Timestamp::now().as_microseconds() - clock.now().as_microseconds())
        .max(0) as u64;
    clock.advance(Duration::from_micros(align_us));
    let running = start_with_clock(test_home(dir.path()), 0, clock.clone())
        .await
        .unwrap();
    let (mut socket, _owner) = admin(&running, "").await;

    // Script:
    // 0: Chat Run requests a shell tool that asks for Approval -> enters Waiting.
    // 1: Board Task Run takes the Bot's single concurrency slot and holds mid-turn.
    // 2: Chat Run resumes after Board Task finishes and completes.
    let (base, provider, gates, recorded) = gated_provider(vec![
        tool("shell", json!({"command": "printf ok"})),
        hold("board holding the single concurrency slot"),
        text("resumed chat completed"),
    ])
    .await;
    let (bot, chat, _) = tool_bot(&mut socket, base).await;
    let (canary_bot, canary_chat, _) = hosted_bot(&mut socket).await;
    ask_before_shell(&mut socket, bot).await;
    let board = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;

    // Step 1: Chat Run asks for Approval and enters Waiting, freeing the cap slot.
    let chat_run = run_of(&submit(&mut socket, chat, "run shell", None).await);
    wait_status(&mut socket, chat_run, "waiting").await;
    let approval = child_approval(&mut socket, chat_run).await;

    // Step 2: Board Task claims the Bot's single concurrency slot and holds mid-turn.
    let (board_task, _, board_run) =
        create_task_claimed(&mut socket, board, None, "hold cap").await;
    wait_status(&mut socket, board_run, "running").await;
    wait_for_requests(&recorded, 2).await;

    // Step 3: Answering the Approval transitions chat_run to Running (Resumable),
    // but max_concurrent_runs_per_bot = 1 parks it behind board_run.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: id_of(&approval["approval"]),
            allow: false,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    wait_status(&mut socket, chat_run, "running").await;

    // Seed a genuinely stale Running canary Run on canary_bot (no live pump)
    // through the production append path so we have a deterministic signal
    // that fail_stale_runs actually swept past RUN_STALE_AFTER.
    let owner_id = {
        let state = running.test_fields().state.read().unwrap();
        state.chats[&canary_chat].owner
    };
    let canary_run = neha_space::test_support::server::record_active_run_for_test(
        neha_space::test_support::server::server_for_test(&running),
        canary_bot,
        canary_chat,
        owner_id,
    )
    .await;

    // Advance ManualClock past RUN_STALE_AFTER (10m) while staying well inside
    // `chat_run`'s 24h budget_deadline.
    clock.advance(Duration::from_secs(11 * 60));
    wait_status(&mut socket, canary_run, "failed").await;

    // chat_run was parked behind board_run's concurrency slot and MUST survive.
    assert_eq!(
        show_run(&mut socket, chat_run).await["status"],
        "running",
        "fail_stale_runs must not kill a Resumable Run parked at max_concurrent_runs_per_bot"
    );

    // Releasing board_run frees the slot and wakes chat_run cleanly to completion.
    gates[0].open();
    wait_task_state(&mut socket, board_task, "in_progress").await;
    wait_status(&mut socket, chat_run, "succeeded").await;

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn solo_board_bot_runs_parallel_tasks_up_to_concurrency_limit_and_multi_bot_spreads() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 2\n").await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    // Script:
    // 0: solo Task 1 holds
    // 1: solo Task 2 holds concurrently on the same solo Bot
    // 2: solo Task 3 completes after Task 1 frees a slot
    // 3: multi-Bot Task A holds on bot_a
    // 4: multi-Bot Task B spreads to idle bot_b
    let (base, provider, gates, recorded) = gated_provider(vec![
        hold("solo-1"),
        hold("solo-2"),
        text("solo-3"),
        hold("multi-a"),
        text("multi-b"),
    ])
    .await;
    let (solo_bot, _, _) = tool_bot(&mut socket, base).await;
    let solo_board = standalone_board(&mut socket, vec![solo_bot], vec![solo_bot], vec![]).await;

    let (t1, _, r1) = create_task_claimed(&mut socket, solo_board, None, "task 1").await;
    wait_status(&mut socket, r1, "running").await;
    wait_for_requests(&recorded, 1).await;

    // A second ready Task on the same solo Board is claimed in parallel.
    let (t2, _, r2) = create_task_claimed(&mut socket, solo_board, None, "task 2").await;
    wait_status(&mut socket, r2, "running").await;
    wait_for_requests(&recorded, 2).await;

    // A third ready Task waits because `max_concurrent_runs_per_bot = 2`.
    let created_t3 = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: solo_board,
            title: None,
            text: "task 3".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let t3 = id_of(&created_t3["task"]);
    assert_eq!(task_show(&mut socket, t3).await["state"], "ready");

    // Releasing Task 1 settles its slot and wakes Task 3 automatically.
    gates[0].open();
    wait_task_state(&mut socket, t1, "in_progress").await;
    wait_task_state(&mut socket, t3, "in_progress").await;
    gates[1].open();
    wait_task_state(&mut socket, t2, "in_progress").await;

    // On a multi-Bot Board, unassigned work still prefers an idle claimant
    // (`total_lanes == 0`) over stacking a second Task on a busy claimant.
    let (bot_b, _, _) = hosted_bot(&mut socket).await;
    let multi_board = standalone_board(
        &mut socket,
        vec![solo_bot, bot_b],
        vec![solo_bot, bot_b],
        vec![],
    )
    .await;
    let (ta, _, ra) = create_task_claimed(&mut socket, multi_board, Some(solo_bot), "hold a").await;
    wait_status(&mut socket, ra, "running").await;
    wait_for_requests(&recorded, 4).await;

    let created_tb = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: multi_board,
            title: None,
            text: "spread b".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let tb = id_of(&created_tb["task"]);
    wait_task_state(&mut socket, tb, "in_progress").await;
    assert!(
        task_state_events(&running, tb).await.iter().any(|event| {
            event.data["state"] == json!("claimed") && event.data["bot"] == json!(bot_b)
        }),
        "unassigned Task spreads to the idle claimant instead of stacking on solo_bot"
    );

    gates[2].open();
    wait_task_state(&mut socket, ta, "in_progress").await;

    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn raising_subagent_limit_wakes_a_queued_subagent_run() {
    use neha::surface::SpaceLimitPatch;

    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_subagents = 1\n").await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "First", "prompt": "Find first"}),
            ),
            text("first parent done"),
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Second", "prompt": "Find second"}),
            ),
            text("second parent done"),
            text(neha_loop::silent::NO_REPLY),
            text(neha_loop::silent::NO_REPLY),
        ],
        vec![hold("first child finished"), hold("second child finished")],
    )
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let send_root = |text: &str| {
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: None,
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        })
    };

    let first_parent = run_of(&command(&mut socket, Id::new(), send_root("first parent")).await);
    wait_status(&mut socket, first_parent, "succeeded").await;
    let children = wait_for_subagents(&running, group, 1).await;
    let first_child = children[0];
    wait_status(&mut socket, first_child, "running").await;

    let second_parent = run_of(&command(&mut socket, Id::new(), send_root("second parent")).await);
    wait_status(&mut socket, second_parent, "succeeded").await;
    let children = wait_for_subagents(&running, group, 2).await;
    let second_child = children[1];
    assert_eq!(
        show_run(&mut socket, second_child).await["status"],
        "queued",
        "the second Subagent parks behind max_concurrent_subagents = 1"
    );

    let updated = command(
        &mut socket,
        Id::new(),
        CommandCall::SpaceLimitsUpdate(neha::surface::SpaceLimitsUpdate {
            max_concurrent_runs_per_bot: SpaceLimitPatch::Keep,
            max_concurrent_subagents: SpaceLimitPatch::Set(2),
            automations_concurrent: SpaceLimitPatch::Keep,
        }),
    )
    .await;
    assert_eq!(
        updated["limits"]["max_concurrent_subagents"]["value"],
        json!(2)
    );
    wait_status(&mut socket, second_child, "running").await;

    child_gates[0].open();
    child_gates[1].open();
    wait_status(&mut socket, first_child, "succeeded").await;
    wait_status(&mut socket, second_child, "succeeded").await;

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn raising_main_limit_claims_a_ready_board_task() {
    use neha::surface::SpaceLimitPatch;

    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 1\n").await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider, gates, recorded) =
        gated_provider(vec![hold("chat active"), hold("board task answer")]).await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let board = standalone_board(&mut socket, vec![bot], vec![bot], vec![]).await;

    let chat_run = run_of(&submit(&mut socket, chat, "occupy the slot", None).await);
    wait_status(&mut socket, chat_run, "running").await;
    wait_for_requests(&recorded, 1).await;

    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskCreate {
            group: board,
            title: None,
            text: "wait for the second slot".to_owned(),
            state: None,
            start_run: None,
            assignee: Some(bot),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task = id_of(&created["task"]);
    assert_eq!(
        task_show(&mut socket, task).await["state"],
        "ready",
        "a Ready Task waits while the Bot is at its concurrency cap"
    );

    let updated = command(
        &mut socket,
        Id::new(),
        CommandCall::SpaceLimitsUpdate(neha::surface::SpaceLimitsUpdate {
            max_concurrent_runs_per_bot: SpaceLimitPatch::Set(2),
            max_concurrent_subagents: SpaceLimitPatch::Keep,
            automations_concurrent: SpaceLimitPatch::Keep,
        }),
    )
    .await;
    assert_eq!(
        updated["limits"]["max_concurrent_runs_per_bot"]["value"],
        json!(2)
    );
    let claimed = wait_task_state(&mut socket, task, "claimed").await;
    assert_eq!(claimed["claimed_by"], json!(bot));
    wait_for_requests(&recorded, 2).await;
    gates[1].open();
    wait_task_state(&mut socket, task, "in_progress").await;

    gates[0].open();
    wait_run(&mut socket, chat_run).await;
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}
