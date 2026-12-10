//! The `neha` command line: its parser and the commands it runs.

use std::io::{BufRead, IsTerminal as _, Write};

use anyhow::{Context as _, Result, bail};
use clap::{Parser, Subcommand};
use neha::id::Id;
use neha::surface::{CommandCall, ThinkingLevel};
use serde_json::Value;

use crate::client;
use crate::client::Credential;
use neha_computer::daemon::diag;

mod account;
mod approvals;
mod board;
mod bot;
mod chats;
mod computer;
mod deployment;
mod mcp;
#[cfg(feature = "postgres")]
mod migrate_db;
#[cfg(feature = "postgres")]
mod migrate_schema;
mod operator;
mod output;
mod pages;
mod plugin;
mod preferences;
mod providers;
mod run;
mod search;
mod skill;
mod space;
mod spaces;
mod standing_work;
mod subagents;
mod supervisor;
mod usage;
mod vault;

// Command modules keep using the CLI module's existing `super::` imports.
pub(in crate::cli) use output::{
    compute_usage_text, entity_id, escape_text, find_entity, format_compute_price, format_duration,
    id_of, text_of, visible_text,
};

use mcp::mcp_reach_label;

/// Run a Space and talk to its Bots.
#[derive(Parser)]
#[command(name = "neha", version, about)]
struct Cli {
    /// Use one saved Space for this command; also NEHA_TARGET.
    #[arg(long, global = true, env = "NEHA_TARGET")]
    target: Option<String>,
    #[command(subcommand)]
    command: Top,
}

