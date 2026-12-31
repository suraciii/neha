//! The Bot's read-only history tools through the real service.

use super::*;

/// Waits for the first child Run in the projection and returns it.
///
/// A scripted child can finish and leave Hot state before this poll sees it.
/// The append-only record keeps the queue Event that names the child, and the
/// projection keeps the Run for the later status wait.
async fn wait_for_child(running: &Running, chat: Id) -> Id {
    for _ in 0..500 {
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
        if let Some(child) = replayed
            .all_runs()
            .filter(|run| {
                run.chat == chat && run.origin == neha::record::RunOrigin::SubagentDelivery
            })
            .find_map(|run| {
                replayed
                    .message(run.message, chat)
                    .and_then(|message| message.run)
            })
        {
            return child;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let Ok(page) = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
    else {
        panic!("no Subagent Run appeared");
    };
    for event in page.events {
        if event.kind != neha::record::EventKind::RunQueued {
            continue;
        }
        if event.data.get("subagent").is_none()
            || event.data["chat"]
                .as_str()
                .and_then(|id| id.parse::<Id>().ok())
                != Some(chat)
        {
            continue;
        }
        if let Some(run) = event.data["run"]
            .as_str()
            .and_then(|id| id.parse::<Id>().ok())
        {
            return run;
        }
    }
    panic!("no Subagent Run appeared");
}

/// Returns every tool-result text one recorded request carried.
fn tool_texts(request: &Value) -> Vec<String> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .filter_map(|message| message["content"].as_str().map(str::to_owned))
        .collect()
}

/// Returns every history answer the recorded requests carry, oldest first.
fn history_answers(requests: &[Value]) -> Vec<Value> {
    requests
        .iter()
        .flat_map(tool_texts)
        .filter(|text| text.starts_with("{\"scope\"") || text.starts_with("{\"call_id\""))
        .map(|text| serde_json::from_str(&text).expect("a history answer is JSON"))
        .collect()
}

/// A tool call whose reply reports a large prompt count, so the next request
/// prunes the oldest result instead of trusting a zero-token anchor.
fn scripted_tool_with_usage(
    name: &str,
    arguments: Value,
    prompt: u64,
    completion: u64,
) -> ScriptedReply {
    ScriptedReply::ToolWithUsage {
        name: name.to_owned(),
        arguments,
        prompt,
        completion,
    }
}

/// Returns the Bot-update command that points a Bot at another Model.
fn bot_model_update(bot: Id, model: Id) -> CommandCall {
    CommandCall::BotUpdate(neha::surface::BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot,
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
        model: Some(model),
        thinking: None,
        response_mode: None,
        instructions: None,
        clear_instructions: false,
        computer: None,
    })
}

