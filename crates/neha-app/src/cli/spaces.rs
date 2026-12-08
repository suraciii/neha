//! Deployment Space lifecycle and selection commands.

use std::io::{BufRead, IsTerminal as _, Write};

use crate::host::{self, HostCredential, HostSpace};
use anyhow::{Context as _, Result, bail};
use clap::Subcommand;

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
}

pub(super) async fn run(command: SpaceCommand) -> Result<()> {
    match command {
        SpaceCommand::List => list().await,
        SpaceCommand::Create { name, address } => create(&name, address.as_deref()).await,
        SpaceCommand::Use { space } => open(&space).await,
        SpaceCommand::Rename { space, name } => rename(&space, &name).await,
        SpaceCommand::Leave { space, yes } => leave(&space, yes).await,
        SpaceCommand::Delete { space, name } => delete(&space, name.as_deref()).await,
    }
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
            &HostSpace {
                id: saved.id.clone(),
                address: saved.address.clone(),
                name: saved.name.clone(),
                owner_account_id: String::new(),
                status: "active".to_owned(),
                role: saved.role.clone(),
                url: Some(saved.url.clone()),
            },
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
    if space.status != "active" {
        bail!("{} is not active yet; try again in a moment", space.address);
    }
    let selected = host::space_credential(&credential, space).await?;
    if let Some(saved) = credential
        .spaces
        .iter_mut()
        .find(|saved| saved.id == space.id)
    {
        saved.local_user_id = Some(selected.account.id.to_string());
    }
    credential.space_id = Some(space.id.clone());
    credential.save()?;
    println!("Now using {} ({}).", space.name, space.address);
    Ok(())
}

async fn refresh_spaces(credential: &mut HostCredential) -> Result<Vec<HostSpace>> {
    let spaces = host::spaces(credential).await?;
    if spaces.iter().all(|space| space.url.is_some()) {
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
    host::rename(&credential, &space.id, name).await?;
    if let Some(saved) = credential
        .spaces
        .iter_mut()
        .find(|saved| saved.id == space.id)
    {
        saved.name = name.trim().to_owned();
    }
    credential.save()?;
    println!("Renamed {} to {}.", space.address, name.trim());
    Ok(())
}

async fn leave(target: &str, yes: bool) -> Result<()> {
    if !yes && !std::io::stdin().is_terminal() {
        bail!(
            "Space leaving is not confirmed: stdin is not a terminal; pass --yes to leave without a prompt"
        );
    }
    let mut credential = HostCredential::load()?;
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    if space.owner_account_id == credential.account.id {
        bail!(
            "the Space Owner cannot leave {} ({})",
            crate::cli::escape_text(&space.name),
            crate::cli::escape_text(&space.address)
        );
    }
    let impact = host::leave_impact(&credential, &space.id).await.ok();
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
            confirm_space_leave(space, &mut input, &mut output)?;
        }
    }
    let cleanup_pending = host::leave_space(&credential, &space.id).await?;
    credential.spaces.retain(|saved| saved.id != space.id);
    if credential.space_id.as_deref() == Some(space.id.as_str()) {
        credential.space_id = None;
    }
    credential.save()?;
    println!(
        "Left {} ({}).",
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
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
    if name.is_none() && !std::io::stdin().is_terminal() {
        bail!(
            "Space deletion is not confirmed: stdin is not a terminal; pass --name <space-name> to delete without a prompt"
        );
    }
    let mut credential = HostCredential::load()?;
    let spaces = refresh_spaces(&mut credential).await?;
    let space = pick_from(&spaces, target)?;
    if space.owner_account_id != credential.account.id {
        bail!(
            "only the Owner can delete {} ({}); this Account is not its Owner",
            crate::cli::escape_text(&space.name),
            crate::cli::escape_text(&space.address)
        );
    }
    match name {
        Some(name) => confirm_space_name(name, space)?,
        None => {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let stdout = std::io::stdout();
            let mut output = stdout.lock();
            confirm_space_delete(space, &mut input, &mut output)?;
        }
    }
    host::delete_space(&credential, &space.id, &space.name).await?;
    credential.spaces.retain(|saved| saved.id != space.id);
    if credential.space_id.as_deref() == Some(space.id.as_str()) {
        credential.space_id = None;
    }
    credential.save()?;
    println!(
        "Deleted {} ({}).",
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
    );
    println!("Its Space quota was released.");
    println!("Its data will be permanently removed after 7 days.");
    println!(
        "Its address {} is permanently sealed and cannot be reused.",
        crate::cli::escape_text(&space.address)
    );
    Ok(())
}

