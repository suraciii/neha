//! A Bot's file-access rules and the access commands that apply them.

use std::io::Write;

use anyhow::{Result, anyhow, bail};
use neha::surface::{BotUpdate, CommandCall};
use serde_json::Value;

use super::{id_of, owns_bot, text_of};
use crate::client;
use crate::client::Credential;

/// Parses `on|off` for a Bot's full access.
pub(super) fn parse_full_access(value: &str) -> Result<bool> {
    match value {
        "on" | "true" | "yes" => Ok(true),
        "off" | "false" | "no" => Ok(false),
        other => bail!("expects on or off, not {other:?}"),
    }
}

/// Checks one grant path and returns its normalized spelling.
///
/// A grant names one absolute folder: an empty, relative, or `..` path is
/// refused here, where the message can name the path. The Space reads the
/// path with the same rule and folds repeated separators and `.` components
/// away, so two spellings of one folder are one grant.
pub(super) fn normalized_grant(path: &std::path::Path) -> Result<String> {
    let spelled = path.to_string_lossy();
    normalized_grant_with_style(path, path_style(&spelled))
}

fn normalized_grant_with_style(
    path: &std::path::Path,
    style: neha::folder::PathStyle,
) -> Result<String> {
    let spelled = path.to_string_lossy();
    let trimmed = if style == neha::folder::PathStyle::Posix {
        spelled.trim()
    } else {
        spelled.as_ref()
    };
    let refusal = |message: &str| anyhow!("{message}: {trimmed}");
    let normalized =
        neha::folder::normalize_folder_for(trimmed, style).map_err(|error| match error {
            neha::folder::FolderError::Empty => anyhow!("a grant cannot be empty"),
            neha::folder::FolderError::Relative => refusal("a grant must be an absolute path"),
            neha::folder::FolderError::ParentDir => refusal("a grant must not use `..`"),
            neha::folder::FolderError::Nul => refusal("a grant must not contain a NUL"),
            neha::folder::FolderError::Unsupported => {
                refusal("a grant must use a drive-letter absolute path, not a UNC or device path")
            }
            neha::folder::FolderError::InvalidComponent => {
                refusal("a grant component must not end in a space or dot")
            }
            neha::folder::FolderError::DriveRoot => refusal("a grant cannot be a drive root"),
        })?;
    if style.is_drive_root(&normalized) {
        return Err(refusal("a grant cannot be a drive root"));
    }
    Ok(normalized)
}

fn path_style(path: &str) -> neha::folder::PathStyle {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        neha::folder::PathStyle::Windows
    } else {
        neha::folder::PathStyle::Posix
    }
}

/// Checks one grant path and returns it in the form the Space records.
///
/// The folder may be on another machine, so this client checks only the
/// syntax: it cannot see whether the path exists or what it resolves to. The
/// Computer resolves the folder when it opens the write root, and a grant for
/// a folder that is not there fails the action that uses it.
pub(in crate::cli) fn checked_grant(path: &std::path::Path) -> Result<String> {
    normalized_grant(path)
}

/// Returns the folder a revoke names, preferring the path the record shows.
///
/// A grant may name a folder on another machine, so this client compares the
/// argument with the record's paths and never resolves it against this
/// machine's filesystem. The argument is compared as the User spelled it
/// first, without trimming anything: a directory name that ends in a space
/// keeps it, so `logs ` cannot take the grant for `logs`. Only after that does
/// the raw path get normalized at the edge.
pub(in crate::cli) fn revocable_grant(path: &std::path::Path, shown: &[String]) -> Result<String> {
    let spelled = path.to_string_lossy();
    let style = shown
        .iter()
        .find(|grant| path_style(grant) == neha::folder::PathStyle::Windows)
        .map_or_else(
            || path_style(&spelled),
            |_| neha::folder::PathStyle::Windows,
        );
    // The exact spelling, keeping every component. A path that is not a
    // folder form at all falls through to the edge normalization below.
    if let Ok(exact) = neha::folder::normalize_recorded_for(&spelled, style)
        && let Some(recorded) = recorded_grant(shown, &exact, style)
    {
        return Ok(recorded);
    }
    let normalized = normalized_grant_with_style(path, style)?;
    if let Some(recorded) = recorded_grant(shown, &normalized, style) {
        return Ok(recorded);
    }

    Ok(normalized)
}

/// Returns the recorded grant that names one folder, if the Bot has it.
fn recorded_grant(
    shown: &[String],
    folder: &str,
    style: neha::folder::PathStyle,
) -> Option<String> {
    shown
        .iter()
        .find(|grant| {
            neha::folder::normalize_recorded_for(grant, style)
                .is_ok_and(|recorded| neha::folder::paths_equal(&recorded, folder, style))
        })
        .cloned()
}

/// Sends one access change and returns the updated Bot.
pub(super) async fn update_access(credential: &Credential, update: BotUpdate) -> Result<Value> {
    client::command(credential, CommandCall::BotUpdate(update)).await
}

