//! A Bot's memory command and the rows that report its entries.

use anyhow::{Context as _, Result};
use clap::Subcommand;
use neha::id::Id;
use neha::memory::MemoryKind;
use serde_json::Value;

use super::super::visible_text;
use super::{id_of, text_of};

#[derive(Subcommand)]
pub(in crate::cli) enum MemoryCommand {
    /// Remove one memory entry.
    Remove {
        /// The Bot whose memory holds the entry.
        bot: Id,
        /// The memory entry identifier.
        entry: Id,
    },
}

/// The line that says how a Bot gets its first memory entry.
const EMPTY_MEMORY: &str = "No memory entries. Ask the Bot in a Chat to remember something.";

/// Formats a memory list: one line per entry, then the room each kind has.
pub(super) fn memory_rows(list: &Value) -> Result<Vec<String>> {
    let entries = list["entries"]
        .as_array()
        .context("no memory entries in the answer")?;
    let mut rows: Vec<String> = entries.iter().map(memory_row).collect::<Result<_>>()?;
    if entries.is_empty() {
        rows.push(EMPTY_MEMORY.to_owned());
    }
    rows.extend(memory_usage_rows(list)?);

    Ok(rows)
}

/// Formats one memory entry as a single line.
///
/// An entry the caller does not read prints its metadata and `(metadata only)`
/// in place of the text the Space withheld.
fn memory_row(entry: &Value) -> Result<String> {
    let content = if entry["readable"].as_bool().unwrap_or(false) {
        visible_text(text_of(entry, "text")?)
    } else {
        "(metadata only)".to_owned()
    };

    Ok(format!(
        "{}  {}  {}  author {}  source {} {}  {}  {}",
        id_of(entry, "memory")?,
        text_of(entry, "kind")?,
        text_of(entry, "scope")?,
        text_of(entry, "author")?,
        text_of(entry, "source_kind")?,
        text_of(entry, "source")?,
        byte_size(size_of(entry, "size")?),
        content,
    ))
}

/// The room each memory kind has: its used size and its limit.
fn memory_usage_rows(list: &Value) -> Result<Vec<String>> {
    let used = list["used"]
        .as_object()
        .context("the answer has no memory usage")?;
    let limits = list["limits"]
        .as_object()
        .context("the answer has no memory limits")?;
    let mut rows = Vec::new();
    for kind in MemoryKind::ALL {
        let name = kind.as_str();
        let used = used
            .get(name)
            .and_then(Value::as_u64)
            .with_context(|| format!("the answer has no {name} memory usage"))?;
        let limit = limits
            .get(name)
            .and_then(Value::as_u64)
            .with_context(|| format!("the answer has no {name} memory limit"))?;
        rows.push(format!(
            "{name}: {} used / {} limit",
            byte_size(used),
            byte_size(limit)
        ));
    }

    Ok(rows)
}

/// Returns the number in one of a list's fields.
fn size_of(value: &Value, field: &str) -> Result<u64> {
    value[field]
        .as_u64()
        .with_context(|| format!("the answer has no numeric {field}"))
}

/// A byte count for a reader: `62 B`, `1.5 KiB`, `4.0 KiB`, `16 KiB`.
pub(super) fn byte_size(bytes: u64) -> String {
    const UNITS: [&str; 3] = ["KiB", "MiB", "GiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use serde_json::json;

    use super::super::super::{Cli, Top};
    use super::super::BotCommand;
    use super::{MemoryCommand, byte_size, memory_rows};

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
    }

    #[test]
    fn memory_rows_print_the_pinned_columns_and_metadata_only() {
        let memory = Id::new();
        let bot = Id::new();
        let user = Id::new();
        let source = Id::new();
        let list = json!({
            "entries": [
                {
                    "memory": memory,
                    "kind": "rule",
                    "scope": "owner",
                    "author": user,
                    "author_bot": false,
                    "source": source,
                    "source_kind": "message",
                    "size": 30,
                    "readable": true,
                    "text": "Keep the deploy notes current.",
                },
                {
                    "memory": Id::new(),
                    "kind": "note",
                    "scope": "user",
                    "author": bot,
                    "author_bot": true,
                    "source": Id::new(),
                    "source_kind": "run",
                    "size": 1536,
                    "readable": false,
                },
            ],
            "used": {"rule": 30, "note": 1536},
            "limits": {"rule": 4096, "note": 16384},
        });

        let rows = memory_rows(&list).unwrap();
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert_eq!(
            rows[0],
            format!(
                "{memory}  rule  owner  author {user}  source message {source}  30 B  Keep the deploy notes current."
            )
        );
        // The owner sees an entry the owner does not read as metadata only.
        assert!(rows[1].contains("note  user  author "), "{rows:?}");
        assert!(rows[1].ends_with("1.5 KiB  (metadata only)"), "{rows:?}");
        assert_eq!(rows[2], "rule: 30 B used / 4.0 KiB limit");
        assert_eq!(rows[3], "note: 1.5 KiB used / 16 KiB limit");
    }

    #[test]
    fn a_memory_text_never_breaks_its_line() {
        let list = json!({
            "entries": [{
                "memory": Id::new(),
                "kind": "rule",
                "scope": "owner",
                "author": Id::new(),
                "author_bot": false,
                "source": Id::new(),
                "source_kind": "run",
                "size": 48,
                "readable": true,
                "text": "first line\nsecond\tone\rbell\u{7}\u{85} — 注意 📌",
            }],
            "used": {"rule": 48, "note": 0},
            "limits": {"rule": 4096, "note": 16384},
        });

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
        let list = json!({
            "entries": [],
            "used": {"rule": 0, "note": 0},
            "limits": {"rule": 4096, "note": 16384},
        });

        assert_eq!(
            memory_rows(&list).unwrap(),
            vec![
                "No memory entries. Ask the Bot in a Chat to remember something.".to_owned(),
                "rule: 0 B used / 4.0 KiB limit".to_owned(),
                "note: 0 B used / 16 KiB limit".to_owned(),
            ]
        );
    }

    #[test]
    fn a_memory_size_is_human_readable() {
        assert_eq!(byte_size(0), "0 B");
        assert_eq!(byte_size(20), "20 B");
        assert_eq!(byte_size(1536), "1.5 KiB");
        assert_eq!(byte_size(4096), "4.0 KiB");
        assert_eq!(byte_size(16384), "16 KiB");
        assert_eq!(byte_size(32 * 1024 * 1024), "32 MiB");
    }
}
