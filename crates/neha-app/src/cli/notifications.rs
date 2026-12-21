//! The `neha notification` command family.

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use neha::id::Id;
use neha::record::NotificationScope;
use neha::surface::CommandCall;
use neha_space::commands::responses::{
    NotificationListResult, NotificationMuteEntry, NotificationMuteResult,
};

use super::resolve::resolve_bot;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum NotificationCommand {
    /// List your recorded notification mutes.
    List {
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Mute notifications for the Space, a Bot, a Group, or a Board.
    Mute {
        #[command(flatten)]
        target: NotificationTargetArgs,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Unmute notifications for the Space, a Bot, a Group, or a Board.
    Unmute {
        #[command(flatten)]
        target: NotificationTargetArgs,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Which notification scope `mute` or `unmute` changes.
#[derive(Args)]
#[command(group(
    clap::ArgGroup::new("notification_scope")
        .args(["space", "bot", "group", "board"])
        .required(true)
        .multiple(false)
))]
pub(super) struct NotificationTargetArgs {
    /// Apply to the whole Space.
    #[arg(long)]
    space: bool,
    /// Apply to one Bot (id or exact name).
    #[arg(long, value_name = "BOT")]
    bot: Option<String>,
    /// Apply to one Group.
    #[arg(long, value_name = "GROUP_ID")]
    group: Option<Id>,
    /// Apply to one standalone Board.
    #[arg(long, value_name = "BOARD_ID")]
    board: Option<Id>,
}

impl NotificationTargetArgs {
    async fn into_scope(self, credential: &Credential) -> Result<NotificationScope> {
        match (self.space, self.bot, self.group, self.board) {
            (true, None, None, None) => Ok(NotificationScope::Space),
            (false, Some(bot), None, None) => {
                let bot = resolve_bot(credential, &bot).await?;
                Ok(NotificationScope::Bot { bot })
            }
            (false, None, Some(group), None) => Ok(NotificationScope::Group { group }),
            (false, None, None, Some(board)) => Ok(NotificationScope::Board { board }),
            _ => bail!("choose exactly one of --space, --bot, --group, or --board"),
        }
    }
}

pub(super) async fn run(command: NotificationCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        NotificationCommand::List { json } => {
            let result: NotificationListResult =
                client::command_typed(&credential, CommandCall::NotificationList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                for line in notification_rows(&result.mutes) {
                    println!("{line}");
                }
            }
        }
        NotificationCommand::Mute { target, json } => {
            let scope = target.into_scope(&credential).await?;
            let result: NotificationMuteResult = client::command_typed(
                &credential,
                CommandCall::NotificationMute { scope, muted: true },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("{}", notification_change_line(&result));
            }
        }
        NotificationCommand::Unmute { target, json } => {
            let scope = target.into_scope(&credential).await?;
            let result: NotificationMuteResult = client::command_typed(
                &credential,
                CommandCall::NotificationMute {
                    scope,
                    muted: false,
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("{}", notification_change_line(&result));
            }
        }
    }

    Ok(())
}

/// Formats one notification scope for human-readable output.
fn notification_scope_label(scope: &NotificationScope) -> String {
    match scope {
        NotificationScope::Space => "space".to_owned(),
        NotificationScope::Bot { bot } => format!("bot {bot}"),
        NotificationScope::Group { group } => format!("group {group}"),
        NotificationScope::Board { board } => format!("board {board}"),
    }
}

/// Formats the listed notification mutes one per line.
fn notification_rows(mutes: &[NotificationMuteEntry]) -> Vec<String> {
    mutes
        .iter()
        .map(|entry| {
            format!(
                "{}  {}",
                notification_scope_label(&entry.scope),
                if entry.muted { "muted" } else { "unmuted" }
            )
        })
        .collect()
}

/// Formats the confirmation line after muting or unmuting a scope.
fn notification_change_line(result: &NotificationMuteResult) -> String {
    let verb = if result.muted { "Muted" } else { "Unmuted" };
    format!(
        "{verb} notifications for {}.",
        notification_scope_label(&result.scope)
    )
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::record::NotificationScope;
    use neha_space::commands::responses::{NotificationMuteEntry, NotificationMuteResult};

    use super::{notification_change_line, notification_rows};

    #[test]
    fn notification_rows_and_change_lines_cover_every_scope() {
        let bot = Id::new();
        let group = Id::new();
        let board = Id::new();
        let rows = notification_rows(&[
            NotificationMuteEntry {
                scope: NotificationScope::Space,
                muted: true,
            },
            NotificationMuteEntry {
                scope: NotificationScope::Bot { bot },
                muted: false,
            },
            NotificationMuteEntry {
                scope: NotificationScope::Group { group },
                muted: true,
            },
            NotificationMuteEntry {
                scope: NotificationScope::Board { board },
                muted: true,
            },
        ]);
        assert_eq!(
            rows,
            vec![
                "space  muted".to_owned(),
                format!("bot {bot}  unmuted"),
                format!("group {group}  muted"),
                format!("board {board}  muted"),
            ]
        );
        assert_eq!(
            notification_change_line(&NotificationMuteResult {
                scope: NotificationScope::Space,
                muted: true,
            }),
            "Muted notifications for space."
        );
        assert_eq!(
            notification_change_line(&NotificationMuteResult {
                scope: NotificationScope::Board { board },
                muted: false,
            }),
            format!("Unmuted notifications for board {board}.")
        );
    }
}
