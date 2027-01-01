//! The `neha diag` command family: offline Run and Chat diagnostics.
//!
//! Every fact comes from read-only Command surface calls (`run_trace`,
//! `run_item_detail`, `run_context`, `run_list`, `run_show`), so the same
//! command works against Local, Standalone, and Cluster Spaces. Text is passed
//! through one redaction pipeline before any terminal, JSON, or HTML output.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::{ActionStatus, RunOrigin, RunStatus};
use neha::surface::{
    ActionDetail, CommandCall, RunContextBreakdown, RunContextResult, RunItemDetail,
    RunItemDetailResult, RunItemTarget, RunList, RunListItem, RunListResult, RunTrace,
    RunTraceResult, TraceAction, TraceDirection, TraceStep,
};
use neha::usage::Usage;
use neha_space_api::responses::RunShowResult;
use serde::{Deserialize, Serialize};

use super::visible_text;
use crate::client::{self, Credential};

/// The versioned schema name of the structured diagnostic document.
const DIAG_SCHEMA: &str = "neha-diag/1";
/// The longest single text field kept in any diagnostic output.
const MAX_TEXT_BYTES: usize = 4 * 1024;
/// The longest base64-shaped run kept in any diagnostic text.
const MAX_BASE64_RUN: usize = 256;
/// The marker that replaces every redacted span.
const REDACTED: &str = "[redacted]";
/// How many trace steps one `run_trace` page asks for.
const TRACE_PAGE_LIMIT: u32 = 30;
/// The default number of recent Runs `diag chat` reads.
const DEFAULT_CHAT_LIMIT: u32 = 10;
// Mirrors the two fixed restart-closure markers in
// `crates/neha-bot/src/run/recovery.rs`; `neha-app` does not depend on
// `neha-bot`, and both values are part of the persisted error contract.
const RESTART_UNKNOWN_TIER1_MARKER: &str = "[Service restarted — read-only action did not return]";
const RESTART_UNKNOWN_TIER2_MARKER: &str = "[Service restarted — action result unknown]";

#[derive(Subcommand)]
pub(super) enum DiagCommand {
    /// Diagnose one Run from its recorded trace and context.
    Run {
        /// The Run identifier.
        run: Id,
        /// Write a single-file, read-only HTML report to this path.
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// Print the diagnostic document as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Diagnose the most recent Runs in one Chat or Group.
    Chat {
        /// The Chat or Group identifier.
        chat: Id,
        /// How many recent Runs to read; 10 by default and at most 50.
        #[arg(
            long,
            value_name = "N",
            value_parser = clap::value_parser!(u32).range(1..=50),
            default_value_t = DEFAULT_CHAT_LIMIT
        )]
        limit: u32,
        /// Write a single-file, read-only HTML report to this path.
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// Print the diagnostic document as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn run(command: DiagCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        DiagCommand::Run { run, out, json } => {
            let report = collect_run_report(&credential, run).await?;
            let html = out.as_deref().map(|_| render_run_html(&report));
            if json {
                if let (Some(path), Some(html)) = (out.as_deref(), html.as_deref()) {
                    write_html(path, html)?;
                }
                let document = RunDocument::new(report);
                println!("{}", serde_json::to_string_pretty(&document)?);
            } else {
                let stdout = std::io::stdout();
                let mut lock = stdout.lock();
                write_run_report(&mut lock, &report)?;
                if let (Some(path), Some(html)) = (out.as_deref(), html.as_deref()) {
                    write_html(path, html)?;
                    writeln!(lock, "Wrote HTML report to {}", path.display())?;
                }
            }
        }
        DiagCommand::Chat {
            chat,
            limit,
            out,
            json,
        } => {
            let document = collect_chat_document(&credential, chat, limit).await?;
            let html = out.as_deref().map(|_| render_chat_html(&document));
            if json {
                if let (Some(path), Some(html)) = (out.as_deref(), html.as_deref()) {
                    write_html(path, html)?;
                }
                println!("{}", serde_json::to_string_pretty(&document)?);
            } else {
                let stdout = std::io::stdout();
                let mut lock = stdout.lock();
                write_chat_report(&mut lock, &document)?;
                if let (Some(path), Some(html)) = (out.as_deref(), html.as_deref()) {
                    write_html(path, html)?;
                    writeln!(lock, "Wrote HTML report to {}", path.display())?;
                }
            }
        }
    }
    Ok(())
}

/// One Run's diagnostic document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct RunDocument {
    schema: String,
    kind: String,
    overview: RunOverview,
    context: Option<RunContextBreakdown>,
    steps: Vec<StepView>,
    anomalies: Vec<Anomaly>,
    actions: Vec<ActionView>,
}

impl RunDocument {
    fn new(report: RunReport) -> Self {
        Self {
            schema: DIAG_SCHEMA.to_owned(),
            kind: "run".to_owned(),
            overview: report.overview,
            context: report.context,
            steps: report.steps,
            anomalies: report.anomalies,
            actions: report.actions,
        }
    }
}

/// One Run's diagnostic report, shared by `diag run` and `diag chat`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct RunReport {
    overview: RunOverview,
    context: Option<RunContextBreakdown>,
    steps: Vec<StepView>,
    anomalies: Vec<Anomaly>,
    actions: Vec<ActionView>,
}

/// The header facts of one diagnosed Run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    error_code: Option<String>,
    error: Option<String>,
}

/// One Step's input and cache hit summary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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

/// One detected anomaly, with its evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Anomaly {
    rule: String,
    run: Id,
    step: Option<u32>,
    action: Option<Id>,
    summary: String,
}

/// One redacted action summary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ActionView {
    step: u32,
    action: Id,
    tool: String,
    status: ActionStatus,
    summary: String,
    result_hint: Option<String>,
    arguments: Option<String>,
    output: Option<String>,
    error: Option<String>,
    truncated: bool,
    omitted_bytes: u64,
    exit_code: Option<i32>,
}

/// The whole-Chat overview of `diag chat`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ChatOverview {
    chat: Id,
    limit: u32,
    run_count: usize,
    failed_count: usize,
    anomaly_counts: BTreeMap<String, usize>,
}

/// One Chat's diagnostic document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ChatDocument {
    schema: String,
    kind: String,
    overview: ChatOverview,
    runs: Vec<RunReport>,
    anomalies: Vec<Anomaly>,
}

/// One page of a Run trace, or one item's full detail.
enum TraceAnswer {
    Trace(Box<RunTraceResult>),
    Detail(Box<RunItemDetailResult>),
}

/// A Run's joined trace.
struct CollectedTrace {
    header: RunListItem,
    step_count: u32,
    steps: Vec<TraceStep>,
}

/// Collects and redacts one Run's report through read-only commands.
async fn collect_run_report(credential: &Credential, run: Id) -> Result<RunReport> {
    let trace = collect_trace(run, |command| {
        let credential = credential.clone();
        async move { send_trace_command(&credential, command).await }
    })
    .await?;
    let context_result: RunContextResult =
        client::command_typed(credential, CommandCall::RunContext { run }).await?;
    let context = context_result.context;
    let (error_code, shown_error) = if trace.header.status == RunStatus::Failed {
        let shown: RunShowResult =
            client::command_typed(credential, CommandCall::RunShow { run }).await?;
        (shown.error_code, shown.error)
    } else {
        (None, None)
    };
    let error_code = error_code.filter(|code| !code.is_empty());
    let error = shown_error
        .or_else(|| trace.header.error.clone())
        .filter(|error| !error.is_empty());
    let anomalies = detect_anomalies(
        &trace.header,
        trace.step_count,
        &trace.steps,
        context.as_ref(),
        error_code.as_deref(),
        error.as_deref(),
    );
    let overview = RunOverview {
        run: trace.header.run,
        chat: trace.header.chat,
        bot: trace.header.bot,
        status: trace.header.status,
        origin: trace.header.origin,
        model: trace.header.model.clone(),
        duration_ms: trace.header.duration_ms,
        total_tokens: trace.header.total_tokens,
        action_count: trace.header.action_count,
        step_count: trace.step_count,
        error_code,
        error,
    };
    let steps = trace.steps.iter().map(step_view).collect();
    let actions = trace
        .steps
        .iter()
        .flat_map(|step| {
            step.actions
                .iter()
                .map(move |action| action_view(step.step, action))
        })
        .collect();
    let mut report = RunReport {
        overview,
        context,
        steps,
        anomalies,
        actions,
    };
    redact_run_report(&mut report);
    Ok(report)
}

