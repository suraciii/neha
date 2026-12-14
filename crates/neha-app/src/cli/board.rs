//! The `neha task` and `neha board` command families.

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use neha::id::Id;
use neha::record::{GroupMemberRef, GroupRole};
use neha::surface::CommandCall;
use neha_space::commands::responses::{
    BoardFileDeleteResult, BoardLibraryResult, BoardResult, GroupCanvasSaveResult,
    TaskCreateResult, TaskPromoteResult, TaskStateResult, TaskUpdateResult,
};
use neha_space::state::{BoardView, TaskView};
use std::io::IsTerminal as _;

use super::escape_text;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum TaskCommand {
    /// Start a Task in a standalone Board or a Group Thread.
    Create {
        /// The Board or Group that owns the Task.
        #[arg(long = "board", visible_alias = "group", value_name = "ID")]
        group: Id,
        /// The Task's first Message.
        text: String,
        /// The Bot the Task is assigned to.
        #[arg(long, visible_alias = "assignee")]
        bot: Option<String>,
        /// A label the Board can filter by; repeat for more.
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// A Task that must complete first; repeat for more.
        #[arg(long = "needs")]
        needs: Vec<Id>,
    },
    /// Promote an existing Group Thread root to a Task.
    Promote {
        message: Id,
        /// Start a linked Task on this Board. Omit to promote in the source Group.
        #[arg(long)]
        board: Option<Id>,
    },
    /// List Tasks you can read, optionally in one Group or Board.
    List {
        #[arg(long)]
        group: Option<Id>,
        #[arg(long, conflicts_with = "group")]
        board: Option<Id>,
    },
    /// Show one Task.
    Show { task: Id },
    /// Cancel a Task and its active Run.
    Cancel { task: Id },
    /// Return a completed or failed Task to ready.
    Reopen { task: Id },
    /// Change a Task's assignee, tags, or needs.
    Update {
        task: Id,
        #[arg(long)]
        bot: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long = "needs")]
        needs: Vec<Id>,
        /// Remove every tag.
        #[arg(long)]
        clear_tags: bool,
        /// Remove every dependency.
        #[arg(long)]
        clear_needs: bool,
        /// Remove the current assignee.
        #[arg(long)]
        clear_assignee: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum BoardCommand {
    /// Create a standalone Board. A worker needs both --bot and --claimant.
    Create {
        /// The Board's name.
        #[arg(required_unless_present = "named", conflicts_with = "named")]
        name: Option<String>,
        /// The Board's name instead of the positional name.
        #[arg(long = "name", value_name = "NAME")]
        named: Option<String>,
        /// Allow this User to post. Repeat for more.
        #[arg(long = "user")]
        users: Vec<String>,
        /// Grant this Bot access. Repeat for more.
        #[arg(long = "bot")]
        bots: Vec<String>,
        /// Allow this Bot to claim Tasks. Repeat for more.
        #[arg(long = "claimant")]
        claimants: Vec<String>,
        /// Allow all Space Users to read the Board.
        #[arg(long)]
        public: bool,
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// List the Boards you can read.
    List {
        /// Select archived Boards instead of active Boards.
        #[arg(long)]
        archived: bool,
    },
    /// Show Grants, claimants, Canvas status, and Task counts.
    Show {
        board: Id,
        /// Print compact JSON for a script.
        #[arg(long)]
        json: bool,
    },
    /// Manage Board Grants.
    Grant {
        #[command(subcommand)]
        command: BoardGrantCommand,
    },
    /// Revoke one Board Grant.
    Revoke(BoardPrincipal),
    /// Stop current work and make a Board read-only.
    Archive { board: Id },
    /// Restore an archived Board and resume scheduling.
    Restore { board: Id },
    /// Read or write the Board's shared Markdown Canvas.
    Canvas {
        #[command(subcommand)]
        command: BoardCanvasCommand,
    },
    /// List, upload, or remove items in the Board's Library.
    Library {
        #[command(subcommand)]
        command: BoardLibraryCommand,
    },
    /// Change a Board's name, claimants, or tags.
    Update {
        board: Id,
        #[arg(long)]
        name: Option<String>,
        #[arg(long = "claimant", visible_alias = "bot")]
        bots: Vec<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// Remove every claimant.
        #[arg(long)]
        clear_bots: bool,
        /// Remove every tag.
        #[arg(long)]
        clear_tags: bool,
    },
    /// Delete a Board.
    Delete { board: Id },
}

#[derive(Args)]
pub(super) struct BoardPrincipal {
    board: Id,
    /// The User's name or identifier.
    #[arg(long, conflicts_with_all = ["bot", "everyone"])]
    user: Option<String>,
    /// The Bot's name or identifier.
    #[arg(long, conflicts_with = "everyone")]
    bot: Option<String>,
    /// All Users in the Space.
    #[arg(long)]
    everyone: bool,
}

#[derive(Subcommand)]
pub(super) enum BoardGrantCommand {
    /// Give a User, Bot or Everyone a role.
    Set {
        #[command(flatten)]
        target: BoardPrincipal,
        #[arg(value_parser = ["read", "post", "manage"])]
        role: String,
    },
    /// Remove a Grant.
    Revoke(BoardPrincipal),
    /// Show every principal and role.
    List { board: Id },
}

#[derive(Subcommand)]
pub(super) enum BoardCanvasCommand {
    /// Print the Board's Canvas.
    Read {
        board: Id,
        #[arg(long)]
        json: bool,
    },
    /// Save a Markdown file as the Board's Canvas at the expected or latest revision.
    #[command(visible_alias = "save")]
    Write {
        board: Id,
        #[arg(long)]
        file: std::path::PathBuf,
        #[arg(long)]
        expected_revision: Option<u64>,
    },
}

#[derive(Subcommand)]
pub(super) enum BoardLibraryCommand {
    /// List readable Pages and Files in the Board's Library.
    List {
        board: Id,
        #[arg(long)]
        json: bool,
    },
    /// Upload a reference File directly into the Board's Library.
    Upload {
        board: Id,
        #[arg(long)]
        file: std::path::PathBuf,
    },
    /// Remove a File from the Board's Library.
    #[command(visible_alias = "delete")]
    Remove { board: Id, file: Id },
}

pub(super) async fn task(command: TaskCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        TaskCommand::Create {
            group,
            text,
            bot,
            tags,
            needs,
        } => {
            let assignee = resolve_one_bot(&credential, bot.as_deref()).await?;
            let result: TaskCreateResult = client::command_typed(
                &credential,
                CommandCall::TaskCreate {
                    group,
                    text,
                    assignee,
                    tags,
                    needs,
                },
            )
            .await?;
            show_task(&credential, result.task).await?;
        }
        TaskCommand::Promote { message, board } => {
            let result: TaskPromoteResult = client::command_typed(
                &credential,
                CommandCall::TaskPromote {
                    message,
                    board,
                    assignee: None,
                    tags: Vec::new(),
                    needs: Vec::new(),
                },
            )
            .await?;
            let task = match result {
                TaskPromoteResult::Created(created) => created.task,
                TaskPromoteResult::Existing(existing) => existing.task,
            };
            show_task(&credential, task).await?;
        }
        TaskCommand::List { group, board } => {
            let result: Vec<TaskView> =
                client::command_typed(&credential, CommandCall::TaskList { group, board }).await?;
            for task in &result {
                print_row(task)?;
            }
        }
        TaskCommand::Show { task } => {
            let result: TaskView =
                client::command_typed(&credential, CommandCall::TaskShow { task }).await?;
            print_task(&result)?;
        }
        TaskCommand::Cancel { task } => {
            let _: TaskStateResult =
                client::command_typed(&credential, CommandCall::TaskCancel { task }).await?;
            show_task(&credential, task).await?;
        }
        TaskCommand::Reopen { task } => {
            let _: TaskStateResult =
                client::command_typed(&credential, CommandCall::TaskReopen { task }).await?;
            show_task(&credential, task).await?;
        }
        TaskCommand::Update {
            task,
            bot,
            tags,
            needs,
            clear_tags,
            clear_needs,
            clear_assignee,
        } => {
            if clear_tags && !tags.is_empty() {
                bail!("--clear-tags and --tag cannot be combined");
            }
            if clear_needs && !needs.is_empty() {
                bail!("--clear-needs and --needs cannot be combined");
            }
            if clear_assignee && bot.is_some() {
                bail!("--clear-assignee and --bot cannot be combined");
            }
            let assignee = resolve_one_bot(&credential, bot.as_deref()).await?;
            let tags = if clear_tags {
                Some(Vec::new())
            } else if tags.is_empty() {
                None
            } else {
                Some(tags)
            };
            let needs = if clear_needs {
                Some(Vec::new())
            } else if needs.is_empty() {
                None
            } else {
                Some(needs)
            };
            let _: TaskUpdateResult = client::command_typed(
                &credential,
                CommandCall::TaskUpdate {
                    task,
                    clear_assignee: clear_assignee.then_some(true),
                    assignee,
                    tags,
                    needs,
                },
            )
            .await?;
            show_task(&credential, task).await?;
        }
    }
    Ok(())
}

