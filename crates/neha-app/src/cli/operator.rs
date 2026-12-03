//! Deployment Operators manage Accounts, Spaces, and Account invitations.

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::time::Timestamp;

use crate::cli::escape_text;
use crate::host::{self, HostCredential, HostInvitation};

#[derive(Subcommand)]
pub(super) enum OperatorCommand {
    /// List every deployment Account.
    Accounts,
    /// Disable or restore a deployment Account.
    Account {
        #[command(subcommand)]
        command: AccountCommand,
    },
    /// List every deployment Space.
    Spaces,
    /// Disable or restore a deployment Space.
    Space {
        #[command(subcommand)]
        command: SpaceCommand,
    },
    /// Create a one-time link that grants an Account its Space quota.
    Invite {
        /// How many Spaces the invitation grants.
        #[arg(long, default_value_t = 3)]
        quota: u32,
    },
    /// List Account invitations and whether they are pending, used, or expired.
    Invitations,
    /// Revoke an unused Account invitation.
    Revoke {
        /// The full invitation identifier from `neha operator invitations`.
        id: String,
    },
    /// Apply an invitation to the signed-in deployment Account.
    Accept {
        /// The invitation link or its token.
        link_or_token: String,
    },
}

#[derive(Subcommand)]
pub(super) enum AccountCommand {
    /// Disable an Account and revoke its deployment Sessions.
    Disable {
        /// The Account identifier or email.
        account: String,
    },
    /// Restore a disabled Account.
    Resume {
        /// The Account identifier or email.
        account: String,
    },
}

#[derive(Subcommand)]
pub(super) enum SpaceCommand {
    /// Disable a Space and stop serving it.
    Disable {
        /// The Space identifier or address.
        space: String,
    },
    /// Restore a disabled Space.
    Resume {
        /// The Space identifier or address.
        space: String,
    },
}

pub(super) async fn run(command: OperatorCommand) -> Result<()> {
    match command {
        OperatorCommand::Accounts => accounts().await,
        OperatorCommand::Account { command } => account(command).await,
        OperatorCommand::Spaces => spaces().await,
        OperatorCommand::Space { command } => space(command).await,
        OperatorCommand::Invite { quota } => invite(quota).await,
        OperatorCommand::Invitations => invitations().await,
        OperatorCommand::Revoke { id } => revoke(&id).await,
        OperatorCommand::Accept { link_or_token } => accept(&link_or_token).await,
    }
}

async fn accounts() -> Result<()> {
    let credential = load_operator()?;
    let accounts = host::admin_accounts(&credential).await?;
    if accounts.is_empty() {
        println!("No Accounts.");
        return Ok(());
    }
    println!(
        "{:<40} {:<30} {:<24} {:<9} {:<9} {:<5}",
        "ID", "EMAIL", "DISPLAY", "ROLE", "STATUS", "QUOTA"
    );
    for account in accounts {
        println!(
            "{:<40} {:<30} {:<24} {:<9} {:<9} {:<5}",
            account.id,
            escape_text(&account.email),
            escape_text(&account.display_name),
            if account.is_operator {
                "operator"
            } else {
                "member"
            },
            escape_text(&account.status),
            account.space_quota
        );
    }
    Ok(())
}

async fn account(command: AccountCommand) -> Result<()> {
    let credential = load_operator()?;
    let (target, disabled) = match command {
        AccountCommand::Disable { account } => (account, true),
        AccountCommand::Resume { account } => (account, false),
    };
    let id = match target.parse::<Id>() {
        Ok(id) => id.to_string(),
        Err(_) => account_id(&credential, &target).await?,
    };
    let account = host::set_account_disabled(&credential, &id, disabled).await?;
    if disabled {
        println!(
            "Disabled Account {} ({}).",
            escape_text(&account.email),
            account.id
        );
    } else {
        println!(
            "Resumed Account {} ({}).",
            escape_text(&account.email),
            account.id
        );
    }
    Ok(())
}