/// Collects a Chat's redacted Runs and summarizes the whole Chat.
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
    let anomalies: Vec<Anomaly> = runs
        .iter()
        .flat_map(|run| run.anomalies.iter().cloned())
        .collect();
    let mut anomaly_counts = BTreeMap::new();
    for anomaly in &anomalies {
        *anomaly_counts.entry(anomaly.rule.clone()).or_insert(0) += 1;
    }
    let failed_count = runs
        .iter()
        .filter(|run| run.overview.status == RunStatus::Failed)
        .count();
    Ok(ChatDocument {
        schema: DIAG_SCHEMA.to_owned(),
        kind: "chat".to_owned(),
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

/// Sends one trace or item-detail command through the declared result type.
async fn send_trace_command(credential: &Credential, command: CommandCall) -> Result<TraceAnswer> {
    match command {
        CommandCall::RunTrace(_) => {
            let page: RunTraceResult = client::command_typed(credential, command).await?;
            Ok(TraceAnswer::Trace(Box::new(page)))
        }
        CommandCall::RunItemDetail(_) => {
            let detail: RunItemDetailResult = client::command_typed(credential, command).await?;
            Ok(TraceAnswer::Detail(Box::new(detail)))
        }
        other => bail!("the trace asked for an unexpected command: {other:?}"),
    }
}

/// Reads and joins a Run's trace, loading full action text when needed.
async fn collect_trace<F, Fut>(run: Id, mut command: F) -> Result<CollectedTrace>
where
    F: FnMut(CommandCall) -> Fut,
    Fut: std::future::Future<Output = Result<TraceAnswer>>,
{
    let mut step_cursor = None;
    let mut action_cursor = None;
    let mut seen_cursors = HashSet::new();
    let mut header: Option<RunListItem> = None;
    let mut step_count = 0;
    let mut steps: Vec<TraceStep> = Vec::new();
    loop {
        let answer = command(CommandCall::RunTrace(RunTrace {
            run,
            step_cursor,
            action_cursor,
            direction: Some(TraceDirection::Forward),
            limit: Some(TRACE_PAGE_LIMIT),
            include_internal: true,
        }))
        .await?;
        let TraceAnswer::Trace(page) = answer else {
            bail!("the Space answered a trace page with item details");
        };
        if header.is_none() {
            step_count = page.step_count;
            header = Some(page.run);
        }
        for page_step in page.steps {
            if let Some(last) = steps.last_mut().filter(|last| last.step == page_step.step) {
                last.actions.extend(page_step.actions);
                last.omitted_actions = 0;
            } else {
                steps.push(page_step);
            }
        }
        let last = steps.last().map(|step| step.step);
        let next_actions = page.next_action_cursor;
        if next_actions.is_none() && !page.has_later {
            break;
        }
        let next = match next_actions {
            Some(index) => (
                Some(last.context("an action page names no Step")?),
                Some(index),
            ),
            None => (
                Some(
                    last.context("a trace page with later Steps has no valid last Step")?
                        .checked_add(1)
                        .context("the trace Step cursor overflows")?,
                ),
                None,
            ),
        };
        if !seen_cursors.insert(next) {
            bail!("the Space repeated a trace cursor");
        }
        (step_cursor, action_cursor) = next;
    }

    for step in &mut steps {
        let mut merged = Vec::with_capacity(step.actions.len());
        for action in std::mem::take(&mut step.actions) {
            if action.arguments.inlined && action.output.inlined {
                merged.push(action);
                continue;
            }
            let action_id = action.action;
            let answer = command(CommandCall::RunItemDetail(RunItemDetail {
                run,
                target: RunItemTarget::Action { action: action_id },
            }))
            .await?;
            let TraceAnswer::Detail(detail) = answer else {
                bail!("the Space answered an item detail with a trace page");
            };
            let detail = detail
                .action
                .context("the Space returned no action detail")?;
            if detail.action != action_id {
                bail!("the Space returned a detail for another action");
            }
            merged.push(merge_action(action, &detail)?);
        }
        step.actions = merged;
    }

    Ok(CollectedTrace {
        header: header.context("the trace answer has no Run")?,
        step_count,
        steps,
    })
}

/// Fills one action's page fields with its full stored input and output.
fn merge_action(mut action: TraceAction, detail: &ActionDetail) -> Result<TraceAction> {
    action.arguments.text = Some(
        serde_json::to_string(&detail.arguments).context("the action arguments are not JSON")?,
    );
    action.arguments.inlined = true;
    action.output.text = Some(detail.output.clone());
    action.output.inlined = true;
    if action.error.is_none() {
        action.error = detail.error.clone();
    }
    Ok(action)
}

/// Builds one Step's view.
fn step_view(step: &TraceStep) -> StepView {
    let action_count = u32::try_from(step.actions.len()).unwrap_or(u32::MAX);
    let Some(usage) = step.usage.as_ref() else {
        return StepView {
            step: step.step,
            usage_missing: true,
            prompt_tokens: 0,
            uncached_input: 0,
            cache_read: 0,
            cache_write: 0,
            output: 0,
            cache_hit_percent: None,
            action_count,
        };
    };
    let prompt_tokens = prompt_tokens(usage);
    let cache_hit_percent = (prompt_tokens > 0).then(|| {
        let tenths = percent_tenths(usage.cache_read, prompt_tokens);
        (tenths as f64) / 10.0
    });
    StepView {
        step: step.step,
        usage_missing: false,
        prompt_tokens,
        uncached_input: usage.uncached_input,
        cache_read: usage.cache_read,
        cache_write: usage.cache_write,
        output: usage.output,
        cache_hit_percent,
        action_count,
    }
}

/// Builds one action's view.
fn action_view(step: u32, action: &TraceAction) -> ActionView {
    ActionView {
        step,
        action: action.action,
        tool: action.tool.clone(),
        status: action.status,
        summary: action.summary.clone(),
        result_hint: action.result_hint.clone(),
        arguments: action.arguments.text.clone(),
        output: action.output.text.clone(),
        error: action.error.clone(),
        truncated: action.truncated,
        omitted_bytes: action.omitted_bytes,
        exit_code: action.exit_code,
    }
}

/// The input tokens one Usage counts toward the context window.
fn prompt_tokens(usage: &Usage) -> u64 {
    usage
        .uncached_input
        .saturating_add(usage.cache_read)
        .saturating_add(usage.cache_write)
}

/// Returns a percentage rounded to tenths, as integer tenths of a percent.
fn percent_tenths(numerator: u64, denominator: u64) -> u64 {
    if denominator == 0 {
        return 0;
    }
    let scaled = u128::from(numerator) * 1_000 + u128::from(denominator) / 2;
    u64::try_from(scaled / u128::from(denominator)).unwrap_or(u64::MAX)
}

/// Formats integer tenths of a percent as `42.0%`.
fn percent_text(tenths: u64) -> String {
    format!("{}.{}%", tenths / 10, tenths % 10)
}

/// Formats a used/limit ratio as a percentage.
fn context_percent_text(used: u64, limit: u32) -> String {
    if limit == 0 {
        return "n/a".to_owned();
    }
    percent_text(percent_tenths(used, u64::from(limit)))
}

/// Formats one context part's share of the measured total.
fn share_percent_text(part: u64, total: u64) -> String {
    if total == 0 {
        return "0.0%".to_owned();
    }
    percent_text(percent_tenths(part, total))
}

/// Detects the eight diagnostic anomaly rules for one Run.
fn detect_anomalies(
    run: &RunListItem,
    step_count: u32,
    steps: &[TraceStep],
    context: Option<&RunContextBreakdown>,
    error_code: Option<&str>,
    error: Option<&str>,
) -> Vec<Anomaly> {
    let mut anomalies = Vec::new();
    anomalies.extend(unfinished_actions(run, steps));
    anomalies.extend(cache_hit_drops(run, steps));
    if let Some(anomaly) = context_pressure_high(run, context) {
        anomalies.push(anomaly);
    }
    anomalies.extend(repeated_tool_errors(run, steps));
    if let Some(anomaly) = output_truncated(run, steps) {
        anomalies.push(anomaly);
    }
    if let Some(anomaly) = run_failed(run, error_code, error) {
        anomalies.push(anomaly);
    }
    if let Some(anomaly) = empty_finish(run, step_count, steps) {
        anomalies.push(anomaly);
    }
    anomalies.extend(missing_step_usages(run, steps));
    anomalies
}

/// Whether a Run reached a terminal state.
fn is_terminal(status: RunStatus) -> bool {
    matches!(
        status,
        RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled
    )
}

/// Returns steps in ascending step order.
fn ordered_steps(steps: &[TraceStep]) -> Vec<&TraceStep> {
    let mut ordered: Vec<&TraceStep> = steps.iter().collect();
    ordered.sort_by_key(|step| step.step);
    ordered
}

/// Rule 1: a terminal Run keeps an unknown or in-progress action.
fn unfinished_actions(run: &RunListItem, steps: &[TraceStep]) -> Vec<Anomaly> {
    if !is_terminal(run.status) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for step in ordered_steps(steps) {
        for action in &step.actions {
            let restart_closed_unknown = action.status == ActionStatus::Unknown
                && action.in_progress != Some(true)
                && action.error.as_deref().is_some_and(|error| {
                    error.starts_with(RESTART_UNKNOWN_TIER1_MARKER)
                        || error.starts_with(RESTART_UNKNOWN_TIER2_MARKER)
                });
            if (action.status == ActionStatus::Unknown || action.in_progress == Some(true))
                && !restart_closed_unknown
            {
                let state = if action.in_progress == Some(true) {
                    "in_progress".to_owned()
                } else {
                    action.status.as_str().to_owned()
                };
                found.push(Anomaly {
                    rule: "unfinished_action".to_owned(),
                    run: run.run,
                    step: Some(step.step),
                    action: Some(action.action),
                    summary: format!(
                        "step {} action {} ({}) is unfinished: {state}",
                        step.step, action.action, action.tool
                    ),
                });
            }
        }
    }
    found
}

/// Rule 2: an adjacent step's cache hit rate fell by at least 40 points.
fn cache_hit_drops(run: &RunListItem, steps: &[TraceStep]) -> Vec<Anomaly> {
    let ordered = ordered_steps(steps);
    let mut found = Vec::new();
    for pair in ordered.windows(2) {
        let (prev, curr) = (pair[0], pair[1]);
        let (Some(prev_usage), Some(curr_usage)) = (prev.usage.as_ref(), curr.usage.as_ref())
        else {
            continue;
        };
        let prev_prompt = prompt_tokens(prev_usage);
        let curr_prompt = prompt_tokens(curr_usage);
        if prev_prompt == 0 || curr_prompt < 4_096 {
            continue;
        }
        // prev_read/prev_prompt - curr_read/curr_prompt >= 2/5, exactly.
        let prev_scaled = u128::from(prev_usage.cache_read) * u128::from(curr_prompt);
        let curr_scaled = u128::from(curr_usage.cache_read) * u128::from(prev_prompt);
        let total_scaled = u128::from(prev_prompt) * u128::from(curr_prompt);
        let drop_scaled = prev_scaled.saturating_sub(curr_scaled).saturating_mul(5);
        if drop_scaled < total_scaled.saturating_mul(2) {
            continue;
        }
        let prev_percent = percent_text(percent_tenths(prev_usage.cache_read, prev_prompt));
        let curr_percent = percent_text(percent_tenths(curr_usage.cache_read, curr_prompt));
        found.push(Anomaly {
            rule: "cache_hit_drop".to_owned(),
            run: run.run,
            step: Some(curr.step),
            action: None,
            summary: format!(
                "cache hit rate fell from {prev_percent} at step {} to {curr_percent} at step {} ({curr_prompt} prompt tokens)",
                prev.step, curr.step
            ),
        });
    }
    found
}

/// Rule 3: the measured context usage reached 75% of the Model limit.
fn context_pressure_high(
    run: &RunListItem,
    context: Option<&RunContextBreakdown>,
) -> Option<Anomaly> {
    let context = context?;
    if context.limit == 0 {
        return None;
    }
    if u128::from(context.used) * 4 < u128::from(context.limit) * 3 {
        return None;
    }
    let percent = context_percent_text(context.used, context.limit);
    Some(Anomaly {
        rule: "context_pressure_high".to_owned(),
        run: run.run,
        step: Some(context.step),
        action: None,
        summary: format!(
            "context usage is {percent} ({} of {} tokens at step {})",
            context.used, context.limit, context.step
        ),
    })
}

/// Whether an action counts as a tool failure for the repetition rule.
fn action_failed(action: &TraceAction) -> bool {
    matches!(action.status, ActionStatus::Failed | ActionStatus::TimedOut) || action.error.is_some()
}

/// Rule 4: one tool failed at least twice in a row.
fn repeated_tool_errors(run: &RunListItem, steps: &[TraceStep]) -> Vec<Anomaly> {
    struct Streak {
        count: u32,
        first_step: u32,
        last_step: u32,
        last_action: Id,
    }

    fn anomaly(run: &RunListItem, tool: &str, streak: &Streak) -> Anomaly {
        Anomaly {
            rule: "repeated_tool_error".to_owned(),
            run: run.run,
            step: Some(streak.last_step),
            action: Some(streak.last_action),
            summary: format!(
                "tool {tool} failed {} times in a row (steps {}..{})",
                streak.count, streak.first_step, streak.last_step
            ),
        }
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
                found.push(anomaly(run, &action.tool, &streak));
            }
        }
    }
    for (tool, streak) in active {
        if streak.count >= 2 {
            found.push(anomaly(run, &tool, &streak));
        }
    }
    found
}