async fn show_task(credential: &Credential, task: Id) -> Result<()> {
    let result: TaskView =
        client::command_typed(credential, CommandCall::TaskShow { task }).await?;
    print_task(&result)
}

async fn resolve_one_bot(credential: &Credential, bot: Option<&str>) -> Result<Option<Id>> {
    let Some(bot) = bot else {
        return Ok(None);
    };
    let (_, bots) = super::chats::resolve_group_members(credential, &[], &[bot.to_owned()]).await?;
    Ok(bots.first().copied())
}

async fn resolve_bots(credential: &Credential, bots: &[String]) -> Result<Vec<Id>> {
    let (_, bots) = super::chats::resolve_group_members(credential, &[], bots).await?;
    Ok(bots)
}

#[derive(serde::Serialize)]
struct BoardDetails {
    #[serde(flatten)]
    view: BoardView,
    tasks: std::collections::BTreeMap<&'static str, usize>,
}

fn print_board_details(details: &BoardDetails) {
    let board = &details.view;
    println!("Board {}  {}", board.board, escape_text(&board.name));
    println!("  owner: {}", board.owner);
    println!("  standalone: {}", board.standalone);
    println!("  archived: {}", board.archived);
    println!("  members:");
    for grant in &board.members {
        let kind = match grant.member {
            GroupMemberRef::User { .. } => "user",
            GroupMemberRef::Bot { .. } => "bot",
        };
        println!("    {kind} {}  {:?}", grant.member.id(), grant.role);
    }
    if let Some(role) = board.everyone {
        println!("  everyone: {role:?}");
    } else {
        println!("  everyone: none");
    }
    println!("  {} claimant(s)", board.claimants.len());
    for bot in &board.claimants {
        println!("    {bot}");
    }
    let tags = board
        .tags
        .iter()
        .map(|tag| escape_text(tag))
        .collect::<Vec<_>>();
    println!("  tags: {}", tags.join(", "));
    println!("  Tasks: {}", details.tasks.values().sum::<usize>());
    for (state, count) in &details.tasks {
        println!("    {state}: {count}");
    }
    if let Some(canvas) = &board.canvas {
        println!("  Canvas: revision {}", canvas.revision);
    }
}

