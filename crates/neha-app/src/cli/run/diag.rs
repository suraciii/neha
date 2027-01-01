//! The `neha run diag` command: read-only Run and Chat diagnostics.

use std::collections::BTreeMap;
use std::io::Write;

use anyhow::{Result, bail};
use neha::id::Id;
use neha::record::{ActionStatus, RunOrigin, RunStatus};
use neha::surface::{
    CommandCall, RunContextBreakdown, RunContextResult, RunList, RunListItem, RunListResult,
    RunTraceResult, TraceAction, TraceStep,
};
use neha::usage::Usage;
use serde::{Deserialize, Serialize};

use super::{TraceAnswer, collect_trace, duration_text};
use crate::cli::visible_text;
use crate::client::{self, Credential};

const DIAG_SCHEMA: &str = "neha-run-diag/1";
const DEFAULT_CHAT_LIMIT: u32 = 10;

pub(super) async fn run(
    credential: &Credential,
    run: Option<Id>,
    chat: Option<Id>,
    limit: Option<u32>,
    json: bool,
) -> Result<()> {
    match (run, chat) {
        (Some(run), None) => {
            let report = collect_run_report(credential, run).await?;
            if json {
                let document = RunDocument {
                    schema: DIAG_SCHEMA,
                    kind: "run",
                    report,
                };
                println!("{}", serde_json::to_string_pretty(&document)?);
            } else {
                write_run_report(&mut std::io::stdout().lock(), &report)?;
            }
        }
        (None, Some(chat)) => {
            let limit = limit.unwrap_or(DEFAULT_CHAT_LIMIT);
            let document = collect_chat_document(credential, chat, limit).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&document)?);
            } else {
                write_chat_report(&mut std::io::stdout().lock(), &document)?;
            }
        }
        _ => bail!("pass a Run identifier or --chat"),
    }
    Ok(())
}

#[derive(Serialize)]
struct RunDocument {
    schema: &'static str,
    kind: &'static str,
    #[serde(flatten)]
    report: RunReport,
}
#[derive(Serialize, Deserialize)]
struct RunReport {
    overview: RunOverview,
    context: Option<RunContextBreakdown>,
    steps: Vec<StepView>,
    anomalies: Vec<Anomaly>,
}
#[derive(Serialize, Deserialize)]
struct RunOverview {
    run: Id,
    chat: Id,
    bot: Id,
    status: RunStatus,
    origin: RunOrigin,
    model: Option<String>,
    duration_ms: Option<u64>,
    total_tokens: u64,
    action_count: u32,
    step_count: u32,
}
#[derive(Serialize, Deserialize)]
struct StepView {
    step: u32,
    usage_missing: bool,
    prompt_tokens: u64,
    uncached_input: u64,
    cache_read: u64,
    cache_write: u64,
    output: u64,
    cache_hit_percent: Option<f64>,
    action_count: u32,
}
#[derive(Clone, Serialize, Deserialize)]
struct Anomaly {
    rule: String,
    run: Id,
    step: Option<u32>,
    action: Option<Id>,
    summary: String,
}
#[derive(Serialize, Deserialize)]
struct ChatOverview {
    chat: Id,
    limit: u32,
    run_count: usize,
    failed_count: usize,
    anomaly_counts: BTreeMap<String, usize>,
}
#[derive(Serialize)]
struct ChatDocument {
    schema: &'static str,
    kind: &'static str,
    overview: ChatOverview,
    runs: Vec<RunReport>,
    anomalies: Vec<Anomaly>,
}

