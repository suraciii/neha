//! The `neha run` command family.

use std::io::Write;

use anyhow::{Context as _, Result, bail};
use clap::{ArgGroup, Subcommand};
use neha::id::Id;
use neha::surface::{CommandCall, RunItemDetail, RunItemTarget, RunList, RunTrace, TraceDirection};
use serde_json::{Value, json};

use super::automation::automation_local_time;
use super::{id_of, text_of, visible_text};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum RunCommand {
    /// List the Runs the caller acts for.
    #[command(group(
        ArgGroup::new("filter")
            .args(["bot", "chat", "group"])
            .multiple(false)
    ))]
    List {
        /// Only this Bot's Runs.
        #[arg(long, value_name = "BOT")]
        bot: Option<Id>,
        /// Only this Chat's Runs.
        #[arg(long)]
        chat: Option<Id>,
        /// Only this Group's Runs.
        #[arg(long)]
        group: Option<Id>,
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
}

pub(super) async fn run(command: RunCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        RunCommand::List {
            bot,
            chat,
            group,
            limit,
            json,
        } => {
            let result = client::command(
                &credential,
                CommandCall::RunList(RunList {
                    bot,
                    chat: chat.or(group),
                    thread: None,
                    before_seq: None,
                    limit,
                }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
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
                async move { client::command(&credential, command).await }
            })
            .await?;
            let stdout = std::io::stdout();
            if json {
                let answer = json!({
                    "run": result["run"],
                    "steps": result["steps"],
                    "subagents": result["subagents"],
                });
                println!("{}", serde_json::to_string_pretty(&answer)?);
            } else {
                write_trace(&mut stdout.lock(), &result, raw, reasoning)?;
            }
        }
        RunCommand::Stop { run } => {
            let result = client::command(&credential, CommandCall::RunStop { run }).await?;
            println!(
                "Stopped run {} ({}).",
                id_of(&result, "run")?,
                text_of(&result, "status")?
            );
        }
        RunCommand::Plan { run } => {
            let result = client::command(&credential, CommandCall::RunShow { run }).await?;
            let stdout = std::io::stdout();
            write_plan(&mut stdout.lock(), &result)?;
        }
    }

    Ok(())
}

/// Prints one run's plan the way `run plan` reports it.
fn write_plan(out: &mut impl Write, result: &Value) -> Result<()> {
    let run = id_of(result, "id")?;
    let entries = result["plan"].as_array().cloned().unwrap_or_default();
    if entries.is_empty() {
        writeln!(out, "Plan for run {run}: no plan")?;
        return Ok(());
    }
    let done = entries
        .iter()
        .filter(|entry| entry["state"].as_str() == Some("done"))
        .count();
    writeln!(out, "Plan for run {run}: {done} of {} done", entries.len())?;
    for entry in &entries {
        // A title is the Bot's own text: escaping its breaks and controls
        // keeps one entry on one line and the terminal's state out of it.
        writeln!(
            out,
            "  [{}] {}",
            entry["state"].as_str().unwrap_or("?"),
            visible_text(entry["title"].as_str().unwrap_or(""))
        )?;
    }

    Ok(())
}

