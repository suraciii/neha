//! The `neha subagent` command family.

use std::io::Write;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{ArgGroup, Subcommand};
use neha::id::Id;
use neha::surface::CommandCall;
use serde_json::Value;

use super::{id_of, text_of, visible_text};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum SubagentCommand {
    /// List the Subagents in one Conversation.
    #[command(group(
        ArgGroup::new("conversation")
            .args(["chat", "bot", "group"])
            .multiple(false)
    ))]
    List {
        /// The Chat or Group identifier.
        #[arg(long)]
        chat: Option<Id>,
        /// The Bot whose Chat to read, by name or identifier; defaults to the
        /// Primary Bot.
        #[arg(long, value_name = "BOT")]
        bot: Option<String>,
        /// The Group to read instead of a Chat, by name or identifier.
        #[arg(long, value_name = "GROUP")]
        group: Option<String>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one Subagent.
    Show {
        /// The Subagent identifier.
        subagent: Id,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stop one Subagent's active Run.
    Stop {
        /// The Subagent identifier.
        subagent: Id,
    },
}

pub(super) async fn subagents(command: SubagentCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        SubagentCommand::List {
            chat,
            bot,
            group,
            json,
        } => {
            // A Subagent is scoped by its Conversation, so a Bot or the
            // Primary Bot default must resolve to one first.
            if let Some(chat) = conversation(&credential, chat, bot, group).await? {
                let result =
                    client::command(&credential, CommandCall::SubagentList { chat }).await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&result)?);
                } else {
                    write_list(&mut std::io::stdout().lock(), &result)?;
                }
            } else if json {
                // A Bot the caller has no Chat with has no Subagents; the
                // empty answer keeps a script on one shape.
                let empty = serde_json::json!({"subagents": []});
                println!("{}", serde_json::to_string_pretty(&empty)?);
            } else {
                println!("No Subagents.");
            }
        }
        SubagentCommand::Show { subagent, json } => {
            let result =
                client::command(&credential, CommandCall::SubagentShow { subagent }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                write_show(&mut std::io::stdout().lock(), &result)?;
            }
        }
        SubagentCommand::Stop { subagent } => {
            let result =
                client::command(&credential, CommandCall::SubagentStop { subagent }).await?;
            let status = text_of(&result, "status")?;
            if status == "cancelled" {
                println!("Stopped Subagent {subagent}.");
            } else {
                println!("Subagent {subagent} is {status}.");
            }
        }
    }
    Ok(())
}

/// Resolves the one Conversation `list` reads.
///
/// A Chat, a Bot, or a Group names it. Without one the Primary Bot's Chat is
/// read, and a caller without a Primary Bot reads their only Chat, as
/// `chat read` does. Reading never opens a Chat: a Bot the caller has no Chat
/// with has nothing to list.
async fn conversation(
    credential: &Credential,
    chat: Option<Id>,
    bot: Option<String>,
    group: Option<String>,
) -> Result<Option<Id>> {
    if let Some(chat) = chat {
        return Ok(Some(chat));
    }
    if let Some(group) = group {
        return resolve_group(credential, &group).await.map(Some);
    }
    let bot = match bot {
        Some(named) => Some(resolve_bot(credential, &named).await?),
        None => {
            let bots = client::command(credential, CommandCall::BotList).await?;
            primary_bot(&bots)?
        }
    };
    match bot {
        Some(bot) => chat_with_bot(credential, bot).await,
        None => only_chat(credential).await.map(Some),
    }
}

/// Resolves one Bot name or identifier with the Chat picker's reading.
async fn resolve_bot(credential: &Credential, named: &str) -> Result<Id> {
    let (_, bots) =
        super::chats::resolve_group_members(credential, &[], &[named.to_owned()]).await?;
    bots.first().copied().context("no Bot in the answer")
}

/// Reads the caller's Primary Bot, when the caller has one.
fn primary_bot(bots: &Value) -> Result<Option<Id>> {
    let primary = bots
        .as_array()
        .context("no Bots in the answer")?
        .iter()
        .find(|bot| bot["primary"].as_bool() == Some(true));
    primary.map(|bot| id_of(bot, "id")).transpose()
}

