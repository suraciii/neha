//! Deployment Space lifecycle and selection commands.

use std::io::{BufRead, IsTerminal as _, Write};

use crate::host::{self, HostCredential};
use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::surface::CommandCall;
use neha_host::SpaceView;
use neha_space::commands::responses::SpaceInfoResult;

use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum SpaceCommand {
    /// List the Deployment's Spaces and mark the selected one.
    List,
    /// Create a Space and make its owner Membership.
    Create {
        /// The name people read.
        name: String,
        /// The address prefix; leave it out to let the deployment choose.
        #[arg(long)]
        address: Option<String>,
    },
    /// Select a saved Space, or open one from the Deployment directory.
    Use {
        /// The address, identifier, URL, or name from `neha space list`.
        space: String,
    },
    /// Rename a Space; its address stays.
    Rename {
        /// The address, identifier, or name from `neha space list`.
        space: String,
        /// The new name.
        name: String,
    },
    /// Leave a Space you joined; the Space Owner cannot leave.
    Leave {
        /// The address or identifier from `neha space list`.
        space: String,
        /// Leave without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Delete a Space you own; its address stays permanently reserved.
    Delete {
        /// The address or identifier from `neha space list`.
        space: String,
        /// The exact Space name; a terminal prompts when this is omitted.
        #[arg(long)]
        name: Option<String>,
    },
    /// Show the selected Space's name, origin, and Computer support.
    Info {
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn run(command: SpaceCommand) -> Result<()> {
    match command {
        SpaceCommand::List => list().await,
        SpaceCommand::Create { name, address } => create(&name, address.as_deref()).await,
        SpaceCommand::Use { space } => open(&space).await,
        SpaceCommand::Rename { space, name } => rename(&space, &name).await,
        SpaceCommand::Leave { space, yes } => leave(&space, yes).await,
        SpaceCommand::Delete { space, name } => delete(&space, name.as_deref()).await,
        SpaceCommand::Info { json } => info(json).await,
    }
}

/// Shows the selected Space's name, origin, and Computer support.
async fn info(json: bool) -> Result<()> {
    let credential = Credential::load()?;
    let info: SpaceInfoResult = client::command_typed(&credential, CommandCall::SpaceInfo).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    let mut output = std::io::stdout().lock();
    write_space_info(&mut output, &info)
}

/// Writes one Space summary in the CLI's stable human format.
fn write_space_info(output: &mut impl Write, info: &SpaceInfoResult) -> Result<()> {
    let name = info
        .name
        .as_deref()
        .map_or_else(|| "(unnamed Space)".to_owned(), crate::cli::escape_text);
    writeln!(output, "Space: {name}")?;
    writeln!(output, "Origin: {}", crate::cli::escape_text(&info.origin))?;
    writeln!(output, "Computers:")?;
    writeln!(
        output,
        "  Hosted: {}",
        if info.computers.hosted { "yes" } else { "no" }
    )?;
    writeln!(
        output,
        "  Local: {}",
        if info.computers.local { "yes" } else { "no" }
    )?;
    let ssh = &info.computers.ssh;
    write!(
        output,
        "  SSH: {}",
        if ssh.available { "yes" } else { "no" }
    )?;
    let mut notes = Vec::new();
    if ssh.public_hosts_only {
        notes.push("public hosts only".to_owned());
    }
    if let Some(reason) = &ssh.refusal_reason {
        notes.push(crate::cli::escape_text(reason));
    }
    if !notes.is_empty() {
        write!(output, " ({})", notes.join("; "))?;
    }
    writeln!(output)?;
    Ok(())
}

async fn list() -> Result<()> {
    let mut credential = HostCredential::load()?;
    let selected = credential.space_id.clone();
    match refresh_spaces(&mut credential).await {
        Ok(_) => {
            credential.save()?;
            print_spaces(&credential.spaces, selected.as_deref());
        }
        Err(error) if credential.spaces.is_empty() => return Err(error),
        Err(error)
            if error
                .downcast_ref::<host::HostRefusal>()
                .is_some_and(host::HostRefusal::is_unauthorized) =>
        {
            return Err(error).context("the saved deployment session is no longer valid; run `neha login --url <root>` again");
        }
        Err(error) => {
            eprintln!("warning: the deployment's Spaces could not be listed: {error:#}");
            print_spaces(&credential.spaces, selected.as_deref());
        }
    }
    Ok(())
}

fn print_spaces(spaces: &[host::SavedSpace], selected: Option<&str>) {
    if spaces.is_empty() {
        println!("No Spaces yet. Run `neha space create <name>`.");
        return;
    }
    println!("{:<40} {:<24} NAME", "SPACE", "ADDRESS");
    for space in spaces {
        println!(
            "{} {:<40} {:<24} {}",
            if selected == Some(space.id.as_str()) {
                "*"
            } else {
                " "
            },
            space.id,
            space.address,
            crate::cli::escape_text(&space.name)
        );
    }
}

async fn create(name: &str, address: Option<&str>) -> Result<()> {
    let mut credential = HostCredential::load()?;
    let space = host::create(&credential, name, address).await?;
    let _ = refresh_spaces(&mut credential).await?;
    credential.save()?;
    println!(
        "Created {} at {}.\nOpen it with `neha space use {}`.",
        space.name, space.address, space.address
    );
    Ok(())
}

async fn open(target: &str) -> Result<()> {
    let mut credential = HostCredential::load()?;
    if let Some(saved) = credential.space(target).cloned() {
        let selected = host::space_credential(
            &credential,
            saved.id.parse().context("the saved Space id is invalid")?,
            &saved.address,
        )
        .await?;
        if let Some(entry) = credential
            .spaces
            .iter_mut()
            .find(|entry| entry.id == saved.id)
        {
            entry.local_user_id = Some(selected.account.id.to_string());
        }
        credential.select_saved_space(target)?;
        let selected = credential
            .selected_space()
            .context("the selected Space is missing")?;
        println!("Now using {} ({}).", selected.name, selected.address);
        return Ok(());
    }
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    if space.space.status != "active" {
        bail!(
            "{} is not active yet; try again in a moment",
            space.space.address
        );
    }
    let selected =
        host::space_credential(&credential, space.space.id, &space.space.address).await?;
    if let Some(saved) = credential
        .spaces
        .iter_mut()
        .find(|saved| saved.id == space.space.id.to_string())
    {
        saved.local_user_id = Some(selected.account.id.to_string());
    }
    credential.space_id = Some(space.space.id.to_string());
    credential.save()?;
    println!("Now using {} ({}).", space.space.name, space.space.address);
    Ok(())
}

async fn refresh_spaces(credential: &mut HostCredential) -> Result<Vec<SpaceView>> {
    let spaces = host::spaces(credential).await?;
    if spaces.iter().all(|space| !space.url.is_empty()) {
        host::populate_known_spaces(credential, &spaces);
        return Ok(spaces);
    }
    let config = host::config(&credential.url).await?;
    host::populate_spaces(credential, &config, &spaces)?;
    Ok(spaces)
}

async fn rename(target: &str, name: &str) -> Result<()> {
    let mut credential = HostCredential::load()?;
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    host::rename(&credential, &space.space.id.to_string(), name).await?;
    if let Some(saved) = credential
        .spaces
        .iter_mut()
        .find(|saved| saved.id == space.space.id.to_string())
    {
        saved.name = name.trim().to_owned();
    }
    credential.save()?;
    println!("Renamed {} to {}.", space.space.address, name.trim());
    Ok(())
}

async fn leave(target: &str, yes: bool) -> Result<()> {
    require_leave_confirmation(yes, std::io::stdin().is_terminal())?;
    let mut credential = HostCredential::load()?;
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    if space.space.owner_account_id == credential.account.id {
        bail!(
            "the Space Owner cannot leave {} ({})",
            crate::cli::escape_text(&space.space.name),
            crate::cli::escape_text(&space.space.address)
        );
    }
    let impact = host::leave_impact(&credential, &space.space.id.to_string())
        .await
        .ok();
    {
        let stdout = std::io::stdout();
        let mut output = stdout.lock();
        match impact {
            Some(impact) => write_departure_impact(&mut output, &impact)?,
            None => writeln!(
                output,
                "Departure impact is unavailable; the affected resource counts are unknown."
            )?,
        }
        if !yes {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            confirm_space_leave(
                &space.space.name,
                &space.space.address,
                &mut input,
                &mut output,
            )?;
        }
    }
    let cleanup_pending = host::leave_space(&credential, &space.space.id.to_string()).await?;
    credential
        .spaces
        .retain(|saved| saved.id != space.space.id.to_string());
    if credential.space_id.as_deref() == Some(space.space.id.to_string().as_str()) {
        credential.space_id = None;
    }
    credential.save()?;
    println!(
        "Left {} ({}).",
        crate::cli::escape_text(&space.space.name),
        crate::cli::escape_text(&space.space.address)
    );
    println!("Your access and sessions in that Space have ended; your other Spaces are unchanged.");
    if cleanup_pending {
        println!("已离开，后台清理");
        return Ok(());
    }
    println!(
        "Your Bots, Standing Work, Vault entries, personal MCP credentials, and Computers were cleaned up."
    );
    println!("Groups chose in-Group successors.");
    println!("Shared Pages moved to the Space Owner as read-only; private Pages were deleted.");
    println!("Returning requires a new invitation.");
    Ok(())
}

async fn delete(target: &str, name: Option<&str>) -> Result<()> {
    require_delete_confirmation(name, std::io::stdin().is_terminal())?;
    let mut credential = HostCredential::load()?;
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    if space.space.owner_account_id != credential.account.id {
        bail!(
            "only the Owner can delete {} ({}); this Account is not its Owner",
            crate::cli::escape_text(&space.space.name),
            crate::cli::escape_text(&space.space.address)
        );
    }
    match name {
        Some(name) => confirm_space_name(name, &space.space.name)?,
        None => {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let stdout = std::io::stdout();
            let mut output = stdout.lock();
            confirm_space_delete(
                &space.space.name,
                &space.space.address,
                &mut input,
                &mut output,
            )?;
        }
    }
    host::delete_space(&credential, &space.space.id.to_string(), &space.space.name).await?;
    credential
        .spaces
        .retain(|saved| saved.id != space.space.id.to_string());
    if credential.space_id.as_deref() == Some(space.space.id.to_string().as_str()) {
        credential.space_id = None;
    }
    credential.save()?;
    println!(
        "Deleted {} ({}).",
        crate::cli::escape_text(&space.space.name),
        crate::cli::escape_text(&space.space.address)
    );
    println!("Its Space quota was released.");
    println!("Its data will be permanently removed after 7 days.");
    println!(
        "Its address {} is permanently sealed and cannot be reused.",
        crate::cli::escape_text(&space.space.address)
    );
    Ok(())
}

fn pick_from<'a>(spaces: &'a [SpaceView], target: &str) -> Result<&'a SpaceView> {
    let target = target.trim();
    if let Some(space) = spaces
        .iter()
        .find(|space| space.space.id.to_string() == target || space.space.address == target)
    {
        return Ok(space);
    }
    let named: Vec<_> = spaces
        .iter()
        .filter(|space| space.space.name == target)
        .collect();
    match named.as_slice() {
        [space] => return Ok(space),
        [] => {}
        _ => bail!("more than one Space is named {target}; use its address"),
    }
    let names = spaces
        .iter()
        .map(|space| space.space.address.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    bail!("no Space named {target}; choose one of: {names}")
}

/// Prints only aggregate counts; departure previews never carry resource names.
pub(super) fn write_departure_impact(
    output: &mut impl Write,
    impact: &host::DepartureImpact,
) -> Result<()> {
    writeln!(output, "Departure impact:")?;
    write_departure_count(output, impact.owned_bots, "Owned Bot", "Owned Bots")?;
    write_departure_count(
        output,
        impact.shared_bots,
        "Shared Bot other Members use",
        "Shared Bots other Members use",
    )?;
    write_departure_count(
        output,
        impact.affected_other_standing_work,
        "Standing Work item other Members created on those Bots affected",
        "Standing Work items other Members created on those Bots affected",
    )?;
    write_departure_count(
        output,
        impact.shared_pages_to_archive,
        "Shared Page to archive as read-only",
        "Shared Pages to archive as read-only",
    )?;
    write_departure_count(
        output,
        impact.private_pages_deleted,
        "Private Page to delete",
        "Private Pages to delete",
    )?;
    write_departure_count(
        output,
        impact.groups_needing_successor,
        "Group needing an in-Group successor",
        "Groups needing an in-Group successor",
    )
}

fn write_departure_count(
    output: &mut impl Write,
    count: usize,
    singular: &str,
    plural: &str,
) -> Result<()> {
    writeln!(
        output,
        "  {}: {count}",
        if count == 1 { singular } else { plural }
    )?;
    Ok(())
}

/// Prints what leaving removes and accepts only an explicit confirmation.
fn confirm_space_leave(
    name: &str,
    address: &str,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Leave {} ({})?",
        crate::cli::escape_text(name),
        crate::cli::escape_text(address)
    )?;
    writeln!(
        output,
        "Your access and sessions end immediately. Your Bots, Standing Work, Vault entries, personal MCP credentials, and Computers are cleaned up; Groups choose successors."
    )?;
    writeln!(
        output,
        "Shared Pages move to the Space Owner as read-only; private Pages are deleted. Returning requires a new invitation."
    )?;
    write!(output, "Type the Space name or yes to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("Space leaving is not confirmed: no answer was entered");
    }
    let answer = answer.strip_suffix('\n').unwrap_or(&answer);
    let answer = answer.strip_suffix('\r').unwrap_or(answer);
    if answer != name && !answer.eq_ignore_ascii_case("yes") {
        bail!("Space leaving is not confirmed: answer yes or type the exact Space name");
    }
    Ok(())
}

/// Prints what deletion removes and asks for the exact Space name.
fn confirm_space_delete(
    name: &str,
    address: &str,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Delete {} ({})?",
        crate::cli::escape_text(name),
        crate::cli::escape_text(address)
    )?;
    writeln!(
        output,
        "Its quota is released immediately, its data is permanently removed after 7 days, and its address stays sealed."
    )?;
    write!(output, "Type the Space name to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        bail!("Space deletion is not confirmed: no Space name was entered");
    }
    let answer = answer.strip_suffix('\n').unwrap_or(&answer);
    let answer = answer.strip_suffix('\r').unwrap_or(answer);
    confirm_space_name(answer, name)
}

