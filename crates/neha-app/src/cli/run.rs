//! The `neha run` command family.

use std::collections::HashSet;
use std::io::Write;

use anyhow::{Context as _, Result, bail};
use clap::{ArgGroup, Subcommand};
use neha::id::Id;
use neha::record::RunStatus;
use neha::surface::{
    ActionDetail, CommandCall, RunContextResult, RunItemDetail, RunItemDetailResult, RunItemTarget,
    RunList, RunListItem, RunListResult, RunTrace, RunTraceResult, TraceAction, TraceDirection,
    TraceReasoning, TraceStep,
};
use neha::usage::Usage;
use neha_space_api::responses::{ControlDecision, RunShowResult, RunStopResult};
use serde_json::json;

use super::automation::automation_local_time;
use super::visible_text;
use crate::client::{self, Credential};

mod diag;

#[derive(Subcommand)]
pub(super) enum RunCommand {
    /// List the Runs the caller acts for.
    #[command(group(
        ArgGroup::new("filter")
            .args(["bot", "chat", "group", "board"])
            .multiple(false)
    ))]
    List {
        /// Only this Bot's Runs.
        #[arg(long, value_name = "BOT")]
        bot: Option<Id>,
        /// Only this Chat's Runs.
        #[arg(long, value_name = "CHAT")]
        chat: Option<Id>,
        /// Only this Group's Runs.
        #[arg(long)]
        group: Option<Id>,
        /// Only this Board's Runs.
        #[arg(long)]
        board: Option<Id>,
        /// How many Runs to print; 20 by default and at most 50.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=50))]
        limit: Option<u32>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one run.
    Show {
        /// The run identifier.
        run: Id,
        /// Show only this Step.
        #[arg(long, value_name = "N")]
        step: Option<u32>,
        /// Show reasoning details.
        #[arg(long)]
        reasoning: bool,
        /// Include internal actions and full arguments and output.
        #[arg(long)]
        raw: bool,
        /// Print the complete trace as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stop one run the caller started.
    Stop {
        /// The run identifier.
        run: Id,
    },
    /// Print the plan one run kept.
    Plan {
        /// The run identifier.
        run: Id,
    },
    /// Show how one run's current context is composed.
    Context {
        /// The run identifier.
        run: Id,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Diagnose one Run or a Chat's recent Runs.
    #[command(group(
        ArgGroup::new("target")
            .args(["run", "chat"])
            .required(true)
            .multiple(false)
    ))]
    Diag {
        /// The run identifier.
        run: Option<Id>,
        /// The Chat or Group identifier.
        #[arg(long, value_name = "CHAT")]
        chat: Option<Id>,
        /// How many recent Runs to read for a Chat; 10 by default and at most 50.
        #[arg(
            long,
            value_name = "N",
            requires = "chat",
            conflicts_with = "run",
            value_parser = clap::value_parser!(u32).range(1..=50)
        )]
        limit: Option<u32>,
        /// Print the diagnostic document as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum ControlCommand {
    /// Decline a waiting screen control request so the Bot continues on its own.
    Decline {
        /// The waiting run identifier.
        run: Id,
        /// The control request identifier (auto-detected from the waiting run when omitted).
        #[arg(long)]
        request: Option<Id>,
        /// Print the Space's decision as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn control(command: ControlCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        ControlCommand::Decline { run, request, json } => {
            let request = match request {
                Some(id) => id,
                None => {
                    let shown: RunShowResult =
                        client::command_typed(&credential, CommandCall::RunShow { run }).await?;
                    shown
                        .waiting
                        .as_ref()
                        .and_then(|wait| wait.request)
                        .with_context(|| {
                            format!(
                                "run {run} has no pending control request; pass --request <ID> explicitly if needed"
                            )
                        })?
                }
            };
            let decision: ControlDecision = client::command_typed(
                &credential,
                CommandCall::ControlDecide {
                    run,
                    request,
                    take_control: false,
                    handled: None,
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&decision)?);
            } else {
                println!(
                    "Declined control request {request} for run {run} ({:?}).",
                    decision.status
                );
            }
        }
    }
    Ok(())
}

pub(super) async fn run(command: RunCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        RunCommand::List {
            bot,
            chat,
            group,
            board,
            limit,
            json,
        } => {
            let result: RunListResult = client::command_typed(
                &credential,
                CommandCall::RunList(run_list_request(bot, chat, group, board, limit)),
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&result)?)?
                );
            } else {
                write_list(&mut std::io::stdout().lock(), &result)?;
            }
        }
        RunCommand::Show {
            run,
            step,
            reasoning,
            raw,
            json,
        } => {
            let result = collect_trace(run, step, raw, true, reasoning || json, |command| {
                let credential = credential.clone();
                async move {
                    match command {
                        CommandCall::RunTrace(_) => {
                            client::command_typed::<RunTraceResult>(&credential, command)
                                .await
                                .map(|page| TraceAnswer::Trace(Box::new(page)))
                        }
                        CommandCall::RunItemDetail(_) => {
                            client::command_typed::<RunItemDetailResult>(&credential, command)
                                .await
                                .map(|detail| TraceAnswer::Detail(Box::new(detail)))
                        }
                        other => bail!("the trace asked for an unexpected command: {other:?}"),
                    }
                }
            })
            .await?;
            let stdout = std::io::stdout();
            if json {
                println!("{}", serde_json::to_string_pretty(&trace_json(&result))?);
            } else {
                write_trace(&mut stdout.lock(), &result, raw, reasoning)?;
            }
        }
        RunCommand::Stop { run } => {
            let result: RunStopResult =
                client::command_typed(&credential, CommandCall::RunStop { run }).await?;
            println!("Stopped run {} ({}).", result.run, result.status.as_str());
        }
        RunCommand::Plan { run } => {
            let result: RunShowResult =
                client::command_typed(&credential, CommandCall::RunShow { run }).await?;
            let stdout = std::io::stdout();
            write_plan(&mut stdout.lock(), &result)?;
        }
        RunCommand::Context { run, json } => {
            let result: RunContextResult =
                client::command_typed(&credential, CommandCall::RunContext { run }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                let stdout = std::io::stdout();
                write_context(&mut stdout.lock(), &result)?;
            }
        }
        RunCommand::Diag {
            run,
            chat,
            limit,
            json,
        } => diag::run(&credential, run, chat, limit, json).await?,
    }

    Ok(())
}