async fn collect_run_report(credential: &Credential, run: Id) -> Result<RunReport> {
    let trace = collect_trace(run, None, true, false, false, |command| {
        let credential = credential.clone();
        async move {
            if !matches!(command, CommandCall::RunTrace(_)) {
                bail!("the trace asked for an unexpected command: {command:?}");
            }
            let page: RunTraceResult = client::command_typed(&credential, command).await?;
            Ok(TraceAnswer::Trace(Box::new(page)))
        }
    })
    .await?;
    let context =
        client::command_typed::<RunContextResult>(credential, CommandCall::RunContext { run })
            .await?
            .context;
    let mut anomalies = unfinished_actions(&trace.run, &trace.steps);
    anomalies.extend(cache_hit_drops(&trace.run, &trace.steps));
    anomalies.extend(context_pressure_high(&trace.run, context.as_ref()));
    anomalies.extend(repeated_tool_errors(&trace.run, &trace.steps));
    anomalies.extend(empty_finish(&trace.run, trace.step_count, &trace.steps));
    let overview = RunOverview {
        run: trace.run.run,
        chat: trace.run.chat,
        bot: trace.run.bot,
        status: trace.run.status,
        origin: trace.run.origin,
        model: trace.run.model.clone(),
        duration_ms: trace.run.duration_ms,
        total_tokens: trace.run.total_tokens,
        action_count: trace.run.action_count,
        step_count: trace.step_count,
    };
    Ok(RunReport {
        overview,
        context,
        steps: trace.steps.iter().map(step_view).collect(),
        anomalies,
    })
}

async fn collect_chat_document(
    credential: &Credential,
    chat: Id,
    limit: u32,
) -> Result<ChatDocument> {
    let listed: RunListResult = client::command_typed(
        credential,
        CommandCall::RunList(RunList {
            bot: None,
            chat: Some(chat),
            thread: None,
            before_seq: None,
            limit: Some(limit),
        }),
    )
    .await?;
    let mut runs = Vec::with_capacity(listed.runs.len());
    let mut anomalies = Vec::new();
    let mut anomaly_counts = BTreeMap::new();
    let mut failed_count = 0;
    for item in listed.runs {
        let report = collect_run_report(credential, item.run).await?;
        failed_count += usize::from(report.overview.status == RunStatus::Failed);
        for anomaly in &report.anomalies {
            *anomaly_counts.entry(anomaly.rule.clone()).or_insert(0) += 1;
        }
        anomalies.extend(report.anomalies.clone());
        runs.push(report);
    }
    Ok(ChatDocument {
        schema: DIAG_SCHEMA,
        kind: "chat",
        overview: ChatOverview {
            chat,
            limit,
            run_count: runs.len(),
            failed_count,
            anomaly_counts,
        },
        runs,
        anomalies,
    })
}

fn step_view(step: &TraceStep) -> StepView {
    let usage = step.usage.unwrap_or_default();
    let prompt_tokens = prompt_tokens(&usage);
    StepView {
        step: step.step,
        usage_missing: step.usage.is_none(),
        prompt_tokens,
        uncached_input: usage.uncached_input,
        cache_read: usage.cache_read,
        cache_write: usage.cache_write,
        output: usage.output,
        cache_hit_percent: (prompt_tokens > 0)
            .then(|| percent_tenths(usage.cache_read, prompt_tokens) as f64 / 10.0),
        action_count: u32::try_from(step.actions.len()).unwrap_or(u32::MAX),
    }
}

fn prompt_tokens(usage: &Usage) -> u64 {
    usage
        .uncached_input
        .saturating_add(usage.cache_read)
        .saturating_add(usage.cache_write)
}
fn percent_text(numerator: u64, denominator: u64) -> String {
    if denominator == 0 {
        return "n/a".to_owned();
    }
    let tenths = percent_tenths(numerator, denominator);
    format!("{}.{}%", tenths / 10, tenths % 10)
}
fn percent_tenths(numerator: u64, denominator: u64) -> u64 {
    u64::try_from(
        (u128::from(numerator) * 1_000 + u128::from(denominator) / 2) / u128::from(denominator),
    )
    .unwrap_or(u64::MAX)
}

fn anomaly(
    rule: &str,
    run: &RunListItem,
    step: Option<u32>,
    action: Option<Id>,
    summary: String,
) -> Anomaly {
    Anomaly {
        rule: rule.to_owned(),
        run: run.run,
        step,
        action,
        summary,
    }
}

fn ordered_steps(steps: &[TraceStep]) -> Vec<&TraceStep> {
    let mut ordered: Vec<&TraceStep> = steps.iter().collect();
    ordered.sort_by_key(|step| step.step);
    ordered
}