/// Prints one Run per line, newest first.
fn write_list(out: &mut impl Write, result: &Value) -> Result<()> {
    let runs = result["runs"].as_array().context("no Runs in the answer")?;
    if runs.is_empty() {
        writeln!(out, "No runs.")?;
        return Ok(());
    }
    for run in runs {
        let started = run["started_at"]
            .as_str()
            .map(|instant| automation_local_time(instant, "UTC"))
            .transpose()?
            .unwrap_or_default();
        let duration = duration_text(run["duration_ms"].as_u64());
        let calls = run["action_count"].as_u64().unwrap_or_default();
        let tokens = run["total_tokens"].as_u64().unwrap_or_default();
        let error = run["error"]
            .as_str()
            .filter(|error| !error.is_empty())
            .map(|error| format!(" — {}", visible_text(error)))
            .unwrap_or_default();
        let origin = match text_of(run, "origin")? {
            // The record keeps the name it was written with.
            "standing_work" => "automation",
            other => other,
        };
        let mut line = format!(
            "{}  {}  {}",
            id_of(run, "run")?,
            text_of(run, "status")?,
            origin,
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

/// Reads and joins a Run's trace, loading full action text when requested.
async fn collect_trace<F, Fut>(
    run: Id,
    wanted_step: Option<u32>,
    include_internal: bool,
    load_details: bool,
    load_reasoning: bool,
    mut command: F,
) -> Result<Value>
where
    F: FnMut(CommandCall) -> Fut,
    Fut: std::future::Future<Output = Result<Value>>,
{
    let mut cursor = None;
    let mut action_cursor = None;
    let mut asked = None;
    let mut header = None;
    let mut position = Value::Null;
    let mut approval = Value::Null;
    let mut question = Value::Null;
    let mut cwd = Value::Null;
    let mut steps: Vec<Value> = Vec::new();
    let mut subagents = Vec::new();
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
        let page_steps = page["steps"]
            .as_array()
            .context("no Steps in the trace answer")?;
        if header.is_none() {
            header = Some(page["run"].clone());
            position = page["position"].clone();
            approval = page["approval"].clone();
            question = page["question"].clone();
            cwd = page["cwd"].clone();
            subagents = page["subagents"].as_array().cloned().unwrap_or_default();
        }
        for page_step in page_steps {
            let number = page_step["step"].as_u64();
            if let Some(last) = steps
                .last_mut()
                .filter(|last| last["step"].as_u64() == number)
            {
                let actions = last["actions"]
                    .as_array_mut()
                    .context("a trace Step has no actions")?;
                actions.extend(
                    page_step["actions"]
                        .as_array()
                        .context("a trace Step has no actions")?
                        .iter()
                        .cloned(),
                );
                // Every call of the Step is now merged, so the page-level
                // omission count no longer describes it.
                last["omitted_actions"] = Value::from(0_u64);
            } else {
                steps.push(page_step.clone());
            }
        }
        let has_later = page["has_later"]
            .as_bool()
            .context("the trace answer has no has_later flag")?;
        let last = page_steps
            .last()
            .and_then(|step| step["step"].as_u64())
            .and_then(|step| u32::try_from(step).ok());
        let next_actions = page
            .get("next_action_cursor")
            .and_then(Value::as_u64)
            .map(|index| u32::try_from(index).context("the action cursor overflows"))
            .transpose()?;
        let found = wanted_step.is_some_and(|wanted| {
            page_steps
                .iter()
                .any(|step| step["step"].as_u64() == Some(u64::from(wanted)))
        });
        let wanted_incomplete =
            wanted_step.is_some_and(|wanted| last == Some(wanted) && next_actions.is_some());
        if (found && !wanted_incomplete) || (next_actions.is_none() && !has_later) {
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
        if asked == Some(next) {
            bail!("the Space repeated a trace cursor");
        }
        asked = Some(next);
        (cursor, action_cursor) = next;
    }

    if let Some(wanted) = wanted_step {
        let position = steps
            .iter()
            .position(|step| step["step"].as_u64() == Some(u64::from(wanted)))
            .with_context(|| format!("Run {run} has no step {wanted}."))?;
        steps = vec![steps.remove(position)];
    }

    if load_details {
        for step in &mut steps {
            let actions = step["actions"]
                .as_array_mut()
                .context("a trace Step has no actions")?;
            for action in actions {
                if action["arguments"]["inlined"].as_bool() == Some(true)
                    && action["output"]["inlined"].as_bool() == Some(true)
                {
                    continue;
                }
                let action_id = id_of(action, "action")?;
                let detail = command(CommandCall::RunItemDetail(RunItemDetail {
                    run,
                    target: RunItemTarget::Action { action: action_id },
                }))
                .await?;
                let detail = &detail["action"];
                if id_of(detail, "action")? != action_id {
                    bail!("the Space returned a detail for another action");
                }
                let arguments_text = serde_json::to_string(&detail["arguments"])
                    .context("the action arguments are not JSON")?;
                let output = text_of(detail, "output")?.to_owned();
                let arguments = action["arguments"]
                    .as_object_mut()
                    .context("an action has no arguments field")?;
                arguments.insert("text".to_owned(), Value::String(arguments_text));
                arguments.insert("inlined".to_owned(), Value::Bool(true));
                let output_field = action["output"]
                    .as_object_mut()
                    .context("an action has no output field")?;
                output_field.insert("text".to_owned(), Value::String(output));
                output_field.insert("inlined".to_owned(), Value::Bool(true));
            }
        }
    }

    if load_reasoning {
        for step in &mut steps {
            let reasoning = &step["reasoning"];
            if reasoning["provided"].as_bool() != Some(true)
                || reasoning["inlined"].as_bool() == Some(true)
            {
                continue;
            }
            let number = step["step"]
                .as_u64()
                .and_then(|step| u32::try_from(step).ok())
                .context("a trace Step has no number")?;
            let detail = command(CommandCall::RunItemDetail(RunItemDetail {
                run,
                target: RunItemTarget::Step { step: number },
            }))
            .await?;
            let detail = &detail["reasoning"];
            if detail["provided"].as_bool() == Some(true)
                && let Some(text) = detail["text"].as_str()
            {
                let reasoning = step["reasoning"]
                    .as_object_mut()
                    .context("a Step has no reasoning field")?;
                reasoning.insert("text".to_owned(), Value::String(text.to_owned()));
                reasoning.insert("inlined".to_owned(), Value::Bool(true));
            }
        }
    }

    Ok(json!({
        "run": header.context("the trace answer has no Run")?,
        "position": position,
        "approval": approval,
        "question": question,
        "cwd": cwd,
        "steps": steps,
        "subagents": subagents,
    }))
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
fn usage_total(usage: &Value) -> u64 {
    ["uncached_input", "cache_read", "cache_write", "output"]
        .into_iter()
        .fold(0_u64, |total, field| {
            total.saturating_add(usage[field].as_u64().unwrap_or_default())
        })
}

/// Prints one Run's human-readable trace.
fn write_trace(out: &mut impl Write, result: &Value, raw: bool, reasoning: bool) -> Result<()> {
    let run = &result["run"];
    let run_id = id_of(run, "run")?;
    let status = text_of(run, "status")?;
    writeln!(out, "Run {run_id}: {status}")?;
    if status == "queued"
        && let Some(position) = result["position"].as_u64()
    {
        writeln!(out, "  position {position}")?;
    }
    if status == "waiting" {
        if let Some(approval) = result["approval"].as_str() {
            writeln!(out, "  approval {approval}")?;
        }
        if let Some(question) = result["question"].as_str() {
            writeln!(out, "  question {question}")?;
        }
    }
    if let Some(reply) = run["reply"].as_str() {
        writeln!(out, "  reply {reply}")?;
    }
    if let Some(cwd) = result["cwd"].as_str() {
        writeln!(out, "  cwd {}", visible_text(cwd))?;
    }
    let duration = duration_text(run["duration_ms"].as_u64());
    let tokens = run["total_tokens"].as_u64().unwrap_or_default();
    if duration.is_empty() {
        writeln!(out, "  {tokens} tokens")?;
    } else {
        writeln!(out, "  {duration}  ·  {tokens} tokens")?;
    }

    let steps = result["steps"]
        .as_array()
        .context("no Steps in the trace answer")?;
    for step in steps {
        let number = step["step"]
            .as_u64()
            .context("a trace Step has no number")?;
        let total = if step["usage"].is_object() {
            usage_total(&step["usage"])
        } else {
            0
        };
        writeln!(out, "  step {number}: {total} tokens")?;
        if let Some(entry) = step
            .get("reasoning")
            .filter(|reasoning| reasoning.is_object())
        {
            if entry["provided"].as_bool() == Some(true) {
                let text = step["reasoning"]["text"].as_str();
                let preview = step["reasoning"]["preview"].as_str();
                let text = if reasoning {
                    text.or(preview)
                } else {
                    preview.or(text)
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
            let omitted = entry["omitted_bytes"].as_u64().unwrap_or_default();
            if omitted > 0 {
                writeln!(out, "  reasoning: {omitted} bytes omitted")?;
            }
        }
        let actions = step["actions"]
            .as_array()
            .context("a trace Step has no actions")?;
        for action in actions {
            let tool = visible_text(text_of(action, "tool")?);
            let status = text_of(action, "status")?;
            let summary = visible_text(text_of(action, "summary")?);
            writeln!(out, "    {tool} ({status})  {summary}")?;
            if raw {
                write_raw_action(out, action)?;
            } else {
                write_action_preview(out, action)?;
            }
            if let Some(error) = action["error"].as_str().filter(|error| !error.is_empty()) {
                writeln!(out, "      error {}", visible_text(error))?;
            }
            if let Some(image) = action["image"].as_str() {
                writeln!(out, "      image {}", visible_text(image))?;
            }
        }
    }
    if let Some(error) = run["error"].as_str().filter(|error| !error.is_empty()) {
        writeln!(out, "  error {}", visible_text(error))?;
    }

    Ok(())
}

/// Prints the first argument line and a short, escaped output preview.
fn write_action_preview(out: &mut impl Write, action: &Value) -> Result<()> {
    let arguments = action["arguments"]["text"].as_str().unwrap_or_default();
    let output = action["output"]["text"].as_str().unwrap_or_default();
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
fn write_raw_action(out: &mut impl Write, action: &Value) -> Result<()> {
    let text = action["arguments"]["text"]
        .as_str()
        .context("the raw action arguments were not loaded")?;
    let arguments: Value =
        serde_json::from_str(text).context("the raw action arguments are not JSON")?;
    writeln!(
        out,
        "      arguments {}",
        serde_json::to_string(&arguments)?
    )?;
    let output = action["output"]["text"]
        .as_str()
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
    use neha::surface::{CommandCall, RunItemDetail, RunItemTarget, TraceDirection};
    use serde_json::{Value, json};

    use super::super::{Cli, Top};
    use super::{RunCommand, collect_trace, duration_text, write_list, write_plan, write_trace};

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    /// One run as `run plan` reports it.
    fn run_view(status: &str) -> Value {
        json!({
            "id": Id::new(),
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "status": status,
            "reply": null,
            "error": null,
            "usage": null,
            "steps": [],
            "actions": [],
            "plan": [],
        })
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

    /// One Run summary as `run_list` and `run_trace` report it.
    fn run_summary(status: &str, duration_ms: Option<u64>, total_tokens: u64) -> Value {
        json!({
            "run": Id::new(),
            "chat": Id::new(),
            "bot": Id::new(),
            "message": Id::new(),
            "origin": "user",
            "status": status,
            "duration_ms": duration_ms,
            "action_count": 1,
            "total_tokens": total_tokens,
            "error": null,
        })
    }

    #[test]
    fn run_list_prints_one_escaped_row_and_the_empty_state() {
        let run = Id::new();
        let result = json!({"runs": [{
            "run": run,
            "status": "failed",
            "origin": "board_task",
            "started_at": "2026-12-07T08:09:10Z",
            "duration_ms": 1_234,
            "action_count": 2,
            "total_tokens": 12,
            "error": "bad\n\u{1b}[31m",
        }]});
        let mut shown = Vec::new();
        write_list(&mut shown, &result).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert_eq!(
            shown,
            format!(
                "{run}  failed  board_task  2026-12-07 08:09:10 +00:00 (UTC)  \
                 1.2s  2 calls  12 tokens — bad\\n\\u{{1b}}[31m\n"
            )
        );
        assert_eq!(duration_text(Some(340)), "340ms");
        assert_eq!(duration_text(None), "");

        let mut shown = Vec::new();
        write_list(&mut shown, &json!({"runs": []})).unwrap();
        assert_eq!(String::from_utf8(shown).unwrap(), "No runs.\n");
    }

    #[test]
    fn run_trace_prints_steps_actions_and_the_reasoning_placeholder() {
        let run = Id::new();
        let mut summary = run_summary("failed", Some(340), 30);
        summary["run"] = json!(run);
        summary["error"] = json!("run failed\nnow");
        let output = (1..=10)
            .map(|line| format!("output {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let trace = json!({
            "run": summary,
            "cwd": "/tmp/work",
            "steps": [
                {
                    "step": 1,
                    "usage": {
                        "uncached_input": 10,
                        "cache_read": 20,
                        "cache_write": 30,
                        "output": 40,
                        "reasoning": 5,
                    },
                    "reasoning": {"provided": false},
                    "actions": [{
                        "action": Id::new(),
                        "tool": "shell",
                        "status": "failed",
                        "summary": "printf bad",
                        "arguments": {
                            "text": "{\"command\":\"printf bad\"}\nsecond argument line",
                            "inlined": true,
                            "bytes": 50,
                        },
                        "output": {"text": output, "inlined": true, "bytes": 99},
                        "error": null,
                    }],
                },
                {
                    "step": 2,
                    "usage": {"output": 1, "reasoning": 0},
                    "reasoning": null,
                    "actions": [],
                },
            ],
            "subagents": [],
        });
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
            shown.contains("    shell (failed)  printf bad\n"),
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
        let run = Id::new();
        let header = run_summary("succeeded", Some(23), 240);
        let trace = json!({
            "run": header,
            "steps": [{
                "step": 1,
                "omitted_actions": 0,
                "usage": {"uncached_input": 10, "cache_read": 0, "cache_write": 0, "output": 5, "reasoning": 5},
                "reasoning": {
                    "provided": true,
                    "redacted": false,
                    "preview": "The user asks for proof.",
                    "inlined": false,
                    "bytes": 2400,
                    "omitted_bytes": 0,
                },
                "actions": [],
            }],
            "has_earlier": false,
            "has_later": false,
        });
        let detail = json!({
            "run": run,
            "reasoning": {
                "step": 1,
                "provided": true,
                "redacted": false,
                "text": "The user asks for proof.\nI will run one command.",
                "omitted_bytes": 0,
            },
        });
        let mut calls = Vec::new();
        let trace = collect_trace(run, None, false, false, true, |command| {
            calls.push(command.clone());
            let answer = match command {
                CommandCall::RunTrace(_) => Ok(trace.clone()),
                CommandCall::RunItemDetail(RunItemDetail {
                    target: RunItemTarget::Step { step: 1 },
                    ..
                }) => Ok(detail.clone()),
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
            trace["steps"][0]["reasoning"]["text"],
            "The user asks for proof.\nI will run one command."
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
        let trace = json!({
            "run": run_summary("succeeded", None, 4),
            "cwd": null,
            "steps": [{
                "step": 1,
                "usage": {"output": 1, "reasoning": 0},
                "reasoning": {
                    "provided": true,
                    "redacted": true,
                    "preview": "Short preview",
                    "text": "Full first line\nsecond line",
                    "inlined": true,
                    "bytes": 4_000,
                    "omitted_bytes": 128,
                },
                "actions": [],
            }, {
                "step": 2,
                "usage": {"output": 1, "reasoning": 0},
                "reasoning": {
                    "provided": false,
                    "redacted": true,
                    "inlined": false,
                    "bytes": 0,
                    "omitted_bytes": 0,
                },
                "actions": [],
            }, {
                "step": 3,
                "usage": {"output": 1, "reasoning": 0},
                "reasoning": null,
                "actions": [],
            }],
            "subagents": [],
        });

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
        let cases = [
            (
                run_summary("queued", None, 0),
                json!({"position": 2, "approval": null, "question": null}),
                "  position 2\n".to_owned(),
            ),
            (
                run_summary("waiting", None, 0),
                json!({"position": null, "approval": approval, "question": question}),
                format!("  approval {approval}\n  question {question}\n"),
            ),
        ];
        for (run, waiting, expected) in cases {
            let trace = json!({
                "run": run,
                "position": waiting["position"],
                "approval": waiting["approval"],
                "question": waiting["question"],
                "cwd": null,
                "steps": [],
                "subagents": [],
            });
            let mut shown = Vec::new();
            write_trace(&mut shown, &trace, false, false).unwrap();
            let shown = String::from_utf8(shown).unwrap();
            assert!(shown.contains(&expected), "{shown}");
        }

        let mut run = run_summary("succeeded", Some(340), 4);
        run["reply"] = json!(reply);
        let trace = json!({
            "run": run,
            "position": 9,
            "approval": approval,
            "question": question,
            "cwd": "/tmp/work",
            "steps": [],
            "subagents": [],
        });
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
        let trace = json!({
            "run": run_summary("succeeded", Some(1_000), 4),
            "cwd": null,
            "steps": [{
                "step": 1,
                "usage": null,
                "reasoning": null,
                "actions": [{
                    "action": Id::new(),
                    "tool": "remember",
                    "status": "succeeded",
                    "summary": "Keep\nthe note",
                    "arguments": {
                        "text": "{\"text\":\"hello\"}",
                        "inlined": true,
                        "bytes": 17,
                    },
                    "output": {"text": output, "inlined": true, "bytes": 99},
                    "error": null,
                }],
            }],
            "subagents": [],
        });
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
        let run = Id::new();
        let action = Id::new();
        let subagent = Id::new();
        let approval = Id::new();
        let question = Id::new();
        let header = run_summary("waiting", None, 0);
        let first = json!({
            "run": header,
            "position": null,
            "approval": approval,
            "question": question,
            "cwd": "/tmp/work",
            "steps": [{"step": 1, "usage": null, "reasoning": null, "actions": []}],
            "has_later": true,
            "subagents": [{"run": subagent}],
        });
        let second = json!({
            "run": header,
            "cwd": "/tmp/work",
            "steps": [{
                "step": 2,
                "usage": null,
                "reasoning": null,
                "actions": [{
                    "action": action,
                    "tool": "shell",
                    "status": "succeeded",
                    "summary": "pwd",
                    "arguments": {"text": null, "inlined": false, "bytes": 17},
                    "output": {"text": null, "inlined": false, "bytes": 5},
                    "error": null,
                }],
            }],
            "has_later": false,
            "subagents": [],
        });
        let detail = json!({
            "run": run,
            "action": {
                "action": action,
                "tool": "shell",
                "arguments": {"command": "pwd"},
                "output": "/tmp\n",
            },
        });
        let mut calls = Vec::new();
        let trace = collect_trace(run, None, true, true, false, |command| {
            calls.push(command.clone());
            let answer = match command {
                CommandCall::RunTrace(trace) if trace.step_cursor.is_none() => Ok(first.clone()),
                CommandCall::RunTrace(trace) if trace.step_cursor == Some(2) => Ok(second.clone()),
                CommandCall::RunItemDetail(RunItemDetail {
                    target: RunItemTarget::Action { action: asked },
                    ..
                }) if asked == action => Ok(detail.clone()),
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .unwrap();

        assert_eq!(calls.len(), 3, "{calls:?}");
        match &calls[0] {
            CommandCall::RunTrace(trace) => {
                assert_eq!(trace.run, run);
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
            }) if asked == action
        ));
        assert_eq!(trace["cwd"], "/tmp/work");
        assert_eq!(trace["approval"], approval.to_string());
        assert_eq!(trace["question"], question.to_string());
        assert_eq!(trace["steps"].as_array().unwrap().len(), 2);
        assert_eq!(trace["subagents"][0]["run"], subagent.to_string());
        let action = &trace["steps"][1]["actions"][0];
        assert_eq!(action["arguments"]["text"], "{\"command\":\"pwd\"}");
        assert_eq!(action["arguments"]["inlined"], true);
        assert_eq!(action["output"]["text"], "/tmp\n");
        assert_eq!(action["output"]["inlined"], true);
    }

    #[tokio::test]
    async fn trace_collection_continues_a_steps_actions_across_pages() {
        let run = Id::new();
        let first_action = Id::new();
        let second_action = Id::new();
        let header = run_summary("succeeded", None, 0);
        let first = json!({
            "run": header,
            "steps": [{
                "step": 1,
                "omitted_actions": 50,
                "usage": null,
                "reasoning": null,
                "actions": [{
                    "action": first_action,
                    "tool": "shell",
                    "status": "succeeded",
                    "summary": "true",
                    "arguments": {"text": "{}", "inlined": true, "bytes": 2},
                    "output": {"text": "ok", "inlined": true, "bytes": 2},
                    "error": null,
                }],
            }],
            "has_later": true,
            "next_action_cursor": 1,
            "subagents": [],
        });
        let second = json!({
            "run": header,
            "steps": [{
                "step": 1,
                "omitted_actions": 200,
                "usage": null,
                "reasoning": null,
                "actions": [{
                    "action": second_action,
                    "tool": "shell",
                    "status": "succeeded",
                    "summary": "false",
                    "arguments": {"text": "{}", "inlined": true, "bytes": 2},
                    "output": {"text": "ok", "inlined": true, "bytes": 2},
                    "error": null,
                }],
            }],
            "has_later": false,
            "subagents": [],
        });
        let mut calls = Vec::new();
        let trace = collect_trace(run, None, false, false, false, |command| {
            calls.push(command.clone());
            let answer = match command {
                CommandCall::RunTrace(trace) if trace.action_cursor.is_none() => Ok(first.clone()),
                CommandCall::RunTrace(trace) if trace.action_cursor == Some(1) => {
                    Ok(second.clone())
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
        let steps = trace["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 1, "{trace}");
        assert_eq!(steps[0]["actions"].as_array().unwrap().len(), 2, "{trace}");
        assert_eq!(steps[0]["omitted_actions"], json!(0), "{trace}");

        // `--step` continues the same Step across its action pages.
        let mut calls = Vec::new();
        let second_page = second.clone();
        let first_page = first.clone();
        let trace = collect_trace(run, Some(1), false, false, false, |command| {
            calls.push(command.clone());
            let answer = match command {
                CommandCall::RunTrace(trace) if trace.action_cursor.is_none() => {
                    Ok(first_page.clone())
                }
                CommandCall::RunTrace(trace) if trace.action_cursor == Some(1) => {
                    Ok(second_page.clone())
                }
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .unwrap();
        assert_eq!(calls.len(), 2, "{calls:?}");
        let steps = trace["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 1, "{trace}");
        assert_eq!(steps[0]["actions"].as_array().unwrap().len(), 2, "{trace}");
    }

    #[tokio::test]
    async fn trace_collection_stops_at_the_requested_step_and_reports_a_missing_one() {
        let run = Id::new();
        let header = run_summary("running", None, 0);
        let first = json!({
            "run": header,
            "steps": [{"step": 1, "usage": null, "reasoning": null, "actions": []}],
            "has_later": true,
        });
        let second = json!({
            "run": header,
            "steps": [{"step": 2, "usage": null, "reasoning": null, "actions": []}],
            "has_later": true,
        });
        let mut calls = 0;
        let trace = collect_trace(run, Some(2), false, false, false, |command| {
            calls += 1;
            assert!(!matches!(command, CommandCall::RunItemDetail(_)));
            let answer = match command {
                CommandCall::RunTrace(trace) if trace.step_cursor.is_none() => Ok(first.clone()),
                CommandCall::RunTrace(trace) if trace.step_cursor == Some(2) => Ok(second.clone()),
                other => panic!("unexpected command: {other:?}"),
            };
            async move { answer }
        })
        .await
        .unwrap();
        assert_eq!(calls, 2, "the trace stops when it finds the Step");
        assert_eq!(trace["steps"].as_array().unwrap().len(), 1);
        assert_eq!(trace["steps"][0]["step"], 2);

        let mut last = first.clone();
        last["has_later"] = json!(false);
        let error = collect_trace(run, Some(9), false, false, false, |command| {
            assert!(matches!(command, CommandCall::RunTrace(_)));
            let last = last.clone();
            async move { Ok(last) }
        })
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), format!("Run {run} has no step 9."));
    }

    #[test]
    fn a_run_plan_prints_each_line_and_its_done_count() {
        let mut view = run_view("succeeded");
        view["plan"] = json!([
            {"title": "Read the receipts", "state": "done"},
            {"title": "Buy the pass", "state": "doing"},
            {"title": "Email finance", "state": "pending"},
        ]);
        let mut shown = Vec::new();
        write_plan(&mut shown, &view).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        let run = view["id"].as_str().unwrap();
        assert!(
            shown.starts_with(&format!("Plan for run {run}: 1 of 3 done\n")),
            "{shown}"
        );
        assert!(shown.contains("  [done] Read the receipts"), "{shown}");
        assert!(shown.contains("  [doing] Buy the pass"), "{shown}");
        assert!(shown.contains("  [pending] Email finance"), "{shown}");

        let empty = run_view("succeeded");
        let mut shown = Vec::new();
        write_plan(&mut shown, &empty).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains(": no plan"), "{shown}");
    }

    #[test]
    fn a_run_plan_title_prints_on_one_line() {
        let mut view = run_view("succeeded");
        view["plan"] = json!([
            {"title": "a\nforged \u{1b}[31mred", "state": "doing"},
        ]);
        let mut shown = Vec::new();
        write_plan(&mut shown, &view).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains("  [doing] a\\nforged \\u{1b}[31mred\n"),
            "{shown}"
        );
        assert_eq!(shown.lines().count(), 2, "{shown}");
    }

    #[test]
    fn the_run_plan_command_parses() {
        let id = Id::new();
        match parse(&["run", "plan", id.to_string().as_str()]) {
            Top::Run {
                command: RunCommand::Plan { run },
            } => assert_eq!(run, id),
            _ => panic!("run plan did not parse"),
        }
    }

    #[test]
    fn the_run_stop_command_parses() {
        let id = Id::new();
        match parse(&["run", "stop", id.to_string().as_str()]) {
            Top::Run {
                command: RunCommand::Stop { run },
            } => assert_eq!(run, id),
            _ => panic!("run stop did not parse"),
        }
    }
}