/// Builds the wire `RunList` filter from the CLI's mutually exclusive flags.
fn run_list_request(
    bot: Option<Id>,
    chat: Option<Id>,
    group: Option<Id>,
    board: Option<Id>,
    limit: Option<u32>,
) -> RunList {
    RunList {
        bot,
        chat: chat.or(group).or(board),
        thread: None,
        before_seq: None,
        limit,
    }
}

/// Shapes one collected trace into the 3-key `run show --json` document.
fn trace_json(trace: &Trace) -> serde_json::Value {
    json!({
        "run": &trace.run,
        "steps": &trace.steps,
        "subagents": &trace.subagents,
    })
}

/// Prints one run's plan the way `run plan` reports it.
fn write_plan(out: &mut impl Write, result: &RunShowResult) -> Result<()> {
    let run = result.id;
    if result.plan.is_empty() {
        writeln!(out, "Plan for run {run}: no plan")?;
        return Ok(());
    }
    let done = result
        .plan
        .iter()
        .filter(|entry| entry.state == neha::record::PlanState::Done)
        .count();
    writeln!(
        out,
        "Plan for run {run}: {done} of {} done",
        result.plan.len()
    )?;
    for entry in &result.plan {
        // A title is the Bot's own text: escaping its breaks and controls
        // keeps one entry on one line and the terminal's state out of it.
        writeln!(
            out,
            "  [{}] {}",
            entry.state.as_str(),
            visible_text(&entry.title)
        )?;
    }

    Ok(())
}

/// Prints one Run per line, newest first.
fn write_list(out: &mut impl Write, result: &RunListResult) -> Result<()> {
    if result.runs.is_empty() {
        writeln!(out, "No runs.")?;
        return Ok(());
    }
    for run in &result.runs {
        let started = run
            .started_at
            .map(|instant| automation_local_time(&instant.to_string(), "UTC"))
            .transpose()?
            .unwrap_or_default();
        let duration = duration_text(run.duration_ms);
        let calls = run.action_count;
        let tokens = run.total_tokens;
        let error = run
            .error
            .as_deref()
            .filter(|error| !error.is_empty())
            .map(|error| format!(" — {}", visible_text(error)))
            .unwrap_or_default();
        let mut line = format!(
            "{}  {}  {}",
            run.run,
            run.status.as_str(),
            run.origin.as_str()
        );
        if !started.is_empty() {
            line.push_str("  ");
            line.push_str(&started);
        }
        if !duration.is_empty() {
            line.push_str("  ");
            line.push_str(&duration);
        }
        line.push_str(&format!("  {calls} calls  {tokens} tokens{error}"));
        writeln!(out, "{line}")?;
    }

    Ok(())
}

/// One page of a Run trace, or one full item's details.
enum TraceAnswer {
    /// One trace page.
    Trace(Box<neha::surface::RunTraceResult>),
    /// One full action or step reasoning body.
    Detail(Box<RunItemDetailResult>),
}

/// A Run's joined trace, as `run show` reads it.
#[derive(Debug)]
struct Trace {
    run: RunListItem,
    position: Option<u32>,
    approval: Option<Id>,
    question: Option<Id>,
    cwd: Option<String>,
    step_count: u32,
    steps: Vec<TraceStep>,
    subagents: Vec<RunListItem>,
}

