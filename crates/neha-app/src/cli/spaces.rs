//! The multi-Space deployment commands: list, create, use, rename, sign out.

use anyhow::{Result, bail};
use clap::Subcommand;

use crate::client;
use crate::host::{self, HostCredential, HostSpace};

#[derive(Subcommand)]
pub(super) enum SpaceCommand {
    /// List the Spaces this deployment Account belongs to.
    List,
    /// Create a Space and make its owner Membership.
    Create {
        /// The name people read.
        name: String,
        /// The address prefix; leave it out to let the deployment choose.
        #[arg(long)]
        address: Option<String>,
    },
    /// Open a Space and keep its credential for other commands.
    Use {
        /// The address, identifier, or name from `neha space list`.
        space: String,
    },
    /// Rename a Space; its address stays.
    Rename {
        /// The address, identifier, or name from `neha space list`.
        space: String,
        /// The new name.
        name: String,
    },
    /// End the deployment session and forget every saved Space.
    Logout,
}

pub(super) async fn run(command: SpaceCommand) -> Result<()> {
    match command {
        SpaceCommand::List => list().await,
        SpaceCommand::Create { name, address } => create(&name, address.as_deref()).await,
        SpaceCommand::Use { space } => open(&space).await,
        SpaceCommand::Rename { space, name } => rename(&space, &name).await,
        SpaceCommand::Logout => logout().await,
    }
}

async fn list() -> Result<()> {
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    if spaces.is_empty() {
        println!("No Spaces yet. Run `neha space create <name>`.");
        return Ok(());
    }
    let current = client::current_space_id()?;
    println!("{:<40} {:<24} NAME", "SPACE", "ADDRESS");
    for space in spaces {
        let selected = current.as_deref() == Some(space.id.as_str());
        println!(
            "{} {:<12} {:<24} {}",
            if selected { "*" } else { " " },
            space.id,
            space.address,
            space.name
        );
    }
    Ok(())
}

async fn create(name: &str, address: Option<&str>) -> Result<()> {
    let credential = HostCredential::load()?;
    let space = host::create(&credential, name, address).await?;
    println!(
        "Created {} at {}.\nOpen it with `neha space use {}`.",
        space.name, space.address, space.address
    );
    Ok(())
}

async fn open(target: &str) -> Result<()> {
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    let space = pick(&spaces, target)?;
    if space.status != "active" {
        bail!("{} is not active yet; try again in a moment", space.address);
    }
    let space_credential = host::space_credential(&credential, space).await?;
    space_credential.save_space()?;
    println!("Now using {} ({}).", space.name, space.address);
    Ok(())
}

async fn rename(target: &str, name: &str) -> Result<()> {
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    let space = pick(&spaces, target)?;
    host::rename(&credential, &space.id, name).await?;
    println!("Renamed {} to {}.", space.address, name.trim());
    Ok(())
}

async fn logout() -> Result<()> {
    let credential = HostCredential::load()?;
    host::logout(&credential).await?;
    HostCredential::forget()?;
    client::forget_all_spaces()?;
    println!("Signed out of {}.", credential.url);
    Ok(())
}

fn pick<'a>(spaces: &'a [HostSpace], target: &str) -> Result<&'a HostSpace> {
    if let Some(space) = spaces.iter().find(|space| space.id == target) {
        return Ok(space);
    }
    if let Some(space) = spaces.iter().find(|space| space.address == target) {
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
