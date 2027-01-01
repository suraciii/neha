use clap::Parser as _;
use neha::id::Id;
use neha::model::{WebActivityRecord, WebSource};
use neha::record::{ActionStatus, RunOrigin, RunStatus};
use neha::surface::{
    RunContextBreakdown, RunListItem, TraceAction, TraceReasoning, TraceStep, TraceText,
};
use neha::usage::Usage;
use serde_json::{Value, json};

use super::super::RunCommand;
use super::*;
use crate::cli::{Cli, Top};

const CANARIES: &[&str] = &[
    "CANARY_RUN_ERROR",
    "CANARY_TITLE",
    "CANARY_CONVERSATION",
    "CANARY_STEP_LABEL",
    "CANARY_COMPUTER",
    "CANARY_ARGUMENTS",
    "CANARY_OUTPUT",
    "CANARY_SUMMARY",
    "CANARY_RESULT_HINT",
    "CANARY_ACTION_ERROR",
    "CANARY_IMAGE",
    "CANARY_REASONING_PREVIEW",
    "CANARY_REASONING_TEXT",
    "CANARY_QUERY",
    "CANARY_URL",
    "CANARY_SOURCE_TITLE",
    "CANARY_SOURCE_URL",
    "CANARY_SNIPPET",
];

fn fixture<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("the fixture fits its type")
}

fn parse(args: &[&str]) -> Top {
    Cli::try_parse_from(args).unwrap().command
}

fn usage(prompt: u64, cache_read: u64) -> Usage {
    usage_full(prompt.saturating_sub(cache_read), cache_read, 0, 0)
}

fn usage_full(uncached_input: u64, cache_read: u64, cache_write: u64, output: u64) -> Usage {
    fixture(json!({
        "uncached_input": uncached_input, "cache_read": cache_read,
        "cache_write": cache_write, "output": output, "reasoning": 0
    }))
}

fn run_item(status: RunStatus) -> RunListItem {
    fixture(json!({
        "run": Id::new(), "chat": Id::new(), "bot": Id::new(), "message": Id::new(),
        "origin": "user", "status": status, "action_count": 0,
        "has_reasoning": false, "has_details": false, "total_tokens": 0
    }))
}

fn trace_action(tool: &str, status: ActionStatus) -> TraceAction {
    fixture(json!({
        "action": Id::new(), "tool": tool, "status": status, "summary": tool,
        "arguments": {"inlined": false, "bytes": 0},
        "output": {"inlined": false, "bytes": 0},
        "truncated": false, "omitted_bytes": 0
    }))
}

fn trace_step(step: u32, actions: Vec<TraceAction>, usage: Option<Usage>) -> TraceStep {
    fixture(json!({"step": step, "omitted_actions": 0, "actions": actions, "usage": usage}))
}

fn context(used: u64, limit: u32) -> RunContextBreakdown {
    fixture(json!({
        "step": 2, "used": used, "limit": limit, "fixed": 1000,
        "memory": 1000, "conversation": 5000, "actions": 2000
    }))
}

fn diag(args: &[&str]) -> (Option<Id>, Option<Id>, Option<u32>, bool) {
    let Top::Run { command } = parse(args) else {
        panic!("run diag did not parse");
    };
    match command {
        RunCommand::Diag {
            run,
            chat,
            limit,
            json,
        } => (run, chat, limit, json),
        _ => panic!("run diag did not parse"),
    }
}