/// Reads and joins a Run's trace, loading full action text when requested.
async fn collect_trace<F, Fut>(
    run: Id,
    wanted_step: Option<u32>,
    include_internal: bool,
    load_details: bool,
    load_reasoning: bool,
    mut command: F,
) -> Result<Trace>
where
    F: FnMut(CommandCall) -> Fut,
    Fut: std::future::Future<Output = Result<TraceAnswer>>,
{
    let mut cursor = None;
    let mut action_cursor = None;
    let mut seen_cursors = HashSet::new();
    let mut trace: Option<Trace> = None;
    let mut steps: Vec<TraceStep> = Vec::new();
    loop {
        let page = command(CommandCall::RunTrace(RunTrace {
            run,
            step_cursor: cursor,
            action_cursor,
            direction: Some(TraceDirection::Forward),
            limit: Some(30),
            include_internal,
        }))
        .await?;
        let TraceAnswer::Trace(page) = page else {
            bail!("the Space answered a trace page with item details");
        };
        if trace.is_none() {
            trace = Some(Trace {
                run: page.run,
                position: page.position,
                approval: page.approval,
                question: page.question,
                cwd: page.cwd,
                step_count: page.step_count,
                steps: Vec::new(),
                subagents: page.subagents,
            });
        }
        if let Some(trace) = trace.as_mut() {
            trace.step_count = trace.step_count.max(page.step_count);
        }
        for page_step in page.steps {
            if let Some(last) = steps.last_mut().filter(|last| last.step == page_step.step) {
                last.actions.extend(page_step.actions);
                // Every call of the Step is now merged, so the page-level
                // omission count no longer describes it.
                last.omitted_actions = 0;
            } else {
                steps.push(page_step);
            }
        }
        let last = steps.last().map(|step| step.step);
        let next_actions = page.next_action_cursor;
        let found = wanted_step.is_some_and(|wanted| steps.iter().any(|step| step.step == wanted));
        let wanted_incomplete =
            wanted_step.is_some_and(|wanted| last == Some(wanted) && next_actions.is_some());
        if (found && !wanted_incomplete) || (next_actions.is_none() && !page.has_later) {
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
        (cursor, action_cursor) = next;
    }

    if let Some(wanted) = wanted_step {
        let position = steps
            .iter()
            .position(|step| step.step == wanted)
            .with_context(|| format!("Run {run} has no step {wanted}."))?;
        steps = vec![steps.remove(position)];
    }

    if load_details {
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
    }

    if load_reasoning {
        for step in &mut steps {
            let Some(reasoning) = step.reasoning.as_mut() else {
                continue;
            };
            if !reasoning.provided || reasoning.inlined {
                continue;
            }
            let number = step.step;
            let answer = command(CommandCall::RunItemDetail(RunItemDetail {
                run,
                target: RunItemTarget::Step { step: number },
            }))
            .await?;
            let TraceAnswer::Detail(detail) = answer else {
                bail!("the Space answered an item detail with a trace page");
            };
            if let Some(body) = detail.reasoning
                && body.provided
                && let Some(text) = body.text
            {
                reasoning.text = Some(text);
                reasoning.inlined = true;
            }
        }
    }

    let mut trace = trace.context("the trace answer has no Run")?;
    trace.steps = steps;
    Ok(trace)
}

/// Fills one action's page fields with its full stored input and output.
fn merge_action(mut action: TraceAction, detail: &ActionDetail) -> Result<TraceAction> {
    action.arguments.text = Some(
        serde_json::to_string(&detail.arguments).context("the action arguments are not JSON")?,
    );
    action.arguments.inlined = true;
    action.output.text = Some(detail.output.clone());
    action.output.inlined = true;
    Ok(action)
}

/// Formats a duration in the compact units a Run list or header uses.
fn duration_text(milliseconds: Option<u64>) -> String {
    let Some(milliseconds) = milliseconds else {
        return String::new();
    };
    if milliseconds < 1_000 {
        format!("{milliseconds}ms")
    } else {
        format!("{}.{}s", milliseconds / 1_000, (milliseconds % 1_000) / 100)
    }
}

/// Returns the tokens one Step's usage counts.
fn usage_total(usage: &Usage) -> u64 {
    [
        usage.uncached_input,
        usage.cache_read,
        usage.cache_write,
        usage.output,
    ]
    .into_iter()
    .fold(0_u64, u64::saturating_add)
}

/// Prints one Run's current context composition the way `run context` reports it.
fn write_context(out: &mut impl Write, result: &RunContextResult) -> Result<()> {
    let Some(context) = &result.context else {
        writeln!(out, "Run {}: context unavailable", result.run)?;
        return Ok(());
    };
    let percent = if context.limit > 0 {
        (u128::from(context.used) * 200 + u128::from(context.limit))
            / (u128::from(context.limit) * 2)
    } else {
        0
    };
    writeln!(
        out,
        "Run {}: context {}% (used {} / limit {}) at step {}",
        result.run, percent, context.used, context.limit, context.step
    )?;
    writeln!(out, "  Fixed instructions and tools: {}", context.fixed)?;
    writeln!(out, "  Memory: {}", context.memory)?;
    writeln!(
        out,
        "  Conversation and attachments: {}",
        context.conversation
    )?;
    writeln!(out, "  Action results: {}", context.actions)?;
    Ok(())
}

/// Prints one Run's human-readable trace.
fn write_trace(out: &mut impl Write, trace: &Trace, raw: bool, reasoning: bool) -> Result<()> {
    let run = &trace.run;
    let run_id = run.run;
    let status = run.status;
    writeln!(out, "Run {run_id}: {}", status.as_str())?;
    if status == RunStatus::Queued
        && let Some(position) = trace.position
    {
        writeln!(out, "  position {position}")?;
    }
    if status == RunStatus::Waiting {
        if let Some(approval) = trace.approval {
            writeln!(out, "  approval {approval}")?;
        }
        if let Some(question) = trace.question {
            writeln!(out, "  question {question}")?;
        }
    }
    if let Some(reply) = run.reply {
        writeln!(out, "  reply {reply}")?;
    }
    if let Some(cwd) = trace.cwd.as_deref() {
        writeln!(out, "  cwd {}", visible_text(cwd))?;
    }
    let duration = duration_text(run.duration_ms);
    let tokens = run.total_tokens;
    if duration.is_empty() {
        writeln!(out, "  {tokens} tokens")?;
    } else {
        writeln!(out, "  {duration}  ·  {tokens} tokens")?;
    }

    for step in &trace.steps {
        let number = step.step;
        let total = step.usage.as_ref().map_or(0, usage_total);
        writeln!(out, "  step {number}: {total} tokens")?;
        if let Some(entry) = step.reasoning.as_ref() {
            write_reasoning(out, entry, reasoning)?;
        }
        for action in &step.actions {
            let tool = visible_text(&action.tool);
            let status = action.status.as_str();
            let summary = match action.result_hint.as_deref() {
                Some(hint) => format!("{} · {}", visible_text(&action.summary), visible_text(hint)),
                None => visible_text(&action.summary),
            };
            // A Computer action recorded with a target only does so when that
            // target is not the Home Computer, so the label marks the extra
            // machine without repeating the default on every line.
            match action.computer {
                Some(computer) => writeln!(out, "    {tool} on {computer} ({status})  {summary}")?,
                None => writeln!(out, "    {tool} ({status})  {summary}")?,
            }
            if raw {
                write_raw_action(out, action)?;
            } else {
                write_action_preview(out, action)?;
            }
            if let Some(error) = action.error.as_deref().filter(|error| !error.is_empty()) {
                writeln!(out, "      error {}", visible_text(error))?;
            }
            if let Some(image) = action.image.as_deref() {
                writeln!(out, "      image {}", visible_text(image))?;
            }
        }
    }
    if let Some(error) = run.error.as_deref().filter(|error| !error.is_empty()) {
        writeln!(out, "  error {}", visible_text(error))?;
    }

    Ok(())
}

/// Prints one Step's reasoning, choosing the preview or the full text.
fn write_reasoning(out: &mut impl Write, entry: &TraceReasoning, reasoning: bool) -> Result<()> {
    if entry.provided {
        let text = if reasoning {
            entry.text.as_deref().or(entry.preview.as_deref())
        } else {
            entry.preview.as_deref().or(entry.text.as_deref())
        };
        let mut lines = text.unwrap_or_default().lines();
        if let Some(first) = lines.next() {
            writeln!(out, "  reasoning {}", visible_text(first))?;
        }
        if reasoning {
            for line in lines {
                writeln!(out, "            {}", visible_text(line))?;
            }
        }
    } else {
        writeln!(out, "  reasoning: not provided by the Provider")?;
    }
    if entry.omitted_bytes > 0 {
        writeln!(out, "  reasoning: {} bytes omitted", entry.omitted_bytes)?;
    }

    Ok(())
}

/// Prints the first argument line and a short, escaped output preview.
fn write_action_preview(out: &mut impl Write, action: &TraceAction) -> Result<()> {
    let arguments = action.arguments.text.as_deref().unwrap_or_default();
    let output = action.output.text.as_deref().unwrap_or_default();
    if let Some(first) = arguments.lines().next() {
        writeln!(out, "      arguments {}", visible_text(first))?;
    }
    for (index, line) in output.lines().take(8).enumerate() {
        if index == 0 {
            writeln!(out, "      output {}", visible_text(line))?;
        } else {
            writeln!(out, "      {}", visible_text(line))?;
        }
    }

    Ok(())
}

/// Prints one action's complete stored input and output without formatting.
fn write_raw_action(out: &mut impl Write, action: &TraceAction) -> Result<()> {
    let text = action
        .arguments
        .text
        .as_deref()
        .context("the raw action arguments were not loaded")?;
    let arguments: serde_json::Value =
        serde_json::from_str(text).context("the raw action arguments are not JSON")?;
    writeln!(
        out,
        "      arguments {}",
        serde_json::to_string(&arguments)?
    )?;
    let output = action
        .output
        .text
        .as_deref()
        .context("the raw action output was not loaded")?;
    if !output.is_empty() {
        writeln!(out, "      output")?;
        write!(out, "{output}")?;
        if !output.ends_with('\n') {
            writeln!(out)?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use neha::record::{ActionStatus, PlanState, RunOrigin, RunStatus};
    use neha::surface::{
        ActionDetail, CommandCall, RunItemDetail, RunItemDetailResult, RunItemTarget, RunListItem,
        RunListResult, RunTraceResult, TraceAction, TraceDirection, TraceReasoning, TraceStep,
        TraceText,
    };
    use neha::usage::Usage;
    use neha_space_api::responses::RunShowResult;

    use super::super::{Cli, Top};
    use super::{
        RunCommand, Trace, TraceAnswer, collect_trace, duration_text, write_context, write_list,
        write_plan, write_trace,
    };

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    /// One Run as a list or trace header reports it.
    fn run_item(status: RunStatus) -> RunListItem {
        RunListItem {
            run: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            message: Id::new(),
            reply: None,
            title: None,
            thread_id: None,
            conversation_name: None,
            queued_at: None,
            current_step_label: None,
            current_step_kind: None,
            waiting_kind: None,
            waiting_target: None,
            queue_reason: None,
            position: None,
            busy_elsewhere: None,
            can_stop: None,
            can_view_process: None,
            computer_name: None,
            origin: RunOrigin::User,
            status,
            started_at: None,
            finished_at: None,
            duration_ms: None,
            model: None,
            thinking: None,
            action_count: 1,
            has_reasoning: false,
            has_details: false,
            total_tokens: 0,
            cost_micro_usd: None,
            unpriced_calls: None,
            provider_scope: None,
            error: None,
        }
    }

    /// One trace page.
    fn page(run: RunListItem, steps: Vec<TraceStep>) -> RunTraceResult {
        RunTraceResult {
            run,
            usage: None,
            position: None,
            busy_elsewhere: None,
            approval: None,
            question: None,
            cwd: None,
            step_count: 0,
            steps,
            has_earlier: false,
            has_later: false,
            next_action_cursor: None,
            subagents: Vec::new(),
        }
    }

    /// One Step of a trace.
    fn step(number: u32, actions: Vec<TraceAction>) -> TraceStep {
        TraceStep {
            step: number,
            omitted_actions: 0,
            usage: None,
            reasoning: None,
            actions,
            web_activities: Vec::new(),
        }
    }

    /// One traced action with fields a page carries.
    fn action(action: Id, tool: &str, status: ActionStatus, summary: &str) -> TraceAction {
        TraceAction {
            action,
            tool: tool.to_owned(),
            server: None,
            status,
            in_progress: None,
            summary: summary.to_owned(),
            result_hint: None,
            arguments: TraceText {
                text: None,
                inlined: false,
                bytes: 0,
            },
            output: TraceText {
                text: None,
                inlined: false,
                bytes: 0,
            },
            error: None,
            exit_code: None,
            truncated: false,
            omitted_bytes: 0,
            image: None,
            computer: None,
            refused_reason: None,
            refused_computer: None,
        }
    }

    /// One joined trace for `write_trace`.
    fn joined(run: RunListItem, steps: Vec<TraceStep>) -> Trace {
        Trace {
            run,
            position: None,
            approval: None,
            question: None,
            cwd: None,
            step_count: 0,
            steps,
            subagents: Vec::new(),
        }
    }

    /// One usage total.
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

    #[test]
    fn run_list_parses_its_filters_limit_and_json() {
        let bot = Id::new();
        let chat = Id::new();
        let group = Id::new();
        match parse(&["run", "list"]) {
            Top::Run {
                command:
                    RunCommand::List {
                        bot: default_bot,
                        chat: default_chat,
                        group: default_group,
                        board: None,
                        limit,
                        json,
                    },
            } => {
                assert!(default_bot.is_none());
                assert!(default_chat.is_none());
                assert!(default_group.is_none());
                assert_eq!(limit, None, "the Space chooses the default page size");
                assert!(!json);
            }
            _ => panic!("run list did not parse"),
        }
        match parse(&[
            "run",
            "list",
            "--bot",
            &bot.to_string(),
            "--limit",
            "50",
            "--json",
        ]) {
            Top::Run {
                command:
                    RunCommand::List {
                        bot: named_bot,
                        chat: named_chat,
                        group: named_group,
                        board: None,
                        limit,
                        json,
                    },
            } => {
                assert_eq!(named_bot, Some(bot));
                assert_eq!(named_chat, None);
                assert_eq!(named_group, None);
                assert_eq!(limit, Some(50));
                assert!(json);
            }
            _ => panic!("run list filters did not parse"),
        }
        match parse(&["run", "list", "--group", &group.to_string()]) {
            Top::Run {
                command: RunCommand::List { group: named, .. },
            } => assert_eq!(named, Some(group)),
            _ => panic!("run list --group did not parse"),
        }
        for conflicting in [
            ["--chat", &chat.to_string(), "--group", &group.to_string()],
            ["--bot", &bot.to_string(), "--chat", &chat.to_string()],
            ["--bot", &bot.to_string(), "--group", &group.to_string()],
        ] {
            let mut arguments = vec!["neha", "run", "list"];
            arguments.extend(conflicting);
            assert!(
                Cli::try_parse_from(arguments).is_err(),
                "run list accepted two filters"
            );
        }
        assert!(
            Cli::try_parse_from(["neha", "run", "list", "--limit", "51"]).is_err(),
            "run list accepted a page above 50"
        );
    }

    #[test]
    fn run_show_parses_its_inspection_flags() {
        let run = Id::new();
        match parse(&[
            "run",
            "show",
            &run.to_string(),
            "--step",
            "2",
            "--reasoning",
            "--raw",
            "--json",
        ]) {
            Top::Run {
                command:
                    RunCommand::Show {
                        run: shown,
                        step,
                        reasoning,
                        raw,
                        json,
                    },
            } => {
                assert_eq!(shown, run);
                assert_eq!(step, Some(2));
                assert!(reasoning);
                assert!(raw);
                assert!(json);
            }
            _ => panic!("run show flags did not parse"),
        }
        match parse(&["run", "show", &run.to_string()]) {
            Top::Run {
                command:
                    RunCommand::Show {
                        step,
                        reasoning,
                        raw,
                        json,
                        ..
                    },
            } => {
                assert_eq!(step, None);
                assert!(!reasoning);
                assert!(!raw);
                assert!(!json);
            }
            _ => panic!("run show did not parse"),
        }
    }

    #[test]
    fn run_list_prints_one_escaped_row_and_the_empty_state() {
        let mut run = run_item(RunStatus::Failed);
        run.origin = RunOrigin::BoardTask;
        run.started_at = Some("2026-12-07T08:09:10Z".parse().expect("a time"));
        run.duration_ms = Some(1_234);
        run.action_count = 2;
        run.total_tokens = 12;
        run.error = Some("bad\n\u{1b}[31m".to_owned());
        let run_id = run.run;
        let result = RunListResult {
            runs: vec![run],
            next_cursor: None,
            concurrency: None,
        };
        let mut shown = Vec::new();
        write_list(&mut shown, &result).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert_eq!(
            shown,
            format!(
                "{run_id}  failed  board_task  2026-12-07 08:09:10 +00:00 (UTC)  \
                 1.2s  2 calls  12 tokens — bad\\n\\u{{1b}}[31m\n"
            )
        );
        assert_eq!(duration_text(Some(340)), "340ms");
        assert_eq!(duration_text(None), "");

        let mut shown = Vec::new();
        write_list(
            &mut shown,
            &RunListResult {
                runs: Vec::new(),
                next_cursor: None,
                concurrency: None,
            },
        )
        .unwrap();
        assert_eq!(String::from_utf8(shown).unwrap(), "No runs.\n");

        let group = Id::new();
        assert_eq!(
            super::run_list_request(None, None, Some(group), None, Some(2)),
            neha::surface::RunList {
                bot: None,
                chat: Some(group),
                thread: None,
                before_seq: None,
                limit: Some(2),
            }
        );
    }

    #[test]
    fn run_trace_prints_steps_actions_and_the_reasoning_placeholder() {
        let mut header = run_item(RunStatus::Failed);
        header.duration_ms = Some(340);
        header.total_tokens = 30;
        header.error = Some("run failed\nnow".to_owned());
        let run = header.run;

        let mut arguments = TraceText {
            text: Some("{\"command\":\"printf bad\"}\nsecond argument line".to_owned()),
            inlined: true,
            bytes: 50,
        };
        let output = (1..=10)
            .map(|line| format!("output {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut shell = action(Id::new(), "shell", ActionStatus::Failed, "printf bad");
        shell.result_hint = Some("exit 2".to_owned());
        std::mem::swap(&mut shell.arguments, &mut arguments);
        shell.output = TraceText {
            text: Some(output),
            inlined: true,
            bytes: 99,
        };
        let mut first = step(1, vec![shell]);
        first.usage = Some(usage(10, 20, 30, 40)).map(|mut usage| {
            usage.reasoning = 5;
            usage
        });
        first.reasoning = Some(TraceReasoning {
            provided: false,
            redacted: false,
            preview: None,
            text: None,
            inlined: false,
            bytes: 0,
            omitted_bytes: 0,
        });
        let mut second = step(2, Vec::new());
        second.usage = Some(usage(0, 0, 0, 1));
        let mut trace = joined(header, vec![first, second]);
        trace.cwd = Some("/tmp/work".to_owned());

        let mut shown = Vec::new();
        write_trace(&mut shown, &trace, false, false).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.starts_with(&format!(
                "Run {run}: failed\n  cwd /tmp/work\n  340ms  ·  30 tokens\n"
            )),
            "{shown}"
        );
        assert!(shown.contains("  step 1: 100 tokens\n"), "{shown}");
        assert_eq!(
            shown
                .matches("  reasoning: not provided by the Provider\n")
                .count(),
            1,
            "{shown}"
        );
        assert!(
            shown.contains("    shell (failed)  printf bad · exit 2\n"),
            "{shown}"
        );
        assert!(
            shown.contains("      arguments {\"command\":\"printf bad\"}\n"),
            "{shown}"
        );
        assert!(!shown.contains("second argument line"), "{shown}");
        assert!(shown.contains("      output output 1\n"), "{shown}");
        assert!(shown.contains("      output 8\n"), "{shown}");
        assert!(!shown.contains("output 9"), "{shown}");
        assert!(!shown.contains("output 10"), "{shown}");
        assert!(shown.contains("  error run failed\\nnow\n"), "{shown}");
    }

    #[tokio::test]
    async fn a_reasoning_trace_loads_the_step_body_and_prints_it() {
        let run = run_item(RunStatus::Succeeded);
        let run_id = run.run;
        let mut page = page(run, Vec::new());
        let mut first = step(1, Vec::new());
        first.usage = Some(usage(10, 0, 0, 5)).map(|mut usage| {
            usage.reasoning = 5;
            usage
        });
        first.reasoning = Some(TraceReasoning {
            provided: true,
            redacted: false,
            preview: Some("The user asks for proof.".to_owned()),
            text: None,
            inlined: false,
            bytes: 2400,
            omitted_bytes: 0,
        });
        page.steps = vec![first];
        let detail = RunItemDetailResult {
            run: run_id,
            reasoning: Some(neha::surface::StepReasoningDetail {
                step: 1,
                provided: true,
                redacted: false,
                text: Some("The user asks for proof.\nI will run one command.".to_owned()),
                omitted_bytes: 0,
            }),
            action: None,
        };
        let mut calls = Vec::new();
        let trace = collect_trace(run_id, None, false, false, true, |command| {
            calls.push(command.clone());
            let answer = match command {
                CommandCall::RunTrace(_) => Ok(TraceAnswer::Trace(Box::new(page.clone()))),
                CommandCall::RunItemDetail(RunItemDetail {
                    target: RunItemTarget::Step { step: 1 },
                    ..
                }) => Ok(TraceAnswer::Detail(Box::new(detail.clone()))),
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .unwrap();
        assert!(matches!(
            calls.as_slice(),
            [CommandCall::RunTrace(_), CommandCall::RunItemDetail(_)]
        ));
        assert_eq!(
            trace.steps[0]
                .reasoning
                .as_ref()
                .and_then(|r| r.text.as_deref()),
            Some("The user asks for proof.\nI will run one command.")
        );
        let mut shown = Vec::new();
        write_trace(&mut shown, &trace, false, true).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains("  reasoning The user asks for proof.\n"),
            "{shown}"
        );
        assert!(
            shown.contains("            I will run one command.\n"),
            "{shown}"
        );
    }

    #[test]
    fn reasoning_defaults_to_preview_and_reports_omitted_bytes() {
        let mut first = step(1, Vec::new());
        first.usage = Some(usage(0, 0, 0, 1));
        first.reasoning = Some(TraceReasoning {
            provided: true,
            redacted: true,
            preview: Some("Short preview".to_owned()),
            text: Some("Full first line\nsecond line".to_owned()),
            inlined: true,
            bytes: 4_000,
            omitted_bytes: 128,
        });
        let mut second = step(2, Vec::new());
        second.usage = Some(usage(0, 0, 0, 1));
        second.reasoning = Some(TraceReasoning {
            provided: false,
            redacted: true,
            preview: None,
            text: None,
            inlined: false,
            bytes: 0,
            omitted_bytes: 0,
        });
        let mut third = step(3, Vec::new());
        third.usage = Some(usage(0, 0, 0, 1));
        let trace = joined(run_item(RunStatus::Succeeded), vec![first, second, third]);

        let mut shown = Vec::new();
        write_trace(&mut shown, &trace, false, false).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains("  reasoning Short preview\n"), "{shown}");
        assert!(!shown.contains("Full first line"), "{shown}");
        assert!(!shown.contains("second line"), "{shown}");
        assert!(
            shown.contains("  reasoning: 128 bytes omitted\n"),
            "{shown}"
        );
        assert_eq!(
            shown
                .matches("  reasoning: not provided by the Provider\n")
                .count(),
            1,
            "a reasoning entry, not its token count, owns the placeholder: {shown}"
        );

        let mut shown = Vec::new();
        write_trace(&mut shown, &trace, false, true).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains("  reasoning Full first line\n"), "{shown}");
        assert!(shown.contains("            second line\n"), "{shown}");
        assert!(
            shown.contains("  reasoning: 128 bytes omitted\n"),
            "{shown}"
        );
    }

    #[test]
    fn run_trace_header_keeps_queue_and_wait_metadata() {
        let approval = Id::new();
        let question = Id::new();
        let reply = Id::new();
        let mut queued = joined(run_item(RunStatus::Queued), Vec::new());
        queued.position = Some(2);
        let mut shown = Vec::new();
        write_trace(&mut shown, &queued, false, false).unwrap();
        assert!(String::from_utf8(shown).unwrap().contains("  position 2\n"));

        let mut waiting = joined(run_item(RunStatus::Waiting), Vec::new());
        waiting.approval = Some(approval);
        waiting.question = Some(question);
        let mut shown = Vec::new();
        write_trace(&mut shown, &waiting, false, false).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains(&format!("  approval {approval}\n")),
            "{shown}"
        );
        assert!(
            shown.contains(&format!("  question {question}\n")),
            "{shown}"
        );

        let mut header = run_item(RunStatus::Succeeded);
        header.duration_ms = Some(340);
        header.total_tokens = 4;
        header.reply = Some(reply);
        let mut trace = joined(header, Vec::new());
        trace.position = Some(9);
        trace.approval = Some(approval);
        trace.question = Some(question);
        trace.cwd = Some("/tmp/work".to_owned());
        let mut shown = Vec::new();
        write_trace(&mut shown, &trace, false, false).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains(&format!("  reply {reply}\n")), "{shown}");
        assert!(shown.contains("  cwd /tmp/work\n"), "{shown}");
        assert!(!shown.contains("position"), "{shown}");
        assert!(!shown.contains("approval"), "{shown}");
        assert!(!shown.contains("question"), "{shown}");
    }

    #[test]
    fn raw_trace_prints_internal_actions_and_complete_output() {
        let output = (1..=10)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut remember = action(
            Id::new(),
            "remember",
            ActionStatus::Succeeded,
            "Keep\nthe note",
        );
        remember.arguments = TraceText {
            text: Some("{\"text\":\"hello\"}".to_owned()),
            inlined: true,
            bytes: 17,
        };
        remember.output = TraceText {
            text: Some(output),
            inlined: true,
            bytes: 99,
        };
        let mut header = run_item(RunStatus::Succeeded);
        header.duration_ms = Some(1_000);
        header.total_tokens = 4;
        let trace = joined(header, vec![step(1, vec![remember])]);

        let mut shown = Vec::new();
        write_trace(&mut shown, &trace, true, true).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains("    remember (succeeded)  Keep\\nthe note\n"),
            "{shown}"
        );
        assert!(
            shown.contains("      arguments {\"text\":\"hello\"}\n"),
            "{shown}"
        );
        assert!(shown.contains("      output\nline 1\n"), "{shown}");
        assert!(shown.contains("line 10\n"), "{shown}");
        assert!(!shown.contains("step 2"), "{shown}");
    }

    #[tokio::test]
    async fn trace_collection_merges_pages_and_loads_action_details() {
        let run = run_item(RunStatus::Waiting);
        let run_id = run.run;
        let action_id = Id::new();
        let subagent = run_item(RunStatus::Running);
        let subagent_id = subagent.run;
        let approval = Id::new();
        let question = Id::new();
        let mut first = page(run.clone(), vec![step(1, Vec::new())]);
        first.approval = Some(approval);
        first.question = Some(question);
        first.cwd = Some("/tmp/work".to_owned());
        first.step_count = 2;
        first.has_later = true;
        first.subagents = vec![subagent];
        let mut traced = action(action_id, "shell", ActionStatus::Succeeded, "pwd");
        traced.arguments.bytes = 17;
        traced.output.bytes = 5;
        let mut second = page(run, vec![step(2, vec![traced])]);
        second.step_count = 3;
        let detail = RunItemDetailResult {
            run: run_id,
            reasoning: None,
            action: Some(ActionDetail {
                action: action_id,
                tool: "shell".to_owned(),
                arguments: serde_json::json!({"command": "pwd"}),
                output: "/tmp\n".to_owned(),
                error: None,
                exit_code: None,
                truncated: false,
                omitted_bytes: 0,
                image: None,
            }),
        };
        let mut calls = Vec::new();
        let trace = collect_trace(run_id, None, true, true, false, |command| {
            calls.push(command.clone());
            let answer = match &command {
                CommandCall::RunTrace(trace) if trace.step_cursor.is_none() => {
                    Ok(TraceAnswer::Trace(Box::new(first.clone())))
                }
                CommandCall::RunTrace(trace) if trace.step_cursor == Some(2) => {
                    Ok(TraceAnswer::Trace(Box::new(second.clone())))
                }
                CommandCall::RunItemDetail(RunItemDetail {
                    target: RunItemTarget::Action { action: asked },
                    ..
                }) if *asked == action_id => Ok(TraceAnswer::Detail(Box::new(detail.clone()))),
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .unwrap();

        assert_eq!(calls.len(), 3, "{calls:?}");
        match &calls[0] {
            CommandCall::RunTrace(trace) => {
                assert_eq!(trace.run, run_id);
                assert_eq!(trace.step_cursor, None);
                assert_eq!(trace.direction, Some(TraceDirection::Forward));
                assert_eq!(trace.limit, Some(30));
                assert!(trace.include_internal);
            }
            other => panic!("the first command was not a trace: {other:?}"),
        }
        match &calls[1] {
            CommandCall::RunTrace(trace) => assert_eq!(trace.step_cursor, Some(2)),
            other => panic!("the second command was not a trace: {other:?}"),
        }
        assert!(matches!(
            calls[2],
            CommandCall::RunItemDetail(RunItemDetail {
                target: RunItemTarget::Action { action: asked },
                ..
            }) if asked == action_id
        ));
        assert_eq!(trace.cwd.as_deref(), Some("/tmp/work"));
        assert_eq!(trace.approval, Some(approval));
        assert_eq!(trace.question, Some(question));
        assert_eq!(trace.steps.len(), 2);
        assert_eq!(trace.step_count, 3);
        assert_eq!(trace.subagents.len(), 1);
        assert_eq!(trace.subagents[0].run, subagent_id);
        let action = &trace.steps[1].actions[0];
        assert_eq!(
            action.arguments.text.as_deref(),
            Some("{\"command\":\"pwd\"}")
        );
        assert!(action.arguments.inlined);
        assert_eq!(action.output.text.as_deref(), Some("/tmp\n"));
        assert!(action.output.inlined);

        #[derive(serde::Deserialize)]
        struct TraceDocument {
            run: RunListItem,
            steps: Vec<TraceStep>,
            subagents: Vec<RunListItem>,
        }

        let answer = super::trace_json(&trace);
        let keys: std::collections::BTreeSet<&str> = answer
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            std::collections::BTreeSet::from(["run", "steps", "subagents"]),
            "{answer}"
        );
        let decoded: TraceDocument = serde_json::from_value(answer).unwrap();
        assert_eq!(decoded.run.run, run_id);
        assert_eq!(decoded.steps.len(), 2);
        assert_eq!(decoded.subagents[0].run, subagent_id);
        let second = &decoded.steps[1].actions[0];
        assert_eq!(
            second.arguments.text.as_deref(),
            Some("{\"command\":\"pwd\"}")
        );
        assert!(second.arguments.inlined);
        assert_eq!(second.output.text.as_deref(), Some("/tmp\n"));
        assert!(second.output.inlined);
    }

    #[tokio::test]
    async fn trace_collection_continues_a_steps_actions_across_pages() {
        let run_id = Id::new();
        let first_action = Id::new();
        let second_action = Id::new();
        let mut first = page(run_item(RunStatus::Succeeded), Vec::new());
        first.steps = vec![step(1, Vec::new())];
        first.steps[0].actions = vec![action(
            first_action,
            "shell",
            ActionStatus::Succeeded,
            "true",
        )];
        first.has_later = true;
        first.next_action_cursor = Some(1);
        let mut second = page(run_item(RunStatus::Succeeded), Vec::new());
        second.steps = vec![step(1, Vec::new())];
        second.steps[0].actions = vec![action(
            second_action,
            "shell",
            ActionStatus::Succeeded,
            "false",
        )];
        let mut calls = Vec::new();
        let trace = collect_trace(run_id, None, false, false, false, |command| {
            calls.push(command.clone());
            let answer = match &command {
                CommandCall::RunTrace(trace) if trace.action_cursor.is_none() => {
                    Ok(TraceAnswer::Trace(Box::new(first.clone())))
                }
                CommandCall::RunTrace(trace) if trace.action_cursor == Some(1) => {
                    Ok(TraceAnswer::Trace(Box::new(second.clone())))
                }
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .unwrap();

        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(matches!(
            &calls[1],
            CommandCall::RunTrace(trace)
                if trace.step_cursor == Some(1) && trace.action_cursor == Some(1)
        ));
        assert_eq!(trace.steps.len(), 1);
        assert_eq!(trace.steps[0].actions.len(), 2);
        assert_eq!(trace.steps[0].omitted_actions, 0);

        // `--step` continues the same Step across its action pages.
        let mut calls = Vec::new();
        let trace = collect_trace(run_id, Some(1), false, false, false, |command| {
            calls.push(command.clone());
            let answer = match &command {
                CommandCall::RunTrace(trace) if trace.action_cursor.is_none() => {
                    Ok(TraceAnswer::Trace(Box::new(first.clone())))
                }
                CommandCall::RunTrace(trace) if trace.action_cursor == Some(1) => {
                    Ok(TraceAnswer::Trace(Box::new(second.clone())))
                }
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .unwrap();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(trace.steps.len(), 1);
        assert_eq!(trace.steps[0].actions.len(), 2);
    }

    #[tokio::test]
    async fn trace_collection_stops_at_the_requested_step_and_reports_a_missing_one() {
        let run_id = Id::new();
        let mut first = page(run_item(RunStatus::Running), vec![step(1, Vec::new())]);
        first.has_later = true;
        let mut second = page(run_item(RunStatus::Running), vec![step(2, Vec::new())]);
        second.has_later = true;
        let mut calls = 0;
        let trace = collect_trace(run_id, Some(2), false, false, false, |command| {
            calls += 1;
            assert!(!matches!(command, CommandCall::RunItemDetail(_)));
            let answer = match &command {
                CommandCall::RunTrace(trace) if trace.step_cursor.is_none() => {
                    Ok(TraceAnswer::Trace(Box::new(first.clone())))
                }
                CommandCall::RunTrace(trace) if trace.step_cursor == Some(2) => {
                    Ok(TraceAnswer::Trace(Box::new(second.clone())))
                }
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .unwrap();
        assert_eq!(calls, 2, "the trace stops when it finds the Step");
        assert_eq!(trace.steps.len(), 1);
        assert_eq!(trace.steps[0].step, 2);

        let mut last = page(run_item(RunStatus::Running), vec![step(1, Vec::new())]);
        last.has_later = false;
        let error = collect_trace(run_id, Some(9), false, false, false, |_command| {
            let last = last.clone();
            async move { Ok(TraceAnswer::Trace(Box::new(last))) }
        })
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), format!("Run {run_id} has no step 9."));
    }

    #[tokio::test]
    async fn trace_collection_rejects_a_looping_cursor_cycle() {
        let run = run_item(RunStatus::Succeeded);
        let run_id = run.run;
        let action = action(Id::new(), "shell", ActionStatus::Succeeded, "true");
        let mut page_a = page(run.clone(), vec![step(1, vec![action])]);
        page_a.has_later = true;
        page_a.next_action_cursor = Some(1);
        let mut page_b = page(run.clone(), vec![step(1, Vec::new())]);
        page_b.has_later = true;
        page_b.next_action_cursor = Some(2);
        let mut page_c = page(run, vec![step(1, Vec::new())]);
        page_c.has_later = true;
        page_c.next_action_cursor = Some(1);
        let mut calls = 0;
        let error = collect_trace(run_id, None, true, false, false, |command| {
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
        .unwrap_err();
        assert!(
            error.to_string().contains("repeated a trace cursor"),
            "{error}"
        );
        assert_eq!(calls, 3);
    }

    #[test]
    fn a_run_plan_prints_each_line_and_its_done_count() {
        let run = Id::new();
        let plan = vec![
            neha::record::PlanEntry {
                title: "Read the receipts".to_owned(),
                state: PlanState::Done,
                note: None,
            },
            neha::record::PlanEntry {
                title: "Buy the pass".to_owned(),
                state: PlanState::Doing,
                note: None,
            },
            neha::record::PlanEntry {
                title: "Email finance".to_owned(),
                state: PlanState::Pending,
                note: None,
            },
        ];
        let view = run_show(run, plan);
        let mut shown = Vec::new();
        write_plan(&mut shown, &view).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.starts_with(&format!("Plan for run {run}: 1 of 3 done\n")),
            "{shown}"
        );
        assert!(shown.contains("  [done] Read the receipts"), "{shown}");
        assert!(shown.contains("  [doing] Buy the pass"), "{shown}");
        assert!(shown.contains("  [pending] Email finance"), "{shown}");

        let empty = run_show(Id::new(), Vec::new());
        let mut shown = Vec::new();
        write_plan(&mut shown, &empty).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains(": no plan"), "{shown}");
    }

    #[test]
    fn a_run_plan_title_prints_on_one_line() {
        let view = run_show(
            Id::new(),
            vec![neha::record::PlanEntry {
                title: "a\nforged \u{1b}[31mred".to_owned(),
                state: PlanState::Doing,
                note: None,
            }],
        );
        let mut shown = Vec::new();
        write_plan(&mut shown, &view).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains("  [doing] a\\nforged \\u{1b}[31mred\n"),
            "{shown}"
        );
        assert_eq!(shown.lines().count(), 2, "{shown}");
    }

    /// One `run_show` answer with the given plan.
    fn run_show(run: Id, plan: Vec<neha::record::PlanEntry>) -> RunShowResult {
        RunShowResult {
            id: run,
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            command: Id::new(),
            origin: RunOrigin::User,
            quiet: false,
            message: Id::new(),
            thread_id: None,
            subagent: None,
            subagent_title: None,
            input: None,
            result: None,
            delivered: false,
            seq: neha::seq::Seq::ZERO,
            started_at: None,
            status: RunStatus::Succeeded,
            reply: None,
            usage: None,
            usage_seq: neha::seq::Seq::ZERO,
            error: None,
            error_code: None,
            approval: None,
            vault_request: None,
            question: None,
            cwd: None,
            once_grant: None,
            steps: Vec::new(),
            actions: Vec::new(),
            plan,
            waiting: None,
            position: None,
            busy_elsewhere: None,
            window_previews: Vec::new(),
            truncated: None,
        }
    }

    #[test]
    fn run_context_parses_the_run_and_json_flag() {
        let run = Id::new();
        match parse(&["run", "context", &run.to_string()]) {
            Top::Run {
                command: RunCommand::Context { run: parsed, json },
            } => {
                assert_eq!(parsed, run);
                assert!(!json);
            }
            _ => panic!("run context did not parse"),
        }
        match parse(&["run", "context", &run.to_string(), "--json"]) {
            Top::Run {
                command: RunCommand::Context { run: parsed, json },
            } => {
                assert_eq!(parsed, run);
                assert!(json);
            }
            _ => panic!("run context --json did not parse"),
        }
    }

    #[test]
    fn run_context_prints_the_share_four_parts_and_step() {
        let run = Id::new();
        let result = neha::surface::RunContextResult {
            run,
            context: Some(neha::surface::RunContextBreakdown {
                step: 3,
                used: 53_760,
                limit: 128_000,
                fixed: 10_752,
                memory: 5_376,
                conversation: 29_568,
                actions: 8_064,
            }),
        };
        let mut shown = Vec::new();
        write_context(&mut shown, &result).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains(&format!("Run {run}: context 42%")),
            "{shown}"
        );
        assert!(shown.contains("used 53760 / limit 128000"), "{shown}");
        assert!(shown.contains("at step 3"), "{shown}");
        assert!(
            shown.contains("Fixed instructions and tools: 10752"),
            "{shown}"
        );
        assert!(shown.contains("Memory: 5376"), "{shown}");
        assert!(
            shown.contains("Conversation and attachments: 29568"),
            "{shown}"
        );
        assert!(shown.contains("Action results: 8064"), "{shown}");

        let unavailable = neha::surface::RunContextResult { run, context: None };
        let mut shown = Vec::new();
        write_context(&mut shown, &unavailable).unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            format!("Run {run}: context unavailable\n")
        );
    }
}
