//! The `neha bot` command family.

use std::io::{BufRead, IsTerminal as _, Write};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::FULL_ACCESS_CONSENT_VERSION;
use neha::surface::{BotComputer, BotCreate, BotSharing, BotUpdate, CommandCall, ThinkingLevel};
use serde_json::Value;

use super::{id_of, parse_thinking, text_of};
use crate::client;
use crate::client::Credential;

mod access;
mod memory;
mod sharing;

pub(super) use access::{checked_grant, revocable_grant};
use access::{parse_full_access, print_access, update_access, write_access};
use memory::{MemoryCommand, memory_rows};
use neha::memory::{MemoryKind, MemoryScope};
use sharing::{
    named_sharing_access, shared_access, sharing_label, sharing_line, space_users, unshared_access,
};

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
    },
    /// Change your Bot's Model, thinking level, or management capability.
    Set {
        /// The Bot identifier.
        bot: Id,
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
        /// Let this Bot manage your Bots and Groups: on or off.
        #[arg(long, value_parser = parse_full_access)]
        manage_bots: Option<bool>,
        /// Lasting instructions the Bot carries in every conversation.
        #[arg(long, value_name = "TEXT")]
        instructions: Option<String>,
        /// Remove the Bot's instructions.
        #[arg(long)]
        clear_instructions: bool,
    },
    /// Show or set the Bot you open first.
    Primary {
        #[command(subcommand)]
        command: Option<BotPrimaryCommand>,
    },
    /// Move your Bot to another Computer you own.
    Move {
        /// The Bot identifier.
        bot: Id,
        /// The Computer it should work on.
        #[arg(long)]
        computer: Id,
    },
    /// Rename your Bot.
    Rename {
        /// The Bot identifier.
        bot: Id,
        /// Its new name.
        name: String,
    },
    /// Show your Bot's file access.
    Access {
        /// The Bot identifier.
        bot: Id,
    },
    /// Grant your Bot write access to another folder.
    Grant {
        /// The Bot identifier.
        bot: Id,
        /// The folder the Bot may also write; it must already exist.
        path: std::path::PathBuf,
    },
    /// Take one granted folder away from your Bot.
    Revoke {
        /// The Bot identifier.
        bot: Id,
        /// The granted folder to take away.
        path: std::path::PathBuf,
    },
    /// Turn your Bot's full access on or off.
    FullAccess {
        /// The Bot identifier.
        bot: Id,
        /// On removes the sandbox; off restores the granted folders fence.
        #[arg(action = clap::ArgAction::Set, value_parser = parse_full_access)]
        full_access: bool,
        /// Turn full access on without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Let other Users of the Space use your Bot.
    Share {
        /// The Bot identifier.
        bot: Id,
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
        /// The Bot identifier.
        bot: Id,
        /// The User to take out of the named list; repeat the option to take
        /// more than one. Without it the Bot goes back to its owner alone.
        #[arg(long = "user", value_name = "USER")]
        users: Vec<String>,
    },
    /// Show your Bot, its Chat, and its Computer.
    Show {
        /// The Bot identifier.
        bot: Id,
    },
    /// Delete your Bot after confirmation.
    Delete {
        /// The Bot identifier.
        bot: Id,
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
    List,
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
}

#[derive(Subcommand)]
pub(super) enum BotSkillCommand {
    /// Give a Bot a skill.
    Enable {
        /// The Bot identifier.
        bot: Id,
        /// The skill identifier.
        skill: Id,
    },
    /// Take a skill away from a Bot.
    Disable {
        /// The Bot identifier.
        bot: Id,
        /// The skill identifier.
        skill: Id,
    },
}

/// What to change about the caller's Primary Bot.
#[derive(Subcommand)]
pub(super) enum BotPrimaryCommand {
    /// Make one of your Bots your Primary Bot.
    Set {
        /// The Bot identifier.
        bot: Id,
    },
}

#[derive(Subcommand)]
pub(super) enum BotMcpCommand {
    /// Give a Bot the tools of an MCP server.
    Enable {
        /// The Bot identifier.
        bot: Id,
        /// The MCP server identifier.
        server: Id,
    },
    /// Take an MCP server's tools away from a Bot.
    Disable {
        /// The Bot identifier.
        bot: Id,
        /// The MCP server identifier.
        server: Id,
    },
}

/// A Bot update that changes nothing yet, for a caller to name its one change.
fn access_update(bot: Id) -> BotUpdate {
    BotUpdate {
        picture: None,
        bot,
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
        manage_bots: None,
        instructions: None,
        clear_instructions: false,
    }
}

/// Whether the saved account owns the Bot an answer carries.
pub(super) fn owns_bot(credential: &Credential, bot: &Value) -> bool {
    bot["owner"].as_str() == Some(credential.account.id.to_string().as_str())
}

/// Prints the risk full access takes and asks the User to confirm it.
///
/// `--yes` answers the prompt; a non-interactive run without it is an error,
/// because silently removing the sandbox from a script would skip the one
/// decision that asks for.
pub(super) fn confirm_full_access(
    bot: Id,
    yes: bool,
    interactive: bool,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    writeln!(
        output,
        "Full access starts no sandbox for this Bot: it reads and writes"
    )?;
    writeln!(
        output,
        "everything this machine's user can, inside and outside its"
    )?;
    writeln!(output, "Workspace and granted folders.")?;
    writeln!(
        output,
        "It can also read Neha's configuration directory, ~/.config/neha by"
    )?;
    writeln!(
        output,
        "default, which holds the saved pairing, the machine's token, and CLI"
    )?;
    writeln!(output, "sessions.")?;
    if yes {
        return Ok(());
    }
    if !interactive {
        bail!(
            "full access is not confirmed: stdin is not a terminal; pass --yes to turn it on without a prompt"
        );
    }
    write!(
        output,
        "Turn full access on for Bot {bot}? Type yes to confirm: "
    )?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 || answer.trim() != "yes" {
        bail!("full access is not confirmed: answer yes to turn it on");
    }

    Ok(())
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
        } => create(&credential, name, computer, thinking, model, instructions).await?,
        BotCommand::Set {
            bot,
            model,
            thinking,
            reset_model,
            reset_thinking,
            manage_bots,
            instructions,
            clear_instructions,
        } => {
            set(
                &credential,
                SetBot {
                    bot,
                    model,
                    thinking,
                    reset_model,
                    reset_thinking,
                    manage_bots,
                    instructions,
                    clear_instructions,
                },
            )
            .await?
        }
        BotCommand::Primary { command } => primary(&credential, command).await?,
        BotCommand::Move { bot, computer } => move_bot(&credential, bot, computer).await?,
        BotCommand::Rename { bot, name } => rename(&credential, bot, name).await?,
        BotCommand::Access { bot } => access(&credential, bot).await?,
        BotCommand::Grant { bot, path } => grant(&credential, bot, path).await?,
        BotCommand::Revoke { bot, path } => revoke(&credential, bot, path).await?,
        BotCommand::FullAccess {
            bot,
            full_access,
            yes,
        } => set_full_access(&credential, bot, full_access, yes).await?,
        BotCommand::Share {
            bot,
            everyone,
            users,
        } => share(&credential, bot, everyone, users).await?,
        BotCommand::Unshare { bot, users } => unshare(&credential, bot, users).await?,
        BotCommand::Show { bot } => show(&credential, bot).await?,
        BotCommand::Delete { bot, yes } => delete(&credential, bot, yes).await?,
        BotCommand::Memory { bot, command } => memory(&credential, bot, command).await?,
        BotCommand::List => list(&credential).await?,
        BotCommand::Skill { command } => bot_skill(command).await?,
        BotCommand::Mcp { command } => bot_mcp(command).await?,
    }

    Ok(())
}

