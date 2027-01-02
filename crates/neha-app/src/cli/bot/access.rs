//! A Bot's file-access rules and the access commands that apply them.

use std::io::Write;

use anyhow::Result;
use neha_record::state::BotView;
use neha_space_api::responses::BotShowResult;

use super::owns_bot;
use crate::client::Credential;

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
/// fence for folder grants or full access. Only a Computer reporting
/// `sandboxed = true` uses the fenced model.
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
    use neha::id::Id;
    use neha::record::BotAccess;
    use neha_record::state::{BotUsage, BotView};

    use super::{is_native_local, write_access};

    /// One Bot with every field the access lines read.
    fn bot(full_access: bool, grants: Vec<&str>) -> BotView {
        BotView {
            working_dir: None,
            id: Id::new(),
            owner: Id::new(),
            owner_memory_count: None,
            uses_personal_model: None,
            access: BotAccess::OwnerOnly,
            manage_bots: false,
            name: "ada".to_owned(),
            description: None,
            starter_prompts: Vec::new(),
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
            mcp_bot_credentials: Vec::new(),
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