#[derive(Subcommand)]
enum Top {
    /// Start a Space on this machine.
    Serve(#[command(flatten)] space::Serve),
    /// Join a Deployment from its setup, Space invitation, or Account invitation.
    Join {
        /// The invitation link printed by `neha serve`.
        link: String,
        /// Your display name, or Local username; prompts when omitted.
        #[arg(long)]
        name: Option<String>,
        /// Your Hosted email address; prompts when omitted.
        #[arg(long)]
        email: Option<String>,
    },
    /// Sign in to a Deployment's Control Plane.
    Login {
        /// The Local username or Hosted email; prompts when omitted.
        #[arg(long)]
        name: Option<String>,
        /// The Deployment root origin; defaults to the saved one.
        #[arg(long = "url", visible_alias = "server")]
        url: Option<String>,
        /// Use password sign-in (the default).
        #[arg(long, conflicts_with = "device_code")]
        password: bool,
        /// A current Authenticator code for this password sign-in.
        #[arg(long, conflicts_with = "device_code")]
        code: Option<String>,
        /// Sign in from a terminal without a password, by approving a code on
        /// a client that is already signed in.
        ///
        /// Set NEHA_CREDENTIAL=<file> to isolate this terminal's saved sign-in;
        /// other terminals keep their own saved Spaces.
        #[arg(long)]
        device_code: bool,
    },
    /// List, create, select, rename, leave, or delete deployment Spaces.
    Space {
        #[command(subcommand)]
        command: spaces::SpaceCommand,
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
    /// Manage deployment Accounts and Spaces, or Account invitations.
    Operator {
        #[command(subcommand)]
        command: operator::OperatorCommand,
    },
    /// Back up or restore an offline deployment on its data host.
    Deployment {
        #[command(subcommand)]
        command: deployment::DeploymentCommand,
    },
    /// Migrate a stopped SQLite Home or deployment to PostgreSQL.
    #[cfg(feature = "postgres")]
    MigrateDb(#[command(flatten)] migrate_db::MigrateDb),
    /// Expand or contract the PostgreSQL schema for a Cluster rollout.
    #[cfg(feature = "postgres")]
    MigrateSchema(#[command(flatten)] migrate_schema::MigrateSchema),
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
    /// Change your password, or reset a forgotten deployment password.
    Password {
        #[command(subcommand)]
        command: Option<account::PasswordSubcommand>,
    },
    /// Verify this deployment Account's email address.
    Email {
        #[command(subcommand)]
        command: account::EmailCommand,
    },
    /// Read or change how your Messages behave while a Bot works.
    Preference {
        #[command(subcommand)]
        command: preferences::PreferenceCommand,
    },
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
    /// Inspect personal or Space Model usage and estimated costs.
    Usage {
        #[command(subcommand)]
        command: usage::UsageCommand,
    },
    /// Inspect and manage monthly Space Member spending quotas.
    Quota {
        #[command(subcommand)]
        command: usage::QuotaCommand,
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
    /// Run the Docker Worker backend for a Local or Standalone Space.
    Supervisor(#[command(flatten)] Box<supervisor::Supervisor>),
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
    /// Create, inspect, and settle Board Tasks.
    Task {
        #[command(subcommand)]
        command: board::TaskCommand,
    },
    /// Create and manage Boards.
    Board {
        #[command(subcommand)]
        command: board::BoardCommand,
    },
    /// Download Files.
    File {
        #[command(subcommand)]
        command: chats::FileCommand,
    },
    /// Read, share, or save a Page.
    Page {
        #[command(subcommand)]
        command: pages::PageCommand,
    },
    /// Search the record you can read.
    Search(#[command(flatten)] search::SearchCommand),
    /// Read a run.
    Run {
        #[command(subcommand)]
        command: run::RunCommand,
    },
    /// List, show, or stop Subagents.
    Subagent {
        #[command(subcommand)]
        command: subagents::SubagentCommand,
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
    /// List and manage Standing Work.
    StandingWork {
        #[command(subcommand)]
        command: standing_work::StandingWorkCommand,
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
        command: vault::VaultCommand,
    },
    /// Install and manage Agent Plugins packages.
    Plugin {
        #[command(subcommand)]
        command: plugin::PluginCommand,
    },
}

/// Runs the `neha` command line from this process's arguments.
pub fn run() -> Result<()> {
    let cli = Cli::parse();
    // These synchronous, disposable helpers need neither the daemon's command
    // future (larger than a Windows main thread's stack) nor a Tokio runtime.
    use computer::ComputerCommand::{CaptureScreen, ProbeScreen};
    use neha_computer::screen_backend::LocalScreen;
    match cli.command {
        Top::Computer {
            command: ProbeScreen,
        } => {
            let screen = LocalScreen::from_environment();
            screen.probe()?;
            println!("{}", screen.control_available());
            Ok(())
        }
        Top::Computer {
            command: CaptureScreen,
        } => Ok(LocalScreen::from_environment().capture_requested_pictures()?),
        _ => run_command(cli),
    }
}

/// The worker stack the async command path needs.
///
/// Tokio's 2 MiB default is not enough for the nested Run-pump futures in debug
/// and test builds: the chaos suite overflowed inside `read_projection_snapshot`
/// after the command-plane lock refactor added frames to the same chain. Use
/// the same 8 MiB headroom as the binary's own entry thread.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

fn run_command(cli: Cli) -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(WORKER_STACK_BYTES)
        .enable_all()
        .build()
        .context("build the command runtime")?
        .block_on(run_command_inner(cli))
}

async fn run_command_inner(cli: Cli) -> Result<()> {
    // The dependency graph carries one rustls provider (aws-lc-rs, pulled in
    // by reqwest's `rustls` feature). The command socket chooses it explicitly
    // before it connects.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    client::set_target(cli.target);
    diag::init(mode_of(&cli.command))?;
    let result = match cli.command {
        Top::Serve(command) => space::run(command).await,
        Top::Join { link, name, email } => {
            account::join(&link, name.as_deref(), email.as_deref()).await
        }
        Top::Login {
            name,
            url,
            password,
            device_code,
            code,
        } => account::login(name, url, password, device_code, code).await,
        Top::Space { command } => spaces::run(command).await,
        Top::Whoami => account::whoami().await,
        Top::Diagnostics { json } => diagnostics(json).await,
        Top::Device { command } => account::device_command(command).await,
        Top::User { command } => account::user(command).await,
        Top::Invitation { command } => account::invitation(command).await,
        Top::Operator { command } => operator::run(command).await,
        Top::Deployment { command } => deployment::run(command).await,
        #[cfg(feature = "postgres")]
        Top::MigrateDb(command) => migrate_db::run(command).await,
        #[cfg(feature = "postgres")]
        Top::MigrateSchema(command) => migrate_schema::run(command).await,
        Top::Authenticator { command } => account::authenticator(command).await,
        Top::Session { command } => account::session(command).await,
        Top::Logout { all } => account::logout(all).await,
        Top::Password { command } => account::password(command).await,
        Top::Email { command } => account::email(command).await,
        Top::Preference { command } => preferences::run(command).await,
        Top::Provider { command } => providers::provider(command).await,
        Top::Catalog { command } => providers::catalog(command).await,
        Top::Model { command } => providers::model(command).await,
        Top::Usage { command } => usage::usage(command).await,
        Top::Quota { command } => usage::quota(command).await,
        Top::Bot { command } => bot::run(command).await,
        Top::Computer { command } => computer::run(command).await,
        Top::Supervisor(command) => supervisor::run(*command).await,
        Top::Chat { command } => chats::chat(command).await,
        Top::Group { command } => chats::group(command).await,
        Top::Task { command } => board::task(command).await,
        Top::Board { command } => board::board(command).await,
        Top::File { command } => chats::file(command).await,
        Top::Page { command } => pages::run(command).await,
        Top::Search(command) => search::run(command).await,
        Top::Run { command } => run::run(command).await,
        Top::Subagent { command } => subagents::subagents(command).await,
        Top::Approval { command } => approvals::approval(command).await,
        Top::Question { command } => approvals::question(command).await,
        Top::StandingWork { command } => standing_work::standing_work(command).await,
        Top::Rule { command } => approvals::rule(command).await,
        Top::Skill { command } => skill::run(command).await,
        Top::Mcp { command } => mcp::run(command).await,
        Top::Vault { command } => vault::run(command).await,
        Top::Plugin { command } => plugin::run(command).await,
    };
    diag::shutdown();
    result.map_err(client::selected_space_failure)
}

/// The service and default level a command runs under.
fn mode_of(command: &Top) -> diag::Mode {
    match command {
        Top::Serve(command) => match command.role {
            space::Role::Gateway => diag::Mode::Gateway,
            space::Role::All | space::Role::Space => diag::Mode::Serve,
            space::Role::Host => diag::Mode::Host,
        },
        Top::Computer {
            command: computer::ComputerCommand::Run { .. } | computer::ComputerCommand::Worker,
        } => diag::Mode::Computer,
        Top::Supervisor(_) => diag::Mode::Supervisor,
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
    if kind.get("local_computer").is_some() {
        return Some("every Bot of yours on this Local Computer".to_owned());
    }
    if let Some(grant) = kind.get("grant") {
        let folder = grant.get("folder")?.as_str()?;
        return Some(format!("writes under {folder}"));
    }
    if let Some(grant) = kind.get("read_grant") {
        let folder = grant.get("folder")?.as_str()?;
        return Some(format!("reads under {folder}"));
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
    /// The reviewer's sentence, when Auto review asked.
    review_reason: Option<String>,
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
            review_reason: approval["review_reason"]
                .as_str()
                .filter(|reason| !reason.is_empty())
                .map(str::to_owned),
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
        // A Group Approval never makes a lasting rule, whatever the Space
        // says about the scope: the answer covers one action.
        if self.group {
            return None;
        }
        // The first use of a Local Computer offers a lasting answer only when
        // the Space named it: the machine owner's "all my Bots" answer.
        if self.reason == "first_use_local" {
            return match &self.lasting_scope {
                LastingScope::Named(scope) => Some(escape_text(scope)),
                LastingScope::Unavailable | LastingScope::Missing => None,
            };
        }
        if self.reason != "rule"
            && self.reason != "grant"
            && self.reason != "read_grant"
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
        } else if self.reason == "read_grant" {
            "a folder you have not granted to read".to_owned()
        } else if self.reason == "first_script_run" {
            "the first run of a skill's script".to_owned()
        } else if self.reason == "first_mcp_call" {
            "an MCP tool that writes and you have not allowed for good".to_owned()
        } else if self.reason == "review" {
            "Auto review asks before this call runs".to_owned()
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

        let review = self
            .review_reason
            .as_deref()
            .map(|reason| format!("\n  Auto review: {}", escape_text(reason)))
            .unwrap_or_default();

        format!(
            "Approval {} for {}{}{}\n  reason: {}{}{}{}",
            self.approval,
            escape_text(&self.tool),
            summary,
            cwd,
            self.reason_text(),
            scope,
            cautions,
            review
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
    /// Deny the action; the run continues without it.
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

#[cfg(test)]
mod tests;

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
