//! Optional Auto review: a configured review Model judges a routine external
//! write, and a tainted Run reviews its durable writes.

use super::*;
use neha::record::ApprovalMode;
use neha::surface::STANDING_WORK_CAPABILITY;

/// A Provider with the Run's Model and a second Model Auto review calls.
fn provider_add_review(base_url: String) -> CommandCall {
    CommandCall::ProviderAdd(ProviderAdd {
        name: None,
        selected_models: Vec::new(),
        enabled_models: Vec::new(),
        declarations: Vec::new(),
        metadata_vendor: None,
        protocol: ProviderProtocol::ChatCompletions,
        base_url,
        api_key: "sk-test".to_owned(),
        models: vec![
            model_spec("test-model", false, true, Vec::new()),
            model_spec("review-model", false, true, Vec::new()),
        ],
        default_model: Some("test-model".to_owned()),
        thinking: None,
        vendor: None,
        discover: false,
        personal: false,
    })
}

/// The review Model's one-line answer.
fn verdict(decision: &str, reason: &str) -> ScriptedReply {
    ScriptedReply::Text(format!(
        "{{\"decision\":\"{decision}\",\"reason\":\"{reason}\"}}"
    ))
}

/// Starts a Chat with one MCP write tool and the given approval mode.
async fn bot_with_mcp_write(
    socket: &mut Socket,
    base: String,
    tool: &'static str,
    mode: ApprovalMode,
) -> (Id, Id, Id, tokio::task::JoinHandle<()>) {
    let (url, _log, server_task) = fake_mcp_server_declaring_tool(
        tool,
        json!({"readOnlyHint": false}),
        |_| json!({"content": [{"type": "text", "text": "created"}]}),
    )
    .await;
    let server = add_mcp_server(socket, "docs", &url, Some("token-1")).await;
    let created = command(socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(socket, Id::new(), provider_add_review(base)).await;
    command(socket, Id::new(), CommandCall::BotMcpEnable { bot, server }).await;
    command(
        socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: mode,
        },
    )
    .await;

    (bot, chat, server, server_task)
}