#[test]
fn run_diag_parses_one_target_and_rejects_conflicts_and_bad_limits() {
    let run = Id::new();
    let chat = Id::new();
    let run_text = run.to_string();
    let chat_text = chat.to_string();
    let parsed = diag(&["neha", "run", "diag", &run_text]);
    assert_eq!(parsed, (Some(run), None, None, false));
    let parsed = diag(&[
        "neha", "run", "diag", "--chat", &chat_text, "--limit", "5", "--json",
    ]);
    assert_eq!(parsed, (None, Some(chat), Some(5), true));
    let parsed = diag(&["neha", "run", "diag", "--chat", &chat_text]);
    assert_eq!(parsed, (None, Some(chat), None, false));
    let parsed = diag(&["neha", "run", "diag", "--chat", &chat_text, "--limit", "1"]);
    assert_eq!(parsed, (None, Some(chat), Some(1), false));
    let parsed = diag(&["neha", "run", "diag", "--chat", &chat_text, "--limit", "50"]);
    assert_eq!(parsed, (None, Some(chat), Some(50), false));
    for bad in [
        &["neha", "run", "diag"][..],
        &["neha", "run", "diag", &run_text, "--chat", &chat_text][..],
        &["neha", "run", "diag", &run_text, "--limit", "5"][..],
        &["neha", "run", "diag", "--chat", &chat_text, "--limit", "0"][..],
        &["neha", "run", "diag", "--chat", &chat_text, "--limit", "51"][..],
    ] {
        assert!(Cli::try_parse_from(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn unfinished_action_flags_only_terminal_runs() {
    let mut running_action = trace_action("read_file", ActionStatus::Failed);
    running_action.in_progress = Some(true);
    let running_id = running_action.action;
    let unknown = trace_action("shell", ActionStatus::Unknown);
    let unknown_id = unknown.action;
    let steps = [trace_step(1, vec![unknown, running_action], None)];
    let failed = run_item(RunStatus::Failed);
    let found = unfinished_actions(&failed, &steps);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].rule, "unfinished_action");
    assert_eq!(found[0].step, Some(1));
    assert_eq!(found[0].action, Some(unknown_id));
    assert!(found[0].summary.contains("unknown"));
    assert_eq!(found[1].rule, "unfinished_action");
    assert_eq!(found[1].step, Some(1));
    assert_eq!(found[1].action, Some(running_id));
    assert!(found[1].summary.contains("in_progress"));
    assert!(unfinished_actions(&run_item(RunStatus::Running), &steps).is_empty());
    let done_action = trace_action("shell", ActionStatus::Succeeded);
    let done = trace_step(1, vec![done_action], None);
    assert!(unfinished_actions(&failed, &[done]).is_empty());

    // Restart-closed Unknown actions are expected history on a succeeded Run,
    // but an in-progress marker or an ordinary Unknown still flags.
    let succeeded_run = run_item(RunStatus::Succeeded);
    let mut tier1 = trace_action("read_file", ActionStatus::Unknown);
    tier1.error = Some(RESTART_UNKNOWN_TIER1_MARKER.to_owned());
    let mut tier2 = trace_action("shell", ActionStatus::Unknown);
    tier2.error = Some(format!("{RESTART_UNKNOWN_TIER2_MARKER}\nprotocol"));
    let closed = trace_step(1, vec![tier1, tier2], None);
    assert!(unfinished_actions(&succeeded_run, &[closed]).is_empty());

    let mut still_running = trace_action("shell", ActionStatus::Unknown);
    still_running.in_progress = Some(true);
    still_running.error = Some(RESTART_UNKNOWN_TIER2_MARKER.to_owned());
    let mut ordinary = trace_action("shell", ActionStatus::Unknown);
    ordinary.error = Some("the Computer went offline".to_owned());
    let flagged = trace_step(1, vec![still_running, ordinary], None);
    assert_eq!(unfinished_actions(&succeeded_run, &[flagged]).len(), 2);

    // The marker on a server-bound tool is not a Space restart closure.
    let mut server_marker = trace_action("mcp__server__tool", ActionStatus::Unknown);
    server_marker.server = Some(Id::new());
    server_marker.error = Some(RESTART_UNKNOWN_TIER2_MARKER.to_owned());
    let server_flagged = trace_step(1, vec![server_marker], None);
    assert_eq!(
        unfinished_actions(&succeeded_run, &[server_flagged]).len(),
        1
    );
}

#[test]
fn cache_hit_drop_uses_exact_forty_point_threshold_and_4096_floor() {
    let run = run_item(RunStatus::Succeeded);
    let step = |number, usage| trace_step(number, vec![], Some(usage));
    let drops = |prev: u64, curr: u64, prompt: u64| {
        cache_hit_drops(
            &run,
            &[step(1, usage(10_000, prev)), step(2, usage(prompt, curr))],
        )
    };
    let exact = drops(8_000, 4_000, 10_000);
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].rule, "cache_hit_drop");
    assert_eq!(exact[0].step, Some(2));
    assert!(exact[0].summary.contains("80.0%") && exact[0].summary.contains("40.0%"));
    assert!(drops(8_000, 4_010, 10_000).is_empty());
    assert!(drops(4_000, 8_000, 10_000).is_empty());
    assert!(drops(8_000, 0, 4_095).is_empty());
    assert_eq!(drops(8_000, 0, 4_096).len(), 1);
    let zero_previous = [step(1, usage(0, 0)), step(2, usage(4_096, 0))];
    assert!(cache_hit_drops(&run, &zero_previous).is_empty());
    let missing_usage = [
        step(1, usage(10_000, 8_000)),
        trace_step(2, vec![], None),
        step(3, usage(10_000, 0)),
    ];
    assert!(cache_hit_drops(&run, &missing_usage).is_empty());
    let cache_write_counts = [
        step(1, usage_full(0, 8_000, 2_000, 0)),
        step(2, usage_full(3_000, 0, 1_096, 0)),
    ];
    let found = cache_hit_drops(&run, &cache_write_counts);
    assert_eq!(found.len(), 1);
    assert!(found[0].summary.contains("4096 prompt tokens"));
}