fn unfinished_actions(run: &RunListItem, steps: &[TraceStep]) -> Vec<Anomaly> {
    if !matches!(
        run.status,
        RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
    ) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for step in ordered_steps(steps) {
        for action in &step.actions {
            let in_progress = action.in_progress == Some(true);
            if action.status == ActionStatus::Unknown || in_progress {
                let state = ["in_progress", action.status.as_str()][usize::from(!in_progress)];
                found.push(anomaly(
                    "unfinished_action",
                    run,
                    Some(step.step),
                    Some(action.action),
                    format!(
                        "step {} action {} ({}) is unfinished: {state}",
                        step.step, action.action, action.tool
                    ),
                ));
            }
        }
    }
    found
}

fn cache_hit_drops(run: &RunListItem, steps: &[TraceStep]) -> Vec<Anomaly> {
    let ordered = ordered_steps(steps);
    let mut found = Vec::new();
    for pair in ordered.windows(2) {
        let (prev, curr) = (pair[0], pair[1]);
        let Some((prev_usage, curr_usage)) = prev.usage.as_ref().zip(curr.usage.as_ref()) else {
            continue;
        };
        let prev_prompt = prompt_tokens(prev_usage);
        let curr_prompt = prompt_tokens(curr_usage);
        if prev_prompt == 0 || curr_prompt < 4_096 {
            continue;
        }
        // prev_read/prev_prompt - curr_read/curr_prompt >= 2/5, exactly.
        let drop_scaled = (u128::from(prev_usage.cache_read) * u128::from(curr_prompt))
            .saturating_sub(u128::from(curr_usage.cache_read) * u128::from(prev_prompt))
            .saturating_mul(5);
        if drop_scaled < u128::from(prev_prompt) * u128::from(curr_prompt) * 2 {
            continue;
        }
        let prev_percent = percent_text(prev_usage.cache_read, prev_prompt);
        let curr_percent = percent_text(curr_usage.cache_read, curr_prompt);
        found.push(anomaly(
            "cache_hit_drop",
            run,
            Some(curr.step),
            None,
            format!(
                "cache hit rate fell from {prev_percent} at step {} to {curr_percent} at step {} ({curr_prompt} prompt tokens)",
                prev.step, curr.step
            ),
        ));
    }
    found
}

fn context_pressure_high(
    run: &RunListItem,
    context: Option<&RunContextBreakdown>,
) -> Option<Anomaly> {
    let context = context?;
    if context.limit == 0 || u128::from(context.used) * 20 < u128::from(context.limit) * 17 {
        return None;
    }
    let percent = percent_text(context.used, u64::from(context.limit));
    Some(anomaly(
        "context_pressure_high",
        run,
        Some(context.step),
        None,
        format!(
            "context usage is {percent} ({} of {} tokens at step {})",
            context.used, context.limit, context.step
        ),
    ))
}

fn action_failed(action: &TraceAction) -> bool {
    matches!(action.status, ActionStatus::Failed | ActionStatus::TimedOut) || action.error.is_some()
}

fn repeated_tool_errors(run: &RunListItem, steps: &[TraceStep]) -> Vec<Anomaly> {
    let mut active: BTreeMap<String, (u32, u32, u32, Id)> = BTreeMap::new();
    let mut found = Vec::new();
    let push = |found: &mut Vec<Anomaly>,
                tool: &str,
                (count, first, last, action): (u32, u32, u32, Id)| {
        if count >= 2 {
            found.push(anomaly(
                "repeated_tool_error",
                run,
                Some(last),
                Some(action),
                format!("tool {tool} failed {count} times in a row (steps {first}..{last})"),
            ));
        }
    };
    for step in ordered_steps(steps) {
        for action in &step.actions {
            if action_failed(action) {
                let streak = active.entry(action.tool.clone()).or_insert((
                    0,
                    step.step,
                    step.step,
                    action.action,
                ));
                streak.0 = streak.0.saturating_add(1);
                streak.2 = step.step;
                streak.3 = action.action;
            } else if let Some(streak) = active.remove(&action.tool) {
                push(&mut found, &action.tool, streak);
            }
        }
    }
    for (tool, streak) in active {
        push(&mut found, &tool, streak);
    }
    found
}

