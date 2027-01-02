//! The `neha bot` command family.

use std::io::{BufRead, IsTerminal as _, Write};
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::folder::PathStyle;
use neha::id::Id;
use neha::surface::{
    BotComputer, BotCreate, BotPicture, BotResponseMode, BotSharing, BotUpdate, CommandCall,
    ThinkingLevel,
};
use neha_record::state::BotView;
use neha_space_api::responses::{
    BotCreateResult, BotDeleteResult, BotListEntry, BotMcpCredentialResult, BotMcpResult,
    BotMoveResult, BotSharingResult, BotShowResult, BotSkillResult, BotUpdateResult,
    MemoryListResult, MemoryRemoveResult, MemorySaveResult,
};

use super::resolve::{read_secret, resolve_bot, resolve_computer, resolve_mcp, resolve_skill};
use super::{parse_thinking, visible_text};
use crate::client;
use crate::client::Credential;

mod access;
mod memory;
mod share_link;
mod sharing;
mod template;

use access::{is_native_local, print_shown_access, write_access};
use memory::{MemoryCommand, memory_rows};
use neha::memory::MemoryScope;
use share_link::ShareLinkCommand;
use sharing::{
    named_sharing_access, shared_access, sharing_label, sharing_line, space_users, unshared_access,
};
use template::ImportTemplate;
pub(super) use template::TemplateCommand;