#[test]
fn context_pressure_high_requires_85_percent_and_a_limit() {
    let run = run_item(RunStatus::Succeeded);
    let high = context_pressure_high(&run, Some(&context(850, 1000))).expect("85% reports");
    assert_eq!(high.rule, "context_pressure_high");
    assert!(high.summary.contains("85.0%"));
    assert!(context_pressure_high(&run, Some(&context(849, 1000))).is_none());
    assert!(context_pressure_high(&run, Some(&context(0, 0))).is_none());
    assert!(context_pressure_high(&run, None).is_none());
}

#[test]
fn repeated_tool_errors_count_consecutive_failures_per_tool() {
    let run = run_item(RunStatus::Failed);
    let failed = |tool| trace_action(tool, ActionStatus::Failed);
    let ok = |tool| trace_action(tool, ActionStatus::Succeeded);
    let errors = |actions| repeated_tool_errors(&run, &[trace_step(1, actions, None)]);
    let found = errors(vec![failed("shell"), failed("shell")]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].rule, "repeated_tool_error");
    assert!(found[0].summary.contains("2 times"));
    assert!(errors(vec![failed("shell")]).is_empty());
    assert!(errors(vec![failed("shell"), ok("shell"), failed("shell")]).is_empty());
    assert!(errors(vec![failed("shell"), failed("read_file")]).is_empty());
    let interleaved = errors(vec![failed("shell"), ok("read_file"), failed("shell")]);
    assert_eq!(interleaved.len(), 1);
    let mut errored = trace_action("shell", ActionStatus::Succeeded);
    errored.error = Some("boom".to_owned());
    assert_eq!(errors(vec![failed("shell"), errored]).len(), 1);
    let timed_out = trace_action("shell", ActionStatus::TimedOut);
    assert_eq!(errors(vec![failed("shell"), timed_out]).len(), 1);
    let flushed = repeated_tool_errors(
        &run,
        &[
            trace_step(
                1,
                vec![
                    failed("shell"),
                    failed("shell"),
                    ok("shell"),
                    failed("shell"),
                ],
                None,
            ),
            trace_step(2, vec![failed("shell")], None),
        ],
    );
    assert_eq!(flushed.len(), 2);
    assert!(flushed[0].summary.contains("steps 1..1"));
    assert!(flushed[1].summary.contains("steps 1..2"));
    let unknown = trace_action("shell", ActionStatus::Unknown);
    assert!(errors(vec![failed("shell"), unknown]).is_empty());
    let unknown_after = errors(vec![
        failed("shell"),
        failed("shell"),
        trace_action("shell", ActionStatus::Unknown),
    ]);
    assert_eq!(unknown_after.len(), 1);
    let mut open = trace_action("shell", ActionStatus::Unknown);
    open.in_progress = Some(true);
    assert!(errors(vec![failed("shell"), open]).is_empty());
    let mut closed = trace_action("shell", ActionStatus::Unknown);
    closed.error = Some(RESTART_UNKNOWN_TIER2_MARKER.to_owned());
    assert!(errors(vec![closed.clone(), closed.clone(), closed.clone()]).is_empty());
    let mut server_closed = closed;
    server_closed.server = Some(Id::new());
    assert_eq!(
        errors(vec![
            server_closed.clone(),
            server_closed.clone(),
            server_closed
        ])
        .len(),
        1,
        "a server-bound marker is not exempt from repeated tool errors"
    );
}