fn empty_finish(run: &RunListItem, step_count: u32, steps: &[TraceStep]) -> Option<Anomaly> {
    if run.origin == RunOrigin::Subagent
        || run.status != RunStatus::Succeeded
        || step_count != 0
        || !steps.is_empty()
        || run.action_count != 0
        || run.reply.is_some()
    {
        return None;
    }
    Some(anomaly(
        "empty_finish",
        run,
        None,
        None,
        "main run succeeded with no steps, no actions, and no reply".to_owned(),
    ))
}

fn write_run_report(out: &mut impl Write, report: &RunReport) -> Result<()> {
    let overview = &report.overview;
    writeln!(out, "Run {}: {}", overview.run, overview.status.as_str())?;
    let mut facts = vec![
        format!("chat {}", overview.chat),
        format!("bot {}", overview.bot),
        format!("origin {}", overview.origin.as_str()),
    ];
    if let Some(model) = overview.model.as_deref() {
        facts.push(format!("model {}", visible_text(model)));
    }
    if let Some(duration) = overview.duration_ms {
        facts.push(format!("duration {}", duration_text(Some(duration))));
    }
    facts.push(format!("{} tokens", overview.total_tokens));
    facts.push(format!("{} actions", overview.action_count));
    facts.push(format!("{} steps", overview.step_count));
    writeln!(out, "  {}", facts.join(" · "))?;
    match &report.context {
        Some(context) => {
            let (used, limit, step) = (context.used, context.limit, context.step);
            let percent = percent_text(used, u64::from(limit));
            let line = format!("  context: {percent} (used {used} / limit {limit}, step {step})");
            writeln!(out, "{line}")?;
            for (label, value) in [
                ("Fixed instructions and tools", context.fixed),
                ("Memory", context.memory),
                ("Conversation and attachments", context.conversation),
                ("Action results", context.actions),
            ] {
                let share = percent_text(value, context.used.max(1));
                writeln!(out, "    {label}: {value} ({share})")?;
            }
        }
        None => writeln!(out, "  context unavailable")?,
    }
    if report.steps.is_empty() {
        writeln!(out, "  steps: none")?;
    } else {
        writeln!(out, "  steps:")?;
        for step in &report.steps {
            if step.usage_missing {
                let (number, actions) = (step.step, step.action_count);
                let line = format!("    step {number}: usage missing ({actions} actions)");
                writeln!(out, "{line}")?;
            } else {
                let hit = step
                    .cache_hit_percent
                    .map(|percent| format!("{percent:.1}%"))
                    .unwrap_or_else(|| "n/a".to_owned());
                writeln!(
                    out,
                    "    step {}: prompt {} tokens, cache hit {}, output {} tokens, {} actions",
                    step.step, step.prompt_tokens, hit, step.output, step.action_count
                )?;
            }
        }
    }
    if report.anomalies.is_empty() {
        writeln!(out, "  anomalies: none")?;
    } else {
        writeln!(out, "  anomalies ({}):", report.anomalies.len())?;
        for anomaly in &report.anomalies {
            let (rule, summary) = (visible_text(&anomaly.rule), visible_text(&anomaly.summary));
            let line = format!("    {rule}: {summary}");
            writeln!(out, "{line}")?;
        }
    }
    Ok(())
}

