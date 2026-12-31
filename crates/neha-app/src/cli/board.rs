//! The `neha task` and `neha board` command families.

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use neha::id::Id;
use neha::record::{GroupMemberRef, GroupRole};
use neha::surface::CommandCall;
use neha_record::state::{BoardView, TaskView};
use neha_space_api::responses::{
    BoardFileDeleteResult, BoardLibraryResult, BoardResult, BotBoardReadResult, BotContainerKind,
    BotTaskReadResult, BotTaskView, GroupCanvasSaveResult, TaskArchiveCompletedResult,
    TaskArchiveResult, TaskCreateResult, TaskPromoteResult, TaskStateResult, TaskUpdateResult,
};
use std::io::IsTerminal as _;

use super::escape_text;
use super::resolve::confirm_destructive;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum TaskCommand {
    /// Start a Task in a standalone Board or a Group Thread.
    Create {
        /// The Board or Group that owns the Task.
        #[arg(long = "board", visible_alias = "group", value_name = "ID")]
        group: Id,
        /// Optional concise readable title.
        #[arg(long)]
        title: Option<String>,
        /// The Task's first Message.
        text: String,
        /// Start the Task in Draft (Backlog shaping/alignment) instead of Ready.
        #[arg(long)]
        draft: bool,
        /// When --draft is set, start an immediate alignment Run without claiming.
        #[arg(long, requires = "draft")]
        start_run: bool,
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
        /// Optional concise readable title.
        #[arg(long)]
        title: Option<String>,
        /// Start the Task in Draft instead of Ready.
        #[arg(long)]
        draft: bool,
    },
    /// List Tasks you can read, optionally in one Group or Board.
    List {
        #[arg(long)]
        group: Option<Id>,
        #[arg(long, conflicts_with = "group")]
        board: Option<Id>,
        /// Filter by archive state: exclude, only, or include (default exclude).
        #[arg(long, value_name = "FILTER", value_parser = super::parse_archive_filter)]
        archived: Option<neha::surface::ArchiveFilter>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Get one Task; a Bot's shell pulls its Thread tail with it.
    Get {
        task: Id,
        /// How many Thread Messages a Bot's shell prints.
        #[arg(long)]
        tail: Option<usize>,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show one Task.
    Show {
        task: Id,
        /// Print the Task as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Cancel a Task and its active Run.
    Cancel { task: Id },
    /// Return a completed or failed Task to ready.
    Reopen { task: Id },
    /// Move a Task between states, optionally setting its title.
    SetState {
        task: Id,
        /// Target state (`draft`, `ready`, `in_progress`, or `blocked`).
        #[arg(value_parser = ["draft", "ready", "in_progress", "blocked"])]
        state: String,
        /// Optional updated title.
        #[arg(long)]
        title: Option<String>,
        /// Why the Task enters `blocked` (required for `blocked`).
        #[arg(long)]
        reason: Option<String>,
    },
    /// Explicitly mark a Task completed.
    Complete {
        task: Id,
        /// Optional short completion summary.
        #[arg(long)]
        summary: Option<String>,
    },
    /// Archive a completed or canceled Task.
    Archive { task: Id },
    /// Restore an archived Task.
    Unarchive { task: Id },
    /// Archive every archivable completed Task in a Group or Board.
    ArchiveCompleted { chat: Id },
    /// Change a Task's title, assignee, tags, or needs.
    Update {
        task: Id,
        /// Optional updated title.
        #[arg(long, conflicts_with = "clear_title")]
        title: Option<String>,
        /// Remove the current title.
        #[arg(long)]
        clear_title: bool,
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
        /// A one-line description of what the Board is for.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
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
        /// Print the Board list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Read the Board or Group a Bot's shell is bound to.
    Read {
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
        /// Leave the Canvas body out.
        #[arg(long)]
        no_canvas: bool,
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
    #[command(hide = true)]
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
        /// Its new one-line description.
        #[arg(long, value_name = "TEXT", conflicts_with = "clear_description")]
        description: Option<String>,
        /// Remove the Board's description.
        #[arg(long)]
        clear_description: bool,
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
    Delete {
        board: Id,
        /// Delete without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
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
        /// The Markdown file, when not named with --file.
        #[arg(
            required_unless_present = "named",
            conflicts_with = "named",
            value_name = "FILE"
        )]
        file: Option<std::path::PathBuf>,
        /// The Markdown file instead of the positional path.
        #[arg(long = "file", value_name = "PATH")]
        named: Option<std::path::PathBuf>,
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
        /// The File to upload, when not named with --file.
        #[arg(
            required_unless_present = "named",
            conflicts_with = "named",
            value_name = "FILE"
        )]
        file: Option<std::path::PathBuf>,
        /// The File to upload instead of the positional path.
        #[arg(long = "file", value_name = "PATH")]
        named: Option<std::path::PathBuf>,
    },
    /// Remove a File from the Board's Library.
    #[command(visible_alias = "delete")]
    Remove {
        board: Id,
        file: Id,
        /// Remove without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

pub(super) async fn task(command: TaskCommand) -> Result<()> {
    // A Bot's shell has no User credential; its read commands use the run
    // token and the Container it is bound to.
    if let Some(bot) = client::BotSession::from_env()? {
        match command {
            TaskCommand::List {
                group,
                board,
                archived,
                json,
            } => {
                if group.is_some() || board.is_some() {
                    bail!(
                        "a Bot's shell reads only its own Container; omit --group and --board, or use the Bot's built-in task_list or group_read tool in a 1:1 Chat"
                    );
                }
                if archived.is_some_and(|filter| filter != neha::surface::ArchiveFilter::Exclude) {
                    bail!(
                        "a Bot's shell lists only active Tasks; omit --archived or use --archived exclude"
                    );
                }
                let result = bot.task_list().await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&result)?);
                } else {
                    for task in &result.tasks {
                        print_bot_task_row(task);
                    }
                    if result.total > result.tasks.len() as u64 {
                        println!("showing {} of {} Tasks", result.tasks.len(), result.total);
                    }
                }
                return Ok(());
            }
            TaskCommand::Get { task, tail, json } => {
                let tail = bot_tail(tail);
                let result = bot.task_get(task, tail).await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&result)?);
                } else {
                    print_bot_task(&result, tail);
                }
                return Ok(());
            }
            _ => bail!(
                "a Bot's shell runs `neha task list [--json]` or `neha task get <task> [--tail N] [--json]`; archiving Tasks is a User action"
            ),
        }
    }
    let credential = Credential::load()?;
    match command {
        TaskCommand::Create {
            group,
            title,
            text,
            draft,
            start_run,
            bot,
            tags,
            needs,
        } => {
            let assignee = resolve_one_bot(&credential, bot.as_deref()).await?;
            let result: TaskCreateResult = client::command_typed(
                &credential,
                CommandCall::TaskCreate {
                    group,
                    title,
                    text,
                    state: draft.then_some(neha::record::TaskState::Draft),
                    start_run: start_run.then_some(true),
                    assignee,
                    tags,
                    needs,
                    file_ids: None,
                    source_chat: None,
                },
            )
            .await?;
            show_task(&credential, result.task).await?;
        }
        TaskCommand::Promote {
            message,
            board,
            title,
            draft,
        } => {
            let result: TaskPromoteResult = client::command_typed(
                &credential,
                CommandCall::TaskPromote {
                    message,
                    board,
                    title,
                    state: draft.then_some(neha::record::TaskState::Draft),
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
        TaskCommand::List {
            group,
            board,
            archived,
            json,
        } => {
            let result: Vec<TaskView> = client::command_typed(
                &credential,
                CommandCall::TaskList {
                    group,
                    board,
                    after_task: None,
                    limit: None,
                    archived,
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                for task in &result {
                    print_row(task)?;
                }
            }
        }
        TaskCommand::Get { task, tail, json } => {
            if tail.is_some() {
                bail!(
                    "`--tail` reads a Thread tail in a Bot's shell; `neha task show` prints the Task alone"
                );
            }
            let result: TaskView =
                client::command_typed(&credential, CommandCall::TaskShow { task }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print_task(&result)?;
            }
        }
        TaskCommand::Show { task, json } => {
            let result: TaskView =
                client::command_typed(&credential, CommandCall::TaskShow { task }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                print_task(&result)?;
            }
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
        TaskCommand::SetState {
            task,
            state,
            title,
            reason,
        } => {
            let state = match state.as_str() {
                "draft" => neha::record::TaskState::Draft,
                "ready" => neha::record::TaskState::Ready,
                "in_progress" => neha::record::TaskState::InProgress,
                "blocked" => neha::record::TaskState::Blocked,
                other => {
                    bail!("unsupported state {other}; use draft, ready, in_progress, or blocked")
                }
            };
            if state == neha::record::TaskState::Blocked && reason.is_none() {
                bail!("--reason is required with state `blocked`");
            }
            if reason.is_some() && state != neha::record::TaskState::Blocked {
                bail!("--reason is only valid with state `blocked`");
            }
            let _: TaskStateResult = client::command_typed(
                &credential,
                CommandCall::TaskSetState {
                    task,
                    state,
                    title,
                    reason,
                },
            )
            .await?;
            show_task(&credential, task).await?;
        }
        TaskCommand::Complete { task, summary } => {
            let _: TaskStateResult =
                client::command_typed(&credential, CommandCall::TaskComplete { task, summary })
                    .await?;
            show_task(&credential, task).await?;
        }
        TaskCommand::Archive { task } => {
            let _: TaskArchiveResult = client::command_typed(
                &credential,
                CommandCall::TaskArchive {
                    task,
                    archived: true,
                },
            )
            .await?;
            show_task(&credential, task).await?;
        }
        TaskCommand::Unarchive { task } => {
            let _: TaskArchiveResult = client::command_typed(
                &credential,
                CommandCall::TaskArchive {
                    task,
                    archived: false,
                },
            )
            .await?;
            show_task(&credential, task).await?;
        }
        TaskCommand::ArchiveCompleted { chat } => {
            let result: TaskArchiveCompletedResult =
                client::command_typed(&credential, CommandCall::TaskArchiveCompleted { chat })
                    .await?;
            println!(
                "Archived {} completed Task{} in {chat}.",
                result.archived.len(),
                if result.archived.len() == 1 { "" } else { "s" }
            );
            for skip in &result.skipped {
                println!("Skipped {}: {}", skip.task, escape_text(&skip.reason));
            }
        }
        TaskCommand::Update {
            task,
            title,
            clear_title,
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
                    title,
                    clear_title: clear_title.then_some(true),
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
    if let Some(description) = &board.description {
        println!("  description: {}", escape_text(description));
    }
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

/// Prints the Board or Group a Bot's shell pulled with `neha board read`.
fn print_bot_board(result: &BotBoardReadResult) {
    let kind = match result.container {
        BotContainerKind::Group => "Group",
        BotContainerKind::Board => "Board",
    };
    println!("{kind} {}  {}", result.id, escape_text(&result.name));
    if let Some(description) = &result.description {
        println!("  description: {}", escape_text(description));
    }
    println!("  owner: {}", result.owner);
    println!("  archived: {}", result.archived);
    if let Some(canvas) = &result.canvas {
        println!("  Canvas: revision {}", canvas.revision);
    }
    for page in &result.library.pages {
        println!(
            "  page {}  v{}  {}",
            page.id,
            page.current_version,
            escape_text(&page.title)
        );
    }
    for file in &result.library.files {
        println!(
            "  file {}  {}B  {}  {}",
            file.id,
            file.size,
            file.media_type,
            escape_text(&file.name)
        );
    }
    if let Some(canvas) = &result.canvas
        && !canvas.content.trim().is_empty()
    {
        println!();
        println!(
            "{}",
            super::chats::canvas_read_text(&canvas.content, std::io::stdout().is_terminal())
        );
    }
}

pub(super) async fn board(command: BoardCommand) -> Result<()> {
    // A Bot's shell has no User credential; `board read` pulls its own
    // Container through the run token instead.
    if let BoardCommand::Read { json, no_canvas } = command {
        let Some(bot) = client::BotSession::from_env()? else {
            bail!(
                "`neha board read` reads the Board or Group a Bot's shell is bound to; use `neha board show <id>`"
            );
        };
        let result = bot.board_read(!no_canvas).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&result)?);
        } else {
            print_bot_board(&result);
        }
        return Ok(());
    }
    let credential = Credential::load()?;
    match command {
        BoardCommand::Create {
            name,
            named,
            description,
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
                    description,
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
        BoardCommand::List { archived, json } => {
            let result: Vec<BoardView> =
                client::command_typed(&credential, CommandCall::BoardList { archived }).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            for board in &result {
                println!(
                    "{}  {}  {} claimant(s){}",
                    board.board,
                    escape_text(&board.name),
                    board.claimants.len(),
                    board
                        .description
                        .as_deref()
                        .map_or_else(String::new, |description| format!(
                            "  {}",
                            escape_text(description)
                        ))
                );
            }
        }
        BoardCommand::Read { .. } => bail!("`neha board read` returns above"),
        BoardCommand::Show { board, json } => {
            let result: BoardView =
                client::command_typed(&credential, CommandCall::BoardShow { board }).await?;
            let tasks: Vec<TaskView> = client::command_typed(
                &credential,
                CommandCall::TaskList {
                    group: None,
                    board: Some(board),
                    after_task: None,
                    limit: None,
                    archived: None,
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
            description,
            clear_description,
            bots,
            tags,
            clear_bots,
            clear_tags,
        } => {
            validate_board_update(
                name.as_deref(),
                description.as_deref(),
                clear_description,
                &bots,
                &tags,
                clear_bots,
                clear_tags,
            )?;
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
                    description,
                    clear_description,
                    board,
                    name,
                    claimants,
                    tags,
                },
            )
            .await?;
            println!("Updated Board {board}.");
        }
        BoardCommand::Delete { board, yes } => {
            confirm_destructive(yes, &format!("Delete Board {board}?"))?;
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
            let library: BoardLibraryResult = client::command_typed(
                &credential,
                CommandCall::BoardLibrary {
                    board,
                    pages_cursor: None,
                    files_cursor: None,
                    limit: None,
                },
            )
            .await?;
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
            command: BoardLibraryCommand::Upload { board, file, named },
        } => {
            let file = file
                .or(named)
                .context("a Library upload needs a file: --file <path> or one positional path")?;
            let uploaded = client::upload_file(&credential, board, &file).await?;
            println!(
                "Uploaded {} ({}, {} bytes) to Board {board}.",
                uploaded.id,
                escape_text(&uploaded.name),
                uploaded.size
            );
        }
        BoardCommand::Library {
            command: BoardLibraryCommand::Remove { board, file, yes },
        } => {
            confirm_destructive(yes, &format!("Remove File {file} from Board {board}?"))?;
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
                    named,
                    expected_revision,
                },
        } => {
            let file = file.or(named).context(
                "a Canvas write needs a Markdown file: --file <path> or one positional path",
            )?;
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

/// Validates `neha board update` options before sending any command to the Space.
fn validate_board_update(
    name: Option<&str>,
    description: Option<&str>,
    clear_description: bool,
    bots: &[String],
    tags: &[String],
    clear_bots: bool,
    clear_tags: bool,
) -> Result<()> {
    if name.is_none()
        && bots.is_empty()
        && !clear_bots
        && tags.is_empty()
        && !clear_tags
        && description.is_none()
        && !clear_description
    {
        bail!(
            "a Board update names --name, --description, --clear-description, --claimant, --clear-bots, --tag, or --clear-tags"
        );
    }
    if clear_bots && !bots.is_empty() {
        bail!("--clear-bots and --bot cannot be combined");
    }
    if clear_tags && !tags.is_empty() {
        bail!("--clear-tags and --tag cannot be combined");
    }
    if description.is_some() && clear_description {
        bail!("--description and --clear-description cannot be combined");
    }
    Ok(())
}

fn print_task(task: &TaskView) -> Result<()> {
    println!("{}  {}", task.task, task.state.as_str());
    if let Some(reason) = &task.state_reason {
        println!("  reason: {}", escape_text(reason));
    }
    if let Some(history) = &task.state_history {
        for transition in history {
            let from = transition
                .from
                .map(|state| state.as_str())
                .unwrap_or("none");
            let source = match transition.source {
                neha::record::TaskTransitionSource::Runtime => "runtime",
                neha::record::TaskTransitionSource::Bot => "bot",
                neha::record::TaskTransitionSource::User => "user",
            };
            let mut line = format!(
                "  {} {} -> {} ({source})",
                transition.seq.as_i64(),
                from,
                transition.to.as_str()
            );
            if let Some(reason) = &transition.reason {
                line.push_str(&format!(": {}", escape_text(reason)));
            }
            println!("{line}");
        }
    }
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

/// The Task Thread tail a Bot's pull asks for.
fn bot_tail(tail: Option<usize>) -> usize {
    tail.unwrap_or(20).clamp(1, 100)
}

fn print_bot_task_row(task: &BotTaskView) {
    let mut line = format!(
        "{}  {}  owner {}",
        task.task,
        task.state.as_str(),
        task.owner
    );
    if let Some(assignee) = task.assignee {
        line.push_str(&format!("  assignee {assignee}"));
    }
    if !task.tags.is_empty() {
        let tags = task
            .tags
            .iter()
            .map(|tag| escape_text(tag))
            .collect::<Vec<_>>();
        line.push_str(&format!("  tags {}", tags.join(", ")));
    }
    if !task.needs.is_empty() {
        let needs = task
            .needs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        line.push_str(&format!("  needs {}", needs.join(", ")));
    }
    println!("{line}");
}

/// Prints one Task and the Thread tail a Bot's shell pulled with it.
fn print_bot_task(result: &BotTaskReadResult, tail: usize) {
    let task = &result.task;
    println!("{}  {}", task.task, task.state.as_str());
    println!("  owner: {}", task.owner);
    println!("  thread: {}", task.thread);
    if let Some(assignee) = task.assignee {
        println!("  assignee: {assignee}");
    }
    if let Some(claimed_by) = task.claimed_by {
        println!("  claimed by: {claimed_by}");
    }
    if !task.tags.is_empty() {
        let tags = task
            .tags
            .iter()
            .map(|tag| escape_text(tag))
            .collect::<Vec<_>>();
        println!("  tags: {}", tags.join(", "));
    }
    if !task.needs.is_empty() {
        let needs = task
            .needs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        println!("  needs: {}", needs.join(", "));
    }
    for row in super::chats::group_read_rows(&result.messages) {
        println!("{row}");
    }
    if let Some(notice) =
        super::chats::truncation_notice(result.truncated, result.messages.len(), tail)
    {
        println!("{notice}");
    }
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
            has_archived_tasks: None,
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

    #[test]
    fn board_update_validation_refuses_empty_and_conflicting_changes() {
        let empty = validate_board_update(None, None, false, &[], &[], false, false)
            .unwrap_err()
            .to_string();
        assert!(empty.contains("a Board update names"), "{empty}");

        let bot_conflict =
            validate_board_update(None, None, false, &["ada".to_owned()], &[], true, false)
                .unwrap_err()
                .to_string();
        assert!(bot_conflict.contains("--clear-bots"), "{bot_conflict}");

        let tag_conflict =
            validate_board_update(None, None, false, &[], &["ops".to_owned()], false, true)
                .unwrap_err()
                .to_string();
        assert!(tag_conflict.contains("--clear-tags"), "{tag_conflict}");

        let desc_conflict =
            validate_board_update(None, Some("summary"), true, &[], &[], false, false)
                .unwrap_err()
                .to_string();
        assert!(
            desc_conflict.contains("--clear-description"),
            "{desc_conflict}"
        );

        validate_board_update(None, None, true, &[], &[], false, false).unwrap();
    }
}
