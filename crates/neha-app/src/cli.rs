//! The `neha` command line: its parser and the commands it runs.

use std::io::{BufRead, IsTerminal as _, Write};
use std::path::PathBuf;

use anyhow::{Context as _, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use neha::id::Id;
use neha::record::PageAccess;
use neha::surface::{CommandCall, ThinkingLevel, VaultSet, VaultUpdate};
use neha::vault::{VaultBots, VaultKind};
use serde_json::Value;

use crate::client::Credential;
use crate::{client, diag};

mod account;
mod approvals;
mod bot;
mod chats;
mod computer;
mod mcp;
mod output;
mod plugin;
mod providers;
mod search;
mod skill;
mod space;

// Command modules keep using the CLI module's existing `super::` imports.
pub(in crate::cli) use output::{
    entity_id, escape_text, find_entity, id_of, text_of, visible_text,
};

use mcp::mcp_reach_label;

/// Run a Space and talk to its Bots.
#[derive(Parser)]
#[command(name = "neha", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Top,
}

#[derive(Subcommand)]
enum Top {
    /// Start a Space on this machine.
    Serve(#[command(flatten)] space::Serve),
    /// Join a Space from its invitation link.
    Join {
        /// The invitation link printed by `neha serve`.
        link: String,
        /// Your display name in the Space.
        #[arg(long)]
        name: String,
    },
    /// Sign in to a Space you already joined.
    Login {
        /// Your display name in the Space; required for password sign-in.
        #[arg(long)]
        name: Option<String>,
        /// The Space URL; defaults to the saved one.
        #[arg(long)]
        server: Option<String>,
        /// Sign in from a terminal without a password, by approving a code on
        /// a client that is already signed in.
        #[arg(long)]
        device_code: bool,
    },
    /// Show the account and Space this CLI uses.
    Whoami,
    /// Print a local, content-free report for support.
    Diagnostics {
        /// Print JSON instead of a Markdown report.
        #[arg(long)]
        json: bool,
    },
    /// Approve a CLI's device code from this signed-in client.
    Device {
        #[command(subcommand)]
        command: account::DeviceCommand,
    },
    /// List the Space's Users and their roles.
    User {
        #[command(subcommand)]
        command: account::UserCommand,
    },
    /// Make or manage invitations.
    Invitation {
        #[command(subcommand)]
        command: account::InvitationCommand,
    },
    /// Manage an Authenticator: the app that shows the code a sign-in asks
    /// for after the password.
    Authenticator {
        #[command(subcommand)]
        command: account::AuthenticatorCommand,
    },
    /// List or end the clients signed in as you.
    Session {
        #[command(subcommand)]
        command: account::SessionCommand,
    },
    /// Sign this client out, or every client out.
    Logout {
        /// End every session of the account, not only this one.
        #[arg(long)]
        all: bool,
    },
    /// Change your password.
    Password,
    /// Connect or list Providers.
    Provider {
        #[command(subcommand)]
        command: providers::ProviderCommand,
    },
    /// Browse and refresh the models.dev catalog.
    Catalog {
        #[command(subcommand)]
        command: providers::CatalogCommand,
    },
    /// List the Models the Space offers.
    Model {
        #[command(subcommand)]
        command: providers::ModelCommand,
    },
    /// Create or list Bots.
    Bot {
        #[command(subcommand)]
        command: bot::BotCommand,
    },
    /// Pair this machine as a Computer or run its daemon.
    Computer {
        #[command(subcommand)]
        command: computer::ComputerCommand,
    },
    /// List Chats and exchange Messages.
    Chat {
        #[command(subcommand)]
        command: chats::ChatCommand,
    },
    /// Create and manage Groups and their members.
    Group {
        #[command(subcommand)]
        command: chats::GroupCommand,
    },
    /// Download Files.
    File {
        #[command(subcommand)]
        command: chats::FileCommand,
    },
    /// Read, share, or save a Page.
    Page {
        #[command(subcommand)]
        command: PageCommand,
    },
    /// Search the record you can read.
    Search(#[command(flatten)] search::SearchCommand),
    /// Read a run.
    Run {
        #[command(subcommand)]
        command: RunCommand,
    },
    /// Answer approval requests and manage approval rules.
    Approval {
        #[command(subcommand)]
        command: approvals::ApprovalCommand,
    },
    /// List, show, answer, or skip Questions.
    Question {
        #[command(subcommand)]
        command: approvals::QuestionCommand,
    },
    /// Manage approval rules.
    Rule {
        #[command(subcommand)]
        command: approvals::RuleCommand,
    },
    /// Manage the skills a Bot may load.
    Skill {
        #[command(subcommand)]
        command: skill::SkillCommand,
    },
    /// Connect an MCP server or list the servers you may see.
    Mcp {
        #[command(subcommand)]
        command: mcp::McpCommand,
    },
    /// Manage your Vault entries and answer credential requests.
    Vault {
        #[command(subcommand)]
        command: VaultCommand,
    },
    /// Install and manage Agent Plugins packages.
    Plugin {
        #[command(subcommand)]
        command: plugin::PluginCommand,
    },
}

#[derive(Subcommand)]
enum PageCommand {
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
    },
    /// Delete a Page; only its owner may.
    Delete {
        /// The Page.
        page: Id,
    },
}

#[derive(Subcommand)]
enum RunCommand {
    /// Show one run.
    Show {
        /// The run identifier.
        run: Id,
    },
    /// Stop one run the caller started.
    Stop {
        /// The run identifier.
        run: Id,
    },
    /// Print the plan one run kept.
    Plan {
        /// The run identifier.
        run: Id,
    },
}

#[derive(Subcommand)]
enum VaultCommand {
    /// List your Vault entries.
    List,
    /// List the credential requests waiting for you.
    Requests,
    /// Save a secret entry.
    ///
    /// The value comes from NEHA_VAULT_VALUE or a prompt that hides it at a
    /// terminal; it is never an argument. Only a secret is available in this
    /// build.
    Set {
        /// The kind of entry to save; only `secret` is available.
        #[arg(value_parser = parse_vault_kind)]
        kind: VaultKind,
        /// The name a tool names and a secret's shell variable derives from:
        /// lower-case letters, digits, and dashes.
        name: String,
        /// The text you read for the entry.
        #[arg(long)]
        label: String,
        /// When a Bot should use the entry.
        #[arg(long)]
        hint: String,
    },
    /// Change one of your Vault entries' label, hint, or Bots.
    ///
    /// The entry's name never changes: it is the shell variable a Bot reads and
    /// the name its tools use. An edit names at least one change.
    Edit {
        /// The entry identifier.
        entry: Id,
        /// The new label you read for the entry.
        #[arg(long)]
        label: Option<String>,
        /// The new hint that tells a Bot when to use the entry.
        #[arg(long)]
        hint: Option<String>,
        /// Offer the entry to every Bot.
        #[arg(long = "all-bots", conflicts_with = "bot")]
        all_bots: bool,
        /// Offer the entry to this Bot, repeatable; replaces the recorded list.
        #[arg(long = "bot", value_name = "BOT")]
        bot: Vec<Id>,
    },
    /// Replace the value of one of your Vault entries.
    ///
    /// The value comes from NEHA_VAULT_VALUE or a prompt that hides it at a
    /// terminal; it is never an argument. The entry's name, label, hint, and
    /// Bots stay as they are.
    Replace {
        /// The entry identifier.
        entry: Id,
    },
    /// Remove one of your Vault entries.
    Remove {
        /// The entry identifier.
        entry: Id,
    },
    /// Submit a value for a waiting credential request.
    ///
    /// The value comes from NEHA_VAULT_VALUE or a prompt that hides it at a
    /// terminal; it is never an argument.
    Submit {
        /// The request identifier, as `neha vault requests` or a waiting
        /// `neha chat send` printed it.
        request: Id,
    },
}

/// Runs the `neha` command line from this process's arguments.
#[tokio::main]
pub async fn run() -> Result<()> {
    // The dependency graph carries one rustls provider (aws-lc-rs, pulled in
    // by reqwest's `rustls` feature). The command socket chooses it explicitly
    // before it connects.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let cli = Cli::parse();
    diag::init(mode_of(&cli.command))?;
    let result = match cli.command {
        Top::Serve(command) => space::run(command).await,
        Top::Join { link, name } => account::join(&link, &name).await,
        Top::Login {
            name,
            server,
            device_code,
        } => account::login(name, server, device_code).await,
        Top::Whoami => account::whoami().await,
        Top::Diagnostics { json } => diagnostics(json).await,
        Top::Device { command } => account::device_command(command).await,
        Top::User { command } => account::user(command).await,
        Top::Invitation { command } => account::invitation(command).await,
        Top::Authenticator { command } => account::authenticator(command).await,
        Top::Session { command } => account::session(command).await,
        Top::Logout { all } => account::logout(all).await,
        Top::Password => account::password().await,
        Top::Provider { command } => providers::provider(command).await,
        Top::Catalog { command } => providers::catalog(command).await,
        Top::Model { command } => providers::model(command).await,
        Top::Bot { command } => bot::run(command).await,
        Top::Computer { command } => computer::run(command).await,
        Top::Chat { command } => chats::chat(command).await,
        Top::Group { command } => chats::group(command).await,
        Top::File { command } => chats::file(command).await,
        Top::Page { command } => page(command).await,
        Top::Search(command) => search::run(command).await,
        Top::Run { command } => run_command(command).await,
        Top::Approval { command } => approvals::approval(command).await,
        Top::Question { command } => approvals::question(command).await,
        Top::Rule { command } => approvals::rule(command).await,
        Top::Skill { command } => skill::run(command).await,
        Top::Mcp { command } => mcp::run(command).await,
        Top::Vault { command } => vault_command(command).await,
        Top::Plugin { command } => plugin::run(command).await,
    };
    diag::shutdown();
    result
}

/// The service and default level a command runs under.
fn mode_of(command: &Top) -> diag::Mode {
    match command {
        Top::Serve(..) => diag::Mode::Serve,
        Top::Computer {
            command: computer::ComputerCommand::Run { .. } | computer::ComputerCommand::Worker,
        } => diag::Mode::Computer,
        _ => diag::Mode::Cli,
    }
}

async fn diagnostics(json: bool) -> Result<()> {
    let credential = Credential::load()?;
    let report = client::diagnostics(&credential).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    let notice = report["notice"].as_str().unwrap_or("");
    println!("# Neha diagnostics");
    println!();
    println!("> {notice}");
    println!();
    let field = |section: &str, name: &str| {
        report[section][name]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| report[section][name].to_string())
    };
    println!("## Build");
    for name in [
        "version",
        "schema_version",
        "protocol_version",
        "os",
        "arch",
    ] {
        println!("- {name}: {}", field("build", name));
    }
    println!();
    println!("## Runtime");
    for name in [
        "uptime_seconds",
        "address",
        "storage",
        "workers",
        "catalog_refresh_hours",
    ] {
        println!("- {name}: {}", field("runtime", name));
    }
    println!();
    println!("## Counts");
    for name in ["accounts", "bots", "chats", "approvals_pending"] {
        println!("- {name}: {}", field("counts", name));
    }
    for kind in ["computers", "runs"] {
        for (name, value) in report["counts"][kind]
            .as_object()
            .map(|values| values.iter().collect::<Vec<_>>())
            .unwrap_or_default()
        {
            println!("- {kind}.{name}: {value}");
        }
    }
    println!();
    println!("## Recent runs");
    println!("| run | bot | status | queued_seq |");
    println!("| --- | --- | --- | --- |");
    for run in report["recent_runs"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        println!(
            "| {} | {} | {} | {} |",
            run["run"].as_str().unwrap_or(""),
            run["bot"].as_str().unwrap_or(""),
            run["status"].as_str().unwrap_or(""),
            run["queued_seq"].as_str().unwrap_or("")
        );
    }
    println!();
    println!("## Configuration");
    println!("- log: {}", field("configuration", "log"));
    println!("- log_format: {}", field("configuration", "log_format"));
    println!(
        "- metrics_enabled: {}",
        field("configuration", "metrics_enabled")
    );

    Ok(())
}

/// Parses a thinking level.
fn parse_thinking(value: &str) -> Result<ThinkingLevel> {
    match value {
        "off" => Ok(ThinkingLevel::Off),
        "minimal" => Ok(ThinkingLevel::Minimal),
        "low" => Ok(ThinkingLevel::Low),
        "medium" => Ok(ThinkingLevel::Medium),
        "high" => Ok(ThinkingLevel::High),
        "max" => Ok(ThinkingLevel::Max),
        other => {
            bail!("unknown thinking level {other:?}; use off, minimal, low, medium, high, or max")
        }
    }
}

/// Parses the kind `neha vault set` names.
///
/// The whole Vault vocabulary is accepted here; the command refuses a kind this
/// build cannot store, so the refusal can say which one is available.
fn parse_vault_kind(value: &str) -> Result<VaultKind> {
    value
        .parse()
        .map_err(|error: neha::vault::UnknownVaultKind| {
            anyhow!("{error}; a Vault entry kind is key, login, card, contact, or secret")
        })
}

async fn page(command: PageCommand) -> Result<()> {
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
            let result = client::command(&credential, CommandCall::PageShow { page }).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        PageCommand::List { bot } => {
            let result = client::command(&credential, CommandCall::PageLibrary { bot }).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        PageCommand::Rename { page, title } => {
            let result =
                client::command(&credential, CommandCall::PageRename { page, title }).await?;
            println!(
                "Renamed Page {} to {:?}.",
                page,
                result["title"].as_str().unwrap_or("")
            );
        }
        PageCommand::Share {
            page,
            space,
            people,
        } => {
            let access = if space {
                PageAccess::Space
            } else if people.is_empty() {
                PageAccess::OwnerOnly
            } else {
                PageAccess::People { users: people }
            };
            client::command(&credential, CommandCall::PageSharing { page, access }).await?;
            println!("Changed the sharing of Page {page}.");
        }
        PageCommand::Delete { page } => {
            client::command(&credential, CommandCall::PageDelete { page }).await?;
            println!("Deleted Page {page}.");
        }
    }

    Ok(())
}

/// Prints one run's plan the way `run plan` reports it.
fn write_plan(out: &mut impl Write, result: &Value) -> Result<()> {
    let run = id_of(result, "id")?;
    let entries = result["plan"].as_array().cloned().unwrap_or_default();
    if entries.is_empty() {
        writeln!(out, "Plan for run {run}: no plan")?;
        return Ok(());
    }
    let done = entries
        .iter()
        .filter(|entry| entry["state"].as_str() == Some("done"))
        .count();
    writeln!(out, "Plan for run {run}: {done} of {} done", entries.len())?;
    for entry in &entries {
        // A title is the Bot's own text: escaping its breaks and controls
        // keeps one entry on one line and the terminal's state out of it.
        writeln!(
            out,
            "  [{}] {}",
            entry["state"].as_str().unwrap_or("?"),
            visible_text(entry["title"].as_str().unwrap_or(""))
        )?;
    }

    Ok(())
}

async fn run_command(command: RunCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        RunCommand::Show { run } => {
            let result = client::command(&credential, CommandCall::RunShow { run }).await?;
            let stdout = std::io::stdout();
            write_run(&mut stdout.lock(), &result)?;
        }
        RunCommand::Stop { run } => {
            let result = client::command(&credential, CommandCall::RunStop { run }).await?;
            println!(
                "Stopped run {} ({}).",
                id_of(&result, "run")?,
                text_of(&result, "status")?
            );
        }
        RunCommand::Plan { run } => {
            let result = client::command(&credential, CommandCall::RunShow { run }).await?;
            let stdout = std::io::stdout();
            write_plan(&mut stdout.lock(), &result)?;
        }
    }

    Ok(())
}

/// Prints one run the way `run show` reports it.
fn write_run(out: &mut impl Write, result: &Value) -> Result<()> {
    writeln!(
        out,
        "Run {}: {}",
        id_of(result, "id")?,
        text_of(result, "status")?
    )?;
    if let Some(position) = result["position"].as_u64() {
        writeln!(out, "  position {position}")?;
    }
    if let Some(approval) = result["approval"].as_str() {
        writeln!(out, "  approval {approval}")?;
    }
    if let Some(question) = result["question"].as_str() {
        writeln!(out, "  question {question}")?;
    }
    if let Some(cwd) = result["cwd"].as_str() {
        writeln!(out, "  cwd {cwd}")?;
    }
    if let Some(reply) = result["reply"].as_str() {
        writeln!(out, "  reply {reply}")?;
    }
    if let Some(error) = result["error"].as_str() {
        writeln!(out, "  error {error}")?;
    }
    if !result["usage"].is_null() {
        writeln!(out, "  usage {}", result["usage"])?;
    }
    if let Some(steps) = result["steps"].as_array() {
        for step in steps {
            writeln!(
                out,
                "  step {}: {} tool call(s)",
                step["index"], step["tool_calls"]
            )?;
        }
    }
    if let Some(actions) = result["actions"].as_array() {
        for (index, action) in actions.iter().enumerate() {
            writeln!(
                out,
                "  action {} (step {}): {} ({})",
                index + 1,
                action["step"].as_u64().unwrap_or_default(),
                action["tool"].as_str().unwrap_or("?"),
                action["status"].as_str().unwrap_or("?")
            )?;
            if let Some(output) = action["output"].as_str() {
                for line in output.lines().take(8) {
                    writeln!(out, "    {line}")?;
                }
            }
            if let Some(image) = action["image"].as_str() {
                writeln!(out, "    image {image}")?;
            }
        }
    }

    Ok(())
}

