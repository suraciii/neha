//! The `neha page` command family.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use neha::id::Id;
use neha::record::PageAccess;
use neha::surface::{CommandCall, LibraryPinKind, PageLibraryView};
use neha_record::state::PageView;
use neha_space::commands::responses::{LibraryPinSetResult, PageWriteResult};

use super::escape_text;
use super::resolve::{confirm_destructive, resolve_bot};
use crate::client::{self, Credential};

/// The item a pin names and the Library scope it lives in.
#[derive(Args)]
pub(super) struct PinTarget {
    /// The Bot whose Library holds the item.
    #[arg(long, conflicts_with = "board", required_unless_present = "board")]
    bot: Option<Id>,
    /// The Board whose Library holds the item.
    #[arg(long, conflicts_with = "bot")]
    board: Option<Id>,
    /// The Page to pin or unpin.
    #[arg(long, conflicts_with = "file", required_unless_present = "file")]
    page: Option<Id>,
    /// The File to pin or unpin.
    #[arg(long, conflicts_with = "page")]
    file: Option<Id>,
}

impl PinTarget {
    /// The Bot or Board whose Library holds the item.
    pub(super) fn scope(&self) -> Result<Id> {
        self.bot
            .or(self.board)
            .context("name the Library with --bot <bot> or --board <board>")
    }

    /// Whether the scope is a Bot's Library.
    pub(super) fn bot_scope(&self) -> bool {
        self.bot.is_some()
    }

    /// The item the pin names.
    pub(super) fn item(&self) -> Result<(LibraryPinKind, Id)> {
        match (self.page, self.file) {
            (Some(page), None) => Ok((LibraryPinKind::Page, page)),
            (None, Some(file)) => Ok((LibraryPinKind::File, file)),
            _ => bail!("name exactly one item with --page <id> or --file <id>"),
        }
    }
}