#[derive(Subcommand)]
pub(super) enum BotCommand {
    /// Create a Bot with its own Chat and Computer.
    Create {
        /// The Bot's name.
        name: String,
        /// Where the Bot works: local, hosted, or a Computer id.
        ///
        /// The owner's Space Computer when omitted; `hosted` creates a new
        /// exclusive Hosted Computer, and an id names an existing Computer.
        #[arg(long, value_name = "LOCAL|HOSTED|ID")]
        computer: Option<String>,
        /// The Bot's thinking level: off, minimal, low, medium, high, or max.
        #[arg(long, value_parser = parse_thinking)]
        thinking: Option<ThinkingLevel>,
        /// The Model the Bot uses; defaults to the Space's default Model.
        #[arg(long)]
        model: Option<Id>,
        /// Lasting instructions the Bot carries in every conversation.
        #[arg(long, value_name = "TEXT")]
        instructions: Option<String>,
        /// A one-line description of what the Bot does.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
    },
    /// Change your Bot's Model, thinking level, instructions, description,
    /// response mode, or picture.
    ///
    /// Space management belongs to your built-in Primary Bot, which cannot
    /// be changed.
    Set {
        /// The Bot identifier or exact name.
        bot: String,
        /// The Model the Bot uses.
        #[arg(long)]
        model: Option<Id>,
        /// The Bot's thinking level: off, minimal, low, medium, high, or max.
        #[arg(long, value_parser = parse_thinking)]
        thinking: Option<ThinkingLevel>,
        /// Use the Space's default Model again.
        #[arg(long)]
        reset_model: bool,
        /// Use the Space's default thinking level again.
        #[arg(long)]
        reset_thinking: bool,
        /// Lasting instructions the Bot carries in every conversation.
        #[arg(long, value_name = "TEXT")]
        instructions: Option<String>,
        /// Remove the Bot's instructions.
        #[arg(long)]
        clear_instructions: bool,
        /// A one-line description of what the Bot does.
        #[arg(long, value_name = "TEXT", conflicts_with = "clear_description")]
        description: Option<String>,
        /// Remove the Bot's description.
        #[arg(long)]
        clear_description: bool,
        /// How the Bot answers in Groups: `mentions` (only when addressed) or `all`.
        #[arg(long, value_name = "mentions|all", value_parser = parse_response_mode)]
        response_mode: Option<BotResponseMode>,
        /// Avatar picture spec (e.g. `vermilion`, `gummy:amber`, `cat-coats:b1`, `cat-ears:a1:orange`, `grokbot:round:left:cyan`, `pixel-guild:c1:a`, or JSON).
        #[arg(long, value_name = "SPEC", value_parser = parse_bot_picture)]
        picture: Option<BotPicture>,
    },
    /// Show your built-in Primary Bot.
    Primary,
    /// Move your Bot to another Computer you own.
    Move {
        /// The Bot identifier or exact name.
        bot: String,
        /// The Computer it should work on (id or exact name).
        #[arg(long)]
        computer: String,
    },
    /// Rename your Bot.
    Rename {
        /// The Bot identifier or exact name.
        bot: String,
        /// Its new name.
        name: String,
    },
    /// Show your Bot's file access.
    Access {
        /// The Bot identifier or exact name.
        bot: String,
    },
    /// Let other Users of the Space use your Bot.
    Share {
        /// The Bot identifier or exact name.
        bot: String,
        /// Let every User of the Space use the Bot.
        #[arg(long)]
        everyone: bool,
        /// A User who may use the Bot: a display name or an identifier. Repeat
        /// the option to name more than one.
        #[arg(long = "user", value_name = "USER")]
        users: Vec<String>,
    },
    /// Take your Bot back to its owner alone, or take named Users out of it.
    Unshare {
        /// The Bot identifier or exact name.
        bot: String,
        /// The User to take out of the named list; repeat the option to take
        /// more than one. Without it the Bot goes back to its owner alone.
        #[arg(long = "user", value_name = "USER")]
        users: Vec<String>,
    },
    /// Show your Bot, its Chat, and its Computer.
    Show {
        /// The Bot identifier or exact name.
        bot: String,
        /// Print the Bot details as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Delete your Bot after confirmation.
    Delete {
        /// The Bot identifier or exact name.
        bot: String,
        /// Delete without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Show your Bot's memory, or remove one of its entries.
    Memory {
        /// The Bot identifier; `remove` names the Bot instead.
        bot: Option<Id>,
        #[command(subcommand)]
        command: Option<MemoryCommand>,
    },
    /// List your Bots.
    List {
        /// Print the Bot list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Give your Bot a skill, or take one away.
    Skill {
        #[command(subcommand)]
        command: BotSkillCommand,
    },
    /// Give your Bot an MCP server, or take one away.
    Mcp {
        #[command(subcommand)]
        command: BotMcpCommand,
    },
    /// Export a Bot as a shareable `.neha-bot` template file.
    Template {
        #[command(subcommand)]
        command: TemplateCommand,
    },
    /// Create, inspect, or revoke a 24-hour temporary chat link for a Bot.
    ShareLink {
        #[command(subcommand)]
        command: ShareLinkCommand,
    },
    /// Import a Bot from a `.neha-bot` template file or a public template link.
    Import {
        /// The `.neha-bot` template file or public template link to import.
        file: String,
        /// The new Bot's name; defaults to the template's name.
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// The Computer the new Bot works on (id or exact name); defaults to the
        /// offered Computer, like `neha bot create`.
        #[arg(long, value_name = "COMPUTER")]
        computer: Option<String>,
        /// Import without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub(super) enum BotSkillCommand {
    /// Give a Bot a skill.
    Enable {
        /// The Bot identifier or exact name.
        bot: String,
        /// The skill identifier or exact name.
        skill: String,
    },
    /// Take a skill away from a Bot.
    Disable {
        /// The Bot identifier or exact name.
        bot: String,
        /// The skill identifier or exact name.
        skill: String,
    },
}

#[derive(Subcommand)]
pub(super) enum BotMcpCommand {
    /// Give a Bot the tools of an MCP server.
    Enable {
        /// The Bot identifier or exact name.
        bot: String,
        /// The MCP server identifier or exact name.
        server: String,
    },
    /// Take an MCP server's tools away from a Bot.
    Disable {
        /// The Bot identifier or exact name.
        bot: String,
        /// The MCP server identifier or exact name.
        server: String,
    },
    /// Configure or clear the Bot's own credential for an MCP server.
    Credential {
        #[command(subcommand)]
        command: BotMcpCredentialCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum BotMcpCredentialCommand {
    /// Configure the Bot's own bearer token for one enabled Space MCP server.
    ///
    /// Reads the token from `--token-stdin`, `--token-file`, `NEHA_MCP_TOKEN`,
    /// or a hidden terminal prompt; it is never an argument.
    Set {
        /// The Bot identifier or exact name.
        bot: String,
        /// The MCP server identifier or exact name.
        server: String,
        /// Read the Bot token from stdin.
        #[arg(long, conflicts_with = "token_file")]
        token_stdin: bool,
        /// Read the Bot token from a file.
        #[arg(long, value_name = "PATH", conflicts_with = "token_stdin")]
        token_file: Option<PathBuf>,
    },
    /// Clear the Bot's own credential for one MCP server.
    Clear {
        /// The Bot identifier or exact name.
        bot: String,
        /// The MCP server identifier or exact name.
        server: String,
    },
}

/// A Bot update that changes nothing yet, for a caller to name its one change.
fn access_update(bot: Id) -> BotUpdate {
    BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot,
        computer: None,
        name: None,
        reset_model: false,
        reset_thinking: false,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove: None,
        model: None,
        thinking: None,
        response_mode: None,
        instructions: None,
        clear_instructions: false,
    }
}

/// Whether the saved account owns the Bot an answer carries.
pub(super) fn owns_bot(credential: &Credential, bot: &BotView) -> bool {
    bot.owner == credential.account.id
}

/// Prints what Bot deletion removes and asks the Owner to confirm it.
///
/// `--yes` is the explicit answer for a script. A terminal must type `yes`;
/// closing the input or answering anything else leaves the Bot in place.
pub(super) fn confirm_bot_delete(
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
            "Bot deletion is not confirmed: stdin is not a terminal; pass --yes to delete without a prompt"
        );
    }
    writeln!(
        output,
        "Delete Bot {bot}? Its private Chats, Pages, and details are removed."
    )?;
    write!(output, "Type yes to confirm: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 || answer.trim() != "yes" {
        bail!("Bot deletion is not confirmed: answer yes to delete it");
    }

    Ok(())
}

pub(super) async fn run(command: BotCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        BotCommand::Create {
            name,
            computer,
            thinking,
            model,
            instructions,
            description,
        } => {
            create(
                &credential,
                name,
                computer,
                thinking,
                model,
                instructions,
                description,
            )
            .await?
        }
        BotCommand::Set {
            bot,
            model,
            thinking,
            reset_model,
            reset_thinking,
            instructions,
            clear_instructions,
            description,
            clear_description,
            response_mode,
            picture,
        } => {
            let bot = resolve_bot(&credential, &bot).await?;
            set(
                &credential,
                SetBot {
                    bot,
                    model,
                    thinking,
                    reset_model,
                    reset_thinking,
                    instructions,
                    clear_instructions,
                    description,
                    clear_description,
                    response_mode,
                    picture,
                },
            )
            .await?
        }
        BotCommand::Primary => primary(&credential).await?,
        BotCommand::Move { bot, computer } => {
            let bot = resolve_bot(&credential, &bot).await?;
            let computer = resolve_computer(&credential, &computer).await?;
            move_bot(&credential, bot, computer).await?
        }
        BotCommand::Rename { bot, name } => {
            let bot = resolve_bot(&credential, &bot).await?;
            rename(&credential, bot, name).await?
        }
        BotCommand::Access { bot } => {
            let bot = resolve_bot(&credential, &bot).await?;
            access(&credential, bot).await?
        }
        BotCommand::Share {
            bot,
            everyone,
            users,
        } => {
            let bot = resolve_bot(&credential, &bot).await?;
            share(&credential, bot, everyone, users).await?
        }
        BotCommand::Unshare { bot, users } => {
            let bot = resolve_bot(&credential, &bot).await?;
            unshare(&credential, bot, users).await?
        }
        BotCommand::Show { bot, json } => {
            let bot = resolve_bot(&credential, &bot).await?;
            show(&credential, bot, json).await?
        }
        BotCommand::Delete { bot, yes } => {
            let bot = resolve_bot(&credential, &bot).await?;
            delete(&credential, bot, yes).await?
        }
        BotCommand::Memory { bot, command } => memory(&credential, bot, command).await?,
        BotCommand::List { json } => list(&credential, json).await?,
        BotCommand::Skill { command } => bot_skill(command).await?,
        BotCommand::Mcp { command } => bot_mcp(command).await?,
        BotCommand::Template { command } => template::run(&credential, command).await?,
        BotCommand::ShareLink { command } => share_link::run(&credential, command).await?,
        BotCommand::Import {
            file,
            name,
            computer,
            yes,
        } => {
            template::import(
                &credential,
                ImportTemplate {
                    file,
                    name,
                    computer,
                    yes,
                },
            )
            .await?;
        }
    }

    Ok(())
}

/// Creates a Bot and prints its Chat and Computer.
#[allow(clippy::too_many_arguments)]
async fn create(
    credential: &Credential,
    name: String,
    computer: Option<String>,
    thinking: Option<ThinkingLevel>,
    model: Option<Id>,
    instructions: Option<String>,
    description: Option<String>,
) -> Result<()> {
    let computer = computer.as_deref().map(parse_bot_computer).transpose()?;
    let result: BotCreateResult = client::command_typed(
        credential,
        CommandCall::BotCreate(BotCreate {
            description,
            name: name.clone(),
            computer,
            thinking,
            model,
            picture: None,
            instructions,
        }),
    )
    .await?;
    println!("Created Bot {} ({name}).", result.bot.id);
    println!("  Chat: {}", result.chat.id);
    println!("  Computer: {}", result.computer.id);
    let folder = result
        .bot
        .working_dir
        .clone()
        .unwrap_or_else(|| result.bot.id.to_string());
    if let Some(workspace) = bot_workspace(
        &folder,
        &result.computer.kind,
        &result.computer.working_dir,
        result.computer.path_style,
    ) {
        println!("  Working directory: {}", visible_text(&workspace));
    }
    println!(
        "Say hello with: neha chat send --bot {} \"hello\"",
        result.bot.id
    );

    Ok(())
}

/// The one change a `bot set` asks for.
struct SetBot {
    bot: Id,
    model: Option<Id>,
    thinking: Option<ThinkingLevel>,
    reset_model: bool,
    reset_thinking: bool,
    instructions: Option<String>,
    clear_instructions: bool,
    description: Option<String>,
    clear_description: bool,
    response_mode: Option<BotResponseMode>,
    picture: Option<BotPicture>,
}

/// Updates a Bot and prints what changed.
async fn set(credential: &Credential, arguments: SetBot) -> Result<()> {
    let SetBot {
        bot,
        model,
        thinking,
        reset_model,
        reset_thinking,
        instructions,
        clear_instructions,
        description,
        clear_description,
        response_mode,
        picture,
    } = arguments;
    if model.is_none()
        && thinking.is_none()
        && !reset_model
        && !reset_thinking
        && instructions.is_none()
        && !clear_instructions
        && description.is_none()
        && !clear_description
        && response_mode.is_none()
        && picture.is_none()
    {
        bail!(
            "a Bot update names --model, --thinking, --reset-model, --reset-thinking, --instructions, --clear-instructions, --description, --clear-description, --response-mode, or --picture"
        );
    }
    if instructions.is_some() && clear_instructions {
        bail!("a Bot update sets or clears its instructions, not both");
    }
    if description.is_some() && clear_description {
        bail!("a Bot update sets or clears its description, not both");
    }
    let result: BotUpdateResult = client::command_typed(
        credential,
        CommandCall::BotUpdate(BotUpdate {
            description,
            clear_description,
            model,
            thinking,
            reset_model,
            reset_thinking,
            instructions,
            clear_instructions,
            response_mode,
            picture,
            ..access_update(bot)
        }),
    )
    .await?;
    println!("Updated Bot {}.", result.bot.id);
    match result.bot.model {
        Some(model) => println!("  model: {model}"),
        None if reset_model => println!("  model: Space default"),
        None => {}
    }
    match result.bot.thinking {
        Some(thinking) => println!("  thinking: {}", thinking.as_str()),
        None if reset_thinking => println!("  thinking: Space default"),
        None => {}
    }
    if response_mode.is_some() {
        println!(
            "  response mode: {}",
            response_mode_label(result.bot.response_mode)
        );
    }
    if picture.is_some()
        && let Some(picture) = result.bot.picture
    {
        println!("  picture: {}", format_bot_picture(&picture));
    }
    if let Some(instructions) = result.bot.instructions.as_deref() {
        println!("  instructions: {instructions}");
    } else if clear_instructions {
        println!("  instructions: cleared");
    }
    if let Some(description) = result.bot.description.as_deref() {
        println!("  description: {description}");
    } else if clear_description {
        println!("  description: cleared");
    }

    Ok(())
}

/// Shows the built-in Primary Bot.
async fn primary(credential: &Credential) -> Result<()> {
    let bots: Vec<BotListEntry> = client::command_typed(credential, CommandCall::BotList).await?;
    match bots.iter().find(|bot| bot.primary == Some(true)) {
        Some(bot) => println!(
            "Primary Bot: {} ({})",
            bot.bot.id,
            visible_text(&bot.bot.name)
        ),
        None => println!("No Primary Bot."),
    }

    Ok(())
}

/// Moves a Bot to another Computer.
async fn move_bot(credential: &Credential, bot: Id, computer: Id) -> Result<()> {
    let result: BotMoveResult =
        client::command_typed(credential, CommandCall::BotMove { bot, computer }).await?;
    println!(
        "Bot {} ({}) now works on Computer {} ({}, online: {}).",
        result.bot.id,
        visible_text(&result.bot.name),
        result.to.id,
        result.to.kind,
        result.to.online,
    );

    Ok(())
}

/// Renames a Bot.
async fn rename(credential: &Credential, bot: Id, name: String) -> Result<()> {
    let result: BotUpdateResult = client::command_typed(
        credential,
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            name: Some(name),
            ..access_update(bot)
        }),
    )
    .await?;
    println!(
        "Renamed Bot {} to {}.",
        result.bot.id,
        visible_text(&result.bot.name)
    );

