//! The `neha bot` command family.

use std::io::{BufRead, IsTerminal as _, Write};

use anyhow::{Context as _, Result, anyhow, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::memory::MemoryKind;
use neha::record::{BotAccess, FULL_ACCESS_CONSENT_VERSION};
use neha::surface::{BotComputer, BotCreate, BotSharing, BotUpdate, CommandCall, ThinkingLevel};
use serde_json::Value;

use super::{id_of, parse_thinking, text_of, visible_text};
use crate::client;
use crate::client::Credential;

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
    },
    /// Change your Bot's Model or thinking level.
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
    /// Set how your Bot answers unaddressed Group Messages.
    Response {
        /// The Bot identifier.
        bot: Id,
        /// Answer only addressed Messages, or every Group Message.
        #[arg(value_parser = parse_response_mode)]
        response_mode: neha::surface::BotResponseMode,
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
pub(super) enum MemoryCommand {
    /// Remove one memory entry.
    Remove {
        /// The Bot whose memory holds the entry.
        bot: Id,
        /// The memory entry identifier.
        entry: Id,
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

/// Parses `on|off` for a Bot's full access.
fn parse_full_access(value: &str) -> Result<bool> {
    match value {
        "on" | "true" | "yes" => Ok(true),
        "off" | "false" | "no" => Ok(false),
        other => bail!("expects on or off, not {other:?}"),
    }
}

/// Parses a Bot's Group response mode.
fn parse_response_mode(value: &str) -> Result<neha::surface::BotResponseMode> {
    match value {
        "mentions" => Ok(neha::surface::BotResponseMode::Mentions),
        "all" => Ok(neha::surface::BotResponseMode::All),
        other => bail!("a response mode is mentions or all, not {other:?}"),
    }
}

/// Checks one grant path and returns its normalized spelling.
///
/// A grant names one absolute folder: an empty, relative, or `..` path is
/// refused here, where the message can name the path. The Space reads the
/// path with the same rule and folds repeated separators and `.` components
/// away, so two spellings of one folder are one grant.
pub(super) fn normalized_grant(path: &std::path::Path) -> Result<String> {
    let spelled = path.to_string_lossy();
    let trimmed = spelled.trim();
    let refusal = |message: &str| anyhow!("{message}: {trimmed}");
    neha::folder::normalize_folder(trimmed).map_err(|error| match error {
        neha::folder::FolderError::Empty => anyhow!("a grant cannot be empty"),
        neha::folder::FolderError::Relative => refusal("a grant must be an absolute path"),
        neha::folder::FolderError::ParentDir => refusal("a grant must not use `..`"),
        neha::folder::FolderError::Nul => refusal("a grant must not contain a NUL"),
    })
}

/// Checks one grant path and returns it in the form the Space records.
///
/// The folder may be on another machine, so this client checks only the
/// syntax: it cannot see whether the path exists or what it resolves to. The
/// Computer resolves the folder when it opens the write root, and a grant for
/// a folder that is not there fails the action that uses it.
pub(super) fn checked_grant(path: &std::path::Path) -> Result<String> {
    normalized_grant(path)
}

/// Returns the folder a revoke names, preferring the path the record shows.
///
/// A grant may name a folder on another machine, so this client compares the
/// argument with the record's paths and never resolves it against this
/// machine's filesystem. The argument is compared as the User spelled it
/// first, without trimming anything: a directory name that ends in a space
/// keeps it, so `logs ` cannot take the grant for `logs`. Only after that does
/// the raw path get normalized at the edge.
pub(super) fn revocable_grant(path: &std::path::Path, shown: &[String]) -> Result<String> {
    let spelled = path.to_string_lossy();
    // The exact spelling, keeping every component. A path that is not a
    // folder form at all falls through to the edge normalization below.
    if let Ok(exact) = neha::folder::normalize_recorded(&spelled)
        && let Some(recorded) = recorded_grant(shown, &exact)
    {
        return Ok(recorded);
    }
    let normalized = normalized_grant(path)?;
    if let Some(recorded) = recorded_grant(shown, &normalized) {
        return Ok(recorded);
    }

    Ok(normalized)
}

/// Returns the recorded grant that names one folder, if the Bot has it.
fn recorded_grant(shown: &[String], folder: &str) -> Option<String> {
    let folder = recorded_form(folder);
    shown
        .iter()
        .find(|grant| recorded_form(grant) == folder)
        .cloned()
}

/// Returns one grant path in the form a comparison reads it.
///
/// A stored path keeps every component exactly; a path a User typed is trimmed
/// at the CLI boundary before it gets here.
fn recorded_form(grant: &str) -> String {
    neha::folder::normalize_recorded(grant).unwrap_or_else(|_| grant.trim().to_owned())
}

/// A Bot update that changes nothing yet, for a caller to name its one change.
fn access_update(bot: Id) -> BotUpdate {
    BotUpdate {
        bot,
        name: None,
        reset_model: false,
        reset_thinking: false,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: None,
        grant_remove: None,
        model: None,
        thinking: None,
        response_mode: None,
    }
}

/// Sends one access change and returns the updated Bot.
async fn update_access(credential: &Credential, update: BotUpdate) -> Result<Value> {
    client::command(credential, CommandCall::BotUpdate(update)).await
}

/// Prints one Bot's file access from a `bot show` answer or an access change.
fn print_access(credential: &Credential, bot: &Value) -> Result<()> {
    println!("Bot {} ({})", id_of(bot, "id")?, text_of(bot, "name")?);
    if owns_bot(credential, bot) {
        write_access(&mut std::io::stdout().lock(), bot)
    } else {
        // The Space hides the owner's file access from another User, so the
        // CLI says whose business it is rather than printing the mask as fact.
        println!("  file access: the owner's");
        Ok(())
    }
}

/// Whether the saved account owns the Bot an answer carries.
fn owns_bot(credential: &Credential, bot: &Value) -> bool {
    bot["owner"].as_str() == Some(credential.account.id.to_string().as_str())
}

/// Writes one Bot's file access: its full-access state, then its grants.
pub(super) fn write_access(out: &mut impl Write, bot: &Value) -> Result<()> {
    let full_access = if bot["full_access"].as_bool().unwrap_or(false) {
        "on"
    } else {
        "off"
    };
    writeln!(out, "  full access: {full_access}")?;
    match bot["grants"].as_array() {
        Some(grants) if !grants.is_empty() => {
            for grant in grants {
                writeln!(out, "  grant {}", grant.as_str().unwrap_or_default())?;
            }
        }
        _ => writeln!(out, "  grants: none")?,
    }

    Ok(())
}

/// The access a `bot share` asks for.
///
/// The option pair says which sharing it is: `--everyone` names no User and
/// `--user` names at least one, so a command that passes both or neither is
/// refused before the Space sees it.
async fn shared_access(
    credential: &Credential,
    everyone: bool,
    users: &[String],
) -> Result<BotAccess> {
    match (everyone, users) {
        (true, []) => Ok(BotAccess::Everyone),
        (false, []) => {
            bail!("a share names --everyone or at least one --user, not neither")
        }
        (true, _) => bail!("a share names --everyone or --user, not both"),
        (false, users) => {
            let listed = space_users(credential).await?;
            let users = users
                .iter()
                .map(|user| listed_user(&listed, user))
                .collect::<Result<Vec<_>>>()?;
            Ok(BotAccess::Named { users })
        }
    }
}

/// The access a `bot unshare` asks for.
///
/// Without a `--user` the Bot goes back to its owner alone. With one the named
/// list is read first and the named Users are taken out of it; the Users that
/// stay are sent, so a list that empties records the owner alone.
async fn unshared_access(credential: &Credential, bot: Id, users: &[String]) -> Result<BotAccess> {
    if users.is_empty() {
        return Ok(BotAccess::OwnerOnly);
    }
    let listed = space_users(credential).await?;
    let removed = users
        .iter()
        .map(|user| listed_user(&listed, user))
        .collect::<Result<Vec<_>>>()?;
    let shown = client::command(credential, CommandCall::BotShow { bot }).await?;
    // An `everyone` list names no User to take out: naming who MAY use it is a
    // new list, not a removal, and guessing would take the Bot from everyone.
    if shown["bot"]["access"]["kind"].as_str() == Some("everyone") {
        bail!(
            "the Bot is shared with everyone: name the Users who MAY use it with \
             `neha bot share {bot} --user <name|id>`"
        );
    }
    let remaining = shown["bot"]["access"]["users"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|user| user.parse::<Id>().ok())
        .filter(|user| !removed.contains(user))
        .collect::<Vec<_>>();
    if remaining.is_empty() {
        return Ok(BotAccess::OwnerOnly);
    }
    Ok(BotAccess::Named { users: remaining })
}

/// Reads the Space's Users, with the display name each holds.
async fn space_users(credential: &Credential) -> Result<Vec<(Id, String)>> {
    let result = client::command(credential, CommandCall::UserList).await?;
    result
        .as_array()
        .with_context(|| "the answer carries no User list")?
        .iter()
        .map(|user| {
            Ok((
                id_of(user, "id")?,
                text_of(user, "display_name")?.to_owned(),
            ))
        })
        .collect()
}

/// Resolves the User a `share --user` value names.
///
/// A listed identifier wins, so a User is never read as a name; otherwise the
/// value is a display name, and a name several Users share names no one User:
/// the refusal lists their identifiers instead of guessing which one was
/// meant.
pub(super) fn listed_user(users: &[(Id, String)], value: &str) -> Result<Id> {
    let parsed = value.parse::<Id>().ok();
    if let Some(id) = parsed
        && let Some((id, _)) = users.iter().find(|(listed, _)| *listed == id)
    {
        return Ok(*id);
    }
    let mut named = users.iter().filter(|(_, name)| name == value);
    match (named.next(), named.next()) {
        (Some((id, _)), None) => Ok(*id),
        (Some(_), Some(_)) => bail!(
            "several Users are named {value}: {}",
            users
                .iter()
                .filter(|(_, name)| name == value)
                .map(|(id, _)| id.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        (None, _) => match parsed {
            Some(_) => bail!("no User has the identifier {value}"),
            None => bail!("no User is named {value}"),
        },
    }
}

/// The text that says who may use a Bot.
///
/// A named access prints the display names it lists, in the order the record
/// holds them; a User the Space's list no longer holds prints its identifier.
pub(super) fn sharing_label(access: &Value, users: &[(Id, String)]) -> String {
    match access["kind"].as_str() {
        Some("everyone") => "everyone".to_owned(),
        Some("named") => access["users"]
            .as_array()
            .map(|named| {
                named
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|id| listed_name(users, id))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|| "owner only".to_owned()),
        _ => "owner only".to_owned(),
    }
}

/// The display name a listed User holds, or its identifier when the list has
/// none.
fn listed_name(users: &[(Id, String)], id: &str) -> String {
    id.parse::<Id>()
        .ok()
        .and_then(|id| users.iter().find(|(listed, _)| *listed == id))
        .map(|(_, name)| name.clone())
        .unwrap_or_else(|| id.to_owned())
}

/// The sharing line a command prints, reading the Space's User list only when a
/// named access needs the display names.
async fn sharing_line(credential: &Credential, access: &Value) -> Result<String> {
    let users = if named_sharing_access(access) {
        space_users(credential).await?
    } else {
        Vec::new()
    };
    Ok(sharing_label(access, &users))
}

/// Whether one access value names the Users who may use a Bot.
fn named_sharing_access(access: &Value) -> bool {
    access["kind"].as_str() == Some("named")
}

/// The line that says how a Bot gets its first memory entry.
const EMPTY_MEMORY: &str = "No memory entries. Ask the Bot in a Chat to remember something.";

/// Formats a memory list: one line per entry, then the room each kind has.
pub(super) fn memory_rows(list: &Value) -> Result<Vec<String>> {
    let entries = list["entries"]
        .as_array()
        .context("no memory entries in the answer")?;
    let mut rows: Vec<String> = entries.iter().map(memory_row).collect::<Result<_>>()?;
    if entries.is_empty() {
        rows.push(EMPTY_MEMORY.to_owned());
    }
    rows.extend(memory_usage_rows(list)?);

    Ok(rows)
}

/// Formats one memory entry as a single line.
///
/// An entry the caller does not read prints its metadata and `(metadata only)`
/// in place of the text the Space withheld.
fn memory_row(entry: &Value) -> Result<String> {
    let content = if entry["readable"].as_bool().unwrap_or(false) {
        visible_text(text_of(entry, "text")?)
    } else {
        "(metadata only)".to_owned()
    };

    Ok(format!(
        "{}  {}  {}  author {}  source {} {}  {}  {}",
        id_of(entry, "memory")?,
        text_of(entry, "kind")?,
        text_of(entry, "scope")?,
        text_of(entry, "author")?,
        text_of(entry, "source_kind")?,
        text_of(entry, "source")?,
        byte_size(size_of(entry, "size")?),
        content,
    ))
}

/// The room each memory kind has: its used size and its limit.
fn memory_usage_rows(list: &Value) -> Result<Vec<String>> {
    let used = list["used"]
        .as_object()
        .context("the answer has no memory usage")?;
    let limits = list["limits"]
        .as_object()
        .context("the answer has no memory limits")?;
    let mut rows = Vec::new();
    for kind in MemoryKind::ALL {
        let name = kind.as_str();
        let used = used
            .get(name)
            .and_then(Value::as_u64)
            .with_context(|| format!("the answer has no {name} memory usage"))?;
        let limit = limits
            .get(name)
            .and_then(Value::as_u64)
            .with_context(|| format!("the answer has no {name} memory limit"))?;
        rows.push(format!(
            "{name}: {} used / {} limit",
            byte_size(used),
            byte_size(limit)
        ));
    }

    Ok(rows)
}

/// Returns the number in one of a list's fields.
fn size_of(value: &Value, field: &str) -> Result<u64> {
    value[field]
        .as_u64()
        .with_context(|| format!("the answer has no numeric {field}"))
}

/// A byte count for a reader: `62 B`, `1.5 KiB`, `4.0 KiB`, `16 KiB`.
pub(super) fn byte_size(bytes: u64) -> String {
    const UNITS: [&str; 3] = ["KiB", "MiB", "GiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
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
        } => {
            let computer = computer.as_deref().map(parse_bot_computer).transpose()?;
            let result = client::command(
                &credential,
                CommandCall::BotCreate(BotCreate {
                    name: name.clone(),
                    computer,
                    thinking,
                    model,
                    picture: None,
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
        }
        BotCommand::Set {
            bot,
            model,
            thinking,
            reset_model,
            reset_thinking,
        } => {
            if model.is_none() && thinking.is_none() && !reset_model && !reset_thinking {
                bail!("a Bot update names --model, --thinking, --reset-model, or --reset-thinking");
            }
            let result = client::command(
                &credential,
                CommandCall::BotUpdate(BotUpdate {
                    model,
                    thinking,
                    reset_model,
                    reset_thinking,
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
        }
        BotCommand::Move { bot, computer } => {
            let result =
                client::command(&credential, CommandCall::BotMove { bot, computer }).await?;
            println!(
                "Bot {} ({}) now works on Computer {} ({}, online: {}).",
                id_of(&result["bot"], "id")?,
                text_of(&result["bot"], "name")?,
                id_of(&result["to"], "id")?,
                text_of(&result["to"], "kind")?,
                result["to"]["online"].as_bool().unwrap_or(false),
            );
        }
        BotCommand::Rename { bot, name } => {
            let result = client::command(
                &credential,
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
        }
        BotCommand::Response { bot, response_mode } => {
            let result = client::command(
                &credential,
                CommandCall::BotUpdate(BotUpdate {
                    response_mode: Some(response_mode),
                    ..access_update(bot)
                }),
            )
            .await?;
            let mode = match response_mode {
                neha::surface::BotResponseMode::Mentions => "mentions",
                neha::surface::BotResponseMode::All => "all",
            };
            println!("Bot {} response mode: {mode}.", id_of(&result, "id")?);
        }
        BotCommand::Access { bot } => {
            let shown = client::command(&credential, CommandCall::BotShow { bot }).await?;
            print_access(&credential, &shown["bot"])?;
        }
        BotCommand::Grant { bot, path } => {
            let granted = checked_grant(&path)?;
            // The Space adds the folder to its current list, so a grant that
            // arrives with another change cannot overwrite it.
            let result = update_access(
                &credential,
                BotUpdate {
                    grant_add: Some(granted),
                    ..access_update(bot)
                },
            )
            .await?;
            print_access(&credential, &result)?;
        }
        BotCommand::Revoke { bot, path } => {
            // Which recorded grant this path names is read first; the change
            // itself stays one atomic remove command.
            let shown = client::command(&credential, CommandCall::BotShow { bot }).await?;
            let shown: Vec<String> = shown["bot"]["grants"]
                .as_array()
                .context("the answer has no grants")?
                .iter()
                .map(|grant| grant.as_str().unwrap_or_default().to_owned())
                .collect();
            let revoked = revocable_grant(&path, &shown)?;
            let result = update_access(
                &credential,
                BotUpdate {
                    grant_remove: Some(revoked),
                    ..access_update(bot)
                },
            )
            .await?;
            print_access(&credential, &result)?;
        }
        BotCommand::FullAccess {
            bot,
            full_access,
            yes,
        } => {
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
                &credential,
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
            print_access(&credential, &result)?;
        }
        BotCommand::Share {
            bot,
            everyone,
            users,
        } => {
            let access = shared_access(&credential, everyone, &users).await?;
            let result = client::command(
                &credential,
                CommandCall::BotSharing(BotSharing { bot, access }),
            )
            .await?;
            println!(
                "Sharing {} ({}): {}",
                id_of(&result, "id")?,
                text_of(&result, "name")?,
                sharing_line(&credential, &result["access"]).await?
            );
        }
        BotCommand::Unshare { bot, users } => {
            let access = unshared_access(&credential, bot, &users).await?;
            let result = client::command(
                &credential,
                CommandCall::BotSharing(BotSharing { bot, access }),
            )
            .await?;
            println!(
                "Sharing {} ({}): {}",
                id_of(&result, "id")?,
                text_of(&result, "name")?,
                sharing_line(&credential, &result["access"]).await?
            );
        }
        BotCommand::Show { bot } => {
            let result = client::command(&credential, CommandCall::BotShow { bot }).await?;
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
            if owns_bot(&credential, &result["bot"]) {
                write_access(&mut std::io::stdout().lock(), &result["bot"])?;
            } else {
                println!("  file access: the owner's");
            }
            println!(
                "  sharing: {}",
                sharing_line(&credential, &result["bot"]["access"]).await?
            );
            if let Some(model) = result["bot"]["model"].as_str() {
                println!("  model: {model}");
            }
            if let Some(thinking) = result["bot"]["thinking"].as_str() {
                println!("  thinking: {thinking}");
            }
        }
        BotCommand::Delete { bot, yes } => {
            let stdin = std::io::stdin();
            confirm_bot_delete(
                bot,
                yes,
                stdin.is_terminal(),
                &mut stdin.lock(),
                &mut std::io::stdout().lock(),
            )?;
            let result = client::command(&credential, CommandCall::BotDelete { bot }).await?;
            if result["deleted"].as_bool() != Some(true) {
                bail!("the Space did not delete Bot {bot}");
            }
            println!("Deleted Bot {bot}.");
        }
        BotCommand::Memory { bot, command } => match command {
            None => {
                let Some(bot) = bot else {
                    bail!(
                        "`neha bot memory` needs a Bot: run `neha bot memory <bot>` to list \
                         its memory, or `neha bot memory remove <bot> <entry>` to remove one"
                    );
                };
                let list = client::command(&credential, CommandCall::MemoryList { bot }).await?;
                for row in memory_rows(&list)? {
                    println!("{row}");
                }
            }
            Some(MemoryCommand::Remove { bot, entry }) => {
                // The Space refuses an entry that belongs to another Bot.
                let result = client::command(
                    &credential,
                    CommandCall::MemoryRemove { bot, memory: entry },
                )
                .await?;
                let shown = result
                    .get("memory")
                    .and_then(Value::as_str)
                    .map_or_else(|| entry.to_string(), str::to_owned);
                println!("Removed memory {shown}.");
            }
        },
        BotCommand::List => {
            let result = client::command(&credential, CommandCall::BotList).await?;
            let bots = result.as_array().context("no Bots in the answer")?;
            // A named sharing prints display names, which only the Space's
            // User list holds.
            let users = if bots.iter().any(|bot| named_sharing_access(&bot["access"])) {
                space_users(&credential).await?
            } else {
                Vec::new()
            };
            for bot in bots {
                println!(
                    "{}  {}  {}  chat {}",
                    id_of(bot, "id")?,
                    text_of(bot, "name")?,
                    sharing_label(&bot["access"], &users),
                    // The Chat this caller has with the Bot, when it has one.
                    bot["viewer_chat"].as_str().unwrap_or("-"),
                );
            }
        }
        BotCommand::Skill { command } => bot_skill(command).await?,
        BotCommand::Mcp { command } => bot_mcp(command).await?,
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