/// Rule 5: one or more action outputs were stored truncated.
fn output_truncated(run: &RunListItem, steps: &[TraceStep]) -> Option<Anomaly> {
    let mut count = 0_u32;
    let mut omitted = 0_u64;
    let mut single: Option<(u32, Id, String)> = None;
    for step in ordered_steps(steps) {
        for action in &step.actions {
            if !action.truncated {
                continue;
            }
            count = count.saturating_add(1);
            omitted = omitted.saturating_add(action.omitted_bytes);
            single = (count == 1).then(|| (step.step, action.action, action.tool.clone()));
        }
    }
    if count == 0 {
        return None;
    }
    let (step, action, summary) = match single {
        Some((step, action, tool)) => (
            Some(step),
            Some(action),
            format!(
                "step {step} action {action} ({tool}) output truncated, {omitted} bytes omitted in total"
            ),
        ),
        None => (
            None,
            None,
            format!("{count} action outputs truncated, {omitted} bytes omitted in total"),
        ),
    };
    Some(Anomaly {
        rule: "output_truncated".to_owned(),
        run: run.run,
        step,
        action,
        summary,
    })
}

/// Rule 6: the Run failed, carrying its stable class and error summary.
fn run_failed(run: &RunListItem, error_code: Option<&str>, error: Option<&str>) -> Option<Anomaly> {
    if run.status != RunStatus::Failed {
        return None;
    }
    let code = error_code.map(str::trim).filter(|code| !code.is_empty());
    let message = error.map(str::trim).filter(|error| !error.is_empty());
    let summary = match (code, message) {
        (Some(code), Some(message)) => format!("error_code {code}: {message}"),
        (Some(code), None) => format!("error_code {code}"),
        (None, Some(message)) => format!("error: {message}"),
        (None, None) => "run failed without a recorded error".to_owned(),
    };
    Some(Anomaly {
        rule: "run_failed".to_owned(),
        run: run.run,
        step: None,
        action: None,
        summary,
    })
}

/// Rule 7: a main Run succeeded without steps, actions, or a reply.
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
    Some(Anomaly {
        rule: "empty_finish".to_owned(),
        run: run.run,
        step: None,
        action: None,
        summary: "main run succeeded with no steps, no actions, and no reply".to_owned(),
    })
}

/// Rule 8: a recorded Step carries no usage.
fn missing_step_usages(run: &RunListItem, steps: &[TraceStep]) -> Vec<Anomaly> {
    ordered_steps(steps)
        .into_iter()
        .filter(|step| step.usage.is_none())
        .map(|step| Anomaly {
            rule: "missing_step_usage".to_owned(),
            run: run.run,
            step: Some(step.step),
            action: None,
            summary: format!("step {} has no recorded usage", step.step),
        })
        .collect()
}

/// Applies the single redaction pipeline to every text field of one report.
fn redact_run_report(report: &mut RunReport) {
    redact_option(&mut report.overview.model);
    redact_option(&mut report.overview.error_code);
    redact_option(&mut report.overview.error);
    for anomaly in &mut report.anomalies {
        anomaly.summary = redact_text(&anomaly.summary);
    }
    for action in &mut report.actions {
        action.tool = redact_text(&action.tool);
        action.summary = redact_text(&action.summary);
        redact_option(&mut action.result_hint);
        redact_option(&mut action.arguments);
        redact_option(&mut action.output);
        redact_option(&mut action.error);
    }
}

/// Redacts one optional text field.
fn redact_option(value: &mut Option<String>) {
    if let Some(text) = value {
        *text = redact_text(text);
    }
}

/// The authoritative redaction pipeline for every exported diagnostic text.
///
/// It first masks credentials with `neha::redact::mask`, then redacts sensitive
/// URL query values and long base64-shaped runs, then truncates on a character
/// boundary to at most 4 KiB.
fn redact_text(input: &str) -> String {
    let masked = neha::redact::mask(input);
    let scanned = redact_query_params(&masked);
    let scanned = redact_long_base64(&scanned);
    truncate_text(&scanned)
}

/// Whether a byte can start a query parameter name in `text` at `index`.
fn is_param_start(text: &str, index: usize) -> bool {
    let bytes = text.as_bytes();
    let Some(&byte) = bytes.get(index) else {
        return false;
    };
    if !(byte.is_ascii_alphabetic() || byte == b'_') {
        return false;
    }
    if index == 0 {
        return true;
    }
    let previous = bytes[index - 1];
    if matches!(
        previous,
        b'?' | b'&' | b'#' | b';' | b'(' | b'[' | b'{' | b'"' | b'\''
    ) || previous.is_ascii_whitespace()
    {
        return true;
    }
    if previous >= 0x80 {
        return text[..index]
            .chars()
            .next_back()
            .is_some_and(char::is_whitespace);
    }
    false
}

/// Whether a byte can continue a query parameter name.
fn is_param_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}

/// Whether a query parameter name carries a credential value.
fn is_sensitive_query_name(name: &str) -> bool {
    let normalized = name.to_ascii_lowercase().replace(['-', '.'], "_");
    matches!(
        normalized.as_str(),
        "token" | "access_token" | "api_key" | "key" | "secret" | "password"
    ) || normalized.ends_with("_token")
        || normalized.ends_with("_key")
        || normalized.ends_with("_secret")
        || normalized.ends_with("_password")
}

/// Whether a byte ends a query parameter value.
fn is_query_value_end(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(
            byte,
            b'&' | b'#' | b'"' | b'\'' | b'<' | b'>' | b')' | b',' | b';' | b'`'
        )
}

/// Replaces sensitive URL query parameter values with the redaction marker.
fn redact_query_params(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        if is_param_start(text, index) {
            let name_start = index;
            let mut name_end = index;
            while name_end < bytes.len() && is_param_name_byte(bytes[name_end]) {
                name_end += 1;
            }
            if name_end > name_start
                && name_end < bytes.len()
                && bytes[name_end] == b'='
                && is_sensitive_query_name(&text[name_start..name_end])
            {
                let value_start = name_end + 1;
                let (replacement_start, value_end) = match bytes.get(value_start) {
                    Some(&quote) if matches!(quote, b'"' | b'\'') => {
                        let content_start = value_start + 1;
                        let mut cursor = content_start;
                        while cursor < bytes.len() {
                            let byte = bytes[cursor];
                            if byte == quote || byte == b'\n' || byte == b'\r' {
                                break;
                            }
                            cursor += 1;
                        }
                        (content_start, cursor)
                    }
                    _ => {
                        let mut value_end = value_start;
                        while value_end < bytes.len() && !is_query_value_end(bytes[value_end]) {
                            value_end += 1;
                        }
                        (value_start, value_end)
                    }
                };
                out.push_str(&text[copied..replacement_start]);
                out.push_str(REDACTED);
                copied = value_end;
                index = value_end;
                continue;
            }
        }
        index += 1;
    }
    out.push_str(&text[copied..]);
    out
}

/// Whether a byte belongs to the base64-shaped character set.
fn is_base64_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=' | b'_' | b'-')
}

/// Replaces contiguous base64-shaped runs longer than 256 bytes.
fn redact_long_base64(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        if is_base64_byte(bytes[index]) {
            let start = index;
            while index < bytes.len() && is_base64_byte(bytes[index]) {
                index += 1;
            }
            if index - start > MAX_BASE64_RUN {
                out.push_str(&text[copied..start]);
                out.push_str(REDACTED);
                copied = index;
            }
        } else {
            index += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Truncates one text to at most 4 KiB on a character boundary, adding `…`.
fn truncate_text(text: &str) -> String {
    if text.len() <= MAX_TEXT_BYTES {
        return text.to_owned();
    }
    let ellipsis = '…';
    let mut end = MAX_TEXT_BYTES - ellipsis.len_utf8();
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut truncated = String::with_capacity(end + ellipsis.len_utf8());
    truncated.push_str(&text[..end]);
    truncated.push(ellipsis);
    truncated
}

/// Writes one HTML report to disk, creating its parent directory when needed.
fn write_html(path: &Path, html: &str) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create directory {}", parent.display()))?;
    }
    std::fs::write(path, html).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

/// Formats a duration in the compact units the CLI uses.
fn duration_text(milliseconds: u64) -> String {
    if milliseconds < 1_000 {
        format!("{milliseconds}ms")
    } else {
        format!("{}.{}s", milliseconds / 1_000, (milliseconds % 1_000) / 100)
    }
}

/// Prints one Run's human-readable diagnostic report.
fn write_run_report(out: &mut impl std::io::Write, report: &RunReport) -> Result<()> {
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
        facts.push(format!("duration {}", duration_text(duration)));
    }
    facts.push(format!("{} tokens", overview.total_tokens));
    facts.push(format!("{} actions", overview.action_count));
    facts.push(format!("{} steps", overview.step_count));
    writeln!(out, "  {}", facts.join(" · "))?;
    if let Some(code) = overview.error_code.as_deref() {
        writeln!(out, "  error_code {}", visible_text(code))?;
    }
    if let Some(error) = overview.error.as_deref() {
        writeln!(out, "  error {}", visible_text(error))?;
    }
    match &report.context {
        Some(context) => {
            let percent = context_percent_text(context.used, context.limit);
            writeln!(
                out,
                "  context: {percent} (used {} / limit {}, step {})",
                context.used, context.limit, context.step
            )?;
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
                writeln!(
                    out,
                    "    step {}: usage missing ({} actions)",
                    step.step, step.action_count
                )?;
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
            writeln!(
                out,
                "    {}: {}",
                visible_text(&anomaly.rule),
                visible_text(&anomaly.summary)
            )?;
        }
    }
    Ok(())
}

