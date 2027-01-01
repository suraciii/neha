//! The `neha search` command.

use anyhow::{Context as _, Result};
use clap::{Args, ValueEnum};
use neha::id::Id;
use neha::record::Author;
use neha::surface::{CommandCall, Search, SearchKind, SearchResult, SearchResults};

use super::visible_text;
use crate::client::{self, Credential};

#[derive(Args)]
pub(super) struct SearchCommand {
    /// The words to look for.
    query: String,
    /// Only this kind of match.
    #[arg(long, value_enum)]
    kind: Option<SearchKindFilter>,
    /// Only this Chat's Messages, Files, and Pages.
    #[arg(long)]
    chat: Option<Id>,
    /// Only this Group's Messages, Files, and Pages.
    #[arg(long, conflicts_with = "chat")]
    group: Option<Id>,
    /// Only this Board's Messages, Files, Pages, and Canvas.
    #[arg(long, conflicts_with_all = ["chat", "group", "bot"])]
    board: Option<Id>,
    /// Only this Bot's Chat, the Bot itself, and its Pages.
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

/// The one kind of match `neha search --kind` keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum SearchKindFilter {
    Message,
    File,
    Page,
    Bot,
    Group,
    Board,
    Canvas,
}

impl From<SearchKindFilter> for SearchKind {
    fn from(kind: SearchKindFilter) -> Self {
        match kind {
            SearchKindFilter::Message => Self::Message,
            SearchKindFilter::File => Self::File,
            SearchKindFilter::Page => Self::Page,
            SearchKindFilter::Bot => Self::Bot,
            SearchKindFilter::Group => Self::Group,
            SearchKindFilter::Board => Self::Board,
            SearchKindFilter::Canvas => Self::Canvas,
        }
    }
}

pub(super) async fn run(command: SearchCommand) -> Result<()> {
    let SearchCommand {
        query,
        kind,
        chat,
        group,
        board,
        bot,
        file,
        since,
        until,
        older,
    } = command;
    let credential = Credential::load()?;
    let result: SearchResults = client::command_typed(
        &credential,
        CommandCall::Search(Search {
            query,
            chat: chat.or(group).or(board),
            bot,
            file,
            since,
            until,
            older,
            before: None,
        }),
    )
    .await?;
    // The wire Search asks every kind at once; `--kind` keeps one group of
    // that answer, so the Space reads once and the output shows one kind.
    let groups: Vec<_> = result
        .groups
        .into_iter()
        .filter(|group| kind.is_none_or(|kind| group.kind == SearchKind::from(kind)))
        .collect();
    if groups.is_empty() {
        println!("No matches.");
        return Ok(());
    }
    let mut more = false;
    for group in &groups {
        println!("{}", search_heading(group.kind));
        for row in &group.results {
            println!("{}", search_row(group.kind, row));
        }
        if group.more {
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
fn search_heading(kind: SearchKind) -> &'static str {
    match kind {
        SearchKind::Message => "Messages",
        SearchKind::File => "Files",
        SearchKind::Page => "Pages",
        SearchKind::Bot => "Bots",
        SearchKind::Group => "Groups",
        SearchKind::Board => "Boards",
        SearchKind::Canvas => "Canvas",
    }
}

/// One search result as `neha search` prints it: where it is, who wrote it,
/// when the record holds it, and the words that matched.
fn search_row(kind: SearchKind, row: &SearchResult) -> String {
    let id = row.id;
    let snippet = row.snippet.as_deref().map(visible_text).unwrap_or_default();
    let at = row.at.map(|at| at.to_string()).unwrap_or("-".to_owned());
    let place = row
        .place
        .map(|place| place.to_string())
        .unwrap_or("-".to_owned());
    let author = match row.author {
        Some(Author::User(id)) => format!("user {id}"),
        Some(Author::Bot(id)) => format!("bot {id}"),
        None => "-".to_owned(),
    };
    let title = row.title.as_deref().map(visible_text).unwrap_or_default();
    let line = match kind {
        SearchKind::Message => format!("  [{at}] {author} in Chat {place}: {snippet}"),
        SearchKind::File => format!("  {title} (File {id})  {author} in Chat {place}  [{at}]"),
        SearchKind::Page => format!("  {title} (Page {id})  {author} in Chat {place}  [{at}]"),
        SearchKind::Bot => format!("  {title} (Bot {id})  Chat {place}  created {at}"),
        SearchKind::Group => format!("  {title} (Group {id})  created {at}"),
        SearchKind::Board => format!("  {title} (Board {id})  created {at}"),
        SearchKind::Canvas => format!("  {title} (Group {place})  {snippet}  [{at}]"),
    };
    if kind == SearchKind::File && !snippet.is_empty() {
        return format!("{line}  {snippet}");
    }

    line
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use neha::time::Timestamp;

    use super::{Author, SearchKind, SearchKindFilter, SearchResult, search_heading, search_row};

    use super::super::{Cli, Top};

    #[test]
    fn search_kind_filter_parses() {
        for (word, kind) in [
            ("message", SearchKindFilter::Message),
            ("file", SearchKindFilter::File),
            ("page", SearchKindFilter::Page),
            ("bot", SearchKindFilter::Bot),
            ("group", SearchKindFilter::Group),
            ("board", SearchKindFilter::Board),
            ("canvas", SearchKindFilter::Canvas),
        ] {
            let command = Cli::try_parse_from(["neha", "search", "budget", "--kind", word])
                .unwrap()
                .command;
            let Top::Search(command) = command else {
                panic!("expected search");
            };
            assert_eq!(command.kind, Some(kind), "--kind {word}");
        }
        let refused = Cli::try_parse_from(["neha", "search", "budget", "--kind", "widget"]);
        assert!(refused.is_err(), "an unknown kind is refused");
    }

    #[test]
    fn a_page_row_names_its_title_place_bot_and_update() {
        assert_eq!(search_heading(SearchKind::Page), "Pages");
        let page = Id::new();
        let chat = Id::new();
        let bot = Id::new();
        let at = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let row = search_row(
            SearchKind::Page,
            &SearchResult {
                id: page,
                place: Some(chat),
                message: None,
                title: Some("Quarterly Review".to_owned()),
                snippet: None,
                author: Some(Author::Bot(bot)),
                acting: None,
                at: Some(at),
                archived: None,
            },
        );
        assert_eq!(
            row,
            format!("  Quarterly Review (Page {page})  bot {bot} in Chat {chat}  [{at}]")
        );
    }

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