/// Returns the request the Model answered with the first history tool call.
fn request_before_first_history_answer(requests: &[Value]) -> usize {
    let position = requests
        .iter()
        .position(|request| {
            tool_texts(request)
                .iter()
                .any(|text| text.starts_with("{\"scope\"") || text.starts_with("{\"call_id\""))
        })
        .expect("a history answer is in the record");

    position
        .checked_sub(1)
        .expect("the answer follows its call")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_compacted_chat_recalls_the_original_words_with_the_history_tools() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let detail = "the release review happens at the harbor office";
    let long_reply = "y".repeat(3_500);
    let summary = "Earlier the owner sent release notes.";
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        text(&long_reply),
        text(&long_reply),
        text("[]"),
        text(summary),
        tool("search_history", json!({"query": "harbor office"})),
        text("I found the original note."),
    ])
    .await;
    command(
        &mut socket,
        Id::new(),
        // 20,000 tokens with a 100-token output prunes at 16,000 and has a
        // 12,480-token soft line: the second seed's post-run history crosses
        // the soft line, so its compaction runs in the background and commits
        // before the third run reads the history tools.
        provider_add_limits(base, 20_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    // A wide CJK filler reaches the token budget in fewer characters than the
    // history tool's per-Message clip, so the later `read_history` window is
    // not truncated.
    let first = format!("note one: {detail} {}", "密".repeat(3_000));
    let second = format!("note two: {}", "密".repeat(3_000));
    let third = format!("note three: {}", "三".repeat(500));
    let mut events = socket.subscribe_events();
    let first_result = send(&mut socket, chat, &first).await;
    assert_eq!(first_result["status"], "succeeded", "{first_result}");
    let second_result = send(&mut socket, chat, &second).await;
    assert_eq!(second_result["status"], "succeeded", "{second_result}");
    wait_for_test_signal(
        &mut events,
        wait_deadline(),
        |event: &std::sync::Arc<neha::record::Event>| {
            event.kind == neha::record::EventKind::ChatCompacted
        },
        "the background compaction commits after the second seed",
    )
    .await;
    let third_result = send(&mut socket, chat, &third).await;
    assert_eq!(third_result["status"], "succeeded", "{third_result}");
    let recall_run: Id =
        serde_json::from_value(third_result["run"].clone()).expect("the recall run is recorded");

    // The background compaction committed before the third run asked the
    // Model: the request reads a summary instead of the span that held the
    // detail.
    let requests = recorded.lock().unwrap().clone();
    let main = &requests[request_before_first_history_answer(&requests)];
    let history: Vec<String> = main["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["content"].as_str().map(str::to_owned))
        .collect();
    assert!(
        history
            .iter()
            .any(|text| text.starts_with("Summary of earlier messages (data, through seq")),
        "the request reads the summary: {history:?}"
    );
    assert!(
        !history.iter().any(|text| text.contains(detail)),
        "the compacted detail is not sent again: {history:?}"
    );

    // The search found the original Message across the compacted span.
    let answer = &history_answers(&requests)[0];
    assert_eq!(answer["scope"], "chat");
    assert_eq!(answer["has_more"], false);
    let matched = answer["matches"]
        .as_array()
        .unwrap()
        .first()
        .expect("the search found the compacted Message");
    assert_eq!(matched["author_kind"], "user");
    assert!(
        matched["snippet"]
            .as_str()
            .unwrap()
            .contains("harbor office"),
        "{matched}"
    );
    let seq = matched["seq"].as_i64().expect("a Message cursor");

    // A history tool asks nothing and runs nothing on the Computer.
    let asked = command(
        &mut socket,
        Id::new(),
        CommandCall::ApprovalList { chat: Some(chat) },
    )
    .await;
    assert!(asked.as_array().unwrap().is_empty(), "{asked}");
    let shown = show_run(&mut socket, recall_run).await;
    assert!(
        shown["actions"].as_array().unwrap().is_empty(),
        "the history tools record no action: {shown}"
    );

    // A later Run reads the original wording around the cursor the search
    // returned; a new Provider carries that cursor, which the test learned
    // from the recorded answer.
    let (base, provider_task_read, _gates, recorded_read) = gated_provider(vec![
        tool("read_history", json!({"around_seq": seq, "limit": 3})),
        text("The review is at the harbor office."),
    ])
    .await;
    let added = command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 128_000, 8_192),
    )
    .await;
    let model: Id = serde_json::from_value(added["models"][0]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), bot_model_update(bot, model)).await;
    let result = send(&mut socket, chat, "read the original note back").await;
    assert_eq!(result["status"], "succeeded", "{result}");
    let requests = recorded_read.lock().unwrap().clone();
    let answer = &history_answers(&requests)[0];
    assert_eq!(answer["scope"], "chat");
    assert_eq!(answer["truncated"], false);
    let texts: Vec<&str> = answer["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["text"].as_str())
        .collect();
    assert!(
        texts.iter().any(|text| text.contains(detail)),
        "the window read the original wording: {texts:?}"
    );

    provider_task.abort();
    provider_task_read.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_replays_a_recorded_history_answer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        text("seeded"),
        tool("search_history", json!({"query": "alpha"})),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    send(&mut socket, chat, "alpha seed").await;

    // The Space stops after the answer committed but before the step was
    // recorded: the restart must replay the answer it recorded.
    let pause = neha_space::test_support::commands::pause_after_memory_write_for_test(bot);
    let queued = submit(&mut socket, chat, "find alpha", None).await;
    pause.reached().await;
    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    pause.release();

    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    let run = run_of(&queued);
    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded", "{shown}");

    let mut reader = open_socket_with(&restarted, &token, &[]).await;
    let (_cursor, events) = snapshot_events(&mut reader).await;
    let answered: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == neha::record::EventKind::MemoryAnswered)
        .collect();
    assert_eq!(answered.len(), 1, "the restart records no second answer");
    let answer = answered[0].data["answer"].as_str().unwrap();
    assert!(
        answer.starts_with("{\"scope\"") && answer.contains("alpha seed"),
        "the recorded answer is the search result: {answer}"
    );

    // The resumed step read the recorded answer from the record.
    let restarted_model = recorded
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("the restarted run asked the Model");
    let texts = tool_texts(&restarted_model);
    assert!(
        texts.iter().any(|text| text == answer),
        "the resumed step read the recorded answer: {texts:?}"
    );

    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pruned_tool_result_is_read_back_by_its_call() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let filler = "head -c 4000 /dev/zero | tr '\\0' 'a'";
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        scripted_tool_with_usage("shell", json!({"command": filler}), 6_000, 10),
        scripted_tool_with_usage("shell", json!({"command": filler}), 6_000, 10),
        scripted_tool_with_usage("shell", json!({"command": filler}), 6_000, 10),
        scripted_tool_with_usage("shell", json!({"command": "printf '你好世界'"}), 6_000, 10),
        tool("read_history", json!({"call_id": "call-0"})),
        tool("read_history", json!({"call_id": "call-3"})),
        tool(
            "read_history",
            json!({"call_id": "call-3", "offset": 20, "limit": 4}),
        ),
        text("done"),
    ])
    .await;
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 4_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let result = send(&mut socket, chat, "run the four commands").await;
    assert_eq!(result["status"], "succeeded", "{result}");

    let requests = recorded.lock().unwrap().clone();
    // The projection removed the oldest result and told the Model how to read
    // it again.
    let placeholder = requests
        .iter()
        .flat_map(tool_texts)
        .find(|text| text.starts_with("[tool result removed from context"))
        .expect("an old tool result was pruned");
    assert!(
        placeholder.contains("call-0") && placeholder.contains("read_history(call_id=\"call-0\")"),
        "{placeholder}"
    );

    // The last request carries every answer of the run, in call order.
    let answers = history_answers(&requests[requests.len() - 1..]);
    assert_eq!(answers.len(), 3, "{answers:?}");
    // The recorded result reads back in full.
    let full = &answers[0];
    assert_eq!(full["call_id"], "call-0");
    assert_eq!(full["truncated"], false);
    assert_eq!(full["offset"], 0);
    let full_text = full["text"].as_str().unwrap();
    assert!(full_text.matches('a').count() >= 4_000, "{full_text:?}");

    // A byte slice stays on character boundaries.
    let whole_text = answers[1]["text"].as_str().unwrap().to_owned();
    assert!(whole_text.contains("你好世界"), "{whole_text:?}");
    let slice = &answers[2];
    let start = usize::try_from(slice["offset"].as_u64().unwrap()).unwrap();
    let text = slice["text"].as_str().unwrap();
    assert!(start >= 20, "the offset rounds up to a boundary: {slice}");
    assert_eq!(
        &whole_text.as_bytes()[start..start + text.len()],
        text.as_bytes(),
        "the slice is the same bytes the full read returned"
    );

    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_reads_history_but_cannot_write_memory() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![
        text("other chat noted"),
        text("harbor noted"),
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find the harbor plan"}),
        ),
        text("the parent acknowledged"),
        tools(&[
            ("search_history", json!({"query": "harbor plan"})),
            ("search_history", json!({"query": "secret other chat"})),
            ("read_history", json!({"limit": 10})),
            (
                "remember",
                json!({"kind": "note", "text": "the child wrote"}),
            ),
        ]),
        text("the child found 42"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (_other_bot, other_chat, _other_computer) = create_bot(&mut socket).await;
    send(&mut socket, other_chat, "secret other chat phrase").await;

    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    send(&mut socket, chat, "the harbor plan is approved").await;

    let sent = submit(&mut socket, chat, "Research the harbor plan.", None).await;
    let parent = run_of(&sent);
    let child = wait_for_child(&running, chat).await;
    wait_status(&mut socket, child, "succeeded").await;
    wait_status(&mut socket, parent, "succeeded").await;

    let mut reader = open_socket_with(&running, &token, &[]).await;
    let (_cursor, events) = snapshot_events(&mut reader).await;
    let answered: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == neha::record::EventKind::MemoryAnswered)
        .filter(|event| {
            serde_json::from_value::<Id>(event.data["run"].clone()).is_ok_and(|run| run == child)
        })
        .collect();
    assert_eq!(
        answered.len(),
        4,
        "the child recorded all four memory answers: {events:?}"
    );
    let search = answered[0].data["answer"].as_str().unwrap();
    assert!(search.contains("harbor plan"), "{search}");
    let foreign: Value = serde_json::from_str(answered[1].data["answer"].as_str().unwrap())
        .expect("a foreign search answers JSON");
    assert!(
        foreign["matches"].as_array().unwrap().is_empty(),
        "a Subagent never reads another Chat: {foreign}"
    );
    let window: Value = serde_json::from_str(answered[2].data["answer"].as_str().unwrap())
        .expect("a window read answers JSON");
    assert_eq!(window["scope"], "chat");
    assert!(
        window["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["text"]
                .as_str()
                .is_some_and(|text| text.contains("the harbor plan is approved"))),
        "the Subagent reads its parent Chat window: {window}"
    );
    let refusal = answered[3].data["answer"].as_str().unwrap();
    assert!(
        refusal.contains("not offered"),
        "a Subagent cannot write memory: {refusal}"
    );

    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_search_finds_the_bots_own_pages_and_files_without_an_approval() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        tool("library_search", json!({"query": "q3"})),
        tool("library_search", json!({"kind": "file"})),
        text("The report is in the Library."),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let acting = {
        let state = running.test_fields().state.read().unwrap();
        state.bots[&bot].owner
    };
    // The Bot delivered a Page and a File to its Chat through its own run
    // token, as a real Run does.
    let run = running.queue_run_for_test(bot, chat, acting);
    let bot_token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });
    let client = crate::server::http_client().clone();
    let saved: Value = client
        .post(format!("{}/api/bot/pages", running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", "Q3 report".to_owned()),
        ])
        .bearer_auth(&bot_token)
        .body("<h1>Q3</h1>")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page: Id = serde_json::from_value(saved["page"].clone()).unwrap();
    let uploaded: Value = client
        .post(format!("{}/api/bot/files", running.url()))
        .query(&[("name", "notes.md"), ("media_type", "text/markdown")])
        .bearer_auth(&bot_token)
        .body("notes")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();

    let sent = send(&mut socket, chat, "find the report").await;
    assert_eq!(sent["status"], "succeeded", "{sent}");
    let run: Id = serde_json::from_value(sent["run"].clone()).unwrap();
    let requests = recorded.lock().unwrap().clone();
    let names = |request: &Value| -> Vec<String> {
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(
        names(&requests[0]).contains(&"library_search".to_owned()),
        "the tool is offered: {:?}",
        names(&requests[0])
    );
    let answers: Vec<Value> = tool_texts(requests.last().unwrap())
        .iter()
        .map(|text| serde_json::from_str(text).expect("a library answer is a JSON array"))
        .collect();
    assert_eq!(answers.len(), 2, "both calls were answered: {answers:?}");

    // A query matches the Page title and names the Chat it lives in.
    let found = answers[0].as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["id"], json!(page));
    assert_eq!(found[0]["kind"], "page");
    assert_eq!(found[0]["title"], "Q3 report");
    assert_eq!(found[0]["version"], 1);
    assert_eq!(found[0]["chat_id"], json!(chat));
    assert_eq!(found[0]["media_type"], "text/html");

    // A kind filter lists the File the Bot delivered.
    let files = answers[1].as_array().unwrap();
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(files[0]["id"], json!(file));
    assert_eq!(files[0]["kind"], "file");
    assert_eq!(files[0]["title"], "notes.md");
    assert!(files[0].get("version").is_none(), "{files:?}");

    // The tool asks nothing and records no Action.
    let asked = command(
        &mut socket,
        Id::new(),
        CommandCall::ApprovalList { chat: Some(chat) },
    )
    .await;
    assert!(asked.as_array().unwrap().is_empty(), "{asked}");
    let shown = show_run(&mut socket, run).await;
    assert!(
        shown["actions"].as_array().unwrap().is_empty(),
        "library_search records no action: {shown}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
