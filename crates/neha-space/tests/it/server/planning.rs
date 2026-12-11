//! Bot plans and plan-event visibility through the real service.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_keeps_one_plan_for_its_run() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        tools(&[(
            "plan",
            json!({"entries": [
                {"title": "Read the receipts", "state": "done"},
                {"title": "Buy the pass", "state": "doing"},
            ]}),
        )]),
        tools(&[(
            "plan",
            json!({"entries": [
                {"title": "Read the receipts", "state": "done"},
                {"title": "Buy the pass", "state": "done"},
                {"title": "Email finance", "state": "pending"},
            ]}),
        )]),
        text("Done."),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let sent = send(&mut socket, chat, "do the work").await;
    assert_eq!(sent["status"], "succeeded", "{sent}");
    let run = run_of(&sent);
    let shown = show_run(&mut socket, run).await;

    // A plan write is a record operation: the run records no action for it.
    assert!(
        shown["actions"].as_array().unwrap().is_empty(),
        "a plan call runs no Computer action: {shown}"
    );
    // The projection keeps the newest write of the run.
    let plan = shown["plan"].as_array().unwrap();
    assert_eq!(plan.len(), 3, "{shown}");
    assert_eq!(plan[0]["title"], "Read the receipts");
    assert_eq!(plan[1]["state"], "done");
    assert_eq!(plan[2]["title"], "Email finance");
    assert_eq!(plan[2]["state"], "pending");

    // The record holds both writes, oldest first.
    let mut reader = open_socket_with(&running, &token, &[neha::surface::PLAN_CAPABILITY]).await;
    let (_cursor, events) = snapshot_events(&mut reader).await;
    let writes: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == neha::record::EventKind::RunPlanned)
        .collect();
    assert_eq!(writes.len(), 2, "{events:?}");
    assert_eq!(writes[0].data["entries"].as_array().unwrap().len(), 2);
    assert_eq!(writes[1].data["entries"].as_array().unwrap().len(), 3);
    assert_eq!(writes[1].data["run"], json!(run));

    // The system prompt is frozen at Run start, so every step sends the same
    // bytes even while the Bot writes its plan. Each later step still reads
    // the write in its own assistant call and the tool answer.
    let (system, second, third) = {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 3, "two plan steps and the answer");
        (
            requests[0]["messages"][0]["content"].clone().to_string(),
            requests[1].to_string(),
            requests[2].to_string(),
        )
    };
    for request in recorded.lock().unwrap().iter() {
        assert_eq!(
            request["messages"][0]["content"].clone().to_string(),
            system,
            "a plan write never rewrites the frozen system prompt"
        );
    }
    assert!(
        !system.contains("Your plan for this request"),
        "the Run started without a plan: {system}"
    );
    assert!(second.contains("Read the receipts"), "{second}");
    assert!(second.contains("Buy the pass"), "{second}");
    assert!(second.contains("Plan updated: 1 of 2 done."), "{second}");
    assert!(third.contains("Email finance"), "{third}");
    assert!(third.contains("Plan updated: 2 of 3 done."), "{third}");

    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_events_reach_only_a_caller_that_names_the_capability() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![
        tools(&[(
            "plan",
            json!({"entries": [{"title": "Read the receipts", "state": "doing"}]}),
        )]),
        text("Done."),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let sent = send(&mut socket, chat, "do the work").await;
    assert_eq!(sent["status"], "succeeded", "{sent}");

    // A reader that names no capability reads no plan event.
    let mut old = open_socket(&running, &token).await;
    let (_cursor, old_events) = snapshot_events(&mut old).await;
    assert!(
        !old_events
            .iter()
            .any(|event| event.kind == neha::record::EventKind::RunPlanned),
        "an old reader skips the plan event: {:?}",
        old_events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>()
    );

    // A capable reader reads it.
    let mut capable = open_socket_with(&running, &token, &[neha::surface::PLAN_CAPABILITY]).await;
    let (_cursor, events) = snapshot_events(&mut capable).await;
    assert!(
        events
            .iter()
            .any(|event| event.kind == neha::record::EventKind::RunPlanned),
        "a capable reader reads the plan"
    );

    old.close(None).await.unwrap();
    capable.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