    Ok(())
}

/// Prints a Bot's file access.
async fn access(credential: &Credential, bot: Id) -> Result<()> {
    let shown: BotShowResult =
        client::command_typed(credential, CommandCall::BotShow { bot }).await?;
    print_shown_access(credential, &shown)?;

    Ok(())
}

/// Shares a Bot and prints its sharing.
async fn share(credential: &Credential, bot: Id, everyone: bool, users: Vec<String>) -> Result<()> {
    let access = shared_access(credential, everyone, &users).await?;
    let result: BotSharingResult = client::command_typed(
        credential,
        CommandCall::BotSharing(BotSharing { bot, access }),
    )
    .await?;
    println!(
        "Sharing {} ({}): {}",
        result.bot.bot.id,
        visible_text(&result.bot.bot.name),
        sharing_line(credential, &result.bot.bot.access).await?
    );

    Ok(())
}

/// Unshares a Bot and prints its sharing.
async fn unshare(credential: &Credential, bot: Id, users: Vec<String>) -> Result<()> {
    let access = unshared_access(credential, bot, &users).await?;
    let result: BotSharingResult = client::command_typed(
        credential,
        CommandCall::BotSharing(BotSharing { bot, access }),
    )
    .await?;
    println!(
        "Sharing {} ({}): {}",
        result.bot.bot.id,
        visible_text(&result.bot.bot.name),
        sharing_line(credential, &result.bot.bot.access).await?
    );

    Ok(())
}

