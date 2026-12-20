//! A Bot's memory command and the rows that report its entries.

use anyhow::{Context as _, Result};
use clap::Subcommand;
use neha::id::Id;
use neha::memory::MemoryKind;
use neha_space::commands::responses::{MemoryEntry, MemoryListResult};

use super::super::visible_text;

#[derive(Subcommand)]
pub(in crate::cli) enum MemoryCommand {
    /// Save one memory entry.
    Add {
        /// The Bot whose memory holds the entry.
        bot: Id,
        /// Its kind: rule or note.
        #[arg(long, value_parser = parse_kind, default_value = "rule")]
        kind: MemoryKind,
        /// The Group it applies in; omitted writes the owner's or this User's Chat.
        #[arg(long)]
        group: Option<Id>,
        /// The Board this entry applies in.
        #[arg(long, conflicts_with = "group")]
        board: Option<Id>,
        /// The entry text.
        text: String,
    },
    /// Change one memory entry.
    Edit {
        /// The Bot whose memory holds the entry.
        bot: Id,
        /// The memory entry identifier.
        entry: Id,
        /// The new text.
        text: String,
    },
    /// Remove one memory entry.
    Remove {
        /// The Bot whose memory holds the entry.
        bot: Id,
        /// The memory entry identifier.
        entry: Id,
    },
}

fn parse_kind(text: &str) -> Result<MemoryKind, String> {
    text.parse()
        .map_err(|error: neha::memory::UnknownMemoryKind| format!("{error}; use rule or note"))
}

/// The line that says how a Bot gets its first memory entry.
const EMPTY_MEMORY: &str = "No memory entries. Ask the Bot in a Chat to remember something.";

/// Formats a memory list: one line per entry, then the room each kind has.
pub(super) fn memory_rows(list: &MemoryListResult) -> Result<Vec<String>> {
    let mut rows: Vec<String> = list.entries.iter().map(memory_row).collect();
    if list.entries.is_empty() {
        rows.push(EMPTY_MEMORY.to_owned());
    }
    rows.extend(memory_usage_rows(list)?);

    Ok(rows)
}

/// Formats one memory entry as a single line.
///
/// An entry the caller does not read prints its metadata and `(metadata only)`
/// in place of the text the Space withheld.
/// Formats one memory entry as a single line.
///
/// An entry the caller does not read prints its metadata and `(metadata only)`
/// in place of the text the Space withheld.
fn memory_row(entry: &MemoryEntry) -> String {
    let content = if entry.readable {
        visible_text(entry.text.as_deref().unwrap_or_default())
    } else {
        "(metadata only)".to_owned()
    };

    format!(
        "{}  {}  {}  author {}  source {} {}  {}  {}",
        entry.memory,
        entry.kind.as_str(),
        entry.scope.as_str(),
        entry.author,
        entry.source_kind.as_str(),
        entry.source,
        char_count(entry.size as u64),
        content,
    )
}

/// Formats the room each kind of memory has.
fn memory_usage_rows(list: &MemoryListResult) -> Result<Vec<String>> {
    let mut rows = Vec::new();
    for kind in MemoryKind::ALL {
        let name = kind.as_str();
        let used = list
            .used
            .get(&kind)
            .with_context(|| format!("the answer has no {name} memory usage"))?;
        let limit = list
            .limits
            .get(&kind)
            .with_context(|| format!("the answer has no {name} memory limit"))?;
        rows.push(format!(
            "{name}: {} used / {} limit",
            char_count(*used as u64),
            char_count(*limit as u64)
        ));
    }

    Ok(rows)
}

