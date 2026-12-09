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