#[test]
fn empty_finish_requires_main_succeeded_run_without_steps_actions_or_reply() {
    let main = run_item(RunStatus::Succeeded);
    let found = empty_finish(&main, 0, &[]).expect("empty finish reports");
    assert_eq!(found.rule, "empty_finish");
    let mut subagent = run_item(RunStatus::Succeeded);
    subagent.origin = RunOrigin::Subagent;
    assert!(empty_finish(&subagent, 0, &[]).is_none());
    let mut replied = run_item(RunStatus::Succeeded);
    replied.reply = Some(Id::new());
    assert!(empty_finish(&replied, 0, &[]).is_none());
    let mut acted = run_item(RunStatus::Succeeded);
    acted.action_count = 1;
    assert!(empty_finish(&acted, 0, &[]).is_none());
    assert!(empty_finish(&main, 1, &[]).is_none());
    assert!(empty_finish(&main, 0, &[trace_step(1, vec![], None)]).is_none());
    assert!(empty_finish(&run_item(RunStatus::Failed), 0, &[]).is_none());
}

fn sentinel_run() -> RunListItem {
    let mut run = run_item(RunStatus::Failed);
    run.title = Some("CANARY_TITLE".to_owned());
    run.conversation_name = Some("CANARY_CONVERSATION".to_owned());
    run.current_step_label = Some("CANARY_STEP_LABEL".to_owned());
    run.computer_name = Some("CANARY_COMPUTER".to_owned());
    run.error = Some("CANARY_RUN_ERROR".to_owned());
    run.model = Some("test-model".to_owned());
    run.action_count = 2;
    run.total_tokens = 1234;
    run.duration_ms = Some(1500);
    run
}

fn sentinel_action(tool: &str, status: ActionStatus) -> TraceAction {
    let mut action = trace_action(tool, status);
    action.summary = "CANARY_SUMMARY".to_owned();
    action.result_hint = Some("CANARY_RESULT_HINT".to_owned());
    action.arguments = TraceText {
        text: Some("CANARY_ARGUMENTS".to_owned()),
        inlined: true,
        bytes: 16,
    };
    action.output = TraceText {
        text: Some("CANARY_OUTPUT".to_owned()),
        inlined: true,
        bytes: 13,
    };
    action.error = Some("CANARY_ACTION_ERROR".to_owned());
    action.image = Some("CANARY_IMAGE".to_owned());
    action.exit_code = Some(7);
    action.truncated = true;
    action.omitted_bytes = 42;
    action
}

