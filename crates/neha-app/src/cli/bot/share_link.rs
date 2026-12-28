//! `neha bot share-link ...` — manage 24-hour temporary Bot chat links.

use std::io::{BufRead, IsTerminal as _, Write};

use anyhow::{Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::{BotTempChatCreate, BotTempChatRevoke, BotTempChatStatus, CommandCall};
use neha_space::commands::responses::{BotTempChatRevokeResult, BotTempChatStatusResult};

use super::super::resolve::resolve_bot;
use super::super::visible_text;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(in crate::cli) enum ShareLinkCommand {
    /// Create a 24-hour temporary chat link for a Bot (or show the active one).
    Create {
        /// The Bot identifier or exact name.
        bot: String,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show a Bot's active temporary chat link state.
    Status {
        /// The Bot identifier or exact name.
        bot: String,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Revoke a Bot's active temporary chat link immediately.
    Revoke {
        /// The Bot identifier or exact name.
        bot: String,
        /// Revoke without asking for confirmation.
        #[arg(long)]
        yes: bool,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn run(credential: &Credential, command: ShareLinkCommand) -> Result<()> {
    match command {
        ShareLinkCommand::Create { bot, json } => create(credential, bot, json).await,
        ShareLinkCommand::Status { bot, json } => status(credential, bot, json).await,
        ShareLinkCommand::Revoke { bot, yes, json } => revoke(credential, bot, yes, json).await,
    }
}

async fn create(credential: &Credential, bot: String, json: bool) -> Result<()> {
    let bot = resolve_bot(credential, &bot).await?;
    let result: BotTempChatStatusResult = client::command_typed(
        credential,
        CommandCall::BotTempChatCreate(BotTempChatCreate { bot }),
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        for line in status_lines(&result) {
            println!("{line}");
        }
    }
    Ok(())
}

async fn status(credential: &Credential, bot: String, json: bool) -> Result<()> {
    let bot = resolve_bot(credential, &bot).await?;
    let result: BotTempChatStatusResult = client::command_typed(
        credential,
        CommandCall::BotTempChatStatus(BotTempChatStatus { bot }),
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        for line in status_lines(&result) {
            println!("{line}");
        }
    }
    Ok(())
}

async fn revoke(credential: &Credential, bot: String, yes: bool, json: bool) -> Result<()> {
    let bot = resolve_bot(credential, &bot).await?;
    let stdin = std::io::stdin();
    confirm_revoke(
        bot,
        yes,
        stdin.is_terminal(),
        &mut stdin.lock(),
        &mut std::io::stderr().lock(),
    )?;
    let result: BotTempChatRevokeResult = client::command_typed(
        credential,
        CommandCall::BotTempChatRevoke(BotTempChatRevoke { bot }),
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else if result.revoked {
        println!("Revoked the temporary chat link.");
    } else {
        println!("No temporary chat link was active.");
    }
    Ok(())
}

fn confirm_revoke(
    bot: Id,
    yes: bool,
    interactive: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !interactive {
        bail!(
            "temporary chat link revocation is not confirmed: stdin is not a terminal; pass --yes to revoke without a prompt"
        );
    }
    writeln!(
        output,
        "Revoke the active temporary chat link for Bot {bot}? Anyone holding the URL will immediately lose access."
    )?;
    write!(output, "Type yes to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 || answer.trim() != "yes" {
        bail!("temporary chat link revocation is not confirmed: answer yes to revoke it");
    }
    Ok(())
}

pub(in crate::cli) fn status_lines(status: &BotTempChatStatusResult) -> Vec<String> {
    if !status.active {
        return vec!["No temporary chat link is active.".to_owned()];
    }
    let mut lines = Vec::new();
    if let Some(url) = &status.url {
        lines.push(format!("Temporary chat link: {}", visible_text(url)));
    } else {
        lines.push(
            "Temporary chat link is active (public links are not served on this deployment)."
                .to_owned(),
        );
    }
    if let Some(expires_at) = status.expires_at {
        lines.push(format!("Expires at: {expires_at}"));
    }
    lines.push(format!(
        "Messages used: {} / {}",
        status.used_messages, status.max_messages
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::time::Timestamp;

    #[test]
    fn status_lines_format_inactive_and_active_links() {
        let bot = Id::new();
        let inactive = BotTempChatStatusResult {
            bot,
            active: false,
            url: None,
            created_at: None,
            expires_at: None,
            used_messages: 0,
            max_messages: 100,
        };
        assert_eq!(
            status_lines(&inactive),
            vec!["No temporary chat link is active."]
        );

        let active = BotTempChatStatusResult {
            bot,
            active: true,
            url: Some("https://pages.example.com/c/tok".to_owned()),
            created_at: Some(Timestamp::UNIX_EPOCH),
            expires_at: Some(Timestamp::UNIX_EPOCH),
            used_messages: 3,
            max_messages: 100,
        };
        let lines = status_lines(&active);
        assert!(lines[0].contains("https://pages.example.com/c/tok"));
        assert!(lines.iter().any(|line| line.contains("3 / 100")));
    }

    #[test]
    fn confirm_revoke_requires_yes_flag_or_terminal_confirmation() {
        let bot = Id::new();
        let mut out = Vec::new();
        assert!(confirm_revoke(bot, true, false, &mut &b""[..], &mut out).is_ok());
        assert!(confirm_revoke(bot, false, false, &mut &b""[..], &mut out).is_err());
        assert!(confirm_revoke(bot, false, true, &mut &b"no\n"[..], &mut out).is_err());
        assert!(confirm_revoke(bot, false, true, &mut &b"yes\n"[..], &mut out).is_ok());
    }
}