/// Shows a Bot: its Chat, Computer, access, sharing, and choices.
async fn show(credential: &Credential, bot: Id, json: bool) -> Result<()> {
    let result: BotShowResult =
        client::command_typed(credential, CommandCall::BotShow { bot }).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
        return Ok(());
    }
    let view = &result.bot.bot;
    println!("Bot {} ({})", view.id, visible_text(&view.name));
    // A User the Bot allows may have no Chat with it yet; the owner
    // always has one.
    let chat = result
        .chat
        .as_ref()
        .map_or_else(|| "-".to_owned(), |chat| chat.id.to_string());
    println!("  Chat: {chat}");
    println!(
        "  Computer: {} ({}, online: {})",
        result.computer.id,
        computer_kind_label(&result.computer.kind),
        result.computer.online
    );
    if !view.granted_computers.is_empty() {
        let ids: Vec<String> = view
            .granted_computers
            .iter()
            .map(ToString::to_string)
            .collect();
        println!(
            "  Granted Computers: {} (private Chat only)",
            ids.join(", ")
        );
    }
    let folder = view.effective_workspace_dir();
    if let Some(workspace) = bot_workspace(
        &folder,
        &result.computer.kind,
        &result.computer.working_dir,
        result.computer.path_style,
    ) {
        println!("  Working directory: {}", visible_text(&workspace));
    }
    // `bot access` prints the same lines. The Space hides another
    // User's file access, so the panel says whose it is instead.
    if owns_bot(credential, view) {
        write_access(
            &mut std::io::stdout().lock(),
            view,
            is_native_local(&result.computer.kind, result.computer.sandboxed),
        )?;
    } else {
        println!("  file access: the owner's");
    }
    println!(
        "  sharing: {}",
        sharing_line(credential, &view.access).await?
    );
    if let Some(model) = view.model {
        println!("  model: {model}");
    }
    if let Some(thinking) = view.thinking {
        println!("  thinking: {}", thinking.as_str());
    }
    println!(
        "  response mode: {}",
        response_mode_label(view.response_mode)
    );
    if let Some(picture) = view.picture {
        println!("  picture: {}", format_bot_picture(&picture));
    }
    if let Some(description) = view.description.as_deref() {
        println!("  description: {}", visible_text(description));
    }
    if let Some(instructions) = view.instructions.as_deref() {
        println!("  instructions: {instructions}");
    }

    Ok(())
}