#[derive(Subcommand)]
pub(super) enum LibraryCommand {
    /// List readable Pages and Files in this Bot's Conversation or Board Library.
    List {
        /// Print the Library as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pin a Page or File in a Bot's or Board's Library; the pin follows this account to every device.
    Pin {
        #[command(flatten)]
        target: PinTarget,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Remove this account's pin from a Page or File in a Bot's or Board's Library.
    Unpin {
        #[command(flatten)]
        target: PinTarget,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum PageCommand {
    /// Download one Page's HTML document (to `--out`, or stdout when omitted for a User).
    #[command(visible_alias = "download")]
    Get {
        /// The Page identifier.
        page: Id,
        /// Write here (`-` for stdout). In a Bot's shell, defaults to the Workspace directory.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Save a Page version from an HTML file; creating is for a Bot's shell.
    ///
    /// `neha page save --file <path> --title <title>` is the recommended form
    /// and the one the built-in guides use; one positional path is accepted
    /// too.
    Save {
        /// The HTML file, when it is not named with --file.
        #[arg(
            required_unless_present = "named",
            conflicts_with = "named",
            value_name = "FILE"
        )]
        file: Option<PathBuf>,
        /// The HTML file instead of the positional path.
        #[arg(long = "file", value_name = "PATH")]
        named: Option<PathBuf>,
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
        /// Print the Page metadata as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List a Bot's Pages and the Files it delivered.
    List {
        /// The Bot (id or exact name).
        #[arg(long)]
        bot: String,
        /// Print the Library as JSON.
        #[arg(long)]
        json: bool,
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
        #[arg(long, conflicts_with_all = ["space", "people", "public", "revoke_public"])]
        board: Option<Id>,
        /// Enable a revocable public read-only link and print its URL.
        #[arg(long, conflicts_with_all = ["space", "people", "board", "revoke_public"])]
        public: bool,
        /// Revoke the Page's public read-only link.
        #[arg(long, conflicts_with_all = ["space", "people", "board", "public"])]
        revoke_public: bool,
    },
    /// Delete a Page; only its owner may.
    Delete {
        /// The Page.
        page: Id,
        /// Delete without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

fn source_board_access(source: Id, board: Id) -> Result<PageAccess> {
    if source != board {
        bail!("a Page can be shared only with its source Board");
    }
    Ok(PageAccess::Board)
}

pub(super) async fn library(command: LibraryCommand) -> Result<()> {
    match command {
        LibraryCommand::List { json } => {
            let Some(bot) = client::BotSession::from_env()? else {
                bail!(
                    "use `neha board library list <board>` or `neha page list --bot <bot>`; `neha library list` is for a Bot's shell"
                );
            };
            let result = bot.library().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            if result.pages.is_empty() && result.files.is_empty() {
                println!("Library is empty.");
                return Ok(());
            }
            for page in &result.pages {
                println!(
                    "page  {}  v{}  {}",
                    page.id,
                    page.current_version,
                    escape_text(&page.title)
                );
            }
            for file in &result.files {
                println!(
                    "file  {}  {}B  {}  {}",
                    file.id,
                    file.size,
                    file.media_type,
                    escape_text(&file.name)
                );
            }
            Ok(())
        }
        LibraryCommand::Pin { target, json } => pin(target, true, json).await,
        LibraryCommand::Unpin { target, json } => pin(target, false, json).await,
    }
}

/// Pins or unpins one Library item for this account.
async fn pin(target: PinTarget, pinned: bool, json: bool) -> Result<()> {
    if client::BotSession::from_env()?.is_some() {
        bail!("pins belong to a User; run this command with a User's credential");
    }
    let credential = Credential::load()?;
    let scope = target.scope()?;
    let (item_kind, item_id) = target.item()?;
    let result: LibraryPinSetResult = client::command_typed(
        &credential,
        CommandCall::LibraryPinSet {
            scope,
            item_kind,
            item_id,
            pinned,
        },
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    let kind = match item_kind {
        LibraryPinKind::Page => "Page",
        LibraryPinKind::File => "File",
    };
    let place = if target.bot_scope() { "Bot" } else { "Board" };
    println!(
        "{} {kind} {item_id} {} {place} {scope}'s Library.",
        if pinned { "Pinned" } else { "Unpinned" },
        if pinned { "in" } else { "from" }
    );
    Ok(())
}

pub(super) async fn run(command: PageCommand) -> Result<()> {
    if let Some(bot) = client::BotSession::from_env()? {
        match command {
            PageCommand::Get { page, out } => {
                let (name, bytes) = bot.download_page(page).await?;
                if out.as_deref() == Some(Path::new("-")) {
                    std::io::stdout().write_all(&bytes)?;
                    return Ok(());
                }
                let workspace = if out.is_none() {
                    Some(super::chats::bot_workspace_dir()?)
                } else {
                    None
                };
                super::chats::write_downloaded(name, bytes, out, workspace)?;
                return Ok(());
            }
            PageCommand::Save {
                file,
                named,
                title,
                page,
            } => {
                let file = file.or(named).context(
                    "a Page save needs an HTML file: --file <path> or one positional path",
                )?;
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
                "a Bot's shell runs `neha page get <id>` or `neha page save --file <path> --title <title>`"
            ),
        }
    }
    let credential = Credential::load()?;
    reject_bot_shell_only_page_command(&command)?;
    match command {
        PageCommand::Save { .. } => {
            unreachable!("bot-shell-only commands are refused above")
        }
        PageCommand::Get { page, out } => {
            let (name, bytes) = client::download_page(&credential, page).await?;
            match out {
                None => {
                    std::io::stdout().write_all(&bytes)?;
                }
                Some(path) if path == Path::new("-") => {
                    std::io::stdout().write_all(&bytes)?;
                }
                Some(path) => {
                    super::chats::write_downloaded(name, bytes, Some(path), None)?;
                }
            }
        }
        PageCommand::Show { page, json } => {
            let result: PageView =
                client::command_typed(&credential, CommandCall::PageShow { page }).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&result)?)?
                );
            } else {
                write_page_show(&mut std::io::stdout().lock(), &result)?;
            }
        }
        PageCommand::List { bot, json } => {
            let bot = resolve_bot(&credential, &bot).await?;
            let result: PageLibraryView =
                client::command_typed(&credential, CommandCall::PageLibrary { bot }).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&result)?)?
                );
            } else {
                write_page_library(&mut std::io::stdout().lock(), &result)?;
            }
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
            public,
            revoke_public,
        } => {
            if public {
                let _: PageWriteResult =
                    client::command_typed(&credential, CommandCall::PagePublicLinkEnable { page })
                        .await?;
                let view: PageView =
                    client::command_typed(&credential, CommandCall::PageShow { page }).await?;
                let url = view
                    .public_link
                    .map(|link| link.url)
                    .ok_or_else(|| anyhow::anyhow!("the Page has no public link"))?;
                println!("{url}");
                return Ok(());
            }
            if revoke_public {
                let _: PageWriteResult =
                    client::command_typed(&credential, CommandCall::PagePublicLinkRevoke { page })
                        .await?;
                println!("Revoked the public link of Page {page}.");
                return Ok(());
            }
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
        PageCommand::Delete { page, yes } => {
            confirm_destructive(yes, &format!("Delete Page {page}?"))?;
            let _: neha_space::commands::responses::PageDeleteResult =
                client::command_typed(&credential, CommandCall::PageDelete { page }).await?;
            println!("Deleted Page {page}.");
        }
    }