/// Reads the caller's Chat with one Bot without opening one.
async fn chat_with_bot(credential: &Credential, bot: Id) -> Result<Option<Id>> {
    let chats = client::command(credential, CommandCall::ChatList).await?;
    let wanted = bot.to_string();
    chats
        .as_array()
        .context("no Chats in the answer")?
        .iter()
        .find(|chat| chat["bot"].as_str() == Some(wanted.as_str()))
        .map(|chat| id_of(chat, "id"))
        .transpose()
}

/// Reads the caller's only Chat, the fallback without a Primary Bot.
async fn only_chat(credential: &Credential) -> Result<Id> {
    let chats = client::command(credential, CommandCall::ChatList).await?;
    let chats = chats.as_array().context("no Chats in the answer")?;
    match chats.as_slice() {
        [chat] => id_of(chat, "id"),
        [] => bail!("this Space has no Chat; create a Bot first"),
        _ => bail!("pass --chat, --bot, or --group; this Space has several Chats"),
    }
}

/// Resolves one Group name or identifier from the Groups the caller can read.
async fn resolve_group(credential: &Credential, name: &str) -> Result<Id> {
    let groups = client::command(credential, CommandCall::GroupList).await?;
    let entries = groups.as_array().context("no Groups in the answer")?;
    // An identifier wins only when it names a listed Group; otherwise the
    // value is read as an exact name, as the Group picker does.
    let identified = name.parse::<Id>().ok().and_then(|id| {
        entries
            .iter()
            .find(|group| group["id"].as_str() == Some(id.to_string().as_str()))
    });
    let entry = identified.or_else(|| {
        let mut named = entries
            .iter()
            .filter(|group| group["name"].as_str() == Some(name));
        let first = named.next();
        if named.next().is_some() {
            return None;
        }
        first
    });
    entry
        .map(|group| id_of(group, "id"))
        .transpose()?
        .ok_or_else(|| anyhow!("no Group is named {name}, or the name is ambiguous"))
}

/// Prints one Subagent per line, as `subagent list` reports them.
fn write_list(out: &mut impl Write, result: &Value) -> Result<()> {
    let subagents = result["subagents"]
        .as_array()
        .context("no Subagents in the answer")?;
    if subagents.is_empty() {
        writeln!(out, "No Subagents.")?;
        return Ok(());
    }
    for subagent in subagents {
        let runs = subagent["runs"].as_u64().unwrap_or_default();
        writeln!(
            out,
            "{}  {}  {} run{}  {}",
            id_of(subagent, "subagent")?,
            text_of(subagent, "status")?,
            runs,
            if runs == 1 { "" } else { "s" },
            // A title is the parent Bot's own text: escaping its breaks and
            // controls keeps one Subagent on one line.
            visible_text(subagent["title"].as_str().unwrap_or_default()),
        )?;
    }

    Ok(())
}