fn pick_from<'a>(spaces: &'a [HostSpace], target: &str) -> Result<&'a HostSpace> {
    let target = target.trim();
    if let Some(space) = spaces
        .iter()
        .find(|space| space.id == target || space.address == target)
    {
        return Ok(space);
    }
    let named: Vec<_> = spaces.iter().filter(|space| space.name == target).collect();
    match named.as_slice() {
        [space] => return Ok(space),
        [] => {}
        _ => bail!("more than one Space is named {target}; use its address"),
    }
    let names = spaces
        .iter()
        .map(|space| space.address.as_str())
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
    space: &HostSpace,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Leave {} ({})?",
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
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
    if answer != space.name && !answer.eq_ignore_ascii_case("yes") {
        bail!("Space leaving is not confirmed: answer yes or type the exact Space name");
    }
    Ok(())
}

/// Prints what deletion removes and asks for the exact Space name.
fn confirm_space_delete(
    space: &HostSpace,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Delete {} ({})?",
        crate::cli::escape_text(&space.name),
        crate::cli::escape_text(&space.address)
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
    confirm_space_name(answer, space)
}

/// Accepts only the Space's exact name as confirmation.
fn confirm_space_name(name: &str, space: &HostSpace) -> Result<()> {
    if name != space.name {
        bail!(
            "the name {} does not exactly match {}; the Space was not deleted",
            crate::cli::escape_text(name),
            crate::cli::escape_text(&space.name)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{SpaceCommand, confirm_space_delete, confirm_space_leave, confirm_space_name};
    use crate::cli::{Cli, Top};
    use crate::host::HostSpace;

    fn space() -> HostSpace {
        HostSpace {
            id: "space-id".to_owned(),
            address: "work".to_owned(),
            name: "Work".to_owned(),
            owner_account_id: "owner-account".to_owned(),
            status: "active".to_owned(),
            role: None,
            url: None,
        }
    }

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
    }

    #[test]
    fn interactive_space_delete_requires_the_exact_name() {
        let space = space();
        let mut output = Vec::new();
        confirm_space_delete(&space, &mut "Work\r\n".as_bytes(), &mut output).unwrap();
        let prompted = String::from_utf8(output).unwrap();
        assert!(
            prompted.contains("Type the Space name to confirm"),
            "{prompted}"
        );
        assert!(prompted.contains("7 days"), "{prompted}");
        assert!(prompted.contains("address stays sealed"), "{prompted}");
        for answer in ["work\n", " Work \n", "yes\n", ""] {
            assert!(
                confirm_space_delete(&space, &mut answer.as_bytes(), &mut Vec::new()).is_err(),
                "{answer:?} must not confirm deletion"
            );
        }
    }

    #[test]
    fn interactive_space_leave_requires_an_explicit_answer() {
        let space = space();
        for answer in ["Work\n", "yes\n", "YES\r\n"] {
            let mut output = Vec::new();
            confirm_space_leave(&space, &mut answer.as_bytes(), &mut output).unwrap();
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
                confirm_space_leave(&space, &mut answer.as_bytes(), &mut Vec::new()).is_err(),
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
        assert!(confirm_space_name("Work", &space()).is_ok());
        assert!(confirm_space_name("work", &space()).is_err());
    }
}
