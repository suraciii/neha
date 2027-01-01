//! `neha run diag` through the built CLI against a fake Space.

use super::*;

use neha::id::Id;

const CANARY_RUN_ERROR: &str = "CANARY_RUN_ERROR";
const CANARY_SUMMARY: &str = "CANARY_ACTION_SUMMARY";
const CANARY_RESULT_HINT: &str = "CANARY_RESULT_HINT";
const CANARY_ARGUMENTS: &str = "CANARY_ARGUMENTS";
const CANARY_OUTPUT: &str = "CANARY_ACTION_OUTPUT";
const CANARIES: &[&str] = &[
    CANARY_RUN_ERROR,
    CANARY_SUMMARY,
    CANARY_RESULT_HINT,
    CANARY_ARGUMENTS,
    CANARY_OUTPUT,
];

/// One RunListItem fixture for `run_trace` and `run_list` answers.
fn run_header(run: Id, chat: Id, bot: Id, status: &str, action_count: u32) -> serde_json::Value {
    json!({
        "run": run, "chat": chat, "bot": bot, "message": Id::new(), "origin": "user",
        "status": status, "action_count": action_count, "has_reasoning": false,
        "has_details": action_count > 0, "total_tokens": 12345, "model": "test-model",
        "duration_ms": 1500, "error": CANARY_RUN_ERROR
    })
}

/// One Usage fixture.
fn usage_json(
    uncached_input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
) -> serde_json::Value {
    json!({
        "uncached_input": uncached_input, "cache_read": cache_read, "cache_write": cache_write,
        "output": output, "reasoning": 0, "web_search_requests": 0
    })
}

/// One TraceStep fixture.
fn step_json(
    step: u32,
    usage: Option<serde_json::Value>,
    actions: Vec<serde_json::Value>,
) -> serde_json::Value {
    let mut view = json!({"step": step, "omitted_actions": 0, "actions": actions});
    if let Some(usage) = usage {
        view["usage"] = usage;
    }
    view
}

/// One TraceAction fixture.
fn action_json(
    action: Id,
    tool: &str,
    status: &str,
    extra: serde_json::Value,
) -> serde_json::Value {
    let mut view = json!({
        "action": action, "tool": tool, "status": status, "summary": CANARY_SUMMARY,
        "result_hint": CANARY_RESULT_HINT,
        "arguments": {"text": CANARY_ARGUMENTS, "inlined": true, "bytes": 17},
        "output": {"text": CANARY_OUTPUT, "inlined": true, "bytes": 19},
        "truncated": false, "omitted_bytes": 0
    });
    if let (Some(base), serde_json::Value::Object(extra)) = (view.as_object_mut(), extra) {
        base.extend(extra);
    }
    view
}