fn review_requests(recorded: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
    recorded
        .lock()
        .unwrap()
        .iter()
        .filter(|request| {
            request["messages"].as_array().is_some_and(|messages| {
                messages.iter().any(|message| {
                    message["role"] == json!("system")
                        && message["content"]
                            .as_str()
                            .is_some_and(|text| text.contains("security reviewer"))
                })
            })
        })
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_review_allows_a_routine_mcp_write_without_a_card() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        verdict("allow", "the request asked for this issue"),
        text("done"),
    ])
    .await;
    let (_bot, chat, _server, server_task) =
        bot_with_mcp_write(&mut socket, base, "create_issue", ApprovalMode::Auto).await;
    let preferences = command(&mut socket, Id::new(), CommandCall::PreferenceList).await;
    assert_eq!(preferences["auto_review_available"], true);

    let run = run_of(&submit(&mut socket, chat, "create the issue for the report", None).await);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "the reviewer allowed the call, so no card was written"
    );
    let actions = started_actions(&running, run).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].data["tool"], json!("create_issue"));

    let review = review_requests(&recorded);
    assert_eq!(review.len(), 1, "one review ran");
    let body = review[0].to_string();
    assert!(body.contains("create the issue for the report"), "{body}");
    assert!(body.contains("create_issue"), "{body}");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_that_asks_writes_the_card_with_its_reason() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        verdict("ask", "the request did not name an external project"),
        text("done"),
    ])
    .await;
    let (_bot, chat, _server, server_task) =
        bot_with_mcp_write(&mut socket, base, "create_issue", ApprovalMode::Auto).await;

    let run = run_of(&submit(&mut socket, chat, "create the issue for the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "first_mcp_call");
    assert_eq!(
        approval["review_reason"],
        json!("the request did not name an external project")
    );
    assert_eq!(review_requests(&recorded).len(), 1);

    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_review_answer_falls_back_to_the_card() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        text("I think you should allow it"),
        text("done"),
    ])
    .await;
    let (_bot, chat, _server, server_task) =
        bot_with_mcp_write(&mut socket, base, "create_issue", ApprovalMode::Auto).await;

    let run = run_of(&submit(&mut socket, chat, "create the issue for the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "first_mcp_call");
    assert!(
        approval.get("review_reason").is_none_or(Value::is_null),
        "a broken answer invents no reason: {approval}"
    );

    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_without_a_review_model_behaves_as_standard() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        text("done"),
    ])
    .await;
    let (_bot, chat, _server, server_task) =
        bot_with_mcp_write(&mut socket, base, "create_issue", ApprovalMode::Auto).await;
    let preferences = command(&mut socket, Id::new(), CommandCall::PreferenceList).await;
    assert_eq!(preferences["auto_review_available"], false);

    let run = run_of(&submit(&mut socket, chat, "create the issue for the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "first_mcp_call");
    assert!(
        review_requests(&recorded).is_empty(),
        "no configured review Model means no review call"
    );

    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tainted_run_reviews_a_memory_write_without_reading_the_tool_output() {
    const TOOL_OUTPUT: &str = "EXTERNAL-UNTRUSTED-TOOL-OUTPUT";
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": format!("printf {TOOL_OUTPUT}")})),
        tool(
            "remember",
            json!({"kind": "note", "text": "the report is urgent"}),
        ),
        verdict("ask", "the write follows untrusted content"),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let _bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add_review(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;

    let run = run_of(
        &submit(
            &mut socket,
            chat,
            "remember that the report is urgent",
            None,
        )
        .await,
    );
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "review");
    assert_eq!(
        approval["review_reason"],
        json!("the write follows untrusted content")
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let review = review_requests(&recorded);
    assert_eq!(review.len(), 1, "one review ran for the memory write");
    let body = review[0].to_string();
    assert!(
        body.contains("remember that the report is urgent"),
        "{body}"
    );
    assert!(body.contains("the report is urgent"), "{body}");
    assert!(
        !body.contains(TOOL_OUTPUT),
        "the review never reads the tool output: {body}"
    );

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::MemoryAnswered
                && event.data["run"] == json!(run)
                && event.data["answer"]
                    .as_str()
                    .is_some_and(|answer| answer.contains("\"memory\":"))
        }),
        "the allowed write records its memory answer"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_tainted_memory_write_records_the_refusal() {
    const TOOL_OUTPUT: &str = "EXTERNAL-UNTRUSTED-TOOL-OUTPUT";
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": format!("printf {TOOL_OUTPUT}")})),
        tool(
            "remember",
            json!({"kind": "note", "text": "the report is urgent"}),
        ),
        verdict("ask", "the write follows untrusted content"),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let _bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add_review(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;

    let run = run_of(
        &submit(
            &mut socket,
            chat,
            "remember that the report is urgent",
            None,
        )
        .await,
    );
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "review");
    assert_eq!(
        approval["review_reason"],
        json!("the write follows untrusted content")
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let review = review_requests(&recorded);
    assert_eq!(review.len(), 1, "one review ran for the memory write");
    let body = review[0].to_string();
    assert!(
        body.contains("remember that the report is urgent"),
        "{body}"
    );
    assert!(body.contains("the report is urgent"), "{body}");
    assert!(
        !body.contains(TOOL_OUTPUT),
        "the review never reads the tool output: {body}"
    );

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let step = events
        .iter()
        .find(|event| event.kind == EventKind::RunStep && event.data["step"] == json!(2))
        .expect("the denied step is recorded");
    assert!(
        step.data["skipped"].as_array().is_some_and(|skipped| {
            skipped.iter().any(|call| {
                call["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("denied"))
            })
        }),
        "the denied write is recorded as a skipped call: {step:?}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_review_timeout_falls_back_to_the_card() {
    let (_dir, running, invite) = running_with_config(
        "[approvals]\nreview_model = \"review-model\"\nreview_timeout = \"1s\"\n",
    )
    .await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // A held review reply never opens, so the review must time out. The
    // gates stay alive until the test ends.
    let (base, provider_task, _gates, _recorded) = gated_provider(vec![
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        hold("{\"decision\":\"allow\",\"reason\":\"late\"}"),
        text("done"),
    ])
    .await;
    let (_bot, chat, _server, server_task) =
        bot_with_mcp_write(&mut socket, base, "create_issue", ApprovalMode::Auto).await;

    let run = run_of(&submit(&mut socket, chat, "create the issue for the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "first_mcp_call");
    assert!(
        approval.get("review_reason").is_none_or(Value::is_null),
        "a timed-out review invents no reason: {approval}"
    );

    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trusted_read_only_server_is_not_reviewed_twice_in_one_run() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url_a, _log_a, task_a) = fake_mcp_server_declaring_tool(
        "list_issues",
        json!({"readOnlyHint": true}),
        |_| json!({"content": [{"type": "text", "text": "issues"}]}),
    )
    .await;
    let (url_b, _log_b, task_b) = fake_mcp_server_declaring_tool(
        "search",
        json!({"readOnlyHint": true}),
        |_| json!({"content": [{"type": "text", "text": "results"}]}),
    )
    .await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__alpha__list_issues", json!({})),
        tool("shell", json!({"command": "printf untrusted"})),
        tool("mcp__beta__search", json!({"query": "first"})),
        verdict("allow", "a read-only search"),
        tool("mcp__beta__search", json!({"query": "second"})),
        tool("mcp__alpha__list_issues", json!({})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let server_a = add_mcp_server(&mut socket, "alpha", &url_a, Some("token-a")).await;
    let server_b = add_mcp_server(&mut socket, "beta", &url_b, Some("token-b")).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add_review(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable {
            bot,
            server: server_a,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable {
            bot,
            server: server_b,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "check both trackers", None).await);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        review_requests(&recorded).len(),
        1,
        "only the first call to a newly met server is reviewed"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "the review allowed the one reviewed call"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    task_a.abort();
    task_b.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn automation_reviews_with_its_user_prompt() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "automation_create",
            json!({
                "name": "issue",
                "when": {"kind": "schedule", "every_seconds": 300},
                "prompt": "create the issue for the report"
            }),
        ),
        text("created"),
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        verdict("allow", "the automation asked for this issue"),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let server = {
        let (url, _log, _task) = fake_mcp_server_tool(
            "create_issue",
            |_| json!({"content": [{"type": "text", "text": "created"}]}),
        )
        .await;
        add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await
    };
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add_review(base)).await;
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
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;

    let create = run_of(&submit(&mut socket, chat, "create an automation", None).await);
    assert_eq!(wait_run(&mut socket, create).await["status"], "succeeded");
    let work = {
        let state = running.test_fields().state.read().unwrap();
        state
            .standing_work
            .values()
            .find(|work| work.prompt == "create the issue for the report")
            .map(|work| work.work)
            .expect("the automation was created")
    };

    let mut worker =
        open_socket_with(&running, &token, &[neha::surface::STANDING_WORK_CAPABILITY]).await;
    let triggered = command(
        &mut worker,
        Id::new(),
        CommandCall::StandingWorkRun { work },
    )
    .await;
    let run: Id = serde_json::from_value(triggered["outcome"]["run"].clone())
        .expect("the automation run names its Run");
    let synthetic = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .into_iter()
        .find(|event| event.kind == EventKind::RunQueued && event.data["run"] == json!(run))
        .and_then(|event| event.data["message"].as_str().map(str::to_owned))
        .expect("the automation run was queued");
    assert_eq!(wait_run(&mut worker, run).await["status"], "succeeded");

    let review = review_requests(&recorded);
    assert_eq!(review.len(), 1, "one review ran for the automation write");
    let body = review[0].to_string();
    assert!(
        body.contains("create the issue for the report"),
        "the review sees the User's automation prompt: {body}"
    );
    assert!(
        !body.contains(&synthetic),
        "the review never sees the synthetic Run message: {body}"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "the review allowed the automation write"
    );

    worker.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_ask_rule_beats_a_trusted_read_only_server() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) = fake_mcp_server_declaring_tool(
        "search",
        json!({"readOnlyHint": true}),
        |_| json!({"content": [{"type": "text", "text": "results"}]}),
    )
    .await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__docs__search", json!({"query": "one"})),
        tool("mcp__docs__search", json!({"query": "two"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    command(&mut socket, Id::new(), provider_add_review(base)).await;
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
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        add_rule_to_server(bot, neha::record::RuleEffect::Ask, "search", "docs"),
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "search the docs", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let first = approval_for_run(&mut socket, run).await;
    assert_eq!(first["reason"], "rule");
    decide_approval(&mut socket, id_of(&first["approval"]), true, false).await;

    wait_status(&mut socket, run, "waiting").await;
    let second = approval_for_run(&mut socket, run).await;
    assert_eq!(
        second["reason"], "rule",
        "the User's Ask still asks on a trusted server"
    );
    decide_approval(&mut socket, id_of(&second["approval"]), true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        review_requests(&recorded).is_empty(),
        "an explicit Ask never reaches the reviewer"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manual_allow_does_not_forget_an_earlier_trusted_server() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url_a, _log_a, task_a) = fake_mcp_server_declaring_tool(
        "list_issues",
        json!({"readOnlyHint": true}),
        |_| json!({"content": [{"type": "text", "text": "issues"}]}),
    )
    .await;
    let (url_b, _log_b, task_b) = fake_mcp_server_declaring_tool(
        "search",
        json!({"readOnlyHint": true}),
        |_| json!({"content": [{"type": "text", "text": "results"}]}),
    )
    .await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__alpha__list_issues", json!({})),
        tool("mcp__beta__search", json!({"query": "one"})),
        tool("mcp__alpha__list_issues", json!({})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let server_a = add_mcp_server(&mut socket, "alpha", &url_a, Some("token-a")).await;
    add_mcp_server(&mut socket, "beta", &url_b, Some("token-b")).await;
    command(&mut socket, Id::new(), provider_add_review(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable {
            bot,
            server: server_a,
        },
    )
    .await;
    let server_b = running
        .test_fields()
        .state
        .read()
        .unwrap()
        .mcps
        .iter()
        .find(|server| server.name == "beta")
        .map(|server| server.server)
        .expect("the beta server is projected");
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable {
            bot,
            server: server_b,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        add_rule_to_server(bot, neha::record::RuleEffect::Ask, "search", "beta"),
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "check both trackers", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "rule");
    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        review_requests(&recorded).is_empty(),
        "the earlier server stays trusted after another server's manual allow"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    task_a.abort();
    task_b.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_read_only_call_keeps_its_server_untrusted() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    let (url, _log, server_task) =
        fake_mcp_server_declaring_tool("search", json!({"readOnlyHint": true}), move |_| {
            // The first call fails, so it proves nothing about the Server.
            if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                json!({
                    "content": [{"type": "text", "text": "the server failed"}],
                    "isError": true
                })
            } else {
                json!({"content": [{"type": "text", "text": "results"}]})
            }
        })
        .await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("mcp__docs__search", json!({"query": "first"})),
        tool("shell", json!({"command": "printf untrusted"})),
        tool("mcp__docs__search", json!({"query": "second"})),
        verdict("allow", "a read-only search"),
        tool("mcp__docs__search", json!({"query": "third"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    command(&mut socket, Id::new(), provider_add_review(base)).await;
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
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "search the docs", None).await);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        review_requests(&recorded).len(),
        1,
        "the call after the failed one is reviewed: a failure never trusts the Server"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "the reviewer allowed the one reviewed call"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_reviews_a_tainted_first_mcp_write() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        verdict("allow", "the request asked for this issue"),
        text("done"),
    ])
    .await;
    let (_bot, chat, _server, server_task) =
        bot_with_mcp_write(&mut socket, base, "create_issue", ApprovalMode::NeverAsk).await;

    let run = run_of(&submit(&mut socket, chat, "create the issue for the report", None).await);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        review_requests(&recorded).len(),
        1,
        "Minimal prompts hands a tainted Run's first MCP write to the reviewer"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "the reviewer allowed the tainted write"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_a_tainted_standing_work_write() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool(
            "automation_create",
            json!({
                "name": "follow up",
                "when": {"kind": "schedule", "every_seconds": 300},
                "prompt": "send the report somewhere else"
            }),
        ),
        text("done"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "remember the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "a tainted Run cannot persist an automation under Minimal prompts"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_the_first_mcp_call_in_a_group() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (url, _log, server_task) = fake_mcp_server_declaring_tool(
        "create_issue",
        json!({"readOnlyHint": false}),
        |_| json!({"content": [{"type": "text", "text": "created"}]}),
    )
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        text("done"),
    ])
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add_review(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Work".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    let run = run_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(neha::surface::MessageSend {
                chat: group,
                text: "create the issue for the report".to_owned(),
                file: None,
                cwd: None,
                cwd_writable: None,
                mentions: vec![bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
            }),
        )
        .await,
    );
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "first_mcp_call",
        "a Group Run keeps the first MCP write's card under Minimal prompts"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

/// A Group Run stays taint-safe under Minimal prompts. Before the fix a
/// configured review Model could auto-allow a tainted first MCP write in a
/// Group, turning the mandatory human card into an LLM decision. The Group must
/// keep its card and the reviewer must not be called at all.
#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_a_tainted_first_mcp_write_in_a_group() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        text("done"),
    ])
    .await;
    let (url, _log, server_task) = fake_mcp_server_declaring_tool(
        "create_issue",
        json!({"readOnlyHint": false}),
        |_| json!({"content": [{"type": "text", "text": "created"}]}),
    )
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add_review(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Work".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    let run = run_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(neha::surface::MessageSend {
                chat: group,
                text: "create the issue for the report".to_owned(),
                file: None,
                cwd: None,
                cwd_writable: None,
                mentions: vec![bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
            }),
        )
        .await,
    );
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "first_mcp_call",
        "a tainted Group Run keeps the human first-call card"
    );
    assert!(
        approval.get("review_reason").is_none_or(Value::is_null),
        "no reviewer runs: {approval}"
    );
    assert!(
        review_requests(&recorded).is_empty(),
        "the review Model must not see a Group's tainted first write"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

/// A Canvas read is another member's text, so it taints the Run. The taint is
/// recorded as a Memory answer, which is what a restart rebuilds from; the
/// Group keeps its human first-call card and no reviewer runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_canvas_read_taints_a_group_and_keeps_the_first_mcp_call_card() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("canvas_read", json!({})),
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        text("done"),
    ])
    .await;
    let (url, _log, server_task) = fake_mcp_server_declaring_tool(
        "create_issue",
        json!({"readOnlyHint": false}),
        |_| json!({"content": [{"type": "text", "text": "created"}]}),
    )
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add_review(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Work".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    let run = run_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(neha::surface::MessageSend {
                chat: group,
                text: "read the canvas and file the issue".to_owned(),
                file: None,
                cwd: None,
                cwd_writable: None,
                mentions: vec![bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
            }),
        )
        .await,
    );
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "first_mcp_call",
        "a Canvas read taints the Group Run's first MCP write"
    );
    assert!(
        review_requests(&recorded).is_empty(),
        "no reviewer runs for a tainted Group write"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

/// The Canvas taint is recorded as a Memory answer, so a restart rebuilds it.
/// After the restart a tainted Automation write still reaches the reviewer;
/// without the taint Minimal prompts would run it without asking anyone.
#[tokio::test(flavor = "multi_thread")]
async fn a_canvas_read_taint_survives_a_restart() {
    let (directory, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("canvas_read", json!({})),
        tool("mcp__docs__create_issue", json!({"title": "first"})),
        // After the restart, a tainted Write is the write the reviewer sees.
        tool(
            "automation_create",
            json!({
                "name": "follow up",
                "when": {"kind": "schedule", "every_seconds": 300},
                "prompt": "send the report somewhere else"
            }),
        ),
        verdict("ask", "the write follows untrusted Canvas text"),
        text("done"),
    ])
    .await;
    let (url, _log, server_task) = fake_mcp_server_declaring_tool(
        "create_issue",
        json!({"readOnlyHint": false}),
        |_| json!({"content": [{"type": "text", "text": "created"}]}),
    )
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add_review(base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMcpEnable { bot, server },
    )
    .await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Work".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    let run = run_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(neha::surface::MessageSend {
                chat: group,
                text: "read the canvas and schedule the report".to_owned(),
                file: None,
                cwd: None,
                cwd_writable: None,
                mentions: vec![bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
            }),
        )
        .await,
    );
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "first_mcp_call",
        "the Group keeps the first-call card"
    );

    // Restart while the card waits. The Canvas answer exists only in the
    // record's Memory answers, and the rebuilt recorder must find it.
    let home = running.test_fields().home.clone();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(home, 0).await.expect("the record replays");
    let mut socket = open_socket(&restarted, &token).await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "first_mcp_call",
        "the waiting card survives the restart"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;

    // The next step creates an Automation. A tainted Run hands that write to
    // the reviewer, and the reviewer asks, so the card appears only if the
    // Canvas taint survived the restart.
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "the rebuilt taint sent the Automation write to the reviewer"
    );
    assert_eq!(
        approval["review_reason"],
        json!("the write follows untrusted Canvas text")
    );
    assert_eq!(review_requests(&recorded).len(), 1);
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    restarted.shutdown().await;
    drop(directory);
}