/// Names the files an Always allow would cover from a path.
fn file_scope(path: &str) -> String {
    let parent = std::path::Path::new(path)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    match parent {
        None => "files in the Workspace root".to_owned(),
        Some(parent) if parent == std::path::Path::new(".") => {
            "files in the Workspace root".to_owned()
        }
        Some(parent) => format!(
            "files under \"{}\"",
            escape_text(&parent.display().to_string())
        ),
    }
}

/// How a command reports the cleanup warning its result may carry.
#[derive(Clone, Copy)]
enum CleanupStyle {
    /// One detail line under the install's report.
    Detail,
    /// The sentence a package command prints, which names the retry that
    /// finishes the cleanup.
    Retry,
}

/// The value the Space uses for a cleanup a retried command just finished.
const CLEANUP_FINISHED: &str = "finished";

/// Formats the top-level `cleanup` field a result may carry, or `None` when it
/// carries none.
///
/// The Space writes `incomplete: …` while it still owes a cleanup, and
/// `finished` when a retried command completed one it had reported. The Space
/// sanitizes that text and never puts a secret in it; escaping it here too
/// keeps a hostile package's words from rewriting the terminal, and one line
/// keeps the report a row.
fn cleanup_notice(result: &Value, style: CleanupStyle) -> Option<String> {
    let cleanup = result.get("cleanup")?.as_str()?.trim();
    if cleanup.is_empty() {
        return None;
    }
    Some(match style {
        CleanupStyle::Detail => format!("  cleanup: {}", escape_text(cleanup)),
        CleanupStyle::Retry if cleanup == CLEANUP_FINISHED => "Cleanup finished.".to_owned(),
        CleanupStyle::Retry => {
            // The Space's warning already begins `incomplete: `; naming the
            // state once keeps the line short.
            let warning = escape_text(cleanup.strip_prefix("incomplete: ").unwrap_or(cleanup));
            format!("Cleanup incomplete: {warning}. Run the command again to finish it.")
        }
    })
}

/// Prints the cleanup warning a command's result carries, when it carries one.
fn print_cleanup(result: &Value, style: CleanupStyle) {
    if let Some(notice) = cleanup_notice(result, style) {
        println!("{notice}");
    }
}

/// Lists Vault entries and credential requests, saves, edits, replaces the
/// value of, and removes entries, and answers a waiting credential request.
async fn vault_command(command: VaultCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        VaultCommand::List => {
            let list = client::command(&credential, CommandCall::VaultList { chat: None }).await?;
            for row in vault_entry_rows(&list)? {
                println!("{row}");
            }
        }
        VaultCommand::Requests => {
            let list = client::command(&credential, CommandCall::VaultList { chat: None }).await?;
            for row in vault_request_rows(&list)? {
                println!("{row}");
            }
        }
        VaultCommand::Set {
            kind,
            name,
            label,
            hint,
        } => {
            // Refuse a kind this build cannot store before the value is asked
            // for: a prompt must not collect a value that cannot be saved.
            accept_vault_kind(kind)?;
            let value = vault_value(&format!("Vault value for {name}: "))?;
            let shown = format!("{name}, {kind}");
            let result = client::command(
                &credential,
                CommandCall::VaultSet(VaultSet {
                    kind,
                    name,
                    label,
                    hint,
                    value: value.into(),
                }),
            )
            .await?;
            println!("Saved Vault entry {} ({shown}).", id_of(&result, "entry")?);
        }
        VaultCommand::Edit {
            entry,
            label,
            hint,
            all_bots,
            bot,
        } => {
            // The Space refuses an edit that names no change too, but the
            // command answers with the flags a User typed here.
            let update = vault_edit(entry, label, hint, all_bots, bot)?;
            let result = client::command(&credential, CommandCall::VaultUpdate(update)).await?;
            println!("Updated Vault entry {}.", id_of(&result, "entry")?);
        }
        VaultCommand::Replace { entry } => {
            // Name the entry in the prompt: a value is written once, and the
            // User checks which entry receives it before typing it.
            let (label, name) = vault_entry_naming(&credential, entry).await?;
            let value = vault_value(&format!("New value for {label} ({name}): "))?;
            let result = client::command(
                &credential,
                CommandCall::VaultReplace {
                    entry,
                    value: value.into(),
                },
            )
            .await?;
            println!(
                "Replaced the value of Vault entry {}.",
                id_of(&result, "entry")?
            );
        }
        VaultCommand::Remove { entry } => {
            let result = client::command(&credential, CommandCall::VaultRemove { entry }).await?;
            println!("Removed Vault entry {}.", id_of(&result, "entry")?);
        }
        VaultCommand::Submit { request } => {
            // Present the request before asking for the value, so the User
            // checks what they answer; a request that already ended adds no
            // value to the Vault.
            let card = credential_card(&credential, request).await?;
            println!("{}", card.render());
            let value = vault_value(&card.prompt())?;
            let result = client::command(
                &credential,
                CommandCall::VaultSubmit {
                    request,
                    value: value.into(),
                },
            )
            .await?;
            println!("{}", submitted_line(&result, request)?);
        }
    }

    Ok(())
}

/// Refuses a Vault kind this build cannot store, naming the kind it can.
fn accept_vault_kind(kind: VaultKind) -> Result<()> {
    if kind.is_usable() {
        return Ok(());
    }
    bail!("`neha vault set` saves a secret entry; this build cannot store a {kind} Vault entry")
}

/// Builds the `vault_update` an edit sends.
///
/// Only the fields the command named change; an edit that names none is
/// refused here rather than sent as a command the Space would refuse anyway.
fn vault_edit(
    entry: Id,
    label: Option<String>,
    hint: Option<String>,
    all_bots: bool,
    bot: Vec<Id>,
) -> Result<VaultUpdate> {
    if label.is_none() && hint.is_none() && !all_bots && bot.is_empty() {
        bail!("a Vault edit changes --label, --hint, --all-bots, or --bot");
    }
    let bots = if all_bots {
        Some(VaultBots::All)
    } else if bot.is_empty() {
        None
    } else {
        Some(VaultBots::Chosen(bot))
    };

    Ok(VaultUpdate {
        entry,
        label,
        hint,
        bots,
    })
}

/// Reads the label and name of one of the caller's Vault entries, for a
/// prompt.
///
/// An entry the caller does not hold is refused here rather than as a Space
/// error: a replacement would otherwise collect a value it cannot store.
async fn vault_entry_naming(credential: &Credential, entry: Id) -> Result<(String, String)> {
    let list = client::command(credential, CommandCall::VaultList { chat: None }).await?;
    let wanted = entry.to_string();
    let found = list["entries"]
        .as_array()
        .context("no Vault entries in the answer")?
        .iter()
        .find(|view| view["entry"].as_str() == Some(wanted.as_str()))
        .with_context(|| format!("Vault entry {entry} is not found in your Vault"))?;

    Ok((
        visible_text(text_of(found, "label")?),
        visible_text(text_of(found, "name")?),
    ))
}

/// One row per Vault entry: entry, label, kind, hint, and who may use it.
fn vault_entry_rows(list: &Value) -> Result<Vec<String>> {
    list["entries"]
        .as_array()
        .context("no Vault entries in the answer")?
        .iter()
        .map(vault_entry_row)
        .collect()
}

/// Formats one Vault entry as a single line.
///
/// An entry whose sealed value the Space cannot read is marked as needing
/// attention: its other fields still print, and replacing the value repairs it.
/// The line ends with when a Bot last used the entry, or that it never did.
///
/// A Space written before it answered last use omits the field; the row then
/// ends after the metadata instead of claiming the entry was never used.
fn vault_entry_row(entry: &Value) -> Result<String> {
    let mut row = format!(
        "{}  {}  {}  {}  {}",
        id_of(entry, "entry")?,
        visible_text(text_of(entry, "label")?),
        text_of(entry, "kind")?,
        visible_text(text_of(entry, "hint")?),
        vault_bots_label(&entry["bots"])?,
    );
    if entry["readable"].as_bool() == Some(false) {
        row.push_str("  needs attention");
    }
    if let Some(last_used) = entry.get("last_used") {
        row.push_str("  ");
        row.push_str(&vault_last_used_label(last_used)?);
    }

    Ok(row)
}

/// The way one Vault entry says when a Bot last used it.
///
/// The timestamp is the Space's RFC 3339 UTC instant. The Bot's current name
/// follows when the record still holds that Bot; a removed Bot leaves the
/// timestamp alone.
fn vault_last_used_label(last_used: &Value) -> Result<String> {
    if last_used.is_null() {
        return Ok("never used".to_owned());
    }
    let at = text_of(last_used, "at")?;

    Ok(match last_used["bot_name"].as_str() {
        Some(name) => format!("last used {at} by {}", visible_text(name)),
        None => format!("last used {at}"),
    })
}

/// The way one Vault entry says which Bots may use it.
fn vault_bots_label(bots: &Value) -> Result<String> {
    let bots: VaultBots =
        serde_json::from_value(bots.clone()).context("the answer's bots are not a Bot list")?;
    Ok(match bots {
        VaultBots::All => "bots all".to_owned(),
        VaultBots::Chosen(bots) => format!(
            "bots {}",
            bots.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
    })
}

/// One row per pending credential request: request, Bot, Chat, label, purpose.
fn vault_request_rows(list: &Value) -> Result<Vec<String>> {
    list["requests"]
        .as_array()
        .context("no credential requests in the answer")?
        .iter()
        .map(vault_request_row)
        .collect()
}

/// Formats one credential request as a single line.
fn vault_request_row(request: &Value) -> Result<String> {
    Ok(format!(
        "{}  bot {}  chat {}  {}  {}",
        id_of(request, "request")?,
        id_of(request, "bot")?,
        id_of(request, "chat")?,
        visible_text(text_of(request, "label")?),
        visible_text(text_of(request, "purpose")?),
    ))
}

/// The value a Vault command sends: the environment's, or a hidden prompt's.
///
/// A value argument would outlive the command in a shell history and a process
/// listing, so the environment is its only non-interactive source. The value is
/// returned as written: a secret is never trimmed or rewritten.
fn vault_value(prompt: &str) -> Result<String> {
    if let Some(value) = vault_value_environment()? {
        return Ok(value);
    }
    if !std::io::stdin().is_terminal() {
        bail!("a Vault value needs NEHA_VAULT_VALUE when stdin is not a terminal");
    }
    prompt_vault_value(prompt)?.context("a Vault value is not empty")
}

/// The value `NEHA_VAULT_VALUE` carries, when the environment carries one.
fn vault_value_environment() -> Result<Option<String>> {
    match std::env::var("NEHA_VAULT_VALUE") {
        Ok(value) if value.is_empty() => bail!("NEHA_VAULT_VALUE is empty"),
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => bail!("NEHA_VAULT_VALUE is not usable: {error}"),
    }
}

/// Reads a Vault value from a prompt that hides it; `None` when the User
/// entered nothing, which leaves a waiting request unanswered.
fn prompt_vault_value(prompt: &str) -> Result<Option<String>> {
    let value = rpassword::prompt_password(prompt).context("cannot read the Vault value")?;
    Ok((!value.is_empty()).then_some(value))
}

/// One waiting credential request as the CLI presents it, read from
/// `vault_list`.
struct CredentialCard {
    request: Id,
    run: Id,
    chat: Id,
    bot: Id,
    kind: String,
    name: String,
    label: String,
    purpose: String,
}

impl CredentialCard {
    /// Reads the card from the answer's request view.
    fn from_view(view: &Value) -> Result<Self> {
        Ok(Self {
            request: id_of(view, "request")?,
            run: id_of(view, "run")?,
            chat: id_of(view, "chat")?,
            bot: id_of(view, "bot")?,
            kind: text_of(view, "kind")?.to_owned(),
            name: visible_text(text_of(view, "name")?),
            label: visible_text(text_of(view, "label")?),
            purpose: visible_text(text_of(view, "purpose")?),
        })
    }

    /// Renders the card above the prompt, in the approval card's shape.
    fn render(&self) -> String {
        format!(
            "Credential request {} for {}\n  bot {} in chat {}\n  run {}\n  name {} ({})\n  purpose: {}\n  The value goes to the Vault and never enters the Chat.",
            self.request,
            self.label,
            self.bot,
            self.chat,
            self.run,
            self.name,
            self.kind,
            self.purpose
        )
    }

    /// The prompt that asks for the value.
    fn prompt(&self) -> String {
        format!("Value for {}: ", self.label)
    }
}

/// Reads one pending credential request from the caller's Vault list.
async fn credential_card(credential: &Credential, request: Id) -> Result<CredentialCard> {
    let list = client::command(credential, CommandCall::VaultList { chat: None }).await?;
    let wanted = request.to_string();
    let found = list["requests"]
        .as_array()
        .context("no credential requests in the answer")?
        .iter()
        .find(|view| view["request"].as_str() == Some(wanted.as_str()))
        .with_context(|| format!("credential request {request} is not waiting for you"))?;

    CredentialCard::from_view(found)
}

/// The line that tells a script how to answer a waiting credential request.
fn credential_advice(run: Id, request: Id) -> String {
    format!(
        "run {run} is waiting for credential request {request}; answer with `neha vault submit {request}`"
    )
}

/// The line that reports one answered credential request.
fn submitted_line(result: &Value, request: Id) -> Result<String> {
    if result["status"].as_str() == Some("expired") {
        bail!("Credential request {request} expired; no Vault entry was saved.");
    }
    let entry = id_of(result, "entry")?;
    let run = id_of(result, "run")?;

    Ok(format!(
        "Saved Vault entry {entry} for request {request}; run {run} continues."
    ))
}

/// What an approval view said about an Always allow's reach.
#[derive(Clone, Debug, PartialEq, Eq)]
enum LastingScope {
    /// The view had no field; the CLI may derive a scope from the action.
    Missing,
    /// The Space said this action has no lasting scope.
    Unavailable,
    /// The Space named the scope.
    Named(String),
}

/// The English sentence a recorded range reads as in a terminal.
///
/// The record names the range rather than a sentence, so the browser can word
/// it in the reader's language; the CLI is English and words it here.
fn scope_text(scope: &Value) -> Option<String> {
    // A Space from before the upgrade sends the range as one sentence.
    if let Some(said) = scope.as_str() {
        return (!said.is_empty()).then(|| said.to_owned());
    }
    let kind = scope.as_object()?;
    if let Some(shell) = kind.get("shell") {
        let prefix = shell.get("prefix")?.as_str()?;
        return Some(format!("shell commands starting with \"{prefix}\""));
    }
    if let Some(files) = kind.get("files") {
        let path = files.get("path")?.as_str()?;
        return Some(format!("files under \"{path}\""));
    }
    if kind.contains_key("root") {
        return Some("files in the Workspace root".to_owned());
    }
    if let Some(text) = kind.get("legacy") {
        return text
            .as_str()
            .filter(|said| !said.is_empty())
            .map(str::to_owned);
    }
    if let Some(tool) = kind.get("tool") {
        let tool = tool.get("tool")?.as_str()?;
        return Some(format!("all {tool} actions"));
    }
    if let Some(script) = kind.get("script") {
        let name = script.get("script")?.as_str()?;
        let skill = script.get("skill")?.as_str()?;
        return Some(format!("the script {name} of skill {skill}"));
    }
    if let Some(server) = kind.get("server") {
        let server = server.get("server")?.as_str()?;
        return Some(format!("this tool of {server}"));
    }
    if let Some(grant) = kind.get("grant") {
        let folder = grant.get("folder")?.as_str()?;
        return Some(format!("writes under {folder}"));
    }
    None
}

/// One approval as the interactive prompt shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ApprovalCard {
    /// The approval identifier.
    approval: Id,
    /// The tool that asked.
    tool: String,
    /// The short text the Space wrote.
    summary: String,
    /// The reason the Space gave.
    reason: String,
    /// Whether no rule can judge the action, so the reason cannot name one.
    ambiguous: bool,
    /// The cautions the Space named for the action.
    cautions: Vec<String>,
    /// What an Always allow would cover, as the Space said or left out.
    lasting_scope: LastingScope,
    /// The directory the run works in, when it named one.
    cwd: Option<String>,
    /// The arguments the action runs with.
    arguments: Value,
    /// The action belongs to a Group, where an Allow covers one action only.
    group: bool,
}

