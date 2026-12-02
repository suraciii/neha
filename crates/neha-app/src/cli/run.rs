//! The `neha run` command family.

use std::io::Write;

use anyhow::Result;
use clap::Subcommand;
use neha::id::Id;
use neha::surface::CommandCall;
use serde_json::Value;

use super::{id_of, text_of, visible_text};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum RunCommand {
    /// Show one run.
    Show {
        /// The run identifier.
        run: Id,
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
        RunCommand::Show { run } => {
            let result = client::command(&credential, CommandCall::RunShow { run }).await?;
            let stdout = std::io::stdout();
            write_run(&mut stdout.lock(), &result)?;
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

/// Prints one run the way `run show` reports it.
fn write_run(out: &mut impl Write, result: &Value) -> Result<()> {
    writeln!(
        out,
        "Run {}: {}",
        id_of(result, "id")?,
        text_of(result, "status")?
    )?;
    if let Some(position) = result["position"].as_u64() {
        writeln!(out, "  position {position}")?;
    }
    if let Some(approval) = result["approval"].as_str() {
        writeln!(out, "  approval {approval}")?;
    }
    if let Some(question) = result["question"].as_str() {
        writeln!(out, "  question {question}")?;
    }
    if let Some(cwd) = result["cwd"].as_str() {
        writeln!(out, "  cwd {cwd}")?;
    }
    if let Some(reply) = result["reply"].as_str() {
        writeln!(out, "  reply {reply}")?;
    }
    if let Some(error) = result["error"].as_str() {
        writeln!(out, "  error {error}")?;
    }
    if !result["usage"].is_null() {
        writeln!(out, "  usage {}", result["usage"])?;
    }
    if let Some(steps) = result["steps"].as_array() {
        for step in steps {
            writeln!(
                out,
                "  step {}: {} tool call(s)",
                step["index"], step["tool_calls"]
            )?;
        }
    }
    if let Some(actions) = result["actions"].as_array() {
        for (index, action) in actions.iter().enumerate() {
            writeln!(
                out,
                "  action {} (step {}): {} ({})",
                index + 1,
                action["step"].as_u64().unwrap_or_default(),
                action["tool"].as_str().unwrap_or("?"),
                action["status"].as_str().unwrap_or("?")
            )?;
            if let Some(output) = action["output"].as_str() {
                for line in output.lines().take(8) {
                    writeln!(out, "    {line}")?;
                }
            }
            if let Some(image) = action["image"].as_str() {
                writeln!(out, "    image {image}")?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use serde_json::{Value, json};

    use super::super::{Cli, Top};
    use super::{RunCommand, write_plan, write_run};

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    /// One run as `run show` reports it.
    fn run_view(status: &str, position: Option<u32>) -> Value {
        let mut view = json!({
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
        });
        if let Some(position) = position {
            view["position"] = position.into();
        }
        view
    }

    #[test]
    fn a_queued_run_shows_its_place_and_a_running_one_does_not() {
        let queued = run_view("queued", Some(2));
        let mut shown = Vec::new();
        write_run(&mut shown, &queued).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains("queued"), "{shown}");
        assert!(shown.contains("  position 2"), "{shown}");

        let running = run_view("running", None);
        let mut shown = Vec::new();
        write_run(&mut shown, &running).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(!shown.contains("position"), "{shown}");
    }

    #[test]
    fn a_run_plan_prints_each_line_and_its_done_count() {
        let mut view = run_view("succeeded", None);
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

        let empty = run_view("succeeded", None);
        let mut shown = Vec::new();
        write_plan(&mut shown, &empty).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains(": no plan"), "{shown}");
    }

    #[test]
    fn a_run_plan_title_prints_on_one_line() {
        let mut view = run_view("succeeded", None);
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

    #[test]
    fn a_stopped_run_reads_as_stopped() {
        let stopped = run_view("cancelled", None);
        let mut shown = Vec::new();
        write_run(&mut shown, &stopped).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.starts_with("Run "), "{shown}");
        assert!(shown.contains(": cancelled"), "{shown}");
        assert!(!shown.contains("error"), "{shown}");
    }

    #[test]
    fn a_waiting_run_shows_its_pending_approval() {
        let mut view = run_view("waiting", None);
        let approval = Id::new();
        view["approval"] = json!(approval);
        let mut shown = Vec::new();
        write_run(&mut shown, &view).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains(&format!("  approval {approval}")), "{shown}");
        assert!(shown.contains("Run "), "{shown}");
    }
}
