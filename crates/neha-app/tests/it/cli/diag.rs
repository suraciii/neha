//! `neha diag run` and `neha diag chat` through the built CLI against a fake Space.

use super::*;

use neha::id::Id;

const SECRET: &str = "sk-AbCdEfGhIjKlMnOpQrStUvWx123456";

/// One RunListItem fixture for `run_trace` and `run_list` answers.
fn run_header(
    run: Id,
    chat: Id,
    bot: Id,
    status: &str,
    action_count: u32,
    reply: Option<Id>,
    error: Option<&str>,
) -> serde_json::Value {
    let mut view = json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "message": Id::new(),
        "origin": "user",
        "status": status,
        "action_count": action_count,
        "has_reasoning": false,
        "has_details": action_count > 0,
        "total_tokens": 12345,
        "model": "test-model",
        "duration_ms": 1500,
    });
    if let Some(reply) = reply {
        view["reply"] = json!(reply);
    }
    if let Some(error) = error {
        view["error"] = json!(error);
    }
    view
}

/// One Usage fixture.
fn usage_json(
    uncached_input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
) -> serde_json::Value {
    json!({
        "uncached_input": uncached_input,
        "cache_read": cache_read,
        "cache_write": cache_write,
        "output": output,
        "reasoning": 0,
        "web_search_requests": 0,
    })
}

/// One TraceStep fixture.
fn step_json(
    step: u32,
    usage: Option<serde_json::Value>,
    actions: Vec<serde_json::Value>,
) -> serde_json::Value {
    let mut view = json!({
        "step": step,
        "omitted_actions": 0,
        "actions": actions,
    });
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
    summary: &str,
    extra: serde_json::Value,
) -> serde_json::Value {
    let mut view = json!({
        "action": action,
        "tool": tool,
        "status": status,
        "summary": summary,
        "arguments": {"inlined": false, "bytes": 0},
        "output": {"inlined": false, "bytes": 0},
        "truncated": false,
        "omitted_bytes": 0,
    });
    if let (Some(base), serde_json::Value::Object(extra)) = (view.as_object_mut(), extra) {
        for (key, value) in extra {
            base.insert(key, value);
        }
    }
    view
}

/// A failed RunShowResult fixture with an error code and a secret in its error.
fn failed_run_show(run: Id, chat: Id, bot: Id) -> serde_json::Value {
    let mut shown = finished_run_view(run, Id::new());
    shown["chat"] = json!(chat);
    shown["bot"] = json!(bot);
    shown["status"] = json!("failed");
    shown["reply"] = serde_json::Value::Null;
    shown["error"] = json!(format!(
        "provider failed with Authorization: Bearer {SECRET}"
    ));
    shown["error_code"] = json!("provider_error");
    shown
}