impl ApprovalCard {
    /// Reads one card from the Space's approval view.
    fn from_view(approval: &Value) -> Result<Self> {
        Ok(Self {
            approval: entity_id(approval, &["approval"])?,
            tool: text_of(approval, "tool")?.to_owned(),
            summary: approval["summary"].as_str().unwrap_or_default().to_owned(),
            reason: text_of(approval, "reason")?.to_owned(),
            ambiguous: approval["ambiguous"].as_bool().unwrap_or(false),
            cautions: approval["cautions"]
                .as_array()
                .map(|cautions| {
                    cautions
                        .iter()
                        .filter_map(|caution| caution.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            lasting_scope: match approval.get("lasting_scope") {
                None => LastingScope::Missing,
                Some(Value::Null) => LastingScope::Unavailable,
                Some(scope) => scope_text(scope)
                    .map(LastingScope::Named)
                    .unwrap_or(LastingScope::Unavailable),
            },
            arguments: approval.get("arguments").cloned().unwrap_or(Value::Null),
            cwd: approval["cwd"].as_str().map(str::to_owned),
            group: false,
        })
    }

    /// Returns whether the Space would accept a lasting answer.
    fn offers_always(&self) -> bool {
        self.always_scope().is_some()
    }

    /// Returns the card's lines about the cautions the Space named.
    ///
    /// The Space names the cautions; a record written before the cautions list
    /// names none, and the card then shows no caution. The CLI does not derive
    /// a caution from the tool, because a tool alone cannot say what an action
    /// changes or shares.
    fn caution_texts(&self) -> Vec<&'static str> {
        self.cautions
            .iter()
            .filter_map(|caution| match caution.as_str() {
                "not_undoable" => Some("This action cannot be undone."),
                "changes_security" => Some("This action changes sign-in or security settings."),
                "shares_data" => Some("This action shares data outside this chat."),
                _ => None,
            })
            .collect()
    }

    /// Returns what an Always allow would cover, when the prompt offers it.
    ///
    /// The Space decides whether a lasting rule is possible: an unavailable
    /// scope means no Always allow at all. A missing field is derived locally
    /// from the tool and its arguments, but only when that derivation is
    /// possible; the User never grants a lasting rule without seeing its
    /// reach.
    fn always_scope(&self) -> Option<String> {
        if self.group
            || self.reason != "rule"
                && self.reason != "grant"
                && self.reason != "first_script_run"
                && self.reason != "first_mcp_call"
                && self.reason != "first_screen_use"
        {
            return None;
        }

        match &self.lasting_scope {
            LastingScope::Named(scope) => Some(escape_text(scope)),
            LastingScope::Unavailable => None,
            LastingScope::Missing => self.derived_scope(),
        }
    }

    /// Derives a lasting scope from the tool and its arguments.
    fn derived_scope(&self) -> Option<String> {
        match self.tool.as_str() {
            "shell" => self
                .arguments
                .get("command")
                .and_then(Value::as_str)
                .and_then(|command| command.split_whitespace().next())
                .map(|word| format!("shell commands starting with \"{}\"", escape_text(word))),
            "read_file" | "write_file" | "list_files" => self
                .arguments
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .map(file_scope),
            _ => None,
        }
    }

    /// Returns the reason as the card reads it.
    fn reason_text(&self) -> String {
        // The first use of a Local Computer is the reason even if something
        // else is true; then ambiguity wins because no rule can name what
        // asked.
        if self.reason == "first_use_local" {
            "first use of your Local Computer".to_owned()
        } else if self.ambiguous {
            "a form no rule can judge".to_owned()
        } else if self.reason == "rule" {
            "a rule you set".to_owned()
        } else if self.reason == "grant" {
            "a folder you have not granted".to_owned()
        } else if self.reason == "first_script_run" {
            "the first run of a skill's script".to_owned()
        } else if self.reason == "first_mcp_call" {
            "the first call of an MCP server's tool".to_owned()
        } else if self.reason == "first_screen_use" {
            "the Bot asks to use the screen".to_owned()
        } else {
            self.reason.clone()
        }
    }

    /// Returns the keys the prompt offers.
    fn options(&self) -> &'static str {
        if self.offers_always() {
            "[a]llow / [A]lways allow / [d]eny / [q]uit"
        } else {
            "[a]llow / [d]eny / [q]uit"
        }
    }

    /// Returns the answers the prompt accepts.
    fn answers(&self) -> &'static str {
        if self.offers_always() {
            "a, A, d"
        } else {
            "a, d"
        }
    }

    /// Renders the approval card; the prompt is printed by the reader.
    fn render(&self) -> String {
        let summary = if self.summary.is_empty() {
            String::new()
        } else {
            format!("\n  {}", escape_text(&self.summary))
        };
        // The action lands in the directory the run works in, when it named
        // one; the line comes with the action it belongs to.
        let cwd = self
            .cwd
            .as_deref()
            .filter(|cwd| !cwd.is_empty())
            .map(|cwd| format!("\n  in {}", escape_text(cwd)))
            .unwrap_or_default();

        let scope = self
            .always_scope()
            .map(|scope| format!("\n  Always allow covers: {scope}"))
            .unwrap_or_default();

        // One line per caution, and none at all when the Space names none.
        let cautions = self
            .caution_texts()
            .iter()
            .map(|caution| format!("\n  {caution}"))
            .collect::<String>();

        format!(
            "Approval {} for {}{}{}\n  reason: {}{}{}",
            self.approval,
            escape_text(&self.tool),
            summary,
            cwd,
            self.reason_text(),
            scope,
            cautions
        )
    }
}

/// The answer a User gave to a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decision {
    /// Allow this one action.
    Allow,
    /// Allow this kind of action from now on.
    AlwaysAllow,
    /// Deny the action; the run stops.
    Deny,
    /// Leave the run waiting.
    Quit,
}

/// Maps one line of input to an answer.
fn decision_from_input(line: &str, always_available: bool) -> Option<Decision> {
    match line.trim() {
        "a" => Some(Decision::Allow),
        "A" if always_available => Some(Decision::AlwaysAllow),
        "d" => Some(Decision::Deny),
        "q" => Some(Decision::Quit),
        _ => None,
    }
}

/// Asks until the User gives an answer the card offers.
fn read_decision(
    card: &ApprovalCard,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Decision> {
    loop {
        write!(output, "{} ", card.options())?;
        output.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            // A terminal that closed cannot answer; leave the run waiting.
            return Ok(Decision::Quit);
        }
        if let Some(decision) = decision_from_input(&line, card.offers_always()) {
            return Ok(decision);
        }
        writeln!(output, "answer {}; q quits.", card.answers())?;
    }
}

/// The line that tells a script how to answer a waiting run.
fn waiting_advice(run: Id, approval: Id) -> String {
    format!(
        "run {run} is waiting for approval {approval}; answer with `neha approval allow {approval}`"
    )
}

/// The line that tells a User how to answer a waiting Question.
fn waiting_question_advice(run: Id, question: Id, conversation: Id, group: bool) -> String {
    let target = if group { "--group" } else { "--chat" };
    format!(
        "run {run} is waiting for question {question}; answer with \
         `neha chat send {target} {conversation} <text>`, or skip with \
         `neha question skip {question}`"
    )
}

/// The line that tells a script a run waits for a takeover answer.
fn takeover_advice(run: Id) -> String {
    format!("run {run} is waiting for takeover; answer it in the web app")
}

/// The line that says how a terminal gives a held screen back.
///
/// The command names the Bot the run belongs to, which the wait's view carries.
/// A view from a record written before the wait named it falls back to the
/// placeholder the User replaces.
fn control_release_advice(view: &Value) -> String {
    match view["bot"].as_str() {
        Some(bot) => format!(
            "Give the screen back from a terminal with `neha computer control release {bot}`."
        ),
        None => "Give the screen back from a terminal with `neha computer control release <bot>`."
            .to_owned(),
    }
}

/// The prompt a waiting takeover request offers a terminal.
const TAKEOVER_OPTIONS: &str = "Take control in the web app, or type `n` for Not now:";

/// One line of a terminal's answer to a takeover request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TakeoverChoice {
    /// The User takes the screen in the web app; the command keeps following.
    TakeControl,
    /// Let the Bot continue without the User.
    NotNow,
}

/// Maps one line of input to an answer to a takeover request.
fn takeover_choice_from_input(line: &str) -> Option<TakeoverChoice> {
    // The answer is two words at most; the spacing between them is not part
    // of the choice.
    let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
    match words.to_lowercase().as_str() {
        "now" => Some(TakeoverChoice::TakeControl),
        "n" | "not now" => Some(TakeoverChoice::NotNow),
        _ => None,
    }
}