/// Creates a Bot and prints its Chat and Computer.
async fn create(
    credential: &Credential,
    name: String,
    computer: Option<String>,
    thinking: Option<ThinkingLevel>,
    model: Option<Id>,
    instructions: Option<String>,
) -> Result<()> {
    let computer = computer.as_deref().map(parse_bot_computer).transpose()?;
    let result = client::command(
        credential,
        CommandCall::BotCreate(BotCreate {
            name: name.clone(),
            computer,
            thinking,
            model,
            picture: None,
            instructions,
        }),
    )
    .await?;
    println!("Created Bot {} ({name}).", id_of(&result["bot"], "id")?);
    println!("  Chat: {}", id_of(&result["chat"], "id")?);
    println!("  Computer: {}", id_of(&result["computer"], "id")?);
    println!(
        "Say hello with: neha chat send --bot {} \"hello\"",
        id_of(&result["bot"], "id")?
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
    manage_bots: Option<bool>,
    instructions: Option<String>,
    clear_instructions: bool,
}

/// Updates a Bot and prints what changed.
async fn set(credential: &Credential, arguments: SetBot) -> Result<()> {
    let SetBot {
        bot,
        model,
        thinking,
        reset_model,
        reset_thinking,
        manage_bots,
        instructions,
        clear_instructions,
    } = arguments;
    if model.is_none()
        && thinking.is_none()
        && !reset_model
        && !reset_thinking
        && manage_bots.is_none()
        && instructions.is_none()
        && !clear_instructions
    {
        bail!(
            "a Bot update names --model, --thinking, --reset-model, --reset-thinking, --manage-bots, --instructions, or --clear-instructions"
        );
    }
    if instructions.is_some() && clear_instructions {
        bail!("a Bot update sets or clears its instructions, not both");
    }
    let result = client::command(
        credential,
        CommandCall::BotUpdate(BotUpdate {
            model,
            thinking,
            reset_model,
            reset_thinking,
            manage_bots,
            instructions,
            clear_instructions,
            ..access_update(bot)
        }),
    )
    .await?;
    println!("Updated Bot {}.", id_of(&result, "id")?);
    match result["model"].as_str() {
        Some(model) => println!("  model: {model}"),
        None if reset_model => println!("  model: Space default"),
        None => {}
    }
    match result["thinking"].as_str() {
        Some(thinking) => println!("  thinking: {thinking}"),
        None if reset_thinking => println!("  thinking: Space default"),
        None => {}
    }
    if let Some(manage_bots) = manage_bots {
        println!(
            "  manage Bots and Groups: {}",
            if manage_bots { "on" } else { "off" }
        );
    }
    if let Some(instructions) = result["instructions"].as_str() {
        println!("  instructions: {instructions}");
    } else if clear_instructions {
        println!("  instructions: cleared");
    }

    Ok(())
}

/// Sets or shows the Primary Bot.
async fn primary(credential: &Credential, command: Option<BotPrimaryCommand>) -> Result<()> {
    match command {
        Some(BotPrimaryCommand::Set { bot }) => {
            let result = client::command(
                credential,
                CommandCall::UserPrimaryBotSet { bot: Some(bot) },
            )
            .await?;
            let bot = result["primary_bot"]
                .as_str()
                .context("the answer names no Primary Bot")?;
            println!("Primary Bot set: {bot}.");
        }
        None => {
            let result = client::command(credential, CommandCall::BotList).await?;
            let bots = result.as_array().context("no Bots in the answer")?;
            match bots
                .iter()
                .find(|bot| bot["primary"].as_bool() == Some(true))
            {
                Some(bot) => println!(
                    "Primary Bot: {} ({})",
                    id_of(bot, "id")?,
                    text_of(bot, "name")?
                ),
                None => println!("No Primary Bot."),
            }
        }
    }

    Ok(())
}

/// Moves a Bot to another Computer.
async fn move_bot(credential: &Credential, bot: Id, computer: Id) -> Result<()> {
    let result = client::command(credential, CommandCall::BotMove { bot, computer }).await?;
    println!(
        "Bot {} ({}) now works on Computer {} ({}, online: {}).",
        id_of(&result["bot"], "id")?,
        text_of(&result["bot"], "name")?,
        id_of(&result["to"], "id")?,
        text_of(&result["to"], "kind")?,
        result["to"]["online"].as_bool().unwrap_or(false),
    );

    Ok(())
}

/// Renames a Bot.
async fn rename(credential: &Credential, bot: Id, name: String) -> Result<()> {
    let result = client::command(
        credential,
        CommandCall::BotUpdate(BotUpdate {
            name: Some(name),
            ..access_update(bot)
        }),
    )
    .await?;
    println!(
        "Renamed Bot {} to {}.",
        id_of(&result, "id")?,
        text_of(&result, "name")?
    );

    Ok(())
}

/// Prints a Bot's file access.
async fn access(credential: &Credential, bot: Id) -> Result<()> {
    let shown = client::command(credential, CommandCall::BotShow { bot }).await?;
    print_access(credential, &shown["bot"])?;

    Ok(())
}

/// Grants a Bot a folder and prints its file access.
async fn grant(credential: &Credential, bot: Id, path: std::path::PathBuf) -> Result<()> {
    let granted = checked_grant(&path)?;
    // The Space adds the folder to its current list, so a grant that
    // arrives with another change cannot overwrite it.
    let result = update_access(
        credential,
        BotUpdate {
            grant_add: Some(granted),
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            ..access_update(bot)
        },
    )
    .await?;
    print_access(credential, &result)?;

    Ok(())
}

/// Revokes one of a Bot's recorded grants and prints its file access.
async fn revoke(credential: &Credential, bot: Id, path: std::path::PathBuf) -> Result<()> {
    // Which recorded grant this path names is read first; the change
    // itself stays one atomic remove command.
    let shown = client::command(credential, CommandCall::BotShow { bot }).await?;
    let shown: Vec<String> = shown["bot"]["grants"]
        .as_array()
        .context("the answer has no grants")?
        .iter()
        .map(|grant| grant.as_str().unwrap_or_default().to_owned())
        .collect();
    let revoked = revocable_grant(&path, &shown)?;
    let result = update_access(
        credential,
        BotUpdate {
            grant_remove: Some(revoked),
            ..access_update(bot)
        },
    )
    .await?;
    print_access(credential, &result)?;

    Ok(())
}

/// Turns full access on or off, confirming first, and prints the file access.
async fn set_full_access(
    credential: &Credential,
    bot: Id,
    full_access: bool,
    yes: bool,
) -> Result<()> {
    if full_access {
        let stdin = std::io::stdin();
        confirm_full_access(
            bot,
            yes,
            stdin.is_terminal(),
            &mut stdin.lock(),
            &mut std::io::stdout().lock(),
        )?;
    }
    let result = update_access(
        credential,
        BotUpdate {
            full_access: Some(full_access),
            // The confirmation asked for this range under this rule;
            // the Space records the answer only when it carries the
            // version it states.
            full_access_consent: full_access.then_some(FULL_ACCESS_CONSENT_VERSION),
            ..access_update(bot)
        },
    )
    .await?;
    print_access(credential, &result)?;

    Ok(())
}

/// Shares a Bot and prints its sharing.
async fn share(credential: &Credential, bot: Id, everyone: bool, users: Vec<String>) -> Result<()> {
    let access = shared_access(credential, everyone, &users).await?;
    let result = client::command(
        credential,
        CommandCall::BotSharing(BotSharing { bot, access }),
    )
    .await?;
    println!(
        "Sharing {} ({}): {}",
        id_of(&result, "id")?,
        text_of(&result, "name")?,
        sharing_line(credential, &result["access"]).await?
    );

    Ok(())
}

/// Unshares a Bot and prints its sharing.
async fn unshare(credential: &Credential, bot: Id, users: Vec<String>) -> Result<()> {
    let access = unshared_access(credential, bot, &users).await?;
    let result = client::command(
        credential,
        CommandCall::BotSharing(BotSharing { bot, access }),
    )
    .await?;
    println!(
        "Sharing {} ({}): {}",
        id_of(&result, "id")?,
        text_of(&result, "name")?,
        sharing_line(credential, &result["access"]).await?
    );

    Ok(())
}

/// Shows a Bot: its Chat, Computer, access, sharing, and choices.
async fn show(credential: &Credential, bot: Id) -> Result<()> {
    let result = client::command(credential, CommandCall::BotShow { bot }).await?;
    println!(
        "Bot {} ({})",
        id_of(&result["bot"], "id")?,
        text_of(&result["bot"], "name")?
    );
    // A User the Bot allows may have no Chat with it yet; the owner
    // always has one.
    let chat = result["chat"]["id"].as_str().unwrap_or("-");
    println!("  Chat: {chat}");
    println!(
        "  Computer: {} ({}, online: {})",
        id_of(&result["computer"], "id")?,
        computer_kind_label(text_of(&result["computer"], "kind")?),
        result["computer"]["online"].as_bool().unwrap_or(false)
    );
    // A Local Computer's Workspace lives on that machine, so the
    // Space records no path for it.
    let workspace = text_of(&result["computer"], "workspace")?;
    if !workspace.is_empty() {
        println!("  Workspace: {workspace}");
    }
    // `bot access` prints the same lines. The Space hides another
    // User's file access, so the panel says whose it is instead.
    if owns_bot(credential, &result["bot"]) {
        write_access(&mut std::io::stdout().lock(), &result["bot"])?;
    } else {
        println!("  file access: the owner's");
    }
    println!(
        "  sharing: {}",
        sharing_line(credential, &result["bot"]["access"]).await?
    );
    if let Some(model) = result["bot"]["model"].as_str() {
        println!("  model: {model}");
    }
    if let Some(thinking) = result["bot"]["thinking"].as_str() {
        println!("  thinking: {thinking}");
    }
    if let Some(instructions) = result["bot"]["instructions"].as_str() {
        println!("  instructions: {instructions}");
    }
    println!(
        "  manage Bots and Groups: {}",
        if result["bot"]["manage_bots"].as_bool() == Some(true) {
            "on"
        } else {
            "off"
        }
    );

    Ok(())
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
    let result = client::command(credential, CommandCall::BotDelete { bot }).await?;
    if result["deleted"].as_bool() != Some(true) {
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
            let list = client::command(credential, CommandCall::MemoryList { bot }).await?;
            for row in memory_rows(&list)? {
                println!("{row}");
            }
        }
        Some(MemoryCommand::Add {
            bot,
            kind,
            group,
            text,
        }) => {
            let (scope, scope_id) = memory_target(credential, bot, group).await?;
            let result = client::command(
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
            println!("Saved memory {}.", id_of(&result, "memory")?);
        }
        Some(MemoryCommand::Edit { bot, entry, text }) => {
            let list = client::command(credential, CommandCall::MemoryList { bot }).await?;
            let saved = list["entries"]
                .as_array()
                .and_then(|entries| {
                    entries
                        .iter()
                        .find(|saved| saved["memory"] == entry.to_string())
                })
                .context("no such memory entry")?
                .clone();
            let kind: MemoryKind =
                serde_json::from_value(saved["kind"].clone()).context("the entry's kind")?;
            let scope: MemoryScope =
                serde_json::from_value(saved["scope"].clone()).context("the entry's scope")?;
            let scope_id = saved["scope_id"]
                .as_str()
                .map(str::parse::<Id>)
                .transpose()
                .context("the entry's scope id")?;
            let result = client::command(
                credential,
                CommandCall::MemorySave {
                    bot,
                    kind,
                    scope,
                    scope_id,
                    text,
                    replaces: Some(entry),
                },
            )
            .await?;
            println!("Saved memory {}.", id_of(&result, "memory")?);
        }
        Some(MemoryCommand::Remove { bot, entry }) => {
            // The Space refuses an entry that belongs to another Bot.
            let result =
                client::command(credential, CommandCall::MemoryRemove { bot, memory: entry })
                    .await?;
            let shown = result
                .get("memory")
                .and_then(Value::as_str)
                .map_or_else(|| entry.to_string(), str::to_owned);
            println!("Removed memory {shown}.");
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
    let shown = client::command(credential, CommandCall::BotShow { bot }).await?;
    let view = &shown["bot"];
    if view["owner"].as_str() == Some(credential.account.id.to_string().as_str()) {
        return Ok((MemoryScope::Owner, None));
    }
    let chat = view["viewer_chat"]
        .as_str()
        .or_else(|| shown["chat"]["id"].as_str())
        .context("the Bot has no Chat with this User")?;
    let chat = chat.parse().context("the Bot's Chat id")?;
    Ok((MemoryScope::User, Some(chat)))
}

/// Lists the Bots the caller may use.
async fn list(credential: &Credential) -> Result<()> {
    let result = client::command(credential, CommandCall::BotList).await?;
    let bots = result.as_array().context("no Bots in the answer")?;
    // A named sharing prints display names, which only the Space's
    // User list holds.
    let users = if bots.iter().any(|bot| named_sharing_access(&bot["access"])) {
        space_users(credential).await?
    } else {
        Vec::new()
    };
    for bot in bots {
        println!(
            "{}  {}  {}  chat {}{}{}",
            id_of(bot, "id")?,
            text_of(bot, "name")?,
            sharing_label(&bot["access"], &users),
            // The Chat this caller has with the Bot, when it has one.
            bot["viewer_chat"].as_str().unwrap_or("-"),
            if bot["primary"].as_bool() == Some(true) {
                "  primary"
            } else {
                ""
            },
            if bot["manage_bots"].as_bool() == Some(true) {
                "  manage"
            } else {
                ""
            },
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
    let call = if enabled {
        CommandCall::BotSkillEnable { bot, skill }
    } else {
        CommandCall::BotSkillDisable { bot, skill }
    };
    let result = client::command(&credential, call).await?;
    let name = result
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("the skill");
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
    let (bot, server, enabled) = match command {
        BotMcpCommand::Enable { bot, server } => (bot, server, true),
        BotMcpCommand::Disable { bot, server } => (bot, server, false),
    };
    let call = if enabled {
        CommandCall::BotMcpEnable { bot, server }
    } else {
        CommandCall::BotMcpDisable { bot, server }
    };
    let result = client::command(&credential, call).await?;
    let name = result
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("the server");
    if enabled {
        println!("Bot {bot} may use MCP server {server} ({name}).");
    } else {
        println!("Bot {bot} no longer uses MCP server {server} ({name}).");
    }

    Ok(())
}

/// Parses the value of `--computer`: `local`, `hosted`, or a Computer id.
pub(super) fn parse_bot_computer(text: &str) -> Result<BotComputer> {
    let text = text.trim();
    match text {
        "" => bail!("--computer needs local, hosted, or a Computer id"),
        "local" => Ok(BotComputer::Local),
        "hosted" => Ok(BotComputer::Hosted),
        _ => match text.parse::<Id>() {
            Ok(computer) => Ok(BotComputer::Id(computer)),
            Err(_) => bail!("--computer {text:?} is not local, hosted, or a Computer id"),
        },
    }
}

/// The User-facing name of a Computer kind.
pub(super) fn computer_kind_label(kind: &str) -> &str {
    match kind {
        "local" => "Local",
        "hosted" => "Hosted",
        other => other,
    }
}