/// Prints one Bot's file access from a `bot show` answer or an access change.
pub(super) fn print_access(credential: &Credential, bot: &Value) -> Result<()> {
    println!("Bot {} ({})", id_of(bot, "id")?, text_of(bot, "name")?);
    if owns_bot(credential, bot) {
        write_access(&mut std::io::stdout().lock(), bot)
    } else {
        // The Space hides the owner's file access from another User, so the
        // CLI says whose business it is rather than printing the mask as fact.
        println!("  file access: the owner's");
        Ok(())
    }
}

/// Writes one Bot's file access: its full-access state, then its grants.
pub(super) fn write_access(out: &mut impl Write, bot: &Value) -> Result<()> {
    let full_access = if bot["full_access"].as_bool().unwrap_or(false) {
        "on"
    } else {
        "off"
    };
    writeln!(out, "  full access: {full_access}")?;
    match bot["grants"].as_array() {
        Some(grants) if !grants.is_empty() => {
            for grant in grants {
                writeln!(out, "  grant {}", grant.as_str().unwrap_or_default())?;
            }
        }
        _ => writeln!(out, "  grants: none")?,
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use serde_json::json;

    use super::super::super::{Cli, Top};
    use super::super::BotCommand;
    use super::{normalized_grant, revocable_grant, write_access};

    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn the_bot_access_commands_parse() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        assert!(matches!(
            parse(&["bot", "access", bot_text.as_str()]),
            Top::Bot {
                command: BotCommand::Access { bot: shown }
            } if shown == bot
        ));
        match parse(&["bot", "grant", bot_text.as_str(), "/data/shared"]) {
            Top::Bot {
                command: BotCommand::Grant { bot: shown, path },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(path, std::path::Path::new("/data/shared"));
            }
            _ => panic!("bot grant did not parse"),
        }
        match parse(&["bot", "revoke", bot_text.as_str(), "/data/shared"]) {
            Top::Bot {
                command: BotCommand::Revoke { bot: shown, path },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(path, std::path::Path::new("/data/shared"));
            }
            _ => panic!("bot revoke did not parse"),
        }
        match parse(&["bot", "full-access", bot_text.as_str(), "off"]) {
            Top::Bot {
                command:
                    BotCommand::FullAccess {
                        bot: shown,
                        full_access,
                        yes,
                    },
            } => {
                assert_eq!(shown, bot);
                assert!(!full_access);
                assert!(!yes);
            }
            _ => panic!("bot full-access did not parse"),
        }

        // The one command that changed everything at once is gone.
        assert!(
            Cli::try_parse_from(["neha", "bot", "update", bot_text.as_str()]).is_err(),
            "`bot update` is removed"
        );
        for line in [
            vec!["bot", "grant", bot_text.as_str()],
            vec!["bot", "revoke", bot_text.as_str()],
            vec!["bot", "full-access", bot_text.as_str()],
            vec!["bot", "full-access", bot_text.as_str(), "maybe"],
        ] {
            let refused = Cli::try_parse_from(std::iter::once("neha").chain(line.iter().copied()));
            assert!(refused.is_err(), "{line:?} must be refused");
        }
    }

    #[test]
    fn a_grant_path_is_folded_before_it_is_stored() {
        assert_eq!(
            normalized_grant(std::path::Path::new("/data//shared/./notes/")).unwrap(),
            "/data/shared/notes"
        );
        assert_eq!(
            normalized_grant(std::path::Path::new("  /data/shared  ")).unwrap(),
            "/data/shared"
        );
        assert_eq!(normalized_grant(std::path::Path::new("/")).unwrap(), "/");

        for bad in [
            "",
            "   ",
            "relative/path",
            "./relative",
            "/data/../etc",
            "/data\u{0}notes",
        ] {
            let error = normalized_grant(std::path::Path::new(bad))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("empty")
                    || error.contains("absolute")
                    || error.contains("`..`")
                    || error.contains("NUL"),
                "{bad:?}: {error}"
            );
        }
    }

    #[test]
    fn a_windows_grant_is_normalized_for_the_remote_machine() {
        assert_eq!(
            normalized_grant(std::path::Path::new("c:/Work//Repo/")).unwrap(),
            r"C:\Work\Repo"
        );
        assert_eq!(
            revocable_grant(
                std::path::Path::new(r"c:\work\repo"),
                &[r"C:\Work\Repo".to_owned()],
            )
            .unwrap(),
            r"C:\Work\Repo"
        );
        for bad in [
            r"\\server\share",
            r"\\.\C:\foo",
            r"C:foo",
            r"C:\foo ",
            r"C:\",
        ] {
            assert!(
                normalized_grant(std::path::Path::new(bad)).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn bot_access_prints_the_full_access_state_and_every_grant() {
        let bot = json!({
            "id": Id::new(),
            "name": "ada",
            "full_access": true,
            "grants": ["/data/shared", "/var/tmp/notes"],
        });
        let mut shown = Vec::new();
        write_access(&mut shown, &bot).unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            "  full access: on\n  grant /data/shared\n  grant /var/tmp/notes\n"
        );

        // A Bot without grants says so instead of printing nothing.
        let bot = json!({"id": Id::new(), "name": "ada", "full_access": false, "grants": []});
        let mut shown = Vec::new();
        write_access(&mut shown, &bot).unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            "  full access: off\n  grants: none\n"
        );
    }
}