    Ok(())
}

fn page_access_label(access: &PageAccess) -> String {
    match access {
        PageAccess::OwnerOnly => "private".to_owned(),
        PageAccess::Space => "space".to_owned(),
        PageAccess::Group => "group".to_owned(),
        PageAccess::Board => "board".to_owned(),
        PageAccess::People { users } => format!("people ({})", users.len()),
    }
}

fn write_page_show(out: &mut impl Write, page: &PageView) -> Result<()> {
    writeln!(out, "Page {}: {}", page.id, escape_text(&page.title))?;
    writeln!(out, "  version {}", page.current_version)?;
    writeln!(out, "  owner {}", page.owner)?;
    writeln!(out, "  conversation {}", page.chat)?;
    writeln!(out, "  access {}", page_access_label(&page.access))?;
    if let Some(link) = &page.public_link {
        writeln!(out, "  public_link {}", escape_text(&link.url))?;
    }
    writeln!(out, "  updated {}", page.updated)?;
    Ok(())
}

fn write_page_library(out: &mut impl Write, library: &PageLibraryView) -> Result<()> {
    if library.pages.is_empty() && library.files.is_empty() {
        writeln!(out, "Library is empty.")?;
        return Ok(());
    }
    for page in &library.pages {
        writeln!(
            out,
            "page  {}  v{}  {}  {}",
            page.id,
            page.current_version,
            page_access_label(&page.access),
            escape_text(&page.title)
        )?;
    }
    for file in &library.files {
        writeln!(
            out,
            "file  {}  {}B  {}  {}",
            file.id,
            file.size,
            file.media_type,
            escape_text(&file.name)
        )?;
    }
    Ok(())
}

fn reject_bot_shell_only_page_command(command: &PageCommand) -> Result<()> {
    match command {
        PageCommand::Save { .. } => {
            bail!("only a Bot's shell creates or updates a Page")
        }
        _ => Ok(()),
    }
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

    #[test]
    fn page_save_is_refused_outside_a_bot_shell_while_page_get_is_allowed() {
        let save = reject_bot_shell_only_page_command(&PageCommand::Save {
            file: Some(PathBuf::from("page.html")),
            named: None,
            title: Some("Report".to_owned()),
            page: None,
        })
        .unwrap_err()
        .to_string();
        assert!(
            save.contains("only a Bot's shell creates or updates a Page"),
            "{save}"
        );

        assert!(
            reject_bot_shell_only_page_command(&PageCommand::Get {
                page: Id::new(),
                out: None,
            })
            .is_ok(),
            "normal Users may download readable Pages with `neha page get`"
        );
    }
}