/// Prints one Subagent the way `subagent show` reports it.
fn write_show(out: &mut impl Write, result: &Value) -> Result<()> {
    writeln!(
        out,
        "Subagent {}: {}",
        id_of(result, "subagent")?,
        text_of(result, "status")?
    )?;
    writeln!(
        out,
        "  title {}",
        visible_text(result["title"].as_str().unwrap_or_default())
    )?;
    writeln!(out, "  acting {}", id_of(result, "acting")?)?;
    writeln!(out, "  chat {}", id_of(result, "chat")?)?;
    writeln!(out, "  run {}", id_of(result, "run")?)?;
    if let Some(started_at) = result["started_at"].as_str() {
        writeln!(out, "  started_at {started_at}")?;
    }
    writeln!(
        out,
        "  plan {} entries",
        result["plan"].as_u64().unwrap_or_default()
    )?;
    writeln!(
        out,
        "  steps {}",
        result["steps"].as_u64().unwrap_or_default()
    )?;
    // The Space sends the failure and the output only to the Acting User, so
    // a summary reader prints neither.
    if let Some(error) = result["error"].as_str() {
        writeln!(out, "  error {}", visible_text(error))?;
    }
    if let Some(output) = result["output"].as_str() {
        writeln!(out, "  output {}", visible_text(output))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use serde_json::json;

    use super::super::{Cli, Top};
    use super::{SubagentCommand, write_list, write_show};

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn subagent_list_defaults_to_the_primary_bot() {
        let Top::Subagent {
            command:
                SubagentCommand::List {
                    chat,
                    bot,
                    group,
                    json,
                },
        } = parse(&["subagent", "list"])
        else {
            panic!("expected subagent list");
        };
        assert!(chat.is_none(), "no Chat is named by default");
        assert!(bot.is_none(), "the Primary Bot answers by default");
        assert!(group.is_none(), "no Group is named by default");
        assert!(!json, "the default output is human readable");
    }

    #[test]
    fn subagent_list_names_one_conversation_and_takes_json() {
        let chat = Id::new();
        let Top::Subagent {
            command: SubagentCommand::List { chat: default, .. },
        } = parse(&["subagent", "list", "--chat", &chat.to_string()])
        else {
            panic!("expected subagent list");
        };
        assert_eq!(default, Some(chat));

        let Top::Subagent {
            command: SubagentCommand::List { bot: Some(bot), .. },
        } = parse(&["subagent", "list", "--bot", "Scout"])
        else {
            panic!("expected subagent list --bot");
        };
        assert_eq!(
            bot, "Scout",
            "a Bot name stays a name for the Space to read"
        );

        let Top::Subagent {
            command: SubagentCommand::List {
                group: Some(group), ..
            },
        } = parse(&["subagent", "list", "--group", "Team"])
        else {
            panic!("expected subagent list --group");
        };
        assert_eq!(group, "Team");

        let Top::Subagent {
            command: SubagentCommand::List { json: true, .. },
        } = parse(&["subagent", "list", "--json"])
        else {
            panic!("expected subagent list --json");
        };

        // The three targets are mutually exclusive.
        for conflicting in [
            ["--chat", &chat.to_string(), "--bot", "Scout"],
            ["--chat", &chat.to_string(), "--group", "Team"],
            ["--bot", "Scout", "--group", "Team"],
        ] {
            let mut arguments = vec!["neha", "subagent", "list"];
            arguments.extend(conflicting);
            assert!(
                Cli::try_parse_from(arguments).is_err(),
                "subagent list accepted two Conversation targets"
            );
        }
    }

    #[test]
    fn subagent_list_prints_one_escaped_row_per_subagent() {
        let subagent = Id::new();
        let result = json!({"subagents": [
            {"subagent": subagent, "title": "Read\nthe receipts", "status": "running", "runs": 2},
        ]});
        let mut shown = Vec::new();
        write_list(&mut shown, &result).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains(&format!("{subagent}  running  2 runs  Read\\nthe receipts")),
            "{shown}"
        );
        assert_eq!(shown.lines().count(), 1, "{shown}");

        let empty = json!({"subagents": []});
        let mut shown = Vec::new();
        write_list(&mut shown, &empty).unwrap();
        assert_eq!(String::from_utf8(shown).unwrap(), "No Subagents.\n");
    }

    #[test]
    fn a_failed_subagent_show_names_its_run_and_error() {
        let subagent = Id::new();
        let acting = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let result = json!({
            "subagent": subagent,
            "title": "Research\nthe options",
            "status": "failed",
            "acting": acting,
            "chat": chat,
            "run": run,
            "started_at": "2026-12-06T01:02:03Z",
            "plan": 2,
            "steps": 3,
            "error": "the Provider refused\nthe request",
            "output": null,
        });
        let mut shown = Vec::new();
        write_show(&mut shown, &result).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.starts_with(&format!("Subagent {subagent}: failed\n")),
            "{shown}"
        );
        assert!(shown.contains(&format!("  run {run}\n")), "{shown}");
        assert!(
            shown.contains("  started_at 2026-12-06T01:02:03Z\n"),
            "{shown}"
        );
        assert!(shown.contains("  plan 2 entries\n"), "{shown}");
        assert!(shown.contains("  steps 3\n"), "{shown}");
        assert!(
            shown.contains("  error the Provider refused\\nthe request\n"),
            "{shown}"
        );
        assert!(!shown.contains("output"), "{shown}");

        // A summary reader gets neither the output nor the failure.
        let summary = json!({
            "subagent": subagent,
            "title": "Research",
            "status": "failed",
            "acting": acting,
            "chat": chat,
            "run": run,
            "started_at": null,
            "plan": 0,
            "steps": 0,
            "error": null,
            "output": null,
        });
        let mut shown = Vec::new();
        write_show(&mut shown, &summary).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(!shown.contains("error"), "{shown}");
        assert!(!shown.contains("output"), "{shown}");
    }
}