/// Returns the folder one Bot works in on its Computer, when it can be named.
///
/// A Local or Hosted Computer's Workspace holds one folder per Bot, named by
/// the Bot's locked directory (or its identifier for an older Bot). An SSH
/// Computer has no per-Bot folder and names only its remote directory. A
/// Computer whose Workspace is empty (including another User's redacted view)
/// names no Workspace, so the Bot's folder name is never printed as one.
fn bot_workspace(
    folder: &str,
    computer_kind: &str,
    computer_workspace: &str,
    path_style: PathStyle,
) -> Option<String> {
    if computer_workspace.is_empty() {
        return None;
    }
    if computer_kind == "ssh" {
        return Some(computer_workspace.to_owned());
    }
    let separator = path_style.separator();
    let mut workspace = computer_workspace.to_owned();
    if !workspace.ends_with(separator) {
        workspace.push(separator);
    }
    workspace.push_str(folder);

    Some(workspace)
}

/// Deletes a Bot after the User confirms it.
async fn delete(credential: &Credential, bot: Id, yes: bool) -> Result<()> {
    let stdin = std::io::stdin();
    confirm_bot_delete(
        bot,
        yes,
        stdin.is_terminal(),
        &mut stdin.lock(),
        &mut std::io::stdout().lock(),
    )?;
    let result: BotDeleteResult =
        client::command_typed(credential, CommandCall::BotDelete { bot }).await?;
    if !result.deleted {
        bail!("the Space did not delete Bot {bot}");
    }
    println!("Deleted Bot {bot}.");

    Ok(())
}

