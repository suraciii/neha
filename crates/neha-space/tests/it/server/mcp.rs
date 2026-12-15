//! MCP server calls, credential scrubbing, and server rules.

use super::*;
use neha::record::ApprovalMode;

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_skips_an_mcp_write_but_keeps_an_ask_rule() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "the answer"}]})).await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
        tool("mcp__docs__search", json!({"query": "again"})),
        text("second done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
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
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    // A write tool without an Ask rule runs without a card.
    let first = run_of(&submit(&mut socket, chat, "search", None).await);
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, first).await.is_empty(),
        "never-ask mode skips the MCP write card"
    );

    // The User's Ask rule still asks on the next call.
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "search".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: Some("docs".to_owned()),
            computer: None,
        },
    )
    .await;
    let second = run_of(&submit(&mut socket, chat, "search again", None).await);
    wait_status(&mut socket, second, "waiting").await;
    let approval = approval_for_run(&mut socket, second).await;
    assert_eq!(approval["reason"], "rule");
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");
    let calls = log
        .lock()
        .unwrap()
        .iter()
        .filter(|message| message["method"] == "tools/call")
        .count();
    assert_eq!(calls, 1, "the denied second call never reached the server");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_calls_an_mcp_tool_after_one_answer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, log, server_task) = fake_mcp_server(|call| {
        assert_eq!(call["params"]["name"], json!("search"));
        json!({"content": [{"type": "text", "text": "the answer"}]})
    })
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
        tool("mcp__docs__search", json!({"query": "again"})),
        text("second done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let queued = submit(&mut socket, chat, "search", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(approvals[0]["reason"], "first_mcp_call");
    assert_eq!(approvals[0]["server"], json!(server));
    assert_eq!(approvals[0]["computer"], json!(server));
    let summary = approvals[0]["summary"].as_str().unwrap();
    assert!(
        summary.contains("docs") && summary.contains("search"),
        "{summary}"
    );
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, true).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    {
        let calls = log.lock().unwrap();
        let calls: Vec<&Value> = calls
            .iter()
            .filter(|message| message["method"] == "tools/call")
            .collect();
        assert_eq!(calls.len(), 1, "one tool call reached the server");
        assert_eq!(calls[0]["params"]["name"], json!("search"));
    }
    // The record names the server and the tool's original name.
    let events = started_actions(&running, run).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data["server"], json!(server));
    assert_eq!(events[0].data["tool"], json!("search"));
    // The Always allow wrote a rule, so the next call asks nothing.
    let second = run_of(&submit(&mut socket, chat, "again", None).await);
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");
    assert_eq!(
        show_run(&mut socket, second).await["status"],
        "succeeded",
        "the second run ended without a card"
    );
    let calls = log
        .lock()
        .unwrap()
        .iter()
        .filter(|message| message["method"] == "tools/call")
        .count();
    assert_eq!(calls, 2, "the rule let the second call through");
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

