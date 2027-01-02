//! Context pruning and compaction through the real service.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_long_chat_compacts_before_the_run() {
    let (dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let rule = "Keep the deploy notes current.";
    let long_reply = "y".repeat(2_600);
    let summary = "Earlier the owner asked to keep the deploy notes current.";
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        tool(
            "remember",
            json!({"kind": "rule", "scope": "owner", "text": rule}),
        ),
        text(&long_reply),
        text(&long_reply),
        text("[{\"text\": \"the deploy notes live in eng/deploy.md\"}]"),
        text(summary),
        text("done after compaction"),
    ])
    .await;
    // The pressure threshold includes the current tool schemas; adjust the
    // window when the advertised schemas grow so the third run is still the
    // first to cross it (68,000 tokens with a 100-token output prunes at
    // 54,400), while the two seed turns stay below the 42,432-token soft line
    // so the background pre-compaction does not run before the third turn.
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 68_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let mut sent = Vec::new();
    for index in 0..3 {
        let message = long_text(&format!("note {index}: "), 60_000);
        let result = send(&mut socket, chat, &message).await;
        assert_eq!(result["status"], "succeeded", "{result}");
        sent.push(message);
    }

    // The compacting run asked the Model for a flush, a summary, then its
    // answer; both extra calls are separate requests to the same Model. The
    // seed text sits just over the prompt budget so the third run compacts;
    // every added prompt and tool schema shifts that budget, so the sizes
    // here are chosen to cross it on the third run only.
    let requests = recorded.lock().unwrap().clone();
    assert_eq!(requests.len(), 6, "two seed runs and the compacted run");
    // A private request never asks for more than the Model declared it can
    // give: this Model's maximum output is 100 tokens.
    for request in &requests {
        assert!(
            request["max_tokens"].as_u64().unwrap() <= 100,
            "a private request caps its output at the Model's: {request}"
        );
    }
    assert_eq!(
        requests[3]["max_tokens"],
        json!(100),
        "the flush turn's cap"
    );
    assert_eq!(requests[4]["max_tokens"], json!(100), "the summary's cap");
    let summary_request = &requests[4];
    let summary_messages = summary_request["messages"].as_array().unwrap();
    assert_eq!(summary_messages[0]["role"], "system");
    // The rule was written during turn 0 (after turn 0's trigger seq), so it
    // rides turn 1's Chat history instead of mutating the frozen system prompt;
    // the summary reuses that exact frozen system prompt for KV-cache parity,
    // and compaction then promotes the rule into `requests[5]`'s system prompt.
    assert_eq!(
        summary_messages[0]["content"], requests[0]["messages"][0]["content"],
        "the summary reuses the Run's frozen system prompt: {summary_request}"
    );
    assert_eq!(
        requests[2]["messages"][0]["content"], requests[0]["messages"][0]["content"],
        "turn 1 keeps the same frozen system prompt after turn 0 wrote a rule"
    );
    assert!(
        requests[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
            .any(|message| message["content"]
                .as_str()
                .unwrap_or_default()
                .contains(rule)),
        "turn 1 receives the window-delta rule inside Chat history: {}",
        requests[2]
    );
    let summary_user = summary_messages[1]["content"].as_str().unwrap();
    assert!(
        summary_user.starts_with(&format!("{}\n\n[", sent[0])),
        "the summary replays the Messages before the cut as the Run's prefix: {summary_user}"
    );
    assert_eq!(summary_messages[2]["role"], "assistant");
    assert_eq!(summary_messages[2]["content"], long_reply);
    let summary_instruction = summary_messages.last().unwrap();
    assert_eq!(summary_instruction["role"], "user");
    assert!(
        summary_instruction["content"]
            .as_str()
            .unwrap()
            .contains("Output only the summary; do not call any tool."),
        "the summary instruction is the final User turn: {summary_request}"
    );
    assert_eq!(
        summary_request["tool_choice"], "none",
        "the summary keeps the tools off so it cannot call one: {summary_request}"
    );
    assert_eq!(
        summary_request["tools"], requests[5]["tools"],
        "the summary reuses the Run's offered tool table: {summary_request}"
    );
    let main = &requests[5];
    let system = main["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.contains(rule),
        "the rule stays in the prompt: {system}"
    );
    assert!(system.contains("Rules from the User"), "{system}");
    let history = main["messages"].as_array().unwrap();
    // How many turns fit before the cut depends on the prompt budget, which
    // every tool schema shifts. Assert the structure the compaction promises
    // instead of a fixed count: the prompt opens with the system message, ends
    // with the new Message, and everything between is a summary of the cut or
    // a Message sent after it. The oldest note is behind the cut.
    assert!(
        history.len() >= 2,
        "the request reads the text after the cut: {history:?}"
    );
    assert_eq!(history[0]["role"], "system");
    let last_text = history.last().unwrap()["content"].as_str().unwrap();
    assert!(
        last_text.starts_with(&format!("{}\n\n[", sent[2])),
        "last message carries the new Message: {last_text}"
    );
    let mut summaries = Vec::new();
    let mut after_cut = Vec::new();
    for message in &history[1..history.len() - 1] {
        let text = message["content"].as_str().unwrap_or_default();
        if text.starts_with("Summary of earlier messages (data, through seq") {
            summaries.push(text.to_owned());
        } else {
            after_cut.push(text.to_owned());
        }
    }
    assert!(
        !summaries.is_empty(),
        "the request reads a summary of the cut: {history:?}"
    );
    assert!(
        summaries
            .iter()
            .any(|text| text.contains(summary) || text.contains("deploy notes live")),
        "a summary carries what the earlier turns said: {summaries:?}"
    );
    // Messages left after the cut are the recent User turns or a Model reply
    // the shifted script produced; never the oldest note.
    for text in &after_cut {
        assert!(
            sent.iter()
                .any(|sent| text == sent || text.starts_with(&format!("{sent}\n\n[")))
                || text == summary
                || text.as_str() == long_reply.as_str()
                || text == "done",
            "a Message after the cut is recent conversation: {text:?}"
        );
    }
    assert!(
        !main["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["content"]
                .as_str()
                .unwrap_or_default()
                .contains("note 0:")),
        "the compacted text is not sent again"
    );

    // The Chat keeps every Message; only the boundary is marked, and the
    // flush note is a record entry rather than a Message.
    let chat_messages = read_messages(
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
    let chat_messages = chat_messages.as_array().unwrap().clone();
    assert_eq!(chat_messages.len(), 6);
    // The cut lands where the prompt budget puts it, which every tool schema
    // shifts; assert that the Chat marks one boundary and keeps every Message.
    let flags = compacted_flags(&chat_messages);
    let boundaries: Vec<usize> = flags
        .iter()
        .enumerate()
        .filter(|(_, compacted)| **compacted)
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        boundaries.len(),
        1,
        "the compaction marks exactly one boundary: {flags:?}"
    );
    let boundary = boundaries[0];
    let summaries = compacted_summaries(&chat_messages);
    let summary_at_boundary = summaries[boundary]
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    assert!(
        summary_at_boundary == summary || summary_at_boundary.contains("deploy notes live"),
        "the boundary Message carries the summary the Model reads: {summary_at_boundary:?}"
    );
    for (index, summary) in summaries.iter().enumerate() {
        if index != boundary {
            assert!(
                summary.is_none(),
                "only the boundary Message carries a summary: {index}"
            );
        }
    }
    let boundary_seq = chat_messages[boundary]["seq"].clone();
    // A page that starts after the boundary carries no mark and no summary.
    let after: Seq = serde_json::from_value(boundary_seq.clone()).unwrap();
    let after_boundary = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: Some(after),
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let after_boundary = after_boundary.as_array().unwrap();
    assert_eq!(
        after_boundary.len(),
        chat_messages.len() - 1 - boundary,
        "the page starts after the boundary"
    );
    for message in after_boundary {
        assert_eq!(message["compacted"], serde_json::json!(false), "{message}");
        assert!(
            message.get("compacted_summary").is_none(),
            "a page without the boundary Message carries no summary: {message}"
        );
    }
    let listed = command(&mut socket, Id::new(), CommandCall::MemoryList { bot }).await;
    assert!(
        listed["entries"].as_array().unwrap().iter().any(|entry| {
            entry["kind"] == "note" && entry["text"] == "the deploy notes live in eng/deploy.md"
        }),
        "{listed}"
    );

    // A reader replays the compaction event.
    let mut reader = open_socket(&running, &token).await;
    let (_, events) = snapshot_events(&mut reader).await;
    let compacted = events
        .iter()
        .find(|event| event.kind == neha::record::EventKind::ChatCompacted)
        .expect("the record keeps the summary");
    assert_eq!(compacted.data["up_to_seq"], boundary_seq);
    let kept = compacted.data["summary"].as_str().unwrap_or_default();
    assert!(
        kept == summary || kept.contains("deploy notes live"),
        "the record keeps the summary the cut used: {kept:?}"
    );

    // A restart replays the same projection.
    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    let replayed = read_messages(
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
    let replayed = replayed.as_array().unwrap().clone();
    assert_eq!(replayed.len(), 6);
    assert_eq!(
        compacted_flags(&replayed),
        flags,
        "a replay marks the same boundary"
    );
    let replayed_summaries = compacted_summaries(&replayed);
    for (index, entry) in replayed_summaries.iter().enumerate() {
        if index == boundary {
            assert_eq!(
                entry.and_then(|value| value.as_str()),
                Some(summary),
                "a replay reads back the same summary on the same boundary"
            );
        } else {
            assert!(
                entry.is_none(),
                "only the boundary Message carries a summary after replay: {index}"
            );
        }
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_during_pre_run_compaction_records_no_summary_and_starts_no_step() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let rule = "Keep the deploy notes current.";
    let long_reply = "y".repeat(2_600);
    let summary = "Earlier the owner asked to keep the deploy notes current.";
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        tool(
            "remember",
            json!({"kind": "rule", "scope": "owner", "text": rule}),
        ),
        text(&long_reply),
        text(&long_reply),
        // The third Run compacts before its first step: its flush waits here
        // while the test stops the Run.
        hold("[]"),
        text(summary),
        text("must not be sent after the stop"),
    ])
    .await;
    // 68,000 tokens with a 100-token output prunes at 54,400 and has a
    // 42,432-token soft line: both seed turns stay below the soft line, so the
    // third Run is the one that compacts before its first step.
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 68_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let _bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    for index in 0..2 {
        let message = long_text(&format!("note {index}: "), 60_000);
        let result = send(&mut socket, chat, &message).await;
        assert_eq!(result["status"], "succeeded", "{result}");
    }
    let third = run_of(&submit(&mut socket, chat, &long_text("note 2: ", 60_000), None).await);
    wait_for_requests(&recorded, 4).await;
    wait_status(&mut socket, third, "running").await;
    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run: third }).await;
    assert_eq!(stopped["status"], "cancelled");

    // Let the held flush finish; the stopped Run must neither record its
    // summary nor start a step.
    gates[0].open();
    wait_status(&mut socket, third, "cancelled").await;
    let requests = recorded.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        4,
        "the stopped pre-run compaction sends no summary or step request"
    );
    assert_eq!(
        requests[3]["tool_choice"], "none",
        "the held request is the pre-run flush"
    );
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
    let messages = messages.as_array().unwrap();
    assert!(
        messages
            .iter()
            .all(|message| !message["compacted"].as_bool().unwrap_or(false)),
        "a stopped pre-run compaction marks no boundary: {messages:?}"
    );
    assert!(
        !chat_texts(&mut socket, chat)
            .await
            .iter()
            .any(|text| text == summary),
        "the stopped summary never reaches the Chat"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_says_the_input_is_too_long_compacts_and_retries() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let summary = "Earlier the owner sent two short notes.";
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        text("first done"),
        text("second done"),
        ScriptedReply::TooLarge,
        text("[{\"text\": \"the owner sent two notes\"}]"),
        text(summary),
        text("done after the retry"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    // The conversation is long enough that its summary stays strictly
    // shorter than the history it replaces, even though the silent turn adds
    // a note to the next system prompt.
    let mut history = 0;
    for prefix in ["first ", "second "] {
        let message = format!("{prefix}{}", "x".repeat(500));
        let result = send(&mut socket, chat, &message).await;
        assert_eq!(result["status"], "succeeded", "{result}");
        history += 1;
    }
    assert_eq!(history, 2);

    let third = send(&mut socket, chat, "third").await;
    assert_eq!(third["status"], "succeeded", "{third}");
    assert_eq!(third["text"], "done after the retry");
    let requests = recorded.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        6,
        "the refused request, the flush, the summary, and the retried request"
    );
    assert!(
        requests[2]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                message["content"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("third\n\n[") && text.ends_with(']'))
            }),
        "the first request held the whole Chat"
    );
    for request in &requests {
        assert!(
            request["max_tokens"].as_u64().unwrap() <= 8_192,
            "a private request caps its output at the Model's: {request}"
        );
    }
    assert_eq!(requests[3]["max_tokens"], json!(4096));
    assert_eq!(requests[4]["max_tokens"], json!(8192));
    let retried = requests[5]["messages"].as_array().unwrap();
    assert_eq!(
        retried.len(),
        3,
        "overflow recovery retains no tail, so the retried request keeps only the newest Message: {retried:?}"
    );
    assert!(
        retried[1]["content"]
            .as_str()
            .unwrap()
            .starts_with("Summary of earlier messages (data, through seq"),
        "{retried:?}"
    );
    // The silent turn wrote a note, so the retried request reads the prompt
    // rebuilt from the record.
    let system = requests[5]["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.contains("the owner sent two notes"),
        "the new note reaches the next request's prompt: {system}"
    );

    let chat_messages = read_messages(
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
    let chat_messages = chat_messages.as_array().unwrap().clone();
    assert_eq!(chat_messages.len(), 6, "every Message stays in the Chat");
    assert_eq!(
        compacted_flags(&chat_messages)
            .iter()
            .filter(|compacted| **compacted)
            .count(),
        1,
        "the span ends at one Message"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_with_no_span_to_compact_sends_only_the_run() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) = gated_provider(vec![text("hello")]).await;
    // A window this small makes every projection exceed the threshold; the
    // conversation still has no span to summarize.
    command(&mut socket, Id::new(), provider_add_limits(base, 100, 90)).await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let result = send(&mut socket, chat, "hi").await;
    assert_eq!(result["status"], "succeeded", "{result}");
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "a Chat with no span sends no flush and no summary request"
    );

    let mut reader = open_socket_with(&running, &token, &[]).await;
    let (_, events) = snapshot_events(&mut reader).await;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == neha::record::EventKind::ChatCompacted)
    );
    let chat_messages = read_messages(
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
    assert!(
        chat_messages
            .as_array()
            .unwrap()
            .iter()
            .all(|message| message["compacted"] == false)
    );

    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_chat_below_the_retained_tail_is_not_compacted() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![text("hello"), text("again")]).await;
    // The 1,000-token window prunes at 775 tokens. The system prompt alone
    // crosses that threshold, but the short Chat stays below the 144-token
    // retained tail, so the Chat history is kept whole.
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 1_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let first = send(&mut socket, chat, "hi").await;
    assert_eq!(first["status"], "succeeded", "{first}");
    let second = send(&mut socket, chat, "again").await;
    assert_eq!(second["status"], "succeeded", "{second}");

    assert_eq!(
        recorded.lock().unwrap().len(),
        2,
        "a short Chat below the retained tail sends no flush and no summary request"
    );
    let mut reader = open_socket_with(&running, &token, &[]).await;
    let (_, events) = snapshot_events(&mut reader).await;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == neha::record::EventKind::ChatCompacted),
        "a short Chat is not compacted"
    );
    let chat_messages = read_messages(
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
    assert!(
        chat_messages
            .as_array()
            .unwrap()
            .iter()
            .all(|message| message["compacted"] == false)
    );

    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unrelated_provider_error_does_not_compact() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        // A rejected parameter that mentions the context is not an over-long
        // input: it must not compact the conversation.
        ScriptedReply::BadRequest(
            "{\"error\":{\"message\":\"unsupported context parameter\",\
             \"code\":\"unsupported_parameter\"}}"
                .to_owned(),
        ),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let queued = submit(&mut socket, chat, "hello", None).await;
    let run = run_of(&queued);
    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "failed", "{shown}");
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "the rejected request is neither compacted nor retried"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_window_that_cannot_hold_its_output_never_compacts() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) = gated_provider(vec![text("hello")]).await;
    // A one-token window cannot hold input and output: nothing can be
    // compacted into it.
    command(&mut socket, Id::new(), provider_add_limits(base, 1, 2)).await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let result = send(&mut socket, chat, "hi").await;
    assert_eq!(result["status"], "succeeded", "{result}");
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "a window with no input room compacts nothing and retries nothing"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_stream_error_that_names_too_long_compacts_and_retries() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let summary = "Earlier the owner sent two short notes.";
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        text("first done"),
        text("second done"),
        // The error arrives as a plain data frame, not a named event.
        ScriptedReply::StreamError {
            code: "context_length_exceeded".to_owned(),
            message: "prompt is too long".to_owned(),
        },
        text("[{\"text\": \"the owner sent two notes\"}]"),
        text(summary),
        text("done after the retry"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let mut history = 0;
    for prefix in ["first ", "second "] {
        let message = format!("{prefix}{}", "x".repeat(500));
        let result = send(&mut socket, chat, &message).await;
        assert_eq!(result["status"], "succeeded", "{result}");
        history += 1;
    }
    assert_eq!(history, 2);

    let third = send(&mut socket, chat, "third").await;
    assert_eq!(third["status"], "succeeded", "{third}");
    assert_eq!(third["text"], "done after the retry");
    let requests = recorded.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        6,
        "the stream error, the flush, the summary, and the retried request"
    );
    let retried = requests[5]["messages"].as_array().unwrap();
    assert!(
        retried[1]["content"]
            .as_str()
            .unwrap()
            .starts_with("Summary of earlier messages (data, through seq"),
        "{retried:?}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_stream_error_that_is_not_too_long_ends_the_run_without_a_retry() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![ScriptedReply::StreamError {
            code: "invalid_request_error".to_owned(),
            message: "the request is malformed".to_owned(),
        }])
        .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "hello").await;
    assert_eq!(result["status"], "failed", "{result}");
    assert!(
        result["text"].as_str().unwrap().contains("malformed"),
        "the run reports the Provider's own error: {result}"
    );
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "a Provider error is returned without a retry or a compaction"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proactive_compaction_followed_by_context_too_large_still_recovers() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let long_reply = "y".repeat(2_600);
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        // Seed turns 0 and 1.
        text(&long_reply),
        text(&long_reply),
        // Turn 2 crosses the proactive threshold before the Run starts:
        // flush + summary succeed, leaving a retained tail of Chat Messages.
        text("[]"),
        text("First proactive summary."),
        // The main step after proactive compaction hits ContextTooLarge; the
        // overflow slot must not be blocked by `bot_replied_since` against
        // the just-written compaction whose seq sits past `cutoff`.
        ScriptedReply::TooLarge,
        text("[]"),
        text("Second overflow summary."),
        text("recovered after proactive and overflow"),
    ])
    .await;
    // A 40,000-token window prunes at 32,000 and has a 24,960-token soft line:
    // the second seed's post-run history crosses the soft line, so its
    // proactive compaction runs in the background and commits before the third
    // turn starts.
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 40_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let mut events = socket.subscribe_events();
    for index in 0..2 {
        let message = long_text(&format!("seed {index}: "), 40_000);
        let result = send(&mut socket, chat, &message).await;
        assert_eq!(result["status"], "succeeded", "{result}");
    }
    wait_for_test_signal(
        &mut events,
        wait_deadline(),
        |event: &std::sync::Arc<neha::record::Event>| {
            event.kind == neha::record::EventKind::ChatCompacted
        },
        "the background proactive compaction commits after the second seed",
    )
    .await;
    let third = send(&mut socket, chat, &long_text("final: ", 40_000)).await;
    assert_eq!(third["status"], "succeeded", "{third}");
    assert_eq!(third["text"], "recovered after proactive and overflow");

    let requests = recorded.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        8,
        "2 seeds + proactive (flush+summary) + refused + overflow (flush+summary) + retried"
    );
    assert_eq!(
        requests[2]["messages"][0]["content"], requests[1]["messages"][0]["content"],
        "the background silent note flush keeps the evicted Run's system prompt"
    );
    let retried = requests[7]["messages"].as_array().unwrap();
    assert_eq!(
        retried.len(),
        3,
        "overflow recovery trims the remaining tail down to summary + current turn: {retried:?}"
    );
    assert!(
        retried[1]["content"]
            .as_str()
            .unwrap()
            .contains("Second overflow summary."),
        "the retried request carries the overflow summary: {retried:?}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_background_compaction_summarizes_the_prior_tool_trace_it_covers() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let second_reply = "y".repeat(2_600);
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        // Run 1: two Computer actions, then a short reply.
        tool(
            "write_file",
            json!({"path": "trace.txt", "content": "trace-payload"}),
        ),
        tool("read_file", json!({"path": "trace.txt"})),
        text(&"first answer ".repeat(20)),
        // Run 2: a long message and reply push the post-run history over the
        // soft line, so the background compaction covers Run 1's reply and
        // must carry Run 1's tool work into the summary.
        text(&second_reply),
        // Background compaction after Run 2 skips the silent note flush
        // because the replayed trace taints the Run, and sends the summary.
        text("Background summary."),
    ])
    .await;
    // A 20,000-token window prunes at 16,000 and has a 12,480-token soft line:
    // Run 2's pre-run history stays below the pressure threshold, but its
    // post-run history crosses the soft line, so only the background
    // compaction covers Run 1's reply and trace.
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 20_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let _bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let mut events = socket.subscribe_events();
    let first = send(&mut socket, chat, "write and read trace.txt").await;
    assert_eq!(first["status"], "succeeded", "{first}");
    let second = send(&mut socket, chat, &long_text("second: ", 15_000)).await;
    assert_eq!(second["status"], "succeeded", "{second}");

    wait_for_test_signal(
        &mut events,
        wait_deadline(),
        |event: &std::sync::Arc<neha::record::Event>| {
            event.kind == neha::record::EventKind::ChatCompacted
        },
        "the background compaction commits after the second Run",
    )
    .await;

    let requests = recorded.lock().unwrap().clone();
    assert!(
        requests.iter().all(|request| {
            !request["messages"].as_array().is_some_and(|messages| {
                messages.iter().any(|message| {
                    message["content"]
                        .as_str()
                        .is_some_and(|content| content.contains("Write down the important facts"))
                })
            })
        }),
        "the inherited taint from the replayed trace skips the silent note flush"
    );
    let summary = requests
        .iter()
        .find(|request| {
            request["messages"].as_array().is_some_and(|messages| {
                messages.last().is_some_and(|message| {
                    message["content"]
                        .as_str()
                        .is_some_and(|content| content.contains("Output only the summary"))
                })
            })
        })
        .expect("the background compaction sends a summary request");
    let messages = summary["messages"].as_array().unwrap();
    let second_run = requests
        .iter()
        .find(|request| {
            request["messages"]
                .as_array()
                .and_then(|messages| messages.last())
                .and_then(|message| message["content"].as_str())
                .is_some_and(|content| content.contains("second:"))
        })
        .expect("the second Run's request");
    assert_eq!(
        summary["messages"][0]["content"], second_run["messages"][0]["content"],
        "the background summary keeps the evicted Run's computer and plan prompt sections"
    );
    assert!(
        messages.iter().any(|message| {
            message["tool_calls"].as_array().is_some_and(|calls| {
                calls
                    .iter()
                    .any(|call| call["function"]["name"] == json!("write_file"))
            })
        }),
        "the background summary includes the prior tool call"
    );
    assert!(
        messages.iter().any(|message| {
            message["content"]
                .as_str()
                .is_some_and(|content| content.contains("trace-payload"))
        }),
        "the background summary includes the prior tool result"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_background_compaction_annotates_a_stopped_runs_message() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let second_reply = "y".repeat(2_600);
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        // Run 1 records one tool action, then waits for its next Model reply
        // until the User stops it.
        tool("read_file", json!({"path": "trace.txt"})),
        hold("the stopped answer"),
        // Run 2 pushes the post-run history over the soft line and triggers
        // the background compaction that covers Run 1.
        text(&second_reply),
        text("Background summary."),
    ])
    .await;
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 20_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let _bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let first_message = long_text("read trace.txt ", 2_000);
    let first_run = run_of(&submit(&mut socket, chat, &first_message, None).await);
    wait_for_requests(&recorded, 2).await;
    wait_status(&mut socket, first_run, "running").await;
    let stopped = command(
        &mut socket,
        Id::new(),
        CommandCall::RunStop { run: first_run },
    )
    .await;
    assert_eq!(stopped["status"], "cancelled");

    let mut events = socket.subscribe_events();
    let second = send(&mut socket, chat, &long_text("second: ", 12_000)).await;
    assert_eq!(second["status"], "succeeded", "{second}");
    wait_for_test_signal(
        &mut events,
        wait_deadline(),
        |event: &std::sync::Arc<neha::record::Event>| {
            event.kind == neha::record::EventKind::ChatCompacted
        },
        "the background compaction commits after the second Run",
    )
    .await;

    let requests = recorded.lock().unwrap().clone();
    let summary = requests
        .iter()
        .find(|request| {
            request["messages"].as_array().is_some_and(|messages| {
                messages.last().is_some_and(|message| {
                    message["content"]
                        .as_str()
                        .is_some_and(|content| content.contains("Output only the summary"))
                })
            })
        })
        .expect("the background compaction sends a summary request");
    let messages = summary["messages"].as_array().unwrap();
    assert!(
        messages.iter().any(|message| {
            message["content"].as_str().is_some_and(|content| {
                content.contains("read trace.txt")
                    && content.contains(neha_bot::run::STOPPED_RUN_MESSAGE_NOTE)
            })
        }),
        "the background summary annotates the stopped User message: {summary}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mid_run_pressure_compaction_followed_by_context_too_large_still_recovers() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let seed_reply = "y".repeat(4_000);
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        // Seed turns 0 and 1 stay well below the 16,000-token pre-run
        // threshold (20,000-token window, 100-token output).
        text(&seed_reply),
        text(&seed_reply),
        // Turn 2 step 1 starts below the pre-run threshold and calls
        // `read_history`, reporting anchored prompt usage near the threshold
        // so step 2 crosses it mid-run (with only 1 tool result, so tool
        // pruning keeps it raw and triggers mid-run `CompactionMode::Pressure`).
        ScriptedReply::ToolWithUsage {
            name: "read_history".to_owned(),
            arguments: json!({}),
            prompt: 15_900,
            completion: 100,
        },
        // Mid-run Pressure compaction: flush + summary.
        text("[]"),
        text("Mid-run pressure summary."),
        // Step 2 after mid-run Pressure hits ContextTooLarge; Overflow must
        // advance past the already-drained history cursors and summarize the
        // remaining Chat tail cleanly.
        ScriptedReply::TooLarge,
        text("[]"),
        text("Mid-run overflow summary."),
        text("recovered after mid-run pressure and overflow"),
    ])
    .await;
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 20_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    for index in 0..2 {
        let message = long_text(&format!("midrun {index}: "), 4_000);
        let result = send(&mut socket, chat, &message).await;
        assert_eq!(result["status"], "succeeded", "{result}");
    }
    let third = send(&mut socket, chat, &long_text("midrun 2: ", 4_000)).await;
    assert_eq!(third["status"], "succeeded", "{third}");
    assert_eq!(
        third["text"],
        "recovered after mid-run pressure and overflow"
    );

    let requests = recorded.lock().unwrap().clone();
    assert_eq!(
        requests.len(),
        9,
        "2 seeds + step1 tool + pressure (flush+summary) + refused + overflow (flush+summary) + retried"
    );
    assert_ne!(
        requests[2]["tool_choice"], "none",
        "turn 2 step 1 ran without pre-run compaction: {}",
        requests[2]
    );
    let after_pressure = requests[5]["messages"].as_array().unwrap();
    assert!(
        after_pressure[1]["content"]
            .as_str()
            .unwrap()
            .contains("Mid-run pressure summary."),
        "step 2 enters after mid-run pressure compaction: {after_pressure:?}"
    );
    assert!(
        after_pressure
            .iter()
            .any(|message| message["role"] == "tool"),
        "step 2 carries the read_history result: {after_pressure:?}"
    );
    let retried = requests[8]["messages"].as_array().unwrap();
    assert!(
        retried[1]["content"]
            .as_str()
            .unwrap()
            .contains("Mid-run overflow summary."),
        "the retried request carries the overflow summary: {retried:?}"
    );
    assert!(
        retried[2]["content"]
            .as_str()
            .unwrap()
            .starts_with("midrun 2: "),
        "overflow recovery keeps the current turn right after the summary: {retried:?}"
    );
    // The overflow cut must keep the in-run assistant tool-call + tool-result
    // turns intact and never slice into them using stale pre-pressure cursors.
    assert_eq!(
        retried[3]["role"], "assistant",
        "the in-run assistant tool call stays paired before its tool result: {retried:?}"
    );
    assert_eq!(
        retried[4]["role"], "tool",
        "the in-run tool result stays intact after mid-run pressure + overflow: {retried:?}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