/// Lists a Bot's memory, or removes one entry.
async fn memory(
    credential: &Credential,
    bot: Option<Id>,
    command: Option<MemoryCommand>,
) -> Result<()> {
    match command {
        None => {
            let Some(bot) = bot else {
                bail!(
                    "`neha bot memory` needs a Bot: run `neha bot memory <bot>` to list \
                 its memory, or `neha bot memory remove <bot> <entry>` to remove one"
                );
            };
            let list: MemoryListResult =
                client::command_typed(credential, CommandCall::MemoryList { bot }).await?;
            for row in memory_rows(&list)? {
                println!("{row}");
            }
        }
        Some(MemoryCommand::Add {
            bot,
            kind,
            group,
            board,
            text,
        }) => {
            let (scope, scope_id) = if let Some(board) = board {
                (MemoryScope::Board, Some(board))
            } else {
                memory_target(credential, bot, group).await?
            };
            let result: MemorySaveResult = client::command_typed(
                credential,
                CommandCall::MemorySave {
                    bot,
                    kind,
                    scope,
                    scope_id,
                    text,
                    replaces: None,
                },
            )
            .await?;
            println!("Saved memory {}.", result.memory);
        }
        Some(MemoryCommand::Edit { bot, entry, text }) => {
            let list: MemoryListResult =
                client::command_typed(credential, CommandCall::MemoryList { bot }).await?;
            let saved = list
                .entries
                .iter()
                .find(|saved| saved.memory == entry)
                .context("no such memory entry")?;
            let result: MemorySaveResult = client::command_typed(
                credential,
                CommandCall::MemorySave {
                    bot,
                    kind: saved.kind,
                    scope: saved.scope,
                    scope_id: saved.scope_id,
                    text,
                    replaces: Some(entry),
                },
            )
            .await?;
            println!("Saved memory {}.", result.memory);
        }
        Some(MemoryCommand::Remove { bot, entry }) => {
            // The Space refuses an entry that belongs to another Bot.
            let result: MemoryRemoveResult =
                client::command_typed(credential, CommandCall::MemoryRemove { bot, memory: entry })
                    .await?;
            println!("Removed memory {}.", result.memory);
        }
    }

    Ok(())
}

/// Returns the scope one `bot memory add` writes: the named Group, or the
/// caller's own Chat with the Bot.
async fn memory_target(
    credential: &Credential,
    bot: Id,
    group: Option<Id>,
) -> Result<(MemoryScope, Option<Id>)> {
    if let Some(group) = group {
        return Ok((MemoryScope::Group, Some(group)));
    }
    let shown: BotShowResult =
        client::command_typed(credential, CommandCall::BotShow { bot }).await?;
    let view = &shown.bot.bot;
    if view.owner == credential.account.id {
        return Ok((MemoryScope::Owner, None));
    }
    let chat = shown
        .bot
        .viewer_chat
        .or_else(|| shown.chat.as_ref().map(|chat| chat.id))
        .context("the Bot has no Chat with this User")?;
    Ok((MemoryScope::User, Some(chat)))
}

/// Lists the Bots the caller may use.
async fn list(credential: &Credential, json: bool) -> Result<()> {
    let bots: Vec<BotListEntry> = client::command_typed(credential, CommandCall::BotList).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&bots)?);
        return Ok(());
    }
    // A named sharing prints display names, which only the Space's
    // User list holds.
    let users = if bots.iter().any(|bot| named_sharing_access(&bot.bot.access)) {
        space_users(credential).await?
    } else {
        Vec::new()
    };
    for bot in &bots {
        println!(
            "{}  {}  {}  chat {}{}{}",
            bot.bot.id,
            bot.bot.name,
            sharing_label(&bot.bot.access, &users),
            // The Chat this caller has with the Bot, when it has one.
            bot.viewer_chat
                .map_or_else(|| "-".to_owned(), |chat| chat.to_string()),
            if bot.primary == Some(true) {
                "  primary"
            } else {
                ""
            },
            bot.bot
                .description
                .as_deref()
                .map_or_else(String::new, |description| format!(
                    "  {}",
                    visible_text(description)
                )),
        );
    }

    Ok(())
}
/// Gives a Bot a skill, or takes one away.
async fn bot_skill(command: BotSkillCommand) -> Result<()> {
    let credential = Credential::load()?;
    let (bot, skill, enabled) = match command {
        BotSkillCommand::Enable { bot, skill } => (bot, skill, true),
        BotSkillCommand::Disable { bot, skill } => (bot, skill, false),
    };
    let bot = resolve_bot(&credential, &bot).await?;
    let skill = resolve_skill(&credential, &skill).await?;
    let call = if enabled {
        CommandCall::BotSkillEnable { bot, skill }
    } else {
        CommandCall::BotSkillDisable { bot, skill }
    };
    let result: BotSkillResult = client::command_typed(&credential, call).await?;
    let name = result.name;
    if enabled {
        println!("Bot {bot} may use skill {skill} ({name}).");
    } else {
        println!("Bot {bot} no longer uses skill {skill} ({name}).");
    }

    Ok(())
}

