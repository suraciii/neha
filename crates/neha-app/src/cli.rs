//! The `neha` command line: its parser and the commands it runs.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal as _, Write};

use anyhow::{Context as _, Result, bail};
use clap::{Parser, Subcommand};
use neha::id::Id;
use neha::surface::{CommandCall, ThinkingLevel};
use neha::vault::{VaultSchema, VaultTemplate};
use neha_space_api::responses::VaultSubmitResult;
use serde_json::Value;

use crate::client;
use crate::client::Credential;
use neha_computer_daemon::daemon::diag as daemon_diag;

mod account;
mod approvals;
mod attention;
mod audio;
mod automation;
mod board;
mod bot;
mod bridge;
mod channel;
mod chats;
mod computer;
mod connect;
mod db;
mod deployment;
mod deployment_doctor;
mod diag;
mod downloads;
mod feature;
mod guide;
mod mcp;
mod migrate_db;
mod migrate_schema;
mod notifications;
mod operator;
pub(crate) mod output;
mod pages;
mod plugin;
mod preferences;
mod providers;
mod resolve;
mod run;
mod search;
mod skill;
mod space;
mod spaces;
mod subagents;
mod supervisor;
mod surface;
mod update;
mod usage;
mod vault;
mod web_search;

// Command modules keep using the CLI module's existing `super::` imports.
pub(in crate::cli) use output::{
    compute_credits_usage_text, compute_usage_text, escape_text, format_compute_credits_price,
    format_compute_price, format_duration, visible_text,
};

pub(super) fn parse_archive_filter(value: &str) -> Result<neha::surface::ArchiveFilter> {
    match value {
        "exclude" => Ok(neha::surface::ArchiveFilter::Exclude),
        "only" => Ok(neha::surface::ArchiveFilter::Only),
        "include" => Ok(neha::surface::ArchiveFilter::Include),
        other => Err(anyhow::anyhow!(
            "unknown archive filter {other}; use exclude, only, or include"
        )),
    }
}