/// Prints a Chat's human-readable diagnostic report.
fn write_chat_report(out: &mut impl std::io::Write, document: &ChatDocument) -> Result<()> {
    let overview = &document.overview;
    writeln!(
        out,
        "Chat {}: {} run(s) (limit {})",
        overview.chat, overview.run_count, overview.limit
    )?;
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

/// Escapes every string inserted into the HTML report.
fn html_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// Returns a bar width percentage, clamped to 0..=100.
fn bar_width(part: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    let percent = (u128::from(part) * 100 / u128::from(total)).min(100);
    u32::try_from(percent).unwrap_or(100)
}

/// Renders the single-file, read-only HTML report for one Run.
fn render_run_html(report: &RunReport) -> String {
    let mut html = String::new();
    html.push_str(REPORT_HEAD);
    let _ = writeln!(
        html,
        "<h1>Neha diagnostic report</h1>\n<p class=\"muted\">Run <span class=\"mono\">{}</span></p>",
        html_escape(&report.overview.run.to_string())
    );
    render_run_body_html(&mut html, report);
    html.push_str(REPORT_TAIL);
    html
}

/// Renders the single-file, read-only HTML report for one Chat.
fn render_chat_html(document: &ChatDocument) -> String {
    let mut html = String::new();
    html.push_str(REPORT_HEAD);
    html.push_str("<h1>Neha diagnostic report</h1>\n");
    let overview = &document.overview;
    let _ = writeln!(
        html,
        "<p class=\"muted\">Chat <span class=\"mono\">{}</span> · {} run(s) · limit {}</p>",
        html_escape(&overview.chat.to_string()),
        overview.run_count,
        overview.limit
    );
    html.push_str("<h2>Chat overview</h2>\n<table class=\"overview\">\n<tbody>\n");
    let _ = writeln!(
        html,
        "<tr><th>Chat</th><td class=\"mono\">{}</td></tr>",
        html_escape(&overview.chat.to_string())
    );
    let _ = writeln!(
        html,
        "<tr><th>Runs</th><td>{}</td></tr>",
        overview.run_count
    );
    let _ = writeln!(
        html,
        "<tr><th>Failed runs</th><td>{}</td></tr>",
        overview.failed_count
    );
    let _ = writeln!(html, "<tr><th>Limit</th><td>{}</td></tr>", overview.limit);
    if overview.anomaly_counts.is_empty() {
        html.push_str("<tr><th>Anomaly counts</th><td>none</td></tr>\n");
    } else {
        let counts = overview
            .anomaly_counts
            .iter()
            .map(|(rule, count)| format!("{}={count}", html_escape(rule)))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(html, "<tr><th>Anomaly counts</th><td>{counts}</td></tr>");
    }
    html.push_str("</tbody>\n</table>\n<h2>Chat anomalies</h2>\n");
    render_anomalies_html(&mut html, &document.anomalies, true);
    for run in &document.runs {
        render_run_body_html(&mut html, run);
    }
    html.push_str(REPORT_TAIL);
    html
}

/// Renders one Run's HTML body.
fn render_run_body_html(html: &mut String, report: &RunReport) {
    let overview = &report.overview;
    html.push_str("<article class=\"run\">\n");
    let _ = writeln!(
        html,
        "<h2>Run <span class=\"mono\">{}</span>: {}</h2>",
        html_escape(&overview.run.to_string()),
        html_escape(overview.status.as_str())
    );
    html.push_str("<table class=\"overview\">\n<tbody>\n");
    let _ = writeln!(
        html,
        "<tr><th>Status</th><td>{}</td></tr>",
        html_escape(overview.status.as_str())
    );
    let _ = writeln!(
        html,
        "<tr><th>Chat</th><td class=\"mono\">{}</td></tr>",
        html_escape(&overview.chat.to_string())
    );
    let _ = writeln!(
        html,
        "<tr><th>Bot</th><td class=\"mono\">{}</td></tr>",
        html_escape(&overview.bot.to_string())
    );
    let _ = writeln!(
        html,
        "<tr><th>Origin</th><td>{}</td></tr>",
        html_escape(overview.origin.as_str())
    );
    let model = overview
        .model
        .as_deref()
        .map(html_escape)
        .unwrap_or_else(|| "unknown".to_owned());
    let _ = writeln!(html, "<tr><th>Model</th><td>{model}</td></tr>");
    let duration = overview
        .duration_ms
        .map(duration_text)
        .unwrap_or_else(|| "unknown".to_owned());
    let _ = writeln!(html, "<tr><th>Duration</th><td>{duration}</td></tr>");
    let _ = writeln!(
        html,
        "<tr><th>Total tokens</th><td>{}</td></tr>",
        overview.total_tokens
    );
    let _ = writeln!(
        html,
        "<tr><th>Actions</th><td>{}</td></tr>",
        overview.action_count
    );
    let _ = writeln!(
        html,
        "<tr><th>Steps</th><td>{}</td></tr>",
        overview.step_count
    );
    let error_code = overview
        .error_code
        .as_deref()
        .map(html_escape)
        .unwrap_or_else(|| "none".to_owned());
    let _ = writeln!(html, "<tr><th>Error code</th><td>{error_code}</td></tr>");
    let error = overview
        .error
        .as_deref()
        .map(html_escape)
        .unwrap_or_else(|| "none".to_owned());
    let _ = writeln!(html, "<tr><th>Error</th><td>{error}</td></tr>");
    html.push_str("</tbody>\n</table>\n<h3>Context</h3>\n");
    render_context_html(html, report.context.as_ref());
    html.push_str("<h3>Steps</h3>\n");
    render_steps_html(html, &report.steps);
    html.push_str("<h3>Anomalies</h3>\n");
    render_anomalies_html(html, &report.anomalies, false);
    html.push_str("<h3>Actions</h3>\n");
    render_actions_html(html, &report.actions);
    html.push_str("</article>\n");
}

/// Renders the context composition bars or the unavailable marker.
fn render_context_html(html: &mut String, context: Option<&RunContextBreakdown>) {
    let Some(context) = context else {
        html.push_str("<p class=\"muted\">context unavailable</p>\n");
        return;
    };
    let used_percent = context_percent_text(context.used, context.limit);
    let usage_width = if context.limit == 0 {
        0
    } else {
        bar_width(context.used, u64::from(context.limit))
    };
    let _ = writeln!(
        html,
        "<p>Used {} of {} tokens ({used_percent} at step {})</p>",
        context.used, context.limit, context.step
    );
    let _ = writeln!(
        html,
        "<div class=\"bar\"><span style=\"width: {usage_width}%\"></span></div>"
    );
    for (label, value) in [
        ("Fixed instructions and tools", context.fixed),
        ("Memory", context.memory),
        ("Conversation and attachments", context.conversation),
        ("Action results", context.actions),
    ] {
        let share = share_percent_text(value, context.used);
        let width = bar_width(value, context.used);
        let _ = writeln!(
            html,
            "<div class=\"bar-row\"><span>{}</span><div class=\"bar\"><span style=\"width: {width}%\"></span></div><span class=\"mono\">{value} ({share})</span></div>",
            html_escape(label)
        );
    }
}

/// Renders the per-step input and cache hit table.
fn render_steps_html(html: &mut String, steps: &[StepView]) {
    if steps.is_empty() {
        html.push_str("<p class=\"muted\">No steps recorded.</p>\n");
        return;
    }
    html.push_str("<table>\n<thead><tr><th>Step</th><th>Prompt tokens</th><th>Uncached input</th><th>Cache read</th><th>Cache write</th><th>Cache hit</th><th>Output tokens</th><th>Actions</th></tr></thead>\n<tbody>\n");
    for step in steps {
        let hit = step
            .cache_hit_percent
            .map(|percent| format!("{percent:.1}%"))
            .unwrap_or_else(|| "n/a".to_owned());
        let (prompt, uncached, read, write, output, hit) = if step.usage_missing {
            (
                "—".to_owned(),
                "—".to_owned(),
                "—".to_owned(),
                "—".to_owned(),
                "—".to_owned(),
                "usage missing".to_owned(),
            )
        } else {
            (
                step.prompt_tokens.to_string(),
                step.uncached_input.to_string(),
                step.cache_read.to_string(),
                step.cache_write.to_string(),
                step.output.to_string(),
                hit,
            )
        };
        let _ = writeln!(
            html,
            "<tr><td>{}</td><td>{prompt}</td><td>{uncached}</td><td>{read}</td><td>{write}</td><td>{hit}</td><td>{output}</td><td>{}</td></tr>",
            step.step, step.action_count
        );
    }
    html.push_str("</tbody>\n</table>\n");
}

/// Renders the anomaly list grouped by rule name.
fn render_anomalies_html(html: &mut String, anomalies: &[Anomaly], show_run: bool) {
    if anomalies.is_empty() {
        html.push_str("<p class=\"muted\">No anomalies detected.</p>\n");
        return;
    }
    let mut grouped: BTreeMap<&str, Vec<&Anomaly>> = BTreeMap::new();
    for anomaly in anomalies {
        grouped
            .entry(anomaly.rule.as_str())
            .or_default()
            .push(anomaly);
    }
    for (rule, entries) in grouped {
        let _ = writeln!(
            html,
            "<h4>{} <span class=\"badge\">{}</span></h4>\n<ul>",
            html_escape(rule),
            entries.len()
        );
        for anomaly in entries {
            let text = if show_run {
                format!("run {} — {}", anomaly.run, anomaly.summary)
            } else {
                anomaly.summary.clone()
            };
            let _ = writeln!(html, "<li>{}</li>", html_escape(&text));
        }
        html.push_str("</ul>\n");
    }
}

/// Renders the redacted action summaries.
fn render_actions_html(html: &mut String, actions: &[ActionView]) {
    if actions.is_empty() {
        html.push_str("<p class=\"muted\">No actions recorded.</p>\n");
        return;
    }
    for action in actions {
        html.push_str("<div class=\"action\">\n");
        let hint = action
            .result_hint
            .as_deref()
            .map(|hint| format!(" · {}", html_escape(hint)))
            .unwrap_or_default();
        let _ = writeln!(
            html,
            "<p><span class=\"mono\">{}</span> <span class=\"badge\">{}</span> — {}{hint}</p>",
            html_escape(&action.tool),
            html_escape(action.status.as_str()),
            html_escape(&action.summary)
        );
        let _ = writeln!(
            html,
            "<p class=\"muted\">step {} · action <span class=\"mono\">{}</span> · truncated {} · omitted {} bytes</p>",
            action.step,
            html_escape(&action.action.to_string()),
            action.truncated,
            action.omitted_bytes
        );
        if let Some(arguments) = action.arguments.as_deref() {
            html.push_str("<p>Arguments</p>\n<pre>");
            html.push_str(&html_escape(arguments));
            html.push_str("</pre>\n");
        } else {
            html.push_str("<p class=\"muted\">Arguments not loaded.</p>\n");
        }
        if let Some(output) = action.output.as_deref() {
            html.push_str("<p>Output</p>\n<pre>");
            html.push_str(&html_escape(output));
            html.push_str("</pre>\n");
        } else {
            html.push_str("<p class=\"muted\">Output not loaded.</p>\n");
        }
        if let Some(error) = action.error.as_deref() {
            html.push_str("<p>Error</p>\n<pre>");
            html.push_str(&html_escape(error));
            html.push_str("</pre>\n");
        }
        html.push_str("</div>\n");
    }
}

/// The report's self-contained head and inline paper-and-ink styles.
const REPORT_HEAD: &str = concat!(
    "<!DOCTYPE html>\n",
    "<html lang=\"en\">\n",
    "<head>\n",
    "<meta charset=\"utf-8\">\n",
    "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
    "<title>Neha diagnostic report</title>\n",
    "<style>\n",
    ":root { color-scheme: light; }\n",
    "* { box-sizing: border-box; }\n",
    "body { margin: 0; padding: 2rem 1.25rem; background: #f6f2e8; color: #24211c; ",
    "font: 15px/1.55 -apple-system, BlinkMacSystemFont, \"Segoe UI\", sans-serif; }\n",
    "main { max-width: 980px; margin: 0 auto; }\n",
    "h1 { font-size: 1.6rem; margin: 0 0 .25rem; letter-spacing: -.01em; }\n",
    "h2 { font-size: 1.15rem; margin: 2rem 0 .6rem; border-bottom: 1px solid #d9d1c0; ",
    "padding-bottom: .25rem; }\n",
    "h3 { font-size: 1rem; margin: 1.2rem 0 .4rem; }\n",
    "h4 { font-size: .95rem; margin: 1rem 0 .3rem; }\n",
    "p, li { margin: .25rem 0; }\n",
    ".mono, pre { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; }\n",
    "pre { margin: .35rem 0; padding: .6rem .75rem; background: #fbf9f3; ",
    "border: 1px solid #ddd4c2; border-radius: 4px; white-space: pre-wrap; ",
    "overflow-wrap: anywhere; max-height: 24rem; overflow: auto; }\n",
    "table { width: 100%; border-collapse: collapse; margin: .5rem 0; font-size: .92rem; }\n",
    "th, td { text-align: left; vertical-align: top; padding: .4rem .5rem; ",
    "border-bottom: 1px solid #e2dac9; }\n",
    "th { font-weight: 600; color: #4a4338; }\n",
    ".muted { color: #6a6255; }\n",
    ".badge { display: inline-block; padding: .05rem .4rem; border: 1px solid #c9bfa9; ",
    "border-radius: 3px; font-size: .82rem; }\n",
    ".bar { height: 10px; background: #e8e1d2; border-radius: 2px; overflow: hidden; }\n",
    ".bar > span { display: block; height: 100%; background: #7a5a3a; }\n",
    ".bar-row { display: grid; grid-template-columns: minmax(11rem, 1.2fr) 3fr ",
    "minmax(5rem, auto); gap: .6rem; align-items: center; margin: .3rem 0; }\n",
    ".run { margin-top: 2.2rem; padding-top: 1rem; border-top: 2px solid #d9d1c0; }\n",
    ".action { margin: .8rem 0; padding: .4rem .6rem; background: #fbf9f3; ",
    "border-left: 3px solid #c9bfa9; }\n",
    "</style>\n",
    "</head>\n",
    "<body>\n",
    "<main>\n",
);

/// The report's closing tags.
const REPORT_TAIL: &str = "</main>\n</body>\n</html>\n";

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use clap::Parser as _;
    use neha::id::Id;
    use neha::record::{ActionStatus, RunOrigin, RunStatus};
    use neha::surface::{
        CommandCall, RunContextBreakdown, RunItemDetail, RunItemDetailResult, RunItemTarget,
        RunListItem, RunTraceResult, TraceAction, TraceDirection, TraceStep,
    };
    use neha::usage::Usage;
    use serde_json::{Value, json};

    use super::{
        ActionView, Anomaly, ChatDocument, ChatOverview, DiagCommand, RESTART_UNKNOWN_TIER1_MARKER,
        RESTART_UNKNOWN_TIER2_MARKER, RunDocument, RunOverview, RunReport, StepView, TraceAnswer,
        cache_hit_drops, collect_trace, context_pressure_high, empty_finish, html_escape,
        missing_step_usages, output_truncated, redact_run_report, redact_text, render_chat_html,
        render_run_html, repeated_tool_errors, run_failed, unfinished_actions, write_run_report,
    };
    use crate::cli::{Cli, Top};

    /// Builds one typed fixture from a JSON literal.
    fn fixture<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).expect("the fixture fits its type")
    }

    /// Merges extra fields into one JSON fixture object.
    fn with(base: Value, extra: Value) -> Value {
        match (base, extra) {
            (Value::Object(mut base), Value::Object(extra)) => {
                for (key, value) in extra {
                    base.insert(key, value);
                }
                Value::Object(base)
            }
            (_, extra) => extra,
        }
    }

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    /// One usage fixture.
    fn usage(uncached_input: u64, cache_read: u64, cache_write: u64, output: u64) -> Usage {
        Usage {
            uncached_input,
            cache_read,
            cache_write,
            output,
            reasoning: 0,
            web_search_requests: 0,
        }
    }

    /// One usage fixture with a known prompt total and cache read.
    fn usage_with_prompt(prompt: u64, cache_read: u64) -> Usage {
        usage(prompt.saturating_sub(cache_read), cache_read, 0, 0)
    }

    /// One Run header fixture.
    fn run_item(status: RunStatus, extra: Value) -> RunListItem {
        fixture(with(
            json!({
                "run": Id::new(),
                "chat": Id::new(),
                "bot": Id::new(),
                "message": Id::new(),
                "origin": "user",
                "status": status,
                "action_count": 0,
                "has_reasoning": false,
                "has_details": false,
                "total_tokens": 0,
            }),
            extra,
        ))
    }

    /// One TraceAction fixture.
    fn trace_action(tool: &str, status: ActionStatus, extra: Value) -> TraceAction {
        fixture(with(
            json!({
                "action": Id::new(),
                "tool": tool,
                "status": status,
                "summary": tool,
                "arguments": {"inlined": false, "bytes": 0},
                "output": {"inlined": false, "bytes": 0},
                "truncated": false,
                "omitted_bytes": 0,
            }),
            extra,
        ))
    }

    /// One TraceStep fixture.
    fn trace_step(
        step: u32,
        actions: Vec<TraceAction>,
        usage: Option<Usage>,
        extra: Value,
    ) -> TraceStep {
        let mut value = json!({
            "step": step,
            "omitted_actions": 0,
            "actions": actions,
        });
        if let Some(usage) = usage {
            value = with(value, json!({"usage": usage}));
        }
        fixture(with(value, extra))
    }

    /// One RunTraceResult page fixture.
    fn trace_page(
        run: RunListItem,
        step_count: u32,
        steps: Vec<TraceStep>,
        has_later: bool,
        next_action_cursor: Option<u32>,
    ) -> RunTraceResult {
        let mut value = json!({
            "run": run,
            "step_count": step_count,
            "steps": steps,
            "has_earlier": false,
            "has_later": has_later,
        });
        if let Some(cursor) = next_action_cursor {
            value = with(value, json!({"next_action_cursor": cursor}));
        }
        fixture(value)
    }

    /// One context breakdown fixture.
    fn context_fixture() -> RunContextBreakdown {
        RunContextBreakdown {
            step: 2,
            used: 9_000,
            limit: 10_000,
            fixed: 1_000,
            memory: 1_000,
            conversation: 5_000,
            actions: 2_000,
        }
    }

    /// One minimal RunReport fixture for output tests.
    fn minimal_report(context: Option<RunContextBreakdown>) -> RunReport {
        let run = Id::new();
        RunReport {
            overview: RunOverview {
                run,
                chat: Id::new(),
                bot: Id::new(),
                status: RunStatus::Failed,
                origin: RunOrigin::User,
                model: Some("test-model".to_owned()),
                duration_ms: Some(1_500),
                total_tokens: 1_234,
                action_count: 1,
                step_count: 1,
                error_code: Some("provider_error".to_owned()),
                error: Some("provider failed".to_owned()),
            },
            context,
            steps: vec![StepView {
                step: 1,
                usage_missing: false,
                prompt_tokens: 9_000,
                uncached_input: 1_000,
                cache_read: 8_000,
                cache_write: 0,
                output: 100,
                cache_hit_percent: Some(88.9),
                action_count: 1,
            }],
            anomalies: vec![Anomaly {
                rule: "run_failed".to_owned(),
                run,
                step: None,
                action: None,
                summary: "error_code provider_error: provider failed".to_owned(),
            }],
            actions: vec![ActionView {
                step: 1,
                action: Id::new(),
                tool: "shell".to_owned(),
                status: ActionStatus::Failed,
                summary: "run command".to_owned(),
                result_hint: Some("exit 1".to_owned()),
                arguments: Some("{\"command\":\"echo hi\"}".to_owned()),
                output: Some("hello".to_owned()),
                error: Some("exit 1".to_owned()),
                truncated: false,
                omitted_bytes: 0,
                exit_code: Some(1),
            }],
        }
    }

    #[test]
    fn diag_parses_run_and_chat_options_and_rejects_bad_limits() {
        let run = Id::new();
        let run_text = run.to_string();
        match parse(&["diag", "run", &run_text, "--out", "report.html", "--json"]) {
            Top::Diag {
                command:
                    DiagCommand::Run {
                        run: parsed,
                        out,
                        json,
                    },
            } => {
                assert_eq!(parsed, run);
                assert_eq!(out, Some(PathBuf::from("report.html")));
                assert!(json);
            }
            _ => panic!("diag run did not parse"),
        }
        match parse(&["diag", "run", &run_text]) {
            Top::Diag {
                command: DiagCommand::Run { out, json, .. },
            } => {
                assert_eq!(out, None);
                assert!(!json);
            }
            _ => panic!("diag run did not parse without flags"),
        }

        let chat = Id::new();
        let chat_text = chat.to_string();
        match parse(&["diag", "chat", &chat_text]) {
            Top::Diag {
                command:
                    DiagCommand::Chat {
                        chat: parsed,
                        limit,
                        out,
                        json,
                    },
            } => {
                assert_eq!(parsed, chat);
                assert_eq!(limit, 10);
                assert_eq!(out, None);
                assert!(!json);
            }
            _ => panic!("diag chat did not parse"),
        }
        match parse(&[
            "diag",
            "chat",
            &chat_text,
            "--limit",
            "5",
            "--out",
            "chat.html",
            "--json",
        ]) {
            Top::Diag {
                command:
                    DiagCommand::Chat {
                        chat: parsed,
                        limit,
                        out,
                        json,
                    },
            } => {
                assert_eq!(parsed, chat);
                assert_eq!(limit, 5);
                assert_eq!(out, Some(PathBuf::from("chat.html")));
                assert!(json);
            }
            _ => panic!("diag chat options did not parse"),
        }
        assert!(
            Cli::try_parse_from(["neha", "diag", "chat", &chat_text, "--limit", "0"]).is_err(),
            "diag chat accepted a limit below 1"
        );
        assert!(
            Cli::try_parse_from(["neha", "diag", "chat", &chat_text, "--limit", "51"]).is_err(),
            "diag chat accepted a limit above 50"
        );
    }

    #[test]
    fn unfinished_actions_only_flag_terminal_runs_with_open_actions() {
        let run = run_item(RunStatus::Failed, json!({}));
        let unknown = trace_action("shell", ActionStatus::Unknown, json!({}));
        let running = trace_action(
            "read_file",
            ActionStatus::Failed,
            json!({"in_progress": true}),
        );
        let found = unfinished_actions(
            &run,
            &[trace_step(1, vec![unknown, running], None, json!({}))],
        );
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found
                .iter()
                .all(|anomaly| anomaly.rule == "unfinished_action")
        );

        let running_run = run_item(RunStatus::Running, json!({}));
        let unknown = trace_action("shell", ActionStatus::Unknown, json!({}));
        assert!(
            unfinished_actions(
                &running_run,
                &[trace_step(1, vec![unknown], None, json!({}))]
            )
            .is_empty()
        );

        let succeeded = trace_action("shell", ActionStatus::Succeeded, json!({}));
        assert!(
            unfinished_actions(&run, &[trace_step(1, vec![succeeded], None, json!({}))]).is_empty()
        );

        // Restart-closed Unknown actions are expected history on a succeeded
        // Run, but an in-progress marker or an ordinary Unknown still flags.
        let succeeded_run = run_item(RunStatus::Succeeded, json!({}));
        let tier1 = trace_action(
            "read_file",
            ActionStatus::Unknown,
            json!({"error": RESTART_UNKNOWN_TIER1_MARKER}),
        );
        let tier2 = trace_action(
            "shell",
            ActionStatus::Unknown,
            json!({"error": format!("{RESTART_UNKNOWN_TIER2_MARKER}\\nprotocol")}),
        );
        assert!(
            unfinished_actions(
                &succeeded_run,
                &[trace_step(1, vec![tier1, tier2], None, json!({}))]
            )
            .is_empty()
        );
        let still_running = trace_action(
            "shell",
            ActionStatus::Unknown,
            json!({
                "in_progress": true,
                "error": RESTART_UNKNOWN_TIER2_MARKER,
            }),
        );
        let ordinary = trace_action(
            "shell",
            ActionStatus::Unknown,
            json!({"error": "the Computer went offline"}),
        );
        let found = unfinished_actions(
            &succeeded_run,
            &[trace_step(
                1,
                vec![still_running, ordinary],
                None,
                json!({}),
            )],
        );
        assert_eq!(found.len(), 2, "{found:?}");
    }

    #[test]
    fn cache_hit_drop_uses_exact_forty_point_threshold_and_4096_floor() {
        let run = run_item(RunStatus::Succeeded, json!({}));
        let drop = |prev_cache: u64, curr_cache: u64, curr_prompt: u64| {
            let steps = vec![
                trace_step(
                    1,
                    Vec::new(),
                    Some(usage_with_prompt(10_000, prev_cache)),
                    json!({}),
                ),
                trace_step(
                    2,
                    Vec::new(),
                    Some(usage_with_prompt(curr_prompt, curr_cache)),
                    json!({}),
                ),
            ];
            cache_hit_drops(&run, &steps)
        };

        let exact = drop(8_000, 4_000, 10_000);
        assert_eq!(exact.len(), 1, "{exact:?}");
        assert_eq!(exact[0].rule, "cache_hit_drop");
        assert_eq!(exact[0].step, Some(2));
        assert!(exact[0].summary.contains("80.0%"), "{}", exact[0].summary);
        assert!(exact[0].summary.contains("40.0%"), "{}", exact[0].summary);

        assert!(
            drop(8_000, 4_010, 10_000).is_empty(),
            "39.9 points must not report"
        );
        assert!(
            drop(8_000, 0, 4_095).is_empty(),
            "a prompt below 4096 tokens must not report"
        );
        assert_eq!(drop(8_000, 0, 4_096).len(), 1);

        let zero_previous = vec![
            trace_step(1, Vec::new(), Some(usage(0, 0, 0, 0)), json!({})),
            trace_step(2, Vec::new(), Some(usage_with_prompt(4_096, 0)), json!({})),
        ];
        assert!(cache_hit_drops(&run, &zero_previous).is_empty());

        let small_previous = vec![
            trace_step(1, Vec::new(), Some(usage_with_prompt(100, 100)), json!({})),
            trace_step(2, Vec::new(), Some(usage_with_prompt(4_096, 0)), json!({})),
        ];
        assert_eq!(cache_hit_drops(&run, &small_previous).len(), 1);
    }

    #[test]
    fn context_pressure_threshold_is_exact_and_handles_missing_context() {
        let run = run_item(RunStatus::Succeeded, json!({}));
        let mut context = context_fixture();
        context.used = 750;
        context.limit = 1_000;
        let anomaly = context_pressure_high(&run, Some(&context)).expect("75% reports");
        assert_eq!(anomaly.rule, "context_pressure_high");
        assert!(anomaly.summary.contains("75.0%"), "{}", anomaly.summary);

        context.used = 749;
        assert!(context_pressure_high(&run, Some(&context)).is_none());
        assert!(context_pressure_high(&run, None).is_none());
        context.limit = 0;
        context.used = 0;
        assert!(context_pressure_high(&run, Some(&context)).is_none());
    }

    #[test]
    fn repeated_tool_errors_count_consecutive_failures_per_tool() {
        let run = run_item(RunStatus::Failed, json!({}));
        let failed_one = trace_action("shell", ActionStatus::Failed, json!({}));
        let failed_two = trace_action("shell", ActionStatus::Failed, json!({}));
        let found = repeated_tool_errors(
            &run,
            &[trace_step(1, vec![failed_one, failed_two], None, json!({}))],
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].rule, "repeated_tool_error");
        assert!(found[0].summary.contains("2 times"), "{}", found[0].summary);

        let single = trace_action("shell", ActionStatus::Failed, json!({}));
        assert!(
            repeated_tool_errors(&run, &[trace_step(1, vec![single], None, json!({}))]).is_empty()
        );

        let failed = trace_action("shell", ActionStatus::Failed, json!({}));
        let succeeded = trace_action("shell", ActionStatus::Succeeded, json!({}));
        let failed_again = trace_action("shell", ActionStatus::Failed, json!({}));
        assert!(
            repeated_tool_errors(
                &run,
                &[trace_step(
                    1,
                    vec![failed, succeeded, failed_again],
                    None,
                    json!({}),
                )]
            )
            .is_empty()
        );

        let failed_shell = trace_action("shell", ActionStatus::Failed, json!({}));
        let failed_read = trace_action("read_file", ActionStatus::Failed, json!({}));
        assert!(
            repeated_tool_errors(
                &run,
                &[trace_step(
                    1,
                    vec![failed_shell, failed_read],
                    None,
                    json!({}),
                )]
            )
            .is_empty()
        );

        let failed_shell = trace_action("shell", ActionStatus::Failed, json!({}));
        let succeeded_read = trace_action("read_file", ActionStatus::Succeeded, json!({}));
        let failed_shell_again = trace_action("shell", ActionStatus::Failed, json!({}));
        let interleaved = repeated_tool_errors(
            &run,
            &[trace_step(
                1,
                vec![failed_shell, succeeded_read, failed_shell_again],
                None,
                json!({}),
            )],
        );
        assert_eq!(interleaved.len(), 1, "{interleaved:?}");
        assert_eq!(interleaved[0].rule, "repeated_tool_error");

        let failed = trace_action("shell", ActionStatus::Failed, json!({}));
        let errored = trace_action("shell", ActionStatus::Succeeded, json!({"error": "boom"}));
        assert_eq!(
            repeated_tool_errors(
                &run,
                &[trace_step(1, vec![failed, errored], None, json!({}))]
            )
            .len(),
            1
        );

        let failed = trace_action("shell", ActionStatus::Failed, json!({}));
        let timed_out = trace_action("shell", ActionStatus::TimedOut, json!({}));
        assert_eq!(
            repeated_tool_errors(
                &run,
                &[trace_step(1, vec![failed, timed_out], None, json!({}))]
            )
            .len(),
            1
        );
    }

    #[test]
    fn truncated_outputs_sum_omitted_bytes() {
        let run = run_item(RunStatus::Succeeded, json!({}));
        let first = trace_action(
            "shell",
            ActionStatus::Succeeded,
            json!({"truncated": true, "omitted_bytes": 100}),
        );
        let second = trace_action(
            "read_file",
            ActionStatus::Succeeded,
            json!({"truncated": true, "omitted_bytes": 42}),
        );
        let anomaly =
            output_truncated(&run, &[trace_step(1, vec![first, second], None, json!({}))])
                .expect("truncated outputs report");
        assert_eq!(anomaly.rule, "output_truncated");
        assert!(anomaly.summary.contains("2 action outputs truncated"));
        assert!(anomaly.summary.contains("142 bytes omitted"));
        assert_eq!(anomaly.step, None);
        assert_eq!(anomaly.action, None);

        let single = trace_action(
            "shell",
            ActionStatus::Succeeded,
            json!({"truncated": true, "omitted_bytes": 7}),
        );
        let anomaly = output_truncated(&run, &[trace_step(3, vec![single], None, json!({}))])
            .expect("one truncated output reports");
        assert_eq!(anomaly.step, Some(3));
        assert!(anomaly.action.is_some());
        assert!(anomaly.summary.contains("7 bytes omitted"));

        let kept = trace_action("shell", ActionStatus::Succeeded, json!({}));
        assert!(output_truncated(&run, &[trace_step(1, vec![kept], None, json!({}))]).is_none());
    }

    #[test]
    fn run_failed_carries_error_code_and_error() {
        let failed = run_item(RunStatus::Failed, json!({}));
        let anomaly = run_failed(&failed, Some("provider_error"), Some("upstream failed"))
            .expect("failed run reports");
        assert_eq!(anomaly.rule, "run_failed");
        assert!(anomaly.summary.contains("provider_error"));
        assert!(anomaly.summary.contains("upstream failed"));

        let succeeded = run_item(RunStatus::Succeeded, json!({}));
        assert!(run_failed(&succeeded, Some("provider_error"), Some("ignored")).is_none());

        let empty = run_failed(&failed, None, None).expect("failed run reports without error");
        assert!(empty.summary.contains("run failed"));
    }

    #[test]
    fn empty_finish_requires_main_succeeded_run_without_steps_actions_or_reply() {
        let main = run_item(RunStatus::Succeeded, json!({}));
        let anomaly = empty_finish(&main, 0, &[]).expect("empty finish reports");
        assert_eq!(anomaly.rule, "empty_finish");

        let subagent = run_item(RunStatus::Succeeded, json!({"origin": "subagent"}));
        assert!(empty_finish(&subagent, 0, &[]).is_none());

        let with_reply = run_item(RunStatus::Succeeded, json!({"reply": Id::new()}));
        assert!(empty_finish(&with_reply, 0, &[]).is_none());

        let with_action = run_item(RunStatus::Succeeded, json!({"action_count": 1}));
        assert!(empty_finish(&with_action, 0, &[]).is_none());

        assert!(empty_finish(&main, 1, &[]).is_none());

        let failed = run_item(RunStatus::Failed, json!({}));
        assert!(empty_finish(&failed, 0, &[]).is_none());
    }

    #[test]
    fn missing_step_usage_flags_each_step_without_usage() {
        let run = run_item(RunStatus::Succeeded, json!({}));
        let steps = vec![
            trace_step(1, Vec::new(), Some(usage(1, 2, 3, 4)), json!({})),
            trace_step(2, Vec::new(), None, json!({})),
            trace_step(3, Vec::new(), None, json!({})),
        ];
        let found = missing_step_usages(&run, &steps);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].step, Some(2));
        assert_eq!(found[1].step, Some(3));
        assert!(
            found
                .iter()
                .all(|anomaly| anomaly.rule == "missing_step_usage")
        );

        let all_used = vec![
            trace_step(1, Vec::new(), Some(usage(1, 2, 3, 4)), json!({})),
            trace_step(2, Vec::new(), Some(usage(5, 6, 7, 8)), json!({})),
        ];
        assert!(missing_step_usages(&run, &all_used).is_empty());
        assert!(missing_step_usages(&run, &[]).is_empty());
    }

    #[test]
    fn redact_text_masks_credentials_url_params_and_long_base64() {
        let bearer = "Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789";
        let redacted = redact_text(bearer);
        assert!(redacted.contains("[redacted]"), "{redacted}");
        assert!(!redacted.contains("abcdefghijklmnopqrstuvwxyz0123456789"));

        let sk = "key sk-AbCdEfGhIjKlMnOpQrStUvWx123456 end";
        let redacted = redact_text(sk);
        assert!(
            !redacted.contains("sk-AbCdEfGhIjKlMnOpQrStUvWx123456"),
            "{redacted}"
        );
        assert!(redacted.contains("[redacted]"), "{redacted}");

        let ghp = "token ghp_abcdefghijklmnopqrstuvwxyz0123456789 done";
        let redacted = redact_text(ghp);
        assert!(
            !redacted.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
            "{redacted}"
        );
        assert!(redacted.contains("[redacted]"), "{redacted}");

        let slack = "slack xoxb-123456789012345678901234-abcdefgh done";
        let redacted = redact_text(slack);
        assert!(
            !redacted.contains("xoxb-123456789012345678901234-abcdefgh"),
            "{redacted}"
        );
        assert!(redacted.contains("[redacted]"), "{redacted}");

        let url = "https://example.test/cb?token=alpha111&access_token=beta222&api_key=gamma333&key=delta444&secret=epsilon555&password=zeta666&refresh_token=eta777&client_secret=theta888&keep=visible";
        let redacted = redact_text(url);
        for secret in [
            "alpha111",
            "beta222",
            "gamma333",
            "delta444",
            "epsilon555",
            "zeta666",
            "eta777",
            "theta888",
        ] {
            assert!(
                !redacted.contains(secret),
                "{secret} survived in {redacted}"
            );
        }
        assert!(redacted.contains("keep=visible"), "{redacted}");
        assert_eq!(redacted.matches("[redacted]").count(), 8, "{redacted}");
        assert_eq!(redact_text(&redacted), redacted);

        let long = "QUJD".repeat(65);
        assert_eq!(long.len(), 260);
        assert_eq!(redact_text(&long), "[redacted]");

        let boundary = format!("{}Q", "QUJD".repeat(64));
        assert_eq!(boundary.len(), 257);
        assert_eq!(redact_text(&boundary), "[redacted]");

        let short = "QUJD".repeat(64);
        assert_eq!(short.len(), 256);
        assert_eq!(redact_text(&short), short);
        let embedded = format!("before {short} after");
        assert_eq!(redact_text(&embedded), embedded);
    }

    #[test]
    fn redact_text_masks_fragment_hyphen_and_quoted_query_values() {
        let fragment = "https://example.test/cb#access_token=SECRET123&token_type=bearer";
        let redacted = redact_text(fragment);
        assert!(!redacted.contains("SECRET123"), "{redacted}");
        assert!(redacted.contains("access_token=[redacted]"), "{redacted}");
        assert!(redacted.contains("token_type=bearer"), "{redacted}");
        assert_eq!(redact_text(&redacted), redacted);

        let hyphen =
            "https://example.test/cb?api-key=SECRET123&access-token=SECRET456&x-api-key=SECRET789";
        let redacted = redact_text(hyphen);
        for secret in ["SECRET123", "SECRET456", "SECRET789"] {
            assert!(
                !redacted.contains(secret),
                "{secret} survived in {redacted}"
            );
        }
        assert!(redacted.contains("api-key=[redacted]"), "{redacted}");
        assert!(redacted.contains("access-token=[redacted]"), "{redacted}");
        assert!(redacted.contains("x-api-key=[redacted]"), "{redacted}");
        assert_eq!(redact_text(&redacted), redacted);

        let upper = "https://example.test/cb?TOKEN=SECRET123";
        let redacted = redact_text(upper);
        assert!(!redacted.contains("SECRET123"), "{redacted}");
        assert!(redacted.contains("TOKEN=[redacted]"), "{redacted}");
        assert_eq!(redact_text(&redacted), redacted);

        let quoted = "https://example.test/cb?token=\"SECRET123\"&api_key='SECRET456'&keep=visible";
        let redacted = redact_text(quoted);
        assert!(!redacted.contains("SECRET123"), "{redacted}");
        assert!(!redacted.contains("SECRET456"), "{redacted}");
        assert!(redacted.contains("token=\"[redacted]\""), "{redacted}");
        assert!(redacted.contains("api_key='[redacted]'"), "{redacted}");
        assert!(redacted.contains("keep=visible"), "{redacted}");
        assert_eq!(redact_text(&redacted), redacted);

        let unterminated = "token=\"SECRET123\nnext=1";
        let redacted = redact_text(unterminated);
        assert!(!redacted.contains("SECRET123"), "{redacted}");
        assert!(redacted.contains("token=\"[redacted]\n"), "{redacted}");
        assert!(redacted.contains("next=1"), "{redacted}");
        assert_eq!(redact_text(&redacted), redacted);
    }

    #[test]
    fn redact_text_masks_other_vendor_keys_and_userinfo() {
        for input in [
            "google AIzaSyABCDEFGHIJKLMNOPQRSTUVWXYZ123456 end",
            "aws AKIAIOSFODNN7EXAMPLE end",
            "url https://user:pass@example.test/path end",
            "-----BEGIN PRIVATE KEY-----\nMIIBVQIBADANBgkqhkiG9w0BAQEFAASCAT8wggE7AgEAAkEA\n-----END PRIVATE KEY-----",
        ] {
            let redacted = redact_text(input);
            assert!(redacted.contains("[redacted]"), "{input}: {redacted}");
        }
        assert!(!redact_text("url https://user:pass@example.test/path end").contains("user:pass"));
    }

    #[test]
    fn redact_text_truncates_on_character_boundaries() {
        let ascii = "word ".repeat(1_000);
        let truncated = redact_text(&ascii);
        assert!(truncated.len() <= 4_096, "{}", truncated.len());
        assert!(
            truncated.ends_with('…'),
            "{}",
            &truncated[truncated.len() - 4..]
        );

        let wide = "界".repeat(2_000);
        let truncated = redact_text(&wide);
        assert!(truncated.len() <= 4_096, "{}", truncated.len());
        assert!(truncated.ends_with('…'));
        assert!(
            truncated
                .chars()
                .all(|character| character == '界' || character == '…')
        );

        let exact = format!("{}x", "word ".repeat(819));
        assert_eq!(exact.len(), 4_096);
        assert_eq!(redact_text(&exact), exact);
    }

    #[test]
    fn html_escapes_injected_text_and_avoids_external_assets() {
        let mut report = minimal_report(Some(context_fixture()));
        report.overview.error = Some("</script><script>alert(2)</script>".to_owned());
        report.actions[0].summary = "</td><script>alert(1)</script>".to_owned();
        report.actions[0].output = Some("</td><script>alert(1)</script>".to_owned());
        report.actions[0].error = Some("\" onmouseover=\"x".to_owned());
        let html = render_run_html(&report);
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("</td><script>"), "{html}");
        assert!(!html.contains("<link"), "{html}");
        assert!(!html.contains("href=\"http"), "{html}");
        assert!(!html.contains("src=\"http"), "{html}");
        assert!(!html.contains("\" onmouseover=\""), "{html}");
        assert!(
            html.contains("&lt;/td&gt;&lt;script&gt;alert(1)&lt;/script&gt;"),
            "{html}"
        );
        assert!(html.contains("&quot; onmouseover=&quot;x"), "{html}");
        assert_eq!(html_escape("&<>\"'"), "&amp;&lt;&gt;&quot;&#39;");
    }

    #[test]
    fn html_renders_context_parts_or_unavailable() {
        let unavailable = render_run_html(&minimal_report(None));
        assert!(unavailable.contains("context unavailable"), "{unavailable}");

        let available = render_run_html(&minimal_report(Some(context_fixture())));
        assert!(!available.contains("context unavailable"), "{available}");
        for label in [
            "Fixed instructions and tools",
            "Memory",
            "Conversation and attachments",
            "Action results",
        ] {
            assert!(
                available.contains(label),
                "{label} missing from {available}"
            );
        }
        assert!(available.contains("90.0%"), "{available}");
        assert!(available.contains("55.6%"), "{available}");
        assert!(available.contains("88.9%"), "{available}");
    }

    #[test]
    fn chat_html_renders_each_run_and_anomaly_counts() {
        let first = minimal_report(None);
        let second = minimal_report(Some(context_fixture()));
        let chat = Id::new();
        let anomalies: Vec<Anomaly> = first
            .anomalies
            .iter()
            .chain(second.anomalies.iter())
            .cloned()
            .collect();
        let document = ChatDocument {
            schema: "neha-diag/1".to_owned(),
            kind: "chat".to_owned(),
            overview: ChatOverview {
                chat,
                limit: 5,
                run_count: 2,
                failed_count: 2,
                anomaly_counts: BTreeMap::from([("run_failed".to_owned(), 2)]),
            },
            runs: vec![first.clone(), second.clone()],
            anomalies,
        };
        let html = render_chat_html(&document);
        assert!(html.contains(&first.overview.run.to_string()), "{html}");
        assert!(html.contains(&second.overview.run.to_string()), "{html}");
        assert!(html.contains("Chat overview"), "{html}");
        assert!(html.contains("run_failed=2"), "{html}");
        assert_eq!(html.matches("<article class=\"run\">").count(), 2);
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("<link"), "{html}");
        assert!(!html.contains("href=\"http"), "{html}");
        assert!(!html.contains("src=\"http"), "{html}");
    }

    #[test]
    fn redaction_pipeline_cleans_json_html_and_terminal_output() {
        let secret = "sk-AbCdEfGhIjKlMnOpQrStUvWx123456";
        let mut report = minimal_report(Some(context_fixture()));
        report.overview.error = Some(format!("failed with {secret}"));
        report.anomalies[0].summary = format!("error with {secret}");
        report.actions[0].output = Some(format!("token={secret}&ok=1"));
        report.actions[0].error = Some(format!("Authorization: Bearer {secret}"));
        redact_run_report(&mut report);

        let document = RunDocument::new(report.clone());
        let json = serde_json::to_string_pretty(&document).unwrap();
        let html = render_run_html(&report);
        let mut terminal = Vec::new();
        write_run_report(&mut terminal, &report).unwrap();
        let terminal = String::from_utf8(terminal).unwrap();
        for output in [&json, &html, &terminal] {
            assert!(!output.contains(secret), "{output}");
            assert!(output.contains("[redacted]"), "{output}");
        }
    }

    #[tokio::test]
    async fn trace_collection_paginates_merges_and_loads_non_inlined_action_details() {
        let run = run_item(RunStatus::Succeeded, json!({}));
        let run_id = run.run;
        let action_a = Id::new();
        let action_c = Id::new();
        let action_b = Id::new();
        let first_action = trace_action(
            "shell",
            ActionStatus::Succeeded,
            json!({"action": action_a, "summary": "pwd"}),
        );
        let second_action = trace_action(
            "shell",
            ActionStatus::Succeeded,
            json!({
                "action": action_c,
                "arguments": {"text": "{}", "inlined": true, "bytes": 2},
                "output": {"text": "", "inlined": true, "bytes": 0},
            }),
        );
        let third_action = trace_action(
            "shell",
            ActionStatus::Succeeded,
            json!({
                "action": action_b,
                "arguments": {"text": "{}", "inlined": true, "bytes": 2},
                "output": {"text": "ok", "inlined": true, "bytes": 2},
            }),
        );
        let page1 = trace_page(
            run.clone(),
            2,
            vec![trace_step(1, vec![first_action], None, json!({}))],
            true,
            Some(1),
        );
        let page2 = trace_page(
            run.clone(),
            2,
            vec![trace_step(1, vec![second_action], None, json!({}))],
            true,
            None,
        );
        let page3 = trace_page(
            run,
            2,
            vec![trace_step(
                2,
                vec![third_action],
                Some(usage(10, 20, 30, 40)),
                json!({}),
            )],
            false,
            None,
        );
        let detail: RunItemDetailResult = fixture(json!({
            "run": run_id,
            "action": {
                "action": action_a,
                "tool": "shell",
                "arguments": {"command": "pwd"},
                "output": "/tmp\n",
                "error": "detail error",
                "truncated": false,
                "omitted_bytes": 0,
            },
        }));

        let mut calls = Vec::new();
        let trace = collect_trace(run_id, |command| {
            calls.push(command.clone());
            let answer = match &command {
                CommandCall::RunTrace(request)
                    if request.step_cursor.is_none() && request.action_cursor.is_none() =>
                {
                    Ok(TraceAnswer::Trace(Box::new(page1.clone())))
                }
                CommandCall::RunTrace(request)
                    if request.step_cursor == Some(1) && request.action_cursor == Some(1) =>
                {
                    Ok(TraceAnswer::Trace(Box::new(page2.clone())))
                }
                CommandCall::RunTrace(request)
                    if request.step_cursor == Some(2) && request.action_cursor.is_none() =>
                {
                    Ok(TraceAnswer::Trace(Box::new(page3.clone())))
                }
                CommandCall::RunItemDetail(RunItemDetail {
                    target: RunItemTarget::Action { action },
                    ..
                }) if *action == action_a => Ok(TraceAnswer::Detail(Box::new(detail.clone()))),
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .unwrap();

        assert_eq!(calls.len(), 4, "{calls:?}");
        match &calls[0] {
            CommandCall::RunTrace(request) => {
                assert_eq!(request.run, run_id);
                assert_eq!(request.step_cursor, None);
                assert_eq!(request.action_cursor, None);
                assert_eq!(request.direction, Some(TraceDirection::Forward));
                assert_eq!(request.limit, Some(30));
                assert!(request.include_internal);
            }
            other => panic!("first command was not a trace: {other:?}"),
        }
        match &calls[1] {
            CommandCall::RunTrace(request) => {
                assert_eq!(request.step_cursor, Some(1));
                assert_eq!(request.action_cursor, Some(1));
            }
            other => panic!("second command was not a trace: {other:?}"),
        }
        match &calls[2] {
            CommandCall::RunTrace(request) => {
                assert_eq!(request.step_cursor, Some(2));
                assert_eq!(request.action_cursor, None);
            }
            other => panic!("third command was not a trace: {other:?}"),
        }
        assert_eq!(trace.step_count, 2);
        assert_eq!(trace.steps.len(), 2);
        assert_eq!(trace.steps[0].actions.len(), 2);
        assert_eq!(trace.steps[0].omitted_actions, 0);
        let merged = &trace.steps[0].actions[0];
        assert_eq!(merged.action, action_a);
        assert_eq!(
            merged.arguments.text.as_deref(),
            Some("{\"command\":\"pwd\"}")
        );
        assert!(merged.arguments.inlined);
        assert_eq!(merged.output.text.as_deref(), Some("/tmp\n"));
        assert!(merged.output.inlined);
        assert_eq!(merged.error.as_deref(), Some("detail error"));
        assert_eq!(trace.steps[0].actions[1].action, action_c);
        assert_eq!(trace.steps[1].actions[0].action, action_b);
    }

    #[tokio::test]
    async fn trace_collection_rejects_a_repeated_cursor() {
        let run = run_item(RunStatus::Succeeded, json!({}));
        let run_id = run.run;
        let action = trace_action("shell", ActionStatus::Succeeded, json!({}));
        let page = trace_page(
            run,
            1,
            vec![trace_step(1, vec![action], None, json!({}))],
            true,
            Some(1),
        );
        let mut calls = 0;
        let error = collect_trace(run_id, |_command| {
            calls += 1;
            let page = page.clone();
            async move { Ok(TraceAnswer::Trace(Box::new(page))) }
        })
        .await
        .err()
        .expect("a repeated cursor must fail");
        assert!(
            error.to_string().contains("repeated a trace cursor"),
            "{error}"
        );
        assert_eq!(calls, 2);
    }

    #[tokio::test]
    async fn trace_collection_rejects_a_looping_cursor_cycle() {
        let run = run_item(RunStatus::Succeeded, json!({}));
        let run_id = run.run;
        let action = trace_action("shell", ActionStatus::Succeeded, json!({}));
        let page_a = trace_page(
            run.clone(),
            1,
            vec![trace_step(1, vec![action], None, json!({}))],
            true,
            Some(1),
        );
        let page_b = trace_page(
            run.clone(),
            1,
            vec![trace_step(1, Vec::new(), None, json!({}))],
            true,
            Some(2),
        );
        let page_c = trace_page(
            run,
            1,
            vec![trace_step(1, Vec::new(), None, json!({}))],
            true,
            Some(1),
        );
        let mut calls = 0;
        let error = collect_trace(run_id, |command| {
            calls += 1;
            let answer = match &command {
                CommandCall::RunTrace(request)
                    if request.step_cursor.is_none() && request.action_cursor.is_none() =>
                {
                    Ok(TraceAnswer::Trace(Box::new(page_a.clone())))
                }
                CommandCall::RunTrace(request)
                    if request.step_cursor == Some(1) && request.action_cursor == Some(1) =>
                {
                    Ok(TraceAnswer::Trace(Box::new(page_b.clone())))
                }
                CommandCall::RunTrace(request)
                    if request.step_cursor == Some(1) && request.action_cursor == Some(2) =>
                {
                    Ok(TraceAnswer::Trace(Box::new(page_c.clone())))
                }
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .err()
        .expect("a looping cursor must fail");
        assert!(
            error.to_string().contains("repeated a trace cursor"),
            "{error}"
        );
        assert_eq!(calls, 3);
    }
}