/// Gives a Bot an MCP server, or takes one away.
async fn bot_mcp(command: BotMcpCommand) -> Result<()> {
    let credential = Credential::load()?;
    if let BotMcpCommand::Credential { command } = command {
        return bot_mcp_credential(&credential, command).await;
    }
    let (bot, server, enabled) = match command {
        BotMcpCommand::Enable { bot, server } => (bot, server, true),
        BotMcpCommand::Disable { bot, server } => (bot, server, false),
        BotMcpCommand::Credential { .. } => unreachable!("credential is handled above"),
    };
    let bot = resolve_bot(&credential, &bot).await?;
    let server = resolve_mcp(&credential, &server).await?;
    let call = if enabled {
        CommandCall::BotMcpEnable { bot, server }
    } else {
        CommandCall::BotMcpDisable { bot, server }
    };
    let result: BotMcpResult = client::command_typed(&credential, call).await?;
    let name = result.name;
    if enabled {
        println!("Bot {bot} may use MCP server {server} ({name}).");
    } else {
        println!("Bot {bot} no longer uses MCP server {server} ({name}).");
    }

    Ok(())
}

/// Configures or clears one Bot's own MCP credential.
async fn bot_mcp_credential(
    credential: &Credential,
    command: BotMcpCredentialCommand,
) -> Result<()> {
    match command {
        BotMcpCredentialCommand::Set {
            bot,
            server,
            token_stdin,
            token_file,
        } => {
            let bot = resolve_bot(credential, &bot).await?;
            let server = resolve_mcp(credential, &server).await?;
            let token = read_secret(
                "MCP token",
                "NEHA_MCP_TOKEN",
                token_stdin,
                token_file.as_deref(),
            )?;
            let result: BotMcpCredentialResult = client::command_typed(
                credential,
                CommandCall::BotMcpCredentialSet {
                    bot,
                    server,
                    credential: token,
                },
            )
            .await?;
            println!(
                "Configured the Bot identity for Bot {} on MCP server {} ({}).",
                result.bot, result.server, result.name
            );
        }
        BotMcpCredentialCommand::Clear { bot, server } => {
            let bot = resolve_bot(credential, &bot).await?;
            let server = resolve_mcp(credential, &server).await?;
            let result: BotMcpCredentialResult = client::command_typed(
                credential,
                CommandCall::BotMcpCredentialClear { bot, server },
            )
            .await?;
            println!(
                "Cleared the Bot identity for Bot {} on MCP server {} ({}).",
                result.bot, result.server, result.name
            );
        }
    }
    Ok(())
}

/// Parses `--response-mode`: `mentions` or `all`.
fn parse_response_mode(value: &str) -> Result<BotResponseMode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "mentions" => Ok(BotResponseMode::Mentions),
        "all" => Ok(BotResponseMode::All),
        other => bail!("unknown response mode {other:?}; use `mentions` or `all`"),
    }
}

fn response_mode_label(mode: BotResponseMode) -> &'static str {
    match mode {
        BotResponseMode::Mentions => "mentions",
        BotResponseMode::All => "all",
    }
}