#[tokio::test(flavor = "multi_thread")]
async fn diag_run_reports_terminal_html_and_redacted_json() {
    use neha::surface::{CommandCall, RunItemDetail, RunItemTarget};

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
                "run": run_header(run_id, chat, bot, "failed", 2, None, Some("provider failed")),
                "step_count": 2,
                "steps": [
                    step_json(
                        1,
                        Some(usage_json(1_000, 8_000, 0, 100)),
                        vec![action_json(
                            action_a,
                            "shell",
                            "failed",
                            "run shell",
                            json!({
                                "error": "exit 1",
                                "arguments": {"inlined": false, "bytes": 20},
                                "output": {"inlined": false, "bytes": 10},
                            }),
                        )],
                    ),
                    step_json(
                        2,
                        Some(usage_json(3_000, 1_000, 100, 50)),
                        vec![action_json(
                            action_b,
                            "read_file",
                            "succeeded",
                            "read file",
                            json!({
                                "arguments": {"text": "{}", "inlined": true, "bytes": 2},
                                "output": {"text": "hello", "inlined": true, "bytes": 5},
                                "truncated": true,
                                "omitted_bytes": 42,
                            }),
                        )],
                    ),
                ],
                "has_earlier": false,
                "has_later": false,
            }))
        }
        CommandCall::RunItemDetail(RunItemDetail {
            run,
            target: RunItemTarget::Action { action },
        }) if run == run_id && action == action_a => Ok(json!({
            "run": run_id,
            "action": {
                "action": action_a,
                "tool": "shell",
                "arguments": {"command": "echo secret"},
                "output": format!("token={SECRET}&x=1 and </td><script>alert(1)</script> \" onmouseover=\"x"),
                "error": "exit 1",
                "truncated": false,
                "omitted_bytes": 0,
            },
        })),
        CommandCall::RunContext { run: asked } if asked == run_id => Ok(json!({
            "run": run_id,
            "context": {
                "step": 2,
                "used": 9_000,
                "limit": 10_000,
                "fixed": 1_000,
                "memory": 1_000,
                "conversation": 5_000,
                "actions": 2_000,
            },
        })),
        CommandCall::RunShow { run: asked } if asked == run_id => {
            Ok(failed_run_show(run_id, chat, bot))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let terminal = run(&home, &credential, &["diag", "run", &run_id.to_string()]);
    assert!(
        terminal.starts_with(&format!("Run {run_id}: failed\n")),
        "{terminal}"
    );
    assert!(terminal.contains("error_code provider_error"), "{terminal}");
    assert!(terminal.contains("context: 90.0%"), "{terminal}");
    assert!(
        terminal.contains("Fixed instructions and tools: 1000"),
        "{terminal}"
    );
    assert!(
        terminal.contains("step 1: prompt 9000 tokens, cache hit 88.9%"),
        "{terminal}"
    );
    assert!(
        terminal.contains("step 2: prompt 4100 tokens, cache hit 24.4%"),
        "{terminal}"
    );
    assert!(terminal.contains("cache_hit_drop"), "{terminal}");
    assert!(terminal.contains("context_pressure_high"), "{terminal}");
    assert!(terminal.contains("output_truncated"), "{terminal}");
    assert!(terminal.contains("run_failed"), "{terminal}");
    assert!(!terminal.contains(SECRET), "{terminal}");
    assert!(terminal.contains("[redacted]"), "{terminal}");

    let report_path = directory.path().join("report.html");
    let report_text = report_path.to_str().unwrap();
    let written = run(
        &home,
        &credential,
        &["diag", "run", &run_id.to_string(), "--out", report_text],
    );
    assert!(written.contains("Wrote HTML report to"), "{written}");
    let html = std::fs::read_to_string(&report_path).unwrap();
    assert!(html.contains("<style>"), "{html}");
    for label in [
        "Fixed instructions and tools",
        "Memory",
        "Conversation and attachments",
        "Action results",
    ] {
        assert!(html.contains(label), "{label} missing from {html}");
    }
    for rule in [
        "cache_hit_drop",
        "context_pressure_high",
        "output_truncated",
        "run_failed",
    ] {
        assert!(html.contains(rule), "{rule} missing from {html}");
    }
    assert!(
        html.contains("&lt;/td&gt;&lt;script&gt;alert(1)&lt;/script&gt;"),
        "{html}"
    );
    assert!(html.contains("&quot; onmouseover=&quot;x"), "{html}");
    assert!(!html.contains("<script"), "{html}");
    assert!(!html.contains("<link"), "{html}");
    assert!(!html.contains("href=\"http"), "{html}");
    assert!(!html.contains("src=\"http"), "{html}");
    assert!(!html.contains(SECRET), "{html}");
    assert!(html.contains("[redacted]"), "{html}");

    let json_text = run(
        &home,
        &credential,
        &["diag", "run", &run_id.to_string(), "--json"],
    );
    let document: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(document["schema"], "neha-diag/1");
    assert_eq!(document["kind"], "run");
    assert_eq!(document["overview"]["run"], json!(run_id));
    assert_eq!(document["overview"]["status"], "failed");
    assert_eq!(document["overview"]["error_code"], "provider_error");
    assert_eq!(document["context"]["used"], 9_000);
    assert_eq!(document["steps"].as_array().unwrap().len(), 2);
    assert_eq!(document["actions"].as_array().unwrap().len(), 2);
    assert!(
        document["anomalies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|anomaly| anomaly["rule"] == "cache_hit_drop"),
        "{json_text}"
    );
    assert!(!json_text.contains(SECRET), "{json_text}");
    assert!(json_text.contains("[redacted]"), "{json_text}");

    let recorded = commands.lock().unwrap();
    assert!(
        recorded
            .iter()
            .any(|command| matches!(command, CommandCall::RunTrace(_)))
    );
    assert!(
        recorded
            .iter()
            .any(|command| matches!(command, CommandCall::RunItemDetail(_)))
    );
    assert!(
        recorded
            .iter()
            .any(|command| matches!(command, CommandCall::RunContext { .. }))
    );
    assert!(
        recorded
            .iter()
            .any(|command| matches!(command, CommandCall::RunShow { .. }))
    );
    drop(recorded);
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn diag_run_without_context_reports_unavailable() {
    use neha::surface::CommandCall;

    let run_id = Id::new();
    let chat = Id::new();
    let bot = Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::RunTrace(request) if request.run == run_id => Ok(json!({
            "run": run_header(run_id, chat, bot, "succeeded", 0, None, None),
            "step_count": 0,
            "steps": [],
            "has_earlier": false,
            "has_later": false,
        })),
        CommandCall::RunContext { run: asked } if asked == run_id => Ok(json!({
            "run": run_id,
            "context": null,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);

    let terminal = run(&home, &credential, &["diag", "run", &run_id.to_string()]);
    assert!(terminal.contains("context unavailable"), "{terminal}");
    assert!(terminal.contains("empty_finish"), "{terminal}");

    let report_path = directory.path().join("report.html");
    run(
        &home,
        &credential,
        &[
            "diag",
            "run",
            &run_id.to_string(),
            "--out",
            report_path.to_str().unwrap(),
        ],
    );
    let html = std::fs::read_to_string(&report_path).unwrap();
    assert!(html.contains("context unavailable"), "{html}");
    assert!(html.contains("empty_finish"), "{html}");
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn diag_chat_lists_recent_runs_and_summarizes_anomalies() {
    use neha::surface::CommandCall;

    let chat = Id::new();
    let bot = Id::new();
    let run_a = Id::new();
    let run_b = Id::new();
    let action_a = Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::RunList(list) => {
            assert_eq!(list.chat, Some(chat));
            assert_eq!(list.limit, Some(5));
            assert_eq!(list.bot, None);
            assert_eq!(list.thread, None);
            assert_eq!(list.before_seq, None);
            Ok(json!({
                "runs": [
                    run_header(run_a, chat, bot, "failed", 1, None, Some("boom")),
                    run_header(run_b, chat, bot, "succeeded", 0, None, None),
                ],
            }))
        }
        CommandCall::RunTrace(request) if request.run == run_a => Ok(json!({
            "run": run_header(run_a, chat, bot, "failed", 1, None, Some("boom")),
            "step_count": 1,
            "steps": [
                step_json(
                    1,
                    Some(usage_json(1_000, 0, 0, 10)),
                    vec![action_json(
                        action_a,
                        "shell",
                        "failed",
                        "run shell",
                        json!({
                            "error": "boom",
                            "arguments": {"text": "{}", "inlined": true, "bytes": 2},
                            "output": {
                                "text": format!("failed with token={SECRET}"),
                                "inlined": true,
                                "bytes": 40,
                            },
                        }),
                    )],
                ),
            ],
            "has_earlier": false,
            "has_later": false,
        })),
        CommandCall::RunTrace(request) if request.run == run_b => Ok(json!({
            "run": run_header(run_b, chat, bot, "succeeded", 0, None, None),
            "step_count": 1,
            "steps": [step_json(1, None, Vec::new())],
            "has_earlier": false,
            "has_later": false,
        })),
        CommandCall::RunContext { run: asked } if asked == run_a || asked == run_b => Ok(json!({
            "run": asked,
            "context": null,
        })),
        CommandCall::RunShow { run: asked } if asked == run_a => {
            Ok(failed_run_show(run_a, chat, bot))
        }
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
        &["diag", "chat", &chat.to_string(), "--limit", "5"],
    );
    assert!(
        terminal.starts_with(&format!("Chat {chat}: 2 run(s) (limit 5)\n")),
        "{terminal}"
    );
    assert!(terminal.contains("run_failed=1"), "{terminal}");
    assert!(terminal.contains("missing_step_usage=1"), "{terminal}");
    assert!(
        terminal.contains(&format!("Run {run_a}: failed")),
        "{terminal}"
    );
    assert!(
        terminal.contains(&format!("Run {run_b}: succeeded")),
        "{terminal}"
    );
    assert!(!terminal.contains(SECRET), "{terminal}");
    assert!(terminal.contains("[redacted]"), "{terminal}");

    let report_path = directory.path().join("chat.html");
    let written = run(
        &home,
        &credential,
        &[
            "diag",
            "chat",
            &chat.to_string(),
            "--limit",
            "5",
            "--out",
            report_path.to_str().unwrap(),
        ],
    );
    assert!(written.contains("Wrote HTML report to"), "{written}");
    let html = std::fs::read_to_string(&report_path).unwrap();
    assert!(html.contains("Chat overview"), "{html}");
    assert!(html.contains("Chat anomalies"), "{html}");
    assert!(html.contains(&run_a.to_string()), "{html}");
    assert!(html.contains(&run_b.to_string()), "{html}");
    assert!(html.contains("run_failed"), "{html}");
    assert!(html.contains("missing_step_usage"), "{html}");
    assert_eq!(html.matches("<article class=\"run\">").count(), 2);
    assert!(!html.contains("<script"), "{html}");
    assert!(!html.contains("<link"), "{html}");
    assert!(!html.contains("href=\"http"), "{html}");
    assert!(!html.contains("src=\"http"), "{html}");
    assert!(!html.contains(SECRET), "{html}");
    assert!(html.contains("[redacted]"), "{html}");

    let json_text = run(
        &home,
        &credential,
        &["diag", "chat", &chat.to_string(), "--limit", "5", "--json"],
    );
    let document: serde_json::Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(document["schema"], "neha-diag/1");
    assert_eq!(document["kind"], "chat");
    assert_eq!(document["overview"]["chat"], json!(chat));
    assert_eq!(document["overview"]["run_count"], 2);
    assert_eq!(document["overview"]["limit"], 5);
    assert_eq!(document["overview"]["failed_count"], 1);
    assert_eq!(document["overview"]["anomaly_counts"]["run_failed"], 1);
    assert_eq!(
        document["overview"]["anomaly_counts"]["missing_step_usage"],
        1
    );
    assert_eq!(document["runs"].as_array().unwrap().len(), 2);
    assert_eq!(document["anomalies"].as_array().unwrap().len(), 2);
    let first_run = &document["runs"][0];
    for key in ["overview", "context", "steps", "anomalies", "actions"] {
        assert!(
            first_run.get(key).is_some(),
            "{key} missing from the Run document in {json_text}"
        );
    }
    assert!(!json_text.contains(SECRET), "{json_text}");
    assert!(json_text.contains("[redacted]"), "{json_text}");

    let recorded = commands.lock().unwrap();
    assert_eq!(
        recorded
            .iter()
            .filter(|command| matches!(command, CommandCall::RunList(_)))
            .count(),
        3
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|command| matches!(command, CommandCall::RunTrace(_)))
            .count(),
        6
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|command| matches!(command, CommandCall::RunContext { .. }))
            .count(),
        6
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|command| matches!(command, CommandCall::RunShow { .. }))
            .count(),
        3
    );
    drop(recorded);
    space.abort();
}
