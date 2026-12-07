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
    /// Release a sealed address. A Space row that still holds it keeps it until purge.
    Address {
        #[command(subcommand)]
        command: AddressCommand,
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
    /// Remove another Account's Authenticator under Operator authority.
    ResetAuthenticator {
        /// The Account identifier or email.
        account: String,
    },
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
    /// Restore a deleted Space within 7 days; its old credentials stay invalid.
    Restore {
        /// The Space identifier or address.
        space: String,
    },
}

#[derive(Subcommand)]
pub(super) enum AddressCommand {
    /// Release a sealed address. A Space row that still holds it keeps it until purge.
    Release {
        /// The reserved subdomain prefix.
        address: String,
    },
}

pub(super) async fn run(command: OperatorCommand) -> Result<()> {
    match command {
        OperatorCommand::Accounts => accounts().await,
        OperatorCommand::Account { command } => account(command).await,
        OperatorCommand::Spaces => spaces().await,
        OperatorCommand::Space { command } => space(command).await,
        OperatorCommand::Address { command } => address(command).await,
        OperatorCommand::Invite { quota } => invite(quota).await,
        OperatorCommand::Invitations => invitations().await,
        OperatorCommand::Revoke { id } => revoke(&id).await,
        OperatorCommand::Accept { link_or_token } => accept(&link_or_token).await,
    }
}

async fn accounts() -> Result<()> {
    let credential = load_operator().await?;
    let accounts = host::admin_accounts(&credential).await?;
    if accounts.is_empty() {
        println!("No Accounts.");
        return Ok(());
    }
    println!(
        "{:<40} {:<30} {:<24} {:<9} {:<9} {:<5}",
        "ID", "IDENTIFIER", "DISPLAY", "ROLE", "STATUS", "QUOTA"
    );
    for account in accounts {
        println!(
            "{:<40} {:<30} {:<24} {:<9} {:<9} {:<5}",
            account.id,
            escape_text(account.identifier()),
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
    let credential = load_operator().await?;
    let (target, disabled) = match command {
        AccountCommand::ResetAuthenticator { account } => {
            let id = match account.parse::<Id>() {
                Ok(id) => id.to_string(),
                Err(_) => account_id(&credential, &account).await?,
            };
            host::reset_authenticator(&credential, &id).await?;
            println!("Reset the Authenticator for Account {id}.");
            return Ok(());
        }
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
            escape_text(account.identifier()),
            account.id
        );
    } else {
        println!(
            "Resumed Account {} ({}).",
            escape_text(account.identifier()),
            account.id
        );
    }
    Ok(())
}

async fn account_id(credential: &HostCredential, target: &str) -> Result<String> {
    let accounts = host::admin_accounts(credential).await?;
    accounts
        .into_iter()
        .find(|account| account.identifier().eq_ignore_ascii_case(target.trim()))
        .map(|account| account.id)
        .with_context(|| format!("no Account with identifier {target}"))
}

async fn spaces() -> Result<()> {
    let credential = load_operator().await?;
    let spaces = host::admin_spaces(&credential).await?;
    if spaces.is_empty() {
        println!("No Spaces.");
        return Ok(());
    }
    println!(
        "{:<40} {:<24} {:<24} {:<30} {:<9} {:<27}",
        "ID", "ADDRESS", "NAME", "OWNER EMAIL", "STATUS", "DELETED AT"
    );
    for space in spaces {
        let deleted_at = space.deleted_at.map(instant).unwrap_or_default();
        println!(
            "{:<40} {:<24} {:<24} {:<30} {:<9} {:<27}",
            space.id,
            escape_text(&space.address),
            escape_text(&space.name),
            escape_text(&space.owner_email),
            escape_text(&space.status),
            deleted_at
        );
    }
    Ok(())
}

async fn space(command: SpaceCommand) -> Result<()> {
    let credential = load_operator().await?;
    if let SpaceCommand::Restore { space } = command {
        let id = space_target(&credential, &space).await?;
        host::restore_deleted_space(&credential, &id).await?;
        println!("Restored Space {id}. Old credentials remain invalid; open it normally to enter.");
        return Ok(());
    }
    let (target, disabled) = match command {
        SpaceCommand::Disable { space } => (space, true),
        SpaceCommand::Resume { space } => (space, false),
        SpaceCommand::Restore { .. } => unreachable!("a restore was handled above"),
    };
    let id = space_target(&credential, &target).await?;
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

async fn space_target(credential: &HostCredential, target: &str) -> Result<String> {
    let spaces = host::admin_spaces(credential).await?;
    let by_address = spaces
        .iter()
        .find(|space| space.address == target)
        .map(|space| space.id.clone());
    let by_id = spaces
        .iter()
        .find(|space| space.id == target)
        .map(|space| space.id.clone());
    if let (Some(address), Some(id)) = (&by_address, &by_id)
        && address != id
    {
        bail!("{target} names two different Spaces; pass an unambiguous ID or full address");
    }
    by_address
        .or(by_id)
        .or_else(|| target.parse::<Id>().ok().map(|id| id.to_string()))
        .ok_or_else(|| anyhow::anyhow!("no Space with address or identifier {target}"))
}

async fn address(command: AddressCommand) -> Result<()> {
    let AddressCommand::Release { address } = command;
    let credential = load_operator().await?;
    host::release_sealed_address(&credential, &address).await?;
    println!(
        "Released address {}. A retained deleted Space still holds it until purge; only then may a new Space use it.",
        escape_text(&address)
    );
    Ok(())
}

async fn invite(quota: u32) -> Result<()> {
    let credential = load_operator().await?;
    let (url, invitation) = host::invite(&credential, quota).await?;
    println!("Invitation: {url}");
    println!("Quota: {}", invitation.quota);
    println!("The link grants one deployment Account its quota and is shown only once.");
    Ok(())
}

async fn invitations() -> Result<()> {
    let credential = load_operator().await?;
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
    let credential = load_operator().await?;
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

async fn load_operator() -> Result<HostCredential> {
    let mut credential = HostCredential::load()?;
    credential.account = host::me(&credential).await?;
    credential.save()?;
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
        AccountCommand, AddressCommand, OperatorCommand, SpaceCommand, invitation_status,
        invitation_token,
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
            Cli::try_parse_from([
                "neha",
                "operator",
                "account",
                "reset-authenticator",
                "member@example.com",
            ])
            .unwrap()
            .command,
            Top::Operator {
                command: OperatorCommand::Account {
                    command: AccountCommand::ResetAuthenticator { account }
                }
            } if account == "member@example.com"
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

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "space", "restore", "work"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Space {
                    command: SpaceCommand::Restore { space }
                }
            } if space == "work"
        ));

        assert!(matches!(
            Cli::try_parse_from(["neha", "operator", "address", "release", "work"])
                .unwrap()
                .command,
            Top::Operator {
                command: OperatorCommand::Address {
                    command: AddressCommand::Release { address }
                }
            } if address == "work"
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
