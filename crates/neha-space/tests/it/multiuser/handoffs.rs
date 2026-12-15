//! Bot handoff gates, provider loss, all-address failures and handoff chains.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_takes_the_source_gate_after_admitting_the_target() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Source", "Target"],
        vec![
            GroupReply::Hold(String::new()),
            GroupReply::Hold(String::new()),
        ],
    )
    .await;
    let source = fixture.bots[0];
    let target = fixture.bots[1];
    let mut request = group_message(fixture.group, "start the work");
    request.mentions.push(source);
    let sent = group_send(&mut fixture.owner, request).await;
    let source_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, source_run, "running").await;
    group_wait_requests(&fixture, 1).await;
    let source_token = group_bot_token(&fixture, source, source_run);

    // Hold the source gate: the handoff must wait for it, not skip it.
    let source_gate = fixture.running.test_fields().gate_bot(source).await;
    let url = fixture.running.url();
    let group = fixture.group;
    let command = Id::new();
    let handoff = tokio::spawn(async move {
        let response = reqwest::Client::new()
            .post(format!("{url}/api/bot/messages"))
            .bearer_auth(source_token)
            .json(&json!({
                "chat": group,
                "to": target,
                "text": "continue the work",
                "command": command,
            }))
            .send()
            .await
            .unwrap();
        (response.status(), response.json::<Value>().await.unwrap())
    });
    // The handoff must queue on the source gate; a target-only build never
    // registers a waiter there.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while neha_space::test_support::server::gate_waiters(source) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the handoff waits on the source gate");
    // Admit must precede gate: the target is admitted while the source gate
    // blocks the handoff.
    assert!(
        fixture.running.test_fields().admit_held_for_test(target),
        "the handoff admits the target before it waits on a gate"
    );

    drop(source_gate);
    let (status, body) = tokio::time::timeout(std::time::Duration::from_secs(5), handoff)
        .await
        .expect("the handoff finishes after the source gate is released")
        .unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "{body}");

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_after_the_provider_is_removed_is_recorded_and_the_run_fails() {
    let (mut fixture, mut outsider) =
        group_fixture(&["Source", "Target"], vec![GroupReply::Hold(String::new())]).await;
    let source = fixture.bots[0];
    let target = fixture.bots[1];
    let mut request = group_message(fixture.group, "start the work");
    request.mentions.push(source);
    let sent = group_send(&mut fixture.owner, request).await;
    let source_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, source_run, "running").await;
    group_wait_requests(&fixture, 1).await;
    let source_token = group_bot_token(&fixture, source, source_run);
    let provider = *fixture
        .running
        .test_fields()
        .state
        .read()
        .unwrap()
        .providers
        .keys()
        .next()
        .expect("the fixture's Provider");
    command(&mut fixture.owner, CommandCall::ProviderRemove { provider }).await;

    // The handoff no longer preflights the target's Model; it is recorded and
    // the target's Run fails with the Bot's explanation.
    let (status, handed_off) = group_handoff(
        &fixture,
        &source_token,
        target,
        "continue the work",
        Id::new(),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{handed_off}");
    let target_run: Id = serde_json::from_value(handed_off["run"].clone()).unwrap();
    let failed = group_run(&mut fixture.owner, target_run, "failed").await;
    assert_eq!(failed["status"], "failed");
    let history = group_history(&mut fixture).await;
    let reply = history.last().unwrap()["text"].as_str().unwrap();
    assert!(
        reply.contains("I could not start my run"),
        "the Bot explains the failed handoff: {reply}"
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_refuses_a_third_visit_to_the_same_bot() {
    let (mut fixture, mut outsider) =
        group_fixture(&["Ping", "Pong"], vec![GroupReply::Hold(String::new())]).await;
    let ping = fixture.bots[0];
    let pong = fixture.bots[1];
    let mut request = group_message(fixture.group, "start the work");
    request.mentions.push(ping);
    let sent = group_send(&mut fixture.owner, request).await;
    let first_ping: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, first_ping, "running").await;

    // Ping -> Pong -> Ping -> Pong is the longest bounded relay; returning
    // once more to Ping is the second revisit the tool refuses.
    let (status, first) = group_handoff(
        &fixture,
        &group_bot_token(&fixture, ping, first_ping),
        pong,
        "first hop",
        Id::new(),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{first}");
    let first_pong: Id = serde_json::from_value(first["run"].clone()).unwrap();
    let (status, second) = group_handoff(
        &fixture,
        &group_bot_token(&fixture, pong, first_pong),
        ping,
        "second hop",
        Id::new(),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{second}");
    let second_ping: Id = serde_json::from_value(second["run"].clone()).unwrap();
    let (status, third) = group_handoff(
        &fixture,
        &group_bot_token(&fixture, ping, second_ping),
        pong,
        "third hop",
        Id::new(),
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{third}");
    let second_pong: Id = serde_json::from_value(third["run"].clone()).unwrap();
    let (status, refused) = group_handoff(
        &fixture,
        &group_bot_token(&fixture, pong, second_pong),
        ping,
        "loop again",
        Id::new(),
    )
    .await;
    assert_eq!(
        status,
        reqwest::StatusCode::BAD_REQUEST,
        "the second revisit is refused: {refused}"
    );
    assert!(
        refused["message"]
            .as_str()
            .is_some_and(|message| message.contains("already left the chain twice")),
        "the refusal tells the Model to converge: {refused}"
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_all_address_fails_only_the_bot_whose_model_is_gone() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Good", "Bad"],
        vec![GroupReply::Text("Good done".to_owned())],
    )
    .await;
    let good = fixture.bots[0];
    let bad = fixture.bots[1];

    // Good names the fixture's Model explicitly; removing Bad's Provider then
    // clears only the default, not Good's choice. Bad points at its own
    // Provider, which goes before the send.
    let good_model = {
        let state = fixture.running.test_fields().state.read().unwrap();
        let provider = *state
            .providers
            .keys()
            .next()
            .expect("the fixture's Provider");
        state
            .models
            .values()
            .find(|model| model.provider == provider)
            .expect("the fixture's Model")
            .id
    };
    command(
        &mut fixture.owner,
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            working_dir: None,
            clear_working_dir: false,
            description: None,
            clear_description: false,
            picture: None,
            bot: good,
            name: None,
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
            model: Some(good_model),
            thinking: None,
            response_mode: None,
            manage_bots: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let (base, provider) = group_provider(vec![GroupReply::Text("unused".to_owned())]).await;
    let added = command(&mut fixture.owner, group_provider_add(base)).await;
    let bad_provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let bad_model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            working_dir: None,
            clear_working_dir: false,
            description: None,
            clear_description: false,
            picture: None,
            bot: bad,
            name: None,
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
            model: Some(bad_model),
            thinking: None,
            response_mode: None,
            manage_bots: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    command(
        &mut fixture.owner,
        CommandCall::ProviderRemove {
            provider: bad_provider,
        },
    )
    .await;

    let mut message = group_message(fixture.group, "@all do the work");
    message.all_bots = true;
    let sent = group_send(&mut fixture.owner, message).await;
    let runs = sent["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{sent}");
    let run_of_bot = |bot: Id| {
        runs.iter()
            .find(|run| run["bot"] == json!(bot))
            .and_then(|run| serde_json::from_value(run["run"].clone()).ok())
            .expect("the addressed Bot got a Run")
    };
    group_run(&mut fixture.owner, run_of_bot(good), "succeeded").await;
    let failed = group_run(&mut fixture.owner, run_of_bot(bad), "failed").await;
    assert_eq!(failed["status"], "failed");
    let history = group_history(&mut fixture).await;
    let texts = history
        .iter()
        .filter_map(|message| message["text"].as_str())
        .collect::<Vec<_>>();
    assert!(texts.contains(&"Good done"), "{texts:?}");
    assert!(
        texts
            .iter()
            .any(|text| text.contains("I could not start my run")),
        "{texts:?}"
    );

    provider.task.abort();
    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_handoff_chain_replays_once_and_each_source_finishes_silently() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Source", "Target", "Last"],
        vec![
            GroupReply::Hold(String::new()),
            GroupReply::Hold(String::new()),
            GroupReply::Hold("target done".to_owned()),
        ],
    )
    .await;
    let source = fixture.bots[0];
    let target = fixture.bots[1];
    let last = fixture.bots[2];
    let mut request = group_message(fixture.group, "start the work");
    request.mentions.push(source);
    let sent = group_send(&mut fixture.owner, request).await;
    let source_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, source_run, "running").await;
    group_wait_requests(&fixture, 1).await;
    let source_token = group_bot_token(&fixture, source, source_run);
    let command = Id::new();

    // The real Bot endpoint writes an ordinary addressed Message and starts the
    // target for the same acting User without stopping the source Run.
    let (status, handed_off) = group_handoff(
        &fixture,
        &source_token,
        target,
        "continue the work",
        command,
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{handed_off}");
    assert_eq!(handed_off["silent"], true);
    assert_eq!(handed_off["bot"], target.to_string());
    assert_eq!(handed_off["handoff"]["root"], sent["message"]);
    assert_eq!(handed_off["handoff"]["hop"], 1);
    assert_eq!(handed_off["handoff"]["path"], json!([source, target]));
    assert_eq!(handed_off["handoff"]["command"], command.to_string());
    let handoff_message: Id = serde_json::from_value(handed_off["message"].clone()).unwrap();
    let target_run: Id = serde_json::from_value(handed_off["run"].clone()).unwrap();
    let target_view = group_run(&mut fixture.owner, target_run, "running").await;
    group_wait_requests(&fixture, 2).await;
    assert_eq!(target_view["acting"], fixture.owner_id.to_string());
    assert_eq!(target_view["message"], handoff_message.to_string());
    assert_eq!(
        group_run(&mut fixture.owner, source_run, "running").await["status"],
        "running"
    );
    let history = group_history(&mut fixture).await;
    assert_eq!(history.len(), 2);
    let message = history
        .iter()
        .find(|message| message["id"] == handoff_message.to_string())
        .unwrap();
    assert_eq!(message["author"], json!({"kind": "bot", "id": source}));
    assert_eq!(message["run"], source_run.to_string());
    assert_eq!(message["runs"], json!([target_run]));
    assert_eq!(message["mentions"], json!([target]));
    assert_eq!(message["handoff"]["root"], sent["message"]);

    // Replaying the same send returns its snapshot and writes no second Message
    // or Run, even though the target is already working.
    let queued_before = group_queued_count(&fixture).await;
    let (status, replayed) = group_handoff(
        &fixture,
        &source_token,
        target,
        "continue the work",
        command,
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{replayed}");
    assert_eq!(replayed, handed_off);
    assert_eq!(group_history(&mut fixture).await, history);
    let queued_after = group_queued_count(&fixture).await;
    assert_eq!(queued_after, queued_before);

    // The second hop keeps the same root and extends the path. Its replay is
    // accepted too: path validation compares the new source with the penultimate
    // Bot, not with the root's first Bot.
    let target_token = group_bot_token(&fixture, target, target_run);
    let second_command = Id::new();
    let (status, second) = group_handoff(
        &fixture,
        &target_token,
        last,
        "finish the work",
        second_command,
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{second}");
    assert_eq!(second["handoff"]["root"], sent["message"]);
    assert_eq!(second["handoff"]["hop"], 2);
    assert_eq!(second["handoff"]["path"], json!([source, target, last]));
    assert_eq!(second["handoff"]["command"], second_command.to_string());
    let last_run: Id = serde_json::from_value(second["run"].clone()).unwrap();
    let last_view = group_run(&mut fixture.owner, last_run, "running").await;
    group_wait_requests(&fixture, 3).await;
    assert_eq!(last_view["acting"], fixture.owner_id.to_string());
    assert_eq!(last_view["message"], second["message"]);
    assert_eq!(
        group_run(&mut fixture.owner, source_run, "running").await["status"],
        "running"
    );
    assert_eq!(
        group_run(&mut fixture.owner, target_run, "running").await["status"],
        "running"
    );
    let history = group_history(&mut fixture).await;
    assert_eq!(history.len(), 3);
    let queued_before = group_queued_count(&fixture).await;
    let (status, replayed) = group_handoff(
        &fixture,
        &target_token,
        last,
        "finish the work",
        second_command,
    )
    .await;
    assert_eq!(status, reqwest::StatusCode::OK, "{replayed}");
    assert_eq!(replayed, second);
    assert_eq!(group_history(&mut fixture).await, history);
    assert_eq!(group_queued_count(&fixture).await, queued_before);

    // Each source's empty final reply is a silent success. Its handoff Message
    // remains the only Message it wrote while the next Bot works independently.
    fixture.provider.release(0);
    let source_done = group_run(&mut fixture.owner, source_run, "succeeded").await;
    assert!(source_done["reply"].is_null(), "{source_done}");
    assert_eq!(group_history(&mut fixture).await, history);
    assert!(
        fixture
            .running
            .test_fields()
            .store
            .reader()
            .run_by_id(source_run)
            .await
            .unwrap()
            .expect("source run persisted")
            .status
            == neha::record::RunStatus::Succeeded
    );
    assert_eq!(
        group_run(&mut fixture.owner, target_run, "running").await["status"],
        "running"
    );
    assert_eq!(
        group_run(&mut fixture.owner, last_run, "running").await["status"],
        "running"
    );
    fixture.provider.release(1);
    let target_done = group_run(&mut fixture.owner, target_run, "succeeded").await;
    assert!(target_done["reply"].is_null(), "{target_done}");
    assert_eq!(group_history(&mut fixture).await, history);
    assert_eq!(
        group_run(&mut fixture.owner, last_run, "running").await["status"],
        "running"
    );
    fixture.provider.release(2);
    group_run(&mut fixture.owner, last_run, "succeeded").await;
    let history = group_history(&mut fixture).await;
    assert_eq!(history.len(), 4);
    assert_eq!(history[3]["text"], "target done");

    outsider.close(None).await.unwrap();
    fixture.close().await;
}
