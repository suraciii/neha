//! The `neha page` command family.

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::PageAccess;
use neha::surface::{CommandCall, PageLibraryView};
use neha_space::commands::responses::PageWriteResult;
use neha_space::state::PageView;

use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum PageCommand {
    /// Save a Page version from an HTML file; creating is for a Bot's shell.
    Save {
        /// The HTML file.
        file: PathBuf,
        /// The title a new Page receives; an update keeps its current title.
        #[arg(long)]
        title: Option<String>,
        /// Update this Page instead of creating one.
        #[arg(long)]
        page: Option<Id>,
    },
    /// Show one Page.
    Show {
        /// The Page identifier.
        page: Id,
    },
    /// List a Bot's Pages and the Files it delivered.
    List {
        /// The Bot.
        #[arg(long)]
        bot: Id,
    },
    /// Rename a Page; only its owner may.
    Rename {
        /// The Page.
        page: Id,
        /// Its new title.
        title: String,
    },
    /// Change who may read a Page; only its owner may.
    Share {
        /// The Page.
        page: Id,
        /// Share with every member of the Space.
        #[arg(long, conflicts_with = "people")]
        space: bool,
        /// Share with these Users, besides the owner.
        #[arg(long, num_args = 1..)]
        people: Vec<Id>,
        /// Share with readers of the Board the Page was created in.
        #[arg(long, conflicts_with_all = ["space", "people"])]
        board: Option<Id>,
    },
    /// Delete a Page; only its owner may.
    Delete {
        /// The Page.
        page: Id,
    },
}

fn source_board_access(source: Id, board: Id) -> Result<PageAccess> {
    if source != board {
        bail!("a Page can be shared only with its source Board");
    }
    Ok(PageAccess::Board)
}

pub(super) async fn run(command: PageCommand) -> Result<()> {
    if let Some(bot) = client::BotSession::from_env()? {
        match command {
            PageCommand::Save { file, title, page } => {
                if page.is_none() && title.is_none() {
                    bail!("a new Page needs --title");
                }
                let saved = bot.save_page(&file, title.as_deref(), page).await?;
                println!("Saved Page {} version {}.", saved.page, saved.version);
                if let Some(message) = saved.message {
                    println!("  card {message}");
                }
                return Ok(());
            }
            _ => bail!(
                "a Bot's shell saves a Page with `neha page save --file <path> --title <title>`"
            ),
        }
    }
    let credential = Credential::load()?;
    match command {
        PageCommand::Save { .. } => {
            bail!("only a Bot's shell creates or updates a Page")
        }
        PageCommand::Show { page } => {
            let result: PageView =
                client::command_typed(&credential, CommandCall::PageShow { page }).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::to_value(&result)?)?
            );
        }
        PageCommand::List { bot } => {
            let result: PageLibraryView =
                client::command_typed(&credential, CommandCall::PageLibrary { bot }).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::to_value(&result)?)?
            );
        }
        PageCommand::Rename { page, title } => {
            let result: PageWriteResult =
                client::command_typed(&credential, CommandCall::PageRename { page, title }).await?;
            println!("Renamed Page {} to {:?}.", page, result.page.title);
        }
        PageCommand::Share {
            page,
            space,
            people,
            board,
        } => {
            let access = if let Some(board) = board {
                let view: PageView =
                    client::command_typed(&credential, CommandCall::PageShow { page }).await?;
                source_board_access(view.chat, board)?
            } else if space {
                PageAccess::Space
            } else if people.is_empty() {
                PageAccess::OwnerOnly
            } else {
                PageAccess::People { users: people }
            };
            let _: PageWriteResult =
                client::command_typed(&credential, CommandCall::PageSharing { page, access })
                    .await?;
            println!("Changed the sharing of Page {page}.");
        }
        PageCommand::Delete { page } => {
            let _: neha_space::commands::responses::PageDeleteResult =
                client::command_typed(&credential, CommandCall::PageDelete { page }).await?;
            println!("Deleted Page {page}.");
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_share_never_retargets_the_page_to_another_board() {
        let board = Id::new();
        assert_eq!(
            source_board_access(board, board).unwrap(),
            PageAccess::Board
        );
        assert!(source_board_access(board, Id::new()).is_err());
    }
}