pub(super) async fn board(command: BoardCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        BoardCommand::Create {
            name,
            named,
            users,
            bots,
            claimants,
            public,
            tags,
        } => {
            let name = name.or(named).context("a Board needs a name")?;
            let (users, bots) =
                super::chats::resolve_group_members(&credential, &users, &bots).await?;
            let claimants = resolve_bots(&credential, &claimants).await?;
            let result: BoardResult = client::command_typed(
                &credential,
                CommandCall::BoardCreate {
                    description: None,
                    name,
                    users,
                    bots,
                    public,
                    claimants,
                    tags,
                },
            )
            .await?;
            println!("Created Board {}.", result.board);
        }
        BoardCommand::List { archived } => {
            let result: Vec<BoardView> =
                client::command_typed(&credential, CommandCall::BoardList { archived }).await?;
            for board in &result {
                println!(
                    "{}  {}  {} claimant(s)",
                    board.board,
                    escape_text(&board.name),
                    board.claimants.len()
                );
            }
        }
        BoardCommand::Show { board, json } => {
            let result: BoardView =
                client::command_typed(&credential, CommandCall::BoardShow { board }).await?;
            let tasks: Vec<TaskView> = client::command_typed(
                &credential,
                CommandCall::TaskList {
                    group: None,
                    board: Some(board),
                },
            )
            .await?;
            let mut counts = std::collections::BTreeMap::new();
            for task in tasks {
                *counts.entry(task.state.as_str()).or_insert(0usize) += 1;
            }
            let shown = BoardDetails {
                view: result,
                tasks: counts,
            };
            if json {
                println!("{}", serde_json::to_string(&shown)?);
            } else {
                print_board_details(&shown);
            }
        }
        BoardCommand::Update {
            board,
            name,
            bots,
            tags,
            clear_bots,
            clear_tags,
        } => {
            if clear_bots && !bots.is_empty() {
                bail!("--clear-bots and --bot cannot be combined");
            }
            if clear_tags && !tags.is_empty() {
                bail!("--clear-tags and --tag cannot be combined");
            }
            let claimants = if clear_bots {
                Some(Vec::new())
            } else if bots.is_empty() {
                None
            } else {
                Some(resolve_bots(&credential, &bots).await?)
            };
            let tags = if clear_tags {
                Some(Vec::new())
            } else if tags.is_empty() {
                None
            } else {
                Some(tags)
            };
            let _: BoardResult = client::command_typed(
                &credential,
                CommandCall::BoardUpdate {
                    description: None,
                    clear_description: false,
                    board,
                    name,
                    claimants,
                    tags,
                },
            )
            .await?;
            println!("Updated Board {board}.");
        }
        BoardCommand::Delete { board } => {
            let _: BoardResult =
                client::command_typed(&credential, CommandCall::BoardDelete { board }).await?;
            println!("Deleted Board {board}.");
        }
        BoardCommand::Grant {
            command: BoardGrantCommand::List { board },
        } => {
            let result: BoardView =
                client::command_typed(&credential, CommandCall::BoardShow { board }).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"members":result.members,"everyone":result.everyone})
                )?
            );
        }
        BoardCommand::Grant {
            command: BoardGrantCommand::Set { target, role },
        } => {
            let board = target.board;
            let principal = super::chats::principal_of(
                &credential,
                target.user.as_deref(),
                target.bot.as_deref(),
                target.everyone,
            )
            .await?;
            let role: GroupRole = serde_json::from_value(serde_json::Value::String(role))?;
            let _: BoardResult = client::command_typed(
                &credential,
                CommandCall::BoardGrantSet {
                    board,
                    principal,
                    role,
                },
            )
            .await?;
            println!("Set Grant on Board {board}.");
        }
        BoardCommand::Grant {
            command: BoardGrantCommand::Revoke(target),
        }
        | BoardCommand::Revoke(target) => {
            let board = target.board;
            let principal = super::chats::principal_of(
                &credential,
                target.user.as_deref(),
                target.bot.as_deref(),
                target.everyone,
            )
            .await?;
            let _: BoardResult = client::command_typed(
                &credential,
                CommandCall::BoardGrantRevoke { board, principal },
            )
            .await?;
            println!("Revoked Grant on Board {board}.");
        }
        BoardCommand::Archive { board } | BoardCommand::Restore { board } => {
            let archived = matches!(command, BoardCommand::Archive { .. });
            let _: BoardResult =
                client::command_typed(&credential, CommandCall::BoardArchive { board, archived })
                    .await?;
            println!(
                "{} Board {board}.",
                if archived { "Archived" } else { "Restored" }
            );
        }
        BoardCommand::Library {
            command: BoardLibraryCommand::List { board, json },
        } => {
            let library: BoardLibraryResult =
                client::command_typed(&credential, CommandCall::BoardLibrary { board }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&library)?);
            } else if library.pages.is_empty() && library.files.is_empty() {
                println!("Library is empty.");
            } else {
                for page in &library.pages {
                    println!(
                        "page  {}  v{}  {}",
                        page.id,
                        page.current_version,
                        escape_text(&page.title)
                    );
                }
                for file in &library.files {
                    println!(
                        "file  {}  {}B  {}  {}",
                        file.id,
                        file.size,
                        file.media_type,
                        escape_text(&file.name)
                    );
                }
            }
        }
        BoardCommand::Library {
            command: BoardLibraryCommand::Upload { board, file },
        } => {
            let uploaded = client::upload_file(&credential, board, &file).await?;
            println!(
                "Uploaded {} ({}, {} bytes) to Board {board}.",
                uploaded.id,
                escape_text(&uploaded.name),
                uploaded.size
            );
        }
        BoardCommand::Library {
            command: BoardLibraryCommand::Remove { board, file },
        } => {
            let removed: BoardFileDeleteResult =
                client::command_typed(&credential, CommandCall::BoardFileDelete { board, file })
                    .await?;
            println!(
                "Removed File {} from Board {}.",
                removed.file, removed.board
            );
        }
        BoardCommand::Canvas {
            command: BoardCanvasCommand::Read { board, json },
        } => {
            let shown: BoardView =
                client::command_typed(&credential, CommandCall::BoardShow { board }).await?;
            if json {
                let value = shown.canvas.as_ref().map_or_else(
                    || serde_json::json!({"revision": 0, "content": ""}),
                    |canvas| serde_json::json!(canvas),
                );
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else if let Some(canvas) = &shown.canvas {
                print!(
                    "{}",
                    super::chats::canvas_read_text(
                        &canvas.content,
                        std::io::stdout().is_terminal()
                    )
                );
            }
        }
        BoardCommand::Canvas {
            command:
                BoardCanvasCommand::Write {
                    board,
                    file,
                    expected_revision,
                },
        } => {
            let content = std::fs::read_to_string(&file)
                .with_context(|| format!("cannot read {}", file.display()))?;
            let expected_revision = if let Some(value) = expected_revision {
                value
            } else {
                let shown: BoardView =
                    client::command_typed(&credential, CommandCall::BoardShow { board }).await?;
                shown.canvas.map_or(0, |canvas| canvas.revision)
            };
            let saved: GroupCanvasSaveResult = client::command_typed(
                &credential,
                CommandCall::BoardCanvasSave {
                    board,
                    expected_revision,
                    content,
                },
            )
            .await?;
            println!("Saved Canvas at revision {}.", saved.canvas.revision);
        }
    }
    Ok(())
}

fn print_task(task: &TaskView) -> Result<()> {
    println!("{}  {}", task.task, task.state.as_str());
    Ok(())
}

fn print_row(task: &TaskView) -> Result<()> {
    println!(
        "{}  {}  owner {}",
        task.task,
        task.state.as_str(),
        task.owner
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_details_keep_every_board_field_at_the_top_level() {
        let view = BoardView {
            description: None,
            board: Id::new(),
            owner: Id::new(),
            name: "Launch".to_owned(),
            claimants: vec![Id::new()],
            tags: vec!["ops".to_owned()],
            created: neha::time::Timestamp::UNIX_EPOCH,
            standalone: true,
            members: Vec::new(),
            everyone: Some(GroupRole::Read),
            archived: false,
            canvas: None,
            canvas_present: Some(false),
            deleted_bots: Vec::new(),
        };
        let expected = serde_json::to_value(&view).unwrap();
        let mut shown = serde_json::to_value(BoardDetails {
            view,
            tasks: Default::default(),
        })
        .unwrap();
        let fields = shown.as_object_mut().unwrap();
        assert_eq!(fields.remove("tasks"), Some(serde_json::json!({})));
        assert_eq!(shown, expected);
    }
}