async fn account_id(credential: &HostCredential, target: &str) -> Result<String> {
    let accounts = host::admin_accounts(credential).await?;
    accounts
        .into_iter()
        .find(|account| account.email.eq_ignore_ascii_case(target.trim()))
        .map(|account| account.id)
        .with_context(|| format!("no Account with email {target}"))
}

async fn spaces() -> Result<()> {
    let credential = load_operator()?;
    let spaces = host::admin_spaces(&credential).await?;
    if spaces.is_empty() {
        println!("No Spaces.");
        return Ok(());
    }
    println!(
        "{:<40} {:<24} {:<24} {:<30} {:<9}",
        "ID", "ADDRESS", "NAME", "OWNER EMAIL", "STATUS"
    );
    for space in spaces {
        println!(
            "{:<40} {:<24} {:<24} {:<30} {:<9}",
            space.id,
            escape_text(&space.address),
            escape_text(&space.name),
            escape_text(&space.owner_email),
            escape_text(&space.status)
        );
    }
    Ok(())
}

async fn space(command: SpaceCommand) -> Result<()> {
    let credential = load_operator()?;
    let (target, disabled) = match command {
        SpaceCommand::Disable { space } => (space, true),
        SpaceCommand::Resume { space } => (space, false),
    };
    let spaces = host::admin_spaces(&credential).await?;
    let by_address = spaces
        .iter()
        .find(|space| space.address == target)
        .map(|space| space.id.clone());
    let by_id = spaces
        .iter()
        .find(|space| space.id == target)
        .map(|space| space.id.clone());
    let id = match (by_address, by_id) {
        (Some(address), Some(id)) if address != id => {
            bail!(
                "{target} is both a Space address and another Space's identifier; use the full address or ID explicitly"
            )
        }
        (Some(address), _) => address,
        (None, Some(id)) => id,
        (None, None) => bail!("no Space with address or identifier {target}"),
    };
    let space = host::set_space_disabled(&credential, &id, disabled).await?;
    if disabled {
        println!(
            "Disabled Space {} ({}).",
            escape_text(&space.address),
            space.id
        );
    } else {
        println!(
            "Resumed Space {} ({}).",
            escape_text(&space.address),
            space.id
        );
    }
    Ok(())
}

async fn invite(quota: u32) -> Result<()> {
    let credential = load_operator()?;
    let (url, invitation) = host::invite(&credential, quota).await?;
    println!("Invitation: {url}");
    println!("Quota: {}", invitation.quota);
    println!("The link grants one deployment Account its quota and is shown only once.");
    Ok(())
}

async fn invitations() -> Result<()> {
    let credential = load_operator()?;
    let invitations = host::invitations(&credential).await?;
    if invitations.is_empty() {
        println!("No Account invitations.");
        return Ok(());
    }
    println!(
        "{:<40} {:<7} {:<9} {:<27} {:<27}",
        "ID", "QUOTA", "STATUS", "CREATED", "EXPIRES"
    );
    let now = Timestamp::now().as_microseconds();
    for invitation in invitations {
        println!(
            "{:<40} {:<7} {:<9} {:<27} {:<27}",
            invitation.id,
            invitation.quota,
            invitation_status(&invitation, now),
            instant(invitation.created_at),
            instant(invitation.expires_at)
        );
    }
    Ok(())
}

async fn revoke(id: &str) -> Result<()> {
    let credential = load_operator()?;
    let id: Id = id
        .parse()
        .context("an invitation identifier looks like an Id")?;
    host::revoke(&credential, &id.to_string()).await?;
    println!("Revoked Account invitation {id}.");
    Ok(())
}

async fn accept(link_or_token: &str) -> Result<()> {
    let mut credential = HostCredential::load()?;
    let token = invitation_token(link_or_token, &credential.url)?;
    let (account, consumed) = host::accept(&credential, &token).await?;
    credential.account = account;
    credential.save()?;
    if consumed {
        println!(
            "Accepted. New Space quota: {}.",
            credential.account.space_quota
        );
    } else {
        println!(
            "The quota is already {}. The invitation was not used and remains valid.",
            credential.account.space_quota
        );
    }
    Ok(())
}

