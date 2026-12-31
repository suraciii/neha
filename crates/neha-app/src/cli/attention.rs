//! The `neha attention` command: every request that waits for the caller.

use std::io::Write;

use anyhow::Result;
use clap::Subcommand;
use neha::seq::Seq;
use neha::surface::CommandCall;
use neha::time::Timestamp;
use neha_space_api::responses::{
    AttentionItem, AttentionKind, AttentionListResult, DigestAckResult, DigestSnapshotResult,
};

use super::approvals::remaining_minutes;
use super::escape_text;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum DigestCommand {
    /// Show the current attention & recent outcomes digest.
    Show {
        /// Preferred language for generated summaries: `en` or `zh`.
        #[arg(long, value_parser = ["en", "zh"])]
        locale: Option<String>,
        /// Print the digest snapshot as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Mark recent Board Task outcomes in the digest as seen.
    Ack {
        /// Advance the watermark up to this sequence number (defaults to current end).
        #[arg(long, value_name = "SEQ")]
        up_to_seq: Option<i64>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Shows or acknowledges the caller's digest.
pub(super) async fn digest(command: Option<DigestCommand>) -> Result<()> {
    let credential = Credential::load()?;
    match command.unwrap_or(DigestCommand::Show {
        locale: None,
        json: false,
    }) {
        DigestCommand::Show { locale, json } => {
            let result: DigestSnapshotResult =
                client::command_typed(&credential, CommandCall::DigestSnapshot { locale }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            write_digest(&mut std::io::stdout().lock(), &result)?;
        }
        DigestCommand::Ack { up_to_seq, json } => {
            let seq = up_to_seq
                .map(|raw| {
                    Seq::from_i64(raw)
                        .ok_or_else(|| anyhow::anyhow!("--up-to-seq must be a positive sequence"))
                })
                .transpose()?;
            let result: DigestAckResult =
                client::command_typed(&credential, CommandCall::DigestAck { up_to_seq: seq })
                    .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("Acknowledged digest at {}.", result.seen_at);
            }
        }
    }
    Ok(())
}

fn write_digest(out: &mut impl Write, result: &DigestSnapshotResult) -> Result<()> {
    writeln!(
        out,
        "Backlog: {} ({} waiting, {} unread outcomes)",
        result.backlog, result.waiting, result.unread_outcomes
    )?;
    if let Some(summary) = result.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        writeln!(out, "Summary: {}", escape_text(summary))?;
    }
    Ok(())
}

/// Lists every request that waits for the caller across Chats and Groups.
///
/// The Space derives one authoritative list from its live state, so the CLI
/// names the same waiting items the browser's roster, badge, and title count.
pub(super) async fn attention(json: bool) -> Result<()> {
    let credential = Credential::load()?;
    let result: AttentionListResult =
        client::command_typed(&credential, CommandCall::AttentionList).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::to_value(&result)?)?
        );
    } else {
        write_list(&mut std::io::stdout().lock(), &result)?;
    }

    Ok(())
}

/// Prints one row per waiting request, oldest first.
fn write_list(out: &mut impl Write, result: &AttentionListResult) -> Result<()> {
    if result.items.is_empty() {
        writeln!(out, "Nothing waits for you.")?;
        return Ok(());
    }
    for item in &result.items {
        writeln!(out, "{}", row(item))?;
    }

    Ok(())
}

/// Formats one waiting request as a single line.
fn row(item: &AttentionItem) -> String {
    let conversation = match item.conversation_kind {
        neha_space_api::responses::AttentionConversationKind::Chat => {
            format!("chat {}", item.conversation)
        }
        neha_space_api::responses::AttentionConversationKind::Group => {
            format!("group {}", item.conversation)
        }
        neha_space_api::responses::AttentionConversationKind::Board => {
            format!("board {}", item.conversation)
        }
    };
    let expiry = item
        .expires_at
        .and_then(|expires| remaining_minutes(&expires.to_string(), Timestamp::now()))
        .map(|minutes| {
            format!(
                "  expires in {minutes} minute{}",
                if minutes == 1 { "" } else { "s" }
            )
        })
        .unwrap_or_default();

    format!(
        "{}  {}  {}  {conversation}  {}  {}{expiry}",
        item.id,
        kind_label(item.kind),
        item.bot,
        item.run,
        escape_text(&item.summary),
    )
}

/// The word one waiting kind prints.
fn kind_label(kind: AttentionKind) -> &'static str {
    match kind {
        AttentionKind::Approval => "approval",
        AttentionKind::Question => "question",
        AttentionKind::Credential => "credential",
        AttentionKind::ControlRequest => "control_request",
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;

    use super::super::{Cli, Top};
    use super::*;

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    fn item(kind: AttentionKind, summary: &str) -> AttentionItem {
        AttentionItem {
            kind,
            conversation: Id::new(),
            conversation_kind: neha_space_api::responses::AttentionConversationKind::Group,
            bot: Id::new(),
            run: Id::new(),
            id: Id::new(),
            created_at: Timestamp::UNIX_EPOCH,
            waiting_on: Id::new(),
            summary: summary.to_owned(),
            expires_at: None,
            approval: None,
            question: None,
            request: None,
            wait: None,
        }
    }

    #[test]
    fn attention_parses_json_and_lists_rows() {
        let Top::Attention { json: true } = parse(&["attention", "--json"]) else {
            panic!("expected attention --json");
        };
        let Top::Attention { json: false } = parse(&["attention"]) else {
            panic!("expected attention");
        };

        let result = AttentionListResult {
            items: vec![
                item(AttentionKind::Question, "Which environment?"),
                item(AttentionKind::Credential, "Deploy\tkey"),
            ],
            recent_outcomes: None,
            digest_seen_at: None,
            computer_updates: None,
            summons: Vec::new(),
            task_requests: Vec::new(),
            waiting_requests: 0,
        };
        let mut shown = Vec::new();
        write_list(&mut shown, &result).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains("question  ") && shown.contains("Which environment?"),
            "{shown}"
        );
        assert!(
            shown.contains("credential  ") && shown.contains("Deploy\\tkey"),
            "a summary stays on one line: {shown}"
        );
        assert_eq!(shown.lines().count(), 2);
    }

    #[test]
    fn attention_names_the_empty_answer() {
        let mut shown = Vec::new();
        write_list(
            &mut shown,
            &AttentionListResult {
                items: Vec::new(),
                recent_outcomes: None,
                digest_seen_at: None,
                computer_updates: None,
                summons: Vec::new(),
                task_requests: Vec::new(),
                waiting_requests: 0,
            },
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            "Nothing waits for you.\n"
        );
    }
}