/// Asks until the User gives an answer the prompt offers.
///
/// `None` means the terminal closed without an answer, which leaves the run
/// waiting for another client.
fn read_takeover_choice(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Option<TakeoverChoice>> {
    loop {
        write!(output, "{TAKEOVER_OPTIONS} ")?;
        output.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if let Some(choice) = takeover_choice_from_input(&line) {
            return Ok(Some(choice));
        }
        writeln!(output, "answer now, not now, or n.")?;
    }
}

/// What following a run stopped at.
enum Follow {
    /// The run ended; this is its last view.
    Finished(Value),
    /// The run still waits for the User, who answers a Question, an
    /// approval, a credential request, or a takeover request from another client.
    Waiting,
}

/// What following a run did with a waiting credential request.
enum CredentialFollow {
    /// The value was submitted; the run continues.
    Submitted,
    /// The run still waits for the User to answer the request.
    Waiting,
}

/// Follows one run, answering approvals, credential requests, and takeover
/// requests on a terminal and reporting Questions and script waits.
///
/// A wait for control belongs to the web panel: this command keeps following
/// and prints the reason once. A takeover request offers two answers, and a
/// User who takes control in the browser keeps the command following.
async fn follow_run(
    credential: &Credential,
    chat: Id,
    run: Id,
    progress: &mut chats::Progress,
    group: bool,
    announce_wait: bool,
) -> Result<Follow> {
    // The takeover request this terminal already answered or left, so a run
    // that keeps waiting for the screen is not asked about twice.
    let mut handled_takeover: Option<String> = None;
    // Whether the line that says the User holds the screen was printed.
    let mut control_reported = false;
    loop {
        let view = client::wait_for_run_until(
            credential,
            run,
            |view| progress.observed(view),
            |view| {
                let reason = view["waiting"]["reason"].as_str();
                if reason == Some("control") {
                    if !control_reported {
                        control_reported = true;
                        println!(
                            "The User is using the Bot's screen; the Bot continues after they \
                             finish. {}",
                            control_release_advice(view)
                        );
                    }
                    // Nothing this terminal can do: the screen is given back
                    // in the web app or by `neha computer control release`.
                    return false;
                }
                if reason == Some("takeover") {
                    // An accepted request waits for the screen, which only
                    // the web app can take; another request is asked about.
                    if view["waiting"]["answer"].as_str() == Some("take_control") {
                        if !control_reported {
                            control_reported = true;
                            println!(
                                "The User accepted the Bot's request and is using its screen; \
                                 the Bot continues after they finish. {}",
                                control_release_advice(view)
                            );
                        }
                        return false;
                    }
                    if handled_takeover.as_deref() == view["waiting"]["request"].as_str() {
                        return false;
                    }
                }
                true
            },
        )
        .await?;
        if view["status"].as_str() != Some("waiting") {
            return Ok(Follow::Finished(view));
        }
        // A waiting run waits on exactly one card: a credential request it
        // asked for, a takeover request, an approval, or a Question. The request is read
        // from the Vault list so this command shows the same card every client
        // shows.
        if let Some(request) = view["vault_request"].as_str() {
            let request = request
                .parse()
                .context("the run names no credential request")?;
            if let CredentialFollow::Waiting = answer_credential(credential, run, request).await? {
                return Ok(Follow::Waiting);
            }
            continue;
        }
        if let Some(question) = view["question"].as_str() {
            let question = question
                .parse()
                .context("the run names no valid Question")?;
            if std::io::stdin().is_terminal() {
                let directory = approvals::question_directory(credential, Some(chat), None).await?;
                let found = approvals::find_question(&directory.questions, question)?
                    .with_context(|| format!("Question {question} is no longer waiting"))?;
                approvals::write_question_details(
                    &mut std::io::stdout().lock(),
                    &found,
                    &directory.bots,
                    &directory.conversations,
                )?;
            }
            if announce_wait {
                println!("{}", waiting_question_advice(run, question, chat, group));
            }
            return Ok(Follow::Waiting);
        }
        let wait = view.get("waiting").filter(|wait| !wait.is_null());
        if let Some(wait) = wait {
            // Only a takeover reaches a terminal; the closure polls a wait
            // for control on its own.
            let sentence = wait["text"].as_str().unwrap_or_default().to_owned();
            // The answer binds to the request it answers: a later request of
            // the same run is a different Card.
            let Ok(request) = id_of(wait, "request") else {
                // A record written before a request had an identity cannot be
                // answered from a terminal.
                println!("{}", takeover_advice(run));
                return Ok(Follow::Waiting);
            };
            handled_takeover = Some(request.to_string());
            println!(
                "The Bot asks you to take control: {}",
                escape_text(&sentence)
            );
            if !std::io::stdin().is_terminal() {
                println!("{}", takeover_advice(run));
                return Ok(Follow::Waiting);
            }
            let choice = {
                let stdin = std::io::stdin();
                let mut input = stdin.lock();
                let stdout = std::io::stdout();
                let mut output = stdout.lock();
                read_takeover_choice(&mut input, &mut output)?
            };
            match choice {
                None => {
                    println!("{}", takeover_advice(run));
                    return Ok(Follow::Waiting);
                }
                Some(TakeoverChoice::NotNow) => {
                    client::command(
                        credential,
                        CommandCall::TakeoverDecide {
                            run,
                            request,
                            take_control: false,
                        },
                    )
                    .await?;
                    // The answer is resolved; a later request asks again.
                    handled_takeover = None;
                }
                Some(TakeoverChoice::TakeControl) => {
                    println!("Take control in the web app; this command keeps following the run.");
                }
            }
            continue;
        }
        let approval = id_of(&view, "approval")?;
        if !std::io::stdin().is_terminal() {
            if announce_wait {
                println!("{}", waiting_advice(run, approval));
            }
            return Ok(Follow::Waiting);
        }
        let card = approval_card(credential, chat, approval).await?;
        let card = ApprovalCard { group, ..card };
        println!("{}", card.render());
        let decision = {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let stdout = std::io::stdout();
            let mut output = stdout.lock();
            read_decision(&card, &mut input, &mut output)?
        };
        let (allow, lasting) = match decision {
            Decision::Quit => {
                if announce_wait {
                    println!("{}", waiting_advice(run, approval));
                }
                return Ok(Follow::Waiting);
            }
            Decision::Allow => (true, false),
            Decision::AlwaysAllow => (true, true),
            Decision::Deny => (false, false),
        };
        client::command(
            credential,
            CommandCall::ApprovalDecide {
                approval,
                allow,
                lasting,
            },
        )
        .await?;
    }
}

/// Asks for one waiting credential request's value and submits it, or reports
/// the request for a later `neha vault submit`.
///
/// The follow prompt always asks: a value already in the environment belongs to
/// a script that runs a Vault command, not to an interactive send.
async fn answer_credential(
    credential: &Credential,
    run: Id,
    request: Id,
) -> Result<CredentialFollow> {
    let card = credential_card(credential, request).await?;
    println!("{}", card.render());
    if !std::io::stdin().is_terminal() {
        println!("{}", credential_advice(run, request));
        return Ok(CredentialFollow::Waiting);
    }
    let Some(value) = prompt_vault_value(&card.prompt())? else {
        // An empty answer leaves the request waiting, like quitting an
        // approval card.
        println!("{}", credential_advice(run, request));
        return Ok(CredentialFollow::Waiting);
    };
    let result = client::command(
        credential,
        CommandCall::VaultSubmit {
            request,
            value: value.into(),
        },
    )
    .await?;
    println!("{}", submitted_line(&result, request)?);

    Ok(CredentialFollow::Submitted)
}

/// Reads one waiting approval's card from the Space.
async fn approval_card(credential: &Credential, chat: Id, approval: Id) -> Result<ApprovalCard> {
    let list = client::command(credential, CommandCall::ApprovalList { chat: Some(chat) }).await?;
    let found = find_entity(&list, "approval", approval)?
        .with_context(|| format!("approval {approval} is no longer waiting"))?;

    ApprovalCard::from_view(&found)
}

/// The line that tells the User how to pair this PC, when a ticket is waiting.
///
/// A Space with no Admin yet has no ticket, so there is nothing to pair with
/// until someone joins; the hint is printed only once a ticket exists.
fn pairing_hint(local_ticket: Option<&std::path::Path>) -> Option<&'static str> {
    local_ticket.map(|_| "Pair this PC: neha computer pair")
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::surface::VaultUpdate;
    use neha::time::Timestamp;
    use neha::vault::{VaultBots, VaultKind};
    use serde_json::{Value, json};

    use super::{providers, write_plan, write_run};

    use clap::Parser as _;

    use super::{
        Cli, RunCommand, Top, bot::computer_kind_label, bot::parse_bot_computer,
        computer::ComputerCommand, computer::ControlCommand, pairing_hint, parse_thinking,
    };

    use super::{
        ApprovalCard, Decision, LastingScope, TakeoverChoice, control_release_advice,
        decision_from_input, escape_text, read_decision, read_takeover_choice, takeover_advice,
        takeover_choice_from_input, waiting_advice, waiting_question_advice,
    };

    use super::chats::{ChatCommand, GroupCommand, chat_read_rows, space_file_name};

    use super::approvals::{
        ApprovalCommand, QuestionCommand, RuleCommand, RuleEffectChoice, approval_decision_line,
        approval_row, decision_line, pending_question_for, print_question_decision,
        question_answer, question_row, question_state, remaining_minutes, rule_add_line,
        rule_add_report, rule_rows, validate_rule_arguments, write_approval_details,
    };

    use super::{CleanupStyle, bot::BotMcpCommand, bot::BotSkillCommand, cleanup_notice};

    use super::bot::{
        BotCommand, MemoryCommand, byte_size, confirm_bot_delete, confirm_full_access, listed_user,
        memory_rows, normalized_grant, sharing_label, write_access,
    };

    use super::{
        VaultCommand, accept_vault_kind, parse_vault_kind, vault_edit, vault_entry_row,
        vault_request_row,
    };

    /// Parses a CLI command line.
    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn bot_delete_parses_and_requires_an_explicit_confirmation() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        let command = parse(&["bot", "delete", &bot_text, "--yes"]);
        let Top::Bot {
            command: super::bot::BotCommand::Delete { bot: shown, yes },
        } = command
        else {
            panic!("expected bot delete");
        };
        assert_eq!(shown, bot);
        assert!(yes);

        let mut output = Vec::new();
        confirm_bot_delete(bot, true, false, &mut "no".as_bytes(), &mut output).unwrap();
        assert!(output.is_empty(), "--yes asks no question");
        let error = confirm_bot_delete(bot, false, false, &mut "yes".as_bytes(), &mut output)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--yes"), "{error}");

        output.clear();
        confirm_bot_delete(bot, false, true, &mut "yes\n".as_bytes(), &mut output).unwrap();
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("Type yes to confirm")
        );
        for answer in ["no\n", ""] {
            assert!(
                confirm_bot_delete(bot, false, true, &mut answer.as_bytes(), &mut Vec::new(),)
                    .is_err(),
                "a declined or closed confirmation must not delete"
            );
        }
    }

    /// A card for one tool; absent Space fields exercise the local fallbacks.
    fn approval_card(tool: &str, reason: &str) -> ApprovalCard {
        ApprovalCard {
            approval: Id::new(),
            tool: tool.to_owned(),
            summary: "printf approved > proof.txt".to_owned(),
            reason: reason.to_owned(),
            ambiguous: false,
            cautions: Vec::new(),
            lasting_scope: LastingScope::Missing,
            cwd: None,
            arguments: json!({"command": "printf approved > proof.txt"}),
            group: false,
        }
    }

    #[test]
    fn provider_connect_catalog_and_bot_model_parse() {
        let connect = Cli::try_parse_from([
            "neha",
            "provider",
            "connect",
            "openai",
            "--protocol",
            "openai-responses",
            "--thinking",
            "high",
        ])
        .unwrap();
        let Top::Provider {
            command:
                providers::ProviderCommand::Connect {
                    vendor,
                    protocol,
                    thinking,
                    ..
                },
        } = connect.command
        else {
            panic!("expected provider connect");
        };
        assert_eq!(vendor, "openai");
        assert_eq!(
            protocol,
            Some(neha::surface::ProviderProtocol::OpenAiResponses)
        );
        assert_eq!(thinking, Some(neha::surface::ThinkingLevel::High));

        let status = Cli::try_parse_from(["neha", "catalog", "status"]).unwrap();
        assert!(matches!(
            status.command,
            Top::Catalog {
                command: providers::CatalogCommand::Status
            }
        ));

        let discover = Cli::try_parse_from([
            "neha",
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:9000/v1",
            "--discover",
        ])
        .unwrap();
        let Top::Provider {
            command:
                providers::ProviderCommand::Add {
                    discover, models, ..
                },
        } = discover.command
        else {
            panic!("expected provider add");
        };
        assert!(discover);
        assert!(models.is_empty());

        let model = Id::new();
        let update = Cli::try_parse_from([
            "neha",
            "bot",
            "set",
            &model.to_string(),
            "--model",
            &model.to_string(),
            "--thinking",
            "low",
        ])
        .unwrap();
        let Top::Bot {
            command:
                super::bot::BotCommand::Set {
                    bot,
                    model: selected,
                    thinking,
                    reset_model,
                    reset_thinking,
                },
        } = update.command
        else {
            panic!("expected bot set");
        };
        assert_eq!(bot, model);
        assert_eq!(selected, Some(model));
        assert_eq!(thinking, Some(neha::surface::ThinkingLevel::Low));
        assert!(!reset_model, "choosing a Model is not a reset");
        assert!(!reset_thinking, "choosing a level is not a reset");

        let reset = Cli::try_parse_from([
            "neha",
            "bot",
            "set",
            &model.to_string(),
            "--reset-model",
            "--reset-thinking",
        ])
        .unwrap();
        let Top::Bot {
            command:
                super::bot::BotCommand::Set {
                    model: selected,
                    thinking,
                    reset_model,
                    reset_thinking,
                    ..
                },
        } = reset.command
        else {
            panic!("expected bot set");
        };
        assert!(selected.is_none());
        assert!(thinking.is_none());
        assert!(reset_model);
        assert!(reset_thinking);
    }

    #[test]
    fn the_bot_computer_choice_parses_local_hosted_and_an_id() {
        assert_eq!(
            parse_bot_computer("local").unwrap(),
            neha::surface::BotComputer::Local
        );
        assert_eq!(
            parse_bot_computer("hosted").unwrap(),
            neha::surface::BotComputer::Hosted
        );
        let computer = Id::new();
        assert_eq!(
            parse_bot_computer(&computer.to_string()).unwrap(),
            neha::surface::BotComputer::Id(computer)
        );
        for value in ["", "managed", "real", "not-a-computer"] {
            let error = parse_bot_computer(value).unwrap_err().to_string();
            assert!(
                error.contains("local, hosted, or a Computer id"),
                "{value:?}: {error}"
            );
        }
    }

    #[test]
    fn model_thinking_set_and_reset_parse_their_levels() {
        let model = Id::new().to_string();
        let set = parse(&[
            "model",
            "thinking",
            "set",
            &model,
            "--level",
            "high=xhigh",
            "--level",
            "off=",
        ]);
        let Top::Model {
            command: providers::ModelCommand::Thinking { action },
        } = set
        else {
            panic!("model thinking set parses");
        };
        let providers::ModelThinkingCommand::Set {
            model: set_model,
            levels,
        } = action
        else {
            panic!("set carries its levels");
        };
        assert_eq!(set_model.to_string(), model);
        assert_eq!(levels, vec!["high=xhigh".to_owned(), "off=".to_owned()]);
        assert_eq!(
            providers::parse_thinking_level("high=xhigh").unwrap(),
            neha::surface::ThinkingLevelInput {
                level: neha::surface::ThinkingLevel::High,
                api: Some("xhigh".to_owned()),
            }
        );
        assert_eq!(
            providers::parse_thinking_level("off").unwrap(),
            neha::surface::ThinkingLevelInput {
                level: neha::surface::ThinkingLevel::Off,
                api: None,
            }
        );
        assert!(
            super::Cli::try_parse_from(["neha", "model", "thinking", "set", "m1"]).is_err(),
            "a set needs at least one --level"
        );

        let reset = parse(&["model", "thinking", "reset", &model]);
        let Top::Model {
            command: providers::ModelCommand::Thinking { action },
        } = reset
        else {
            panic!("model thinking reset parses");
        };
        assert!(matches!(
            action,
            providers::ModelThinkingCommand::Reset { .. }
        ));
    }

    #[test]
    fn a_provider_protocol_and_thinking_level_parse() {
        assert_eq!(
            providers::parse_protocol("chat-completions").unwrap(),
            neha::surface::ProviderProtocol::ChatCompletions
        );
        assert_eq!(
            providers::parse_protocol("openai-responses").unwrap(),
            neha::surface::ProviderProtocol::OpenAiResponses
        );
        assert_eq!(
            providers::parse_protocol("anthropic-messages").unwrap(),
            neha::surface::ProviderProtocol::AnthropicMessages
        );
        assert!(providers::parse_protocol("grpc").is_err());
        assert_eq!(
            parse_thinking("off").unwrap(),
            neha::surface::ThinkingLevel::Off
        );
        assert_eq!(
            parse_thinking("minimal").unwrap(),
            neha::surface::ThinkingLevel::Minimal
        );
        assert_eq!(
            parse_thinking("max").unwrap(),
            neha::surface::ThinkingLevel::Max
        );
        assert!(parse_thinking("turbo").is_err());

        let provider = parse(&[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:9000/v1",
            "--protocol",
            "openai-responses",
            "--model",
            "m",
            "--thinks",
            "--thinking",
            "high",
        ]);
        let Top::Provider {
            command:
                providers::ProviderCommand::Add {
                    protocol,
                    thinks,
                    thinking,
                    ..
                },
        } = provider
        else {
            panic!("expected provider add");
        };
        assert_eq!(protocol, neha::surface::ProviderProtocol::OpenAiResponses);
        assert!(thinks);
        assert_eq!(thinking, Some(neha::surface::ThinkingLevel::High));

        let bot = parse(&["bot", "create", "Scout", "--thinking", "low"]);
        let Top::Bot {
            command: super::bot::BotCommand::Create { thinking, .. },
        } = bot
        else {
            panic!("expected bot create");
        };
        assert_eq!(thinking, Some(neha::surface::ThinkingLevel::Low));
    }

    #[test]
    fn the_pairing_hint_waits_for_a_ticket() {
        assert_eq!(
            pairing_hint(Some(std::path::Path::new(
                "/home/ada/.config/neha/local-computer.ticket"
            ))),
            Some("Pair this PC: neha computer pair")
        );
        assert_eq!(pairing_hint(None), None);
    }

    #[test]
    fn a_computer_kind_reads_local_and_hosted() {
        assert_eq!(computer_kind_label("local"), "Local");
        assert_eq!(computer_kind_label("hosted"), "Hosted");
        assert_eq!(computer_kind_label("future"), "future");
    }

    #[test]
    fn the_pair_command_takes_the_new_flags() {
        let cli = Cli::try_parse_from([
            "neha",
            "computer",
            "pair",
            "--space",
            "http://127.0.0.1:7337",
            "--ticket-file",
            "/home/ada/.config/neha/local-computer.ticket",
            "--workspace",
            "/home/ada/.neha/workspaces",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Top::Computer {
                command:
                    ComputerCommand::Pair {
                        space,
                        ticket_file,
                        workspace,
                        yes,
                    },
            } => {
                assert_eq!(space.as_deref(), Some("http://127.0.0.1:7337"));
                assert_eq!(
                    ticket_file.as_deref(),
                    Some(std::path::Path::new(
                        "/home/ada/.config/neha/local-computer.ticket"
                    ))
                );
                assert_eq!(
                    workspace.as_deref(),
                    Some(std::path::Path::new("/home/ada/.neha/workspaces"))
                );
                assert!(yes);
            }
            _ => panic!("the pair command did not parse"),
        }
    }

    #[test]
    fn computer_reset_takes_one_computer() {
        let id = neha::id::Id::new().to_string();
        let cli = Cli::try_parse_from(["neha", "computer", "reset", &id]).unwrap();
        match cli.command {
            Top::Computer {
                command: ComputerCommand::Reset { computer },
            } => assert_eq!(computer.to_string(), id),
            _ => panic!("the reset command did not parse"),
        }
    }

    #[test]
    fn computer_control_release_takes_one_bot() {
        let bot = Id::new();
        let cli = Cli::try_parse_from(["neha", "computer", "control", "release", &bot.to_string()])
            .unwrap();
        match cli.command {
            Top::Computer {
                command:
                    ComputerCommand::Control {
                        command: ControlCommand::Release { bot: shown },
                    },
            } => assert_eq!(shown, bot),
            _ => panic!("the control release command did not parse"),
        }
        assert!(
            Cli::try_parse_from(["neha", "computer", "control", "release"]).is_err(),
            "release names the Bot whose screen it gives back"
        );
    }

    #[test]
    fn the_machine_name_flag_is_gone_and_run_takes_a_workspace() {
        assert!(
            Cli::try_parse_from(["neha", "computer", "pair", "--name", "laptop"]).is_err(),
            "--name is no longer part of pairing"
        );
        let cli = Cli::try_parse_from([
            "neha",
            "computer",
            "run",
            "--workspace",
            "/home/ada/.neha/workspaces",
        ])
        .unwrap();
        match cli.command {
            Top::Computer {
                command: ComputerCommand::Run { workspace },
            } => assert_eq!(
                workspace.as_deref(),
                Some(std::path::Path::new("/home/ada/.neha/workspaces"))
            ),
            _ => panic!("the run command did not parse"),
        }
    }

    /// One run as `run show` reports it.
    fn run_view(status: &str, position: Option<u32>) -> serde_json::Value {
        let mut view = json!({
            "id": Id::new(),
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "status": status,
            "reply": null,
            "error": null,
            "usage": null,
            "steps": [],
            "actions": [],
            "plan": [],
        });
        if let Some(position) = position {
            view["position"] = position.into();
        }
        view
    }

    #[test]
    fn a_queued_run_shows_its_place_and_a_running_one_does_not() {
        let queued = run_view("queued", Some(2));
        let mut shown = Vec::new();
        write_run(&mut shown, &queued).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains("queued"), "{shown}");
        assert!(shown.contains("  position 2"), "{shown}");

        let running = run_view("running", None);
        let mut shown = Vec::new();
        write_run(&mut shown, &running).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(!shown.contains("position"), "{shown}");
    }

    #[test]
    fn a_run_plan_prints_each_line_and_its_done_count() {
        let mut view = run_view("succeeded", None);
        view["plan"] = json!([
            {"title": "Read the receipts", "state": "done"},
            {"title": "Buy the pass", "state": "doing"},
            {"title": "Email finance", "state": "pending"},
        ]);
        let mut shown = Vec::new();
        write_plan(&mut shown, &view).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        let run = view["id"].as_str().unwrap();
        assert!(
            shown.starts_with(&format!("Plan for run {run}: 1 of 3 done\n")),
            "{shown}"
        );
        assert!(shown.contains("  [done] Read the receipts"), "{shown}");
        assert!(shown.contains("  [doing] Buy the pass"), "{shown}");
        assert!(shown.contains("  [pending] Email finance"), "{shown}");

        let empty = run_view("succeeded", None);
        let mut shown = Vec::new();
        write_plan(&mut shown, &empty).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains(": no plan"), "{shown}");
    }

    #[test]
    fn a_run_plan_title_prints_on_one_line() {
        let mut view = run_view("succeeded", None);
        view["plan"] = json!([
            {"title": "a\nforged \u{1b}[31mred", "state": "doing"},
        ]);
        let mut shown = Vec::new();
        write_plan(&mut shown, &view).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(
            shown.contains("  [doing] a\\nforged \\u{1b}[31mred\n"),
            "{shown}"
        );
        assert_eq!(shown.lines().count(), 2, "{shown}");
    }

    #[test]
    fn the_run_plan_command_parses() {
        let id = Id::new();
        match parse(&["run", "plan", id.to_string().as_str()]) {
            Top::Run {
                command: RunCommand::Plan { run },
            } => assert_eq!(run, id),
            _ => panic!("run plan did not parse"),
        }
    }

    #[test]
    fn the_run_stop_command_parses() {
        let id = Id::new();
        match parse(&["run", "stop", id.to_string().as_str()]) {
            Top::Run {
                command: RunCommand::Stop { run },
            } => assert_eq!(run, id),
            _ => panic!("run stop did not parse"),
        }
    }

    #[test]
    fn a_stopped_run_reads_as_stopped() {
        let stopped = run_view("cancelled", None);
        let mut shown = Vec::new();
        write_run(&mut shown, &stopped).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.starts_with("Run "), "{shown}");
        assert!(shown.contains(": cancelled"), "{shown}");
        assert!(!shown.contains("error"), "{shown}");
    }

    #[test]
    fn a_space_name_is_a_file_name_only_when_it_is_one_path_component() {
        assert_eq!(space_file_name(Some("报告 v2.txt")).unwrap(), "报告 v2.txt");
        for name in [
            None,
            Some(""),
            Some("."),
            Some(".."),
            Some("a/b"),
            Some("a\\b"),
            Some("a\0b"),
        ] {
            assert!(space_file_name(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn the_approval_commands_parse() {
        assert!(matches!(
            parse(&["approval", "list"]),
            Top::Approval {
                command: ApprovalCommand::List
            }
        ));
        let approval = Id::new();
        let text = approval.to_string();
        match parse(&["approval", "show", text.as_str()]) {
            Top::Approval {
                command: ApprovalCommand::Show { approval: shown },
            } => assert_eq!(shown, approval),
            _ => panic!("approval show did not parse"),
        }
        match parse(&["approval", "allow", text.as_str(), "--always"]) {
            Top::Approval {
                command:
                    ApprovalCommand::Allow {
                        approval: shown,
                        always,
                    },
            } => {
                assert_eq!(shown, approval);
                assert!(always);
            }
            _ => panic!("approval allow did not parse"),
        }
        match parse(&["approval", "deny", text.as_str()]) {
            Top::Approval {
                command: ApprovalCommand::Deny { approval: shown },
            } => assert_eq!(shown, approval),
            _ => panic!("approval deny did not parse"),
        }
        assert!(Cli::try_parse_from(["neha", "approval", "allow"]).is_err());
    }

    #[test]
    fn the_question_commands_parse() {
        let question = Id::new();
        let text = question.to_string();
        let chat = Id::new();
        let group = Id::new();
        assert!(matches!(
            parse(&["question", "list"]),
            Top::Question {
                command: QuestionCommand::List {
                    chat: None,
                    group: None
                }
            }
        ));
        assert!(matches!(
            parse(&["question", "list", "--chat", &chat.to_string()]),
            Top::Question {
                command: QuestionCommand::List { chat: Some(shown), group: None }
            } if shown == chat
        ));
        assert!(matches!(
            parse(&["question", "list", "--group", &group.to_string()]),
            Top::Question {
                command: QuestionCommand::List { chat: None, group: Some(shown) }
            } if shown == group
        ));
        assert!(
            Cli::try_parse_from([
                "neha",
                "question",
                "list",
                "--chat",
                &chat.to_string(),
                "--group",
                &group.to_string(),
            ])
            .is_err()
        );
        assert!(matches!(
            parse(&["question", "show", &text]),
            Top::Question {
                command: QuestionCommand::Show { question: shown }
            } if shown == question
        ));
        assert!(matches!(
            parse(&["question", "answer", &text, "--option", "2", "Use staging"]),
            Top::Question {
                command: QuestionCommand::Answer {
                    question: shown,
                    option: Some(2),
                    text: Some(answer),
                }
            } if shown == question && answer == "Use staging"
        ));
        assert!(matches!(
            parse(&["question", "answer", &text, "Use staging"]),
            Top::Question {
                command: QuestionCommand::Answer { option: None, text: Some(answer), .. }
            } if answer == "Use staging"
        ));
        assert!(Cli::try_parse_from(["neha", "question", "answer", &text]).is_err());
        assert!(
            Cli::try_parse_from(["neha", "question", "answer", &text, "--option", "0",]).is_err()
        );
        assert!(matches!(
            parse(&["question", "skip", &text]),
            Top::Question {
                command: QuestionCommand::Skip { question: shown }
            } if shown == question
        ));
    }

    #[test]
    fn a_question_option_is_one_based_and_keeps_the_offered_text() {
        let view = json!({
            "input": {"text": "Which environment?", "options": ["Staging", "Production"]},
        });
        assert_eq!(
            question_answer(&view, Some(1), None).unwrap(),
            neha::record::QuestionDecision::Answered {
                text: "Staging".to_owned(),
                option: Some(0),
            }
        );
        assert_eq!(
            question_answer(&view, Some(1), Some("Only this account".to_owned())).unwrap(),
            neha::record::QuestionDecision::Answered {
                text: "Staging\nOnly this account".to_owned(),
                option: Some(0),
            }
        );
        assert_eq!(
            question_answer(&view, None, Some("  Our own environment  ".to_owned())).unwrap(),
            neha::record::QuestionDecision::Answered {
                text: "Our own environment".to_owned(),
                option: None,
            }
        );
        for option in [0, 3] {
            assert!(question_answer(&view, Some(option), None).is_err());
        }
    }

    #[test]
    fn a_question_row_shows_options_and_rounded_expiry() {
        let question = Id::new();
        let run = Id::new();
        let bot = Id::new();
        let user = Id::new();
        let now = Timestamp::from_microseconds(1_764_112_704_000_000).unwrap();
        let expires = Timestamp::from_microseconds(now.as_microseconds() + 60_000_001).unwrap();
        assert_eq!(remaining_minutes(&expires.to_string(), now), Some(2));
        assert_eq!(remaining_minutes(&now.to_string(), now), Some(0));
        let mut view = json!({
            "question": question,
            "run": run,
            "bot": bot,
            "acting": user,
            "input": {
                "text": "Which environment?",
                "options": ["Staging", "Production"],
            },
            "expires_at": expires,
        });
        let bots = json!([{"id": bot, "name": "Scout"}]);
        let row = question_row(&view, &bots).unwrap();
        assert!(
            row.starts_with(&format!("{question}  {run}  Scout ({bot})")),
            "{row}"
        );
        assert!(row.contains("  1. Staging  2. Production"), "{row}");
        assert!(row.contains("expires in "), "{row}");
        view["decision"] = json!({"kind": "answered", "text": "Staging"});
        assert_eq!(question_state(&view), "answered");
        view["decision"] = json!({"kind": "skipped"});
        assert_eq!(question_state(&view), "skipped");
        view["decision"] = Value::Null;
        view["expired"] = json!(true);
        assert_eq!(question_state(&view), "expired");
        view["expired"] = Value::Bool(false);
        view["closed"] = json!(true);
        assert_eq!(question_state(&view), "closed");
        assert!(!pending_question_for(&view, user));
    }

    #[test]
    fn an_expired_question_decision_is_an_error() {
        let question = Id::new();
        for skipped in [false, true] {
            let error = print_question_decision(&json!({"status": "expired"}), question, skipped)
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("expired; no answer was recorded")
            );
        }
    }

    #[test]
    fn an_expired_approval_decision_is_an_error() {
        let approval = Id::new();
        for allow in [false, true] {
            let error =
                approval_decision_line(&json!({"status": "expired"}), allow, approval).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("expired; no action was executed")
            );
        }
    }

    #[test]
    fn an_expired_credential_submission_is_an_error() {
        let error = super::submitted_line(&json!({"status": "expired"}), Id::new()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("expired; no Vault entry was saved")
        );
    }

    #[test]
    fn question_wait_advice_names_the_conversation_and_both_commands() {
        let run = Id::new();
        let question = Id::new();
        let chat = Id::new();
        let advice = waiting_question_advice(run, question, chat, false);
        assert!(
            advice.contains(&format!("run {run} is waiting for question {question}")),
            "{advice}"
        );
        assert!(
            advice.contains(&format!("neha chat send --chat {chat} <text>")),
            "{advice}"
        );
        assert!(
            advice.contains(&format!("neha question skip {question}")),
            "{advice}"
        );
        assert!(waiting_question_advice(run, question, chat, true).contains("--group"));
    }

    #[test]
    fn the_bot_skill_commands_parse() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        let skill = Id::new();
        let skill_text = skill.to_string();

        match parse(&[
            "bot",
            "skill",
            "enable",
            bot_text.as_str(),
            skill_text.as_str(),
        ]) {
            Top::Bot {
                command:
                    BotCommand::Skill {
                        command:
                            BotSkillCommand::Enable {
                                bot: shown_bot,
                                skill: shown_skill,
                            },
                    },
            } => {
                assert_eq!(shown_bot, bot);
                assert_eq!(shown_skill, skill);
            }
            _ => panic!("bot skill enable did not parse"),
        }
        match parse(&[
            "bot",
            "skill",
            "disable",
            bot_text.as_str(),
            skill_text.as_str(),
        ]) {
            Top::Bot {
                command:
                    BotCommand::Skill {
                        command:
                            BotSkillCommand::Disable {
                                bot: shown_bot,
                                skill: shown_skill,
                            },
                    },
            } => {
                assert_eq!(shown_bot, bot);
                assert_eq!(shown_skill, skill);
            }
            _ => panic!("bot skill disable did not parse"),
        }
        assert!(Cli::try_parse_from(["neha", "bot", "skill", "enable"]).is_err());
    }

    #[test]
    fn the_bot_mcp_commands_parse() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        let server = Id::new();
        let server_text = server.to_string();
        match parse(&[
            "bot",
            "mcp",
            "enable",
            bot_text.as_str(),
            server_text.as_str(),
        ]) {
            Top::Bot {
                command:
                    BotCommand::Mcp {
                        command:
                            BotMcpCommand::Enable {
                                bot: shown_bot,
                                server: shown_server,
                            },
                    },
            } => {
                assert_eq!(shown_bot, bot);
                assert_eq!(shown_server, server);
            }
            _ => panic!("bot mcp enable did not parse"),
        }
        match parse(&[
            "bot",
            "mcp",
            "disable",
            bot_text.as_str(),
            server_text.as_str(),
        ]) {
            Top::Bot {
                command:
                    BotCommand::Mcp {
                        command:
                            BotMcpCommand::Disable {
                                bot: shown_bot,
                                server: shown_server,
                            },
                    },
            } => {
                assert_eq!(shown_bot, bot);
                assert_eq!(shown_server, server);
            }
            _ => panic!("bot mcp disable did not parse"),
        }
        assert!(Cli::try_parse_from(["neha", "bot", "mcp", "enable"]).is_err());
    }

    #[test]
    fn the_rule_commands_parse() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        match parse(&["rule", "list", "--bot", bot_text.as_str()]) {
            Top::Rule {
                command: RuleCommand::List { bot: shown },
            } => assert_eq!(shown, Some(bot)),
            _ => panic!("rule list did not parse"),
        }
        match parse(&[
            "rule",
            "add",
            "--bot",
            bot_text.as_str(),
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "git",
        ]) {
            Top::Rule {
                command:
                    RuleCommand::Add {
                        bot: shown,
                        effect,
                        tool,
                        command_prefix,
                        path_prefix,
                        skill,
                        script,
                        server,
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(effect, RuleEffectChoice::Ask);
                assert_eq!(tool, "shell");
                assert_eq!(command_prefix.as_deref(), Some("git"));
                assert_eq!(path_prefix, None);
                assert_eq!((skill, script), (None, None));
                assert_eq!(server, None);
            }
            _ => panic!("rule add did not parse"),
        }
        match parse(&[
            "rule",
            "add",
            "--bot",
            bot_text.as_str(),
            "--effect",
            "allow",
            "--tool",
            "get_weather",
            "--server",
            "weather",
        ]) {
            Top::Rule {
                command: RuleCommand::Add { tool, server, .. },
            } => {
                assert_eq!(tool, "get_weather");
                assert_eq!(server.as_deref(), Some("weather"));
            }
            _ => panic!("rule add --server did not parse"),
        }
        let rule = Id::new();
        let rule_text = rule.to_string();
        match parse(&["rule", "remove", rule_text.as_str()]) {
            Top::Rule {
                command: RuleCommand::Remove { rule: shown },
            } => assert_eq!(shown, rule),
            _ => panic!("rule remove did not parse"),
        }
        assert!(
            Cli::try_parse_from([
                "neha",
                "rule",
                "add",
                "--bot",
                bot_text.as_str(),
                "--effect",
                "maybe",
                "--tool",
                "shell",
            ])
            .is_err(),
            "an unknown effect is refused"
        );
    }

    #[test]
    fn the_bot_memory_commands_parse_their_contract_shapes() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        let entry = Id::new();
        let entry_text = entry.to_string();

        // `neha bot memory <bot>` lists one Bot's memory.
        match parse(&["bot", "memory", bot_text.as_str()]) {
            Top::Bot {
                command:
                    BotCommand::Memory {
                        bot: shown,
                        command,
                    },
            } => {
                assert_eq!(shown, Some(bot));
                assert!(command.is_none(), "the list shape names no subcommand");
            }
            _ => panic!("bot memory did not parse"),
        }

        // `neha bot memory remove <bot> <entry>` removes one entry.
        match parse(&[
            "bot",
            "memory",
            "remove",
            bot_text.as_str(),
            entry_text.as_str(),
        ]) {
            Top::Bot {
                command:
                    BotCommand::Memory {
                        bot: listed,
                        command:
                            Some(MemoryCommand::Remove {
                                bot: shown,
                                entry: removed,
                            }),
                    },
            } => {
                assert_eq!(listed, None, "the nested shape names the Bot after remove");
                assert_eq!(shown, bot);
                assert_eq!(removed, entry);
            }
            _ => panic!("bot memory remove did not parse"),
        }

        // `remove` needs both ids; a missing one is refused by the parser.
        assert!(Cli::try_parse_from(["neha", "bot", "memory", "remove"]).is_err());
        assert!(
            Cli::try_parse_from(["neha", "bot", "memory", "remove", bot_text.as_str()]).is_err()
        );
    }

    #[test]
    fn the_vault_commands_parse_their_contract_shapes() {
        let entry = Id::new();
        let request = Id::new();

        assert!(matches!(
            parse(&["vault", "list"]),
            Top::Vault {
                command: VaultCommand::List
            }
        ));
        assert!(matches!(
            parse(&["vault", "requests"]),
            Top::Vault {
                command: VaultCommand::Requests
            }
        ));

        // `vault set` names its kind and name as arguments and its text as
        // options.
        match parse(&[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ]) {
            Top::Vault {
                command:
                    VaultCommand::Set {
                        kind,
                        name,
                        label,
                        hint,
                    },
            } => {
                assert_eq!(kind, VaultKind::Secret);
                assert_eq!(name, "site-api-key");
                assert_eq!(label, "Deploy key");
                assert_eq!(hint, "Use it for deploys");
            }
            _ => panic!("vault set did not parse its contract shape"),
        }

        // The value never comes from the command line: no flag accepts it, and
        // the help says where it comes from instead.
        let help = Cli::try_parse_from(["neha", "vault", "set", "--help"])
            .err()
            .expect("--help is reported as an error")
            .to_string();
        assert!(help.contains("NEHA_VAULT_VALUE"), "{help}");
        assert!(
            !help.contains("--value"),
            "the value is no argument: {help}"
        );
        assert!(
            Cli::try_parse_from([
                "neha",
                "vault",
                "set",
                "secret",
                "site-api-key",
                "--label",
                "Deploy key",
                "--hint",
                "Use it",
                "--value",
                "not-on-the-command-line",
            ])
            .is_err(),
            "the value is never an argument"
        );
        // Every part of the shape is required.
        for arguments in [
            vec!["neha", "vault", "set"],
            vec!["neha", "vault", "set", "secret"],
            vec!["neha", "vault", "set", "secret", "site-api-key"],
            vec![
                "neha",
                "vault",
                "set",
                "secret",
                "site-api-key",
                "--label",
                "Deploy key",
            ],
        ] {
            assert!(
                Cli::try_parse_from(arguments).is_err(),
                "a partial shape parses"
            );
        }

        // An unknown kind is refused, and the build names the kind it stores.
        let unknown = Cli::try_parse_from([
            "neha",
            "vault",
            "set",
            "password",
            "site-api-key",
            "--label",
            "x",
            "--hint",
            "y",
        ])
        .err()
        .expect("an unknown kind is refused")
        .to_string();
        assert!(unknown.contains("kind"), "{unknown}");
        assert!(parse_vault_kind("secret").is_ok());
        let refusal = accept_vault_kind(VaultKind::Login).unwrap_err().to_string();
        assert!(refusal.contains("secret"), "{refusal}");
        assert!(accept_vault_kind(VaultKind::Secret).is_ok());

        // The other commands name one id.
        match parse(&["vault", "remove", &entry.to_string()]) {
            Top::Vault {
                command: VaultCommand::Remove { entry: removed },
            } => assert_eq!(removed, entry),
            _ => panic!("vault remove did not parse"),
        }
        match parse(&["vault", "submit", &request.to_string()]) {
            Top::Vault {
                command: VaultCommand::Submit { request: answered },
            } => assert_eq!(answered, request),
            _ => panic!("vault submit did not parse"),
        }
        assert!(Cli::try_parse_from(["neha", "vault", "remove"]).is_err());
        assert!(Cli::try_parse_from(["neha", "vault", "submit"]).is_err());

        // `vault edit` changes only the fields it names.
        let first_bot = Id::new();
        let second_bot = Id::new();
        let entry_text = entry.to_string();
        match parse(&["vault", "edit", &entry_text, "--label", "Deploy key v2"]) {
            Top::Vault {
                command:
                    VaultCommand::Edit {
                        entry: changed,
                        label,
                        hint,
                        all_bots,
                        bot,
                    },
            } => {
                assert_eq!(changed, entry);
                assert_eq!(label.as_deref(), Some("Deploy key v2"));
                assert!(hint.is_none(), "an unnamed hint stays");
                assert!(!all_bots, "the Bots are not named");
                assert!(bot.is_empty(), "the Bots are not named");
            }
            _ => panic!("vault edit did not parse its contract shape"),
        }
        match parse(&["vault", "edit", &entry_text, "--all-bots"]) {
            Top::Vault {
                command:
                    VaultCommand::Edit {
                        all_bots,
                        bot,
                        label,
                        hint,
                        ..
                    },
            } => {
                assert!(all_bots);
                assert!(bot.is_empty());
                assert!(label.is_none() && hint.is_none());
            }
            _ => panic!("vault edit --all-bots did not parse"),
        }
        match parse(&[
            "vault",
            "edit",
            &entry_text,
            "--bot",
            &first_bot.to_string(),
            "--bot",
            &second_bot.to_string(),
        ]) {
            Top::Vault {
                command: VaultCommand::Edit { all_bots, bot, .. },
            } => {
                assert!(!all_bots);
                assert_eq!(bot, vec![first_bot, second_bot]);
            }
            _ => panic!("vault edit --bot did not parse"),
        }
        // `--all-bots` and `--bot` answer the same question two ways.
        assert!(
            Cli::try_parse_from([
                "neha",
                "vault",
                "edit",
                &entry_text,
                "--all-bots",
                "--bot",
                &first_bot.to_string(),
            ])
            .is_err(),
            "--all-bots and --bot contradict each other"
        );
        // Every edit names the entry.
        assert!(Cli::try_parse_from(["neha", "vault", "edit"]).is_err());

        // `vault replace` names the entry and takes no value.
        match parse(&["vault", "replace", &entry_text]) {
            Top::Vault {
                command: VaultCommand::Replace { entry: replaced },
            } => assert_eq!(replaced, entry),
            _ => panic!("vault replace did not parse"),
        }
        let help = Cli::try_parse_from(["neha", "vault", "replace", "--help"])
            .err()
            .expect("--help is reported as an error")
            .to_string();
        assert!(help.contains("NEHA_VAULT_VALUE"), "{help}");
        assert!(!help.contains("--value"), "{help}");
        assert!(
            Cli::try_parse_from(["neha", "vault", "replace", &entry_text, "--value", "x"]).is_err(),
            "the value is never an argument"
        );
        assert!(
            Cli::try_parse_from(["neha", "vault", "edit", &entry_text, "--value", "x"]).is_err(),
            "the value is never an argument"
        );
    }

    #[test]
    fn a_vault_edit_names_at_least_one_change() {
        let entry = Id::new();
        let bot = Id::new();

        // An edit that names no change is refused before anything is sent.
        let refused = vault_edit(entry, None, None, false, Vec::new())
            .unwrap_err()
            .to_string();
        assert!(refused.contains("--label"), "{refused}");
        assert!(refused.contains("--hint"), "{refused}");
        assert!(refused.contains("--all-bots"), "{refused}");
        assert!(refused.contains("--bot"), "{refused}");

        // Only the named fields change; an unnamed Bots list stays absent.
        let label_only = vault_edit(
            entry,
            Some("Deploy key v2".to_owned()),
            None,
            false,
            Vec::new(),
        )
        .unwrap();
        assert_eq!(
            label_only,
            VaultUpdate {
                entry,
                label: Some("Deploy key v2".to_owned()),
                hint: None,
                bots: None,
            }
        );

        // The Bots change only when the edit names them.
        let every = vault_edit(entry, None, None, true, Vec::new()).unwrap();
        assert_eq!(every.bots, Some(VaultBots::All));
        let chosen = vault_edit(entry, None, None, false, vec![bot]).unwrap();
        assert_eq!(chosen.bots, Some(VaultBots::Chosen(vec![bot])));

        // A label, a hint, and Bots can change together.
        let both = vault_edit(
            entry,
            Some("Deploy key v2".to_owned()),
            Some("Use it for releases".to_owned()),
            false,
            vec![bot],
        )
        .unwrap();
        assert_eq!(both.label.as_deref(), Some("Deploy key v2"));
        assert_eq!(both.hint.as_deref(), Some("Use it for releases"));
        assert_eq!(both.bots, Some(VaultBots::Chosen(vec![bot])));
    }

    #[test]
    fn vault_rows_print_metadata_only() {
        let entry = Id::new();
        let bot = Id::new();
        let other = Id::new();
        let shared = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": true,
            "last_used": null,
        }))
        .unwrap();
        assert_eq!(
            shared,
            format!("{entry}  Deploy key  secret  Use it for deploys  bots all  never used")
        );

        // A Space written before it answered last use omits the field; the row
        // does not claim the entry was never used.
        let older = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": true,
        }))
        .unwrap();
        assert_eq!(
            older,
            format!("{entry}  Deploy key  secret  Use it for deploys  bots all")
        );
        let older_unreadable = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": false,
        }))
        .unwrap();
        assert_eq!(
            older_unreadable,
            format!("{entry}  Deploy key  secret  Use it for deploys  bots all  needs attention")
        );

        // An entry whose value cannot be read keeps its fields and says it
        // needs attention; no value or reason is printed.
        let unreadable = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": false,
            "last_used": null,
        }))
        .unwrap();
        assert_eq!(
            unreadable,
            format!(
                "{entry}  Deploy key  secret  Use it for deploys  bots all  needs attention  \
                 never used"
            )
        );

        // A use ends the row with its RFC 3339 instant and the Bot's current
        // name; no value is printed.
        let at = "2026-11-29T11:33:00.123456Z";
        let used = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": true,
            "last_used": {"at": at, "bot": bot, "bot_name": "Scout"},
        }))
        .unwrap();
        assert_eq!(
            used,
            format!(
                "{entry}  Deploy key  secret  Use it for deploys  bots all  last used {at} by Scout"
            )
        );

        // A Bot the record no longer holds leaves the name out, keeping the
        // instant.
        let removed_bot = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": true,
            "last_used": {"at": at, "bot": other, "bot_name": null},
        }))
        .unwrap();
        assert_eq!(
            removed_bot,
            format!("{entry}  Deploy key  secret  Use it for deploys  bots all  last used {at}")
        );

        // Both signals keep their order: `needs attention` follows the Bots,
        // and the use stays last.
        let both = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "hint": "Use it for deploys",
            "bots": "all",
            "readable": false,
            "last_used": {"at": at, "bot": bot, "bot_name": "Scout"},
        }))
        .unwrap();
        assert_eq!(
            both,
            format!(
                "{entry}  Deploy key  secret  Use it for deploys  bots all  needs attention  \
                 last used {at} by Scout"
            )
        );

        // A chosen list names its Bots, and text that carries a line break
        // stays one line.
        let chosen = vault_entry_row(&json!({
            "entry": entry,
            "owner": Id::new(),
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy\nkey",
            "hint": "Use it",
            "bots": {"chosen": [bot, other]},
            "last_used": null,
        }))
        .unwrap();
        assert!(
            chosen.contains(&format!("bots {bot},{other}  never used")),
            "{chosen}"
        );
        assert!(chosen.contains("Deploy\\nkey"), "{chosen}");
        assert!(!chosen.contains("needs attention"), "{chosen}");

        // A request row names its Bot and Chat, and no value appears anywhere:
        // the answers carry metadata only.
        let request = Id::new();
        let chat = Id::new();
        let row = vault_request_row(&json!({
            "request": request,
            "run": Id::new(),
            "chat": chat,
            "bot": bot,
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "replace": null,
        }))
        .unwrap();
        assert_eq!(
            row,
            format!("{request}  bot {bot}  chat {chat}  Deploy key  Deploy the site")
        );
    }

    #[test]
    fn a_rule_prefix_is_checked_against_its_tool() {
        validate_rule_arguments("shell", None, None, None, None, None).unwrap();
        validate_rule_arguments("shell", Some("git"), None, None, None, None).unwrap();
        validate_rule_arguments("read_file", None, Some("/home/ada"), None, None, None).unwrap();
        validate_rule_arguments("write_file", None, Some("."), None, None, None).unwrap();
        validate_rule_arguments("get_weather", None, None, None, None, Some("weather")).unwrap();
        validate_rule_arguments(
            "run_skill_script",
            None,
            None,
            Some("weekly-report"),
            Some("collect.sh"),
            None,
        )
        .unwrap();

        for (tool, command_prefix, path_prefix, expected) in [
            ("shell", Some("git"), Some("/tmp"), "at most one"),
            ("read_file", Some("git"), None, "--command-prefix"),
            ("shell", None, Some("/tmp"), "--path-prefix"),
            ("shell", None, Some("/tmp"), "--path-prefix"),
            ("shell", Some("  "), None, "must not be empty"),
            ("read_file", None, Some(" "), "must not be empty"),
            ("   ", None, None, "--tool"),
        ] {
            let error =
                validate_rule_arguments(tool, command_prefix, path_prefix, None, None, None)
                    .unwrap_err()
                    .to_string();
            assert!(error.contains(expected), "{tool:?}: {error}");
        }
        for (tool, command_prefix, path_prefix, skill, script, expected) in [
            (
                "shell",
                None,
                None,
                Some("weekly-report"),
                Some("collect.sh"),
                "not run_skill_script",
            ),
            ("run_skill_script", None, None, None, None, "needs --skill"),
            (
                "run_skill_script",
                Some("git"),
                None,
                Some("weekly-report"),
                Some("collect.sh"),
                "no command or path prefix",
            ),
        ] {
            let error =
                validate_rule_arguments(tool, command_prefix, path_prefix, skill, script, None)
                    .unwrap_err()
                    .to_string();
            assert!(error.contains(expected), "{tool:?}: {error}");
        }
        // A server's tool rule names the server and the tool and carries no
        // prefix; a prefix can only ever match nothing, so it is refused here.
        for (server, command_prefix, path_prefix, expected) in [
            (Some("weather"), Some("git"), None, "no --command-prefix"),
            (Some("weather"), None, Some("/tmp"), "no --command-prefix"),
            (Some("  "), None, None, "must not be empty"),
        ] {
            let error = validate_rule_arguments(
                "get_weather",
                command_prefix,
                path_prefix,
                None,
                None,
                server,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains(expected), "{server:?}: {error}");
        }
    }

    #[test]
    fn a_card_hides_always_allow_until_a_rule_asked() {
        let rule = approval_card("shell", "rule");
        let rendered = rule.render();
        assert!(rendered.contains("Approval "), "{rendered}");
        assert!(rendered.contains("for shell"), "{rendered}");
        assert!(
            rendered.contains("printf approved > proof.txt"),
            "{rendered}"
        );
        assert!(rendered.contains("reason: a rule you set"), "{rendered}");
        assert_eq!(rule.options(), "[a]llow / [A]lways allow / [d]eny / [q]uit");

        let first_use = approval_card("shell", "first_use_local");
        let rendered = first_use.render();
        assert!(
            rendered.contains("reason: first use of your Local Computer"),
            "{rendered}"
        );
        // The first use of a Local Computer cannot be covered by a lasting
        // rule, so its card neither offers nor describes Always allow.
        assert_eq!(first_use.options(), "[a]llow / [d]eny / [q]uit");
        assert!(!rendered.contains("Always allow"), "{rendered}");
    }

    #[test]
    fn a_group_card_never_offers_a_lasting_allow() {
        let card = ApprovalCard {
            group: true,
            ..approval_card("shell", "rule")
        };
        assert_eq!(card.options(), "[a]llow / [d]eny / [q]uit");
        assert_eq!(card.answers(), "a, d");
        assert_eq!(card.always_scope(), None);
        assert!(!card.render().contains("Always allow"));
        assert_eq!(
            decision_from_input("A", card.offers_always()),
            None,
            "a Group answer cannot become a lasting rule"
        );
    }

    #[test]
    fn group_commands_and_a_group_send_parse() {
        let group = Id::new();
        let bot = Id::new();
        let user = Id::new();
        let reply = Id::new();
        let command = parse(&[
            "group", "create", "Project", "--user", "Eve", "--bot", "Scout",
        ]);
        let Top::Group {
            command: GroupCommand::Create { name, users, bots },
        } = command
        else {
            panic!("expected group create");
        };
        assert_eq!(name, "Project");
        assert_eq!(users, vec!["Eve"]);
        assert_eq!(bots, vec!["Scout"]);

        let command = parse(&[
            "chat",
            "send",
            "--group",
            &group.to_string(),
            "--bot",
            "Scout",
            "--bot",
            &bot.to_string(),
            "--user",
            "Eve",
            "--user",
            &user.to_string(),
            "--all-bots",
            "--reply-to",
            &reply.to_string(),
            "hello",
        ]);
        let Top::Chat {
            command:
                ChatCommand::Send {
                    group: shown,
                    bot: shown_bots,
                    users,
                    all_bots,
                    reply_to: shown_reply,
                    text,
                    ..
                },
        } = command
        else {
            panic!("expected chat send");
        };
        assert_eq!(shown, Some(group));
        assert_eq!(shown_bots, vec!["Scout".to_owned(), bot.to_string()]);
        assert_eq!(users, vec!["Eve".to_owned(), user.to_string()]);
        assert!(all_bots);
        assert_eq!(shown_reply, Some(reply));
        assert_eq!(text.as_deref(), Some("hello"));
    }

    #[test]
    fn group_files_response_and_end_commands_parse() {
        let group = Id::new();
        let bot = Id::new();
        let group_text = group.to_string();
        let bot_text = bot.to_string();
        for (mode, expected) in [
            ("mentions", neha::surface::BotResponseMode::Mentions),
            ("all", neha::surface::BotResponseMode::All),
        ] {
            let command = parse(&["bot", "response", &bot_text, mode]);
            let Top::Bot {
                command:
                    super::bot::BotCommand::Response {
                        bot: shown,
                        response_mode,
                    },
            } = command
            else {
                panic!("expected bot response");
            };
            assert_eq!(shown, bot);
            assert_eq!(response_mode, expected);
        }
        assert!(Cli::try_parse_from(["neha", "bot", "response", &bot_text, "sometimes"]).is_err());

        let command = parse(&["chat", "files", "--group", &group_text]);
        let Top::Chat {
            command: ChatCommand::Files { group: shown, .. },
        } = command
        else {
            panic!("expected chat files");
        };
        assert_eq!(shown, Some(group));

        for action in ["leave", "delete"] {
            let command = parse(&["group", action, &group_text]);
            let Top::Group {
                command:
                    GroupCommand::Leave { group: shown } | GroupCommand::Delete { group: shown },
            } = command
            else {
                panic!("expected group {action}");
            };
            assert_eq!(shown, group);
        }
    }

    #[test]
    fn a_card_words_every_recorded_range() {
        let card = |scope: serde_json::Value| {
            let view = json!({
                "approval": Id::new(),
                "tool": "read_file",
                "summary": "read_file: notes.txt",
                "reason": "rule",
                "lasting_scope": scope,
                "arguments": {"path": "notes.txt"},
            });
            ApprovalCard::from_view(&view).unwrap()
        };

        // The root is a range like the rest, and a record written before the
        // structure carries the sentence it stated.
        assert_eq!(
            card(json!({"root": {}})).always_scope(),
            Some("files in the Workspace root".to_owned())
        );
        assert_eq!(
            card(json!({"legacy": "reads go under /work"})).always_scope(),
            Some("reads go under /work".to_owned())
        );
        assert_eq!(
            card(json!({"tool": {"tool": "shell"}})).always_scope(),
            Some("all shell actions".to_owned())
        );
        assert_eq!(
            card(json!({"script": {"skill": "notes", "script": "run.sh"}})).always_scope(),
            Some("the script run.sh of skill notes".to_owned())
        );
        assert_eq!(
            card(json!({"server": {"server": "docs"}})).always_scope(),
            Some("this tool of docs".to_owned())
        );
        assert_eq!(
            card(json!({"grant": {"folder": "/tmp"}})).always_scope(),
            Some("writes under /tmp".to_owned())
        );
        // A Space from before the upgrade sends the range as one sentence, and
        // a fresh CLI has to read it as the range it names.
        assert_eq!(
            card(json!("shell commands starting with \"printf\"")).always_scope(),
            Some("shell commands starting with \"printf\"".to_owned())
        );
        // An empty scope names no range, so it offers no Always allow.
        let empty = card(json!(""));
        assert_eq!(empty.always_scope(), None);
        assert!(!empty.options().contains("Always allow"));
        assert_eq!(card(json!({"legacy": ""})).always_scope(), None);
    }

    #[test]
    fn a_card_reads_the_space_view_fields() {
        let view = json!({
            "approval": Id::new(),
            "tool": "shell",
            "summary": "printf hi",
            "reason": "rule",
            "ambiguous": true,
            "cautions": ["not_undoable"],
            "lasting_scope": {"shell": {"prefix": "printf"}},
            "arguments": {"command": "printf hi"},
        });
        let card = ApprovalCard::from_view(&view).unwrap();
        assert!(card.ambiguous);
        assert_eq!(card.cautions, vec!["not_undoable".to_owned()]);
        assert_eq!(
            card.lasting_scope,
            LastingScope::Named("shell commands starting with \"printf\"".to_owned())
        );
        assert_eq!(card.arguments["command"], "printf hi");
        let rendered = card.render();
        assert!(
            rendered.contains("This action cannot be undone."),
            "{rendered}"
        );
        assert!(
            rendered.contains("Always allow covers: shell commands starting with \"printf\""),
            "{rendered}"
        );
        assert!(
            rendered.contains("reason: a form no rule can judge"),
            "{rendered}"
        );
    }

    #[test]
    fn a_card_names_the_directory_the_run_works_in() {
        let view = json!({
            "approval": Id::new(),
            "tool": "shell",
            "summary": "printf hi",
            "reason": "rule",
            "cwd": "/work/logs",
            "arguments": {"command": "printf hi"},
        });
        let card = ApprovalCard::from_view(&view).unwrap();
        assert_eq!(card.cwd.as_deref(), Some("/work/logs"));
        let rendered = card.render();
        assert!(rendered.contains("\n  in /work/logs"), "{rendered}");
        // The line sits with the action it belongs to, before the reason.
        let action = rendered
            .find("printf hi")
            .expect("the card names the action");
        let directory = rendered
            .find("in /work/logs")
            .expect("the card names the directory");
        let reason = rendered.find("reason:").expect("the card names a reason");
        assert!(action < directory && directory < reason, "{rendered}");

        // A run that named no directory shows no line; an empty one is none.
        let mut bare = json!({
            "approval": Id::new(),
            "tool": "shell",
            "summary": "printf hi",
            "reason": "rule",
            "arguments": {"command": "printf hi"},
        });
        let rendered = ApprovalCard::from_view(&bare).unwrap().render();
        assert!(!rendered.contains("\n  in "), "{rendered}");
        bare.as_object_mut()
            .unwrap()
            .insert("cwd".to_owned(), json!(""));
        let rendered = ApprovalCard::from_view(&bare).unwrap().render();
        assert!(!rendered.contains("\n  in "), "{rendered}");
    }

    #[test]
    fn a_card_shows_the_cautions_the_space_names() {
        // The Space names the cautions; the tool alone cannot say what an
        // action changes or shares.
        let mut card = approval_card("read_file", "rule");
        card.cautions = vec!["not_undoable".to_owned()];
        let rendered = card.render();
        assert!(
            rendered.contains("This action cannot be undone."),
            "{rendered}"
        );

        let mut card = approval_card("shell", "rule");
        card.cautions = vec![
            "not_undoable".to_owned(),
            "changes_security".to_owned(),
            "shares_data".to_owned(),
        ];
        let rendered = card.render();
        assert!(
            rendered.contains("This action cannot be undone."),
            "{rendered}"
        );
        assert!(
            rendered.contains("This action changes sign-in or security settings."),
            "{rendered}"
        );
        assert!(
            rendered.contains("This action shares data outside this chat."),
            "{rendered}"
        );
        // The cautions come after the tool, summary, and reason.
        let reason = rendered.find("reason:").expect("the card names a reason");
        let caution = rendered
            .find("This action cannot be undone.")
            .expect("the card names the caution");
        assert!(reason < caution, "{rendered}");

        // A record written before the cautions list names none, and the card
        // then shows no caution.
        let rendered = approval_card("shell", "rule").render();
        assert!(!rendered.contains("cannot be undone"), "{rendered}");
        assert!(!rendered.contains("security settings"), "{rendered}");
        assert!(!rendered.contains("outside this chat"), "{rendered}");
    }

    #[test]
    fn a_card_does_not_blame_a_rule_when_no_rule_can_judge() {
        // An ambiguous approval has no matching rule: the card must not say a
        // rule asked, while an ordinary rule approval still names the rule.
        let mut card = approval_card("shell", "rule");
        card.ambiguous = true;
        let rendered = card.render();
        assert!(
            rendered.contains("reason: a form no rule can judge"),
            "{rendered}"
        );
        assert!(!rendered.contains("a rule you set"), "{rendered}");

        let card = approval_card("shell", "rule");
        let rendered = card.render();
        assert!(rendered.contains("reason: a rule you set"), "{rendered}");
        assert!(!rendered.contains("a form no rule can judge"), "{rendered}");

        // Ambiguity also wins for a reason this build does not know.
        let mut card = approval_card("shell", "future_reason");
        card.ambiguous = true;
        assert!(
            card.render().contains("reason: a form no rule can judge"),
            "{}",
            card.render()
        );

        // The first-use reason is unchanged even if the field says ambiguous.
        for ambiguous in [false, true] {
            let mut card = approval_card("shell", "first_use_local");
            card.ambiguous = ambiguous;
            let rendered = card.render();
            assert!(
                rendered.contains("reason: first use of your Local Computer"),
                "{rendered}"
            );
            assert!(!rendered.contains("a rule you set"), "{rendered}");
            assert!(!rendered.contains("a form no rule can judge"), "{rendered}");
        }
    }

    #[test]
    fn a_card_shows_what_always_allow_covers() {
        // The Space's scope wins.
        let mut card = approval_card("shell", "rule");
        card.lasting_scope = LastingScope::Named("shell commands starting with \"git\"".to_owned());
        let rendered = card.render();
        assert!(
            rendered.contains("Always allow covers: shell commands starting with \"git\""),
            "{rendered}"
        );

        // Without the field the scope is derived from the command's first word.
        let card = approval_card("shell", "rule");
        let rendered = card.render();
        assert!(
            rendered.contains("Always allow covers: shell commands starting with \"printf\""),
            "{rendered}"
        );

        // File scopes name the parent directory, or the Workspace root.
        let mut card = approval_card("read_file", "rule");
        card.arguments = json!({"path": "logs/run.txt"});
        assert!(
            card.render()
                .contains("Always allow covers: files under \"logs\""),
            "{}",
            card.render()
        );
        card.arguments = json!({"path": "note.txt"});
        assert!(
            card.render()
                .contains("Always allow covers: files in the Workspace root"),
            "{}",
            card.render()
        );
        card.arguments = json!({"path": "/tmp/report.txt"});
        assert!(
            card.render()
                .contains("Always allow covers: files under \"/tmp\""),
            "{}",
            card.render()
        );
        // An unknown tool without a scope cannot derive one, so no Always
        // allow is offered.
        let mut card = approval_card("future_tool", "rule");
        card.arguments = serde_json::Value::Null;
        assert!(
            !card.render().contains("Always allow covers"),
            "{}",
            card.render()
        );
        assert!(
            !card.options().contains("Always allow"),
            "{}",
            card.options()
        );

        // First use has no Always allow, so it names no lasting scope.
        let rendered = approval_card("shell", "first_use_local").render();
        assert!(!rendered.contains("Always allow covers"), "{rendered}");
    }

    #[test]
    fn a_card_offers_always_only_with_a_lasting_scope() {
        // The Space named a scope: Always allow is offered with that reach.
        let mut card = approval_card("shell", "rule");
        card.lasting_scope = LastingScope::Named("shell commands starting with \"git\"".to_owned());
        assert!(card.options().contains("[A]lways allow"), "{card:?}");
        assert!(
            card.render()
                .contains("Always allow covers: shell commands starting with \"git\""),
            "{}",
            card.render()
        );

        // The Space said this action has no lasting scope (for example a path
        // the Space refused): no Always allow, and no scope line.
        let mut card = approval_card("shell", "rule");
        card.lasting_scope = LastingScope::Unavailable;
        assert!(
            !card.options().contains("Always allow"),
            "{}",
            card.options()
        );
        assert!(
            !card.render().contains("Always allow covers"),
            "{}",
            card.render()
        );

        // A missing field is derived when the action allows it.
        let card = approval_card("shell", "rule");
        assert!(card.options().contains("[A]lways allow"), "{card:?}");
        assert!(
            card.render()
                .contains("Always allow covers: shell commands starting with \"printf\""),
            "{}",
            card.render()
        );

        // A missing field that cannot be derived offers no Always allow.
        let mut card = approval_card("shell", "rule");
        card.arguments = serde_json::Value::Null;
        assert!(
            !card.options().contains("Always allow"),
            "{}",
            card.options()
        );
        assert!(
            !card.render().contains("Always allow covers"),
            "{}",
            card.render()
        );

        // A view with an explicit null is unavailable, not missing.
        let view = json!({
            "approval": Id::new(),
            "tool": "shell",
            "summary": "printf hi",
            "reason": "rule",
            "ambiguous": false,
            "cautions": ["not_undoable"],
            "lasting_scope": null,
            "arguments": {"command": "printf hi"},
        });
        let card = ApprovalCard::from_view(&view).unwrap();
        assert_eq!(card.lasting_scope, LastingScope::Unavailable);
        assert!(
            !card.options().contains("Always allow"),
            "{}",
            card.options()
        );
    }

    #[test]
    fn a_card_escapes_control_characters_and_keeps_long_commands() {
        // A control character renders as its escaped form, and the escape
        // character itself is escaped so a literal `\n` cannot pass for a
        // newline.
        assert_eq!(
            escape_text("a\nb\rc\td\u{001b}[31m\\e\u{0007}f"),
            "a\\nb\\rc\\td\\u{001b}[31m\\\\e\\u{0007}f"
        );

        let mut card = approval_card("shell", "rule");
        card.summary = "printf 'hi'\n\r\t\u{001b}[2J spoof".to_owned();
        let rendered = card.render();
        assert!(
            !rendered.contains('\u{001b}'),
            "no escape byte: {rendered:?}"
        );
        assert!(rendered.contains("\\n"), "{rendered:?}");
        assert!(rendered.contains("\\r"), "{rendered:?}");
        assert!(rendered.contains("\\t"), "{rendered:?}");
        assert!(rendered.contains("\\u{001b}[2J"), "{rendered:?}");
        assert!(rendered.contains("spoof"), "{rendered:?}");

        // A long command is shown whole; the terminal wraps it.
        let long = format!("printf '{}' > proof.txt", "x".repeat(400));
        card.summary = long.clone();
        let rendered = card.render();
        assert!(
            rendered.contains(&escape_text(&long)),
            "the long command is not clipped: {rendered:?}"
        );
    }

    #[test]
    fn approval_show_names_the_directory_the_run_works_in() {
        let mut approval = json!({
            "approval": Id::new(),
            "run": Id::new(),
            "bot": Id::new(),
            "action": Id::new(),
            "chat": Id::new(),
            "step": 1,
            "index": 0,
            "tool": "shell",
            "reason": "rule",
            "summary": "printf hi",
            "arguments": {"command": "printf hi"},
        });
        // A view without the directory says nothing about one.
        let mut out = Vec::new();
        write_approval_details(&mut out, &approval).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(!out.contains("cwd"), "{out}");

        // The Space's word is shown, escaped so a card cannot hide itself.
        approval
            .as_object_mut()
            .unwrap()
            .insert("cwd".to_owned(), json!("/work/logs\u{001b}[2J"));
        let mut out = Vec::new();
        write_approval_details(&mut out, &approval).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("  cwd /work/logs\\u{001b}[2J"), "{out}");
    }

    #[test]
    fn approval_show_prints_the_full_arguments() {
        let command = format!("printf '{}' > proof.txt", "a".repeat(400));
        let rule = Id::new();
        let approval = json!({
            "approval": Id::new(),
            "run": Id::new(),
            "bot": Id::new(),
            "action": Id::new(),
            "chat": Id::new(),
            "step": 2,
            "index": 3,
            "tool": "shell",
            "reason": "rule",
            "rule": rule,
            "ambiguous": false,
            "summary": "printf long",
            "arguments": {"command": command, "cwd": "logs"},
        });
        let mut out = Vec::new();
        write_approval_details(&mut out, &approval).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("  index 3"), "{out}");
        assert!(out.contains(&format!("  rule {rule}")), "{out}");
        assert!(out.contains("  ambiguous false"), "{out}");
        let expected = escape_text(&serde_json::to_string(&approval["arguments"]).unwrap());
        assert!(out.contains(&format!("  arguments {expected}")), "{out}");
        assert!(out.contains(&"a".repeat(400)), "the whole command is shown");
    }

    #[test]
    fn approval_show_marks_an_ambiguous_approval() {
        // A rule that cannot judge the action names no single rule; the User
        // must see that before answering.
        let mut approval = json!({
            "approval": Id::new(),
            "run": Id::new(),
            "bot": Id::new(),
            "action": Id::new(),
            "chat": Id::new(),
            "step": 1,
            "index": 0,
            "tool": "shell",
            "reason": "rule",
            "ambiguous": true,
            "summary": "printf?",
            "arguments": {"command": "printf? $(date)"},
        });
        let mut out = Vec::new();
        write_approval_details(&mut out, &approval).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("  ambiguous true"), "{out}");
        assert!(!out.contains("  rule "), "{out}");

        // A view without the field is not called ambiguous.
        approval.as_object_mut().unwrap().remove("ambiguous");
        let mut out = Vec::new();
        write_approval_details(&mut out, &approval).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("  ambiguous false"), "{out}");
    }

    #[test]
    fn a_decision_letter_maps_to_an_approval_answer() {
        for always in [false, true] {
            assert_eq!(decision_from_input("a\n", always), Some(Decision::Allow));
            assert_eq!(decision_from_input(" a ", always), Some(Decision::Allow));
            assert_eq!(decision_from_input("d\n", always), Some(Decision::Deny));
            assert_eq!(decision_from_input("q\n", always), Some(Decision::Quit));
        }
        assert_eq!(
            decision_from_input("A\n", true),
            Some(Decision::AlwaysAllow)
        );
        // The first use of a Local Computer cannot be covered by a rule, so
        // the card does not offer Always allow there.
        assert_eq!(decision_from_input("A\n", false), None);
        for line in ["", "yes", "D", "Q", "aa"] {
            assert_eq!(decision_from_input(line, true), None, "{line:?}");
        }
    }

    #[test]
    fn a_card_reprompts_until_the_answer_is_offered() {
        let card = approval_card("shell", "rule");
        let mut input = std::io::Cursor::new(b"x\nA\n");
        let mut output = Vec::new();
        let decision = read_decision(&card, &mut input, &mut output).unwrap();
        assert_eq!(decision, Decision::AlwaysAllow);
        let output = String::from_utf8(output).unwrap();
        assert_eq!(output.matches("[a]llow / [A]lways allow").count(), 2);
        assert!(output.contains("answer a, A, d; q quits."), "{output}");

        // A terminal that closed cannot answer.
        let mut input = std::io::Cursor::new(b"");
        let mut output = Vec::new();
        assert_eq!(
            read_decision(&card, &mut input, &mut output).unwrap(),
            Decision::Quit
        );

        // Always allow is not a valid answer for the first use.
        let first_use = approval_card("shell", "first_use_local");
        let mut input = std::io::Cursor::new(b"A\nq\n");
        let mut output = Vec::new();
        assert_eq!(
            read_decision(&first_use, &mut input, &mut output).unwrap(),
            Decision::Quit
        );
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("answer a, d; q quits."), "{output}");
    }

    #[test]
    fn a_takeover_answer_reads_now_and_not_now() {
        assert_eq!(
            takeover_choice_from_input("now"),
            Some(TakeoverChoice::TakeControl)
        );
        assert_eq!(
            takeover_choice_from_input(" NOW \n"),
            Some(TakeoverChoice::TakeControl)
        );
        for line in ["n", "N\n", "not now", " Not  Now "] {
            assert_eq!(
                takeover_choice_from_input(line),
                Some(TakeoverChoice::NotNow),
                "{line:?}"
            );
        }
        for line in ["", "yes", "never", "no"] {
            assert_eq!(takeover_choice_from_input(line), None, "{line:?}");
        }
    }

    #[test]
    fn a_takeover_prompt_reprompts_until_an_offered_answer() {
        let mut input = std::io::Cursor::new(b"maybe\nn\n");
        let mut output = Vec::new();
        let choice = read_takeover_choice(&mut input, &mut output).unwrap();
        assert_eq!(choice, Some(TakeoverChoice::NotNow));
        let output = String::from_utf8(output).unwrap();
        assert!(
            output.contains("Take control in the web app, or type `n` for Not now:"),
            "{output}"
        );
        assert!(output.contains("answer now, not now, or n."), "{output}");

        // A terminal that closed leaves the request for another client.
        let mut input = std::io::Cursor::new(b"");
        let mut output = Vec::new();
        assert_eq!(read_takeover_choice(&mut input, &mut output).unwrap(), None);

        // Taking control in the browser is an answer too.
        let mut input = std::io::Cursor::new(b"now\n");
        let mut output = Vec::new();
        assert_eq!(
            read_takeover_choice(&mut input, &mut output).unwrap(),
            Some(TakeoverChoice::TakeControl)
        );
    }

    #[test]
    fn a_waiting_run_names_the_command_to_answer_it() {
        let run = Id::new();
        let approval = Id::new();
        assert_eq!(
            waiting_advice(run, approval),
            format!(
                "run {run} is waiting for approval {approval}; answer with `neha approval allow {approval}`"
            )
        );
        assert_eq!(
            takeover_advice(run),
            format!("run {run} is waiting for takeover; answer it in the web app")
        );
        // A screen wait says how to give the screen back, naming the Bot when
        // the view carries it.
        let bot = Id::new();
        assert_eq!(
            control_release_advice(&json!({ "bot": bot })),
            format!(
                "Give the screen back from a terminal with `neha computer control release {bot}`."
            )
        );
        assert!(
            control_release_advice(&json!({})).contains("`neha computer control release <bot>`")
        );
    }

    #[test]
    fn approval_and_rule_rows_show_the_pinned_columns() {
        let approval = Id::new();
        let run = Id::new();
        let bot = Id::new();
        let action = Id::new();
        let chat = Id::new();
        let view = json!({
            "approval": approval,
            "run": run,
            "bot": bot,
            "action": action,
            "chat": chat,
            "step": 2,
            "tool": "shell",
            "reason": "first_use_local",
            "summary": "printf approved > proof.txt",
        });
        assert_eq!(
            approval_row(&view).unwrap(),
            format!(
                "{approval}  {run}  {bot}  shell  first_use_local  printf approved > proof.txt"
            )
        );
        let mut details = Vec::new();
        write_approval_details(&mut details, &view).unwrap();
        let details = String::from_utf8(details).unwrap();
        assert!(details.contains("  step 2"), "{details}");
        assert!(details.contains(&format!("  action {action}")), "{details}");
        assert!(details.contains(&format!("  chat {chat}")), "{details}");

        let rule = Id::new();
        let skill = Id::new();
        let list = json!([{
            "rule": rule,
            "bot": bot,
            "effect": "ask",
            "tool": "shell",
            "command_prefix": "git",
            "path_prefix": null,
        }]);
        assert_eq!(
            rule_rows(&list).unwrap(),
            vec![format!("{rule}  {bot}  ask  shell  command-prefix git")]
        );
        let script_rule = json!([{
            "rule": rule,
            "bot": bot,
            "effect": "allow",
            "tool": "run_skill_script",
            "skill": skill,
            "skill_name": "weekly-report",
            "script": "collect.sh",
        }]);
        assert_eq!(
            rule_rows(&script_rule).unwrap(),
            vec![format!(
                "{rule}  {bot}  allow  run_skill_script  skill weekly-report  script collect.sh"
            )]
        );
        assert_eq!(rule_rows(&json!([])).unwrap(), Vec::<String>::new());
        assert_eq!(
            rule_add_line(
                rule,
                bot,
                "ask",
                "shell",
                Some("git"),
                None,
                None,
                None,
                None
            ),
            format!("Added rule {rule} for Bot {bot}: ask shell (command-prefix \"git\")")
        );
        assert_eq!(
            rule_add_line(
                rule,
                bot,
                "allow",
                "read_file",
                None,
                Some("/tmp"),
                None,
                None,
                None
            ),
            format!("Added rule {rule} for Bot {bot}: allow read_file (path-prefix \"/tmp\")")
        );
        assert_eq!(
            decision_line(true, approval, Some(&run.to_string())),
            format!("Allowed {approval} for run {run}.")
        );
        assert_eq!(
            decision_line(false, approval, None),
            format!("Denied {approval}.")
        );
    }

    #[test]
    fn a_cleanup_warning_is_reported_escaped_on_one_line() {
        // A result with no cleanup, or a blank or non-text one, has nothing to
        // report.
        let clean = json!({"plugin": Id::new()});
        assert_eq!(cleanup_notice(&clean, CleanupStyle::Detail), None);
        assert_eq!(cleanup_notice(&clean, CleanupStyle::Retry), None);
        assert_eq!(
            cleanup_notice(&json!({"cleanup": "  "}), CleanupStyle::Detail),
            None
        );
        assert_eq!(
            cleanup_notice(&json!({"cleanup": 7}), CleanupStyle::Retry),
            None
        );

        // The Space sanitizes the text; the CLI still escapes it, so a warning
        // stays one line and cannot rewrite the terminal.
        let warning = "incomplete: a package's files could not be deleted\n\u{1b}[31m";
        let result = json!({"cleanup": warning});
        assert_eq!(
            cleanup_notice(&result, CleanupStyle::Detail).unwrap(),
            "  cleanup: incomplete: a package's files could not be deleted\\n\\u{001b}[31m"
        );
        assert_eq!(
            cleanup_notice(&result, CleanupStyle::Retry).unwrap(),
            "Cleanup incomplete: a package's files could not be deleted\\n\\u{001b}[31m. Run the command again to finish it."
        );
        // A warning that does not carry the Space's prefix is still a warning.
        assert_eq!(
            cleanup_notice(
                &json!({"cleanup": "a package's files could not be deleted"}),
                CleanupStyle::Retry
            )
            .unwrap(),
            "Cleanup incomplete: a package's files could not be deleted. Run the command again to finish it."
        );
        // A retried removal that finished its cleanup says so, and does not ask
        // for another retry.
        assert_eq!(
            cleanup_notice(&json!({"cleanup": "finished"}), CleanupStyle::Retry).unwrap(),
            "Cleanup finished."
        );
    }

    #[test]
    fn a_server_rule_row_names_the_server_or_its_id() {
        let rule = Id::new();
        let bot = Id::new();
        let server = Id::new();
        let named = json!([{
            "rule": rule,
            "bot": bot,
            "effect": "ask",
            "tool": "get_weather",
            "server": server,
            "server_name": "weather",
        }]);
        assert_eq!(
            rule_rows(&named).unwrap(),
            vec![format!("{rule}  {bot}  ask  get_weather  server weather")]
        );
        // The Space may hold no name for the server; its id is the fallback.
        let unnamed = json!([{
            "rule": rule,
            "bot": bot,
            "effect": "allow",
            "tool": "get_weather",
            "server": server,
            "server_name": null,
        }]);
        assert_eq!(
            rule_rows(&unnamed).unwrap(),
            vec![format!(
                "{rule}  {bot}  allow  get_weather  server {server}"
            )]
        );
    }

    #[test]
    fn chat_read_marks_the_compacted_span_and_never_shows_a_summary() {
        let chat = Id::new();
        let file = Id::new();
        let messages = json!([
            {
                "id": Id::new(),
                "chat": chat,
                "seq": "1",
                "author": {"kind": "user"},
                "text": "the first note",
                "file": null,
                "compacted": false,
            },
            {
                "id": Id::new(),
                "chat": chat,
                "seq": "2",
                "author": {"kind": "bot"},
                "text": "the second note",
                "file": file,
                "compacted": true,
                // A summary is not a Message; a fixture that carries one must
                // not make the CLI print it.
                "summary": "an earlier summary standing in for the span",
            },
            {
                "id": Id::new(),
                "chat": chat,
                "seq": "3",
                "author": {"kind": "user"},
                "text": "a later note",
                "file": null,
                "compacted": false,
            },
        ]);

        let rows = chat_read_rows(&messages).unwrap();
        assert_eq!(
            rows,
            vec![
                "[1] User: the first note".to_owned(),
                "[2] Bot: the second note".to_owned(),
                format!("  file {file}"),
                "  (earlier Messages were compacted)".to_owned(),
                "[3] User: a later note".to_owned(),
            ]
        );
        let rendered = rows.join("\n");
        assert!(
            !rendered.contains("an earlier summary"),
            "the summary text is never printed:\n{rendered}"
        );
    }

    #[test]
    fn memory_rows_print_the_pinned_columns_and_metadata_only() {
        let memory = Id::new();
        let bot = Id::new();
        let user = Id::new();
        let source = Id::new();
        let list = json!({
            "entries": [
                {
                    "memory": memory,
                    "kind": "rule",
                    "scope": "owner",
                    "author": user,
                    "author_bot": false,
                    "source": source,
                    "source_kind": "message",
                    "size": 30,
                    "readable": true,
                    "text": "Keep the deploy notes current.",
                },
                {
                    "memory": Id::new(),
                    "kind": "note",
                    "scope": "user",
                    "author": bot,
                    "author_bot": true,
                    "source": Id::new(),
                    "source_kind": "run",
                    "size": 1536,
                    "readable": false,
                },
            ],
            "used": {"rule": 30, "note": 1536},
            "limits": {"rule": 4096, "note": 16384},
        });

        let rows = memory_rows(&list).unwrap();
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert_eq!(
            rows[0],
            format!(
                "{memory}  rule  owner  author {user}  source message {source}  30 B  Keep the deploy notes current."
            )
        );
        // The owner sees an entry the owner does not read as metadata only.
        assert!(rows[1].contains("note  user  author "), "{rows:?}");
        assert!(rows[1].ends_with("1.5 KiB  (metadata only)"), "{rows:?}");
        assert_eq!(rows[2], "rule: 30 B used / 4.0 KiB limit");
        assert_eq!(rows[3], "note: 1.5 KiB used / 16 KiB limit");
    }

    #[test]
    fn a_memory_text_never_breaks_its_line() {
        let list = json!({
            "entries": [{
                "memory": Id::new(),
                "kind": "rule",
                "scope": "owner",
                "author": Id::new(),
                "author_bot": false,
                "source": Id::new(),
                "source_kind": "run",
                "size": 48,
                "readable": true,
                "text": "first line\nsecond\tone\rbell\u{7}\u{85} — 注意 📌",
            }],
            "used": {"rule": 48, "note": 0},
            "limits": {"rule": 4096, "note": 16384},
        });

        let rows = memory_rows(&list).unwrap();
        assert_eq!(rows.len(), 3, "{rows:?}");
        let row = &rows[0];
        assert_eq!(
            row.lines().count(),
            1,
            "one memory entry is one output line: {row:?}"
        );
        assert!(!row.contains('\n'), "a newline is escaped: {row:?}");
        assert!(!row.contains('\r'), "a carriage return is escaped: {row:?}");
        assert!(!row.contains('\t'), "a tab is escaped: {row:?}");
        assert!(
            row.ends_with(r"first line\nsecond\tone\rbell\u{7}\u{85} — 注意 📌"),
            "{row:?}"
        );
    }

    #[test]
    fn an_empty_memory_says_how_to_write_one() {
        let list = json!({
            "entries": [],
            "used": {"rule": 0, "note": 0},
            "limits": {"rule": 4096, "note": 16384},
        });

        assert_eq!(
            memory_rows(&list).unwrap(),
            vec![
                "No memory entries. Ask the Bot in a Chat to remember something.".to_owned(),
                "rule: 0 B used / 4.0 KiB limit".to_owned(),
                "note: 0 B used / 16 KiB limit".to_owned(),
            ]
        );
    }

    #[test]
    fn a_memory_size_is_human_readable() {
        assert_eq!(byte_size(0), "0 B");
        assert_eq!(byte_size(20), "20 B");
        assert_eq!(byte_size(1536), "1.5 KiB");
        assert_eq!(byte_size(4096), "4.0 KiB");
        assert_eq!(byte_size(16384), "16 KiB");
        assert_eq!(byte_size(32 * 1024 * 1024), "32 MiB");
    }

    #[test]
    fn a_rule_add_reports_the_normalized_prefixes() {
        let rule = Id::new();
        let bot = Id::new();
        // The Space stored "logs" after normalizing the typed "./logs/".
        let result = json!({
            "rule": rule,
            "command_prefix": null,
            "path_prefix": "logs",
        });
        assert_eq!(
            rule_add_report(
                &result,
                bot,
                "ask",
                "write_file",
                None,
                Some("./logs/"),
                None,
                None,
                None
            )
            .unwrap(),
            format!("Added rule {rule} for Bot {bot}: ask write_file (path-prefix \"logs\")")
        );

        // The same for shell commands: print what the Space kept.
        let result = json!({
            "rule": rule,
            "command_prefix": "git",
            "path_prefix": null,
        });
        assert_eq!(
            rule_add_report(
                &result,
                bot,
                "allow",
                "shell",
                Some("  git  "),
                None,
                None,
                None,
                None
            )
            .unwrap(),
            format!("Added rule {rule} for Bot {bot}: allow shell (command-prefix \"git\")")
        );

        // A server's tool rule names the server, so two servers that offer the
        // same tool are not reported as the same rule.
        let server = Id::new();
        let result = json!({
            "rule": rule,
            "server": server,
            "server_name": "weather",
        });
        assert_eq!(
            rule_add_report(
                &result,
                bot,
                "ask",
                "get_weather",
                None,
                None,
                None,
                None,
                Some("weather")
            )
            .unwrap(),
            format!("Added rule {rule} for Bot {bot}: ask get_weather (server \"weather\")")
        );

        // A Space answer without the fields falls back to what was typed.
        let result = json!({"rule": rule});
        assert_eq!(
            rule_add_report(
                &result,
                bot,
                "ask",
                "shell",
                Some("git"),
                None,
                None,
                None,
                None
            )
            .unwrap(),
            format!("Added rule {rule} for Bot {bot}: ask shell (command-prefix \"git\")")
        );
    }

    #[test]
    fn a_waiting_run_shows_its_pending_approval() {
        let mut view = run_view("waiting", None);
        let approval = Id::new();
        view["approval"] = json!(approval);
        let mut shown = Vec::new();
        write_run(&mut shown, &view).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains(&format!("  approval {approval}")), "{shown}");
        assert!(shown.contains("Run "), "{shown}");
    }

    #[test]
    fn the_bot_access_commands_parse() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        assert!(matches!(
            parse(&["bot", "access", bot_text.as_str()]),
            Top::Bot {
                command: BotCommand::Access { bot: shown }
            } if shown == bot
        ));
        match parse(&["bot", "grant", bot_text.as_str(), "/data/shared"]) {
            Top::Bot {
                command: BotCommand::Grant { bot: shown, path },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(path, std::path::Path::new("/data/shared"));
            }
            _ => panic!("bot grant did not parse"),
        }
        match parse(&["bot", "revoke", bot_text.as_str(), "/data/shared"]) {
            Top::Bot {
                command: BotCommand::Revoke { bot: shown, path },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(path, std::path::Path::new("/data/shared"));
            }
            _ => panic!("bot revoke did not parse"),
        }
        match parse(&["bot", "full-access", bot_text.as_str(), "off"]) {
            Top::Bot {
                command:
                    BotCommand::FullAccess {
                        bot: shown,
                        full_access,
                        yes,
                    },
            } => {
                assert_eq!(shown, bot);
                assert!(!full_access);
                assert!(!yes);
            }
            _ => panic!("bot full-access did not parse"),
        }

        // The one command that changed everything at once is gone.
        assert!(
            Cli::try_parse_from(["neha", "bot", "update", bot_text.as_str()]).is_err(),
            "`bot update` is removed"
        );
        for line in [
            vec!["bot", "grant", bot_text.as_str()],
            vec!["bot", "revoke", bot_text.as_str()],
            vec!["bot", "full-access", bot_text.as_str()],
            vec!["bot", "full-access", bot_text.as_str(), "maybe"],
        ] {
            let refused = Cli::try_parse_from(std::iter::once("neha").chain(line.iter().copied()));
            assert!(refused.is_err(), "{line:?} must be refused");
        }
    }

    #[test]
    fn the_bot_sharing_commands_parse() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        match parse(&["bot", "share", bot_text.as_str(), "--everyone"]) {
            Top::Bot {
                command:
                    BotCommand::Share {
                        bot: shown,
                        everyone,
                        users,
                    },
            } => {
                assert_eq!(shown, bot);
                assert!(everyone);
                assert!(users.is_empty());
            }
            _ => panic!("bot share did not parse"),
        }
        match parse(&[
            "bot",
            "share",
            bot_text.as_str(),
            "--user",
            "Ada",
            "--user",
            "Eve",
        ]) {
            Top::Bot {
                command:
                    BotCommand::Share {
                        bot: shown,
                        everyone,
                        users,
                    },
            } => {
                assert_eq!(shown, bot);
                assert!(!everyone);
                assert_eq!(users, ["Ada", "Eve"]);
            }
            _ => panic!("bot share --user did not parse"),
        }
        match parse(&["bot", "unshare", bot_text.as_str(), "--user", "Ada"]) {
            Top::Bot {
                command: BotCommand::Unshare { bot: shown, users },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(users, ["Ada"]);
            }
            _ => panic!("bot unshare did not parse"),
        }

        // `bot unshare` shares with no one, so it takes no `--everyone`.
        let refused =
            Cli::try_parse_from(["neha", "bot", "unshare", bot_text.as_str(), "--everyone"]);
        assert!(refused.is_err(), "`bot unshare --everyone` must be refused");
    }

    #[test]
    fn a_listed_user_is_read_as_an_identifier_then_a_name() {
        let ada = Id::new();
        let eve = Id::new();
        let listed = [
            (ada, "Ada".to_owned()),
            // Two Users share one display name, so the name alone names
            // neither of them.
            (eve, "Eve".to_owned()),
            (Id::new(), "Eve".to_owned()),
        ];

        assert_eq!(listed_user(&listed, &ada.to_string()).unwrap(), ada);
        assert_eq!(listed_user(&listed, &eve.to_string()).unwrap(), eve);
        // A display name is read when it names exactly one User.
        assert_eq!(listed_user(&listed, "Ada").unwrap(), ada);
        // An identifier no User holds is not read as a name.
        let stranger = Id::new().to_string();
        let refused = listed_user(&listed, &stranger).unwrap_err();
        assert!(
            refused.to_string().contains("no User has the identifier"),
            "{refused}"
        );
        let ambiguous = listed_user(&listed, "Eve").unwrap_err();
        assert!(
            ambiguous
                .to_string()
                .contains("several Users are named Eve"),
            "{ambiguous}"
        );
        let unknown = listed_user(&listed, "Mallory").unwrap_err();
        assert!(
            unknown.to_string().contains("no User is named Mallory"),
            "{unknown}"
        );
    }

    #[test]
    fn a_sharing_label_names_the_users_a_named_access_lists() {
        let ada = Id::new();
        let listed = [(ada, "Ada".to_owned())];

        assert_eq!(
            sharing_label(&json!({"kind": "owner_only"}), &[]),
            "owner only"
        );
        assert_eq!(sharing_label(&json!({"kind": "everyone"}), &[]), "everyone");
        assert_eq!(
            sharing_label(
                &json!({"kind": "named", "users": [ada.to_string()]}),
                &listed
            ),
            "Ada"
        );
        // A User the list no longer holds prints its identifier.
        let gone = Id::new();
        assert_eq!(
            sharing_label(
                &json!({"kind": "named", "users": [gone.to_string()]}),
                &listed
            ),
            gone.to_string()
        );
    }

    #[test]
    fn a_grant_path_is_folded_before_it_is_stored() {
        assert_eq!(
            normalized_grant(std::path::Path::new("/data//shared/./notes/")).unwrap(),
            "/data/shared/notes"
        );
        assert_eq!(
            normalized_grant(std::path::Path::new("  /data/shared  ")).unwrap(),
            "/data/shared"
        );
        assert_eq!(normalized_grant(std::path::Path::new("/")).unwrap(), "/");

        for bad in [
            "",
            "   ",
            "relative/path",
            "./relative",
            "/data/../etc",
            "/data\u{0}notes",
        ] {
            let error = normalized_grant(std::path::Path::new(bad))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("empty")
                    || error.contains("absolute")
                    || error.contains("`..`")
                    || error.contains("NUL"),
                "{bad:?}: {error}"
            );
        }
    }
    #[test]
    fn bot_access_prints_the_full_access_state_and_every_grant() {
        let bot = json!({
            "id": Id::new(),
            "name": "ada",
            "full_access": true,
            "grants": ["/data/shared", "/var/tmp/notes"],
        });
        let mut shown = Vec::new();
        write_access(&mut shown, &bot).unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            "  full access: on\n  grant /data/shared\n  grant /var/tmp/notes\n"
        );

        // A Bot without grants says so instead of printing nothing.
        let bot = json!({"id": Id::new(), "name": "ada", "full_access": false, "grants": []});
        let mut shown = Vec::new();
        write_access(&mut shown, &bot).unwrap();
        assert_eq!(
            String::from_utf8(shown).unwrap(),
            "  full access: off\n  grants: none\n"
        );
    }

    #[test]
    fn full_access_asks_for_yes_and_refuses_everything_else() {
        let bot = Id::new();
        let mut asked = Vec::new();
        confirm_full_access(
            bot,
            false,
            true,
            &mut std::io::Cursor::new(b"yes\n".as_slice()),
            &mut asked,
        )
        .unwrap();
        let asked = String::from_utf8(asked).unwrap();
        // The risk names the configuration directory the Bot can then read.
        assert!(asked.contains("~/.config/neha"), "{asked}");
        assert!(asked.contains("no sandbox"), "{asked}");
        assert!(asked.contains("Type yes to confirm"), "{asked}");

        for answer in ["no\n", "y\n", "\n", "YES\n", "yes please\n"] {
            let mut shown = Vec::new();
            let error = confirm_full_access(
                bot,
                false,
                true,
                &mut std::io::Cursor::new(answer.as_bytes()),
                &mut shown,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("answer yes"), "{answer:?}: {error}");
        }

        // A terminal that closed cannot answer.
        let error = confirm_full_access(
            bot,
            false,
            true,
            &mut std::io::Cursor::new(b"".as_slice()),
            &mut Vec::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("answer yes"), "{error}");

        // `--yes` answers the prompt without asking.
        let mut shown = Vec::new();
        confirm_full_access(
            bot,
            true,
            true,
            &mut std::io::Cursor::new(b"".as_slice()),
            &mut shown,
        )
        .unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(!shown.contains("Type yes"), "{shown}");

        // A non-interactive run must say `--yes`.
        let error = confirm_full_access(
            bot,
            false,
            false,
            &mut std::io::Cursor::new(b"yes\n".as_slice()),
            &mut Vec::new(),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("--yes"), "{error}");
    }
}

/// What the integration tests need from the CLI module.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    use std::path::Path;

    /// Reads the folder a `grant` path argument names.
    pub fn checked_grant(path: &Path) -> anyhow::Result<String> {
        super::bot::checked_grant(path)
    }

    /// Reads the folder a `revoke` path argument names.
    pub fn revocable_grant(path: &Path, shown: &[String]) -> anyhow::Result<String> {
        super::bot::revocable_grant(path, shown)
    }
}
