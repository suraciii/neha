//! Deployment Operators create Account invitations and Accounts accept them.

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::time::Timestamp;

use crate::host::{self, HostCredential, HostInvitation};

#[derive(Subcommand)]
pub(super) enum OperatorCommand {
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

pub(super) async fn run(command: OperatorCommand) -> Result<()> {
    match command {
        OperatorCommand::Invite { quota } => invite(quota).await,
        OperatorCommand::Invitations => invitations().await,
        OperatorCommand::Revoke { id } => revoke(&id).await,
        OperatorCommand::Accept { link_or_token } => accept(&link_or_token).await,
    }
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
        bail!("only an Operator can manage Account invitations");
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

    use super::{OperatorCommand, invitation_status, invitation_token};
    use crate::cli::{Cli, Top};
    use crate::host::HostInvitation;

    #[test]
    fn operator_commands_parse() {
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
