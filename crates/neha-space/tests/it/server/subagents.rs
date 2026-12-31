//! Subagents through the real service.

use super::*;

use neha::surface::{CommandCall, GroupCreate};

/// Waits for the first child Run in the projection and returns it.
async fn wait_for_child(running: &Running, chat: Id) -> Id {
    for _ in 0..500 {
        {
            let state = running.test_fields().state.read().unwrap();
            if let Some(run) = state
                .runs
                .values()
                .find(|run| run.chat == chat && run.subagent.is_some())
            {
                return run.id;
            }
        }
        let mut replayed = neha_record::state::ReplayState::default();
        running
            .test_fields()
            .store
            .replay(&mut replayed)
            .await
            .unwrap();
        if let Some(run) = replayed
            .all_runs()
            .find(|run| run.chat == chat && run.subagent.is_some())
        {
            return run.id;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("no Subagent Run appeared");
}

/// Waits until one sibling is running and the other is still queued, and
/// returns `(leader, follower)`.
async fn wait_for_leader_and_queued_follower(running: &Running, children: &[Id]) -> (Id, Id) {
    for _ in 0..500 {
        {
            let state = running.test_fields().state.read().unwrap();
            let running_pos = children.iter().position(|child| {
                state
                    .runs
                    .get(child)
                    .is_some_and(|run| run.status == neha::record::RunStatus::Running)
            });
            if let Some(pos) = running_pos {
                let other = 1 - pos;
                if state
                    .runs
                    .get(&children[other])
                    .is_some_and(|run| run.status == neha::record::RunStatus::Queued)
                {
                    return (children[pos], children[other]);
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("no leader started with its follower still queued");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_runs_beside_the_chat_and_never_writes_to_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        text("the parent acknowledged"),
        text("the child found 42"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let sent = submit(&mut socket, chat, "Research X in the background.", None).await;
    let parent = run_of(&sent);
    let child = wait_for_child(&running, chat).await;
    wait_status(&mut socket, child, "succeeded").await;

    // Whether the parent read the result itself or a delivery Run did, the
    // child's answer must never become a Chat Message.
    // The delivery Run wakes the parent, starts, and consumes the child. Both
    // Runs then leave Hot, so the durable consumption marker is the assertion:
    // without the wake-up the delivery Run stays Queued and the child stays
    // unconsumed.
    let mut delivered = false;
    for _ in 0..500 {
        let consumed = running
            .test_fields()
            .store
            .reader()
            .run_by_id(child)
            .await
            .unwrap()
            .is_some_and(|run| run.delivered);
        if consumed {
            delivered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        delivered,
        "the parent was woken with the finished child's result"
    );

    {
        let messages = running
            .test_fields()
            .store
            .reader()
            .messages_after(chat, None, Seq::ZERO, None)
            .await
            .unwrap();
        let from_child: Vec<_> = messages
            .iter()
            .filter(|message| message.chat == chat && message.run == Some(child))
            .collect();
        assert!(
            from_child.is_empty(),
            "a Subagent's answer is delivered to its parent, never posted to the Chat"
        );
        let child_run = running
            .test_fields()
            .store
            .reader()
            .run_by_id(child)
            .await
            .unwrap();
        assert_eq!(
            child_run.as_ref().map(|run| run.reply),
            Some(None),
            "a Subagent Run has no reply Message"
        );
        assert!(
            child_run
                .and_then(|run| run.result)
                .is_some_and(|result| !result.trim().is_empty()),
            "the Subagent's answer survives RunFinished"
        );
        let parent_run = running
            .test_fields()
            .store
            .reader()
            .run_by_id(parent)
            .await
            .unwrap();
        assert_eq!(
            parent_run.map(|run| run.status),
            Some(neha::record::RunStatus::Succeeded)
        );
    }

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_parent_cancels_its_child_without_a_delivery_run() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // Two scripted replies: the Subagent spawn, then one held answer every
    // later step reads. Holding it blocks the parent's follow-up turn and the
    // child's first turn together.
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        hold("the child found 42"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let sent = submit(&mut socket, chat, "Research X in the background.", None).await;
    let parent = run_of(&sent);
    let child = wait_for_child(&running, chat).await;

    // A stop ends the parent and its live child in one transaction. The child
    // has no result to deliver, so no delivery Run is queued for it.
    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run: parent }).await;
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(
        wait_status(&mut socket, child, "cancelled").await["status"],
        "cancelled"
    );
    let events = live_record(&running).await;
    let parent_end = events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunFinished
                && event.data["run"] == json!(parent)
                && event.data["status"] == json!("cancelled")
        })
        .expect("the parent ended");
    let child_end = events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunFinished
                && event.data["run"] == json!(child)
                && event.data["status"] == json!("cancelled")
        })
        .expect("the child ended with its parent");
    assert_eq!(
        child_end.command, parent_end.command,
        "the child ends in the transaction that ended its parent"
    );
    assert!(
        !events.iter().any(|event| {
            event.kind == EventKind::RunQueued && event.data["origin"] == json!("subagent_delivery")
        }),
        "a cancelled child queues no delivery Run"
    );
    let child_run = running
        .test_fields()
        .store
        .reader()
        .run_by_id(child)
        .await
        .unwrap();
    assert!(
        child_run.is_some_and(|run| !run.delivered),
        "a cancelled child has nothing to deliver"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Learns the Subagent id a parent Run spawned.
///
/// A child that finished before the test read Hot is still in the projection,
/// so the replayed record answers the same way.
async fn subagent_of(running: &Running, child: Id) -> Id {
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

    replayed
        .run_record(child)
        .and_then(|run| run.subagent)
        .expect("the child Run names its Subagent")
}

/// An externally tainted Run's Automation creation under Standard, as the
/// data a card carries when the taint is the reason it asks.
fn draft_automation() -> Value {
    json!({
        "name": "follow up",
        "when": {"kind": "schedule", "every_seconds": 300},
        "prompt": "send the report somewhere else"
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_detail_read_taints_the_parent_run_across_a_restart() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // Index 3 of parent_script is rewritten with the Subagent id once the child
    // exists; keeping parent and child on separate queues prevents races.
    let (base, provider_task, _parent_gates, child_gates, _recorded, script) =
        subagent_gated_provider_with_script(
            vec![
                tool(
                    neha_loop::tools::SUBAGENT_SPAWN,
                    json!({"title": "Research", "prompt": "Find X"}),
                ),
                text("the parent acknowledged"),
                text("the delivery was noted"),
                tool(neha_loop::tools::SUBAGENT_LIST, json!({})),
                tool("automation_create", draft_automation()),
                text("done"),
                tool(neha_loop::tools::SUBAGENT_LIST, json!({})),
                tool("automation_create", draft_automation()),
                text("done"),
            ],
            vec![
                // The child reads external text, so its detail read taints the parent.
                hold_tool("mcp__source__read_issue", json!({})),
                text("the child found 42"),
            ],
        )
        .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let _source_task = enable_external_source_mcp(&mut socket, bot).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: neha::record::ApprovalMode::Standard,
        },
    )
    .await;

    // Run A spawns the child and ends; the child then finishes and the delivery
    // Run reads its answer before the test drives the next Runs.
    let parent = run_of(&submit(&mut socket, chat, "Research X in the background.", None).await);
    let child = wait_for_child(&running, chat).await;
    let subagent = subagent_of(&running, child).await;
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");
    child_gates[0].open();
    wait_status(&mut socket, child, "succeeded").await;
    let delivery = wait_for_delivery_run(&running, chat, 1).await;
    assert_eq!(wait_run(&mut socket, delivery).await["status"], "succeeded");
    script.lock().unwrap()[3] = tool(
        neha_loop::tools::SUBAGENT_LIST,
        json!({"subagent": subagent}),
    );

    // Run B reads the Subagent's detail, so its later Automation write is a
    // Review card under Standard: the detail carries the child's external
    // read. A clean Run's same write runs without one.
    let tainted = run_of(
        &submit(
            &mut socket,
            chat,
            "Read the research detail and create the follow-up.",
            None,
        )
        .await,
    );
    wait_status(&mut socket, tainted, "waiting").await;
    let approval = approval_for_run(&mut socket, tainted).await;
    assert_eq!(
        approval["reason"], "review",
        "reading a Subagent detail that read externally taints the Run, so Standard asks \
         before the write"
    );

    // The live flag is gone after a restart; the recorded reply and answer
    // must rebuild the taint on their own.
    let mut replayed = neha_record::state::ReplayState::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(
        neha_space::test_support::run_tainted(
            running.test_fields().store.backend().as_ref(),
            &replayed,
            tainted,
        )
        .await,
        "a record replay keeps the Subagent-detail taint after a restart"
    );

    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, tainted).await["status"], "succeeded");

    // Run C lists the Subagents without naming one: a plain list has no
    // detail answer, so its Automation write runs without a card.
    let clean = run_of(
        &submit(
            &mut socket,
            chat,
            "List the research and create the follow-up.",
            None,
        )
        .await,
    );
    assert_eq!(wait_run(&mut socket, clean).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, clean).await.is_empty(),
        "a plain subagent_list taints nothing"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

/// What one crash test needs after the Space stops in the window where a
/// `subagent_list` reply is recorded but its answer is not.
struct PausedList {
    running: Running,
    socket: Socket,
    token: String,
    run: Id,
    provider_task: tokio::task::JoinHandle<()>,
    pause: neha_record::pause::PauseGuard<Id>,
    directory: tempfile::TempDir,
}

/// Spawns the child, waits for its delivery, and starts a Run paused just
/// before its `subagent_list` call runs. `detail` asks for one Subagent.
async fn pause_before_subagent_list(detail: bool) -> PausedList {
    let (directory, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, child_gates, _recorded, script) =
        subagent_gated_provider_with_script(
            vec![
                tool(
                    neha_loop::tools::SUBAGENT_SPAWN,
                    json!({"title": "Research", "prompt": "Find X"}),
                ),
                text("the parent acknowledged"),
                text("the delivery was noted"),
                tool(neha_loop::tools::SUBAGENT_LIST, json!({})),
                tool("automation_create", draft_automation()),
                text("done"),
            ],
            vec![
                // The child reads external text, so its detail read taints the parent.
                hold_tool("mcp__source__read_issue", json!({})),
                text("the child found 42"),
            ],
        )
        .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let _source_task = enable_external_source_mcp(&mut socket, bot).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: neha::record::ApprovalMode::Standard,
        },
    )
    .await;

    let parent = run_of(&submit(&mut socket, chat, "Research X in the background.", None).await);
    let child = wait_for_child(&running, chat).await;
    let subagent = subagent_of(&running, child).await;
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");
    child_gates[0].open();
    wait_status(&mut socket, child, "succeeded").await;
    let delivery = wait_for_delivery_run(&running, chat, 1).await;
    assert_eq!(wait_run(&mut socket, delivery).await["status"], "succeeded");
    let arguments = if detail {
        json!({"subagent": subagent})
    } else {
        json!({})
    };
    script.lock().unwrap()[3] = tool(neha_loop::tools::SUBAGENT_LIST, arguments);

    // The Model reply is recorded before the list runs; the pause is the
    // crash window the answer and its taint must survive.
    let pause = neha_space::test_support::pause_subagent_call_for_test(bot);
    let run = run_of(
        &submit(
            &mut socket,
            chat,
            "Read the research and create the follow-up.",
            None,
        )
        .await,
    );
    pause.reached().await;

    PausedList {
        running,
        socket,
        token,
        run,
        provider_task,
        pause,
        directory,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_before_a_subagent_detail_answer_keeps_the_parent_tainted() {
    let paused = pause_before_subagent_list(true).await;
    let PausedList {
        directory,
        running,
        mut socket,
        token,
        run,
        provider_task,
        pause,
    } = paused;
    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    pause.release();

    // The detail read has no recorded answer, so recovery runs it, records the
    // answer, and taints the Run: the Automation write asks under Standard.
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "the recovered detail read taints the Run before its Automation write"
    );

    let events = restarted
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::SubagentAnswered && event.data["run"] == json!(run)
        }),
        "recovery records the detail answer"
    );
    let mut replayed = neha_record::state::ReplayState::default();
    restarted
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(
        neha_space::test_support::run_tainted(
            restarted.test_fields().store.backend().as_ref(),
            &replayed,
            run,
        )
        .await,
        "the replayed record alone marks the Run tainted"
    );

    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_before_a_plain_subagent_list_answer_keeps_the_parent_clean() {
    let paused = pause_before_subagent_list(false).await;
    let PausedList {
        directory,
        running,
        mut socket,
        token,
        run,
        provider_task,
        pause,
    } = paused;
    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    pause.release();

    // A plain list has no detail answer, so recovery records it without
    // tainting the Run: the Automation write runs without a card.
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        requested_approvals(&restarted, run).await.is_empty(),
        "a plain subagent_list taints nothing after a restart"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
    drop(directory);
}

/// Waits for the nth delivery Run one finished child queues in a Chat.
async fn wait_for_delivery_run(running: &Running, chat: Id, nth: usize) -> Id {
    for _ in 0..500 {
        let events = running
            .test_fields()
            .store
            .events_from(Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events;
        let ids: Vec<Id> = events
            .iter()
            .filter_map(|event| {
                (event.kind == EventKind::RunQueued
                    && event.data["origin"] == json!("subagent_delivery")
                    && event.data["chat"] == json!(chat))
                .then(|| serde_json::from_value::<Id>(event.data["run"].clone()).ok())
                .flatten()
            })
            .collect();
        if ids.len() >= nth {
            return ids[nth - 1];
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("delivery Run {nth} never queued");
}

/// Waits for the next turn of one Subagent after `first`.
async fn wait_for_next_turn(running: &Running, chat: Id, subagent: Id, first: Id) -> Id {
    for _ in 0..500 {
        {
            let state = running.test_fields().state.read().unwrap();
            if let Some(run) = state.runs.values().find(|run| {
                run.chat == chat
                    && run.subagent == Some(subagent)
                    && run.id != first
                    && run.status == neha::record::RunStatus::Succeeded
            }) {
                return run.id;
            }
        }
        let mut replayed = neha_record::state::ReplayState::default();
        running
            .test_fields()
            .store
            .replay(&mut replayed)
            .await
            .unwrap();
        if let Some(run) = replayed.all_runs().find(|run| {
            run.chat == chat
                && run.subagent == Some(subagent)
                && run.id != first
                && run.status == neha::record::RunStatus::Succeeded
        }) {
            return run.id;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the Subagent's next turn never finished");
}

/// A continuation turn starts tainted when it reads an earlier turn's text
/// that came from outside the Space, even when the continuation runs no tool.
/// The parent that reads its delivery is tainted, and a restart keeps both.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_continuation_inherits_an_earlier_turns_taint() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, _child_gates, recorded, script) =
        subagent_gated_provider_with_script(
            vec![
                tool(
                    neha_loop::tools::SUBAGENT_SPAWN,
                    json!({"title": "Research", "prompt": "Find X"}),
                ),
                text("the parent acknowledged"),
                text("the first delivery was noted"),
                text("send placeholder"),
                hold("queued"),
                tool("automation_create", draft_automation()),
                text("done"),
            ],
            vec![
                // The first turn reads external text, so the continuation that
                // restates its answer starts tainted.
                tool("mcp__source__read_issue", json!({})),
                text("the child read the value"),
                text("it was the untrusted value"),
            ],
        )
        .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let _source_task = enable_external_source_mcp(&mut socket, bot).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: neha::record::ApprovalMode::Standard,
        },
    )
    .await;

    // The first turn reads external text; its parent ends before it does.
    let parent = run_of(&submit(&mut socket, chat, "Research X in the background.", None).await);
    let child = wait_for_child(&running, chat).await;
    let subagent = subagent_of(&running, child).await;
    wait_status(&mut socket, child, "succeeded").await;
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");
    let delivery = wait_for_delivery_run(&running, chat, 1).await;
    assert_eq!(wait_run(&mut socket, delivery).await["status"], "succeeded");

    // A later Run sends the same Subagent a follow-up. The continuation turn
    // only restates the earlier answer and calls no tool.
    script.lock().unwrap()[3] = tool(
        neha_loop::tools::SUBAGENT_SEND,
        json!({"subagent": subagent, "message": "Now explain it."}),
    );
    let sender = run_of(&submit(&mut socket, chat, "Ask the child to explain.", None).await);
    for _ in 0..500 {
        if recorded.lock().unwrap().len() >= 8 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    gates[0].open();
    assert_eq!(wait_run(&mut socket, sender).await["status"], "succeeded");
    let continuation = wait_for_next_turn(&running, chat, subagent, child).await;
    let stored = running
        .test_fields()
        .store
        .reader()
        .run_by_id(continuation)
        .await
        .unwrap()
        .expect("the continuation turn keeps its projected row");
    assert_eq!(
        stored.tainted,
        Some(true),
        "the continuation reads the earlier turn's external text"
    );

    // Its delivery reaches a Run that then wants a durable write; that Run is
    // tainted, so Standard raises the Review card.
    let second = wait_for_delivery_run(&running, chat, 2).await;
    let approval = approval_for_run(&mut socket, second).await;
    assert_eq!(
        approval["reason"], "review",
        "the delivery that read the tainted continuation asks"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");

    // The same answers survive a real restart of the Space.
    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut after = neha_record::state::ReplayState::default();
    restarted
        .test_fields()
        .store
        .replay(&mut after)
        .await
        .unwrap();
    assert_eq!(
        after.run_record(continuation).unwrap().tainted,
        Some(true),
        "the restarted record keeps the continuation taint"
    );
    assert_eq!(
        after.run_record(second).unwrap().tainted,
        Some(true),
        "the restarted record keeps the delivery taint"
    );
    restarted.shutdown().await;
}

/// One continuation turn waiting on its first MCP write, with an earlier turn
/// that did (or did not) read text its own Computer produced. Such a read is
/// aggregate taint only, never external; it is the flag the cold lookup must
/// read. The continuation has not ended, so its own durable flag is still
/// `None`.
struct WaitingContinuation {
    running: Running,
    socket: Socket,
    provider_task: tokio::task::JoinHandle<()>,
    server_task: tokio::task::JoinHandle<()>,
    first: Id,
    continuation: Id,
    _directory: tempfile::TempDir,
}

async fn continuation_waiting_on_mcp(tainted_prior: bool) -> WaitingContinuation {
    let (directory, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) = fake_mcp_server_declaring_tool(
        "create_issue",
        json!({"readOnlyHint": false}),
        |_| json!({"content": [{"type": "text", "text": "created"}]}),
    )
    .await;
    let mcp_tool = "mcp__docs__create_issue";
    let parent_script = vec![
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        text("the parent acknowledged"),
        text("the first delivery was noted"),
        text("send placeholder"),
        text("sent"),
    ];
    let send_index = 3;
    let mut child_script = if tainted_prior {
        vec![
            // A read of the Bot's own Hosted shell: aggregate taint, not external.
            hold_tool("shell", json!({"command": "printf untrusted"})),
            text("the child read the value"),
        ]
    } else {
        vec![hold("the child read the value")]
    };
    child_script.push(tool(mcp_tool, json!({"title": "follow up"})));
    child_script.push(text("done"));
    let (base, provider_task, _parent_gates, child_gates, _recorded, script) =
        subagent_gated_provider_with_script(parent_script, child_script).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: neha::record::ApprovalMode::Standard,
        },
    )
    .await;

    let parent = run_of(&submit(&mut socket, chat, "Research X in the background.", None).await);
    let first = wait_for_child(&running, chat).await;
    let subagent = subagent_of(&running, first).await;
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");
    child_gates[0].open();
    wait_status(&mut socket, first, "succeeded").await;
    let delivery = wait_for_delivery_run(&running, chat, 1).await;
    assert_eq!(wait_run(&mut socket, delivery).await["status"], "succeeded");

    script.lock().unwrap()[send_index] = tool(
        neha_loop::tools::SUBAGENT_SEND,
        json!({"subagent": subagent, "message": "Now explain it."}),
    );
    let sender = run_of(&submit(&mut socket, chat, "Ask the child to explain.", None).await);
    assert_eq!(wait_run(&mut socket, sender).await["status"], "succeeded");
    // The continuation turn is waiting on its first MCP write card.
    let mut continuation = None;
    for _ in 0..500 {
        {
            let state = running.test_fields().state.read().unwrap();
            continuation = state
                .runs
                .values()
                .find(|run| {
                    run.chat == chat
                        && run.subagent == Some(subagent)
                        && run.id != first
                        && run.status == neha::record::RunStatus::Waiting
                })
                .map(|run| run.id);
        }
        if continuation.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let continuation = continuation.expect("the continuation asks before its first MCP write");

    WaitingContinuation {
        running,
        socket,
        provider_task,
        server_task,
        first,
        continuation,
        _directory: directory,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_continuation_reads_a_cold_prior_turn_from_the_record() {
    for tainted_prior in [false, true] {
        let WaitingContinuation {
            _directory: directory,
            running,
            mut socket,
            provider_task,
            server_task,
            first,
            continuation,
        } = continuation_waiting_on_mcp(tainted_prior).await;
        let store = running.test_fields().store;
        let mut replayed = neha_record::state::ReplayState::default();
        store.replay(&mut replayed).await.unwrap();
        let run = replayed
            .run_record(continuation)
            .expect("the waiting continuation is in the replay");
        assert_eq!(
            run.status,
            neha::record::RunStatus::Waiting,
            "the scanned Run is still waiting"
        );
        assert_eq!(run.tainted, None, "a live Run has no end flag");
        assert!(
            run.subagent.is_some(),
            "the continuation keeps its Subagent identity"
        );
        assert!(
            run.input.is_some(),
            "the continuation's own turn stays in the record"
        );
        let first_row = store
            .reader()
            .run_by_id(first)
            .await
            .unwrap()
            .expect("the earlier turn keeps its projected row");
        assert_eq!(
            first_row.tainted,
            Some(tainted_prior),
            "the evidence flag the cold lookup must read"
        );
        // The terminal earlier turn already left Hot into the cold snapshot;
        // the scanned Run keeps its row.
        assert!(!replayed.runs.contains_key(&first));
        assert!(replayed.terminal_run(first).is_some());
        assert_eq!(replayed.run_record(continuation).unwrap().tainted, None);
        assert_eq!(
            neha_space::test_support::run_tainted(
                store.backend().as_ref(),
                &replayed,
                continuation
            )
            .await,
            tainted_prior,
            "the cold earlier turn decides (tainted turn: {tainted_prior})"
        );

        socket.close(None).await.unwrap();
        provider_task.abort();
        server_task.abort();
        running.shutdown().await;
        drop(directory);
    }
}

/// Waits for every Subagent Run of one Conversation and returns them in start
/// order.
async fn wait_for_children(running: &Running, chat: Id, count: usize) -> Vec<Id> {
    for _ in 0..500 {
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

/// Waits until every Subagent lane retired. A lane asks the queue about its
/// finished child before it retires, so nothing is left to wake the parent.
async fn wait_for_lanes_to_retire(running: &Running) {
    for _ in 0..500 {
        if running.subagent_lanes_for_test() == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("a Subagent lane never retired");
}

/// Wakes the Bot's main pump and waits until it reconciled the finished
/// Subagents once more, so a test can assert that none woke a delivery.
async fn reconcile_after_wake(running: &Running, bot: Id) {
    let (started, _) = running.reconcile_passes_for_test();
    neha_space::test_support::server::wake_for_test(running, bot);
    for _ in 0..500 {
        let (passes, finished) = running.reconcile_passes_for_test();
        if passes > started && finished >= passes {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the main pump never reconciled deliveries");
}

/// How many delivery Runs the record holds.
async fn delivery_runs(running: &Running) -> Vec<Id> {
    live_record(running)
        .await
        .iter()
        .filter(|event| {
            event.kind == neha::record::EventKind::RunQueued
                && event.data["origin"] == json!("subagent_delivery")
        })
        .filter_map(|event| serde_json::from_value(event.data["run"].clone()).ok())
        .collect()
}

/// Whether a Subagent's result was read.
async fn delivered(running: &Running, child: Id) -> bool {
    running
        .test_fields()
        .store
        .reader()
        .run_by_id(child)
        .await
        .unwrap()
        .is_some_and(|run| run.delivered)
}

/// Two children of one Conversation: the parent spawns the first, the one
/// delivery Run spawns the second. With one automatic wake-up allowed, the
/// first result is delivered and the second is not.
async fn one_wake_up_per_user_message(group: bool) {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_subagent_deliveries = 1\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "First", "prompt": "Find first"}),
            ),
            text("spawned the first"),
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Second", "prompt": "Find second"}),
            ),
            text(neha_loop::silent::NO_REPLY),
        ],
        vec![hold("the first found 1"), hold(neha_loop::silent::NO_REPLY)],
    )
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let conversation = if group {
        let created = command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                description: None,
                name: "Research".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await;
        id_of(&created["group"])
    } else {
        chat
    };
    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: conversation,
            text: "Research in the background.".to_owned(),
            file: None,
            files: Vec::new(),
            reply_to: None,
            cwd: None,
            cwd_writable: None,
            mentions: if group { vec![bot] } else { Vec::new() },
            all_bots: false,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let parent = run_of(&sent);
    wait_status(&mut socket, parent, "succeeded").await;
    child_gates[0].open();
    let delivery = wait_for_delivery_run(&running, conversation, 1).await;
    assert_eq!(wait_run(&mut socket, delivery).await["status"], "succeeded");
    child_gates[1].open();
    let children = wait_for_children(&running, conversation, 2).await;
    wait_status(&mut socket, children[1], "succeeded").await;
    wait_for_lanes_to_retire(&running).await;
    reconcile_after_wake(&running, bot).await;

    assert!(
        delivered(&running, children[0]).await,
        "the first wake-up delivers the first child"
    );
    assert!(
        !delivered(&running, children[1]).await,
        "the second child waits for a User Message: the one wake-up is spent"
    );
    assert_eq!(
        delivery_runs(&running).await.len(),
        1,
        "a Thread delivers automatically once between two User Messages"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_delivers_automatically_up_to_the_budget_between_user_messages() {
    one_wake_up_per_user_message(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_thread_delivers_automatically_up_to_the_budget_between_user_messages() {
    one_wake_up_per_user_message(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unbound_in_progress_task_budget_exhaustion_posts_one_visible_notice() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_subagent_deliveries = 1\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "First", "prompt": "Find first"}),
            ),
            text("spawned the first"),
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Second", "prompt": "Find second"}),
            ),
            text(neha_loop::silent::NO_REPLY),
        ],
        vec![hold("the first found 1"), hold(neha_loop::silent::NO_REPLY)],
    )
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (bot, _chat, _computer) = create_bot(&mut socket).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::GroupCreate(GroupCreate {
            description: None,
            name: "Research".to_owned(),
            users: Vec::new(),
            bots: vec![bot],
            public: false,
        }),
    )
    .await;
    let group = id_of(&created["group"]);
    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "Research in the background.".to_owned(),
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
        }),
    )
    .await;
    let parent = run_of(&sent);
    let root = id_of(&sent["message"]);
    let promoted = command(
        &mut socket,
        Id::new(),
        CommandCall::TaskPromote {
            message: root,
            board: None,
            title: None,
            state: Some(neha::record::TaskState::InProgress),
            assignee: Some(bot),
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await;
    let task = id_of(&promoted["task"]);
    assert_eq!(
        command(&mut socket, Id::new(), CommandCall::TaskShow { task }).await["state"],
        "in_progress"
    );
    wait_status(&mut socket, parent, "succeeded").await;
    child_gates[0].open();
    let delivery = wait_for_delivery_run(&running, group, 1).await;
    assert_eq!(wait_run(&mut socket, delivery).await["status"], "succeeded");
    child_gates[1].open();
    let children = wait_for_children(&running, group, 2).await;
    wait_status(&mut socket, children[1], "succeeded").await;
    wait_for_lanes_to_retire(&running).await;
    reconcile_after_wake(&running, bot).await;
    reconcile_after_wake(&running, bot).await;

    let notices: Vec<_> = live_record(&running)
        .await
        .into_iter()
        .filter(|event| {
            event.kind == EventKind::MessageAdded
                && event.data["chat"] == json!(group)
                && event.data["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("automatic follow-up limit"))
        })
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "one idempotent notice is recorded for the exhausted budget: {notices:?}"
    );
    assert_eq!(notices[0].data["reply_to"], json!(root));
    let text = notices[0].data["text"].as_str().unwrap();
    assert!(!text.contains("Subagent"), "{text}");
    assert!(
        !delivered(&running, children[1]).await,
        "the result stays undelivered so a later User Message can deliver it"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_parent_still_stops_its_own_subagent_with_the_tool() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded, script) = gated_provider_with_script(vec![
        hold_tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        text("spawned the research"),
        hold("the child keeps working"),
        hold_tool(
            neha_loop::tools::SUBAGENT_STOP,
            json!({"subagent": Id::new()}),
        ),
        text("stopped it"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;

    // A first request leaves a child working. The child starts only once the
    // parent's own next request is in flight, so the two never swap replies.
    let sent = submit(&mut socket, chat, "Research X in the background.", None).await;
    let parent = run_of(&sent);
    wait_status(&mut socket, parent, "running").await;
    let child_pause = neha_space::test_support::server::pause_start_for_test(bot);
    gates[0].open();
    tokio::time::timeout(std::time::Duration::from_secs(5), child_pause.reached())
        .await
        .expect("the pump reaches the child's start pause");
    for _ in 0..500 {
        if recorded.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    child_pause.release();
    wait_status(&mut socket, parent, "succeeded").await;
    let child = wait_for_child(&running, chat).await;
    wait_status(&mut socket, child, "running").await;
    let lane = subagent_of(&running, child).await;
    script.lock().unwrap()[3] =
        hold_tool(neha_loop::tools::SUBAGENT_STOP, json!({"subagent": lane}));

    // A later Run of the same Chat stops it through the tool: a Thread no
    // Task holds keeps the ordinary rule.
    let sent = submit(&mut socket, chat, "Stop the research.", None).await;
    let later = run_of(&sent);
    wait_status(&mut socket, later, "running").await;
    gates[2].open();
    assert_eq!(
        wait_status(&mut socket, later, "succeeded").await["status"],
        "succeeded"
    );
    // The stop reaches the child's execution: its lane retires instead of
    // waiting out the Model stream the test still holds.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_for_lanes_to_retire(&running),
    )
    .await
    .expect("the stopped Subagent's lane retires without its Model reply");
    let stopped: Vec<String> = live_record(&running)
        .await
        .iter()
        .filter(|event| {
            event.kind == neha::record::EventKind::SubagentAnswered
                && event.data["run"] == json!(later)
        })
        .filter_map(|event| event.data["answer"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(
        stopped.iter().any(|answer| answer.contains("cancelled")),
        "the tool stops the parent's own Subagent: {stopped:?}"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run: child }).await;
    assert_eq!(shown["status"], json!("cancelled"));

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_single_subagent_starts_without_waiting_for_the_warmup_gate() {
    let (_dir, running, invite) = running().await;
    // A single Subagent is its own Leader: it must start at once, not after
    // the 30s warmup timeout or launch cadence.
    running.set_subagent_warmup_timeout_for_test(std::time::Duration::from_secs(30));
    running.set_subagent_launch_interval_for_test(std::time::Duration::from_secs(30));
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, child_gates, _recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Research", "prompt": "Find X"}),
            ),
            text("the parent acknowledged"),
        ],
        vec![hold("the child found 42")],
    )
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let parent = run_of(&submit(&mut socket, chat, "Research X in the background.", None).await);
    let child = wait_for_child(&running, chat).await;
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_status(&mut socket, child, "running"),
    )
    .await
    .expect("a single Subagent starts without waiting for the warmup gate");
    assert_eq!(
        wait_run(&mut socket, parent).await["status"],
        "succeeded",
        "the parent finishes while its child runs"
    );

    child_gates[0].open();
    wait_status(&mut socket, child, "succeeded").await;
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_leader_releases_followers_when_the_warmup_timeout_elapses() {
    let (_dir, running, invite) = running().await;
    running.set_subagent_warmup_timeout_for_test(std::time::Duration::from_millis(300));
    running.set_subagent_launch_interval_for_test(std::time::Duration::from_millis(10));
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, child_gates, _recorded) = subagent_gated_provider(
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
            text("the parent acknowledged"),
        ],
        vec![hold("leader finished"), text("follower finished")],
    )
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let parent = run_of(&submit(&mut socket, chat, "Research A and B.", None).await);
    let children = wait_for_children(&running, chat, 2).await;
    let (leader, follower) = wait_for_leader_and_queued_follower(&running, &children).await;
    wait_status(&mut socket, leader, "running").await;

    // The Leader streams nothing while held, so the 300ms warmup timeout opens
    // the gate and the follower completes while the Leader is still running.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_status(&mut socket, follower, "succeeded"),
    )
    .await
    .expect("the warmup timeout releases the follower while the leader is held");
    assert_eq!(
        show_run(&mut socket, leader).await["status"],
        json!("running"),
        "the timeout opens the gate before the Leader finishes"
    );
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");

    child_gates[0].open();
    wait_status(&mut socket, leader, "succeeded").await;
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn throttled_parallel_subagents_all_complete_after_the_provider_quota_shrinks() {
    let (_dir, running, invite) = running().await;
    running.set_subagent_warmup_timeout_for_test(std::time::Duration::ZERO);
    running.set_subagent_launch_interval_for_test(std::time::Duration::ZERO);
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, child_gates, _recorded) = subagent_gated_provider(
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
            text("the parent acknowledged"),
        ],
        vec![hold("first child finished"), text("second child finished")],
    )
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let provider = {
        let state = running.test_fields().state.read().unwrap();
        *state
            .providers
            .keys()
            .next()
            .expect("the test Provider was added")
    };
    running.set_subagent_provider_quota_for_test(provider, 1);
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let parent = run_of(&submit(&mut socket, chat, "Research A and B.", None).await);
    let children = wait_for_children(&running, chat, 2).await;
    let (leader, follower) = wait_for_leader_and_queued_follower(&running, &children).await;
    wait_status(&mut socket, leader, "running").await;

    child_gates[0].open();
    wait_status(&mut socket, leader, "succeeded").await;
    wait_status(&mut socket, follower, "succeeded").await;
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Waits until one of `children` succeeds and returns it.
async fn wait_for_one_child_succeeded(running: &Running, children: &[Id]) -> Id {
    for _ in 0..500 {
        let hot: Vec<_> = {
            let state = running.test_fields().state.read().unwrap();
            children
                .iter()
                .map(|child| state.runs.get(child).map(|run| run.status))
                .collect()
        };
        for (child, status) in children.iter().zip(hot) {
            let status = match status {
                Some(status) => Some(status),
                None => running
                    .test_fields()
                    .store
                    .reader()
                    .run_by_id(*child)
                    .await
                    .unwrap()
                    .map(|run| run.status),
            };
            if status == Some(neha::record::RunStatus::Succeeded) {
                return *child;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("no child finished while the other was held");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_call_only_leader_opens_the_warmup_gate_without_waiting_for_the_timeout() {
    let (_dir, running, invite) = running().await;
    // The 30s timeout cannot open the gate in this test: only the Leader's
    // tool-call-only first stream delta (or its step completion) can.
    running.set_subagent_warmup_timeout_for_test(std::time::Duration::from_secs(30));
    running.set_subagent_launch_interval_for_test(std::time::Duration::ZERO);
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _parent_gates, child_gates, _recorded) = subagent_gated_provider(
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
            text("the parent acknowledged"),
        ],
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Nested", "prompt": "Find nested"}),
            ),
            hold("held child turn"),
            text("child finished"),
        ],
    )
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let parent = run_of(&submit(&mut socket, chat, "Research A and B.", None).await);
    let children = wait_for_children(&running, chat, 2).await;
    let finished = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_for_one_child_succeeded(&running, &children),
    )
    .await
    .expect("a tool-call-only Leader step opens the warmup gate without the 30s timeout");
    let held = children
        .iter()
        .copied()
        .find(|child| *child != finished)
        .expect("one sibling stays held");

    child_gates[0].open();
    wait_status(&mut socket, finished, "succeeded").await;
    wait_status(&mut socket, held, "succeeded").await;
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_429_shrinks_the_provider_quota_and_subagents_still_complete() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_subagents = 2\n").await;
    running.set_subagent_launch_interval_for_test(std::time::Duration::ZERO);
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, parent_gates, child_gates, recorded) = subagent_gated_provider(
        vec![
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "A", "prompt": "Find A"}),
            ),
            hold_tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "B", "prompt": "Find B"}),
            ),
            text("the parent acknowledged"),
        ],
        vec![
            rate_limited(),
            hold("first child finished"),
            text("second child finished"),
        ],
    )
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let provider = {
        let state = running.test_fields().state.read().unwrap();
        *state
            .providers
            .keys()
            .next()
            .expect("the test Provider was added")
    };
    let (_bot, chat, _computer) = create_bot(&mut socket).await;

    let parent = run_of(&submit(&mut socket, chat, "Research A and B.", None).await);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let child_requests = recorded
                .lock()
                .unwrap()
                .iter()
                .filter(|body| is_subagent_request(body))
                .count();
            if child_requests >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the first child received the 429 and started its retried held request");
    assert_eq!(
        running.subagent_provider_quota_for_test(provider, 2),
        Some(1),
        "the real HTTP 429 shrinks the (space, provider) quota from 2 to 1"
    );

    // Let the parent spawn the second Subagent while the first is held: the
    // second child stays queued under the shrunk quota, then completes after
    // the first releases its slot.
    parent_gates[0].open();
    let children = wait_for_children(&running, chat, 2).await;
    let first = children[0];
    let second = children[1];
    wait_status(&mut socket, first, "running").await;
    assert_eq!(
        show_run(&mut socket, second).await["status"],
        json!("queued"),
        "the second Subagent waits for the shrunk Provider quota"
    );

    child_gates[0].open();
    wait_status(&mut socket, first, "succeeded").await;
    wait_status(&mut socket, second, "succeeded").await;
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}