/// A character count for a reader: `30 chars`, `4000 chars`, `1 char`.
pub(super) fn char_count(chars: u64) -> String {
    if chars == 1 {
        "1 char".to_owned()
    } else {
        format!("{chars} chars")
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use neha::memory::{MemoryKind, MemoryScope, MemorySourceKind};
    use neha_space::commands::responses::{MemoryEntry, MemoryListResult};

    use super::super::super::{Cli, Top};
    use super::super::BotCommand;
    use super::{MemoryCommand, char_count, memory_rows};

    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn the_bot_memory_commands_parse_their_contract_shapes() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        let entry = Id::new();
        let entry_text = entry.to_string();

        // `neha bot memory <bot>` lists one Bot's memory.
        match parse(&["bot", "memory", bot_text.as_str()]) {
            Top::Bot {
                command:
                    BotCommand::Memory {
                        bot: shown,
                        command,
                    },
            } => {
                assert_eq!(shown, Some(bot));
                assert!(command.is_none(), "the list shape names no subcommand");
            }
            _ => panic!("bot memory did not parse"),
        }

        // `neha bot memory remove <bot> <entry>` removes one entry.
        match parse(&[
            "bot",
            "memory",
            "remove",
            bot_text.as_str(),
            entry_text.as_str(),
        ]) {
            Top::Bot {
                command:
                    BotCommand::Memory {
                        bot: listed,
                        command:
                            Some(MemoryCommand::Remove {
                                bot: shown,
                                entry: removed,
                            }),
                    },
            } => {
                assert_eq!(listed, None, "the nested shape names the Bot after remove");
                assert_eq!(shown, bot);
                assert_eq!(removed, entry);
            }
            _ => panic!("bot memory remove did not parse"),
        }

        // `remove` needs both ids; a missing one is refused by the parser.
        assert!(Cli::try_parse_from(["neha", "bot", "memory", "remove"]).is_err());
        assert!(
            Cli::try_parse_from(["neha", "bot", "memory", "remove", bot_text.as_str()]).is_err()
        );

        let group = Id::new();
        match parse(&[
            "bot",
            "memory",
            "add",
            bot_text.as_str(),
            "--kind",
            "rule",
            "--group",
            group.to_string().as_str(),
            "Keep the launch notes current.",
        ]) {
            Top::Bot {
                command:
                    BotCommand::Memory {
                        command:
                            Some(MemoryCommand::Add {
                                bot: shown,
                                kind: neha::memory::MemoryKind::Rule,
                                group: named,
                                board: None,
                                text,
                            }),
                        ..
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(named, Some(group));
                assert_eq!(text, "Keep the launch notes current.");
            }
            _ => panic!("bot memory add did not parse"),
        }

        match parse(&["bot", "memory", "add", bot_text.as_str(), "Default kind."]) {
            Top::Bot {
                command:
                    BotCommand::Memory {
                        command:
                            Some(MemoryCommand::Add {
                                kind: neha::memory::MemoryKind::Rule,
                                group: None,
                                text,
                                ..
                            }),
                        ..
                    },
            } => assert_eq!(text, "Default kind."),
            _ => panic!("bot memory add did not default its kind"),
        }

        match parse(&[
            "bot",
            "memory",
            "edit",
            bot_text.as_str(),
            entry_text.as_str(),
            "A shorter rule.",
        ]) {
            Top::Bot {
                command:
                    BotCommand::Memory {
                        command:
                            Some(MemoryCommand::Edit {
                                bot: shown,
                                entry: edited,
                                text,
                            }),
                        ..
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(edited, entry);
                assert_eq!(text, "A shorter rule.");
            }
            _ => panic!("bot memory edit did not parse"),
        }
    }

    /// One memory entry with every field a row reads.
    #[allow(clippy::too_many_arguments)]
    fn memory_entry_fixture(
        memory: Id,
        kind: MemoryKind,
        scope: MemoryScope,
        author: Id,
        author_bot: bool,
        source: Id,
        source_kind: MemorySourceKind,
        size: usize,
        readable: bool,
        text: Option<&str>,
    ) -> MemoryEntry {
        MemoryEntry {
            memory,
            kind,
            scope,
            scope_id: None,
            author,
            author_bot,
            source,
            source_kind,
            size,
            readable,
            removable: false,
            text: text.map(str::to_owned),
        }
    }

    /// One memory list with the given entries and room.
    fn list(entries: Vec<MemoryEntry>, used: [(MemoryKind, usize); 2]) -> MemoryListResult {
        MemoryListResult {
            entries,
            used: used.into_iter().collect(),
            limits: [(MemoryKind::Rule, 4000), (MemoryKind::Note, 16000)]
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn memory_rows_print_the_pinned_columns_and_metadata_only() {
        let memory = Id::new();
        let bot = Id::new();
        let user = Id::new();
        let source = Id::new();
        let list = list(
            vec![
                memory_entry_fixture(
                    memory,
                    MemoryKind::Rule,
                    MemoryScope::Owner,
                    user,
                    false,
                    source,
                    MemorySourceKind::Message,
                    30,
                    true,
                    Some("Keep the deploy notes current."),
                ),
                memory_entry_fixture(
                    Id::new(),
                    MemoryKind::Note,
                    MemoryScope::User,
                    bot,
                    true,
                    Id::new(),
                    MemorySourceKind::Run,
                    1536,
                    false,
                    None,
                ),
            ],
            [(MemoryKind::Rule, 30), (MemoryKind::Note, 1536)],
        );

        let rows = memory_rows(&list).unwrap();
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert_eq!(
            rows[0],
            format!(
                "{memory}  rule  owner  author {user}  source message {source}  30 chars  Keep the deploy notes current."
            )
        );
        // The owner sees an entry the owner does not read as metadata only.
        assert!(rows[1].contains("note  user  author "), "{rows:?}");
        assert!(rows[1].ends_with("1536 chars  (metadata only)"), "{rows:?}");
        assert_eq!(rows[2], "rule: 30 chars used / 4000 chars limit");
        assert_eq!(rows[3], "note: 1536 chars used / 16000 chars limit");
    }

    #[test]
    fn a_memory_text_never_breaks_its_line() {
        let list = list(
            vec![memory_entry_fixture(
                Id::new(),
                MemoryKind::Rule,
                MemoryScope::Owner,
                Id::new(),
                false,
                Id::new(),
                MemorySourceKind::Run,
                48,
                true,
                Some("first line\nsecond\tone\rbell\u{7}\u{85} — 注意 📌"),
            )],
            [(MemoryKind::Rule, 48), (MemoryKind::Note, 0)],
        );

        let rows = memory_rows(&list).unwrap();
        assert_eq!(rows.len(), 3, "{rows:?}");
        let row = &rows[0];
        assert_eq!(
            row.lines().count(),
            1,
            "one memory entry is one output line: {row:?}"
        );
        assert!(!row.contains('\n'), "a newline is escaped: {row:?}");
        assert!(!row.contains('\r'), "a carriage return is escaped: {row:?}");
        assert!(!row.contains('\t'), "a tab is escaped: {row:?}");
        assert!(
            row.ends_with(r"first line\nsecond\tone\rbell\u{7}\u{85} — 注意 📌"),
            "{row:?}"
        );
    }

    #[test]
    fn an_empty_memory_says_how_to_write_one() {
        let list = list(Vec::new(), [(MemoryKind::Rule, 0), (MemoryKind::Note, 0)]);

        assert_eq!(
            memory_rows(&list).unwrap(),
            vec![
                "No memory entries. Ask the Bot in a Chat to remember something.".to_owned(),
                "rule: 0 chars used / 4000 chars limit".to_owned(),
                "note: 0 chars used / 16000 chars limit".to_owned(),
            ]
        );
    }

    #[test]
    fn a_memory_size_counts_characters() {
        assert_eq!(char_count(0), "0 chars");
        assert_eq!(char_count(1), "1 char");
        assert_eq!(char_count(20), "20 chars");
        assert_eq!(char_count(1536), "1536 chars");
        assert_eq!(char_count(4000), "4000 chars");
        assert_eq!(char_count(16000), "16000 chars");
    }
}