/// Run a Space and talk to its Bots.
#[derive(Parser)]
#[command(name = "neha", version, about)]
struct Cli {
    /// Use one saved Space for this command; also NEHA_TARGET.
    // The argument id is its own: a subcommand's positional argument named
    // `target`, such as `neha plugin show <target>`, would otherwise share
    // this option's id and set it.
    #[arg(
        long,
        id = "space_target",
        value_name = "TARGET",
        global = true,
        env = "NEHA_TARGET"
    )]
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
        #[arg(long, conflicts_with_all = ["device_code", "email_code"])]
        password: bool,
        /// A current Authenticator code for this sign-in.
        #[arg(long, conflicts_with = "device_code")]
        code: Option<String>,
        /// Sign in from a terminal without a password, by approving a code on
        /// a client that is already signed in.
        ///
        /// Set NEHA_CREDENTIAL=<file> to isolate this terminal's saved sign-in;
        /// other terminals keep their own saved Spaces.
        #[arg(long, conflicts_with = "email_code")]
        device_code: bool,
        /// Sign in with a one-time code emailed to your Account address.
        #[arg(long, conflicts_with_all = ["password", "device_code"])]
        email_code: bool,
        /// Sign in by pasting a self-hosted direct connect code.
        #[arg(long, conflicts_with_all = ["name", "url", "password", "code", "device_code", "email_code"])]
        connect: bool,
        /// Read one direct connect code from standard input.
        #[arg(long, conflicts_with_all = ["connect", "name", "url", "password", "code", "device_code", "email_code"])]
        connect_stdin: bool,
    },
    /// Create a new Account on a Deployment with open registration.
    Signup {
        /// The Deployment root origin (for example `https://app.example.com`).
        #[arg(long = "url", visible_alias = "server")]
        url: String,
        /// Account email address (Hosted deployments).
        #[arg(long)]
        email: Option<String>,
        /// Account username (Local deployments).
        #[arg(long)]
        username: Option<String>,
        /// Display name shown in Spaces.
        #[arg(long)]
        name: Option<String>,
        /// Optional emailed verification code when required.
        #[arg(long)]
        code: Option<String>,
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
    /// Diagnose a Run or Chat offline from its recorded trace and context.
    Diag {
        #[command(subcommand)]
        command: diag::DiagCommand,
    },
    /// Show a QR code that connects a phone to this Space's `/connect` page.
    ConnectQr(#[command(flatten)] connect::ConnectQr),
    /// Run the local bridge for a self-hosted direct Space (used by Desktop).
    #[command(hide = true)]
    Bridge(bridge::Bridge),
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
    /// Administer Deployment Accounts, Spaces, credits, Models, and policies (Operator only).
    Operator {
        #[command(subcommand)]
        command: operator::OperatorCommand,
    },
    /// Back up, verify, restore, migrate, or maintain a Deployment on its data host.
    Deployment {
        #[command(subcommand)]
        command: deployment::DeploymentCommand,
    },
    /// Download or refresh the client installers a Deployment serves.
    #[command(hide = true)]
    Downloads {
        #[command(subcommand)]
        command: downloads::DownloadsCommand,
    },
    /// Inspect and verify Space database integrity offline.
    #[command(hide = true)]
    Db {
        #[command(subcommand)]
        command: db::DbCommand,
    },
    /// Migrate a stopped SQLite Home or deployment to PostgreSQL.
    #[command(hide = true)]
    MigrateDb(#[command(flatten)] migrate_db::MigrateDb),
    /// Expand or contract the PostgreSQL schema for a Cluster rollout.
    #[command(hide = true)]
    MigrateSchema(#[command(flatten)] migrate_schema::MigrateSchema),
    /// Manage an Authenticator: the app that shows the code a sign-in asks
    /// for after the password.
    #[command(hide = true)]
    Authenticator {
        #[command(subcommand)]
        command: account::AuthenticatorCommand,
    },
    /// List or end the clients signed in as you.
    #[command(hide = true)]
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
    #[command(hide = true)]
    Password {
        #[command(subcommand)]
        command: Option<account::PasswordSubcommand>,
    },
    /// Verify this deployment Account's email address.
    #[command(hide = true)]
    Email {
        #[command(subcommand)]
        command: account::EmailCommand,
    },
    /// Manage your Account billing, security, sessions, linked identities, and Passkeys.
    Account {
        #[command(subcommand)]
        command: account::AccountCommand,
    },
    /// Read or change how your Messages behave while a Bot works.
    Preference {
        #[command(subcommand)]
        command: preferences::PreferenceCommand,
    },
    /// Inspect feature flags and experimental features.
    Feature {
        #[command(subcommand)]
        command: feature::FeatureCommand,
    },
    /// List, mute, or unmute Space, Bot, Group, or Board notifications.
    #[command(visible_alias = "notifications")]
    Notification {
        #[command(subcommand)]
        command: notifications::NotificationCommand,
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
    /// Show, change, or test the Space's and your personal web search configuration.
    WebSearch {
        #[command(subcommand)]
        command: web_search::WebSearchCommand,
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
    /// Bind an external chat channel and manage its target Bot and sync mode.
    Channel {
        #[command(subcommand)]
        command: channel::ChannelCommand,
    },
    /// Create and manage Groups and their members.
    Group {
        #[command(subcommand)]
        command: chats::GroupCommand,
    },
    /// List, open, reply to, or read a Thread in a Group or standalone Board.
    Thread {
        #[command(subcommand)]
        command: chats::ThreadCommand,
    },
    /// Create, inspect, and settle Board Tasks.
    Task {
        #[command(subcommand)]
        command: board::TaskCommand,
    },
    /// Create standalone Boards and manage their Grants, Canvas, Library, and Tasks.
    Board {
        #[command(subcommand)]
        command: board::BoardCommand,
    },
    /// Inspect the Bot shell's Library, or pin and unpin Library items for this account.
    Library {
        #[command(subcommand)]
        command: pages::LibraryCommand,
    },
    /// Download or upload Files.
    File {
        #[command(subcommand)]
        command: chats::FileCommand,
    },
    /// Transcribe audio files through the Space's speech-to-text Model.
    Audio {
        #[command(subcommand)]
        command: audio::AudioCommand,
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
    /// List every request waiting for you across Chats and Groups.
    Attention {
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show or acknowledge your attention and recent Board outcomes digest.
    Digest {
        #[command(subcommand)]
        command: Option<attention::DigestCommand>,
    },
    /// Decline a waiting screen control request.
    #[command(hide = true)]
    Control {
        #[command(subcommand)]
        command: run::ControlCommand,
    },
    /// List, show, answer, or skip Questions.
    Question {
        #[command(subcommand)]
        command: approvals::QuestionCommand,
    },
    /// List and manage Automations.
    #[command(name = "automation")]
    Automation {
        #[command(subcommand)]
        command: automation::AutomationCommand,
    },
    /// Manage approval rules.
    #[command(hide = true)]
    Rule {
        #[command(subcommand)]
        command: approvals::RuleCommand,
    },
    /// Manage the skills a Bot may load.
    Skill {
        #[command(subcommand)]
        command: skill::SkillCommand,
    },
    /// Print a built-in guide, or list them.
    Guide(#[command(flatten)] guide::Guide),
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
    /// Update Neha on this machine through a paired Space.
    Update(#[command(flatten)] update::Update),
}

/// Runs the `neha` command line from this process's arguments.
pub fn run() -> Result<()> {
    use clap::{CommandFactory as _, FromArgMatches as _, parser::ValueSource};

    let bot_shell = crate::host::bot_shell_active();
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let root = Cli::command();
    match surface::evaluate_pre_parse(&raw_args, &root, bot_shell) {
        surface::PreParseAction::Continue => {}
        surface::PreParseAction::PrintAndExit(text) => {
            print!("{text}");
            return Ok(());
        }
        surface::PreParseAction::Refuse(message) => bail!("{message}"),
    }

    let matches = match root.try_get_matches_from(&raw_args) {
        Ok(matches) => matches,
        Err(error) => {
            if bot_shell && error.kind() != clap::error::ErrorKind::DisplayVersion {
                bail!("{}", surface::format_bot_parse_error(&raw_args, &error));
            }
            error.exit();
        }
    };
    let explicit_target = matches.value_source("space_target") == Some(ValueSource::CommandLine);
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(cli) => cli,
        Err(error) => {
            if bot_shell && error.kind() != clap::error::ErrorKind::DisplayVersion {
                bail!("{}", surface::format_bot_parse_error(&raw_args, &error));
            }
            error.exit();
        }
    };

    if bot_shell {
        surface::enforce_bot_shell_allowlist(&cli.command, explicit_target)?;
    }

    // These synchronous, disposable helpers need neither the daemon's command
    // future (larger than a Windows main thread's stack) nor a Tokio runtime.
    use computer::ComputerCommand::{CaptureScreen, PickDesktop, ProbeScreen};
    use neha_computer_daemon::screen_backend::LocalScreen;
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
        Top::Computer {
            command: PickDesktop,
        } => Ok(neha_computer_daemon::desktop_picker::run_stdio()?),
        // The guides are compiled in, so this needs neither runtime.
        Top::Guide(command) => guide::run(command),
        _ => run_command(cli, bot_shell),
    }
}

/// The worker stack the async command path needs.
///
/// Tokio's 2 MiB default is not enough for the nested Run-pump futures in debug
/// and test builds: the chaos suite overflowed inside `read_projection_snapshot`
/// after the command-plane lock refactor added frames to the same chain. Use
/// the same 8 MiB headroom as the binary's own entry thread.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

fn run_command(cli: Cli, bot_shell: bool) -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(WORKER_STACK_BYTES)
        .enable_all()
        .build()
        .context("build the command runtime")?
        .block_on(run_command_inner(cli, bot_shell))
}

async fn run_command_inner(cli: Cli, bot_shell: bool) -> Result<()> {
    // The dependency graph carries one rustls provider (aws-lc-rs, pulled in
    // by reqwest's `rustls` feature). The command socket chooses it explicitly
    // before it connects.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    if !bot_shell {
        client::set_target(cli.target);
    }
    daemon_diag::init(mode_of(&cli.command))?;
    if !bot_shell
        && !matches!(
            &cli.command,
            Top::Serve(_)
                | Top::Computer {
                    command: computer::ComputerCommand::Run { .. }
                        | computer::ComputerCommand::Worker,
                }
                | Top::Update(_)
        )
        && let Err(error) = crate::direct::bootstrap_saved_credential().await
    {
        eprintln!("direct access is not available: {error:#}");
    }
    let result = match cli.command {
        Top::Serve(command) => space::run(command).await,
        Top::Join { link, name, email } => {
            account::join(&link, name.as_deref(), email.as_deref()).await
        }
        Top::Login {
            connect,
            connect_stdin,
            ..
        } if connect || connect_stdin => account::login_with_connect(connect_stdin).await,
        Top::Login {
            name,
            url,
            password,
            device_code,
            email_code,
            code,
            ..
        } => account::login(name, url, password, device_code, email_code, code).await,
        Top::Signup {
            url,
            email,
            username,
            name,
            code,
        } => account::signup(url, email, username, name, code).await,
        Top::Space { command } => spaces::run(command).await,
        Top::Whoami => account::whoami().await,
        Top::Diagnostics { json } => diagnostics(json).await,
        Top::Diag { command } => diag::run(command).await,
        Top::ConnectQr(command) => connect::run(command).await,
        Top::Bridge(command) => bridge::run(command).await,
        Top::Device { command } => account::device_command(command).await,
        Top::User { command } => account::user(command).await,
        Top::Invitation { command } => account::invitation(command).await,
        Top::Operator { command } => operator::run(command).await,
        Top::Deployment { command } => deployment::run(command).await,
        Top::Downloads { command } => downloads::run(command).await,
        Top::Db { command } => db::run(command).await,
        Top::MigrateDb(command) => migrate_db::run(command).await,
        Top::MigrateSchema(command) => migrate_schema::run(command).await,
        Top::Authenticator { command } => account::authenticator(command).await,
        Top::Session { command } => account::session(command).await,
        Top::Logout { all } => account::logout(all).await,
        Top::Password { command } => account::password(command).await,
        Top::Email { command } => account::email(command).await,
        Top::Account { command } => account::account(command).await,
        Top::Preference { command } => preferences::run(command).await,
        Top::Feature { command } => feature::run(command).await,
        Top::Notification { command } => notifications::run(command).await,
        Top::Provider { command } => providers::provider(command).await,
        Top::Catalog { command } => providers::catalog(command).await,
        Top::Model { command } => providers::model(command).await,
        Top::WebSearch { command } => web_search::run(command).await,
        Top::Usage { command } => usage::usage(command).await,
        Top::Quota { command } => usage::quota(command).await,
        Top::Bot { command } => bot::run(command).await,
        Top::Computer { command } => computer::run(command).await,
        Top::Supervisor(command) => supervisor::run(*command).await,
        Top::Chat { command } => chats::chat(command).await,
        Top::Channel { command } => channel::run(command).await,
        Top::Group { command } => chats::group(command).await,
        Top::Thread { command } => chats::thread(command).await,
        Top::Task { command } => board::task(command).await,
        Top::Board { command } => board::board(command).await,
        Top::Library { command } => pages::library(command).await,
        Top::File { command } => chats::file(command).await,
        Top::Audio { command } => audio::run(command).await,
        Top::Page { command } => pages::run(command).await,
        Top::Search(command) => search::run(command).await,
        Top::Run { command } => run::run(command).await,
        Top::Subagent { command } => subagents::subagents(command).await,
        Top::Approval { command } => approvals::approval(command).await,
        Top::Attention { json } => attention::attention(json).await,
        Top::Digest { command } => attention::digest(command).await,
        Top::Control { command } => run::control(command).await,
        Top::Question { command } => approvals::question(command).await,
        Top::Automation { command } => automation::automation(command).await,
        Top::Rule { command } => approvals::rule(command).await,
        Top::Skill { command } => skill::run(command).await,
        Top::Guide(command) => guide::run(command),
        Top::Mcp { command } => mcp::run(command).await,
        Top::Vault { command } => vault::run(command).await,
        Top::Plugin { command } => plugin::run(command).await,
        Top::Update(command) => update::run(command).await,
    };
    daemon_diag::shutdown();
    result.map_err(client::selected_space_failure)
}

/// The service and default level a command runs under.
fn mode_of(command: &Top) -> daemon_diag::Mode {
    match command {
        Top::Serve(command) => match command.role {
            space::Role::Gateway => daemon_diag::Mode::Gateway,
            space::Role::All | space::Role::Space => daemon_diag::Mode::Serve,
            space::Role::Host => daemon_diag::Mode::Host,
        },
        Top::Computer {
            command: computer::ComputerCommand::Run { .. } | computer::ComputerCommand::Worker,
        } => daemon_diag::Mode::Computer,
        Top::Supervisor(_) => daemon_diag::Mode::Supervisor,
        _ => daemon_diag::Mode::Cli,
    }
}

async fn diagnostics(json: bool) -> Result<()> {
    let credential = Credential::load()?;
    let report = client::diagnostics(&credential).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::to_value(&report)?)?
        );
        return Ok(());
    }

    println!("# Neha diagnostics");
    println!();
    println!("> {}", report.notice);
    println!();
    println!("## Build");
    println!("- version: {}", report.build.version);
    println!("- schema_version: {}", report.build.schema_version);
    println!("- protocol_version: {}", report.build.protocol_version);
    println!("- os: {}", report.build.os);
    println!("- arch: {}", report.build.arch);
    println!();
    println!("## Runtime");
    println!("- uptime_seconds: {}", report.runtime.uptime_seconds);
    println!("- address: {}", report.runtime.address);
    println!("- storage: {}", report.runtime.storage);
    println!("- workers: {}", report.runtime.workers);
    println!(
        "- catalog_refresh_hours: {}",
        report.runtime.catalog_refresh_hours
    );
    println!();
    println!("## Counts");
    println!("- accounts: {}", report.counts.accounts);
    println!("- bots: {}", report.counts.bots);
    println!("- chats: {}", report.counts.chats);
    println!("- approvals_pending: {}", report.counts.approvals_pending);
    for (name, value) in &report.counts.computers {
        println!("- computers.{name}: {value}");
    }
    for (name, value) in &report.counts.runs {
        println!("- runs.{name}: {value}");
    }
    println!();
    println!("## Recent runs");
    println!("| run | bot | status | queued_seq |");
    println!("| --- | --- | --- | --- |");
    for run in &report.recent_runs {
        println!(
            "| {} | {} | {} | {} |",
            run.run,
            run.bot,
            run.status.as_str(),
            run.queued_seq
        );
    }
    println!();
    println!("## Configuration");
    println!("- log: {}", report.configuration.log);
    println!("- log_format: {}", report.configuration.log_format);
    println!(
        "- metrics_enabled: {}",
        report.configuration.metrics_enabled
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
        None => "files in the working directory root".to_owned(),
        Some(parent) if parent == std::path::Path::new(".") => {
            "files in the working directory root".to_owned()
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
fn cleanup_notice(cleanup: Option<&str>, style: CleanupStyle) -> Option<String> {
    let cleanup = cleanup?.trim();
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
fn print_cleanup(cleanup: Option<&str>, style: CleanupStyle) {
    if let Some(notice) = cleanup_notice(cleanup, style) {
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
    template: Option<VaultTemplate>,
    schema: Option<VaultSchema>,
    defaults: Option<BTreeMap<String, serde_json::Value>>,
    ephemeral_only: bool,
}

impl CredentialCard {
    /// Reads the card from the answer's request view.
    fn from_view(view: &neha_space_api::responses::VaultRequest) -> Self {
        Self {
            request: view.request,
            run: view.run,
            chat: view.chat,
            bot: view.bot,
            kind: view.kind.as_str().to_owned(),
            name: visible_text(&view.name),
            label: visible_text(&view.label),
            purpose: visible_text(&view.purpose),
            template: view.template,
            schema: view.schema.clone(),
            defaults: view.defaults.clone(),
            ephemeral_only: view.ephemeral_only.unwrap_or(false),
        }
    }

    /// Whether the request accepts only a one-off answer for the asking Run.
    fn ephemeral_only(&self) -> bool {
        self.ephemeral_only
    }

    /// The schema the request's entry takes, when it is a structured one.
    ///
    /// A custom request carries its schema; a built-in template names its own.
    /// A request a Bot made before templates existed names neither and holds a
    /// single value.
    fn schema(&self) -> Option<VaultSchema> {
        self.schema
            .clone()
            .or_else(|| self.template.and_then(VaultTemplate::schema))
    }

    /// Whether the request holds the single value a record written before
    /// templates existed holds.
    fn is_legacy(&self) -> bool {
        self.template.is_none() && self.schema.is_none()
    }

    /// The non-secret values the request's form starts from.
    fn defaults(&self) -> Option<&BTreeMap<String, serde_json::Value>> {
        self.defaults.as_ref()
    }

    /// Renders the card above the prompt, in the approval card's shape.
    ///
    /// A structured request names its template, the public values its form
    /// starts from, and the secret fields it asks for; no secret value reaches
    /// the terminal.
    fn render(&self) -> String {
        let mut shown = format!(
            "Credential request {} for {}\n  bot {} in chat {}\n  run {}\n  name {} ({})",
            self.request, self.label, self.bot, self.chat, self.run, self.name, self.kind,
        );
        if let Some(template) = self.template {
            shown.push_str(&format!("\n  template {template}"));
        } else if self.schema.is_some() {
            shown.push_str("\n  template custom");
        }
        if let Some(schema) = self.schema() {
            let public = schema
                .fields
                .iter()
                .filter(|field| !field.secret)
                .map(|field| {
                    let key = &field.key;
                    let default = self
                        .defaults
                        .as_ref()
                        .and_then(|defaults| defaults.get(key))
                        .or(field.default.as_ref());
                    match default {
                        Some(default) => {
                            format!("{key}={}", vault::public_value_text(default))
                        }
                        None => key.clone(),
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let secrets = schema
                .secret_fields()
                .map(|(key, _)| key.to_owned())
                .collect::<Vec<_>>()
                .join(", ");
            if !public.is_empty() {
                shown.push_str(&format!("\n  public: {public}"));
            }
            if !secrets.is_empty() {
                shown.push_str(&format!("\n  secret: {secrets}"));
            }
            if !schema.required.is_empty() {
                shown.push_str(&format!("\n  required: {}", schema.required.join(", ")));
            }
        }
        let footer = if self.ephemeral_only {
            "This value is used for this Run only and is never saved to the Vault."
        } else {
            "The value goes to the Vault and never enters the Chat."
        };
        shown.push_str(&format!("\n  purpose: {}\n  {footer}", self.purpose));

        shown
    }

    /// The prompt that asks for the value.
    fn prompt(&self) -> String {
        format!("Value for {}: ", self.label)
    }
}

/// Reads one pending credential request from the caller's Vault list.
async fn credential_card(credential: &Credential, request: Id) -> Result<CredentialCard> {
    let list: neha_space_api::responses::VaultList =
        client::command_typed(credential, CommandCall::VaultList { chat: None }).await?;
    let found = list
        .requests
        .iter()
        .find(|view| view.request == request)
        .with_context(|| format!("credential request {request} is not waiting for you"))?;

    Ok(CredentialCard::from_view(found))
}

/// The line that tells a script how to answer a waiting credential request.
fn credential_advice(run: Id, request: Id) -> String {
    format!(
        "run {run} is waiting for credential request {request}; answer with `neha vault submit {request}`"
    )
}

/// The line that reports one answered credential request.
fn submitted_line(result: &VaultSubmitResult, request: Id) -> Result<String> {
    match result {
        VaultSubmitResult::Expired { .. } => {
            bail!("Credential request {request} expired; no Vault entry was saved.");
        }
        VaultSubmitResult::Saved {
            entry,
            run,
            granted,
            ephemeral,
            ..
        } => {
            if *granted {
                Ok(format!(
                    "Granted Vault entry {entry} for request {request}; run {run} continues."
                ))
            } else if *ephemeral {
                Ok(format!(
                    "Saved one-off Vault entry {entry} for request {request}; it ends with run {run}."
                ))
            } else {
                Ok(format!(
                    "Saved Vault entry {entry} for request {request}; run {run} continues."
                ))
            }
        }
    }
}

/// What an approval view said about an Always allow's reach.
#[derive(Clone, Debug, PartialEq, Eq)]
enum LastingScope {
    /// The view omitted the field; the CLI may derive a scope from the action.
    Missing,
    /// The Space wrote explicit `null`: this action has no lasting scope.
    Unavailable,
    /// The Space named the scope.
    Named(String),
}

/// The English sentence a recorded range reads as in a terminal.
///
/// The record names the range rather than a sentence, so the browser can word
/// it in the reader's language; the CLI is English and words it here.
fn scope_text(scope: &neha_space_api::responses::ApprovalScopeDisplay) -> Option<String> {
    use neha::record::ApprovalScope;
    use neha_space_api::responses::ApprovalScopeDisplay;

    match scope {
        // A Space from before the upgrade sends the range as one sentence.
        ApprovalScopeDisplay::Text(said) => (!said.is_empty()).then(|| said.clone()),
        ApprovalScopeDisplay::Scope(scope) => match scope {
            ApprovalScope::Shell { prefix } => {
                Some(format!("shell commands starting with \"{prefix}\""))
            }
            ApprovalScope::Files { path } => Some(format!("files under \"{path}\"")),
            ApprovalScope::Root {} => Some("files in the working directory root".to_owned()),
            ApprovalScope::Tool { tool } => Some(format!("all {tool} actions")),
            ApprovalScope::Script { skill, script } => {
                Some(format!("the script {script} of skill {skill}"))
            }
            ApprovalScope::Server { server } => Some(format!("this tool of {server}")),
            ApprovalScope::LocalComputer { .. } => {
                Some("every Bot of yours on this Local Computer".to_owned())
            }
            ApprovalScope::Grant { folder } => Some(format!("writes under {folder}")),
            ApprovalScope::ReadGrant { folder } => Some(format!("reads under {folder}")),
            ApprovalScope::Legacy(said) => (!said.is_empty()).then(|| said.clone()),
            ApprovalScope::ComputerUpdate { .. } => {
                Some("updating this Local Computer automatically".to_owned())
            }
            ApprovalScope::AppGrant {
                app_name,
                allow_foreground,
                ..
            } => {
                if *allow_foreground {
                    Some(format!("viewing, operating, and foregrounding {app_name}"))
                } else {
                    Some(format!("viewing and operating {app_name}"))
                }
            }
            // Screen and app-control scopes never offer Always allow.
            ApprovalScope::Screen {} | ApprovalScope::AppControl { .. } => None,
        },
    }
}

/// One approval as the interactive prompt shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ApprovalCard {
    /// The approval identifier.
    approval: Id,
    /// The tool that asked.
    tool: String,
    /// The MCP server the action's tool belongs to, when the action is an MCP call.
    server: Option<Id>,
    /// The short text the Space wrote.
    summary: String,
    /// The reason the Space gave.
    ///
    /// The declared `ApprovalReason` is a closed enum: a newer Space that adds
    /// a reason is refused at the typed seam rather than rendered as an
    /// unknown sentence. The CLI cannot safely guess whether a new reason
    /// allows a lasting answer.
    reason: neha::record::ApprovalReason,
    /// The reviewer's sentence, when Auto review asked.
    review_reason: Option<String>,
    /// Whether no rule can judge the action, so the reason cannot name one.
    ambiguous: bool,
    /// The cautions the Space named for the action.
    cautions: Vec<neha::record::Caution>,
    /// What an Always allow would cover, as the Space said or left out.
    lasting_scope: LastingScope,
    /// The directory the run works in, when it named one.
    cwd: Option<String>,
    /// The arguments the action runs with.
    arguments: Value,
    /// The action belongs to a Group, where only the machine owner's
    /// application grant may last; ordinary Allows cover one action.
    group: bool,
    /// The editable outgoing draft this card asks to send, when it is one.
    outgoing_draft: Option<neha::record::OutgoingDraft>,
    /// The final draft values the User sent, once answered.
    decided_outgoing_draft: Option<neha::record::OutgoingDraftValues>,
}

/// Human-readable caution text shared by interactive approval cards and
/// `neha approval show`.
fn caution_text(caution: neha::record::Caution) -> &'static str {
    match caution {
        neha::record::Caution::NotUndoable => "This action cannot be undone.",
        neha::record::Caution::ChangesSecurity => {
            "This action changes sign-in or security settings."
        }
        neha::record::Caution::SharesData => "This action shares data outside this chat.",
    }
}

impl ApprovalCard {
    /// Reads one card from the Space's approval view.
    fn from_view(approval: &neha_space_api::responses::ApprovalCardFull) -> Self {
        Self {
            approval: approval.approval,
            tool: approval.tool.clone(),
            server: approval.server,
            summary: approval.summary.clone(),
            reason: approval.reason,
            review_reason: approval
                .review_reason
                .clone()
                .filter(|reason| !reason.is_empty()),
            ambiguous: approval.ambiguous.unwrap_or(false),
            cautions: approval.cautions.clone().unwrap_or_default(),
            lasting_scope: match &approval.lasting_scope {
                // A field the Space omitted is derived locally when the tool
                // and its arguments make that possible. An explicit null is
                // the Space's answer that this card can never become a rule.
                None => LastingScope::Missing,
                Some(None) => LastingScope::Unavailable,
                Some(Some(scope)) => scope_text(scope)
                    .map(LastingScope::Named)
                    .unwrap_or(LastingScope::Unavailable),
            },
            arguments: approval.arguments.clone().unwrap_or(Value::Null),
            cwd: approval.cwd.clone(),
            group: false,
            outgoing_draft: approval.outgoing_draft.clone(),
            decided_outgoing_draft: approval.decided_outgoing_draft.clone(),
        }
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
        self.cautions.iter().copied().map(caution_text).collect()
    }

    /// Returns what an Always allow would cover, when the prompt offers it.
    ///
    /// The Space decides whether a lasting rule is possible: an unavailable
    /// scope means no Always allow at all. A missing field is derived locally
    /// from the tool and its arguments, but only when that derivation is
    /// possible; the User never grants a lasting rule without seeing its
    /// reach.
    fn always_scope(&self) -> Option<String> {
        if self.outgoing_draft.is_some() {
            return None;
        }
        // A Group Approval never makes a lasting rule, whatever the Space
        // says about the scope: the answer covers one action. Application
        // grants are the machine owner's exception; the Space repeats the
        // owner check when the answer arrives.
        if self.group
            && !matches!(
                self.reason,
                neha::record::ApprovalReason::AppAccess
                    | neha::record::ApprovalReason::AppForeground
            )
        {
            return None;
        }
        // The first use of a Local Computer offers a lasting answer only when
        // the Space named it: the machine owner's "all my Bots" answer.
        if self.reason == neha::record::ApprovalReason::FirstUseLocal {
            return match &self.lasting_scope {
                LastingScope::Named(scope) => Some(escape_text(scope)),
                LastingScope::Unavailable | LastingScope::Missing => None,
            };
        }
        if !matches!(
            self.reason,
            neha::record::ApprovalReason::Rule
                | neha::record::ApprovalReason::Grant
                | neha::record::ApprovalReason::ReadGrant
                | neha::record::ApprovalReason::FirstScriptRun
                | neha::record::ApprovalReason::FirstMcpCall
                | neha::record::ApprovalReason::FirstScreenUse
                // Application consent is a machine-owner grant rather than a
                // tool rule, including the foreground-only follow-up card.
                | neha::record::ApprovalReason::AppAccess
                | neha::record::ApprovalReason::AppForeground
                // An SSH Computer's run or write asks every time until the
                // User allows it for good; the Space then names the range the
                // lasting rule covers.
                | neha::record::ApprovalReason::SshAction
        ) {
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
            "read_file" | "write_file" | "edit_file" | "list_files" => self
                .arguments
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| !path.is_empty())
                .map(file_scope),
            _ => None,
        }
    }

    /// Whether this Review approval asks to blindly fill a saved Vault secret
    /// into a Screen or desktop app (rather than an Auto review escalation).
    fn is_vault_fill(&self) -> bool {
        #[derive(serde::Deserialize)]
        struct ScreenActionKind {
            #[serde(default)]
            kind: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct ScreenActArgs {
            #[serde(default)]
            actions: Vec<ScreenActionKind>,
        }
        if self.tool == "app_type_secret" {
            return true;
        }
        if self.tool != "screen_act" && self.tool != "app_act" {
            return false;
        }
        serde_json::from_value::<ScreenActArgs>(self.arguments.clone()).is_ok_and(|parsed| {
            parsed
                .actions
                .iter()
                .any(|action| action.kind.as_deref() == Some("type_secret"))
        })
    }

    /// Returns the reason as the card reads it.
    fn reason_text(&self) -> String {
        // The first use of a Local Computer is the reason even if something
        // else is true; then ambiguity wins because no rule can name what
        // asked.
        if self.reason == neha::record::ApprovalReason::FirstUseLocal {
            "the first use of this computer, which runs commands as its owner".to_owned()
        } else if self.ambiguous {
            "a form no rule can judge".to_owned()
        } else if self.reason == neha::record::ApprovalReason::Rule {
            "a rule you set".to_owned()
        } else if self.reason == neha::record::ApprovalReason::Grant {
            "a folder you have not granted".to_owned()
        } else if self.reason == neha::record::ApprovalReason::ReadGrant {
            "a folder you have not granted to read".to_owned()
        } else if self.reason == neha::record::ApprovalReason::FirstScriptRun {
            "the first run of a skill's script".to_owned()
        } else if self.reason == neha::record::ApprovalReason::FirstMcpCall {
            "an MCP tool that writes and you have not allowed for good".to_owned()
        } else if self.reason == neha::record::ApprovalReason::Review {
            if self.is_vault_fill() {
                "confirm before filling a saved Vault secret into the screen".to_owned()
            } else {
                "Auto review asks before this call runs".to_owned()
            }
        } else if self.reason == neha::record::ApprovalReason::FirstScreenUse {
            "the Bot asks to use the screen".to_owned()
        } else if self.reason == neha::record::ApprovalReason::ComputerPermission {
            "the operating system has not granted the app-control permission yet".to_owned()
        } else if self.reason == neha::record::ApprovalReason::AppAccess {
            "this application has not been allowed on this Computer yet".to_owned()
        } else if self.reason == neha::record::ApprovalReason::AppForeground {
            "this allowed application needs to come to the foreground".to_owned()
        } else if self.reason == neha::record::ApprovalReason::SshAction {
            "This action runs or writes on an SSH Computer, which no fence isolates.".to_owned()
        } else {
            self.reason.as_str().to_owned()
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
        } else if self.server.is_some() {
            // MCP approvals carry a structured `<server>: <tool>` header on line 1
            // followed by scrubbed `key: value` parameter lines. Indent parameter
            // lines deeper than the card's two-space metadata fields so a parameter
            // key like `reason` can never visually mimic a card field.
            self.summary
                .split('\n')
                .enumerate()
                .map(|(index, line)| {
                    if index == 0 {
                        format!("\n  {}", escape_text(line))
                    } else {
                        format!("\n    {}", escape_text(line))
                    }
                })
                .collect()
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

        let draft = self
            .outgoing_draft
            .as_ref()
            .map(|draft| {
                let values = self
                    .decided_outgoing_draft
                    .as_ref()
                    .unwrap_or(&draft.values);
                let subject = values
                    .subject
                    .as_deref()
                    .map(|subject| format!("\n  subject {}", escape_text(subject)))
                    .unwrap_or_default();
                format!(
                    "\n  outgoing draft {} ({})\n  to {}{}\n  body {}\n  This card sends the original draft text; it cannot be edited here and cannot become a lasting rule.",
                    escape_text(&draft.source),
                    draft.kind.as_str(),
                    escape_text(&values.to),
                    subject,
                    escape_text(&values.body),
                )
            })
            .unwrap_or_default();

        format!(
            "Approval {} for {}{}{}\n  reason: {}{}{}{}{}",
            self.approval,
            escape_text(&self.tool),
            summary,
            cwd,
            self.reason_text(),
            scope,
            cautions,
            review,
            draft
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
fn control_request_advice(run: Id) -> String {
    format!("run {run} is waiting for screen control; answer it in the web app")
}

/// The line that says how a terminal gives a held screen back.
///
/// The command names the Bot the run belongs to, which the wait's view carries.
/// The command that ends a takeover from a terminal.
///
/// The declared `RunShowResult` always names the Bot; a Space whose answer does
/// not is rejected at the typed seam. The old untyped code printed a `<bot>`
/// placeholder instead of a command the User could correct.
fn control_release_advice(view: &neha_space_api::responses::RunShowResult) -> String {
    format!(
        "Give the screen back from a terminal with `neha computer control release {}`.",
        view.bot
    )
}

/// The prompt a waiting takeover request offers a terminal.
const TAKEOVER_OPTIONS: &str = "Take control in the web app, or type `n` for Not now:";

/// One line of a terminal's answer to a takeover request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlRequestChoice {
    /// The User takes the screen in the web app; the command keeps following.
    TakeControl,
    /// Let the Bot continue without the User.
    NotNow,
}

/// Maps one line of input to an answer to a takeover request.
fn control_request_choice_from_input(line: &str) -> Option<ControlRequestChoice> {
    // The answer is two words at most; the spacing between them is not part
    // of the choice.
    let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
    match words.to_lowercase().as_str() {
        "now" => Some(ControlRequestChoice::TakeControl),
        "n" | "not now" => Some(ControlRequestChoice::NotNow),
        _ => None,
    }
}

/// Asks until the User gives an answer the prompt offers.
///
/// `None` means the terminal closed without an answer, which leaves the run
/// waiting for another client.
fn read_control_request_choice(
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<Option<ControlRequestChoice>> {
    loop {
        write!(output, "{TAKEOVER_OPTIONS} ")?;
        output.flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if let Some(choice) = control_request_choice_from_input(&line) {
            return Ok(Some(choice));
        }
        writeln!(output, "answer now, not now, or n.")?;
    }
}

/// What following a run stopped at.
#[allow(clippy::large_enum_variant)]
enum Follow {
    /// The run ended; this is its last view.
    Finished(neha_space_api::responses::RunShowResult),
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
                let wait = view.waiting.as_ref();
                let reason = wait.map(|wait| wait.reason);
                if reason == Some(neha::record::RunWaitReason::Control) {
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
                if reason == Some(neha::record::RunWaitReason::ControlRequest) {
                    // An accepted request waits for the screen, which only
                    // the web app can take; another request is asked about.
                    if wait.and_then(|wait| wait.answer)
                        == Some(neha::record::ControlAnswer::TakeControl)
                    {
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
                    if handled_takeover.as_deref()
                        == wait
                            .and_then(|wait| wait.request)
                            .map(|id| id.to_string())
                            .as_deref()
                    {
                        return false;
                    }
                }
                true
            },
        )
        .await?;
        if view.status != neha::record::RunStatus::Waiting {
            return Ok(Follow::Finished(view));
        }
        // A waiting run waits on exactly one card: a credential request it
        // asked for, a takeover request, an approval, or a Question. The request is read
        // from the Vault list so this command shows the same card every client
        // shows.
        if let Some(request) = view.vault_request {
            if let CredentialFollow::Waiting = answer_credential(credential, run, request).await? {
                return Ok(Follow::Waiting);
            }
            continue;
        }
        if let Some(question) = view.question {
            if std::io::stdin().is_terminal() {
                let directory = approvals::question_directory(credential, Some(chat), None).await?;
                let found = approvals::find_question(&directory.questions, question)
                    .with_context(|| format!("Question {question} is no longer waiting"))?;
                approvals::write_question_details(
                    &mut std::io::stdout().lock(),
                    found,
                    &directory.bots,
                    &directory.conversations,
                )?;
            }
            if announce_wait {
                println!("{}", waiting_question_advice(run, question, chat, group));
            }
            return Ok(Follow::Waiting);
        }
        if let Some(wait) = view.waiting.as_ref() {
            // Only a takeover reaches a terminal; the closure polls a wait
            // for control on its own.
            let sentence = wait.text.clone().unwrap_or_default();
            // The answer binds to the request it answers: a later request of
            // the same run is a different Card.
            let Some(request) = wait.request else {
                // A record written before a request had an identity cannot be
                // answered from a terminal.
                println!("{}", control_request_advice(run));
                return Ok(Follow::Waiting);
            };
            handled_takeover = Some(request.to_string());
            println!(
                "The Bot asks you to take control: {}",
                escape_text(&sentence)
            );
            if !std::io::stdin().is_terminal() {
                println!("{}", control_request_advice(run));
                return Ok(Follow::Waiting);
            }
            let choice = {
                let stdin = std::io::stdin();
                let mut input = stdin.lock();
                let stdout = std::io::stdout();
                let mut output = stdout.lock();
                read_control_request_choice(&mut input, &mut output)?
            };
            match choice {
                None => {
                    println!("{}", control_request_advice(run));
                    return Ok(Follow::Waiting);
                }
                Some(ControlRequestChoice::NotNow) => {
                    let _: neha_space_api::responses::ControlDecision = client::command_typed(
                        credential,
                        CommandCall::ControlDecide {
                            run,
                            request,
                            take_control: false,
                            handled: None,
                        },
                    )
                    .await?;
                    // The answer is resolved; a later request asks again.
                    handled_takeover = None;
                }
                Some(ControlRequestChoice::TakeControl) => {
                    println!("Take control in the web app; this command keeps following the run.");
                }
            }
            continue;
        }
        let approval = view.approval.context("the answer has no approval")?;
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
        let _: neha_space_api::responses::ApprovalDecisionResult = client::command_typed(
            credential,
            CommandCall::ApprovalDecide {
                approval,
                allow,
                lasting,
                outgoing_draft: None,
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
    // A structured request asks for several fields, so the command line
    // collects them instead of a single hidden value inside `chat send`.
    if card
        .schema()
        .is_some_and(|schema| !schema.is_single_value())
    {
        println!("{}", credential_advice(run, request));
        return Ok(CredentialFollow::Waiting);
    }
    let Some(value) = prompt_vault_value(&card.prompt())? else {
        // An empty answer leaves the request waiting, like quitting an
        // approval card.
        println!("{}", credential_advice(run, request));
        return Ok(CredentialFollow::Waiting);
    };
    // A record written before templates existed names the legacy single value,
    // which the old command carries. A `secret` template stores the same value
    // as its secret field, which only the scoped command carries.
    let command = if card.is_legacy() {
        CommandCall::VaultSubmit {
            request,
            value: value.into(),
        }
    } else {
        CommandCall::VaultSubmitScoped(neha::surface::VaultSubmission {
            request,
            value: None,
            secrets: Some(BTreeMap::from([(
                "value".to_owned(),
                neha::surface::VaultSecret::from(value),
            )])),
            values: None,
            grant: None,
            ephemeral: false,
        })
    };
    let result: neha_space_api::responses::VaultSubmitResult =
        client::command_typed(credential, command).await?;
    println!("{}", submitted_line(&result, request)?);

    Ok(CredentialFollow::Submitted)
}

/// Reads one waiting approval's card from the Space.
async fn approval_card(credential: &Credential, chat: Id, approval: Id) -> Result<ApprovalCard> {
    use neha_space_api::responses::ApprovalCard as CommandApprovalCard;

    let list: Vec<CommandApprovalCard> =
        client::command_typed(credential, CommandCall::ApprovalList { chat: Some(chat) }).await?;
    let found = list
        .iter()
        .find_map(|card| match card {
            CommandApprovalCard::Full(full) if full.approval == approval => Some(full),
            CommandApprovalCard::Full(_) | CommandApprovalCard::Audience(_) => None,
        })
        .with_context(|| format!("approval {approval} is no longer waiting"))?;

    Ok(ApprovalCard::from_view(found))
}

/// The typed-surface check: the CLI reads command answers through their
/// declared types, and the Host client reads generated Control Plane types.
#[cfg(test)]
mod typed_surface {
    use std::path::{Path, PathBuf};

    /// Every CLI source file, the parent CLI module, and the Host client.
    fn sources() -> Vec<PathBuf> {
        fn collect(directory: &Path, files: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(directory).expect("the CLI source directory") {
                let path = entry.expect("a source entry").path();
                if path.is_dir() {
                    collect(&path, files);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    files.push(path);
                }
            }
        }

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![root.join("cli.rs"), root.join("host.rs")];
        collect(&root.join("cli"), &mut files);
        files
    }

    /// Returns one line's string index, when the line indexes by a field name.
    ///
    /// A bracket followed by a quote can also open a string array; the
    /// character before the bracket tells the two apart. Calls such as
    /// `json!({"field": …})` and `vec!["…"]` are not indexing.
    fn indexed_field(line: &str) -> Option<&str> {
        let bytes = line.as_bytes();
        let mut index = 0;
        while index + 1 < bytes.len() {
            if bytes[index] == b'[' && bytes[index + 1] == b'"' {
                let before = line[..index].trim_end().as_bytes().last().copied();
                if before.is_some_and(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b')' | b']' | b'}' | b'"')
                }) && !matches!(
                    line[..index].split_whitespace().next_back(),
                    Some("in" | "return" | "else" | "match" | "yield")
                ) {
                    return Some(line.trim());
                }
            }
            index += 1;
        }
        None
    }

    /// Returns the field name a `.get("…")` call reads, when the line has one.
    ///
    /// The bracket scan cannot see a map lookup; a response read spelled that
    /// way is just as untyped.
    fn fetched_field(line: &str) -> Option<&str> {
        let marker = ".get(\"";
        let rest = &line[line.find(marker)? + marker.len()..];
        Some(&rest[..rest.find('"')?])
    }

    /// Returns whether a dynamic field read is the documented exception.
    ///
    /// A command Card's `arguments` and an interactive app's `input` are
    /// genuinely dynamic JSON; the CLI derives a lasting scope or reads an app
    /// value from them. Tests may inspect fixture JSON directly.
    fn dynamic_read_allowed(path: &Path, field: &str) -> bool {
        if path.file_name().is_some_and(|name| name == "tests.rs") {
            return true;
        }
        match path.file_name().and_then(|name| name.to_str()) {
            Some("cli.rs") => matches!(field, "command" | "path"),
            Some("chats.rs") => matches!(field, "page" | "version"),
            _ => false,
        }
    }

    #[test]
    fn the_cli_reads_command_answers_through_their_declared_types() {
        // Spell the retired patterns in two pieces, so this check does not
        // match itself.
        let untyped_command = concat!(".command::<", "Value>");
        let untyped_helper = concat!("client::", "command(");
        let untyped_answer = concat!("Result<", "Value>");
        for path in sources() {
            let source = std::fs::read_to_string(&path).expect("a CLI source file");
            for (number, line) in source.lines().enumerate() {
                // A comment may explain the retired patterns; only code counts.
                let code = line.split("//").next().unwrap_or_default();
                assert!(
                    !code.contains(untyped_command),
                    "{}:{}: an untyped command result",
                    path.display(),
                    number + 1
                );
                assert!(
                    !code.contains(untyped_helper),
                    "{}:{}: the untyped command helper",
                    path.display(),
                    number + 1
                );
                assert!(
                    !code.contains(untyped_answer),
                    "{}:{}: an untyped answer type",
                    path.display(),
                    number + 1
                );
                if let Some(field) = indexed_field(code) {
                    assert!(
                        dynamic_read_allowed(&path, field),
                        "{}:{}: a field read on a command answer: {field}",
                        path.display(),
                        number + 1
                    );
                }
                if let Some(field) = fetched_field(code) {
                    assert!(
                        dynamic_read_allowed(&path, field),
                        "{}:{}: a field read on a command answer: .get({field:?})",
                        path.display(),
                        number + 1
                    );
                }
            }
        }
    }

    #[test]
    fn the_typed_surface_scanner_finds_real_indexing_and_not_array_literals() {
        assert_eq!(
            indexed_field("let status = result[\"status\"];"),
            Some("let status = result[\"status\"];")
        );
        assert_eq!(indexed_field("for answer in [\"yes\", \"no\"] {"), None);
        assert_eq!(indexed_field("let view = json!({\"a\": 1});"), None);

        // A Host answer index is not exempt: only a test file may read fixture
        // JSON dynamically, and a production response read stays a failure.
        let host = Path::new("/repo/crates/neha-app/src/host.rs");
        assert_eq!(
            indexed_field("let credit = answer[\"credit\"];"),
            Some("let credit = answer[\"credit\"];")
        );
        assert!(!dynamic_read_allowed(host, "credit"));
        assert_eq!(
            fetched_field("let credit = answer.get(\"credit\");"),
            Some("credit")
        );
        assert!(!dynamic_read_allowed(host, "credit"));
        // The two documented dynamic values stay readable.
        assert!(dynamic_read_allowed(Path::new("src/cli.rs"), "command"));
        assert!(dynamic_read_allowed(Path::new("src/cli/chats.rs"), "page"));
        assert!(!dynamic_read_allowed(Path::new("src/cli.rs"), "status"));
    }
}

#[cfg(test)]
mod tests;
