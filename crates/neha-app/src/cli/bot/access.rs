//! A Bot's file-access rules and the access commands that apply them.

use std::io::Write;

use anyhow::{Result, anyhow, bail};
use neha::surface::{BotUpdate, CommandCall};
use neha_record::state::BotView;
use neha_space::commands::responses::{BotShowResult, BotUpdateResult};

use super::owns_bot;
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

/// Checks one grant path and returns the spelling the Space should normalize.
///
/// A grant names one absolute folder: an empty, relative, or `..` path is
/// refused here, where the message can name the path. The Space reads the
/// path with the same rule and folds repeated separators and `.` components
/// away, so two spellings of one folder are one grant.
pub(super) fn checked_grant_spelling(path: &std::path::Path) -> Result<String> {
    let spelled = path.to_string_lossy();
    checked_grant_spelling_with_style(path, neha::folder::path_style_for_input(&spelled))
}

fn checked_grant_spelling_with_style(
    path: &std::path::Path,
    style: neha::folder::PathStyle,
) -> Result<String> {
    let spelled = path.to_string_lossy();
    let trimmed = if style == neha::folder::PathStyle::Posix {
        spelled.trim()
    } else {
        spelled.as_ref()
    };
    let refusal = |message: String| anyhow!("{message}: {trimmed}");
    neha::folder::normalize_folder_for(trimmed, style).map_err(|error| {
        if error == neha::folder::FolderError::Empty {
            anyhow!("a grant {}", error.reason())
        } else {
            refusal(format!("a grant {}", error.reason()))
        }
    })?;
    Ok(trimmed.to_owned())
}

