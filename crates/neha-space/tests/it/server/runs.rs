//! Run execution, retries, usage, queueing, and recovery.

use super::*;
use neha::error::ErrorCode;

#[tokio::test(flavor = "multi_thread")]
async fn a_non_owner_run_hides_the_local_workspace_and_the_owners_directory() {
    use neha::record::BotAccess;
    use neha::surface::{BotSharing, GroupCreate, MessageSend, RunTrace};

    let (dir, running, invite) = running().await;
    let private = format!("{MACHINE_WORKSPACE}/private");
    let (mut local, _recorded, _gates) = local_bot_recording_gated(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("eve done"),
            tool("shell", json!({"command": "pwd"})),
            text("owner done"),
        ],
    )
    .await;

    // The machine's owner shares the Bot with Eve; in a shared Group Eve's
    // Run acts on the owner's Local Computer, in the Bot's folder inside the
    // owner's Workspace.
    let session = join(&running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let eve_token = session["token"].as_str().unwrap().to_owned();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotSharing(BotSharing {
            bot: local.bot,
            access: BotAccess::Named { users: vec![eve] },
        }),
    )
    .await;
    let mut eve_socket = open_socket(&running, &eve_token).await;
    let group: Id = serde_json::from_value(
        command(
            &mut local.socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                name: "Shared".to_owned(),
                description: None,
                users: vec![eve],
                bots: vec![local.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let trace = |run: Id| RunTrace {
        run,
        step_cursor: None,
        action_cursor: None,
        direction: None,
        limit: None,
        include_internal: true,
    };
    let workspace_path = format!("{MACHINE_WORKSPACE}/scout");
    let run_eve = run_of(
        &command(
            &mut eve_socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group,
                text: "run pwd".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: vec![local.bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await,
    );
    wait_status(&mut eve_socket, run_eve, "waiting").await;

    // The owner approves Eve's Local action; the machine answers with the
    // folder it ran in, which sits under the owner's Workspace.
    let approval = {
        let mut found = None;
        for _ in 0..500 {
            let cards = approvals_in(&mut local.socket, Some(group)).await;
            if let Some(card) = cards
                .into_iter()
                .find(|card| card["acting"] == json!(eve) && card["bot"] == json!(local.bot))
            {
                found = Some(card);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        found.expect("the Group card reaches the machine owner")
    };
    assert!(
        approval["cwd"].is_null(),
        "the owner's card for another User's Run names no directory: {approval}"
    );
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;
    let HostFrame::Action {
        id,
        working_dir,
        bot_folder,
        workspace,
        ..
    } = next_host_frame(&mut local.device).await
    else {
        panic!("expected Eve's action frame");
    };
    assert_eq!(working_dir, None, "the Group send names no directory");
    assert_eq!(
        workspace.as_deref(),
        Some(MACHINE_WORKSPACE),
        "the Run pins the owner's Workspace"
    );
    assert!(bot_folder.is_some(), "the Run names its folder");
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        &workspace_path,
    )
    .await;
    assert_eq!(
        wait_run(&mut eve_socket, run_eve).await["status"],
        "succeeded"
    );

    // Eve never learns the owner's Local directory: neither the trace's cwd
    // nor the tool result that echoed the folder names it.
    let shown = command(
        &mut eve_socket,
        Id::new(),
        CommandCall::RunTrace(trace(run_eve)),
    )
    .await;
    assert!(
        shown["cwd"].is_null(),
        "a non-owner trace never names a Local directory: {shown}"
    );
    let shown_text = serde_json::to_string(&shown).unwrap();
    assert!(
        !shown_text.contains(MACHINE_WORKSPACE),
        "a non-owner's tool result never names the owner's Workspace: {shown}"
    );
    let run_show = command(
        &mut eve_socket,
        Id::new(),
        CommandCall::RunShow { run: run_eve },
    )
    .await;
    assert!(
        !serde_json::to_string(&run_show)
            .unwrap()
            .contains(MACHINE_WORKSPACE),
        "a non-owner's own Run result never names the owner's Workspace: {run_show}"
    );

    // The owner's own Run names the directory they chose, and sees it.
    let run_owner = run_of(&submit_in(&mut local.socket, local.chat, "owner pwd", &private).await);
    let approval = approval_for_run(&mut local.socket, run_owner).await;
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;
    let HostFrame::Action {
        id,
        working_dir,
        workspace,
        ..
    } = next_host_frame(&mut local.device).await
    else {
        panic!("expected the owner's action frame");
    };
    assert_eq!(working_dir.as_deref(), Some(private.as_str()));
    assert_eq!(workspace.as_deref(), Some(MACHINE_WORKSPACE));
    reply_action(&mut local.device, id, ActionStatus::Succeeded, &private).await;
    assert_eq!(
        wait_run(&mut local.socket, run_owner).await["status"],
        "succeeded"
    );
    let shown = command(
        &mut local.socket,
        Id::new(),
        CommandCall::RunTrace(trace(run_owner)),
    )
    .await;
    assert_eq!(
        shown["cwd"],
        json!(private),
        "the machine owner keeps the Hot directory: {shown}"
    );
    assert!(
        serde_json::to_string(&shown).unwrap().contains(&private),
        "the owner sees their own directory in the tool result: {shown}"
    );

    // A restart reads both Runs from the record: the non-owner still gets no
    // directory and the owner still gets the one it worked in.
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    eve_socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let ada_token = sign_in(&restarted, "Ada").await;
    let eve_token = sign_in(&restarted, "Eve").await;
    let mut ada_socket = open_socket(&restarted, &ada_token).await;
    let mut eve_socket = open_socket(&restarted, &eve_token).await;
    let shown = command(
        &mut eve_socket,
        Id::new(),
        CommandCall::RunTrace(trace(run_eve)),
    )
    .await;
    assert!(
        shown["cwd"].is_null(),
        "a non-owner cold trace never names the owner's Local directory: {shown}"
    );
    assert!(
        !serde_json::to_string(&shown)
            .unwrap()
            .contains(MACHINE_WORKSPACE),
        "a non-owner cold trace never names the owner's Workspace: {shown}"
    );
    let shown = command(
        &mut ada_socket,
        Id::new(),
        CommandCall::RunTrace(trace(run_owner)),
    )
    .await;
    assert_eq!(
        shown["cwd"],
        json!(private),
        "the owner keeps the cold directory: {shown}"
    );
    ada_socket.close(None).await.unwrap();
    eve_socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_show_paused_after_sql_still_sees_the_hot_end() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("the held answer")]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "finish during the read", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    // Hold the read between its active SQL snapshot and its Hot read, then
    // commit the end in that window. The old two-branch read lost the Run.
    let pause = neha_space::test_support::commands::pause_run_show_after_snapshot_for_test(run);
    let mut reader = open_socket(&running, &token).await;
    let reading = tokio::spawn(async move {
        let shown = try_command(&mut reader, Id::new(), CommandCall::RunShow { run }).await;
        (reader, shown)
    });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("RunShow pauses after its active SQL snapshot");

    gates[0].open();
    let finished = tokio::time::timeout(Duration::from_secs(10), wait_run(&mut socket, run))
        .await
        .expect("the Run finishes while RunShow is paused");
    assert_eq!(finished["status"], "succeeded");

    pause.release();
    let (mut reader, shown) = tokio::time::timeout(Duration::from_secs(10), reading)
        .await
        .expect("RunShow resumes")
        .unwrap();
    let shown = shown
        .expect("a Run that finished between the reads still exists")
        .1;
    assert_eq!(shown["status"], "succeeded", "{shown}");

    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_paused_after_sql_reports_the_end_instead_of_not_found() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("the held answer")]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "finish during the stop", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    // The stop must observe the end that commits after its identity snapshot,
    // not mistake the now-terminal Hot row for a missing active Run.
    let pause = neha_space::test_support::commands::pause_run_stop_after_identity_for_test(run);
    let mut stopper = open_socket(&running, &token).await;
    let stopping = tokio::spawn(async move {
        let stopped = try_command(&mut stopper, Id::new(), CommandCall::RunStop { run }).await;
        (stopper, stopped)
    });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("RunStop pauses after its active SQL identity read");

    gates[0].open();
    let finished = tokio::time::timeout(Duration::from_secs(10), wait_run(&mut socket, run))
        .await
        .expect("the Run finishes while RunStop is paused");
    assert_eq!(finished["status"], "succeeded");

    pause.release();
    let (mut stopper, stopped) = tokio::time::timeout(Duration::from_secs(10), stopping)
        .await
        .expect("RunStop resumes")
        .unwrap();
    assert!(
        matches!(
            stopped,
            Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("already finished")
        ),
        "{stopped:?}"
    );

    stopper.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn a_restart_answers_an_interrupted_run() {
    use neha::record::EventKind;
    use std::sync::{Arc, Mutex};
    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

    #[derive(Clone, Default)]
    struct Fields(Arc<Mutex<Vec<Vec<String>>>>);
    struct Record(Vec<String>);
    impl Visit for Record {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={value:?}", field.name()));
        }
    }
    impl<S: Subscriber> Layer<S> for Fields {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut record = Record(vec![format!("level={}", event.metadata().level())]);
            event.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }
    }

    let fields = Fields::default();
    let subscriber = tracing_subscriber::registry().with(fields.clone());
    let _guard = tracing::subscriber::set_default(subscriber);

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open_fast_for_test(&home).await.unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let command = Id::new();
    let drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                Author::User(user),
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(user),
                json!({"computer": computer, "owner": user, "kind": "managed", "workspace": "/tmp/workspace"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                Author::User(user),
                json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                Author::User(user),
                json!({"chat": chat, "owner": user, "bot": bot}),
            ),
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(user),
                json!({"message": message, "chat": chat, "text": "hello", "run": run}),
            ),
            EventDraft::new(
                EventKind::RunStarted,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "message": message,
                    "command": command,
                }),
            )
            .acting(user),
            EventDraft::new(
                EventKind::RunStep,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "step": 1,
                    "usage": {"uncached_input": 5, "cache_read": 0, "cache_write": 0, "output": 2, "reasoning": 0},
                    "tool_calls": 0,
                }),
            )
            .acting(user),
        ];
    store
        .append(AppendRequest::new(command, "seed", drafts))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::start(home, 0).await.unwrap();
    {
        let recovered = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .unwrap();
        let messages = running
            .test_fields()
            .store
            .reader()
            .messages_after(recovered.chat, None, Seq::ZERO, None)
            .await
            .unwrap();

        assert_eq!(recovered.status, neha_record::state::RunStatus::Failed);
        assert_eq!(recovered.usage.unwrap().budgeted(), 7);
        assert_eq!(recovered.reply, Some(messages.last().unwrap().id));
        assert_eq!(
            messages.last().unwrap().text,
            "I could not continue after the interruption: step 1 has no recorded reply."
        );

        let events = fields.0.lock().unwrap();
        let summary = events
            .iter()
            .find(|record| {
                record
                    .iter()
                    .any(|field| field == "event=run.recovery_summary")
            })
            .unwrap_or_else(|| panic!("the restart logs its recovery summary: {events:?}"));
        for expected in ["level=WARN", "resumed=0", "interrupted=1", "quiet=0"] {
            assert!(
                summary.iter().any(|field| field == expected),
                "{expected} in {summary:?}"
            );
        }
        let interrupted = events
            .iter()
            .find(|record| record.iter().any(|field| field == "event=run.interrupted"))
            .unwrap_or_else(|| panic!("the restart logs the interrupted run: {events:?}"));
        assert!(
            interrupted
                .iter()
                .any(|field| field == &format!("run_id={run}")),
            "the single-run log names the Run ID: {interrupted:?}"
        );
        assert!(
            interrupted
                .iter()
                .any(|field| field == "reason=step 1 has no recorded reply"),
            "the single-run log names the recovery reason: {interrupted:?}"
        );
    }
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_closes_an_unfinished_action_and_marks_the_run_interrupted() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open(&home).await.unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let command = Id::new();
    let action = Id::new();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({"computer": computer, "owner": user, "kind": "managed", "workspace": "/tmp/workspace"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "hello", "run": run}),
        ),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "call-1",
                    "tool": "screen_act",
                    "arguments": {"action": "click", "x": 1, "y": 2},
                    "refused": null,
                }],
                "usage": null,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "action": action,
                "run": run,
                "step": 1,
                "tool": "screen_act",
                "arguments": {"action": "click", "x": 1, "y": 2},
            }),
        )
        .acting(user),
    ];
    store
        .append(AppendRequest::new(command, "seed", drafts))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::start(home, 0).await.unwrap();
    let reader = running.test_fields().store.reader();
    let snapshot = reader
        .run_snapshot(run)
        .await
        .unwrap()
        .expect("the recovered Run");
    let recovered = snapshot.run;
    assert_eq!(recovered.status, neha_record::state::RunStatus::Failed);
    assert_eq!(recovered.error_code.as_deref(), Some("interrupted"));
    assert_eq!(
        recovered.error.as_deref(),
        Some(
            "the Space stopped before the run finished: step 1's screen_act action never returned and cannot be verified"
        )
    );
    assert_eq!(recovered.actions.len(), 1);
    assert!(
        recovered.actions[0].finished,
        "the unfinished Action records its unknown end"
    );
    assert_eq!(
        recovered.actions[0].status,
        neha::record::ActionStatus::Unknown
    );
    let messages = reader
        .messages_after(chat, None, Seq::ZERO, None)
        .await
        .unwrap();
    let reply = messages
        .iter()
        .find(|message| Some(message.id) == recovered.reply)
        .expect("the interrupted Run posts its explanation");
    assert_eq!(
        reply.text,
        "I could not continue after the interruption: step 1's screen_act action never returned and cannot be verified."
    );
    assert_eq!(messages.len(), 2, "only the user Message and the reply");
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_fails_an_interrupted_subagent_without_posting_a_message() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open(&home).await.unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let parent = Id::new();
    let subagent = Id::new();
    let command = Id::new();
    let action = Id::new();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({"computer": computer, "owner": user, "kind": "managed", "workspace": "/tmp/workspace"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "hello"}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command,
                "message": message,
                "origin": "subagent",
                "subagent": subagent,
                "subagent_title": "Helper",
                "subagent_parent": parent,
                "input": "check",
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command,
                "subagent": subagent,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "call-1",
                    "tool": "shell",
                    "arguments": {"command": "echo hi"},
                    "refused": null,
                }],
                "usage": null,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "action": action,
                "run": run,
                "step": 1,
                "tool": "shell",
                "arguments": {"command": "echo hi"},
            }),
        )
        .acting(user),
    ];
    store
        .append(AppendRequest::new(command, "seed-subagent", drafts))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::start(home, 0).await.unwrap();
    let reader = running.test_fields().store.reader();
    let snapshot = reader
        .run_snapshot(run)
        .await
        .unwrap()
        .expect("the recovered Subagent Run");
    let recovered = snapshot.run;
    assert_eq!(recovered.status, neha_record::state::RunStatus::Failed);
    assert_eq!(recovered.error_code.as_deref(), Some("interrupted"));
    assert_eq!(recovered.reply, None, "a Subagent failure posts no Message");
    assert_eq!(recovered.actions.len(), 1);
    assert!(
        recovered.actions[0].finished,
        "the Subagent's unfinished Action records its unknown end"
    );
    assert_eq!(
        recovered.actions[0].status,
        neha::record::ActionStatus::Unknown
    );
    let messages = reader
        .messages_after(chat, None, Seq::ZERO, None)
        .await
        .unwrap();
    assert_eq!(
        messages.len(),
        1,
        "the Subagent failure adds no MessageAdded: {messages:?}"
    );
    assert_eq!(messages[0].text, "hello");
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recovered_empty_reply_error_matches_message_text() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open_fast_for_test(&home).await.unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let command = Id::new();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({"computer": computer, "owner": user, "kind": "managed", "workspace": "/tmp/workspace"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "hello", "run": run}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command,
            }),
        )
        .acting(user),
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
        .acting(user),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "usage": {"uncached_input": 5, "cache_read": 0, "cache_write": 0, "output": 2, "reasoning": 0},
                "tool_calls": 0,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [],
                "usage": null,
            }),
        )
        .acting(user),
    ];
    store
        .append(AppendRequest::new(command, "seed", drafts))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::start(home, 0).await.unwrap();
    let mut recovered = None;
    for _ in 0..500 {
        recovered = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap();
        if recovered.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let recovered = recovered.expect("the recovered Run reaches a terminal row");
    let messages = running
        .test_fields()
        .store
        .reader()
        .messages_after(recovered.chat, None, Seq::ZERO, None)
        .await
        .unwrap();
    let reply = messages
        .iter()
        .find(|m| Some(m.id) == recovered.reply)
        .expect("the recovered failure posts a reply");
    assert_eq!(
        reply.text, "The Model returned an empty reply.",
        "the recovered Message carries the unified sentence"
    );
    assert_eq!(
        recovered.error.as_deref(),
        Some("The Model returned an empty reply."),
        "the RunFinished error matches the recovered Message text"
    );
    assert_eq!(
        recovered.error_code.as_deref(),
        Some("empty_reply"),
        "the recovered failure names its stable class"
    );
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_notifies_about_the_run_it_fails() {
    use neha::record::{Author, EventDraft, EventKind};

    const P256DH: &str =
        "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
    const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open_fast_for_test(&home).await.unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    // A push registration belongs to a Control Plane Session; this projected
    // fixture names one directly and never writes a Space-local Session row.
    let registered = Id::new();
    let bot = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let command = Id::new();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({"computer": computer, "owner": user, "kind": "managed", "workspace": "/tmp/workspace"}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "hello", "run": run}),
        ),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command,
            }),
        )
        .acting(user),
    ];
    store
        .append(AppendRequest::new(command, "seed", drafts))
        .await
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let device = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                .await
                .unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..read]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        tokio::io::AsyncWriteExt::write_all(
            &mut socket,
            b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
        )
        .await
        .unwrap();
        String::from_utf8_lossy(&request).to_lowercase()
    });

    // A push registration belongs to a Control Plane Session; this projected
    // fixture names one directly and never writes a Space-local Session row.
    store
        .save_push_subscriptions(vec![neha_record_sql::store::StoredPushSubscription {
            endpoint: format!("http://{address}/push"),
            account_id: user.to_string(),
            session_id: Some(registered.to_string()),
            p256dh: P256DH.to_owned(),
            auth: AUTH.to_owned(),
            created_at: 1,
        }])
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::support::start_with_loopback_push(home, 0)
        .await
        .unwrap();
    neha_space::test_support::server::register_test_session(
        &running,
        registered,
        user,
        &format!("test:{user}"),
        "Ada",
    );
    let request = tokio::time::timeout(std::time::Duration::from_secs(2), device)
        .await
        .expect("the recovered failure reached the device")
        .unwrap();
    assert!(request.contains("authorization: vapid t="), "{request}");
    assert!(request.contains("content-encoding: aes128gcm"), "{request}");
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_tool_is_marked_timed_out() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let running = neha_space::test_support::server::start_with_tool_timeout(
        home,
        0,
        std::time::Duration::from_millis(300),
    )
    .await
    .unwrap();
    let invite = String::new();
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "sleep 30"})),
        text("The command timed out."),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let started = std::time::Instant::now();
    let result = send(&mut socket, chat, "run sleep 30").await;

    assert_eq!(result["status"], "succeeded");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    let action = &shown["actions"][0];
    assert_eq!(action["tool"], "shell");
    assert_eq!(action["status"], "timed_out");
    assert!(
        action["output"].as_str().unwrap().contains("time limit"),
        "{}",
        action["output"]
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_on_one_chat_take_turns() {
    let (_dir, running, invite) = running().await;
    let (mut first, token) = admin(&running, &invite).await;
    let mut second = open_socket(&running, &token).await;
    let (base, provider_task) =
        scripted_provider(vec![text("first answer"), text("second answer")]).await;
    command(&mut first, Id::new(), provider_add(base)).await;
    let bot = command(
        &mut first,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let bot: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();

    // Hold the pump before it takes the Bot's admit lock, so both concurrent
    // Messages are admitted and recorded before the Bot works: the second Run
    // joins the queue without stopping the Run that already started. The
    // Messages take the same admit lock, so the pause must be before it; the
    // timeout fails the test instead of hanging if that ordering regresses.
    let pause = neha_space::test_support::server::pause_work_for_test(bot);
    let (left, right) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(
            submit(&mut first, chat, "from the first client", None),
            submit(&mut second, chat, "from the second client", None),
        )
    })
    .await
    .expect("both Messages are admitted while the pump pauses before admit");
    tokio::time::timeout(std::time::Duration::from_secs(10), pause.reached())
        .await
        .expect("the pump reaches the pause before it takes admit");
    pause.release();
    let (left, right) = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        tokio::join!(
            finish(&mut first, chat, left),
            finish(&mut second, chat, right),
        )
    })
    .await
    .expect("both Runs finish once the pump is released");
    assert_eq!(left["status"], "succeeded");
    assert_eq!(right["status"], "succeeded");
    assert_ne!(run_of(&left), run_of(&right));

    let messages = read_messages(
        &mut first,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let messages = messages.as_array().unwrap().clone();
    assert_eq!(messages.len(), 4, "{messages:?}");
    let user = messages
        .iter()
        .find(|message| message["author"]["kind"] == "user")
        .unwrap();
    let bot = messages
        .iter()
        .find(|message| message["author"]["kind"] == "bot")
        .unwrap();
    assert_eq!(bot["acting"], user["author"]["id"]);
    let mut replies: Vec<String> = messages
        .iter()
        .filter(|message| message["author"]["kind"] == "bot")
        .map(|message| message["text"].as_str().unwrap().to_owned())
        .collect();
    replies.sort();
    assert_eq!(replies, ["first answer", "second answer"]);

    // One Bot runs one run at a time: the second run starts after the first ends.
    let root = running.server_home();
    first.close(None).await.unwrap();
    second.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
    let store = Store::open_fast_for_test(&Home::open(&root).unwrap())
        .await
        .unwrap();
    let events = store.events_from(Seq::ZERO, 1000).await.unwrap().events;
    store.close().await.unwrap();
    let seq_of = |kind: EventKind, run: Id| {
        events
            .iter()
            .find(|event| event.kind == kind && event.data["run"] == json!(run))
            .unwrap_or_else(|| panic!("{kind:?} of run {run}"))
            .seq
    };
    let (first_run, second_run) = if seq_of(EventKind::RunStarted, run_of(&left))
        < seq_of(EventKind::RunStarted, run_of(&right))
    {
        (run_of(&left), run_of(&right))
    } else {
        (run_of(&right), run_of(&left))
    };
    assert!(seq_of(EventKind::RunStarted, second_run) > seq_of(EventKind::RunFinished, first_run));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_run_starts_after_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let running = crate::start(home, 0).await.unwrap();
    let invite = String::new();
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, gates, _recorded) =
        gated_provider(vec![hold("first answer"), text("second answer")]).await;
    let (chat, _computer, _machine, mut device) =
        paired_queued_bot(&mut socket, &running, machine_token_n(41), base).await;
    let bot: Id =
        serde_json::from_value(chat_view(&mut socket, chat).await["bot"].clone()).unwrap();

    // Hold the pump before it takes the admit lock, so both requests are
    // queued in the record and neither has started when the Space stops.
    let pause = neha_space::test_support::server::pause_work_for_test(bot);
    let first = submit(&mut socket, chat, "first", None).await;
    let first_run = run_of(&first);
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches its pre-admission pause");
    let second = submit(&mut socket, chat, "second", None).await;
    let second_run = run_of(&second);
    assert_eq!(second["status"], "queued");
    assert_eq!(second["position"], 2);

    let root = running.server_home();
    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;

    // The restart keeps the queue and drains it in the record's order.
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    wait_status(&mut socket, first_run, "running").await;
    gates[0].open();
    assert_eq!(
        wait_run(&mut socket, first_run).await["status"],
        "succeeded"
    );
    let shown = wait_run(&mut socket, second_run).await;
    assert_eq!(shown["status"], "succeeded");
    assert!(
        shown.get("position").is_none(),
        "a run that ended has no place in the queue"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_woken_worker_drains_the_whole_backlog() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let running = crate::start(home, 0).await.unwrap();
    let invite = String::new();
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, gates, _recorded) =
        gated_provider(vec![hold("one"), text("two"), text("three")]).await;
    let (chat, _computer, _machine, mut device) =
        paired_queued_bot(&mut socket, &running, machine_token_n(41), base).await;
    let bot: Id =
        serde_json::from_value(chat_view(&mut socket, chat).await["bot"].clone()).unwrap();

    // Hold the pump before it takes the admit lock, so the whole backlog
    // queues in the record without anything starting.
    let pause = neha_space::test_support::server::pause_work_for_test(bot);
    let first = submit(&mut socket, chat, "first", None).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches its pre-admission pause");
    let second = submit(&mut socket, chat, "second", None).await;
    let third = submit(&mut socket, chat, "third", None).await;
    assert_eq!(second["position"], 2);
    assert_eq!(third["position"], 3);
    let (first_run, second_run, third_run) = (run_of(&first), run_of(&second), run_of(&third));

    // The restart wakes each Bot once; one wake must work the whole backlog.
    let root = running.server_home();
    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    wait_status(&mut socket, first_run, "running").await;
    gates[0].open();
    assert_eq!(
        wait_run(&mut socket, first_run).await["status"],
        "succeeded"
    );
    assert_eq!(
        wait_run(&mut socket, second_run).await["status"],
        "succeeded"
    );
    assert_eq!(
        wait_run(&mut socket, third_run).await["status"],
        "succeeded"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_of_different_bots_run_in_parallel() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, gates, _recorded) =
        gated_provider(vec![hold("first"), hold("second")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let mut chats = Vec::new();
    for name in ["First", "Second"] {
        let bot = command(
            &mut socket,
            Id::new(),
            CommandCall::BotCreate(BotCreate {
                description: None,
                name: name.to_owned(),
                computer: None,
                thinking: None,

                model: None,
                picture: None,

                instructions: None,
            }),
        )
        .await;
        chats.push(serde_json::from_value::<Id>(bot["chat"]["id"].clone()).unwrap());
    }

    let first = submit(&mut socket, chats[0], "one", None).await;
    let second = submit(&mut socket, chats[1], "two", None).await;
    let (first_run, second_run) = (run_of(&first), run_of(&second));

    let mut overlapped = false;
    for _ in 0..200 {
        let left = show_run(&mut socket, first_run).await;
        let right = show_run(&mut socket, second_run).await;
        if left["status"] == "running" && right["status"] == "running" {
            overlapped = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        overlapped,
        "runs of different Bots must work at the same time"
    );
    gates[0].open();
    gates[1].open();
    assert_eq!(
        wait_run(&mut socket, first_run).await["status"],
        "succeeded"
    );
    assert_eq!(
        wait_run(&mut socket, second_run).await["status"],
        "succeeded"
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_runs_start_in_the_order_they_were_recorded() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, gates, _recorded) =
        gated_provider(vec![hold("one"), text("two"), text("three")]).await;
    let (chat, _computer, _machine, mut device) =
        paired_queued_bot(&mut socket, &running, machine_token_n(41), base).await;
    let bot: Id =
        serde_json::from_value(chat_view(&mut socket, chat).await["bot"].clone()).unwrap();

    // Holding the pump before admit keeps the arrivals in the queue rather
    // than letting each one redirect the run before it.
    let pause = neha_space::test_support::server::pause_work_for_test(bot);
    let first = submit(&mut socket, chat, "first", None).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches its pre-admission pause");
    let second = submit(&mut socket, chat, "second", None).await;
    let third = submit(&mut socket, chat, "third", None).await;
    assert_eq!(first["position"], 1);
    assert_eq!(second["position"], 2);
    assert_eq!(third["position"], 3);
    let runs = [run_of(&first), run_of(&second), run_of(&third)];

    pause.release();
    wait_status(&mut socket, runs[0], "running").await;
    gates[0].open();
    for run in runs {
        assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    }

    let root = running.server_home();
    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
    let events = record(&root).await;
    let queued = runs.map(|run| event_seq(&events, EventKind::RunQueued, run));
    let started = runs.map(|run| event_seq(&events, EventKind::RunStarted, run));
    assert!(
        queued.windows(2).all(|pair| pair[0] < pair[1]),
        "the record holds the runs in arrival order"
    );
    assert!(
        started.is_sorted(),
        "the runs start in the order the record queued them"
    );
    for pair in runs.windows(2) {
        assert!(
            event_seq(&events, EventKind::RunStarted, pair[1])
                > event_seq(&events, EventKind::RunFinished, pair[0]),
            "a run starts only after the run before it ends"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_run_moves_up_as_the_queue_moves() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, gates, _recorded) =
        gated_provider(vec![hold("one"), hold("two"), text("three")]).await;
    let (chat, _computer, _machine, mut device) =
        paired_queued_bot(&mut socket, &running, machine_token_n(41), base).await;
    let bot: Id =
        serde_json::from_value(chat_view(&mut socket, chat).await["bot"].clone()).unwrap();

    let pause = neha_space::test_support::server::pause_work_for_test(bot);
    let first = submit(&mut socket, chat, "first", None).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches its pre-admission pause");
    let second = submit(&mut socket, chat, "second", None).await;
    let third = submit(&mut socket, chat, "third", None).await;
    let (first_run, second_run, third_run) = (run_of(&first), run_of(&second), run_of(&third));
    assert_eq!(show_run(&mut socket, second_run).await["position"], 2);
    assert_eq!(show_run(&mut socket, third_run).await["position"], 3);

    pause.release();
    wait_status(&mut socket, first_run, "running").await;

    // The run at the head ends; the next one works and the last one moves up.
    gates[0].open();
    assert_eq!(
        wait_run(&mut socket, first_run).await["status"],
        "succeeded"
    );
    wait_status(&mut socket, second_run, "running").await;
    let shown = show_run(&mut socket, third_run).await;
    assert_eq!(shown["status"], "queued");
    assert_eq!(shown["position"], 2);

    gates[1].open();
    for run in [second_run, third_run] {
        assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    }
    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_requests_keep_their_recorded_order() {
    let (_dir, running, invite) = running().await;
    let (mut admin, token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![text("answer"); 8]).await;
    let (chat, _computer, _machine, mut device) =
        paired_queued_bot(&mut admin, &running, machine_token_n(41), base).await;
    let bot: Id = serde_json::from_value(chat_view(&mut admin, chat).await["bot"].clone()).unwrap();

    // Holding the pump before admit keeps every arrival in the queue, so the
    // burst takes its places without any later request steering an earlier one.
    let pump = neha_space::test_support::server::pause_work_for_test(bot);
    let mut sockets = Vec::new();
    for _ in 0..8 {
        sockets.push(open_socket(&running, &token).await);
    }
    let mut requests = Vec::new();
    for mut socket in sockets {
        requests.push(tokio::spawn(async move {
            command(
                &mut socket,
                Id::new(),
                CommandCall::MessageSend(MessageSend {
                    chat,
                    text: "burst".to_owned(),
                    file: None,
                    files: Vec::new(),

                    cwd: None,
                    cwd_writable: None,
                    mentions: Vec::new(),
                    all_bots: false,
                    reply_to: None,
                    in_flight_mode: None,
                    app_context: Vec::new(),
                    locale: None,
                }),
            )
            .await
        }));
    }
    let mut placed: Vec<(u64, Id)> = Vec::new();
    for request in requests {
        let queued = request.await.unwrap();
        assert_eq!(queued["status"], "queued");
        placed.push((
            queued["position"].as_u64().expect("a place in the queue"),
            run_of(&queued),
        ));
    }
    let mut places: Vec<u64> = placed.iter().map(|(place, _)| *place).collect();
    places.sort_unstable();
    assert_eq!(
        places,
        (1..=8).collect::<Vec<_>>(),
        "each confirmation must name its own place"
    );

    // Releasing the pump drains the burst in the record's order.
    pump.release();
    for (_, run) in &placed {
        assert_eq!(wait_run(&mut admin, *run).await["status"], "succeeded");
    }

    let root = running.server_home();
    device.close(None).await.unwrap();
    admin.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
    let events = record(&root).await;
    // The record orders the burst by the place each command confirmed.
    let mut by_queue: Vec<(Seq, u64, Id)> = placed
        .iter()
        .map(|(place, run)| (event_seq(&events, EventKind::RunQueued, *run), *place, *run))
        .collect();
    by_queue.sort_unstable();
    assert_eq!(
        by_queue
            .iter()
            .map(|(_, place, _)| *place)
            .collect::<Vec<_>>(),
        (1..=8).collect::<Vec<_>>(),
        "the record's order must be the places the commands confirmed"
    );
    let started: Vec<Seq> = by_queue
        .iter()
        .map(|(_, _, run)| event_seq(&events, EventKind::RunStarted, *run))
        .collect();
    assert!(started.is_sorted(), "the runs start in the record's order");
    for window in by_queue.windows(2) {
        assert!(
            event_seq(&events, EventKind::RunFinished, window[0].2)
                < event_seq(&events, EventKind::RunStarted, window[1].2),
            "one Bot runs one run at a time"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_command_does_not_hold_the_queue() {
    let (_dir, running, invite) = running().await;
    let (mut admin, token) = admin(&running, &invite).await;
    let (base, provider_task, gates, _recorded) =
        gated_provider(vec![hold("first answer"), text("answer")]).await;
    command(&mut admin, Id::new(), provider_add(base)).await;
    let bot = command(
        &mut admin,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let command_id = Id::new();
    let first = command(
        &mut admin,
        command_id,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "first".to_owned(),
            file: None,
            files: Vec::new(),

            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let first_run = run_of(&first);
    wait_status(&mut admin, first_run, "running").await;

    // A replay of the queued command returns its settled snapshot; the Run
    // keeps working.
    let mut replay_socket = open_socket(&running, &token).await;
    replay_socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: command_id,
                command: CommandCall::MessageSend(MessageSend {
                    chat,
                    text: "first".to_owned(),
                    file: None,
                    files: Vec::new(),

                    cwd: None,
                    cwd_writable: None,
                    mentions: Vec::new(),
                    all_bots: false,
                    reply_to: None,
                    in_flight_mode: None,
                    app_context: Vec::new(),
                    locale: None,
                }),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        match next_frame(&mut replay_socket, None).await {
            ServerFrame::Accepted { id } => {
                assert_eq!(id, command_id);
                break;
            }
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
    let replay = tokio::spawn(async move {
        loop {
            match next_frame(&mut replay_socket, None).await {
                ServerFrame::Confirmed { id, result } => {
                    assert_eq!(id, command_id);

                    return result;
                }
                ServerFrame::Heartbeat { .. }
                | ServerFrame::Event { .. }
                | ServerFrame::Snapshot { .. }
                | ServerFrame::Accepted { .. }
                | ServerFrame::Committed { .. } => {}
                other => panic!("unexpected frame {other:?}"),
            }
        }
    });

    // The Bot still takes a new request: the replay holds no place, and the
    // new Message queues behind the run it finds working.
    let mut next_socket = open_socket(&running, &token).await;
    let next = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        command(
            &mut next_socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat,
                text: "next".to_owned(),
                file: None,
                files: Vec::new(),

                cwd: None,
                cwd_writable: None,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: None,
                in_flight_mode: Some(InFlightMode::Queue),
                app_context: Vec::new(),
                locale: None,
            }),
        ),
    )
    .await
    .expect("a replay must not hold the Bot's queue");
    assert_eq!(next["status"], "queued");
    assert_eq!(next["position"], 2);

    gates[0].open();
    // The replay answered from the settled enqueue snapshot and did not hold
    // the Bot's queue through the send.
    let replayed = replay.await.unwrap();
    assert_eq!(replayed["targets"][0]["kind"], "queued");
    assert_eq!(replayed["targets"][0]["run"], first["run"]);
    assert_eq!(wait_run(&mut admin, first_run).await["status"], "succeeded");
    assert_eq!(
        wait_run(&mut admin, run_of(&next)).await["status"],
        "succeeded"
    );
    admin.close(None).await.unwrap();
    next_socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replay_that_misses_the_early_lookup_returns_the_settled_snapshot() {
    let (_dir, running, invite) = running().await;
    let (mut admin, token) = admin(&running, &invite).await;
    let (base, provider_task, gates, _recorded) = gated_provider(vec![hold("first answer")]).await;
    command(&mut admin, Id::new(), provider_add(base)).await;
    let bot = command(
        &mut admin,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let bot_id: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();
    let command_id = Id::new();
    fn send(chat: Id) -> CommandCall {
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "first".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        })
    }

    let pause = neha_space::test_support::commands::send_pause::pause_for_test(command_id);

    // The original send takes the Bot's lock plan and pauses before append, so
    // the duplicate's early lookup sees no record.
    let mut original_socket = open_socket(&running, &token).await;
    let original =
        tokio::spawn(async move { command(&mut original_socket, command_id, send(chat)).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the original send reaches the pause");

    let mut replay_socket = open_socket(&running, &token).await;
    let replay =
        tokio::spawn(async move { command(&mut replay_socket, command_id, send(chat)).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while neha_space::test_support::server::admit_waiters(bot_id) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the duplicate queues on the Bot's admit lock");

    pause.release();
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), original)
        .await
        .expect("the original send finishes")
        .unwrap();
    let first_run = run_of(&first);
    // The duplicate missed the early lookup, waited on the Bot's admit lock,
    // and then found the settled enqueue snapshot; it returns without waiting
    // for the Run and holds no lock the Run needs.
    let replayed = tokio::time::timeout(std::time::Duration::from_secs(5), replay)
        .await
        .expect("the replay returns from the settled snapshot")
        .unwrap();
    assert_eq!(replayed["status"], "queued", "{replayed}");
    assert_eq!(replayed["settled"], true);

    gates[0].open();
    assert_eq!(
        wait_status(&mut admin, first_run, "succeeded").await["status"],
        "succeeded"
    );

    admin.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_run_that_cannot_resume_is_failed() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let running = crate::start(home, 0).await.unwrap();
    let invite = String::new();
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    let (chat, _computer, _machine, mut device) =
        paired_queued_bot(&mut socket, &running, machine_token_n(41), base).await;
    let bot: Id =
        serde_json::from_value(chat_view(&mut socket, chat).await["bot"].clone()).unwrap();

    // Two requests queue while the pump is held; the second one's command is
    // replayed after the restart.
    let pause = neha_space::test_support::server::pause_work_for_test(bot);
    let first = submit(&mut socket, chat, "first", None).await;
    let first_run = run_of(&first);
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches its pre-admission pause");
    let command_id = Id::new();
    let second = command(
        &mut socket,
        command_id,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "second".to_owned(),
            file: None,
            files: Vec::new(),

            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    assert_eq!(second["status"], "queued");
    assert_eq!(second["position"], 2);
    let second_run = run_of(&second);

    // Take away the key both runs need after the restart.
    let provider = *running
        .test_fields()
        .state
        .read()
        .unwrap()
        .providers
        .keys()
        .next()
        .expect("the queued Bot's Provider");
    let database = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        running.server_home().join("db/neha.sqlite3").display()
    ))
    .await
    .unwrap();
    sqlx::query("DELETE FROM space_secrets WHERE name = ?")
        .bind(format!("provider:{provider}"))
        .execute(&database)
        .await
        .unwrap();
    database.close().await;
    let root = running.server_home();
    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;

    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    assert_eq!(wait_run(&mut socket, first_run).await["status"], "failed");
    let failed = wait_run(&mut socket, second_run).await;
    assert_eq!(failed["status"], "failed");

    // A retry of the command answers with the same settled enqueue snapshot
    // at once and records nothing new.
    let before = restarted.test_fields().store.last_seq().await.unwrap();
    let retried = command(
        &mut socket,
        command_id,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "second".to_owned(),
            file: None,
            files: Vec::new(),

            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    assert_eq!(retried["run"], second["run"]);
    assert_eq!(retried["status"], "queued");
    assert_eq!(
        restarted.test_fields().store.last_seq().await.unwrap(),
        before,
        "a retried command must not write again"
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shutdown_rejects_a_late_command() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let root = running.server_home();
    let before = running.test_fields().store.last_seq().await.unwrap();

    // The client keeps its socket while the Space stops.
    running.shutdown().await;
    let _ = socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: Id::new(),
                command: CommandCall::MessageSend(MessageSend {
                    chat,
                    text: "late".to_owned(),
                    file: None,
                    files: Vec::new(),

                    cwd: None,
                    cwd_writable: None,
                    mentions: Vec::new(),
                    all_bots: false,
                    reply_to: None,
                    in_flight_mode: None,
                    app_context: Vec::new(),
                    locale: None,
                }),
            })
            .unwrap()
            .into(),
        ))
        .await;
    let refused = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
        .await
        .expect("the Space answers or closes");
    match refused {
        // A stop ends the sockets it accepted, so the late command is either
        // answered with Unavailable by a handler that was still reading it or
        // never sent: the client sees the close instead. Neither writes.
        Some(Ok(Message::Text(text))) => {
            let frame: ServerFrame = serde_json::from_str(text.as_str()).unwrap();
            assert!(
                matches!(
                    frame,
                    ServerFrame::Error {
                        code: ErrorCode::Unavailable,
                        ..
                    }
                ),
                "a stopped Space accepted a command: {frame:?}"
            );
        }
        Some(Ok(Message::Close(_))) | None => {}
        Some(Ok(_)) => panic!("the Space sent a non-text frame"),
        Some(Err(error)) => panic!("the socket failed: {error}"),
    }

    provider_task.abort();
    let store = Store::open_fast_for_test(&Home::open(&root).unwrap())
        .await
        .unwrap();
    let page = store.events_from(before, 10).await.unwrap();
    assert!(
        page.events.is_empty(),
        "the stopped Space wrote {:?}",
        page.events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>()
    );
    store.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_start_leaves_the_queue_untouched() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let provider = Id::new();
    let model = Id::new();
    let user = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let (message, run) = (Id::new(), Id::new());
    let command_id = Id::new();
    neha_space::secrets::Secrets::for_test(&home)
        .await
        .unwrap()
        .store_provider_key(provider, "sk-test")
        .await
        .unwrap();
    std::fs::create_dir_all(home.bot_workspace_dir(computer, bot)).unwrap();
    let store = Store::open_fast_for_test(&home).await.unwrap();
    let drafts = vec![
        EventDraft::new(
            EventKind::ProviderAdded,
            Author::User(user),
            json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": "http://127.0.0.1:9/v1",
                "models": [{
                    "id": model,
                    "name": "test-model",
                    "context_limit": 128_000,
                    "max_output": 8_192,
                    "reads_images": false,
                }],
                "default_model": model,
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({"computer": computer, "owner": user, "kind": "managed", "workspace": home.workspace_dir(computer).to_string_lossy()}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "hello", "run": run}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command_id,
            }),
        )
        .acting(user),
    ];
    let seeded = store
        .append(AppendRequest::new(command_id, "seed", drafts))
        .await
        .unwrap();
    let seed_end = seeded.events.last().unwrap().seq;
    store.close().await.unwrap();

    // A start that cannot listen must not waken the record.
    let occupied = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = occupied.local_addr().unwrap().port();
    let result = crate::start(test_home(directory.path()), port).await;
    assert!(result.is_err(), "a taken port must refuse the start");
    drop(occupied);

    let store = Store::open_fast_for_test(&home).await.unwrap();
    for _ in 0..30 {
        let page = store.events_from(seed_end, 100).await.unwrap();
        assert!(
            page.events.is_empty(),
            "a failed start wrote {:?}",
            page.events
                .iter()
                .map(|event| event.kind)
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    store.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_cannot_start_fails_the_run() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;
    // The runtime creates `.tmp` in the Computer's Workspace root; a file
    // in its place makes the run fail instead of starting half-prepared.
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    let root = workspace.parent().unwrap();
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(root.join(".tmp"), "not a directory").unwrap();

    let result = send(&mut socket, chat, "hello").await;

    assert_eq!(result["status"], "failed");
    assert!(
        result["text"]
            .as_str()
            .unwrap()
            .contains("could not start my Computer"),
        "{}",
        result["text"]
    );
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["status"], "failed");
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let last = messages.as_array().unwrap().last().unwrap();
    assert_eq!(last["author"]["kind"], "bot");
    assert!(
        last["text"]
            .as_str()
            .unwrap()
            .contains("could not start my Computer")
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retried_model_call_keeps_every_attempt_usage() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        ScriptedReply::StreamEndedUsage {
            text: "partial".to_owned(),
        },
        ScriptedReply::TextWithUsage {
            text: "second complete".to_owned(),
            prompt: 8,
            completion: 2,
        },
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "answer me").await;

    assert_eq!(result["status"], "succeeded");
    assert_eq!(result["text"], "second complete");
    assert_eq!(result["usage"]["uncached_input"], 48);
    assert_eq!(result["usage"]["output"], 14);
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["usage"]["uncached_input"], 48);
    assert_eq!(shown["usage"]["output"], 14);
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let bot_messages: Vec<_> = messages
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["author"]["kind"] == "bot")
        .collect();
    assert_eq!(
        bot_messages.len(),
        1,
        "the partial attempt never becomes a Message"
    );
    assert_eq!(bot_messages[0]["text"], "second complete");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_retry_keeps_every_attempt_usage() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        ScriptedReply::StreamEndedUsage {
            text: "partial".to_owned(),
        },
        ScriptedReply::TruncatedToolWithUsage {
            name: "write_file".to_owned(),
            arguments: json!({"path": "never.txt", "content": "never"}),
            prompt: 8,
            completion: 2,
        },
    ])
    .await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "answer me").await;

    assert_eq!(result["status"], "failed");
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["status"], "failed");
    assert_eq!(shown["usage"]["uncached_input"], 64);
    assert_eq!(shown["usage"]["output"], 18);
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    assert!(!workspace.join("never.txt").exists());
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn continuing_after_a_failed_run_carries_its_completed_work_and_plan() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        tool(
            "plan",
            json!({"entries": [
                {"title": "Update lesson docx", "state": "done"},
                {"title": "Build slides", "state": "doing"}
            ]}),
        ),
        tool(
            "write_file",
            json!({"path": "lesson.md", "content": "draft"}),
        ),
        // Three truncated tool attempts exhaust in-run retries and end the Run
        // as Failed so the follow-up "continue" turn must inherit the handoff.
        truncated_tool("write_file", json!({"path": "slides.py", "content": "cut"})),
        truncated_tool("write_file", json!({"path": "slides.py", "content": "cut"})),
        truncated_tool("write_file", json!({"path": "slides.py", "content": "cut"})),
        text("resumed from lesson.md and finished slides"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let first = send(&mut socket, chat, "prepare lesson and slides").await;
    assert_eq!(first["status"], "failed", "{first}");

    let second = send(&mut socket, chat, "继续").await;
    assert_eq!(second["status"], "succeeded", "{second}");
    assert_eq!(second["text"], "resumed from lesson.md and finished slides");

    let requests = recorded.lock().unwrap().clone();
    let continuation_request = requests.last().unwrap()["messages"].as_array().unwrap();
    let last_user = continuation_request
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default();
    assert!(
        last_user.contains("previous interrupted run")
            && last_user.contains("lesson.md")
            && last_user.contains("Update lesson docx")
            && last_user.contains("Build slides"),
        "the continuation turn sees the previous failed Run's plan and written file: {last_user}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_run_isolates_later_requests_from_stale_plan_and_actions() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        tool(
            "plan",
            json!({"entries": [
                {"title": "Crop essay regions", "state": "doing"},
                {"title": "Write Word report", "state": "pending"}
            ]}),
        ),
        tool(
            "write_file",
            json!({"path": "work_baduanjin/x_L4.png", "content": "crop"}),
        ),
        hold("run 1 held before finishing"),
        hold("run 2 held before finishing"),
        text("形容词性物主代词后接名词，名词性物主代词独立作成分。"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    // Run 1 records a plan and workspace file, then the User manually stops it.
    let first = run_of(&submit(&mut socket, chat, "按高考标准批改这篇作文并生成 Word", None).await);
    wait_for_requests(&recorded, 3).await;
    let stopped_first = command(&mut socket, Id::new(), CommandCall::RunStop { run: first }).await;
    assert_eq!(stopped_first["status"], "cancelled");
    gates[0].open();
    assert_eq!(show_run(&mut socket, first).await["status"], "cancelled");

    // Run 2 starts a new document task and is also manually stopped by the User.
    let second = run_of(
        &submit(
            &mut socket,
            chat,
            "根据说课 PPT 生成英文教学设计 Word",
            None,
        )
        .await,
    );
    wait_for_requests(&recorded, 4).await;
    let stopped_second =
        command(&mut socket, Id::new(), CommandCall::RunStop { run: second }).await;
    assert_eq!(stopped_second["status"], "cancelled");
    gates[1].open();
    assert_eq!(show_run(&mut socket, second).await["status"], "cancelled");

    // Run 3 asks a completely unrelated short grammar question.
    let third = send(&mut socket, chat, "名词性物主代词和形容词性物主代词的用法").await;
    assert_eq!(third["status"], "succeeded", "{third}");

    let requests = recorded.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        5,
        "3 steps in run 1 + 1 in run 2 + 1 in run 3"
    );

    // Verify single-stop isolation immediately on Run 2 after Run 1 is stopped.
    let second_users: Vec<&str> = requests[3]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .collect();
    assert_eq!(second_users.len(), 2, "{second_users:?}");
    assert!(
        second_users[0].contains("stopped the run for this message before it finished"),
        "run 1 message must be marked stopped before run 2: {}",
        second_users[0]
    );
    assert!(
        second_users[1].contains("根据说课 PPT 生成英文教学设计 Word")
            && !second_users[1].contains("previous interrupted run")
            && !second_users[1].contains("work_baduanjin"),
        "run 2 must not inherit stale handoff or actions from stopped run 1: {}",
        second_users[1]
    );
    assert!(
        second_users[1].contains("[Current progress]")
            && second_users[1].contains("- [doing] Crop essay regions")
            && second_users[1].contains("- [pending] Write Word report"),
        "the Chat's work progress persists across Runs until cleared: {}",
        second_users[1]
    );

    // Verify chained-stop isolation on Run 3 after both Run 1 and Run 2 are stopped.
    let third_messages = requests[4]["messages"].as_array().unwrap();
    let user_messages: Vec<&str> = third_messages
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .collect();
    assert_eq!(user_messages.len(), 3, "{user_messages:?}");

    // Both earlier stopped Messages carry the factual closing marker in place.
    assert!(
        user_messages[0].contains("stopped the run for this message before it finished"),
        "run 1 message must be marked stopped in place: {}",
        user_messages[0]
    );
    assert!(
        user_messages[1].contains("stopped the run for this message before it finished"),
        "run 2 message must be marked stopped in place: {}",
        user_messages[1]
    );

    // The latest User turn carries no stale handoff or paths; the surface's
    // work progress still persists until the User or Bot clears it.
    let latest_user = user_messages[2];
    assert!(latest_user.contains("名词性物主代词和形容词性物主代词的用法"));
    assert!(
        !latest_user.contains("previous interrupted run")
            && !latest_user.contains("work_baduanjin"),
        "stopped prior runs must never leak stale handoff or actions onto the next User message: {latest_user}"
    );
    assert!(
        latest_user.contains("[Current progress]")
            && latest_user.contains("- [doing] Crop essay regions"),
        "the surface's work progress anchor persists until cleared: {latest_user}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_run_uses_the_default_it_sees_at_start() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = fake_provider().await;
    // Alpha is unreachable; the Bot inherits it at first.
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            declarations: vec![model_spec("alpha", false, true, Vec::new())],
            default_model: Some("alpha".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    let alpha: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    // The pump is paused before its snapshot: Beta becomes the default and
    // Alpha goes while the Run waits.
    let pause = neha_space::test_support::server::pause_start_for_test(bot);
    let queued = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "hello".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    pause.reached().await;
    let beta = command(&mut socket, Id::new(), provider_add(base)).await;
    let beta_model: Id = serde_json::from_value(beta["models"][0]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::ModelDefault { model: beta_model },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRemove { provider: alpha },
    )
    .await;
    pause.release();

    // The start resolves the default it sees now, so the reply comes from Beta.
    let shown = wait_run(&mut socket, run_of(&queued)).await;
    assert_eq!(shown["status"], "succeeded");
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert_eq!(messages[1]["text"], "Hello from fake");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_started_run_keeps_its_provider_snapshot_after_a_removal() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let arrived = std::sync::Arc::new(tokio::sync::Notify::new());
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let app = {
        let arrived = std::sync::Arc::clone(&arrived);
        let release = std::sync::Arc::clone(&release);
        Router::new().route(
            "/v1/chat/completions",
            post(move |_request: axum::body::Bytes| {
                let arrived = std::sync::Arc::clone(&arrived);
                let release = std::sync::Arc::clone(&release);
                async move {
                    arrived.notify_one();
                    release.notified().await;
                    Response::builder()
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from(concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from A\"}}]}\n\n",
                            "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n",
                            "data: [DONE]\n\n",
                        )))
                        .unwrap()
                }
            }),
        )
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".to_owned(),
            declarations: vec![model_spec("alpha", false, true, Vec::new())],
            default_model: Some("alpha".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: Some(model),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    // The Run starts and its Model call reaches Alpha; the Provider goes while
    // the request waits, and the Run still finishes on its own snapshot.
    let queued = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "hello".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    arrived.notified().await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRemove { provider },
    )
    .await;
    release.notify_one();
    let shown = wait_run(&mut socket, run_of(&queued)).await;
    assert_eq!(shown["status"], "succeeded");
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert_eq!(messages[1]["text"], "Hello from A");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_run_does_not_deadlock_bot_and_provider_writes() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:1/v1".to_owned(),
            vec![model_spec("alpha", false, true, Vec::new())],
        ),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: Some(model),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let pause = neha_space::test_support::server::pause_start_for_test(bot);
    command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "hello".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    pause.reached().await;

    // A Bot write takes approvals and then waits for the paused start; a
    // Provider removal takes provider_writes and then approvals. Neither may
    // hold a lock the paused start needs.
    let mut bot_socket = open_socket(&running, &token).await;
    let updated = tokio::spawn(async move {
        command(
            &mut bot_socket,
            Id::new(),
            CommandCall::BotUpdate(BotUpdate {
                description: None,
                clear_description: false,
                picture: None,
                bot,
                name: Some("Scout Two".to_owned()),
                reset_model: false,
                reset_thinking: false,
                full_access: None,
                full_access_consent: None,
                grants: None,
                grant_add: None,
                read_grants: None,
                read_grant_add: None,
                read_grant_remove: None,
                grant_remove: None,
                model: None,
                thinking: None,
                response_mode: None,

                instructions: None,
                clear_instructions: false,
                computer: None,
            }),
        )
        .await
    });
    let mut remove_socket = open_socket(&running, &token).await;
    let removed = tokio::spawn(async move {
        command(
            &mut remove_socket,
            Id::new(),
            CommandCall::ProviderRemove { provider },
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    pause.release();

    tokio::time::timeout(std::time::Duration::from_secs(2), updated)
        .await
        .expect("the Bot update finishes")
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), removed)
        .await
        .expect("the Provider removal finishes")
        .unwrap();

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_run_fails_when_its_provider_is_removed_before_start() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_models(
            "http://127.0.0.1:1/v1".to_owned(),
            vec![model_spec("alpha", false, true, Vec::new())],
        ),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: Some(model),
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    // The pump takes its snapshot and pauses before the Run starts.
    let pause = neha_space::test_support::server::pause_start_for_test(bot);
    let queued = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "hello".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    pause.reached().await;

    // The Provider goes while the Run waits; the recorded start must see it.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderRemove { provider },
    )
    .await;
    pause.release();
    let shown = wait_run(&mut socket, run_of(&queued)).await;
    assert_eq!(shown["status"], "failed");
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let reply = messages.as_array().unwrap().last().unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(reply.contains("no longer available"), "{reply}");

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoke_that_wins_refuses_the_runs_tool() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "pwd"})),
        text("the laptop is gone, so I did not run it"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    // Pause the pump after it selected the run and before RunStarted.
    let pause = neha_space::test_support::server::pause_start_for_test(bot);
    let queued = submit(&mut socket, chat, "run pwd", None).await;
    let run = run_of(&queued);
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches the pause");

    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerRevoke { computer },
    )
    .await;
    pause.release();

    // The Run starts, but the revoked machine is offline: its Computer tool is
    // refused before a card instead of reaching the machine, and the Model
    // answers from the refusal.
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    let actions = finished["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 1, "{finished}");
    assert_eq!(actions[0]["status"], "failed", "{finished}");
    assert!(
        actions[0]["error"]
            .as_str()
            .is_some_and(|error| error.contains("offline")),
        "the refused tool records why it could not run: {finished}"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "an offline Local Computer refuses before a card"
    );
    // The refused call never reaches the revoked machine even though the Run
    // recorded that it began planning the action.
    let mut reached_machine = false;
    loop {
        let next = tokio::time::timeout(std::time::Duration::from_millis(300), device.next()).await;
        let Ok(Some(Ok(message))) = next else {
            break;
        };
        if let Message::Text(text) = message
            && let Ok(HostFrame::Action { .. }) = serde_json::from_str::<HostFrame>(&text)
        {
            reached_machine = true;
        }
    }
    assert!(!reached_machine, "nothing reaches the revoked machine");
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "the laptop is gone, so I did not run it"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(!online_of(&listed, computer));

    provider_task.abort();
    // The revoke already closed the device's channel.
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoke_waits_for_the_writer_and_cancels_its_action() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("shell", json!({"command": "pwd"}))]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    let pause = neha_space::test_support::server::pause_writer_for_test(computer);
    let queued = submit(&mut socket, chat, "run pwd", None).await;
    let run = run_of(&queued);
    allow_first_use(&mut socket, chat).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the writer dequeues the Action and pauses");
    let _bot = bot;

    let mut revoke_socket = open_socket(&running, &token).await;
    let revoke = tokio::spawn(async move {
        try_command(
            &mut revoke_socket,
            Id::new(),
            CommandCall::ComputerRevoke { computer },
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        !revoke.is_finished(),
        "the revoke answer waits for the writer to stop"
    );
    pause.release();
    let revoked = tokio::time::timeout(std::time::Duration::from_secs(2), revoke)
        .await
        .expect("the revoke finishes")
        .unwrap();
    assert!(revoked.is_ok(), "revoke failed: {revoked:?}");

    // The Action was already dequeued when the revoke began, but it must not
    // reach the Computer after the owner saw success.
    loop {
        let next = tokio::time::timeout(std::time::Duration::from_millis(300), device.next()).await;
        let Ok(Some(Ok(message))) = next else {
            break;
        };
        if let Message::Text(text) = message
            && let Ok(HostFrame::Action { .. }) = serde_json::from_str::<HostFrame>(&text)
        {
            panic!("an Action reached the Computer after the revoke: {text}");
        }
    }
    let _ = wait_run(&mut socket, run).await;

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_an_in_flight_action_leaves_it_unknown() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("shell", json!({"command": "pwd"}))]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    let queued = submit(&mut socket, chat, "run pwd", None).await;
    let run = run_of(&queued);
    allow_first_use(&mut socket, chat).await;
    let HostFrame::Action { .. } = next_host_frame(&mut device).await else {
        panic!("expected an action frame");
    };
    // The owner revokes while the Space still owes the action an answer: the
    // channel closes, so the action must not report a success afterwards.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerRevoke { computer },
    )
    .await;

    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "failed");
    assert_eq!(
        shown["actions"][0]["status"], "unknown",
        "an action whose channel a revoke closed is unknown"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(!online_of(&listed, computer));

    provider_task.abort();
    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoke_drops_an_action_buffered_for_flush() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("shell", json!({"command": "pwd"}))]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    // The sink has accepted the Action into its buffer; the flush has not
    // started. Dropping the sink must discard it without a Close flushing it.
    let pause = neha_space::test_support::server::pause_writer_after_feed_for_test(computer);
    let queued = submit(&mut socket, chat, "run pwd", None).await;
    let run = run_of(&queued);
    allow_first_use(&mut socket, chat).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the sink buffers the Action and pauses before the flush");

    let mut revoke_socket = open_socket(&running, &token).await;
    let revoke = tokio::spawn(async move {
        try_command(
            &mut revoke_socket,
            Id::new(),
            CommandCall::ComputerRevoke { computer },
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        !revoke.is_finished(),
        "the revoke answer waits for the writer to stop"
    );
    pause.release();
    let revoked = tokio::time::timeout(std::time::Duration::from_secs(2), revoke)
        .await
        .expect("the revoke finishes")
        .unwrap();
    assert!(revoked.is_ok(), "revoke failed: {revoked:?}");

    loop {
        let next = tokio::time::timeout(std::time::Duration::from_millis(300), device.next()).await;
        let Ok(Some(Ok(message))) = next else {
            break;
        };
        if let Message::Text(text) = message
            && let Ok(HostFrame::Action { .. }) = serde_json::from_str::<HostFrame>(&text)
        {
            panic!("a buffered Action reached the Computer after the revoke: {text}");
        }
    }
    let _ = wait_run(&mut socket, run).await;

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoke_aborts_a_wedged_writer_and_waits_for_its_join() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("shell", json!({"command": "pwd"}))]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    // The writer never flushes: the revoke's first wait times out and it must
    // abort the writer and wait for the handler's join before reporting.
    let pause = neha_space::test_support::server::pause_writer_after_feed_for_test(computer);
    let queued = submit(&mut socket, chat, "run pwd", None).await;
    let run = run_of(&queued);
    allow_first_use(&mut socket, chat).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the sink buffers the Action and pauses");

    let mut revoke_socket = open_socket(&running, &token).await;
    let revoke = tokio::spawn(async move {
        try_command(
            &mut revoke_socket,
            Id::new(),
            CommandCall::ComputerRevoke { computer },
        )
        .await
    });
    let revoked = tokio::time::timeout(std::time::Duration::from_secs(3), revoke)
        .await
        .expect("the revoke forces the stalled writer")
        .unwrap();
    pause.release();
    assert!(revoked.is_ok(), "revoke failed: {revoked:?}");

    // The buffered Action must not have been flushed during the forced stop.
    loop {
        let next = tokio::time::timeout(std::time::Duration::from_millis(300), device.next()).await;
        let Ok(Some(Ok(message))) = next else {
            break;
        };
        if let Message::Text(text) = message
            && let Ok(HostFrame::Action { .. }) = serde_json::from_str::<HostFrame>(&text)
        {
            panic!("a buffered Action reached the Computer after the revoke: {text}");
        }
    }
    let _ = wait_run(&mut socket, run).await;

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_after_a_revoke_timeout_waits_for_the_same_writer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("shell", json!({"command": "pwd"}))]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    // After the sink buffers the Action, the writer blocks its worker thread
    // longer than both shutdown waits. The first revoke times out and errors;
    // a retry must await the same writer instead of finding no link.
    let pause = neha_space::test_support::server::pause_writer_after_feed_for_test(computer);
    neha_space::test_support::server::stall_writer_after_feed_for_test(
        computer,
        std::time::Duration::from_millis(700),
    );
    let queued = submit(&mut socket, chat, "run pwd", None).await;
    let run = run_of(&queued);
    allow_first_use(&mut socket, chat).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the sink buffers the Action and pauses");

    let mut revoke_socket = open_socket(&running, &token).await;
    let first = tokio::spawn(async move {
        try_command(
            &mut revoke_socket,
            Id::new(),
            CommandCall::ComputerRevoke { computer },
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    pause.release();
    let first = tokio::time::timeout(std::time::Duration::from_secs(3), first)
        .await
        .expect("the first revoke times out")
        .unwrap();
    assert!(
        matches!(first, Err((ErrorCode::Internal, _))),
        "the first revoke reports that shutdown was not confirmed: {first:?}"
    );

    // The link is gone from the live table, but its completion is still
    // discoverable by Computer id; the retry waits for the writer to stop.
    let retry = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerRevoke { computer },
    )
    .await;
    assert!(retry.is_ok(), "the retry awaits the writer: {retry:?}");

    loop {
        let next = tokio::time::timeout(std::time::Duration::from_millis(300), device.next()).await;
        let Ok(Some(Ok(message))) = next else {
            break;
        };
        if let Message::Text(text) = message
            && let Ok(HostFrame::Action { .. }) = serde_json::from_str::<HostFrame>(&text)
        {
            panic!("a buffered Action reached the Computer after the revoke: {text}");
        }
    }
    let _ = wait_run(&mut socket, run).await;

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_run_rebuilds_the_history_it_first_saw() {
    let (_dir, running, invite) = running().await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold("A done"),
        tool("read_file", json!({"path": "a.txt"})),
        text("C done"),
        text("B done"),
    ])
    .await;
    let mut socket = admin_socket(&running, &invite).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let machine = machine_token_n(40);
    let (computer, machine) = paired_computer_with_token(&mut socket, &running, &machine).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    // A works and holds its answer. B and C ask to queue behind it instead of
    // steering it, so B is recorded before A's answer exists.
    let a = run_of(&submit(&mut socket, chat, "A task", None).await);
    wait_status(&mut socket, a, "running").await;
    let b =
        run_of(&submit_mode(&mut socket, chat, "B task", None, Some(InFlightMode::Queue)).await);
    let c =
        run_of(&submit_mode(&mut socket, chat, "C task", None, Some(InFlightMode::Queue)).await);
    assert_eq!(show_run(&mut socket, b).await["position"], 2);
    assert_eq!(show_run(&mut socket, c).await["position"], 3);

    gates[0].open();
    assert_eq!(wait_run(&mut socket, a).await["status"], "succeeded");
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut socket, b).await["approval"].clone()).unwrap();
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let seq_of = |kind: EventKind, run: Id| {
        events
            .iter()
            .find(|event| event.kind == kind && event.data["run"] == json!(run))
            .unwrap_or_else(|| panic!("no {kind:?} for {run}"))
            .seq
    };
    let queued = seq_of(EventKind::RunQueued, b);
    let answered = events
        .iter()
        .find(|event| {
            event.kind == EventKind::MessageAdded
                && event.data["run"] == json!(a)
                && matches!(event.author, Author::Bot(_))
        })
        .expect("A's answer")
        .seq;
    let started = seq_of(EventKind::RunStarted, b);
    assert!(
        queued < answered && answered < started,
        "B queued before A answered, and started after: {queued} < {answered} < {started}"
    );
    // C runs while B waits; B must resume on the history it first saw.
    assert_eq!(wait_run(&mut socket, c).await["status"], "succeeded");
    decide_approval(&mut socket, approval, true, false).await;
    answer_next_action(&mut device, "o").await;
    assert_eq!(wait_run(&mut socket, b).await["status"], "succeeded");

    let bodies = recorded.lock().unwrap().clone();
    assert_eq!(bodies.len(), 4, "A, B, C and B's resume each call once");
    let messages = |body: &serde_json::Value| body["messages"].clone();
    let initial = messages(&bodies[1]);
    let resumed = messages(&bodies[3]);
    assert_eq!(
        resumed.as_array().unwrap()[..initial.as_array().unwrap().len()],
        initial.as_array().unwrap()[..],
        "the resumed history keeps the exact prefix it first saw"
    );
    let serialized = initial.to_string();
    assert!(
        serialized.contains("A done"),
        "B's first input includes A's answer"
    );
    let resumed_text = resumed.to_string();
    assert!(
        resumed_text.contains("A done"),
        "B's resumed input still includes A's answer"
    );
    assert!(
        !resumed_text.contains("C done"),
        "C's answer is not part of B's resumed history: {resumed_text}"
    );
    assert!(
        resumed_text.contains("call-1"),
        "B's own tool call is appended after the prefix"
    );

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_lane_with_unstartable_work_parks_and_retires() {
    use neha::record::{Author, EventDraft, EventKind};

    let (_directory, running, _invite) = running().await;
    let home = running.test_fields().home;
    let (owner, computer, bot, chat, message) =
        (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
    let subagent = Id::new();
    let child = Id::new();
    let server = neha_space::test_support::server::server_for_test(&running);
    // The lane reads and the retire check both come from the projection, so
    // the Run is recorded where a real one is. The queued child carries the
    // origin whose Local Computer is offline, which is the remaining case the
    // queue cannot start; the lane must park instead of waking itself.
    neha_space::test_support::server::append_for_test(
        server,
        neha_space::AppendRequest::new(
            Id::new(),
            "test:subagent-lane".to_owned(),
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
                        "workspace": home.workspace_dir(computer).to_string_lossy(),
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
                    json!({"message": message, "chat": chat, "text": "first request"}),
                ),
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": child,
                        "chat": chat,
                        "bot": bot,
                        "command": child,
                        "message": message,
                        "settles_command": false,
                        // Automation on the offline Local Computer is the
                        // one remaining head the queue holds.
                        "origin": "automation",
                        "subagent": subagent,
                        "subagent_title": "Research",
                        "subagent_parent": Id::new(),
                        "input": "Find X",
                    }),
                )
                .acting(owner),
            ],
        ),
    )
    .await
    .expect("the queued Subagent Run is recorded");
    running.reset_child_iterations_for_test();
    running.enqueue_subagent_for_test(bot, subagent);
    // A lane whose queued child cannot start may take more than one pass to
    // settle, so the test waits until the count has held still for a quiet
    // window and then proves it stays still: a lane that keeps waking itself
    // never settles, while a slow startup still reaches a park.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut last = running.child_iterations_for_test();
    let mut quiet = Duration::ZERO;
    while quiet < Duration::from_millis(500) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the subagent lane never stops running: {last} passes"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
        let passes = running.child_iterations_for_test();
        if passes == last {
            quiet += Duration::from_millis(25);
        } else {
            quiet = Duration::ZERO;
            last = passes;
        }
    }
    assert!(last >= 1, "the subagent lane runs its initial pass");
    let settled = running.child_iterations_for_test();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        settled,
        running.child_iterations_for_test(),
        "a lane whose queued child cannot start parks instead of waking itself"
    );
    assert_eq!(running.subagent_lanes_for_test(), 1);

    neha_space::test_support::server::append_for_test(
        server,
        neha_space::AppendRequest::new(
            Id::new(),
            "test:subagent-lane:end".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    json!({"run": child, "status": "cancelled"}),
                )
                .acting(owner),
            ],
        ),
    )
    .await
    .expect("the queued Subagent Run is stopped");
    running.enqueue_subagent_for_test(bot, subagent);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if running.subagent_lanes_for_test() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a drained child lane removes its pump");
    running.shutdown().await;
}
