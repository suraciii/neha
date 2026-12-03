//! The `neha task` and `neha board` command families.

use anyhow::{Context as _, Result};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::CommandCall;
use serde_json::Value;

use super::id_of;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum TaskCommand {
    /// Create a Task on a new Group Thread root.
    Create {
        /// The Group that owns the Task.
        #[arg(long)]
        group: Id,
        /// The Task's first Message.
        text: String,
        /// The Bot the Task is assigned to.
        #[arg(long)]
        bot: Option<Id>,
        /// A label the Board can filter by; repeat for more.
        #[arg(long = "tag")]
        tags: Vec<String>,
        /// A Task that must complete first; repeat for more.
        #[arg(long = "needs")]
        needs: Vec<Id>,
    },
    /// Promote an existing Group Thread root to a Task.
    Promote { message: Id },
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
        bot: Option<Id>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long = "needs")]
        needs: Vec<Id>,
    },
}

#[derive(Subcommand)]
pub(super) enum BoardCommand {
    /// Create a Board of claimant Bots and tag filters.
    Create {
        name: String,
        #[arg(long = "bot")]
        bots: Vec<Id>,
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// List the Boards you own.
    List,
    /// Show one Board.
    Show { board: Id },
    /// Change a Board's name, claimants, or tags.
    Update {
        board: Id,
        #[arg(long)]
        name: Option<String>,
        #[arg(long = "bot")]
        bots: Vec<Id>,
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// Delete a Board.
    Delete { board: Id },
    /// Attach a Board to a Group.
    Attach { group: Id, board: Id },
    /// Detach the Board from a Group.
    Detach { group: Id },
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
            let result = client::command(
                &credential,
                CommandCall::TaskCreate {
                    group,
                    text,
                    assignee: bot,
                    tags,
                    needs,
                },
            )
            .await?;
            print_task(&result)?;
        }
        TaskCommand::Promote { message } => {
            let result = client::command(&credential, CommandCall::TaskPromote { message }).await?;
            print_task(&result)?;
        }
        TaskCommand::List { group, board } => {
            let result =
                client::command(&credential, CommandCall::TaskList { group, board }).await?;
            let tasks = result.as_array().context("no Tasks in the answer")?;
            for task in tasks {
                print_row(task)?;
            }
        }
        TaskCommand::Show { task } => {
            let result = client::command(&credential, CommandCall::TaskShow { task }).await?;
            print_task(&result)?;
        }
        TaskCommand::Cancel { task } => {
            let result = client::command(&credential, CommandCall::TaskCancel { task }).await?;
            print_task(&result)?;
        }
        TaskCommand::Reopen { task } => {
            let result = client::command(&credential, CommandCall::TaskReopen { task }).await?;
            print_task(&result)?;
        }
        TaskCommand::Update {
            task,
            bot,
            tags,
            needs,
        } => {
            let result = client::command(
                &credential,
                CommandCall::TaskUpdate {
                    task,
                    assignee: bot,
                    tags: if tags.is_empty() { None } else { Some(tags) },
                    needs: if needs.is_empty() { None } else { Some(needs) },
                },
            )
            .await?;
            print_task(&result)?;
        }
    }
    Ok(())
}

pub(super) async fn board(command: BoardCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        BoardCommand::Create { name, bots, tags } => {
            let result = client::command(
                &credential,
                CommandCall::BoardCreate {
                    name,
                    claimants: bots,
                    tags,
                },
            )
            .await?;
            println!("Created Board {}.", id_of(&result, "board")?);
        }
        BoardCommand::List => {
            let result = client::command(&credential, CommandCall::BoardList).await?;
            for board in result.as_array().context("no Boards in the answer")? {
                println!(
                    "{}  {}  {} claimant(s)",
                    id_of(board, "board")?,
                    board.get("name").and_then(Value::as_str).unwrap_or(""),
                    board
                        .get("claimants")
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len)
                );
            }
        }
        BoardCommand::Show { board } => {
            let result = client::command(&credential, CommandCall::BoardShow { board }).await?;
            println!(
                "{}  {}  {} claimant(s)",
                id_of(&result, "board")?,
                result.get("name").and_then(Value::as_str).unwrap_or(""),
                result
                    .get("claimants")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len)
            );
        }
        BoardCommand::Update {
            board,
            name,
            bots,
            tags,
        } => {
            client::command(
                &credential,
                CommandCall::BoardUpdate {
                    board,
                    name,
                    claimants: if bots.is_empty() { None } else { Some(bots) },
                    tags: if tags.is_empty() { None } else { Some(tags) },
                },
            )
            .await?;
            println!("Updated Board {board}.");
        }
        BoardCommand::Delete { board } => {
            client::command(&credential, CommandCall::BoardDelete { board }).await?;
            println!("Deleted Board {board}.");
        }
        BoardCommand::Attach { group, board } => {
            client::command(
                &credential,
                CommandCall::GroupBoardSet {
                    group,
                    board: Some(board),
                },
            )
            .await?;
            println!("Attached Board {board} to Group {group}.");
        }
        BoardCommand::Detach { group } => {
            client::command(
                &credential,
                CommandCall::GroupBoardSet { group, board: None },
            )
            .await?;
            println!("Detached the Board from Group {group}.");
        }
    }
    Ok(())
}

fn print_task(task: &Value) -> Result<()> {
    let id = id_of(task, "task")?;
    let state = task
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    println!("{id}  {state}");
    Ok(())
}

fn print_row(task: &Value) -> Result<()> {
    let id = id_of(task, "task")?;
    let state = task
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let owner = task.get("owner").and_then(Value::as_str).unwrap_or("");
    println!("{id}  {state}  owner {owner}");
    Ok(())
}
