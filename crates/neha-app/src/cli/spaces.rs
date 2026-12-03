//! The multi-Space deployment commands: list, create, use, invite, rename, sign out.

use anyhow::{Context as _, Result, bail};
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
    /// Create a one-time invitation to a Space you own.
    Invite {
        /// The Space address or identifier from `neha space list`.
        space: String,
    },
    /// Accept a Space invitation and print the browser handoff URL.
    Accept {
        /// The invitation link or its token.
        link_or_token: String,
        /// Your display name in this Space; defaults to the deployment Account name.
        #[arg(long)]
        name: Option<String>,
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
        SpaceCommand::Invite { space } => invite(&space).await,
        SpaceCommand::Accept {
            link_or_token,
            name,
        } => accept(&link_or_token, name.as_deref()).await,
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

async fn invite(target: &str) -> Result<()> {
    let credential = HostCredential::load()?;
    let spaces = host::spaces(&credential).await?;
    let space = pick(&spaces, target)?;
    let url = host::create_space_invitation(&credential, &space.id).await?;
    println!("Invitation: {url}");
    println!(
        "The link admits one deployment Account to {} and is shown only once.",
        crate::cli::escape_text(&space.name)
    );
    Ok(())
}

async fn accept(link_or_token: &str, name: Option<&str>) -> Result<()> {
    let name = local_display_name(name)?;
    let credential = HostCredential::load()?;
    let token = invitation_token(link_or_token, &credential.url)?;
    let invitation = host::lookup_space_invitation(&credential.url, &token).await?;
    println!(
        "Space: {} ({})",
        crate::cli::escape_text(&invitation.space_name),
        crate::cli::escape_text(&invitation.space_address)
    );
    println!("Inviter: {}", crate::cli::escape_text(&invitation.inviter));
    println!("Role: {}", crate::cli::escape_text(&invitation.role));
    let _url = host::accept_space_invitation(&credential, &token, name.as_deref())
        .await
        .map_err(|error| match error.downcast_ref::<host::HostRefusal>() {
            Some(refusal) if refusal.is_space_name_taken() => {
                anyhow::anyhow!("this Space already has a Member with that name; retry with --name")
            }
            _ => error,
        })?;
    println!(
        "Accepted. Open {} and choose Open for {} in Your Spaces.",
        credential.url.trim_end_matches('/'),
        crate::cli::escape_text(&invitation.space_name)
    );
    Ok(())
}

/// Validates and trims the optional display name before any request is sent.
fn local_display_name(name: Option<&str>) -> Result<Option<String>> {
    let Some(name) = name.map(str::trim) else {
        return Ok(None);
    };
    if name.is_empty() || name.chars().count() > 64 {
        bail!("a display name is 1 to 64 characters");
    }
    Ok(Some(name.to_owned()))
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

/// Reads the bearer token from a raw token or a Space invitation URL.
fn invitation_token(link_or_token: &str, deployment: &str) -> Result<String> {
    if !link_or_token.contains('#') && !link_or_token.contains("://") {
        let token = link_or_token.trim();
        if token.is_empty() {
            bail!("the invitation token is empty");
        }
        return Ok(token.to_owned());
    }

    let url = reqwest::Url::parse(link_or_token).context("the invitation link is not a URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("the invitation link must start with http:// or https://");
    }
    if url.path() != "/space-invite" || url.query().is_some() || has_userinfo(link_or_token) {
        bail!("the link is not a Space invitation link");
    }
    let expected =
        reqwest::Url::parse(deployment).context("the saved deployment URL is not valid")?;
    if url.origin() != expected.origin() {
        bail!("the invitation belongs to another deployment");
    }
    let token = url
        .fragment()
        .filter(|token| !token.is_empty())
        .context("the invitation link has no token")?;
    Ok(token.to_owned())
}

/// Detects userinfo before URL normalization can discard an empty one.
fn has_userinfo(link: &str) -> bool {
    link.split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .is_some_and(|authority| authority.contains('@'))
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{SpaceCommand, invitation_token};
    use crate::cli::{Cli, Top};

    #[test]
    fn space_invitation_commands_parse() {
        let command = Cli::try_parse_from(["neha", "space", "invite", "work"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Invite { space }
            } if space == "work"
        ));

        let command = Cli::try_parse_from(["neha", "space", "accept", "one-time-token"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Accept { link_or_token, name }
            } if link_or_token == "one-time-token" && name.is_none()
        ));

        let command =
            Cli::try_parse_from(["neha", "space", "accept", "one-time-token", "--name", "Ada"])
                .unwrap()
                .command;
        assert!(matches!(
            command,
            Top::Space {
                command: SpaceCommand::Accept { link_or_token, name }
            } if link_or_token == "one-time-token" && name.as_deref() == Some("Ada")
        ));
    }

    #[test]
    fn a_space_invitation_token_comes_from_a_scoped_link_or_the_token_itself() {
        assert_eq!(
            invitation_token(" raw-token ", "https://neha.example").unwrap(),
            "raw-token"
        );
        assert_eq!(
            invitation_token(
                "https://neha.example/space-invite#one-time-token",
                "https://neha.example"
            )
            .unwrap(),
            "one-time-token"
        );
        for link in [
            "https://neha.example/space-invite",
            "https://neha.example/space-invite#",
            "https://neha.example/space-invite?token=one-time-token#one-time-token",
            "https://user@neha.example/space-invite#one-time-token",
            "https://@neha.example/space-invite#one-time-token",
            "https://neha.example/invite#one-time-token",
            "ftp://neha.example/space-invite#one-time-token",
        ] {
            assert!(
                invitation_token(link, "https://neha.example").is_err(),
                "{link}"
            );
        }
        assert!(
            invitation_token(
                "https://other.example/space-invite#one-time-token",
                "https://neha.example"
            )
            .is_err()
        );
        assert!(invitation_token("  ", "https://neha.example").is_err());
    }
}