fn sentinel_steps() -> Vec<TraceStep> {
    let mut first = trace_step(
        1,
        vec![
            sentinel_action("shell", ActionStatus::Failed),
            sentinel_action("read_file", ActionStatus::Unknown),
        ],
        Some(usage_full(1_000, 8_000, 0, 100)),
    );
    first.reasoning = Some(TraceReasoning {
        provided: true,
        redacted: false,
        preview: Some("CANARY_REASONING_PREVIEW".to_owned()),
        text: Some("CANARY_REASONING_TEXT".to_owned()),
        inlined: true,
        bytes: 22,
        omitted_bytes: 0,
    });
    let mut activity = WebActivityRecord::search(
        vec!["CANARY_QUERY".to_owned()],
        vec![WebSource::new(
            "CANARY_SOURCE_TITLE",
            "CANARY_SOURCE_URL",
            Some("CANARY_SNIPPET".to_owned()),
        )],
    );
    activity.url = Some("CANARY_URL".to_owned());
    first.web_activities = vec![activity];
    let second = trace_step(
        2,
        vec![sentinel_action("shell", ActionStatus::Failed)],
        Some(usage_full(3_000, 1_000, 100, 50)),
    );
    vec![first, second]
}

fn assert_metadata_only(value: &Value, path: &[&str]) {
    match value {
        Value::String(text) => {
            for canary in CANARIES {
                assert!(
                    !text.contains(canary),
                    "{canary} leaked at {path:?}: {text}"
                );
            }
        }
        Value::Object(map) => {
            for (key, child) in map {
                match key.as_str() {
                    "arguments" | "error" | "error_code" | "result_hint" => {
                        panic!("forbidden key {key} at {path:?}");
                    }
                    "actions" => {
                        assert_eq!(path.last().copied(), Some("context"), "actions at {path:?}");
                        assert!(child.is_number(), "context.actions must be numeric");
                    }
                    "summary" => {
                        assert_eq!(
                            path.last().copied(),
                            Some("anomalies"),
                            "summary at {path:?}"
                        );
                        assert!(child.is_string(), "anomaly summary must be a string");
                    }
                    "output" => {
                        assert_eq!(path.last().copied(), Some("steps"), "output at {path:?}");
                        assert!(child.is_number(), "steps.output must be numeric");
                    }
                    _ => {}
                }
                let mut next = path.to_vec();
                next.push(key);
                assert_metadata_only(child, &next);
            }
        }
        Value::Array(items) => {
            for item in items {
                assert_metadata_only(item, path);
            }
        }
        _ => {}
    }
}

#[test]
fn json_documents_stay_metadata_only() {
    let run = sentinel_run();
    let steps = sentinel_steps();
    let report = build_run_report(&run, 2, &steps, Some(context(9000, 10000)));
    let run_doc = RunDocument {
        schema: DIAG_SCHEMA,
        kind: "run",
        report,
    };
    let chat = build_chat_document(
        run.chat,
        10,
        vec![build_run_report(
            &run,
            2,
            &steps,
            Some(context(9000, 10000)),
        )],
    );
    assert_metadata_only(&serde_json::to_value(&run_doc).unwrap(), &[]);
    assert_metadata_only(&serde_json::to_value(&chat).unwrap(), &[]);
    let mut run_terminal = Vec::new();
    write_run_report(&mut run_terminal, &run_doc.report).unwrap();
    let run_terminal = String::from_utf8(run_terminal).unwrap();
    let mut chat_terminal = Vec::new();
    write_chat_report(&mut chat_terminal, &chat).unwrap();
    let chat_terminal = String::from_utf8(chat_terminal).unwrap();
    for text in [&run_terminal, &chat_terminal] {
        for canary in CANARIES {
            assert!(!text.contains(canary), "{canary} leaked in {text}");
        }
    }
    let run_json = serde_json::to_string(&run_doc).unwrap();
    let chat_json = serde_json::to_string(&chat).unwrap();
    assert!(run_json.contains("\"schema\":\"neha-run-diag/1\""));
    assert!(chat_json.contains("\"schema\":\"neha-run-diag/1\""));
    assert!(!run_json.contains("CANARY"));
    assert!(!chat_json.contains("CANARY"));
}
