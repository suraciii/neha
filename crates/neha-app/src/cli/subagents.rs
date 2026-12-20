//! The `neha subagent` command family.

use std::io::Write;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{ArgGroup, Subcommand};
use neha::id::Id;
use neha::surface::CommandCall;
use neha_record::state::{ChatListEntry, GroupView};
use neha_space::commands::responses::{
    BotListEntry, SubagentListResult, SubagentShowResult, SubagentStopResult,
};

use super::visible_text;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum SubagentCommand {
    /// List the Subagents in one Conversation.
    #[command(group(
        ArgGroup::new("conversation")
            .args(["chat", "bot", "group", "board"])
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
        /// Only Subagents on this standalone Board.
        #[arg(long)]
        board: Option<Id>,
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
            board,
            json,
        } => {
            // A Subagent is scoped by its Conversation, so a Bot or the
            // Primary Bot default must resolve to one first.
            if let Some(chat) = conversation(&credential, chat.or(board), bot, group).await? {
                let result: SubagentListResult = client::command_typed(
                    &credential,
                    CommandCall::SubagentList { chat, limit: None },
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
            } else if json {
                // A Bot the caller has no Chat with has no Subagents; the
                // empty answer keeps a script on one shape.
                let empty = SubagentListResult {
                    subagents: Vec::new(),
                };
                println!("{}", serde_json::to_string_pretty(&empty)?);
            } else {
                println!("No Subagents.");
            }
        }
        SubagentCommand::Show { subagent, json } => {
            let result: SubagentShowResult =
                client::command_typed(&credential, CommandCall::SubagentShow { subagent }).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&result)?)?
                );
            } else {
                write_show(&mut std::io::stdout().lock(), &result)?;
            }
        }
        SubagentCommand::Stop { subagent } => {
            let result: SubagentStopResult =
                client::command_typed(&credential, CommandCall::SubagentStop { subagent }).await?;
            if result.status == neha::record::RunStatus::Cancelled {
                println!("Stopped Subagent {subagent}.");
            } else {
                println!("Subagent {subagent} is {}.", result.status.as_str());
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
            let bots: Vec<BotListEntry> =
                client::command_typed(credential, CommandCall::BotList).await?;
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
fn primary_bot(bots: &[BotListEntry]) -> Result<Option<Id>> {
    let primary = bots.iter().find(|bot| bot.primary == Some(true));
    Ok(primary.map(|bot| bot.bot.id))
}

/// Reads the caller's Chat with one Bot without opening one.
async fn chat_with_bot(credential: &Credential, bot: Id) -> Result<Option<Id>> {
    let chats: Vec<ChatListEntry> =
        client::command_typed(credential, CommandCall::ChatList).await?;
    Ok(chats
        .iter()
        .find(|chat| chat.bot == bot)
        .map(|chat| chat.id))
}

/// Reads the caller's only Chat, the fallback without a Primary Bot.
async fn only_chat(credential: &Credential) -> Result<Id> {
    let chats: Vec<ChatListEntry> =
        client::command_typed(credential, CommandCall::ChatList).await?;
    match chats.as_slice() {
        [chat] => Ok(chat.id),
        [] => bail!("this Space has no Chat; create a Bot first"),
        _ => bail!("pass --chat, --bot, or --group; this Space has several Chats"),
    }
}

/// Resolves one Group name or identifier from the Groups the caller can read.
async fn resolve_group(credential: &Credential, name: &str) -> Result<Id> {
    let groups: Vec<GroupView> = client::command_typed(credential, CommandCall::GroupList).await?;
    // An identifier wins only when it names a listed Group; otherwise the
    // value is read as an exact name, as the Group picker does.
    let identified = name
        .parse::<Id>()
        .ok()
        .and_then(|id| groups.iter().find(|group| group.id == id));
    let entry = identified.or_else(|| {
        let mut named = groups.iter().filter(|group| group.name == name);
        let first = named.next();
        if named.next().is_some() {
            return None;
        }
        first
    });
    entry
        .map(|group| group.id)
        .ok_or_else(|| anyhow!("no Group is named {name}, or the name is ambiguous"))
}

/// Prints one Subagent per line, as `subagent list` reports them.
fn write_list(out: &mut impl Write, result: &SubagentListResult) -> Result<()> {
    if result.subagents.is_empty() {
        writeln!(out, "No Subagents.")?;
        return Ok(());
    }
    for subagent in &result.subagents {
        writeln!(
            out,
            "{}  {}  {} run{}  {}",
            subagent.subagent,
            subagent.status.as_str(),
            subagent.runs,
            if subagent.runs == 1 { "" } else { "s" },
            // A title is the parent Bot's own text: escaping its breaks and
            // controls keeps one Subagent on one line.
            visible_text(&subagent.title),
        )?;
    }

    Ok(())
}

/// Prints one Subagent the way `subagent show` reports it.
fn write_show(out: &mut impl Write, result: &SubagentShowResult) -> Result<()> {
    writeln!(
        out,
        "Subagent {}: {}",
        result.subagent,
        result.status.as_str()
    )?;
    writeln!(out, "  title {}", visible_text(&result.title))?;
    writeln!(out, "  acting {}", result.acting)?;
    writeln!(out, "  chat {}", result.chat)?;
    writeln!(out, "  run {}", result.run)?;
    if let Some(started_at) = result.started_at {
        writeln!(out, "  started_at {started_at}")?;
    }
    writeln!(out, "  plan {} entries", result.plan)?;
    writeln!(out, "  steps {}", result.steps)?;
    // The Space sends the failure and the output only to the Acting User, so
    // a summary reader prints neither.
    if let Some(error) = &result.error {
        writeln!(out, "  error {}", visible_text(error))?;
    }
    if let Some(output) = &result.output {
        writeln!(out, "  output {}", visible_text(output))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use neha::record::RunStatus;
    use neha_space::commands::responses::{
        SubagentListItem, SubagentListResult, SubagentShowResult,
    };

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
                    board: None,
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
        let result = SubagentListResult {
            subagents: vec![SubagentListItem {
                subagent,
                title: "Read\nthe receipts".to_owned(),
                status: RunStatus::Running,
                runs: 2,
                can_stop: None,
            }],
        };
        let mut shown = Vec::new();
        write_list(&mut shown, &result).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains(&format!("{subagent}  running  2 runs  Read\\nthe receipts")),
            "{shown}"
        );
        assert_eq!(shown.lines().count(), 1, "{shown}");

        let empty = SubagentListResult {
            subagents: Vec::new(),
        };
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
        let result = SubagentShowResult {
            subagent,
            title: "Research\nthe options".to_owned(),
            status: RunStatus::Failed,
            acting,
            chat,
            run,
            started_at: Some("2026-12-06T01:02:03Z".parse().expect("a time")),
            error: Some("the Provider refused\nthe request".to_owned()),
            steps: 3,
            plan: 2,
            can_stop: false,
            output: None,
        };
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
        let summary = SubagentShowResult {
            subagent,
            title: "Research".to_owned(),
            status: RunStatus::Failed,
            acting,
            chat,
            run,
            started_at: None,
            error: None,
            steps: 0,
            plan: 0,
            can_stop: false,
            output: None,
        };
        let mut shown = Vec::new();
        write_show(&mut shown, &summary).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(!shown.contains("error"), "{shown}");
        assert!(!shown.contains("output"), "{shown}");
    }
}