/// Parses `--picture <SPEC>` from either JSON (`{"engine":...}`) or colon shorthand:
/// - `vermilion`
/// - `gummy:<material>`
/// - `grokbot:<shape>:<gaze>:<colour>`
/// - `cat-ears:<cat>:<colour>` (or `cat_ears:...`)
/// - `cat-coats:<cat>` (or `cat_coats:...`)
/// - `pixel-guild:<companion>:<a|b>` (or `pixel_guild:...`)
pub(super) fn parse_bot_picture(raw: &str) -> Result<BotPicture> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        let picture: BotPicture = serde_json::from_str(trimmed)
            .with_context(|| format!("invalid --picture JSON {trimmed:?}"))?;
        picture.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
        return Ok(picture);
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    let engine = parts
        .first()
        .copied()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let json_val = match (engine.as_str(), parts.as_slice()) {
        ("vermilion", [_]) => serde_json::json!({
            "engine": "vermilion",
        }),
        ("gummy", [_, material]) => serde_json::json!({
            "engine": "gummy",
            "material": material.to_ascii_lowercase(),
        }),
        ("grokbot", [_, shape, gaze, colour]) => serde_json::json!({
            "engine": "grokbot",
            "shape": shape.to_ascii_lowercase(),
            "gaze": gaze.to_ascii_lowercase(),
            "colour": colour.to_ascii_lowercase(),
        }),
        ("cat-ears" | "cat_ears", [_, cat, colour]) => serde_json::json!({
            "engine": "cat_ears",
            "cat": cat.to_ascii_lowercase(),
            "colour": colour.to_ascii_lowercase(),
        }),
        ("cat-coats" | "cat_coats", [_, cat]) => serde_json::json!({
            "engine": "cat_coats",
            "cat": cat.to_ascii_lowercase(),
        }),
        ("pixel-guild" | "pixel_guild", [_, companion, variant]) => serde_json::json!({
            "engine": "pixel_guild",
            "companion": companion.to_ascii_lowercase(),
            "variant": variant.to_ascii_lowercase(),
        }),
        _ => bail!(
            "invalid --picture {raw:?}; use vermilion, gummy:<material>, \
             grokbot:<shape>:<gaze>:<colour>, cat-ears:<cat>:<colour>, cat-coats:<cat>, \
             pixel-guild:<companion>:<a|b>, or JSON"
        ),
    };
    let picture: BotPicture = serde_json::from_value(json_val)
        .with_context(|| format!("invalid --picture spec {raw:?}"))?;
    picture.validate().map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(picture)
}

fn format_bot_picture(picture: &BotPicture) -> String {
    serde_json::to_string(picture).unwrap_or_else(|_| format!("{picture:?}"))
}

/// Parses the value of `--computer`: `local`, `hosted`, `ssh`, or a Computer id.
pub(super) fn parse_bot_computer(text: &str) -> Result<BotComputer> {
    let text = text.trim();
    match text {
        "" => bail!("--computer needs local, hosted, ssh, or a Computer id"),
        "local" => Ok(BotComputer::Local),
        "hosted" => Ok(BotComputer::Hosted),
        _ => match text.parse::<Id>() {
            Ok(computer) => Ok(BotComputer::Id(computer)),
            Err(_) => bail!("--computer {text:?} is not local, hosted, ssh, or a Computer id"),
        },
    }
}

/// The User-facing name of a Computer kind.
pub(super) fn computer_kind_label(kind: &str) -> &str {
    match kind {
        "local" => "Local",
        "hosted" => "Hosted",
        "ssh" => "SSH",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use neha::folder::PathStyle;

    use super::bot_workspace;

    #[test]
    fn a_workspace_path_uses_the_computers_separator() {
        assert_eq!(
            bot_workspace("Scout", "hosted", "/workspace", PathStyle::Posix).as_deref(),
            Some("/workspace/Scout")
        );
        assert_eq!(
            bot_workspace(
                "Scout",
                "local",
                r"C:\Users\Ada\.neha\local",
                PathStyle::Windows
            )
            .as_deref(),
            Some(r"C:\Users\Ada\.neha\local\Scout")
        );
        // A recorded root that already ends in its separator does not double it.
        assert_eq!(
            bot_workspace("Scout", "hosted", r"C:\workspace\", PathStyle::Windows).as_deref(),
            Some(r"C:\workspace\Scout")
        );
        // An SSH Computer has no per-Bot folder and names its remote directory.
        assert_eq!(
            bot_workspace("Scout", "ssh", "/srv/work", PathStyle::Posix).as_deref(),
            Some("/srv/work")
        );
    }

    #[test]
    fn an_empty_or_redacted_workspace_shows_no_workspace_line() {
        for kind in ["local", "hosted", "ssh"] {
            assert_eq!(bot_workspace("Scout", kind, "", PathStyle::Posix), None);
            assert_eq!(
                bot_workspace(
                    "0190a5d0-0000-7000-8000-000000000001",
                    kind,
                    "",
                    PathStyle::Windows,
                ),
                None,
                "another User's redacted view must not print the Bot folder as a Workspace"
            );
        }
    }

    #[test]
    fn parse_bot_picture_accepts_active_engines_and_rejects_retired_dice() {
        use super::{BotPicture, parse_bot_picture};

        assert_eq!(
            parse_bot_picture("vermilion").unwrap(),
            BotPicture::Vermilion
        );
        assert_eq!(
            parse_bot_picture("{\"engine\":\"vermilion\"}").unwrap(),
            BotPicture::Vermilion
        );
        assert_eq!(
            parse_bot_picture("gummy:amber").unwrap(),
            BotPicture::Gummy {
                material: neha::surface::GummyMaterial::Amber,
            }
        );
        assert!(parse_bot_picture("vermilion:extra").is_err());
        assert!(parse_bot_picture("dice:blue:20").is_err());
    }
}