/// Refuses a non-interactive `space leave` that omitted `--yes`.
fn require_leave_confirmation(yes: bool, interactive: bool) -> Result<()> {
    if !yes && !interactive {
        bail!(
            "Space leaving is not confirmed: stdin is not a terminal; pass --yes to leave without a prompt"
        );
    }
    Ok(())
}

/// Refuses a non-interactive `space delete` that omitted `--name`.
fn require_delete_confirmation(name: Option<&str>, interactive: bool) -> Result<()> {
    if name.is_none() && !interactive {
        bail!(
            "Space deletion is not confirmed: stdin is not a terminal; pass --name <space-name> to delete without a prompt"
        );
    }
    Ok(())
}

/// Accepts only the Space's exact name as confirmation.
fn confirm_space_name(name: &str, space_name: &str) -> Result<()> {
    if name != space_name {
        bail!(
            "the name {} does not exactly match {}; the Space was not deleted",
            crate::cli::escape_text(name),
            crate::cli::escape_text(space_name)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{
        SpaceCommand, confirm_space_delete, confirm_space_leave, confirm_space_name,
        write_space_info,
    };
    use crate::cli::{Cli, Top};
    use neha_space::commands::responses::{SpaceInfoComputers, SpaceInfoResult, SpaceInfoSsh};

    /// The name and address the confirmations read.
    const NAME: &str = "Work";
    const ADDRESS: &str = "work";

    #[test]
    fn space_lifecycle_commands_parse_without_the_retired_aliases() {
        let command = Cli::try_parse_from(["neha", "space", "delete", "work", "--name", "Work"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Delete { space, name }
            } if space == "work" && name.as_deref() == Some("Work")
        ));
        for retired in [
            "invite", "members", "member", "accept", "register", "logout",
        ] {
            assert!(
                Cli::try_parse_from(["neha", "space", retired]).is_err(),
                "{retired} is retired"
            );
        }
        let command = Cli::try_parse_from(["neha", "space", "info", "--json"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Info { json: true }
            }
        ));
        let command = Cli::try_parse_from(["neha", "space", "info"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Info { json: false }
            }
        ));
    }

    fn info(
        name: Option<&str>,
        hosted: bool,
        available: bool,
        public_hosts_only: bool,
        refusal_reason: Option<&str>,
    ) -> SpaceInfoResult {
        SpaceInfoResult {
            name: name.map(str::to_owned),
            origin: "https://work.example.com".to_owned(),
            computers: SpaceInfoComputers {
                hosted,
                local: true,
                ssh: SpaceInfoSsh {
                    available,
                    public_hosts_only,
                    refusal_reason: refusal_reason.map(str::to_owned),
                },
            },
            deployment_mode: None,
            solo_local: false,
        }
    }

    #[test]
    fn space_info_prints_the_supported_computer_kinds() {
        let render = |info: &SpaceInfoResult| {
            let mut output = Vec::new();
            write_space_info(&mut output, info).unwrap();
            String::from_utf8(output).unwrap()
        };
        assert_eq!(
            render(&info(Some("Work"), true, true, false, None)),
            concat!(
                "Space: Work\n",
                "Origin: https://work.example.com\n",
                "Computers:\n",
                "  Hosted: yes\n",
                "  Local: yes\n",
                "  SSH: yes\n",
            )
        );
        assert_eq!(
            render(&info(None, false, true, true, None)),
            concat!(
                "Space: (unnamed Space)\n",
                "Origin: https://work.example.com\n",
                "Computers:\n",
                "  Hosted: no\n",
                "  Local: yes\n",
                "  SSH: yes (public hosts only)\n",
            )
        );
        // A refusal explains itself even when the deployment also limits hosts.
        assert_eq!(
            render(&info(
                Some("Work"),
                true,
                false,
                true,
                Some("this deployment routes tenant egress through an HTTP proxy")
            ))
            .lines()
            .last(),
            Some(
                "  SSH: no (public hosts only; this deployment routes tenant egress through an HTTP proxy)"
            )
        );
    }

    #[test]
    fn interactive_space_delete_requires_the_exact_name() {
        let mut output = Vec::new();
        confirm_space_delete(NAME, ADDRESS, &mut "Work\r\n".as_bytes(), &mut output).unwrap();
        let prompted = String::from_utf8(output).unwrap();
        assert!(
            prompted.contains("Type the Space name to confirm"),
            "{prompted}"
        );
        assert!(prompted.contains("7 days"), "{prompted}");
        assert!(prompted.contains("address stays sealed"), "{prompted}");
        for answer in ["work\n", " Work \n", "yes\n", ""] {
            assert!(
                confirm_space_delete(NAME, ADDRESS, &mut answer.as_bytes(), &mut Vec::new())
                    .is_err(),
                "{answer:?} must not confirm deletion"
            );
        }
    }

    #[test]
    fn interactive_space_leave_requires_an_explicit_answer() {
        for answer in ["Work\n", "yes\n", "YES\r\n"] {
            let mut output = Vec::new();
            confirm_space_leave(NAME, ADDRESS, &mut answer.as_bytes(), &mut output).unwrap();
            let prompted = String::from_utf8(output).unwrap();
            assert!(
                prompted.contains("Type the Space name or yes to confirm"),
                "{prompted}"
            );
            assert!(prompted.contains("Shared Pages"), "{prompted}");
            assert!(prompted.contains("new invitation"), "{prompted}");
        }
        for answer in ["work\n", " Work \n", "no\n", "\n", ""] {
            assert!(
                confirm_space_leave(NAME, ADDRESS, &mut answer.as_bytes(), &mut Vec::new())
                    .is_err(),
                "{answer:?} must not confirm leaving"
            );
        }
    }

    #[test]
    fn departure_impact_output_covers_every_count() {
        let impact = crate::host::DepartureImpact {
            owned_bots: 1,
            shared_bots: 2,
            affected_other_standing_work: 0,
            shared_pages_to_archive: 1,
            private_pages_deleted: 3,
            groups_needing_successor: 1,
        };
        let mut output = Vec::new();
        super::write_departure_impact(&mut output, &impact).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            concat!(
                "Departure impact:\n",
                "  Owned Bot: 1\n",
                "  Shared Bots other Members use: 2\n",
                "  Standing Work items other Members created on those Bots affected: 0\n",
                "  Shared Page to archive as read-only: 1\n",
                "  Private Pages to delete: 3\n",
                "  Group needing an in-Group successor: 1\n",
            )
        );
    }

    #[test]
    fn exact_space_name_is_the_deletion_confirmation() {
        assert!(confirm_space_name("Work", NAME).is_ok());
        for wrong in ["work", " Work", "Work "] {
            let error = confirm_space_name(wrong, NAME).unwrap_err().to_string();
            assert!(
                error.contains("does not exactly match Work"),
                "{wrong:?}: {error}"
            );
            assert!(
                error.contains("the Space was not deleted"),
                "{wrong:?}: {error}"
            );
        }
    }

    #[test]
    fn non_terminal_space_delete_and_leave_require_explicit_flags() {
        let delete_err = super::require_delete_confirmation(None, false)
            .unwrap_err()
            .to_string();
        assert!(
            delete_err.contains("stdin is not a terminal"),
            "{delete_err}"
        );
        assert!(delete_err.contains("--name <space-name>"), "{delete_err}");
        super::require_delete_confirmation(Some("Work"), false).unwrap();
        super::require_delete_confirmation(None, true).unwrap();

        let leave_err = super::require_leave_confirmation(false, false)
            .unwrap_err()
            .to_string();
        assert!(leave_err.contains("stdin is not a terminal"), "{leave_err}");
        assert!(leave_err.contains("--yes"), "{leave_err}");
        super::require_leave_confirmation(true, false).unwrap();
        super::require_leave_confirmation(false, true).unwrap();
    }
}
