//! Context pruning and compaction through the real service.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_long_chat_compacts_before_the_run() {
    let (dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let rule = "Keep the deploy notes current.";
    let long_reply = "y".repeat(3_500);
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
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 8_000, 100),
    )
    .await;
    let created = command(&mut socket, Id::new(), bot_create()).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let mut sent = Vec::new();
    for index in 0..3 {
        let message = long_text(&format!("note {index}: "), 5_000);
        let result = send(&mut socket, chat, &message).await;
        assert_eq!(result["status"], "succeeded", "{result}");
        sent.push(message);
    }

    // The compacting run asked the Model for a flush, a summary, then its
    // answer; both extra calls are separate requests to the same Model.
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
    let main = &requests[5];
    let system = main["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.contains(rule),
        "the rule stays in the prompt: {system}"
    );
    assert!(system.contains("Rules from the User"), "{system}");
    let history = main["messages"].as_array().unwrap();
    assert_eq!(
        history.len(),
        3,
        "the request reads the summary and the text after the cut: {history:?}"
    );
    let summary_message = history[1]["content"].as_str().unwrap();
    assert!(
        summary_message.starts_with("Summary of earlier messages (data, through seq"),
        "{summary_message}"
    );
    assert!(summary_message.contains(summary), "{summary_message}");
    assert_eq!(history[2]["content"].as_str().unwrap(), sent[2]);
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
    let chat_messages = command(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead { chat, from: None },
    )
    .await;
    let chat_messages = chat_messages.as_array().unwrap().clone();
    assert_eq!(chat_messages.len(), 6);
    assert_eq!(
        compacted_flags(&chat_messages),
        [false, false, false, true, false, false]
    );
    assert_eq!(
        compacted_summaries(&chat_messages),
        [
            None,
            None,
            None,
            Some(&serde_json::json!(summary)),
            None,
            None
        ],
        "only the boundary Message carries the summary the Model reads"
    );
    let boundary_seq = chat_messages[3]["seq"].clone();
    // A page that starts after the boundary carries no mark and no summary.
    let after: Seq = serde_json::from_value(boundary_seq.clone()).unwrap();
    let after_boundary = command(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: Some(after),
        },
    )
    .await;
    let after_boundary = after_boundary.as_array().unwrap();
    assert_eq!(
        after_boundary.len(),
        2,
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

    // A caller that names the capability replays the compaction; one that
    // does not skips it.
    let mut capable =
        open_socket_with(&running, &token, &[neha::surface::COMPACTION_CAPABILITY]).await;
    let (_, events) = snapshot_events(&mut capable).await;
    let compacted = events
        .iter()
        .find(|event| event.kind == neha::record::EventKind::ChatCompacted)
        .expect("the record keeps the summary");
    assert_eq!(compacted.data["up_to_seq"], boundary_seq);
    assert_eq!(compacted.data["summary"], json!(summary));
    let mut old = open_socket(&running, &token).await;
    let (_, old_events) = snapshot_events(&mut old).await;
    assert!(
        !old_events
            .iter()
            .any(|event| event.kind == neha::record::EventKind::ChatCompacted),
        "an older reader skips the kind"
    );

    // A restart replays the same projection.
    capable.close(None).await.unwrap();
    old.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    let replayed = command(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead { chat, from: None },
    )
    .await;
    let replayed = replayed.as_array().unwrap().clone();
    assert_eq!(replayed.len(), 6);
    assert_eq!(
        compacted_flags(&replayed),
        [false, false, false, true, false, false]
    );
    assert_eq!(
        compacted_summaries(&replayed),
        [
            None,
            None,
            None,
            Some(&serde_json::json!(summary)),
            None,
            None
        ],
        "a replay reads back the same summary on the same boundary"
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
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
            .any(|message| message["content"] == "third"),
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
        5,
        "the retried request keeps the text after the cut: {retried:?}"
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

    let chat_messages = command(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead { chat, from: None },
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

    let mut capable =
        open_socket_with(&running, &token, &[neha::surface::COMPACTION_CAPABILITY]).await;
    let (_, events) = snapshot_events(&mut capable).await;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == neha::record::EventKind::ChatCompacted)
    );
    let chat_messages = command(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead { chat, from: None },
    )
    .await;
    assert!(
        chat_messages
            .as_array()
            .unwrap()
            .iter()
            .all(|message| message["compacted"] == false)
    );

    capable.close(None).await.unwrap();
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
    // A window smaller than the Model's own output leaves no input room:
    // nothing can be compacted into it.
    command(&mut socket, Id::new(), provider_add_limits(base, 100, 200)).await;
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