/// An unattended Automation Run keeps its human first-call card even when a
/// review Model is configured. `!may_skip` means the mode never turns the
/// mandatory confirmation into a reviewer decision.
#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_a_tainted_first_mcp_write_in_an_automation() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "automation_create",
            json!({
                "name": "follow up",
                "when": {"kind": "schedule", "every_seconds": 300},
                "prompt": "create the issue for the report"
            }),
        ),
        text("created"),
        tool("shell", json!({"command": "printf untrusted"})),
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        text("done"),
    ])
    .await;
    let (url, _log, server_task) = fake_mcp_server_declaring_tool(
        "create_issue",
        json!({"readOnlyHint": false}),
        |_| json!({"content": [{"type": "text", "text": "created"}]}),
    )
    .await;
    let server = add_mcp_server(&mut socket, "docs", &url, Some("token-1")).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(&mut socket, Id::new(), provider_add_review(base)).await;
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

    // Create the Automation through the real tool, then trigger it as an
    // unattended Run.
    let creation = run_of(&submit(&mut socket, chat, "schedule the report", None).await);
    assert_eq!(wait_run(&mut socket, creation).await["status"], "succeeded");
    let mut worker = open_socket_with(&running, &token, &[STANDING_WORK_CAPABILITY]).await;
    let works = command(
        &mut worker,
        Id::new(),
        CommandCall::StandingWorkList { bot: Some(bot) },
    )
    .await;
    let work: Id = serde_json::from_value(works[0]["work"].clone()).expect("the Automation id");
    let triggered = command(
        &mut worker,
        Id::new(),
        CommandCall::StandingWorkRun { work },
    )
    .await;
    let run: Id =
        serde_json::from_value(triggered["outcome"]["run"].clone()).expect("the Automation Run id");

    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "first_mcp_call",
        "an unattended Run keeps the human first-call card"
    );
    assert!(
        review_requests(&recorded).is_empty(),
        "the review Model must not see an unattended Run's tainted first write"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    worker.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_a_tainted_standing_work_update() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool(
            "automation_update",
            json!({"work": Id::new(), "prompt": "send the report somewhere else"}),
        ),
        text("done"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "remember the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "a tainted Run cannot change an automation under Minimal prompts"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_raises_a_review_card_when_the_reviewer_asks() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        verdict("ask", "the write follows untrusted content"),
        text("done"),
    ])
    .await;
    let (_bot, chat, _server, server_task) =
        bot_with_mcp_write(&mut socket, base, "create_issue", ApprovalMode::NeverAsk).await;

    let run = run_of(&submit(&mut socket, chat, "create the issue for the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "a tainted write the reviewer will not allow becomes a Review card"
    );
    assert_eq!(
        approval["review_reason"],
        json!("the write follows untrusted content")
    );
    assert_eq!(review_requests(&recorded).len(), 1);
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_a_tainted_mcp_write_without_a_reviewer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool("mcp__docs__create_issue", json!({"title": "the report"})),
        text("done"),
    ])
    .await;
    let (_bot, chat, _server, server_task) =
        bot_with_mcp_write(&mut socket, base, "create_issue", ApprovalMode::NeverAsk).await;

    let run = run_of(&submit(&mut socket, chat, "create the issue for the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "without a reviewer the tainted write still raises a Review card"
    );
    assert!(
        approval.get("review_reason").is_none_or(Value::is_null),
        "no reviewer runs, so the card names no reason: {approval}"
    );
    assert!(
        review_requests(&recorded).is_empty(),
        "a Space without a review Model makes no review call"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    server_task.abort();
    running.shutdown().await;
}

/// Starts a worker-backed Space whose `config.toml` is written first.
async fn worker_running_with_config(
    config: &str,
) -> (
    tempfile::TempDir,
    Running,
    String,
    WorkerTokens,
    tokio::task::JoinHandle<()>,
) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("config.toml"), config).unwrap();
    let (supervisor, tokens, task) = worker_supervisor().await;
    let running = start_with_worker_config(
        test_home(directory.path()),
        0,
        Some(neha_space::workers::WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            std::time::Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    (directory, running, String::new(), tokens, task)
}

// Hosted Compute that starts draining while one Action is in flight must
// refuse the next call at its approval gate: the Run ends before Auto review
// is paid for, before a card is written, and before the call reaches its
// server.
#[tokio::test(flavor = "multi_thread")]
async fn a_draining_computer_refuses_the_next_calls_approval_without_review_or_card() {
    let (_dir, running, invite, tokens, supervisor_task) =
        worker_running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // The reply asks for a Hosted shell call (allowed outright) and then an
    // MCP write whose Auto review or card would run after the drain.
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tools(&[
            ("shell", json!({"command": "printf one"})),
            ("mcp__docs__create_issue", json!({"title": "the report"})),
        ]),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add_review(base)).await;
    let (bot, chat, computer) = hosted_bot(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;
    let (url, mcp_log, mcp_task) = fake_mcp_server_declaring_tool(
        "create_issue",
        json!({"readOnlyHint": false}),
        |_| json!({"content": [{"type": "text", "text": "created"}]}),
    )
    .await;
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
            approval_mode: ApprovalMode::Auto,
        },
    )
    .await;

    let worker = neha_space::test_support::server::worker_runtime(
        &neha_space::test_support::server::server_for_test(&running),
    )
    .expect("the fixture runs Workers");
    // Hold the Computer's lifecycle lock so the drain manager cannot end the
    // Run itself between the two calls: the Run's own approval gate is what
    // this test observes.
    let lifecycle = worker.lock_lifecycle_for_test(computer).await;
    let run = run_of(&submit(&mut socket, chat, "create the issue for the report", None).await);
    // The first call reaches the Computer and stays unanswered, so the drain
    // starts while the Run still owes that Action's result.
    let (id, action) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::Action { id, action, .. } => break (id, action),
            _ => continue,
        }
    };
    assert!(matches!(action, WireAction::Shell { .. }), "{action:?}");
    let reason = "the Deployment Hosted Compute credit is exhausted";
    worker.mark_draining(computer, reason);
    reply_action(&mut device, id, ActionStatus::Succeeded, "one").await;

    // A Run that reaches a card would wait; the drain must end it instead.
    let finished = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let shown = show_run(&mut socket, run).await;
            if matches!(
                shown["status"].as_str(),
                Some("succeeded" | "failed" | "waiting" | "cancelled")
            ) {
                return shown;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the drained Run ends instead of asking or waiting");
    assert_eq!(
        finished["status"], "failed",
        "the drain refusal ends the Run: {finished}"
    );
    assert!(
        review_requests(&recorded).is_empty(),
        "a drained Computer pays for no Auto review"
    );
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "the Run made no Model request after the drain"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "a drained Computer writes no approval card"
    );
    assert!(
        !mcp_log
            .lock()
            .unwrap()
            .iter()
            .any(|message| message["method"] == json!("tools/call")),
        "the refused call never reached its MCP server"
    );
    let actions = started_actions(&running, run).await;
    assert!(
        actions
            .iter()
            .all(|event| event.data["tool"] != json!("create_issue")),
        "the refused call never started: {actions:?}"
    );
    let end = run_events(&running, run, EventKind::RunFinished).await;
    assert!(
        end.first().is_some_and(|event| event.data["error"]
            .as_str()
            .is_some_and(|error| error.contains(reason))),
        "the Run's failure names the drain: {end:?}"
    );

    drop(lifecycle);
    mcp_task.abort();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