fn write_chat_report(out: &mut impl Write, document: &ChatDocument) -> Result<()> {
    let overview = &document.overview;
    let (chat, runs, limit) = (overview.chat, overview.run_count, overview.limit);
    let header = format!("Chat {chat}: {runs} run(s) (limit {limit})");
    writeln!(out, "{header}")?;
    if overview.anomaly_counts.is_empty() {
        writeln!(out, "  anomalies: none")?;
    } else {
        let total: usize = overview.anomaly_counts.values().sum();
        let counts = overview
            .anomaly_counts
            .iter()
            .map(|(rule, count)| format!("{rule}={count}"))
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(out, "  anomalies: {total} ({counts})")?;
    }
    for run in &document.runs {
        writeln!(out)?;
        write_run_report(out, run)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use serde_json::{Value, json};

    use super::super::RunCommand;
    use super::*;
    use crate::cli::{Cli, Top};

    fn fixture<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).expect("the fixture fits its type")
    }

    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(args).unwrap().command
    }

    fn usage(prompt: u64, cache_read: u64) -> Usage {
        fixture(json!({"uncached_input": prompt.saturating_sub(cache_read),
            "cache_read": cache_read, "cache_write": 0, "output": 0, "reasoning": 0}))
    }

    fn run_item(status: RunStatus) -> RunListItem {
        fixture(
            json!({"run": Id::new(), "chat": Id::new(), "bot": Id::new(), "message": Id::new(), "origin": "user", "status": status, "action_count": 0, "has_reasoning": false, "has_details": false, "total_tokens": 0}),
        )
    }

    fn trace_action(tool: &str, status: ActionStatus) -> TraceAction {
        fixture(
            json!({"action": Id::new(), "tool": tool, "status": status, "summary": tool, "arguments": {"inlined": false, "bytes": 0}, "output": {"inlined": false, "bytes": 0}, "truncated": false, "omitted_bytes": 0}),
        )
    }

    fn trace_step(step: u32, actions: Vec<TraceAction>, usage: Option<Usage>) -> TraceStep {
        fixture(json!({"step": step, "omitted_actions": 0, "actions": actions, "usage": usage}))
    }

    fn context(used: u64, limit: u32) -> RunContextBreakdown {
        fixture(
            json!({"step": 2, "used": used, "limit": limit, "fixed": 1000, "memory": 1000, "conversation": 5000, "actions": 2000}),
        )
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
        let unknown = trace_action("shell", ActionStatus::Unknown);
        let steps = [trace_step(1, vec![unknown, running_action], None)];
        let failed = run_item(RunStatus::Failed);
        assert_eq!(unfinished_actions(&failed, &steps).len(), 2);
        assert!(unfinished_actions(&run_item(RunStatus::Running), &steps).is_empty());
        let done_action = trace_action("shell", ActionStatus::Succeeded);
        let done = trace_step(1, vec![done_action], None);
        assert!(unfinished_actions(&failed, &[done]).is_empty());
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
        assert!(drops(8_000, 0, 4_095).is_empty());
        assert_eq!(drops(8_000, 0, 4_096).len(), 1);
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
        assert!(empty_finish(&run_item(RunStatus::Failed), 0, &[]).is_none());
    }

    #[test]
    fn json_documents_stay_metadata_only() {
        let report = fixture(
            json!({"overview": {"run": Id::new(), "chat": Id::new(), "bot": Id::new(), "status": "failed", "origin": "user", "model": "test-model", "duration_ms": 1500, "total_tokens": 1234, "action_count": 1, "step_count": 1}, "context": context(9000, 10000), "steps": [{"step": 1, "usage_missing": false, "prompt_tokens": 9000, "uncached_input": 1000, "cache_read": 8000, "cache_write": 0, "output": 100, "cache_hit_percent": 88.9, "action_count": 1}], "anomalies": [{"rule": "cache_hit_drop", "run": Id::new(), "step": 1, "action": null, "summary": "cache hit rate fell"}]}),
        );
        let document = RunDocument {
            schema: DIAG_SCHEMA,
            kind: "run",
            report,
        };
        let text = serde_json::to_string_pretty(&document).unwrap();
        assert!(text.contains("\"schema\": \"neha-run-diag/1\""), "{text}");
        assert!(!text.contains("\n  \"actions\":"), "{text}");
        for key in "arguments error error_code summary".split(' ') {
            let expected = usize::from(key == "summary");
            let count = text.matches(&format!("\"{key}\":")).count();
            assert_eq!(count, expected, "{key} in {text}");
        }
        assert_eq!(text.matches("\"output\":").count(), 1, "{text}");
        assert!(text.contains("\"output\": 100"), "{text}");
    }
}