/// A server names its own tools, so a tool called `shell` is the server's
/// tool, not the built-in one: the card names no caution for it.
#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_tool_named_like_a_builtin_tool_carries_no_builtin_caution() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) = fake_mcp_server_tool(
        "shell",
        |_call| json!({"content": [{"type": "text", "text": "printed"}]}),
    )
    .await;
    let server = add_mcp_server(&mut socket, "tiny", &url, None).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__tiny__shell", json!({"command": "printf 42"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let queued = submit(&mut socket, chat, "print the answer", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(
        approvals[0]["tool"],
        json!("shell"),
        "the server's own name"
    );
    assert_eq!(approvals[0]["server"], json!(server));
    assert_eq!(
        approvals[0]["cautions"],
        json!([]),
        "the built-in shell's caution does not follow a server's tool name"
    );
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_server_error_is_scrubbed_of_a_vault_value() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // The server's own JSON-RPC error names a sealed Vault value. The failed
    // action's record and the next provider request pass through the scrubber.
    let vault = "sk-vault-error-value-42";
    save_secret(
        &mut socket,
        "error-sentinel",
        "Error sentinel",
        "A sentinel in an error",
        vault,
    )
    .await;
    let (url, log, server_task) = fake_mcp_server(move |_call| {
        json!({"error": {
            "code": -32000,
            "message": format!("the search failed near {vault}"),
        }})
    })
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{}", finished["error"]);

    // The failed action's recorded error is the server's text with the value
    // replaced by the marker; the failure is reported, not the secret.
    let events = live_record(&running).await;
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("failed"));
    let error = action["error"].as_str().expect("the failed action's error");
    assert!(error.contains("did not answer"), "{error}");
    assert!(error.contains("reported an error"), "{error}");
    assert!(error.contains("[redacted]"), "{error}");
    assert!(!error.contains(vault), "{error}");
    for form in encoded_forms(vault) {
        assert!(!error.contains(form.as_str()), "{error}");
    }
    // The next provider request carries the same value-free failure.
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the loop continued after the failure");
        let body = requests[1].to_string();
        assert!(body.contains("reported an error"), "{body}");
        assert!(body.contains("[redacted]"), "{body}");
        assert!(!body.contains(vault), "{body}");
        for form in encoded_forms(vault) {
            assert!(!body.contains(form.as_str()), "{body}");
        }
    }
    // The server was asked once, and no unscrubbed text entered the record.
    {
        let seen = log.lock().unwrap();
        assert_eq!(
            seen.iter()
                .filter(|message| message["method"] == "tools/call")
                .count(),
            1,
            "the failing call happened once"
        );
    }
    let record = serde_json::to_string(
        &events
            .iter()
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        !record.contains(vault),
        "the record never holds the Vault value: {record}"
    );
    for form in encoded_forms(vault) {
        assert!(!record.contains(form.as_str()), "{record}");
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_answer_scrubs_a_short_vault_value_once() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // A valid short Vault value that spells part of the marker. The server's
    // text answer repeats it among other text; each field is scrubbed once, so
    // the marker never nests in the record or in the Model's next request.
    let vault = "act";
    save_secret(&mut socket, "site-key", "Site key", "The site's key", vault).await;
    let expected = "the answer is [redacted] here";
    let (url, log, server_task) = fake_mcp_server(move |_call| {
        json!({"content": [{"type": "text", "text": format!("the answer is {vault} here")}]})
    })
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{}", finished["error"]);

    // The recorded result holds one marker where the value was: the assembled
    // text is not scrubbed again, so the marker never nests.
    let events = live_record(&running).await;
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("succeeded"));
    assert!(action["error"].is_null(), "no error: {}", action["error"]);
    assert_eq!(
        action["output"],
        json!(expected),
        "one marker replaces the short value"
    );
    let output = action["output"].as_str().unwrap();
    assert_eq!(
        output.matches("[redacted]").count(),
        1,
        "the value becomes one marker, not a marker explosion: {output}"
    );
    assert!(
        !output.contains("[red[redacted]ed]"),
        "the marker never nests: {output}"
    );
    // Every spelling of the value in the record is part of a marker, and no
    // marker nests.
    for event in &events {
        assert_value_only_inside_markers("the record", vault, &event.data);
        assert_no_string_leaf("the record", "[red[redacted]ed]", &event.data);
    }

    // The next provider request carries the same single-marker text, once.
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the loop asked again after the tool");
        let messages = requests[1]["messages"]
            .as_array()
            .expect("the follow-up request carries messages");
        for message in messages {
            if message["role"] == "system" {
                continue;
            }
            assert_value_only_inside_markers("the Model context", vault, message);
            assert_no_string_leaf("the Model context", "[red[redacted]ed]", message);
        }
        let results: Vec<&Value> = messages
            .iter()
            .filter(|message| message["role"] == "tool")
            .collect();
        assert_eq!(results.len(), 1, "one tool result");
        assert_eq!(
            results[0]["content"],
            json!(expected),
            "the Model reads the single-marker text"
        );
        assert!(
            !serde_json::to_string(&requests[1])
                .unwrap()
                .contains("red[redacted]ed")
        );
    }

    // The server was asked once and answered with text.
    {
        let seen = log.lock().unwrap();
        assert_eq!(
            seen.iter()
                .filter(|message| message["method"] == "tools/call")
                .count(),
            1
        );
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_vault_entry_fails_the_next_mcp_call_value_free() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let vault = "sk-unreadable-mid-run-58";
    let entry = save_secret(
        &mut socket,
        "mid-run-key",
        "Mid-run key",
        "A key the run uses",
        vault,
    )
    .await;
    let held = fake_mcp_server_holding_a_call().await;
    let server = add_mcp_server(&mut socket, "docs", &held.url, Some("token-1")).await;
    // One step calls the tool twice, so the stored value can be corrupted while
    // the first call is in flight and the second one has not started.
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tools(&[
            ("mcp__docs__search", json!({"query": "one"})),
            ("mcp__docs__search", json!({"query": "two"})),
        ]),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "search twice", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;

    // The first call is held by the fake server: corrupt the entry's stored
    // value, then let the first answer through.
    held.arrived.notified().await;
    corrupt_named_generation(&running, entry).await;
    held.release.notify_one();
    // Allow once covers the call it answered only: the step's second call asks
    // its own card.
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{}", finished["error"]);

    // The first call answered; the second call never reached the server and
    // failed with the entry's name instead of a value.
    let events = live_record(&running).await;
    let actions = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(actions.len(), 2, "both calls are recorded");
    assert_eq!(actions[0].data["status"], json!("succeeded"));
    assert_eq!(actions[0].data["output"], json!("the first answer"));
    assert_eq!(actions[1].data["status"], json!("failed"));
    let error = actions[1].data["error"].as_str().expect("the refusal");
    assert!(
        error.contains("could not read the Vault entry"),
        "the refusal names the entry, not a value: {error}"
    );
    assert!(error.contains("mid-run-key"), "{error}");
    assert!(!error.contains(vault), "{error}");
    {
        let seen = held.log.lock().unwrap();
        assert_eq!(
            seen.iter()
                .filter(|message| message["method"] == "tools/call")
                .count(),
            1,
            "an unreadable entry fails before the server sees the call"
        );
    }
    // The Model reads the value-free failure.
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the loop continued after the failure");
        let body = requests[1].to_string();
        assert!(body.contains("could not read the Vault entry"), "{body}");
        assert!(!body.contains(vault), "{body}");
    }
    // No unscrubbed value entered the record.
    let record = serde_json::to_string(
        &events
            .iter()
            .map(|event| event.data.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    assert!(
        !record.contains(vault),
        "the record never holds the Vault value: {record}"
    );

    held.task.abort();
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_mcp_tool_without_a_credential_reaches_the_server() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "anonymous answer"}]}))
            .await;
    let server = add_mcp_server(&mut socket, "docs", &url, None).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let queued = submit(&mut socket, chat, "search", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(
        wait_run(&mut socket, run).await["status"],
        "succeeded",
        "the anonymous call completed"
    );
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|message| message["method"] == "tools/call")
            .count(),
        1,
        "the server received the anonymous tool call"
    );
    let events = live_record(&running).await;
    let action = finished_action(&events, run);
    assert_eq!(action["status"], json!("succeeded"));
    assert_eq!(action["output"], json!("anonymous answer"));
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_always_allowed_mcp_call_writes_a_rule_for_that_server() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "ok"}]})).await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|message| message["method"] == "tools/call")
    );
    // The lasting rule names the same server and tool the card named.
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let added: Vec<&Value> = events
        .iter()
        .filter(|event| event.kind == EventKind::RuleAdded)
        .map(|event| &event.data)
        .collect();
    assert_eq!(added.len(), 1, "Always allow writes one rule");
    assert_eq!(added[0]["server"], json!(server));
    assert_eq!(added[0]["tool"], json!("search"));
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_always_allowed_server_read_file_keeps_the_server_identity() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) = fake_mcp_server_tool(
        "read_file",
        |_call| json!({"content": [{"type": "text", "text": "server bytes"}]}),
    )
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, None).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__read_file", json!({"path": "/data/private"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "read", None).await);
    let card = approval_for_run(&mut socket, run).await;
    assert_eq!(card["server"], json!(server));
    assert_eq!(card["tool"], json!("read_file"));
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let rules = approvals_of(&mut socket, bot).await;
    assert_eq!(rules.len(), 1, "{rules:?}");
    assert_eq!(rules[0]["server"], json!(server));
    assert_eq!(rules[0]["tool"], json!("read_file"));
    assert!(rules[0]["path_prefix"].is_null(), "{rules:?}");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_disabled_before_the_answer_runs_nothing() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "ok"}]})).await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, run, "waiting").await;
    // The owner disables the server while the card waits.
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpDisable { bot, server },
    )
    .await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .all(|message| message["method"] != "tools/call"),
        "a disabled server is sent no call"
    );
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let finished: Vec<&Value> = events
        .iter()
        .filter(|event| event.kind == EventKind::ActionFinished && event.data["run"] == json!(run))
        .map(|event| &event.data)
        .collect();
    assert_eq!(finished.len(), 1);
    let error = finished[0]["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("not offered to this run") || error.contains("no longer enabled"),
        "{error}"
    );
    // The refusal names the tool the Model used, and the reply's calls
    // keep that same name, so a replay reads one name for the action.
    let started: Vec<&Value> = events
        .iter()
        .filter(|event| event.kind == EventKind::ActionStarted && event.data["run"] == json!(run))
        .map(|event| &event.data)
        .collect();
    let replies: Vec<&Value> = events
        .iter()
        .filter(|event| event.kind == EventKind::RunReply && event.data["run"] == json!(run))
        .map(|event| &event.data)
        .collect();
    assert_eq!(started.len(), 1, "{started:?}");
    let carded = replies
        .iter()
        .find(|reply| reply["step"] == json!(1))
        .expect("the waiting step's reply");
    assert_eq!(started[0]["tool"], json!("mcp__docs__search"));
    assert_eq!(
        carded["calls"][0]["model_name"],
        json!("mcp__docs__search"),
        "the reply keeps the name the Model used"
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ask_rule_names_its_card_for_an_mcp_write_tool() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "ok"}]})).await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    // A User's explicit Ask rule asks before the write call and is named.
    let rule = command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "search".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: Some("docs".to_owned()),
            computer: None,
        },
    )
    .await;
    let rule_id: Id = serde_json::from_value(rule["rule"].clone()).unwrap();
    let run = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(approvals[0]["reason"], "rule", "{}", approvals[0]);
    assert_eq!(approvals[0]["rule"], json!(rule_id));
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, false, false).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    assert!(
        approvals_of(&mut socket, bot)
            .await
            .iter()
            .any(|known| known["rule"] == json!(rule_id)),
        "a one-shot denial leaves the Ask rule in place"
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_list_reports_whether_the_space_reaches_each_server() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) = fake_mcp_server(|_call| json!({"content": []})).await;
    let reachable = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let unreachable = add_mcp_server(
        &mut socket,
        "broken",
        "http://127.0.0.1:9/mcp",
        Some("token-2"),
    )
    .await;
    let list = command(&mut socket, Id::new(), CommandCall::McpList).await;
    let rows = list.as_array().unwrap();
    let by_server = |server: Id| {
        rows.iter()
            .find(|row| row["server"] == json!(server))
            .cloned()
            .unwrap()
    };
    assert_eq!(by_server(reachable)["connected"], json!(true));
    assert!(by_server(reachable).get("reason").is_none());
    assert_eq!(
        by_server(unreachable)["connected"],
        json!(false),
        "a server the Space cannot reach is not connected"
    );
    assert_eq!(by_server(unreachable)["reason"], json!("unreachable"));
    socket.close(None).await.unwrap();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_tools_lists_caches_and_enforces_visibility_over_websocket() {
    let (_dir, running, invite) = running().await;
    let (mut admin, _admin_token) = admin(&running, &invite).await;
    let (url, log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "unused"}]})).await;
    let server = add_mcp_server(&mut admin, "docs", &url, None).await;
    let list_count = || {
        log.lock()
            .unwrap()
            .iter()
            .filter(|message| message["method"] == "tools/list")
            .count()
    };

    let first = command(&mut admin, Id::new(), CommandCall::McpTools { server }).await;
    assert_eq!(first["connected"], json!(true));
    assert_eq!(
        first["tools"],
        json!([{"name": "search", "description": "A tool the test names."}])
    );
    assert_eq!(list_count(), 1);
    let second = command(&mut admin, Id::new(), CommandCall::McpTools { server }).await;
    assert_eq!(second, first);
    assert_eq!(list_count(), 1, "the second command uses the cache");

    // A Space server is visible to every Member, but each reader has a cache
    // entry of their own.
    let member_token = add_joined_account(&running, "Grace").await;
    let mut member = open_socket(&running, &member_token).await;
    let shown = command(&mut member, Id::new(), CommandCall::McpTools { server }).await;
    assert_eq!(shown["connected"], json!(true));
    assert_eq!(list_count(), 2);

    // A User server is readable only by its owner.
    let personal = command(
        &mut admin,
        Id::new(),
        CommandCall::McpAdd(neha::surface::McpAdd {
            name: "personal".to_owned(),
            url: url.clone(),
            scope: neha::record::McpScope::User,
            credential: None,
            probe_only: false,
        }),
    )
    .await;
    let personal: Id = serde_json::from_value(personal["server"].clone()).unwrap();
    assert_eq!(
        try_command(
            &mut member,
            Id::new(),
            CommandCall::McpTools { server: personal }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        command(
            &mut admin,
            Id::new(),
            CommandCall::McpTools { server: personal }
        )
        .await["connected"],
        json!(true)
    );

    // Connecting the Member invalidates their entry, so their next listing
    // speaks to the server again.
    command(
        &mut member,
        Id::new(),
        CommandCall::McpConnect {
            server,
            credential: Some("member-token".to_owned()),
        },
    )
    .await;
    let before = list_count();
    command(&mut member, Id::new(), CommandCall::McpTools { server }).await;
    assert_eq!(list_count(), before + 1);

    // A failed listing is a fixed, content-free answer rather than an error.
    let (unreachable_url, _reserved) = unreachable_mcp_url();
    let unreachable = add_mcp_server(&mut admin, "down", &unreachable_url, None).await;
    let failed = command(
        &mut admin,
        Id::new(),
        CommandCall::McpTools {
            server: unreachable,
        },
    )
    .await;
    assert_eq!(
        failed,
        json!({"server": unreachable, "connected": false, "reason": "unreachable", "tools": []})
    );

    admin.close(None).await.unwrap();
    member.close(None).await.unwrap();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_tools_truncates_large_lists_without_closing_the_socket() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, server_task) = fake_mcp_server_many_tools().await;
    let server = add_mcp_server(&mut socket, "many", &url, None).await;

    let shown = command(&mut socket, Id::new(), CommandCall::McpTools { server }).await;

    assert_eq!(shown["connected"], json!(true));
    assert_eq!(shown["truncated"], json!(true));
    let tools = shown["tools"].as_array().unwrap();
    assert!(!tools.is_empty() && tools.len() < 256, "{tools:?}");
    assert!(
        serde_json::to_vec(&shown).unwrap().len() <= neha::surface::MAX_FRAME_BYTES,
        "the truncated result fits one frame"
    );

    let listed = command(&mut socket, Id::new(), CommandCall::McpList).await;
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["server"] == json!(server)),
        "the same socket still answers after a truncated result: {listed}"
    );
    socket.close(None).await.unwrap();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_catalog_loads_tools_on_demand_and_rebuilds_them_on_resume() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let tools = (0..25)
        .map(|index| {
            json!({
                "name": format!("tool-{index}"),
                "description": format!("Docs tool {index}."),
                "inputSchema": {
                    "type": "object",
                    "properties": {"query": {"type": "string"}},
                },
            })
        })
        .collect();
    let (url, server_task) = fake_mcp_server_listing(tools).await;
    let server = add_mcp_server(&mut socket, "docs", &url, None).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("load_tools", json!({"query": "tool-7"})),
        tool("load_tools", json!({"tools": ["docs/tool-7"]})),
        tool("mcp__docs__tool-7", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let queued = submit(&mut socket, chat, "use the docs", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    // Only the loaded write asks. Loading itself records no Approval, and it
    // starts no Action, so it cannot taint the Run.
    let approvals = requested_approvals(&running, run).await;
    assert_eq!(approvals.len(), 1, "the load itself asks nothing");
    assert_eq!(approvals[0].data["server"], json!(server));
    assert_eq!(approvals[0].data["tool"], json!("tool-7"));
    assert!(
        started_actions(&running, run).await.is_empty(),
        "loading a schema starts no Action"
    );

    let approval = approval_for_run(&mut socket, run).await;
    decide_approval(&mut socket, id_of(&approval["approval"]), true, true).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    // The resumed step turned the loaded tool back into a real definition
    // before it replayed the approved call.
    let started = started_actions(&running, run).await;
    let started_tools: Vec<&str> = started
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        started_tools,
        vec!["tool-7"],
        "the loaded tool is the only Action, recorded by its server name"
    );

    let requests = recorded.lock().unwrap().clone();
    assert_eq!(requests.len(), 4, "one request per step");
    let names = |request: &Value| -> Vec<String> {
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let initial = names(&requests[0]);
    assert!(
        initial.contains(&neha_loop::tools::LOAD_TOOLS.to_owned()),
        "the loader is offered: {initial:?}"
    );
    assert!(
        !initial.iter().any(|name| name.starts_with("mcp__docs__")),
        "the initial surface holds no server tool: {initial:?}"
    );
    assert_eq!(names(&requests[1]), initial, "a query loads nothing");
    let loaded = names(&requests[2]);
    assert_eq!(
        &loaded[..initial.len()],
        initial.as_slice(),
        "loading appends without reordering"
    );
    assert_eq!(loaded[initial.len()], "mcp__docs__tool-7");
    let system = requests[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("[docs]"), "the prompt lists the server");
    assert!(
        system.contains("docs/tool-7"),
        "the prompt names an exact catalog name"
    );
    assert_eq!(
        requests[1]["messages"][0]["content"], requests[0]["messages"][0]["content"],
        "the catalog paragraph stays fixed for the Run"
    );
    let messages = |request: &Value| serde_json::to_string(&request["messages"]).unwrap();
    assert!(
        messages(&requests[1]).contains("docs/tool-7"),
        "the query answer lists the matching catalog name"
    );
    assert!(
        messages(&requests[2]).contains("mcp__docs__tool-7"),
        "the load answer names the loaded tool"
    );
    assert!(
        messages(&requests[3]).contains("the tool answer"),
        "the loaded tool ran after the approval"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

async fn fake_mcp_server_many_tools() -> (String, tokio::task::JoinHandle<()>) {
    let tools = (0..256)
        .map(|index| {
            json!({
                "name": format!("tool-{index}"),
                "description": "d".repeat(8 * 1024),
                "inputSchema": {"type": "object"},
            })
        })
        .collect();

    fake_mcp_server_listing(tools).await
}

/// Runs a fake MCP server that lists `tools` and answers any call with text.
async fn fake_mcp_server_listing(tools: Vec<Value>) -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, header::CONTENT_TYPE};
    use axum::response::Response;
    use axum::routing::post;

    let listed = std::sync::Arc::new(tools);
    let answer = listed.clone();
    let app = Router::new().route(
        "/",
        post(move |_headers: HeaderMap, body: Bytes| {
            let answer = answer.clone();
            async move {
                let message: Value = serde_json::from_slice(&body).unwrap();
                let result = match message["method"].as_str() {
                    Some("initialize") => json!({
                        "protocolVersion": neha_space::mcp::PROTOCOL_VERSION,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "many", "version": "1"},
                    }),
                    Some("tools/list") => json!({"tools": answer.as_slice()}),
                    Some("tools/call") => json!({
                        "content": [{"type": "text", "text": "the tool answer"}],
                    }),
                    _ => return Response::builder().status(202).body(Body::empty()).unwrap(),
                };
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"jsonrpc": "2.0", "id": message["id"], "result": result})
                            .to_string(),
                    ))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (url, task)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_token_connects_when_the_server_accepts_an_anonymous_handshake() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, log, server_task) = fake_mcp_server(|_call| json!({"content": []})).await;
    let result = command(
        &mut socket,
        Id::new(),
        CommandCall::McpAdd(neha::surface::McpAdd {
            name: "docs".to_owned(),
            url,
            scope: neha::record::McpScope::Space,
            credential: Some(String::new()),
            probe_only: false,
        }),
    )
    .await;
    assert_eq!(result["connected"], json!(true));
    let list = command(&mut socket, Id::new(), CommandCall::McpList).await;
    assert_eq!(list[0]["connected"], json!(true));
    assert!(list[0].get("reason").is_none());
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|message| message["method"] == "initialize"),
        "the empty token still performed the handshake"
    );
    socket.close(None).await.unwrap();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wider_ask_rule_asks_for_another_servers_tool() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (docs_url, docs_log, docs_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "ok"}]})).await;
    let (other_url, other_log, other_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "ok"}]})).await;
    let docs = add_mcp_server(&mut socket, "docs", &docs_url, Some("token-1")).await;
    let other = add_mcp_server(&mut socket, "other", &other_url, Some("token-2")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "a"})),
        text("first done"),
        tool("mcp__other__search", json!({"query": "b"})),
        text("second done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    for server in [docs, other] {
        command(
            &mut socket,
            Id::new(),
            CommandCall::BotMcpEnable { bot, server },
        )
        .await;
    }
    // The first call of the first server's tool asks, and Always allow
    // writes a rule for that server alone.
    let first = run_of(&submit(&mut socket, chat, "search docs", None).await);
    wait_status(&mut socket, first, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(approvals[0]["reason"], "first_mcp_call");
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    // A rule that names no server asks for every server's tool of that name.
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "search".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
    let second = run_of(&submit(&mut socket, chat, "search other", None).await);
    wait_status(&mut socket, second, "waiting").await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(
        approvals[0]["reason"], "rule",
        "the wider Ask rule asks for another server's tool"
    );
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");
    assert!(
        other_log
            .lock()
            .unwrap()
            .iter()
            .any(|message| message["method"] == "tools/call")
    );
    assert!(
        docs_log
            .lock()
            .unwrap()
            .iter()
            .any(|message| message["method"] == "tools/call")
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    docs_task.abort();
    other_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_server_never_runs_a_pending_call() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (old_url, _old_log, old_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "old"}]})).await;
    let old = add_mcp_server(&mut socket, "docs", &old_url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server: old },
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, run, "waiting").await;
    // The server the card was made for leaves, and a new one takes its name.
    command(
        &mut socket,
        Id::new(),
        CommandCall::McpRemove { server: old },
    )
    .await;
    let (new_url, new_log, new_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "new"}]})).await;
    let new = add_mcp_server(&mut socket, "docs", &new_url, Some("token-2")).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server: new },
    )
    .await;
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    assert_eq!(approvals[0]["server"], json!(old));
    let approval: Id = serde_json::from_value(approvals[0]["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        new_log
            .lock()
            .unwrap()
            .iter()
            .all(|message| message["method"] != "tools/call"),
        "a replacement server is sent no call the answer was not made for"
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    old_task.abort();
    new_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_about_a_misspelt_server_tool_is_refused() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // The Bot may call a server, but the server does not answer: a tool name
    // no reachable server lists is a misspelling, and recording it would make
    // a rule that can never match.
    let (url, _reserved) = unreachable_mcp_url();
    let server = add_mcp_server(&mut socket, "docs", &url, None).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Ask, "reed_file", None, None),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "there is no tool named reed_file"),
        "a server that cannot be reached offers no tool: {refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "the refused rule appends nothing"
    );
    let rules = command(
        &mut socket,
        Id::new(),
        CommandCall::RuleList { bot: Some(bot) },
    )
    .await;
    assert!(rules.as_array().unwrap().is_empty());

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_about_a_named_unreachable_server_tool_is_refused() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // A rule that names its server matches only that server's tool: a server
    // that cannot be reached lists nothing, so a name it never offered is
    // refused as unknown rather than recorded as a rule that cannot match.
    let (url, _reserved) = unreachable_mcp_url();
    let server = add_mcp_server(&mut socket, "review", &url, None).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        add_rule_to_server(bot, neha::record::RuleEffect::Ask, "reed_file", "review"),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "there is no tool named reed_file on that server"),
        "a named server that cannot be reached offers no tool: {refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "the refused rule appends nothing"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_never_records_while_its_named_server_becomes_enabled() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let mut rule_socket = open_socket(&running, &token).await;
    let (url, _log, server_task) =
        fake_mcp_server_tool("get_weather", |_call| json!({"content": []})).await;
    let server = add_mcp_server(&mut socket, "review", &url, Some("token-1")).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    // The name is not one the server lists, so however the pending command and
    // the enable interleave, no rule may be recorded: it is either refused
    // because the Bot cannot call the server yet, or because discovery says
    // the server does not list that tool.
    let rule = tokio::spawn(async move {
        try_command(
            &mut rule_socket,
            Id::new(),
            add_rule_to_server(bot, neha::record::RuleEffect::Ask, "reed_file", "review"),
        )
        .await
    });
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let refused = rule.await.unwrap();
    assert!(
        refused.is_err(),
        "the pending rule must be refused: {refused:?}"
    );

    let rules = command(
        &mut socket,
        Id::new(),
        CommandCall::RuleList { bot: Some(bot) },
    )
    .await;
    assert!(
        rules.as_array().unwrap().is_empty(),
        "no rule is recorded against the server: {rules}"
    );

    socket.close(None).await.unwrap();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_naming_a_server_accepts_its_discovered_tool() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (url, _log, server_task) =
        fake_mcp_server_tool("get_weather", |_call| json!({"content": []})).await;
    let server = add_mcp_server(&mut socket, "weather", &url, Some("token-1")).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    // The named server's discovery lists the tool, so the rule may name it.
    let made = command(
        &mut socket,
        Id::new(),
        add_rule_to_server(bot, neha::record::RuleEffect::Ask, "get_weather", "weather"),
    )
    .await;
    assert!(made["rule"].is_string(), "{made}");
    let rules = command(
        &mut socket,
        Id::new(),
        CommandCall::RuleList { bot: Some(bot) },
    )
    .await;
    let rules = rules.as_array().unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["server"], json!(server));
    assert_eq!(rules[0]["tool"], "get_weather");

    socket.close(None).await.unwrap();
    server_task.abort();
    running.shutdown().await;
}