fn load_operator() -> Result<HostCredential> {
    let credential = HostCredential::load()?;
    if !credential.account.is_operator {
        bail!("only an Operator can manage Accounts, Spaces, and Account invitations");
    }
    Ok(credential)
}

/// Reads the bearer token from a raw token or an invitation URL.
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
    if url.path() != "/invite"
        || url.query().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("the invitation link is not a deployment join link");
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

fn invitation_status(invitation: &HostInvitation, now: i64) -> &'static str {
    if invitation.used_at.is_some() {
        "used"
    } else if invitation.expires_at <= now {
        "expired"
    } else {
        "pending"
    }
}

fn instant(microseconds: i64) -> String {
    Timestamp::from_microseconds(microseconds)
        .map_or_else(|| "unknown".to_owned(), |at| at.to_string())
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{
        AccountCommand, OperatorCommand, SpaceCommand, invitation_status, invitation_token,
    };
    use crate::cli::{Cli, Top};
    use crate::host::HostInvitation;

    #[test]
    fn operator_commands_parse() {
        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "accounts"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Accounts
            }
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "account", "disable", "member@example.com"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Account {
                    command: AccountCommand::Disable { account }
                }
            } if account == "member@example.com"
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "account", "resume", "account-id"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Account {
                    command: AccountCommand::Resume { account }
                }
            } if account == "account-id"
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "spaces"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Spaces
            }
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "space", "disable", "work"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Space {
                    command: SpaceCommand::Disable { space }
                }
            } if space == "work"
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "space", "resume", "space-id"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Space {
                    command: SpaceCommand::Resume { space }
                }
            } if space == "space-id"
        ));

        let command = Cli::try_parse_from(["neha", "operator", "invite"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Invite { quota: 3 }
            }
        ));

        let command = Cli::try_parse_from(["neha", "operator", "invite", "--quota", "8"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Invite { quota: 8 }
            }
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "invitations"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Invitations
            }
        ));

        let command = Cli::try_parse_from(["neha", "operator", "revoke", "invitation-id"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Revoke { id }
            } if id == "invitation-id"
        ));

        let command = Cli::try_parse_from(["neha", "operator", "accept", "token"])
            .unwrap()
            .command;
        assert!(matches!(
            command,
            Top::Operator {
                command: OperatorCommand::Accept { link_or_token }
            } if link_or_token == "token"
        ));
    }

    #[test]
    fn an_invitation_token_comes_from_a_link_or_the_token_itself() {
        assert_eq!(
            invitation_token("raw-token", "https://neha.example").unwrap(),
            "raw-token"
        );
        assert_eq!(
            invitation_token(
                "https://neha.example/invite#one-time-token",
                "https://neha.example"
            )
            .unwrap(),
            "one-time-token"
        );
        assert!(invitation_token("https://neha.example/invite", "https://neha.example").is_err());
        assert!(invitation_token("https://neha.example/invite#", "https://neha.example").is_err());
        assert!(
            invitation_token("ftp://neha.example/invite#token", "https://neha.example").is_err()
        );
        assert!(
            invitation_token("https://other.example/invite#token", "https://neha.example").is_err()
        );
        assert!(invitation_token("  ", "https://neha.example").is_err());
    }

    #[test]
    fn invitation_status_prefers_use_then_expiry() {
        let mut invitation = HostInvitation {
            id: "invitation".to_owned(),
            quota: 3,
            created_at: 1,
            expires_at: 10,
            used_at: None,
        };
        assert_eq!(invitation_status(&invitation, 9), "pending");
        assert_eq!(invitation_status(&invitation, 10), "expired");
        invitation.used_at = Some(11);
        assert_eq!(invitation_status(&invitation, 12), "used");
    }
}
