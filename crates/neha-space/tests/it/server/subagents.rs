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

/// Learns the Subagent id a parent Run spawned, before the child leaves Hot.
async fn subagent_of(running: &Running, child: Id) -> Id {
    let state = running.test_fields().state.read().unwrap();
    state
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
    script.lock().unwrap()[4] = tool(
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
        neha_space::test_support::run_tainted(&replayed, tainted),
        "a record replay keeps the Subagent-detail taint after a restart"
    );

    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, tainted).await["status"], "succeeded");

    // Run C lists the Subagents without naming one: the plain list carries no
    // untrusted text, so its Standing Work write runs without a card.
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
