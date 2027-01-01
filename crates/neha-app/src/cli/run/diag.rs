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
use serde::Serialize;

use super::{TraceAnswer, collect_trace, duration_text};
use crate::cli::visible_text;
use crate::client::{self, Credential};

const DIAG_SCHEMA: &str = "neha-run-diag/1";
const DEFAULT_CHAT_LIMIT: u32 = 10;
// Mirrors the two fixed restart-closure markers in
// `crates/neha-bot/src/run/recovery.rs`; `neha-app` does not depend on
// `neha-bot`, and both values are part of the persisted error contract.
const RESTART_UNKNOWN_TIER1_MARKER: &str = "[Service restarted — read-only action did not return]";
const RESTART_UNKNOWN_TIER2_MARKER: &str = "[Service restarted — action result unknown]";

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
#[derive(Serialize)]
struct RunReport {
    overview: RunOverview,
    context: Option<RunContextBreakdown>,
    steps: Vec<StepView>,
    anomalies: Vec<Anomaly>,
}
#[derive(Serialize)]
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
#[derive(Serialize)]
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
#[derive(Clone, Serialize)]
struct Anomaly {
    rule: String,
    run: Id,
    step: Option<u32>,
    action: Option<Id>,
    summary: String,
}
#[derive(Serialize)]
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
    Ok(build_run_report(
        &trace.run,
        trace.step_count,
        &trace.steps,
        context,
    ))
}

fn build_run_report(
    run: &RunListItem,
    step_count: u32,
    steps: &[TraceStep],
    context: Option<RunContextBreakdown>,
) -> RunReport {
    let mut anomalies = unfinished_actions(run, steps);
    anomalies.extend(cache_hit_drops(run, steps));
    anomalies.extend(context_pressure_high(run, context.as_ref()));
    anomalies.extend(repeated_tool_errors(run, steps));
    anomalies.extend(empty_finish(run, step_count, steps));
    RunReport {
        overview: RunOverview {
            run: run.run,
            chat: run.chat,
            bot: run.bot,
            status: run.status,
            origin: run.origin,
            model: run.model.clone(),
            duration_ms: run.duration_ms,
            total_tokens: run.total_tokens,
            action_count: run.action_count,
            step_count,
        },
        context,
        steps: steps.iter().map(step_view).collect(),
        anomalies,
    }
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
    for item in listed.runs {
        runs.push(collect_run_report(credential, item.run).await?);
    }
    Ok(build_chat_document(chat, limit, runs))
}

fn build_chat_document(chat: Id, limit: u32, runs: Vec<RunReport>) -> ChatDocument {
    let mut anomalies = Vec::new();
    let mut anomaly_counts = BTreeMap::new();
    let mut failed_count = 0;
    for report in &runs {
        failed_count += usize::from(report.overview.status == RunStatus::Failed);
        for anomaly in &report.anomalies {
            *anomaly_counts.entry(anomaly.rule.clone()).or_insert(0) += 1;
        }
        anomalies.extend(report.anomalies.clone());
    }
    ChatDocument {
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
    }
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
    if denominator == 0 {
        return 0;
    }
    u64::try_from(
        (u128::from(numerator) * 1_000 + u128::from(denominator) / 2) / u128::from(denominator),
    )
    .unwrap_or(u64::MAX)
}

fn share_percent_text(part: u64, total: u64) -> String {
    if total == 0 {
        return "0.0%".to_owned();
    }
    percent_text(part, total)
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

fn is_restart_recovered_unknown_action(action: &TraceAction) -> bool {
    action.status == ActionStatus::Unknown
        && action.server.is_none()
        && action.in_progress != Some(true)
        && action.error.as_deref().is_some_and(|error| {
            error.starts_with(RESTART_UNKNOWN_TIER1_MARKER)
                || error.starts_with(RESTART_UNKNOWN_TIER2_MARKER)
        })
}

fn unfinished_actions(run: &RunListItem, steps: &[TraceStep]) -> Vec<Anomaly> {
    if !run.status.is_terminal() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for step in ordered_steps(steps) {
        for action in &step.actions {
            let in_progress = action.in_progress == Some(true);
            if (action.status == ActionStatus::Unknown || in_progress)
                && !is_restart_recovered_unknown_action(action)
            {
                let state = if in_progress {
                    "in_progress"
                } else {
                    action.status.as_str()
                };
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
        let total_scaled = u128::from(prev_prompt) * u128::from(curr_prompt);
        if drop_scaled < total_scaled.saturating_mul(2) {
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
    !is_restart_recovered_unknown_action(action)
        && (matches!(action.status, ActionStatus::Failed | ActionStatus::TimedOut)
            || action.error.is_some())
}

fn repeated_tool_errors(run: &RunListItem, steps: &[TraceStep]) -> Vec<Anomaly> {
    struct Streak {
        count: u32,
        first_step: u32,
        last_step: u32,
        last_action: Id,
    }

    fn report(run: &RunListItem, tool: &str, streak: &Streak) -> Anomaly {
        anomaly(
            "repeated_tool_error",
            run,
            Some(streak.last_step),
            Some(streak.last_action),
            format!(
                "tool {tool} failed {} times in a row (steps {}..{})",
                streak.count, streak.first_step, streak.last_step
            ),
        )
    }

    let mut active: BTreeMap<String, Streak> = BTreeMap::new();
    let mut found = Vec::new();
    for step in ordered_steps(steps) {
        for action in &step.actions {
            if action_failed(action) {
                let streak = active.entry(action.tool.clone()).or_insert_with(|| Streak {
                    count: 0,
                    first_step: step.step,
                    last_step: step.step,
                    last_action: action.action,
                });
                streak.count = streak.count.saturating_add(1);
                streak.last_step = step.step;
                streak.last_action = action.action;
            } else if let Some(streak) = active.remove(&action.tool)
                && streak.count >= 2
            {
                found.push(report(run, &action.tool, &streak));
            }
        }
    }
    for (tool, streak) in active {
        if streak.count >= 2 {
            found.push(report(run, &tool, &streak));
        }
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
                let share = share_percent_text(value, context.used);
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
            .map(|(rule, count)| format!("{}={count}", visible_text(rule)))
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
mod tests;
