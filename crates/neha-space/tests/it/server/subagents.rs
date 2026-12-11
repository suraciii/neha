//! Subagents through the real service.

use super::*;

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
        let mut replayed = neha_space::State::default();
        running
            .test_fields()
            .store
            .replay(&mut replayed)
            .await
            .unwrap();
        if let Some(run) = replayed
            .runs
            .values()
            .find(|run| run.chat == chat && run.subagent.is_some())
        {
            return run.id;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("no Subagent Run appeared");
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
async fn a_finished_child_wakes_a_delivery_run_after_its_parent_stopped() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // Two scripted replies: the Subagent spawn, then one held answer every
    // later step reads. Holding it blocks the parent's follow-up turn and the
    // child's first turn together, so the test controls which Run ends first.
    let (base, provider_task, gates, _recorded) = gated_provider(vec![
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

    // Stop the parent while both turns wait, then release the script. The
    // child's end is now strictly after the parent is terminal, so a delivery
    // Run is the only Run that can consume it; without the pump's wake that
    // Run stays queued and the child stays unconsumed.
    command(&mut socket, Id::new(), CommandCall::RunStop { run: parent }).await;
    gates[0].open();
    wait_status(&mut socket, child, "succeeded").await;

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
        "the finished child woke a delivery Run after the parent stopped"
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
    let mut replayed = neha_space::State::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();

    replayed
        .runs
        .get(&child)
        .and_then(|run| run.subagent)
        .expect("the child Run names its Subagent")
}

/// Waits until a main Run has consumed the finished child.
async fn wait_delivered(running: &Running, child: Id) {
    for _ in 0..500 {
        let delivered = running
            .test_fields()
            .store
            .reader()
            .run_by_id(child)
            .await
            .unwrap()
            .is_some_and(|run| run.delivered);
        if delivered {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the finished child was never delivered");
}

/// A tainted Run's Standing Work creation under Standard, as the data a card
/// carries when the taint is the reason it asks.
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
    // Index 4 is rewritten with the Subagent id once the child exists; the
    // other entries keep their order in the shared script.
    let (base, provider_task, _gates, _recorded, script) = gated_provider_with_script(vec![
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        text("the parent acknowledged"),
        // The child reads external text, so its detail read taints the parent.
        tool("shell", json!({"command": "printf untrusted"})),
        text("the child found 42"),
        text("the delivery was noted"),
        tool(neha_loop::tools::SUBAGENT_LIST, json!({})),
        tool("automation_create", draft_automation()),
        text("done"),
        tool(neha_loop::tools::SUBAGENT_LIST, json!({})),
        tool("automation_create", draft_automation()),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: neha::record::ApprovalMode::Standard,
        },
    )
    .await;

    // Run A spawns the child and ends; the delivery Run then reads its answer
    // through the shared script before the test drives the next Runs.
    let parent = run_of(&submit(&mut socket, chat, "Research X in the background.", None).await);
    let child = wait_for_child(&running, chat).await;
    let subagent = subagent_of(&running, child).await;
    wait_status(&mut socket, child, "succeeded").await;
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");
    wait_delivered(&running, child).await;
    script.lock().unwrap()[5] = tool(
        neha_loop::tools::SUBAGENT_LIST,
        json!({"subagent": subagent}),
    );

    // Run B reads the Subagent's detail, so its later Standing Work write is a
    // Review card under Standard. A clean Run's same write runs without one.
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
        "reading a Subagent detail taints the Run, so Standard asks before the write"
    );

    // The live flag is gone after a restart; the recorded reply and answer
    // must rebuild the taint on their own.
    let mut replayed = neha_space::State::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(
        neha_space::test_support::run_tainted(running.test_fields().store, &replayed, tainted,)
            .await,
        "a record replay keeps the Subagent-detail taint after a restart"
    );

    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, tainted).await["status"], "succeeded");

    // Run C lists the Subagents without naming one: a plain list has no
    // detail answer, so its Standing Work write runs without a card.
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
    directory: tempfile::TempDir,
    running: Running,
    socket: Socket,
    token: String,
    run: Id,
    provider_task: tokio::task::JoinHandle<()>,
    release: std::sync::Arc<tokio::sync::Notify>,
}

/// Spawns the child, waits for its delivery, and starts a Run paused just
/// before its `subagent_list` call runs. `detail` asks for one Subagent.
async fn pause_before_subagent_list(detail: bool) -> PausedList {
    let (directory, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, _recorded, script) = gated_provider_with_script(vec![
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        text("the parent acknowledged"),
        // The child reads external text, so its detail read taints the parent.
        tool("shell", json!({"command": "printf untrusted"})),
        text("the child found 42"),
        text("the delivery was noted"),
        tool(neha_loop::tools::SUBAGENT_LIST, json!({})),
        tool("automation_create", draft_automation()),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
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
    wait_status(&mut socket, child, "succeeded").await;
    assert_eq!(wait_run(&mut socket, parent).await["status"], "succeeded");
    wait_delivered(&running, child).await;
    let arguments = if detail {
        json!({"subagent": subagent})
    } else {
        json!({})
    };
    script.lock().unwrap()[5] = tool(neha_loop::tools::SUBAGENT_LIST, arguments);

    // The Model reply is recorded before the list runs; the pause is the
    // crash window the answer and its taint must survive.
    let (reached, release) = neha_space::test_support::pause_subagent_call_for_test(bot);
    let run = run_of(
        &submit(
            &mut socket,
            chat,
            "Read the research and create the follow-up.",
            None,
        )
        .await,
    );
    reached.notified().await;

    PausedList {
        directory,
        running,
        socket,
        token,
        run,
        provider_task,
        release,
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
        release,
    } = paused;
    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    release.notify_one();

    // The detail read has no recorded answer, so recovery runs it, records the
    // answer, and taints the Run: the Standing Work write asks under Standard.
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "the recovered detail read taints the Run before its Standing Work write"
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
    let mut replayed = neha_space::State::default();
    restarted
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(
        neha_space::test_support::run_tainted(restarted.test_fields().store, &replayed, run).await,
        "the replayed record alone marks the Run tainted"
    );

    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    drop(directory);
    restarted.shutdown().await;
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
        release,
    } = paused;
    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    release.notify_one();

    // A plain list has no detail answer, so recovery records it without
    // tainting the Run: the Standing Work write runs without a card.
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        requested_approvals(&restarted, run).await.is_empty(),
        "a plain subagent_list taints nothing after a restart"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    drop(directory);
    restarted.shutdown().await;
}
