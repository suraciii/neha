//! The `neha search` command.

use anyhow::{Context as _, Result, bail};
use clap::Args;
use neha::id::Id;
use neha::surface::{CommandCall, Search};
use serde_json::Value;

use super::{id_of, text_of, visible_text};
use crate::client::{self, Credential};

#[derive(Args)]
pub(super) struct SearchCommand {
    /// The words to look for.
    query: String,
    /// Only this Chat's Messages and Files.
    #[arg(long)]
    chat: Option<Id>,
    /// Only this Group's Messages and Files.
    #[arg(long, conflicts_with = "chat")]
    group: Option<Id>,
    /// Only this Bot's Chat, and the Bot itself.
    #[arg(long)]
    bot: Option<Id>,
    /// Only Messages that carry a File.
    #[arg(long)]
    file: bool,
    /// Only what the record holds at or after this time (RFC 3339).
    #[arg(long, value_parser = parse_time)]
    since: Option<neha::time::Timestamp>,
    /// Only what the record holds at or before this time (RFC 3339).
    #[arg(long, value_parser = parse_time)]
    until: Option<neha::time::Timestamp>,
    /// Widen the search to older matches.
    #[arg(long)]
    older: bool,
}

pub(super) async fn run(command: SearchCommand) -> Result<()> {
    let SearchCommand {
        query,
        chat,
        group,
        bot,
        file,
        since,
        until,
        older,
    } = command;
    let credential = Credential::load()?;
    let result = client::command(
        &credential,
        CommandCall::Search(Search {
            query,
            chat: chat.or(group),
            bot,
            file,
            since,
            until,
            older,
        }),
    )
    .await?;
    let groups = result["groups"]
        .as_array()
        .context("no search groups in the answer")?;
    if groups.is_empty() {
        println!("No matches.");
        return Ok(());
    }
    let mut more = false;
    for group in groups {
        let kind = text_of(group, "kind")?;
        println!("{}", search_heading(kind)?);
        let rows = group["results"]
            .as_array()
            .context("no results in a search group")?;
        for row in rows {
            println!("{}", search_row(kind, row)?);
        }
        if group["more"].as_bool().unwrap_or(false) {
            more = true;
        }
    }
    if more {
        if older {
            println!("Older matches exist beyond the results shown.");
        } else {
            println!("Older matches exist; pass --older to widen the search.");
        }
    }

    Ok(())
}

/// Parses the RFC 3339 time a `search` filter names.
fn parse_time(value: &str) -> Result<neha::time::Timestamp> {
    value
        .parse()
        .with_context(|| format!("{value:?} is not an RFC 3339 time, such as 2026-01-02T03:04:05Z"))
}

/// The heading one kind's matches print under.
fn search_heading(kind: &str) -> Result<&'static str> {
    match kind {
        "message" => Ok("Messages"),
        "file" => Ok("Files"),
        "bot" => Ok("Bots"),
        "group" => Ok("Groups"),
        "canvas" => Ok("Canvas"),
        other => bail!("the Space named an unknown result kind {other:?}"),
    }
}

/// One search result as `neha search` prints it: where it is, who wrote it,
/// when the record holds it, and the words that matched.
fn search_row(kind: &str, row: &Value) -> Result<String> {
    let id = id_of(row, "id")?;
    let snippet = row["snippet"]
        .as_str()
        .map(visible_text)
        .unwrap_or_default();
    let at = row["at"].as_str().unwrap_or("-");
    let place = row["place"].as_str().unwrap_or("-");
    let author = match row["author"].as_object() {
        Some(author) => format!(
            "{} {}",
            author["kind"].as_str().unwrap_or("?"),
            author["id"].as_str().unwrap_or("?")
        ),
        None => "-".to_owned(),
    };
    let title = row["title"].as_str().map(visible_text).unwrap_or_default();
    let line = match kind {
        "message" => format!("  [{at}] {author} in Chat {place}: {snippet}"),
        "file" => format!("  {title} (File {id})  {author} in Chat {place}  [{at}]"),
        "bot" => format!("  {title} (Bot {id})  Chat {place}  created {at}"),
        "group" => format!("  {title} (Group {id})  created {at}"),
        "canvas" => format!("  {title} (Group {place})  {snippet}  [{at}]"),
        other => bail!("the Space named an unknown result kind {other:?}"),
    };
    if kind == "file" && !snippet.is_empty() {
        return Ok(format!("{line}  {snippet}"));
    }

    Ok(line)
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;

    use super::super::{Cli, Top};

    #[test]
    fn search_group_filter_parses() {
        let group = Id::new();
        let group_text = group.to_string();
        let command = Cli::try_parse_from(["neha", "search", "budget", "--group", &group_text])
            .unwrap()
            .command;
        let Top::Search(command) = command else {
            panic!("expected search");
        };
        assert_eq!(command.group, Some(group));
    }
}