/// Checks one grant path and returns it in the form the Space records.
///
/// The folder may be on another machine, so this client checks only the
/// syntax: it cannot see whether the path exists or what it resolves to. The
/// Computer resolves the folder when it opens the write root, and a grant for
/// a folder that is not there fails the action that uses it.
pub(in crate::cli) fn checked_grant(path: &std::path::Path) -> Result<String> {
    checked_grant_spelling(path)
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
        .find(|grant| neha::folder::path_style_for_input(grant) == neha::folder::PathStyle::Windows)
        .map_or_else(
            || neha::folder::path_style_for_input(&spelled),
            |_| neha::folder::PathStyle::Windows,
        );
    // The exact spelling, keeping every component. A path that is not a
    // folder form at all falls through to the edge normalization below.
    if let Ok(exact) = neha::folder::normalize_recorded_for(&spelled, style)
        && let Some(recorded) = recorded_grant(shown, &exact, style)
    {
        return Ok(recorded);
    }
    let normalized = checked_grant_spelling_with_style(path, style)?;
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

/// Sends one access change and reads the Bot and its Home Computer back.
///
/// The update answer names only the Bot, so the Home Computer is read through
/// the same `bot_show` answer `bot access` prints from; that answer is what
/// says whether the Bot's file access is a native Local Computer's.
pub(super) async fn update_access(
    credential: &Credential,
    update: BotUpdate,
) -> Result<BotShowResult> {
    let bot = update.bot;
    let _: BotUpdateResult =
        client::command_typed(credential, CommandCall::BotUpdate(update)).await?;
    let shown: BotShowResult =
        client::command_typed(credential, CommandCall::BotShow { bot }).await?;
    Ok(shown)
}

/// Prints one Bot's file access from a `bot show` answer or an access change.
pub(super) fn print_access(
    credential: &Credential,
    bot: &BotView,
    native_local: bool,
) -> Result<()> {
    println!("Bot {} ({})", bot.id, bot.name);
    if owns_bot(credential, bot) {
        write_access(&mut std::io::stdout().lock(), bot, native_local)
    } else {
        // The Space hides the owner's file access from another User, so the
        // CLI says whose business it is rather than printing the mask as fact.
        println!("  file access: the owner's");
        Ok(())
    }
}

/// Prints one Bot's file access from a `bot show` answer.
pub(super) fn print_shown_access(credential: &Credential, shown: &BotShowResult) -> Result<()> {
    print_access(
        credential,
        &shown.bot.bot,
        is_native_local(&shown.computer.kind, shown.computer.sandboxed),
    )
}

/// Returns whether a Computer is a current native Local Computer.
///
/// A native Local Computer runs Bots as the machine user and has no Workspace
/// fence for folder grants or full access. Only a pre-v19 daemon that reports
/// `sandboxed = true` keeps the older fenced model.
pub(super) fn is_native_local(kind: &str, sandboxed: Option<bool>) -> bool {
    kind == "local" && sandboxed != Some(true)
}

/// Writes one Bot's file access: its full-access state, then its grants.
pub(super) fn write_access(out: &mut impl Write, bot: &BotView, native_local: bool) -> Result<()> {
    // A Bot that may use a granted Computer prints one block per Computer:
    // the same folder may be writable on one machine and invisible on another.
    if !bot.granted_computers.is_empty() {
        if native_local {
            writeln!(out, "  home computer: {} (native)", bot.computer)?;
            writeln!(
                out,
                "  file access: native to the Local Computer's machine user"
            )?;
        } else {
            writeln!(out, "  home computer: {}", bot.computer)?;
            write_one_computer(out, bot.full_access, &bot.grants, &bot.read_grants)?;
        }
        for computer in &bot.granted_computers {
            let access = bot.computer_access.get(computer);
            writeln!(out, "  granted computer: {computer}")?;
            write_one_computer(
                out,
                access.is_some_and(|access| access.full_access),
                access.map_or(&[] as &[String], |access| access.grants.as_slice()),
                access.map_or(&[] as &[String], |access| access.read_grants.as_slice()),
            )?;
        }
        return Ok(());
    }
    if native_local {
        writeln!(
            out,
            "  file access: native to the Local Computer's machine user"
        )?;
        return Ok(());
    }
    let full_access = if bot.full_access { "on" } else { "off" };
    writeln!(out, "  full access: {full_access}")?;
    if bot.grants.is_empty() {
        writeln!(out, "  grants: none")?;
    } else {
        for grant in &bot.grants {
            writeln!(out, "  grant {grant}")?;
        }
    }
    // A read-only grant is its own line; without one the output stays exactly
    // what a client written before read-only grants prints.
    for grant in &bot.read_grants {
        writeln!(out, "  read-only grant {grant}")?;
    }

    Ok(())
}

/// Writes one Computer's access lines.
fn write_one_computer(
    out: &mut impl Write,
    full_access: bool,
    grants: &[String],
    read_grants: &[String],
) -> Result<()> {
    let full_access = if full_access { "on" } else { "off" };
    writeln!(out, "    full access: {full_access}")?;
    if grants.is_empty() {
        writeln!(out, "    grants: none")?;
    } else {
        for grant in grants {
            writeln!(out, "    grant {grant}")?;
        }
    }
    for grant in read_grants {
        writeln!(out, "    read-only grant {grant}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use neha::record::BotAccess;
    use neha_record::state::{BotUsage, BotView};

    use super::super::super::{Cli, Top};
    use super::super::BotCommand;
    use super::{checked_grant_spelling, is_native_local, revocable_grant, write_access};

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
            } if shown == bot_text
        ));
        match parse(&["bot", "grant", bot_text.as_str(), "/data/shared"]) {
            Top::Bot {
                command:
                    BotCommand::Grant {
                        bot: shown,
                        path,
                        read_only,
                        ..
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(path, std::path::Path::new("/data/shared"));
                assert!(!read_only);
            }
            _ => panic!("bot grant did not parse"),
        }
        match parse(&["bot", "revoke", bot_text.as_str(), "/data/shared"]) {
            Top::Bot {
                command:
                    BotCommand::Revoke {
                        bot: shown,
                        path,
                        read_only,
                        ..
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(path, std::path::Path::new("/data/shared"));
                assert!(!read_only);
            }
            _ => panic!("bot revoke did not parse"),
        }
        match parse(&[
            "bot",
            "grant",
            bot_text.as_str(),
            "/data/read",
            "--read-only",
        ]) {
            Top::Bot {
                command:
                    BotCommand::Grant {
                        bot: shown,
                        path,
                        read_only,
                        ..
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(path, std::path::Path::new("/data/read"));
                assert!(read_only);
            }
            _ => panic!("bot grant --read-only did not parse"),
        }
        match parse(&[
            "bot",
            "revoke",
            bot_text.as_str(),
            "/data/read",
            "--read-only",
        ]) {
            Top::Bot {
                command:
                    BotCommand::Revoke {
                        bot: shown,
                        path,
                        read_only,
                        ..
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(path, std::path::Path::new("/data/read"));
                assert!(read_only);
            }
            _ => panic!("bot revoke --read-only did not parse"),
        }
        match parse(&["bot", "full-access", bot_text.as_str(), "off"]) {
            Top::Bot {
                command:
                    BotCommand::FullAccess {
                        bot: shown,
                        full_access,
                        yes,
                        ..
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
    fn an_access_command_may_name_a_computer() {
        let bot = Id::new();
        let computer = Id::new();
        let bot_text = bot.to_string();
        let computer_text = computer.to_string();
        match parse(&[
            "bot",
            "grant",
            bot_text.as_str(),
            "/data/shared",
            "--computer",
            computer_text.as_str(),
        ]) {
            Top::Bot {
                command:
                    BotCommand::Grant {
                        bot: shown,
                        path,
                        read_only: _,
                        computer: Some(named),
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(path, std::path::Path::new("/data/shared"));
                assert_eq!(named, computer);
            }
            _ => panic!("bot grant --computer did not parse"),
        }
        assert!(matches!(
            parse(&[
                "bot",
                "full-access",
                bot_text.as_str(),
                "off",
                "--computer",
                computer_text.as_str(),
            ]),
            Top::Bot {
                command: BotCommand::FullAccess {
                    computer: Some(named),
                    full_access: false,
                    ..
                },
            } if named == computer
        ));
    }

    #[test]
    fn a_grant_path_is_checked_without_being_normalized_in_the_cli() {
        assert_eq!(
            checked_grant_spelling(std::path::Path::new("/data//shared/./notes/")).unwrap(),
            "/data//shared/./notes/"
        );
        assert_eq!(
            checked_grant_spelling(std::path::Path::new("  /data/shared  ")).unwrap(),
            "/data/shared"
        );
        assert_eq!(
            checked_grant_spelling(std::path::Path::new("/")).unwrap(),
            "/"
        );

        for bad in [
            "",
            "   ",
            "relative/path",
            "./relative",
            "/data/../etc",
            "/data\u{0}notes",
        ] {
            let error = checked_grant_spelling(std::path::Path::new(bad))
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
    fn a_windows_grant_keeps_the_spelling_the_space_normalizes() {
        assert_eq!(
            checked_grant_spelling(std::path::Path::new("c:/Work//Repo/")).unwrap(),
            "c:/Work//Repo/"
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
                checked_grant_spelling(std::path::Path::new(bad)).is_err(),
                "{bad:?}"
            );
        }
    }

    /// One Bot with every field the access lines read.
    fn bot(full_access: bool, grants: Vec<&str>) -> BotView {
        BotView {
            workspace_dir: None,
            id: Id::new(),
            owner: Id::new(),
            owner_memory_count: None,
            uses_personal_model: None,
            access: BotAccess::OwnerOnly,
            manage_bots: false,
            name: "ada".to_owned(),
            description: None,
            instructions: None,
            computer: Id::new(),
            chat: Id::new(),
            created: neha::time::Timestamp::UNIX_EPOCH,
            full_access,
            grants: grants.into_iter().map(str::to_owned).collect(),
            read_grants: Vec::new(),
            thinking: None,
            model: None,
            model_name: None,
            skills: Vec::new(),
            mcps: Vec::new(),
            picture: None,
            response_mode: Default::default(),
            usage: BotUsage::default(),
            computer_access: Default::default(),
            granted_computers: Vec::new(),
        }
    }

    #[test]
    fn bot_access_prints_the_full_access_state_and_every_grant() {
        let mut shown = Vec::new();
        write_access(
            &mut shown,
            &bot(true, vec!["/data/shared", "/var/tmp/notes"]),
            false,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            "  full access: on\n  grant /data/shared\n  grant /var/tmp/notes\n"
        );

        // A Bot without grants says so instead of printing nothing.
        let mut shown = Vec::new();
        write_access(&mut shown, &bot(false, Vec::new()), false).unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            "  full access: off\n  grants: none\n"
        );
    }

    #[test]
    fn a_native_local_bot_does_not_print_a_folder_fence() {
        let mut shown = Vec::new();
        write_access(&mut shown, &bot(false, Vec::new()), true).unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            "  file access: native to the Local Computer's machine user\n"
        );

        let mut shown = Vec::new();
        write_access(&mut shown, &bot(false, vec!["/data/shared"]), true).unwrap();
        let text = String::from_utf8(shown).unwrap();
        assert!(!text.contains("full access:"), "{text}");
        assert!(!text.contains("grants:"), "{text}");

        // A pre-v19 daemon that still fences its Local Computer keeps the
        // legacy folder-grant lines.
        assert!(is_native_local("local", None));
        assert!(is_native_local("local", Some(false)));
        assert!(!is_native_local("local", Some(true)));
        assert!(!is_native_local("hosted", None));
        assert!(!is_native_local("ssh", None));
    }

    #[test]
    fn a_native_local_home_keeps_its_file_access_line_beside_granted_computers() {
        let mut view = bot(false, Vec::new());
        let granted = Id::new();
        view.granted_computers = vec![granted];
        view.computer_access.insert(
            granted,
            neha_record::state::ComputerAccess {
                full_access: true,
                grants: vec!["/srv/repo".to_owned()],
                read_grants: Vec::new(),
            },
        );

        let mut shown = Vec::new();
        write_access(&mut shown, &view, true).unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            format!(
                "  home computer: {} (native)\n  file access: native to the Local Computer's machine user\n  granted computer: {granted}\n    full access: on\n    grant /srv/repo\n",
                view.computer
            )
        );

        // A fenced Hosted or old Local Home Computer keeps its legacy home
        // block beside the granted Computer's own block.
        let mut shown = Vec::new();
        write_access(&mut shown, &view, false).unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            format!(
                "  home computer: {}\n    full access: off\n    grants: none\n  granted computer: {granted}\n    full access: on\n    grant /srv/repo\n",
                view.computer
            )
        );
    }
}