#[tokio::test(flavor = "multi_thread")]
async fn run_diag_reports_terminal_json_and_never_fetches_action_bodies() {
    use neha::surface::CommandCall;

    let run_id = Id::new();
    let chat = Id::new();
    let bot = Id::new();
    let action_a = Id::new();
    let action_b = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::RunTrace(request) if request.run == run_id => {
            assert!(request.include_internal);
            assert_eq!(
                request.direction,
                Some(neha::surface::TraceDirection::Forward)
            );
            assert_eq!(request.limit, Some(30));
            Ok(json!({
                "run": run_header(run_id, chat, bot, "failed", 2),
                "step_count": 2,
                "steps": [
                    step_json(
                        1,
                        Some(usage_json(1_000, 8_000, 0, 100)),
                        vec![action_json(action_a, "shell", "failed", json!({"error": "exit 1"}))],
                    ),
                    step_json(
                        2,
                        Some(usage_json(3_000, 1_000, 100, 50)),
                        vec![action_json(action_b, "shell", "failed", json!({}))],
                    ),
                ],
                "has_earlier": false, "has_later": false
            }))
        }
        CommandCall::RunContext { run: asked } if asked == run_id => Ok(json!({
            "run": run_id,
            "context": {
                "step": 2, "used": 9_000, "limit": 10_000, "fixed": 1_000,
                "memory": 1_000, "conversation": 5_000, "actions": 2_000
            }
        })),
        CommandCall::RunItemDetail(_) | CommandCall::RunShow { .. } => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space must not receive {command:?}"),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let terminal = run(&home, &credential, &["run", "diag", &run_id.to_string()]);
    assert!(
        terminal.starts_with(&format!("Run {run_id}: failed\n")),
        "{terminal}"
    );
    assert!(
        terminal.contains("model test-model · duration 1.5s · 12345 tokens · 2 actions · 2 steps"),
        "{terminal}"
    );
    assert!(
        terminal.contains("context: 90.0% (used 9000 / limit 10000, step 2)"),
        "{terminal}"
    );
    assert!(
        terminal.contains("Fixed instructions and tools: 1000 (11.1%)"),
        "{terminal}"
    );
    assert!(
        terminal
            .contains("step 1: prompt 9000 tokens, cache hit 88.9%, output 100 tokens, 1 actions"),
        "{terminal}"
    );
    assert!(
        terminal
            .contains("step 2: prompt 4100 tokens, cache hit 24.4%, output 50 tokens, 1 actions"),
        "{terminal}"
    );
    assert!(terminal.contains("cache_hit_drop"), "{terminal}");
    assert!(terminal.contains("context_pressure_high"), "{terminal}");
    assert!(terminal.contains("repeated_tool_error"), "{terminal}");

    let json_text = run(
        &home,
        &credential,
        &["run", "diag", &run_id.to_string(), "--json"],
    );
    let document: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(document["schema"], "neha-run-diag/1");
    assert_eq!(document["kind"], "run");
    assert_eq!(document["overview"]["run"], json!(run_id));
    assert_eq!(document["overview"]["status"], "failed");
    assert_eq!(document["overview"]["step_count"], 2);
    assert!(document["overview"].get("error").is_none());
    assert!(document["overview"].get("error_code").is_none());
    assert!(document.get("actions").is_none());
    assert_eq!(document["context"]["used"], 9_000);
    assert_eq!(document["steps"][0]["cache_hit_percent"], 88.9);
    assert_eq!(document["steps"][1]["prompt_tokens"], 4_100);
    let rules: Vec<&str> = document["anomalies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|anomaly| anomaly["rule"].as_str().unwrap())
        .collect();
    for rule in [
        "cache_hit_drop",
        "context_pressure_high",
        "repeated_tool_error",
    ] {
        assert!(rules.contains(&rule), "{rule} missing from {json_text}");
    }
    for forbidden in ["arguments", "error", "error_code", "result_hint"] {
        assert!(
            !json_text.contains(&format!("\"{forbidden}\"")),
            "{forbidden} leaked in {json_text}"
        );
    }
    assert_eq!(json_text.matches("\"output\":").count(), 2, "{json_text}");
    assert!(!json_text.contains("\"output\": \""), "{json_text}");
    for secret in CANARIES.iter().copied().chain(["exit 1"]) {
        assert!(!terminal.contains(secret), "{secret} leaked in {terminal}");
        assert!(
            !json_text.contains(secret),
            "{secret} leaked in {json_text}"
        );
    }

    let recorded = commands.lock().unwrap();
    assert!(
        recorded
            .iter()
            .any(|command| matches!(command, CommandCall::RunTrace(_)))
    );
    assert!(
        recorded
            .iter()
            .any(|command| matches!(command, CommandCall::RunContext { .. }))
    );
    assert!(!recorded.iter().any(|command| matches!(
        command,
        CommandCall::RunItemDetail(_) | CommandCall::RunShow { .. }
    )));
    drop(recorded);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn run_diag_chat_lists_recent_runs_and_aggregates_anomalies() {
    use neha::surface::CommandCall;

    let chat = Id::new();
    let bot = Id::new();
    let run_a = Id::new();
    let run_b = Id::new();
    let action = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::RunList(list) => {
            assert_eq!(list.chat, Some(chat));
            assert_eq!(list.limit, Some(5));
            assert_eq!(list.bot, None);
            assert_eq!(list.thread, None);
            assert_eq!(list.before_seq, None);
            Ok(json!({"runs": [
                run_header(run_a, chat, bot, "failed", 2),
                run_header(run_b, chat, bot, "succeeded", 0),
            ]}))
        }
        CommandCall::RunTrace(request) if request.run == run_a => Ok(json!({
            "run": run_header(run_a, chat, bot, "failed", 2),
            "step_count": 1,
            "steps": [step_json(1, Some(usage_json(1_000, 0, 0, 10)), vec![
                action_json(action, "shell", "failed", json!({"error": "boom"})),
                action_json(Id::new(), "shell", "failed", json!({})),
            ])],
            "has_earlier": false, "has_later": false
        })),
        CommandCall::RunTrace(request) if request.run == run_b => Ok(json!({
            "run": run_header(run_b, chat, bot, "succeeded", 0),
            "step_count": 0,
            "steps": [],
            "has_earlier": false, "has_later": false
        })),
        CommandCall::RunContext { run: asked } if asked == run_a || asked == run_b => {
            Ok(json!({"run": asked, "context": null}))
        }
        CommandCall::RunItemDetail(_) | CommandCall::RunShow { .. } => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space must not receive {command:?}"),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let terminal = run(
        &home,
        &credential,
        &["run", "diag", "--chat", &chat.to_string(), "--limit", "5"],
    );
    assert!(
        terminal.starts_with(&format!("Chat {chat}: 2 run(s) (limit 5)\n")),
        "{terminal}"
    );
    assert!(
        terminal.contains("anomalies: 2 (empty_finish=1, repeated_tool_error=1)"),
        "{terminal}"
    );
    assert!(
        terminal.contains(&format!("Run {run_a}: failed")),
        "{terminal}"
    );
    assert!(
        terminal.contains(&format!("Run {run_b}: succeeded")),
        "{terminal}"
    );
    assert!(terminal.contains("context unavailable"), "{terminal}");
    assert!(terminal.contains("empty_finish"), "{terminal}");
    assert!(terminal.contains("repeated_tool_error"), "{terminal}");

    let json_text = run(
        &home,
        &credential,
        &[
            "run",
            "diag",
            "--chat",
            &chat.to_string(),
            "--limit",
            "5",
            "--json",
        ],
    );
    let document: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(document["schema"], "neha-run-diag/1");
    assert_eq!(document["kind"], "chat");
    assert_eq!(document["overview"]["chat"], json!(chat));
    assert_eq!(document["overview"]["limit"], 5);
    assert_eq!(document["overview"]["run_count"], 2);
    assert_eq!(document["overview"]["failed_count"], 1);
    assert_eq!(document["overview"]["anomaly_counts"]["empty_finish"], 1);
    assert_eq!(
        document["overview"]["anomaly_counts"]["repeated_tool_error"],
        1
    );
    assert_eq!(document["runs"].as_array().unwrap().len(), 2);
    assert_eq!(document["anomalies"].as_array().unwrap().len(), 2);
    assert!(document["runs"][0].get("actions").is_none());
    assert!(document["runs"][1].get("actions").is_none());
    for forbidden in ["arguments", "error", "error_code", "result_hint"] {
        assert!(
            !json_text.contains(&format!("\"{forbidden}\"")),
            "{forbidden} leaked in {json_text}"
        );
    }
    for secret in CANARIES.iter().copied().chain(["boom"]) {
        assert!(!terminal.contains(secret), "{secret} leaked in {terminal}");
        assert!(
            !json_text.contains(secret),
            "{secret} leaked in {json_text}"
        );
    }

    let recorded = commands.lock().unwrap();
    assert_eq!(
        recorded
            .iter()
            .filter(|command| matches!(command, CommandCall::RunList(_)))
            .count(),
        2
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|command| matches!(command, CommandCall::RunTrace(_)))
            .count(),
        4
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|command| matches!(command, CommandCall::RunContext { .. }))
            .count(),
        4
    );
    assert!(!recorded.iter().any(|command| matches!(
        command,
        CommandCall::RunItemDetail(_) | CommandCall::RunShow { .. }
    )));
    drop(recorded);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn run_diag_chat_defaults_to_ten_and_reports_missing_usage() {
    use neha::surface::CommandCall;

    let chat = Id::new();
    let bot = Id::new();
    let run_id = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::RunList(list) => {
            assert_eq!(list.chat, Some(chat));
            assert_eq!(list.limit, Some(10));
            assert_eq!(list.bot, None);
            assert_eq!(list.thread, None);
            assert_eq!(list.before_seq, None);
            Ok(json!({"runs": [run_header(run_id, chat, bot, "succeeded", 0)]}))
        }
        CommandCall::RunTrace(request) if request.run == run_id => Ok(json!({
            "run": run_header(run_id, chat, bot, "succeeded", 0),
            "step_count": 1,
            "steps": [step_json(1, None, Vec::new())],
            "has_earlier": false, "has_later": false
        })),
        CommandCall::RunContext { run: asked } if asked == run_id => {
            Ok(json!({"run": asked, "context": null}))
        }
        CommandCall::RunItemDetail(_) | CommandCall::RunShow { .. } => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space must not receive {command:?}"),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let terminal = run(
        &home,
        &credential,
        &["run", "diag", "--chat", &chat.to_string()],
    );
    assert!(
        terminal.starts_with(&format!("Chat {chat}: 1 run(s) (limit 10)\n")),
        "{terminal}"
    );
    assert!(terminal.contains("usage missing (0 actions)"), "{terminal}");
    let json_text = run(
        &home,
        &credential,
        &["run", "diag", "--chat", &chat.to_string(), "--json"],
    );
    let document: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(document["overview"]["limit"], 10);
    assert_eq!(document["runs"][0]["steps"][0]["usage_missing"], true);
    assert!(
        document["runs"][0]["steps"][0]["cache_hit_percent"].is_null(),
        "{json_text}"
    );
    for secret in CANARIES.iter().copied() {
        assert!(!terminal.contains(secret), "{secret} leaked in {terminal}");
        assert!(
            !json_text.contains(secret),
            "{secret} leaked in {json_text}"
        );
    }
    let recorded = commands.lock().unwrap();
    assert_eq!(
        recorded
            .iter()
            .filter(|command| matches!(command, CommandCall::RunList(_)))
            .count(),
        2
    );
    drop(recorded);
    space.abort();
}