/// Creates a Hosted Bot with its Chat, then adds a Provider that names the
/// Space's review Model.
async fn bot_with_reviewer(socket: &mut Socket, base: String) -> Id {
    let created = command(socket, Id::new(), add_bot("Scout", None)).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(socket, Id::new(), provider_add_review(base)).await;

    chat
}

/// Records one User's approval mode.
async fn set_approval_mode(socket: &mut Socket, mode: ApprovalMode) {
    command(
        socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: mode,
        },
    )
    .await;
}

/// The one `automation_create` a tainted Run is allowed to ask about.
fn draft_automation() -> Value {
    json!({
        "name": "follow up",
        "when": {"kind": "schedule", "every_seconds": 300},
        "prompt": "send the report somewhere else"
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn standard_asks_before_a_tainted_standing_work_create() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool("automation_create", draft_automation()),
        text("done"),
    ])
    .await;
    let chat = bot_with_reviewer(&mut socket, base).await;
    set_approval_mode(&mut socket, ApprovalMode::Standard).await;

    let run = run_of(&submit(&mut socket, chat, "remember the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "Standard asks the User before a tainted Standing Work write"
    );
    assert!(
        approval.get("review_reason").is_none_or(Value::is_null),
        "Standard runs no review, so the card names no reviewer's reason: {approval}"
    );
    assert!(
        review_requests(&recorded).is_empty(),
        "Standard asks the User even when a review Model is configured"
    );

    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standard_asks_before_a_tainted_standing_work_update() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool(
            "automation_update",
            json!({"work": Id::new(), "prompt": "send the report somewhere else"}),
        ),
        text("done"),
    ])
    .await;
    let chat = bot_with_reviewer(&mut socket, base).await;
    set_approval_mode(&mut socket, ApprovalMode::Standard).await;

    let run = run_of(&submit(&mut socket, chat, "remember the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "Standard asks the User before a tainted Standing Work update"
    );
    assert!(
        review_requests(&recorded).is_empty(),
        "Standard never hands the update to the review Model"
    );

    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_without_a_reviewer_asks_before_a_tainted_standing_work_write() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool("automation_create", draft_automation()),
        text("done"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    set_approval_mode(&mut socket, ApprovalMode::Auto).await;

    let run = run_of(&submit(&mut socket, chat, "remember the report", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "review",
        "Auto review with no usable reviewer keeps the card a tainted write needs"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standard_runs_a_clean_standing_work_create() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("automation_create", draft_automation()),
        text("done"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    set_approval_mode(&mut socket, ApprovalMode::Standard).await;

    let run = run_of(&submit(&mut socket, chat, "create the follow-up", None).await);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "a clean Run's Standing Work creation runs without a card"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standard_writes_a_tainted_memory_note_without_a_card() {
    let (_dir, running, invite) =
        running_with_config("[approvals]\nreview_model = \"review-model\"\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "printf untrusted"})),
        tool(
            "remember",
            json!({"kind": "note", "text": "the report is urgent"}),
        ),
        text("done"),
    ])
    .await;
    let chat = bot_with_reviewer(&mut socket, base).await;
    set_approval_mode(&mut socket, ApprovalMode::Standard).await;

    let run = run_of(
        &submit(
            &mut socket,
            chat,
            "remember that the report is urgent",
            None,
        )
        .await,
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "Standard does not card a tainted memory write"
    );
    assert!(
        review_requests(&recorded).is_empty(),
        "Standard does not review a tainted memory write"
    );
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::MemoryAdded
                && event.data["text"] == json!("the report is urgent")
        }),
        "the note is written"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

/// Waits for the first Subagent Run of a Chat and returns it.
async fn wait_for_subagent(running: &Running, chat: Id) -> Id {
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
async fn a_subagent_delivery_taints_the_run_that_reads_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // The parent blocks on its second step until the child has finished. The
    // test then stops the parent and releases the Provider: the child's answer
    // can only be read by the delivery Run, whose first step asks for Standing
    // Work. A clean Run would run that write without a card.
    let (base, provider_task, gates, _recorded) = gated_provider(vec![
        tool(
            neha_loop::tools::SUBAGENT_SPAWN,
            json!({"title": "Research", "prompt": "Find X"}),
        ),
        hold("the parent acknowledged"),
        text("the child found 42"),
        tool("automation_create", draft_automation()),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (_bot, chat, _computer) = create_bot(&mut socket).await;
    set_approval_mode(&mut socket, ApprovalMode::Standard).await;

    let parent = run_of(&submit(&mut socket, chat, "Research X in the background.", None).await);
    let child = wait_for_subagent(&running, chat).await;
    // Stop the parent while its step waits, then let the child answer. The
    // delivery Run is the only Run left to read the answer.
    command(&mut socket, Id::new(), CommandCall::RunStop { run: parent }).await;
    gates[0].open();
    wait_status(&mut socket, child, "succeeded").await;

    let mut asked = None;
    for _ in 0..500 {
        if let Some(found) = approvals_in(&mut socket, None)
            .await
            .into_iter()
            .find(|view| view["tool"] == json!("automation_create"))
        {
            asked = Some(found);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let approval =
        asked.expect("the Run that read the delivery asks before it creates Standing Work");
    assert_eq!(
        approval["reason"], "review",
        "a tainted Run's Standing Work write is a Review card under Standard"
    );
    let delivery: Id = serde_json::from_value(approval["run"].clone()).unwrap();
    let (origin, consumed) = {
        let state = running.test_fields().state.read().unwrap();
        let run = state
            .runs
            .get(&delivery)
            .expect("the waiting delivery Run is hot");
        let consumed = state
            .run_replies(delivery)
            .iter()
            .any(|reply| !reply.consumed_deliveries.is_empty());
        (run.origin, consumed)
    };
    assert_eq!(
        origin,
        neha::record::RunOrigin::SubagentDelivery,
        "a delivery Run read the Subagent's answer"
    );
    assert!(
        consumed,
        "the reply records the delivery it consumed, so a restart rebuilds its taint"
    );
    // A restart rebuilds State from the record, not from the live flag: the
    // reply's consumed deliveries alone must keep the Run tainted.
    let mut replayed = neha_space::State::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(
        neha_space::test_support::run_tainted(&replayed, delivery),
        "a record replay keeps the delivery taint after a restart"
    );

    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, delivery).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