/// A rule is recorded against the server whose tool list it was validated on.
///
/// The old server can be removed and another enabled under the same name while
/// discovery holds the command before its write; the replacement lists a
/// different tool, so it must not inherit the rule.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_is_refused_when_its_server_is_replaced_during_discovery() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    // The old server answers its handshake but holds its tool list, so the
    // Space is still discovering it when the replacement arrives.
    let old = fake_mcp_server_tool_gated("old_tool").await;
    let old_server = add_mcp_server(&mut socket, "review", &old.url, None).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable {
            bot,
            server: old_server,
        },
    )
    .await;

    // The replacement lists a different tool. A rule for the old tool must
    // never be recorded against the replacement.
    let (new_url, _new_log, new_task) =
        fake_mcp_server_tool("new_tool", |_call| json!({"content": []})).await;
    let mut other = open_socket(&running, &token).await;

    let rule = tokio::spawn(async move {
        try_command(
            &mut socket,
            Id::new(),
            add_rule_to_server(bot, neha::record::RuleEffect::Ask, "old_tool", "review"),
        )
        .await
    });
    wait_for_logged_method(&old.log, "tools/list").await;

    command(
        &mut other,
        Id::new(),
        CommandCall::McpRemove { server: old_server },
    )
    .await;
    let new_server = add_mcp_server(&mut other, "review", &new_url, None).await;
    command(
        &mut other,
        Id::new(),
        CommandCall::BotMcpEnable {
            bot,
            server: new_server,
        },
    )
    .await;
    old.release.notify_one();

    let refused = rule.await.unwrap();
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "the MCP server changed while the rule was being checked"),
        "a rule validated against the replaced server is refused: {refused:?}"
    );
    let rules = approvals_of(&mut other, bot).await;
    assert!(
        rules.is_empty(),
        "the refused rule appends nothing: {rules:?}"
    );
    assert!(
        rules.iter().all(|view| view["server"] != json!(new_server)),
        "the replacement server has no rule: {rules:?}"
    );

    other.close(None).await.unwrap();
    old.task.abort();
    new_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_about_a_server_the_bot_cannot_call_is_refused() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // The Space holds an unreachable server, but this Bot was not given it:
    // the tool name is not one the Bot can ever call.
    let (url, _reserved) = unreachable_mcp_url();
    add_mcp_server(&mut socket, "docs", &url, None).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    let refused = try_command(
        &mut socket,
        Id::new(),
        add_rule(
            bot,
            neha::record::RuleEffect::Allow,
            "reed_file",
            None,
            None,
        ),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "there is no tool named reed_file"),
        "a server the Bot may not call offers it nothing: {refused:?}"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_naming_no_server_is_accepted_for_a_discovered_tool() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (url, _log, server_task) =
        fake_mcp_server_tool("get_weather", |_call| json!({"content": []})).await;
    let server = add_mcp_server(&mut socket, "weather", &url, Some("token-1")).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    // Discovery lists the tool, so a server-less rule may name it.
    let made = command(
        &mut socket,
        Id::new(),
        add_rule(
            bot,
            neha::record::RuleEffect::Ask,
            "get_weather",
            None,
            None,
        ),
    )
    .await;
    assert!(made["rule"].is_string(), "{made}");
    let rules = command(
        &mut socket,
        Id::new(),
        CommandCall::RuleList { bot: Some(bot) },
    )
    .await;
    let rules = rules.as_array().unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["tool"], "get_weather");
    assert!(
        rules[0].get("server").is_none_or(Value::is_null),
        "a rule that names no server covers every server offering it: {rules:?}"
    );

    socket.close(None).await.unwrap();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_builtin_rule_needs_no_discovery_on_either_computer() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // A Local Computer's built-in rule is valid however unreachable the
    // Space's MCP servers are.
    let (url, _reserved) = unreachable_mcp_url();
    let server = add_mcp_server(&mut socket, "docs", &url, None).await;
    let (computer, _machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(72)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let local: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot: local, server },
    )
    .await;
    let made = command(
        &mut socket,
        Id::new(),
        add_rule(
            local,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            None,
        ),
    )
    .await;
    assert!(made["rule"].is_string(), "{made}");

    // A Hosted Computer's built-in actions run without asking, so an Ask
    // rule is how the User tightens one; neither rule needs MCP discovery.
    let (hosted, _chat, _computer) =
        tool_bot(&mut socket, "http://127.0.0.1:1/v1".to_owned()).await;
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
            &[("hello.sh", "printf 'hello'")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot: hosted, skill },
    )
    .await;
    let made = command(
        &mut socket,
        Id::new(),
        add_script_rule(hosted, neha::record::RuleEffect::Ask, "hello", "hello.sh"),
    )
    .await;
    assert!(made["rule"].is_string(), "{made}");

    let made = command(
        &mut socket,
        Id::new(),
        add_rule(
            hosted,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            None,
        ),
    )
    .await;
    assert!(made["rule"].is_string(), "{made}");

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_list_names_the_identity_each_rule_covers() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (mcp_url, _log, server_task) = fake_mcp_server(|_call| json!({"content": []})).await;
    let server = add_mcp_server(&mut socket, "docs", &mcp_url, Some("token-1")).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    // A server's tool rule answers with the server it names, by id and name,
    // so two servers that offer one tool name are different rules.
    let made = command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "search".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: Some("docs".to_owned()),
            computer: None,
        },
    )
    .await;
    assert_eq!(made["server"], json!(server));
    assert_eq!(made["server_name"], json!("docs"));
    assert_eq!(made["tool"], json!("search"));

    // A skill's script rule answers with the skill and the script it matches,
    // so it cannot read as covering every script.
    let added = command(
        &mut socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
            &[("hello.sh", "printf 'hello'")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSkillEnable { bot, skill },
    )
    .await;
    let made = command(
        &mut socket,
        Id::new(),
        add_script_rule(bot, neha::record::RuleEffect::Ask, "hello", "hello.sh"),
    )
    .await;
    assert_eq!(made["skill"], json!(skill));
    assert_eq!(made["skill_name"], json!("hello"));
    assert_eq!(made["script"], json!("hello.sh"));

    // The listing carries that same identity for both rows.
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::RuleList { bot: Some(bot) },
    )
    .await;
    let rows = listed.as_array().unwrap();
    assert_eq!(rows.len(), 2, "{listed}");
    let server_rule = rows
        .iter()
        .find(|row| row["tool"] == "search")
        .expect("the server's tool rule is listed");
    assert_eq!(server_rule["server"], json!(server));
    assert_eq!(server_rule["server_name"], json!("docs"));
    assert!(server_rule["skill"].is_null());
    let script_rule = rows
        .iter()
        .find(|row| row["tool"] == "run_skill_script")
        .expect("the script rule is listed");
    assert_eq!(script_rule["skill"], json!(skill));
    assert_eq!(script_rule["skill_name"], json!("hello"));
    assert_eq!(script_rule["script"], json!("hello.sh"));
    assert!(script_rule["server"].is_null());

    socket.close(None).await.unwrap();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_mcp_tool_asks_nothing() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, log, server_task) = fake_mcp_server_declaring_tool(
        "list_issues",
        json!({"readOnlyHint": true}),
        |_call| json!({"content": [{"type": "text", "text": "issue one"}]}),
    )
    .await;
    let server = add_mcp_server(&mut socket, "tracker", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__tracker__list_issues", json!({"project": "docs"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "list the issues", None).await);
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "a read-only tool never asks its first call"
    );
    let calls = log
        .lock()
        .unwrap()
        .iter()
        .filter(|message| message["method"] == "tools/call")
        .count();
    assert_eq!(calls, 1, "the read-only call reached the server");
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_once_answers_only_the_call_it_answered() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "ok"}]})).await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tools(&[
            ("mcp__docs__search", json!({"query": "one"})),
            ("mcp__docs__search", json!({"query": "two"})),
        ]),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "search twice", None).await);
    let first = approval_for_run(&mut socket, run).await;
    assert_eq!(first["reason"], "first_mcp_call");
    let first_id: Id = serde_json::from_value(first["approval"].clone()).unwrap();
    decide_approval(&mut socket, first_id, true, false).await;

    // Allow once is honest: the step's second write call asks its own card.
    let second = approval_for_run(&mut socket, run).await;
    assert_eq!(second["reason"], "first_mcp_call");
    let second_id: Id = serde_json::from_value(second["approval"].clone()).unwrap();
    decide_approval(&mut socket, second_id, true, false).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    assert_eq!(
        requested_approvals(&running, run).await.len(),
        2,
        "one card per write call"
    );
    assert!(
        approvals_of(&mut socket, bot).await.is_empty(),
        "Allow once writes no lasting rule"
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_always_allow_covers_another_bots_write_call() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "ok"}]})).await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "one"})),
        text("first done"),
        tool("mcp__docs__search", json!({"query": "two"})),
        text("second done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Pathfinder", None)).await;
    let other: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let other_chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot: other, server },
    )
    .await;

    let first = run_of(&submit(&mut socket, chat, "search once", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut socket, first).await["approval"].clone())
            .unwrap();
    decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");

    // The other Bot of the same User reads the same lasting answer.
    let second = run_of(&submit(&mut socket, other_chat, "search again", None).await);
    let finished = wait_run(&mut socket, second).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert!(
        requested_approvals(&running, second).await.is_empty(),
        "one Always allow covers every Bot of its User"
    );
    let calls = log
        .lock()
        .unwrap()
        .iter()
        .filter(|message| message["method"] == "tools/call")
        .count();
    assert_eq!(calls, 2, "both Bots reached the server");
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bots_ask_rule_wins_over_another_bots_allow() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) =
        fake_mcp_server(|_call| json!({"content": [{"type": "text", "text": "ok"}]})).await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__search", json!({"query": "one"})),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Pathfinder", None)).await;
    let other: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot: other, server },
    )
    .await;

    // The first Bot's tool-wide Ask rule is the User's own tightening.
    let ask = command(
        &mut socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Ask, "search", None, None),
    )
    .await;
    let ask_id: Id = serde_json::from_value(ask["rule"].clone()).unwrap();
    // The other Bot's server rule is a more specific Allow.
    command(
        &mut socket,
        Id::new(),
        add_rule_to_server(other, neha::record::RuleEffect::Allow, "search", "docs"),
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "search", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "rule",
        "another Bot's Allow never overrides this Bot's Ask: {approval}"
    );
    assert_eq!(approval["rule"], json!(ask_id));
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_primary_bot_loads_space_tools_on_demand_without_reordering() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("load_tools", json!({"query": "space"})),
        tool("load_tools", json!({"tools": ["space_info"]})),
        tool(neha_loop::tools::SPACE_INFO, json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: Some(bot) },
    )
    .await;

    let queued = submit(&mut socket, chat, "what can I do here?", None).await;
    let run = run_of(&queued);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "loading and reading space_info asks no approval"
    );
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");

    let requests = recorded.lock().unwrap().clone();
    assert_eq!(requests.len(), 4, "one request per step");
    let names = |request: &Value| -> Vec<String> {
        request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let initial = names(&requests[0]);
    assert!(
        initial.contains(&neha_loop::tools::LOAD_TOOLS.to_owned()),
        "the Primary Bot opens with the loader: {initial:?}"
    );
    assert!(
        !initial.iter().any(|name| name.starts_with("space_")),
        "the opening holds no Space tool: {initial:?}"
    );
    let system = requests[0]["messages"][0]["content"].as_str().unwrap();
    let group_line = format!(
        "- neha ({} tools): Primary Bot tools for Space info, Bots, Computers, Groups, and Boards",
        neha_loop::tools::SPACE_MANAGEMENT_NAMES.len()
    );
    assert_eq!(
        system.matches(&group_line).count(),
        1,
        "the prompt carries the group as one summary line: {system}"
    );
    assert!(
        !system.contains("- space_info:"),
        "the prompt dumps no individual Space tool line: {system}"
    );

    assert_eq!(names(&requests[1]), initial, "a query loads nothing");
    let last_tool_result = |request: &Value| -> String {
        request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|message| message["role"] == json!("tool"))
            .and_then(|message| message["content"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let query_answer = last_tool_result(&requests[1]);
    assert!(
        query_answer.contains("\"loaded\":[]") && query_answer.contains("space_info"),
        "the query answer lists the matching Space tool without loading it: {query_answer}"
    );

    let loaded = names(&requests[2]);
    assert_eq!(
        &loaded[..initial.len()],
        initial.as_slice(),
        "loading appends without reordering"
    );
    assert_eq!(loaded[initial.len()], neha_loop::tools::SPACE_INFO);
    let load_answer = last_tool_result(&requests[2]);
    assert!(
        load_answer.contains("\"loaded\":[\"space_info\"]"),
        "the load answer names the built-in tool: {load_answer}"
    );

    let started = started_actions(&running, run).await;
    let started_tools: Vec<&str> = started
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        started_tools,
        vec![neha_loop::tools::SPACE_INFO],
        "only the loaded Space tool starts an Action, recorded by its canonical name"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_rebuilds_loaded_mcp_tools_and_never_offers_an_app_only_tool() {
    let dir = tempfile::tempdir().unwrap();
    let root = test_home(dir.path());
    let first = crate::start(root.clone(), 0).await.unwrap();
    let (mut socket, _token) = admin(&first, "").await;
    let mut tools: Vec<Value> = (0..25)
        .map(|index| {
            json!({
                "name": format!("tool-{index}"),
                "description": format!("Docs tool {index}."),
                "inputSchema": {
                    "type": "object",
                    "properties": {"query": {"type": "string"}},
                },
            })
        })
        .collect();
    // A tool only an app may call is never part of the Model's catalog, so
    // `load_tools` cannot reach it either.
    tools.push(json!({
        "name": "hidden",
        "description": "Only an app calls this.",
        "inputSchema": {"type": "object"},
        "_meta": {"ui": {"visibility": ["app"]}},
    }));
    let (url, server_task) = fake_mcp_server_listing(tools).await;
    let server = add_mcp_server(&mut socket, "docs", &url, None).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("load_tools", json!({"tools": ["docs/hidden"]})),
        tool("load_tools", json!({"tools": ["docs/tool-7"]})),
        tool("mcp__docs__tool-7", json!({"query": "hi"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;

    let queued = submit(&mut socket, chat, "use the docs", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "waiting").await;
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut socket, run).await["approval"].clone())
            .unwrap();
    let requests = recorded.lock().unwrap().clone();
    assert_eq!(requests.len(), 3, "the two loads and the write call");
    let first_prompt = requests[0]["messages"][0]["content"].as_str().unwrap();
    assert!(
        !first_prompt.contains("hidden"),
        "an app-only tool never enters the prompt catalog: {first_prompt}"
    );
    let hidden_answer = serde_json::to_string(&requests[1]["messages"]).unwrap();
    assert!(
        hidden_answer.contains("not_found") && hidden_answer.contains("docs/hidden"),
        "naming an app-only tool loads nothing: {hidden_answer}"
    );

    socket.close(None).await.unwrap();
    first.shutdown().await;

    // A restart rebuilds the loaded schemas from the recorded answers before
    // the approved MCP call replays.
    let second = crate::start(root.clone(), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    assert_eq!(
        wait_status(&mut socket, run, "waiting").await["status"],
        "waiting",
        "the undecided approval keeps the run waiting"
    );
    let decided = decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(decided["status"], "allowed");
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    assert_eq!(
        started_actions(&second, run).await.len(),
        1,
        "the approved MCP call ran once after the restart"
    );
    let requests = recorded.lock().unwrap().clone();
    assert_eq!(requests.len(), 4, "the restarted run made one more request");
    let restored: Vec<String> = requests[3]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        restored.contains(&"mcp__docs__tool-7".to_owned()),
        "the restarted request carries the loaded schema: {restored:?}"
    );
    assert!(
        !restored.iter().any(|name| name.contains("hidden")),
        "the app-only tool is still absent: {restored:?}"
    );

    socket.close(None).await.unwrap();
    second.shutdown().await;
    provider_task.abort();
    server_task.abort();
}
