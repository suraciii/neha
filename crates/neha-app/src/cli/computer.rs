//! The `neha computer` command family.

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::{ComputerSharing, LocalExecutionPolicy, ScreenGeometry};
use neha::surface::{
    BackgroundProcessInspect, BackgroundProcessItem, BackgroundProcessList,
    BackgroundProcessListResult, BackgroundProcessSnapshot, BackgroundProcessStatus,
    BackgroundProcessStop, BackgroundProcessStopResult, BackgroundProcessView, CommandCall,
    ComputerCreate, ComputerUpdate,
};
use neha::time::Timestamp;
use neha_record::state::{ComputerView, SshStatus};
use neha_space_api::responses::{
    ComputerAdminInventory, ComputerAdminRow, ComputerCapability, ComputerDeleteResult,
    ComputerGrantResult, ComputerMachineResult, ComputerResetResult, ControlReleaseResult,
};
use serde_json::{Value, json};

use super::resolve::{confirm_destructive, resolve_bot, resolve_computer};
use super::{escape_text, format_compute_credits_price, format_compute_price, format_duration};
use crate::client;
use crate::client::Credential;
use crate::computer as computer_runtime;

mod mcp;
mod prepare_office;
mod service;
mod ssh;

/// One Local Computer execution policy named on the command line.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(super) enum PolicyValue {
    /// Run your Bots directly on this machine.
    Allow,
    /// Ask once for each Bot, then run directly.
    AskFirst,
    /// Read directly; ask before every execution or write.
    AskEvery,
}

impl From<PolicyValue> for LocalExecutionPolicy {
    fn from(value: PolicyValue) -> Self {
        match value {
            PolicyValue::Allow => Self::Allow,
            PolicyValue::AskFirst => Self::AskFirst,
            PolicyValue::AskEvery => Self::AskEvery,
        }
    }
}

/// Per-application consent operations under `neha computer apps`.
#[derive(Subcommand)]
pub(super) enum AppsCommand {
    /// List the applications you allowed on a Local Computer.
    List {
        /// The Local Computer identifier or exact name.
        computer: String,
        /// Print the application grants as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Withdraw one application's standing grant.
    Revoke {
        /// The Local Computer identifier or exact name.
        computer: String,
        /// The application's canonical id from `apps list`.
        app_id: String,
    },
    /// Choose whether allowed applications ask before taking focus.
    Foreground {
        /// The Local Computer identifier or exact name.
        computer: String,
        /// Ask before bringing an application to the foreground.
        #[arg(long, conflicts_with = "allow")]
        ask: bool,
        /// Let already-allowed applications come to the foreground without asking.
        #[arg(long, conflicts_with = "ask")]
        allow: bool,
    },
}

/// One Hosted Computer desktop resolution named on the command line.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(super) enum GeometryValue {
    /// The standard 1280×800 desktop.
    Standard,
    /// The HD 1920×1080 desktop.
    Hd,
}

impl From<GeometryValue> for ScreenGeometry {
    fn from(value: GeometryValue) -> Self {
        match value {
            GeometryValue::Standard => Self::Standard,
            GeometryValue::Hd => Self::Hd,
        }
    }
}

/// Parses a positive whole number for `--max-background-processes`.
fn positive_background_processes(value: &str) -> Result<usize, String> {
    match value.trim().parse::<usize>() {
        Ok(0) => Err("must be at least 1".to_owned()),
        Ok(limit) => Ok(limit),
        Err(_) => Err("must be a positive whole number".to_owned()),
    }
}

/// Parses `--max-background-processes` for `neha computer update`: a whole
/// number from 1 to 100, or `default` for the built-in 20.
fn update_background_processes(value: &str) -> Result<usize, String> {
    let value = value.trim();
    if value == "default" {
        return Ok(neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER);
    }
    let invalid = || {
        format!(
            "must be a whole number from {} to {}, or default",
            neha::computer::MIN_MAX_BACKGROUND_PROCESSES,
            neha::computer::MAX_MAX_BACKGROUND_PROCESSES
        )
    };
    let limit = value.parse::<usize>().map_err(|_| invalid())?;
    if (neha::computer::MIN_MAX_BACKGROUND_PROCESSES..=neha::computer::MAX_MAX_BACKGROUND_PROCESSES)
        .contains(&limit)
    {
        Ok(limit)
    } else {
        Err(invalid())
    }
}

#[derive(Subcommand)]
pub(super) enum ComputerCommand {
    /// Pair this machine with a Space, on this machine or another.
    Pair {
        /// The Space URL; a remote https origin pairs with a device code.
        #[arg(long)]
        space: Option<String>,
        /// Pair with a pairing code even when the Space is on this machine.
        #[arg(long)]
        pairing_code: bool,
        /// Pair with a one-time pairing token, pasted at a hidden prompt.
        #[arg(long, conflicts_with_all = ["connect_stdin", "pairing_code", "ticket_file"])]
        connect: bool,
        /// Read the one-time pairing token from one line of standard input.
        #[arg(long, conflicts_with_all = ["connect", "pairing_code", "ticket_file"])]
        connect_stdin: bool,
        /// The ticket file; defaults to a Space ticket under the Neha
        /// configuration directory.
        #[arg(long)]
        ticket_file: Option<std::path::PathBuf>,
        /// The working directory that holds one folder per Bot.
        #[arg(long = "working-dir", alias = "workspace")]
        workspace: Option<std::path::PathBuf>,
        /// Pair without asking for confirmation.
        #[arg(long)]
        yes: bool,
        /// After pairing, install and start the Linux user systemd service.
        #[arg(long)]
        install_service: bool,
    },
    /// Create a one-time pairing token for another machine.
    ///
    /// A signed-in User copies the token to the machine being added, where
    /// `neha computer pair --connect --space <url>` asks for it. It works once
    /// and expires after ten minutes.
    PairToken {
        /// A name for the Computer the token will create.
        #[arg(long)]
        name: Option<String>,
        /// Print the token and its lifetime as JSON.
        #[arg(long)]
        json: bool,
        /// Mint a self-hosted direct connect code that pairs a Local Computer
        /// over P2P, for a Space started with `--direct`.
        #[arg(long)]
        direct: bool,
    },
    /// Run this container as a Hosted Computer worker.
    #[command(hide = true)]
    Worker,
    /// Check the Local session's screen in a disposable process.
    #[command(hide = true)]
    ProbeScreen,
    /// Capture a frame on each request from the Local viewer.
    #[command(hide = true)]
    CaptureScreen,
    /// Run the interactive desktop Point-and-Chat accessibility picker helper.
    #[command(hide = true)]
    PickDesktop,
    /// Start this machine's daemon with its saved pairings.
    ///
    /// Without --space every paired Space is served. NEHA_DESKTOP_SPACE_URL,
    /// when set by the desktop, only asserts the origin of the one Space being
    /// served; it never selects a Space.
    Run {
        /// The Space URL or stable key; defaults to every paired Space. The
        /// desktop passes the Space it shows.
        #[arg(long)]
        space: Option<String>,
        /// The working directory that holds one folder per Bot; with several
        /// Spaces, pass --space to choose which one gets it.
        #[arg(long = "working-dir", alias = "workspace")]
        workspace: Option<std::path::PathBuf>,
        /// The most background processes this Computer may keep across all
        /// Bots; defaults to 20.
        #[arg(
            long = "max-background-processes",
            env = "NEHA_MAX_BACKGROUND_PROCESSES",
            value_name = "N",
            value_parser = positive_background_processes
        )]
        max_background_processes: Option<usize>,
    },
    /// Prepare the managed office Python runtime for `neha computer run`.
    ///
    /// Uses the `uv` on your PATH to download the pinned Python and document
    /// packages into ~/.neha/runtime, verifies them, and writes the receipt
    /// the daemon checks; an already verified runtime is kept. The document
    /// engine (LibreOffice and Poppler) is not installed here.
    PrepareOffice {
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
        /// Rebuild the environment even when it is already verified.
        #[arg(long)]
        force: bool,
    },
    /// List the Spaces this machine serves.
    Pairings {
        /// Print the validated pairing table as JSON for the desktop shell.
        #[arg(long, hide = true)]
        json: bool,
        #[command(subcommand)]
        command: Option<PairingsCommand>,
    },
    /// Forget one Space's pairing and keep the others.
    Unpair {
        /// The Space URL or stable key.
        #[arg(long)]
        space: String,
    },
    /// Approve a pairing code for a Local Computer.
    Add {
        /// The pairing code the machine printed.
        code: String,
    },
    /// Create a Hosted Computer you own.
    Create {
        /// The Computer's name for you.
        #[arg(long)]
        name: String,
        /// Let more than one Bot use it.
        #[arg(long)]
        shared: bool,
        /// Keep it to one Bot; this is the default.
        #[arg(long)]
        exclusive: bool,
    },
    /// Choose how much your Bots may do natively on one of your Local Computers.
    Policy {
        /// The Local Computer identifier or exact name.
        computer: String,
        /// allow | ask-first | ask-every
        #[arg(value_name = "POLICY")]
        policy: PolicyValue,
    },
    /// List or revoke application grants, or choose foreground consent.
    Apps {
        #[command(subcommand)]
        command: AppsCommand,
    },
    /// Rename a Computer you own.
    Rename {
        /// The Computer identifier or exact name.
        computer: String,
        /// The Computer's new name.
        name: String,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Change who may use a Computer or set its working directory.
    Update {
        /// The Computer identifier or exact name.
        computer: String,
        /// Let more than one Bot use it.
        #[arg(long)]
        shared: bool,
        /// Keep it to one Bot.
        #[arg(long)]
        exclusive: bool,
        /// The working directory that holds one folder per Bot on a Local
        /// Computer, or the default remote directory of an SSH Computer.
        #[arg(long = "working-dir", alias = "workspace", value_name = "PATH")]
        workspace: Option<String>,
        /// Set a Hosted Computer's desktop resolution.
        #[arg(long, value_enum, value_name = "TIER")]
        screen_geometry: Option<GeometryValue>,
        /// Set a Local Computer's background process limit (1–100, or
        /// `default` for 20); applies live without stopping running processes.
        #[arg(
            long = "max-background-processes",
            value_name = "N|default",
            value_parser = update_background_processes
        )]
        max_background_processes: Option<usize>,
    },
    /// Check, add, or change an SSH Computer.
    Ssh {
        #[command(subcommand)]
        command: ssh::SshCommand,
    },
    /// Install and manage the Linux systemd service that runs this machine's daemon.
    Service {
        #[command(subcommand)]
        command: service::ServiceCommand,
    },
    /// Clear a Hosted Computer's working directory.
    Reset {
        /// The Hosted Computer identifier or exact name.
        computer: String,
    },
    /// Revoke a Local Computer's credential and disconnect its daemon.
    Revoke {
        /// The Local Computer identifier or exact name.
        computer: String,
    },
    /// Delete a Computer you own, with its stored credential.
    ///
    /// A Computer with Bots on it cannot be deleted, and an SSH Computer
    /// waits until no Bot Grant and no Run sees it. Revoke a Local Computer
    /// instead to keep its record.
    Delete {
        /// The Computer identifier or exact name.
        computer: String,
        /// Delete without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Let one of your Bots use one of your Computers beside its Home Computer.
    Grant {
        /// The Computer the Bot may use (id or exact name).
        computer: String,
        /// The Bot that may use it (id or exact name).
        bot: String,
    },
    /// Revoke a Bot's use of one of your Computers.
    Ungrant {
        /// The Computer the Bot may no longer use (id or exact name).
        computer: String,
        /// The Bot that may no longer use it (id or exact name).
        bot: String,
    },
    /// Wake a worker-backed Hosted Computer.
    Wake {
        /// The Hosted Computer identifier or exact name.
        computer: String,
    },
    /// Put an idle worker-backed Hosted Computer to sleep.
    Stop {
        /// The Hosted Computer identifier or exact name.
        computer: String,
    },
    /// Inspect and stop Hosted Computers across the Space (Owner or Admin).
    Admin {
        #[command(subcommand)]
        command: ComputerAdminCommand,
    },
    /// Release a screen or decline a waiting screen control request.
    Control {
        #[command(subcommand)]
        command: ControlCommand,
    },
    /// List, read, or stop a Computer's background processes.
    Process {
        #[command(subcommand)]
        command: ProcessCommand,
    },
    /// Configure the MCP servers this machine's own Bots may use.
    ///
    /// These servers run on this machine as its owner's local software and
    /// never receive a Space Vault credential. The owner can change them on
    /// this machine or from the Computer's Settings; the daemon still writes
    /// the configuration file, and the Space lists and calls the servers over
    /// the Computer channel.
    Mcp {
        /// Read and write `mcp.json` in this Computer home directory.
        #[arg(long, global = true, value_name = "DIR")]
        computer_home: Option<std::path::PathBuf>,
        /// Use the Neha desktop app's Computer home directory.
        #[arg(long, global = true)]
        desktop: bool,
        #[command(subcommand)]
        command: mcp::McpCommand,
    },
    /// List the Computers you own.
    List {
        /// Print the Computer list as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Pairing-table operations the desktop shell drives.
#[derive(Subcommand)]
pub(super) enum PairingsCommand {
    /// Apply one pairing edit under the machine's pairing lock.
    #[command(hide = true)]
    Apply {
        #[arg(long, value_enum)]
        operation: PairingOperation,
        /// The stable Space key the edit names.
        #[arg(long)]
        space: String,
        /// The Space origin now serving that key; a remove-if needs none.
        #[arg(long)]
        space_url: Option<String>,
        /// The Computer id an upsert records, or the one a remove-if must find.
        #[arg(long)]
        computer: Option<Id>,
        /// The working directory an upsert records, or the old one a migrate moves.
        #[arg(long = "working-dir", alias = "workspace")]
        workspace: Option<std::path::PathBuf>,
        /// The old loopback key a migrate moves.
        #[arg(long)]
        from_key: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(super) enum PairingOperation {
    Upsert,
    Refresh,
    Migrate,
    RemoveIf,
}

#[derive(Subcommand)]
pub(super) enum ControlCommand {
    /// Release the screen of a Bot you control.
    Release {
        /// The Bot whose screen you control.
        bot: Id,
    },
    /// Decline a waiting screen control request so the Bot continues on its own.
    Decline {
        /// The waiting run identifier.
        run: Id,
        /// The control request identifier (auto-detected from the waiting run when omitted).
        #[arg(long)]
        request: Option<Id>,
        /// Print the Space's decision as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Space-wide Hosted Computer operations for the Space Owner or an Admin.
#[derive(Subcommand)]
pub(super) enum ComputerAdminCommand {
    /// List every Hosted Computer in the Space.
    List {
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stop any Hosted Computer's worker in the Space.
    Stop {
        /// The Hosted Computer identifier.
        computer: Id,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Background-process operations under `neha computer process`.
#[derive(Subcommand)]
pub(super) enum ProcessCommand {
    /// List the background processes you may see.
    List {
        /// Only processes on this Computer.
        #[arg(long)]
        computer: Option<Id>,
        /// Only processes in this Chat or Group.
        #[arg(long)]
        chat: Option<Id>,
        /// Only processes in this Group Thread; pass its Group with --chat.
        #[arg(long)]
        thread: Option<Id>,
        /// List ended processes started before this instant (from the previous
        /// page's last ended row).
        #[arg(long = "before-started-at", value_name = "TIME")]
        before_started_at: Option<neha::time::Timestamp>,
        /// The session id that breaks a tie at --before-started-at.
        #[arg(
            long = "before-session",
            value_name = "SESSION",
            requires = "before_started_at"
        )]
        before_session: Option<String>,
        /// Print the full result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Read one background process's terminal screen or output stream.
    ///
    /// Without --screen or --stream, a process that runs a terminal reads its
    /// screen and one that runs over pipes reads its output stream.
    Show {
        /// The Computer that runs the session.
        computer: Id,
        /// The Computer's session id.
        session_id: String,
        /// Render the terminal screen; refused for a process that runs over
        /// pipes.
        #[arg(long, conflicts_with = "stream")]
        screen: bool,
        /// Read the raw stdout and stderr stream.
        #[arg(long)]
        stream: bool,
        /// Print the full snapshot as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Stop one background process.
    Stop {
        /// The Computer that runs the session.
        computer: Id,
        /// The Computer's session id.
        session_id: String,
    },
}

/// Mints one self-hosted direct Computer connect code for another machine.
async fn direct_pair_token(name: Option<&str>, json: bool) -> Result<()> {
    if name.is_some() {
        bail!(
            "--name applies to a one-time pairing token; the machine names the Computer it \
             creates when it redeems a direct code"
        );
    }
    // A CLI signed in through direct access reaches its Host Session through
    // the local bridge. `neha computer` skips the startup bridge, so install it
    // here before asking the Space for a code.
    if crate::host::HostCredential::load().is_ok_and(|credential| credential.direct.is_some()) {
        crate::direct::bootstrap_saved_credential()
            .await
            .context("the local bridge could not start")?;
    }
    let credential = crate::host::HostCredential::load()?;
    let issued = crate::host::direct_pair(&credential, true)
        .await
        .context("cannot create a direct pairing code")?;
    if issued.code.trim().is_empty() {
        bail!("the Space answered with an empty direct pairing code");
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "code": issued.code,
                "expires_in": issued.expires_in,
            }))?
        );
    } else {
        println!(
            "Direct pairing code (expires in {} minutes; works once):",
            issued.expires_in.div_ceil(60)
        );
        println!("  {}", issued.code);
        println!();
        println!("On the machine you want to add, run:");
        println!("  neha computer pair --connect");
        println!(
            "and paste the code when asked, or pipe it to `neha computer pair --connect-stdin`."
        );
    }
    Ok(())
}

pub(super) async fn run(command: ComputerCommand) -> Result<()> {
    match command {
        ComputerCommand::Pair {
            space,
            pairing_code,
            connect,
            connect_stdin,
            ticket_file,
            workspace,
            yes,
            install_service,
        } => {
            if install_service {
                service::check_install_supported()?;
            }
            let paired = computer_runtime::pair(
                space,
                pairing_code,
                connect,
                connect_stdin,
                ticket_file,
                workspace,
                yes,
                !install_service,
            )
            .await?;
            if install_service && paired {
                service::run(service::ServiceCommand::Install {
                    space: None,
                    workspace: None,
                    system: false,
                })
                .context(
                    "pairing succeeded and was saved, but installing the systemd service failed; \
                     run `neha computer run` in the foreground or retry \
                     `neha computer service install`",
                )?;
            }
        }
        ComputerCommand::PairToken { name, json, direct } => {
            if direct {
                direct_pair_token(name.as_deref(), json).await?;
            } else {
                let credential = Credential::load()?;
                let issued = client::create_pair_token(&credential, name.as_deref())
                    .await
                    .context("cannot create a pairing token")?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "token": issued.token,
                            "expires_in": issued.expires_in,
                        }))?
                    );
                } else {
                    println!(
                        "Pairing token (expires in {} minutes; works once):",
                        issued.expires_in.div_ceil(60)
                    );
                    println!("  {}", issued.token);
                    println!();
                    println!("On the machine you want to add, run:");
                    println!(
                        "  neha computer pair --connect --space {}",
                        credential.url.trim_end_matches('/')
                    );
                    println!("and paste the token when asked.");
                }
            }
        }
        ComputerCommand::Run {
            space,
            workspace,
            max_background_processes,
        } => {
            computer_runtime::run(space, workspace, max_background_processes).await?;
        }
        ComputerCommand::PrepareOffice { json, force } => {
            tokio::task::spawn_blocking(move || prepare_office::run(json, force))
                .await
                .context("the office runtime preparation could not finish")??;
        }
        ComputerCommand::Pairings { json, command } => match command {
            Some(PairingsCommand::Apply {
                operation,
                space,
                space_url,
                computer,
                workspace,
                from_key,
            }) => {
                if json {
                    bail!("--json lists pairings; it does not combine with apply");
                }
                computer_runtime::pairings_apply(computer_runtime::PairingApply {
                    operation: match operation {
                        PairingOperation::Upsert => computer_runtime::PairingOperation::Upsert,
                        PairingOperation::Refresh => computer_runtime::PairingOperation::Refresh,
                        PairingOperation::Migrate => computer_runtime::PairingOperation::Migrate,
                        PairingOperation::RemoveIf => computer_runtime::PairingOperation::RemoveIf,
                    },
                    space_key: space,
                    space_url,
                    computer: computer.map(|computer| computer.to_string()),
                    workspace,
                    from_key,
                })?;
            }
            None if json => computer_runtime::pairings_json()?,
            None => computer_runtime::pairings()?,
        },
        ComputerCommand::Unpair { space } => computer_runtime::unpair(&space)?,
        ComputerCommand::Worker => neha_computer_daemon::daemon::worker().await?,
        ComputerCommand::ProbeScreen
        | ComputerCommand::CaptureScreen
        | ComputerCommand::PickDesktop => {
            unreachable!("synchronous helper")
        }
        ComputerCommand::Add { code } => {
            let credential = Credential::load()?;
            let computer: ComputerView = client::command_typed(
                &credential,
                CommandCall::ComputerAdd {
                    code,
                    grant_primary: None,
                },
            )
            .await?;
            let id = computer.id;
            println!("Added Computer {id} ({}).", computer.kind);
            println!("  Working directory: {}", computer.working_dir);
            println!("Create a Bot on it with: neha bot create <name> --computer {id}");
        }
        ComputerCommand::Create {
            name,
            shared,
            exclusive,
        } => {
            let credential = Credential::load()?;
            if shared && exclusive {
                bail!("a Computer create names at most one of --shared or --exclusive");
            }
            let sharing = if shared {
                ComputerSharing::Shared
            } else {
                ComputerSharing::Exclusive
            };
            let result: ComputerView = client::command_typed(
                &credential,
                CommandCall::ComputerCreate(ComputerCreate { name, sharing }),
            )
            .await?;
            println!(
                "Created Computer {} ({}, {}).",
                result.id,
                result.name,
                result.sharing.as_str()
            );
            println!("  Working directory: {}", result.working_dir);
        }
        ComputerCommand::Rename {
            computer,
            name,
            json,
        } => {
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            let result: ComputerView =
                client::command_typed(&credential, CommandCall::ComputerRename { computer, name })
                    .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!(
                    "Renamed Computer {} to {}.",
                    result.id,
                    escape_text(&result.name)
                );
            }
        }
        ComputerCommand::Update {
            computer,
            shared,
            exclusive,
            workspace,
            screen_geometry,
            max_background_processes,
        } => {
            if shared && exclusive {
                bail!("a Computer update names at most one of --shared or --exclusive");
            }
            if !shared
                && !exclusive
                && screen_geometry.is_none()
                && workspace.is_none()
                && max_background_processes.is_none()
            {
                bail!(
                    "a Computer update names --shared, --exclusive, --working-dir, --screen-geometry, or --max-background-processes"
                );
            }
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            let sharing = if shared {
                Some(ComputerSharing::Shared)
            } else if exclusive {
                Some(ComputerSharing::Exclusive)
            } else {
                None
            };
            let requested_geometry = screen_geometry.is_some();
            let screen_geometry = screen_geometry.map(ScreenGeometry::from);
            let workspace_requested = workspace.is_some();
            let limit_requested = max_background_processes;
            let max_background_processes = limit_requested.map(|limit| limit as u32);
            let result: ComputerView = client::command_typed(
                &credential,
                CommandCall::ComputerUpdate(ComputerUpdate {
                    computer,
                    sharing,
                    working_dir: workspace,
                    screen_geometry,
                    max_background_processes,
                }),
            )
            .await?;
            println!(
                "Computer {} ({}) is now {}.",
                result.id,
                result.name,
                result.sharing.as_str()
            );
            if workspace_requested {
                if result.working_dir.is_empty() {
                    println!("  Working directory: none");
                } else {
                    println!("  Working directory: {}", escape_text(&result.working_dir));
                }
            }
            if requested_geometry && let Some(geometry) = result.screen_geometry {
                let label = match geometry {
                    ScreenGeometry::Standard => "standard (1280×800)",
                    ScreenGeometry::Hd => "hd (1920×1080)",
                };
                println!("  Screen resolution: {label}");
            }
            if limit_requested.is_some()
                && let Some(limit) = result.max_background_processes
            {
                println!("  Background process limit: {limit}");
            }
        }
        ComputerCommand::Policy { computer, policy } => {
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            let result: ComputerView = client::command_typed(
                &credential,
                CommandCall::ComputerExecutionPolicySet {
                    computer,
                    policy: policy.into(),
                },
            )
            .await?;
            let policy = result
                .execution_policy
                .unwrap_or(LocalExecutionPolicy::AskFirst);
            println!(
                "Computer {} ({}) now runs your Bots with policy {}.",
                result.id,
                result.name,
                policy.as_str()
            );
        }
        ComputerCommand::Apps { command } => {
            let credential = Credential::load()?;
            match command {
                AppsCommand::List { computer, json } => {
                    let computer = resolve_computer(&credential, &computer).await?;
                    let view = load_computer_view(&credential, computer).await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&apps_list_json(&view))?);
                    } else {
                        print!("{}", apps_list_text(&view));
                    }
                }
                AppsCommand::Revoke { computer, app_id } => {
                    let computer = resolve_computer(&credential, &computer).await?;
                    let result: ComputerView = client::command_typed(
                        &credential,
                        CommandCall::ComputerAppGrantRevoke {
                            computer,
                            app_id: app_id.clone(),
                        },
                    )
                    .await?;
                    println!(
                        "Revoked application {} on Computer {} ({}).",
                        escape_text(&app_id),
                        result.id,
                        escape_text(&result.name)
                    );
                }
                AppsCommand::Foreground {
                    computer,
                    ask,
                    allow,
                } => {
                    if ask == allow {
                        bail!("computer apps foreground needs exactly one of --ask or --allow");
                    }
                    let computer = resolve_computer(&credential, &computer).await?;
                    let result: ComputerView = client::command_typed(
                        &credential,
                        CommandCall::ComputerAppForegroundPolicySet {
                            computer,
                            require_foreground_consent: ask,
                        },
                    )
                    .await?;
                    println!(
                        "Computer {} ({}) will {} before an allowed application comes to the foreground.",
                        result.id,
                        escape_text(&result.name),
                        if ask { "ask" } else { "not ask" }
                    );
                }
            }
        }
        ComputerCommand::Ssh { command } => ssh::run(command).await?,
        ComputerCommand::Service { command } => service::run(command)?,
        ComputerCommand::Reset { computer } => {
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            let result: ComputerResetResult =
                client::command_typed(&credential, CommandCall::ComputerReset { computer }).await?;
            println!("Reset Computer {} ({}).", result.computer, result.kind);
        }
        ComputerCommand::Revoke { computer } => {
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            let result: ComputerView =
                client::command_typed(&credential, CommandCall::ComputerRevoke { computer })
                    .await?;
            let id = result.id;
            println!(
                "Revoked Computer {id}. Its daemon stops and the record stays offline; pair it again to use it."
            );
        }
        ComputerCommand::Delete { computer, yes } => {
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            confirm_destructive(yes, &format!("Delete Computer {computer}?"))?;
            let result: ComputerDeleteResult =
                client::command_typed(&credential, CommandCall::ComputerDelete { computer })
                    .await?;
            println!("Deleted Computer {}.", result.computer);
        }
        ComputerCommand::Grant { computer, bot } => {
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            let bot = resolve_bot(&credential, &bot).await?;
            let result: ComputerGrantResult =
                client::command_typed(&credential, CommandCall::ComputerGrantAdd { computer, bot })
                    .await?;
            println!(
                "Granted Bot {bot} use of Computer {} ({}). It acts there only in your own private Chat.",
                result.computer.id,
                escape_text(&result.computer.name)
            );
        }
        ComputerCommand::Ungrant { computer, bot } => {
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            let bot = resolve_bot(&credential, &bot).await?;
            let result: ComputerGrantResult = client::command_typed(
                &credential,
                CommandCall::ComputerGrantRemove { computer, bot },
            )
            .await?;
            println!(
                "Revoked Bot {bot}'s use of Computer {} ({}).",
                result.computer.id,
                escape_text(&result.computer.name)
            );
        }
        ComputerCommand::Wake { computer } => {
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            let result: ComputerMachineResult =
                client::command_typed(&credential, CommandCall::ComputerWake { computer }).await?;
            let view = &result.computer;
            println!(
                "Woke Computer {computer} ({}): {}.",
                escape_text(&view.name),
                computer_phase(view)
            );
        }
        ComputerCommand::Stop { computer } => {
            let credential = Credential::load()?;
            let computer = resolve_computer(&credential, &computer).await?;
            let result: ComputerMachineResult =
                client::command_typed(&credential, CommandCall::ComputerStop { computer }).await?;
            let view = &result.computer;
            println!(
                "Stopped Computer {computer} ({}): {}.",
                escape_text(&view.name),
                computer_phase(view)
            );
        }
        ComputerCommand::Admin { command } => {
            let credential = Credential::load()?;
            match command {
                ComputerAdminCommand::List { json } => {
                    let result: ComputerAdminInventory =
                        client::command_typed(&credential, CommandCall::ComputerAdminInventory)
                            .await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&result)?);
                    } else {
                        for row in computer_admin_rows(&result.computers) {
                            println!("{row}");
                        }
                    }
                }
                ComputerAdminCommand::Stop { computer, json } => {
                    let result: ComputerMachineResult = client::command_typed(
                        &credential,
                        CommandCall::ComputerAdminStop { computer },
                    )
                    .await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&result)?);
                    } else {
                        let view = &result.computer;
                        println!(
                            "Stopped Computer {computer} ({}): {}.",
                            escape_text(&view.name),
                            computer_phase(view)
                        );
                    }
                }
            }
        }
        ComputerCommand::Control {
            command: ControlCommand::Release { bot },
        } => {
            let credential = Credential::load()?;
            let result: ControlReleaseResult =
                client::command_typed(&credential, CommandCall::ControlRelease { bot }).await?;
            println!("{}", control_release_line(&result));
        }
        ComputerCommand::Control {
            command: ControlCommand::Decline { run, request, json },
        } => {
            super::run::control(super::run::ControlCommand::Decline { run, request, json }).await?;
        }
        ComputerCommand::Process { command } => {
            let credential = Credential::load()?;
            match command {
                ProcessCommand::List {
                    computer,
                    chat,
                    thread,
                    before_started_at,
                    before_session,
                    json,
                } => {
                    if before_started_at.is_some() != before_session.is_some() {
                        bail!("--before-started-at and --before-session travel together");
                    }
                    let mut result: BackgroundProcessListResult = client::command_typed(
                        &credential,
                        CommandCall::BackgroundProcessList(BackgroundProcessList {
                            chat,
                            thread,
                            computer,
                            session: None,
                            before_started_at,
                            before_session,
                        }),
                    )
                    .await?;
                    // The Space already omits these fields for a redacted row;
                    // clear them here too, so one response regression cannot
                    // leak another User's Conversation, command, or path.
                    redact_process_list(&mut result);
                    if json {
                        println!("{}", serde_json::to_string_pretty(&result)?);
                    } else {
                        print!("{}", process_list_text(&result));
                        let ended: Vec<&BackgroundProcessItem> = result
                            .sessions
                            .iter()
                            .filter(|item| item.status == BackgroundProcessStatus::Exited)
                            .collect();
                        if ended.len() >= neha::surface::BACKGROUND_PROCESS_LIST_ENDED_LIMIT
                            && let Some(last) = ended.last()
                            && let Some(started_at) = last.started_at
                        {
                            println!(
                                "more ended processes available; pass --before-started-at {started_at} --before-session {}",
                                last.session_id
                            );
                        }
                    }
                }
                ProcessCommand::Show {
                    computer,
                    session_id,
                    screen,
                    stream,
                    json,
                } => {
                    let view = if stream {
                        BackgroundProcessView::Stream
                    } else if screen {
                        BackgroundProcessView::Screen
                    } else {
                        default_process_view(&credential, computer, &session_id).await?
                    };
                    let result: BackgroundProcessSnapshot = client::command_typed(
                        &credential,
                        CommandCall::BackgroundProcessInspect(BackgroundProcessInspect {
                            computer,
                            session_id,
                            view,
                        }),
                    )
                    .await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&result)?);
                    } else {
                        match view {
                            BackgroundProcessView::Stream => print_process_stream(&result)?,
                            BackgroundProcessView::Screen => print_process_screen(&result)?,
                            // No flag selects the conversation view, so a
                            // non-JSON read never answers one.
                            BackgroundProcessView::Conversation => {}
                        }
                    }
                }
                ProcessCommand::Stop {
                    computer,
                    session_id,
                } => {
                    let result: BackgroundProcessStopResult = client::command_typed(
                        &credential,
                        CommandCall::BackgroundProcessStop(BackgroundProcessStop {
                            computer,
                            session_id,
                        }),
                    )
                    .await?;
                    println!("Stop requested for {}.", result.session_id);
                }
            }
        }
        ComputerCommand::Mcp {
            computer_home,
            desktop,
            command,
        } => mcp::run(command, computer_home, desktop).await?,
        ComputerCommand::List { json } => {
            let credential = Credential::load()?;
            let result: Vec<ComputerView> =
                client::command_typed(&credential, CommandCall::ComputerList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            // The Space's rate and pause belong to the whole deployment, so
            // one capabilities read describes every row and the page footer.
            let capabilities: ComputerCapability =
                client::command_typed(&credential, CommandCall::ComputerCapabilities).await?;
            let rate = compute_rate(&capabilities);
            // A process-local Space runs its Hosted Computers inside this
            // process, so they have no Worker to be asleep, starting, or
            // awake; only a worker-backed Space shows a Worker phase.
            let worker_backed = worker_backed(&capabilities);
            let billed_in_credits = capabilities.compute_billed_in_credits.unwrap_or(false);
            let now = Timestamp::now().as_microseconds();
            for computer in &result {
                println!(
                    "{}",
                    computer_row_with_unit(computer, rate, now, worker_backed, billed_in_credits)?
                );
                for line in local_computer_lines(computer) {
                    println!("{line}");
                }
                if !computer.home_bots.is_empty() {
                    let ids: Vec<String> =
                        computer.home_bots.iter().map(ToString::to_string).collect();
                    println!("  home: {}", ids.join(", "));
                }
                if !computer.granted_bots.is_empty() {
                    let ids: Vec<String> = computer
                        .granted_bots
                        .iter()
                        .map(ToString::to_string)
                        .collect();
                    println!("  granted: {}", ids.join(", "));
                }
            }
            if let Some(footer) = hosted_compute_footer(&capabilities) {
                println!("{footer}");
            }
        }
    }

    Ok(())
}

/// Formats the one-line summary of a `computer control release` answer.
///
/// The Space says which of the two happened: a release gives the screen back,
/// and an accepted takeover nobody claimed is withdrawn because the release
/// names no screen to give back.
fn control_release_line(result: &ControlReleaseResult) -> String {
    let bot = result.bot;
    if result.action == "withdrawn" {
        format!("Withdrew the control request for Bot {bot}.")
    } else {
        format!("Released the screen of Bot {bot}.")
    }
}

/// Returns the extra lines a Local Computer's list row shows: its execution
/// policy.
///
/// A Hosted or SSH Computer has none, and an older Space that records no policy
/// is shown as the Ask once default a new Local Computer starts with.
fn local_computer_lines(view: &ComputerView) -> Vec<String> {
    if view.kind != "local" {
        return Vec::new();
    }
    let policy = view
        .execution_policy
        .unwrap_or(LocalExecutionPolicy::AskFirst);
    vec![format!("  Execution policy: {}", policy.as_str())]
}

/// Loads the owner's current Computer view after name resolution.
async fn load_computer_view(credential: &Credential, computer: Id) -> Result<ComputerView> {
    let computers: Vec<ComputerView> =
        client::command_typed(credential, CommandCall::ComputerList).await?;
    computers
        .into_iter()
        .find(|view| view.id == computer)
        .context("the Computer is no longer listed")
}

/// The status word one application grant shows in a terminal.
fn app_grant_status(allow_foreground: bool) -> &'static str {
    if allow_foreground {
        "foreground"
    } else {
        "background"
    }
}

/// The structured `apps list --json` answer, including the derived status.
fn apps_list_json(view: &ComputerView) -> Value {
    json!({
        "computer": view.id,
        "computer_name": view.name,
        "require_foreground_consent": view.require_foreground_consent.unwrap_or(true),
        "apps": view.app_grants.iter().map(|grant| json!({
            "app_id": grant.app_id,
            "app_name": grant.app_name,
            "status": app_grant_status(grant.allow_foreground),
            "allow_foreground": grant.allow_foreground,
            "granted_at": grant.granted_at.to_string(),
        })).collect::<Vec<_>>(),
    })
}

/// The human-readable `apps list` answer.
fn apps_list_text(view: &ComputerView) -> String {
    let policy_line = if view.require_foreground_consent.unwrap_or(true) {
        "Foreground policy: ask before switching\n"
    } else {
        "Foreground policy: allow without asking\n"
    };
    if view.app_grants.is_empty() {
        return format!(
            "No applications are allowed on Computer {} ({}).\n{policy_line}",
            view.id,
            escape_text(&view.name)
        );
    }
    let mut text = format!(
        "Allowed applications on Computer {} ({}):\n{policy_line}",
        view.id,
        escape_text(&view.name)
    );
    for grant in &view.app_grants {
        text.push_str(&format!(
            "  {} [{}] · {} · granted {}\n",
            escape_text(&grant.app_name),
            escape_text(&grant.app_id),
            app_grant_status(grant.allow_foreground),
            grant.granted_at
        ));
    }
    text
}

/// Formats one line per background process.
/// Clears the private fields of a row the reader may not inspect.
fn redact_process_list(result: &mut BackgroundProcessListResult) {
    for item in &mut result.sessions {
        if item.can_inspect {
            continue;
        }
        item.chat = None;
        item.thread = None;
        item.label = None;
        item.command = None;
        item.cwd = None;
        item.pty = None;
        item.watch_armed = None;
        item.agent_tool = None;
        item.agent_session_id = None;
        item.origin_message = None;
        item.ended_at = None;
        item.conversation_available = None;
        item.conversation_name = None;
    }
}

fn process_list_text(result: &BackgroundProcessListResult) -> String {
    if result.sessions.is_empty() {
        return "No background processes.\n".to_owned();
    }
    let mut text = String::new();
    for item in &result.sessions {
        text.push_str(&process_row(item));
        text.push('\n');
    }
    text
}

/// Formats one background process as a single line.
///
/// The Computer and Bot show their short ids, and an inspectable row shows the
/// label its starter gave or else the scrubbed command. A redacted row names
/// neither: its owner sees the resource, not another User's terminal or
/// command.
fn process_row(item: &BackgroundProcessItem) -> String {
    let detail = if item.can_inspect {
        item.label
            .as_deref()
            .or(item.command.as_deref())
            .map_or_else(|| "-".to_owned(), |text| format!("[{}]", escape_text(text)))
    } else {
        "[redacted]".to_owned()
    };
    let exit = item
        .exit_code
        .map_or_else(|| "exit -".to_owned(), |code| format!("exit {code}"));
    format!(
        "{}  {}  {}  {}  {detail}  {exit}  {}",
        escape_text(&item.session_id),
        short_id(item.computer),
        short_id(item.bot),
        process_status_word(item.status),
        process_capabilities(item),
    )
}

/// Returns the last eight characters of an identifier, the way the app marks
/// two Computers or Bots with the same name.
fn short_id(id: Id) -> String {
    let text = id.to_string();
    text[text.len() - 8..].to_owned()
}

/// Returns the word a row uses for one process status.
fn process_status_word(status: BackgroundProcessStatus) -> &'static str {
    match status {
        BackgroundProcessStatus::Running => "running",
        BackgroundProcessStatus::Exited => "exited",
    }
}

/// Returns what the caller may do with one process, for its row.
fn process_capabilities(item: &BackgroundProcessItem) -> &'static str {
    match (item.can_inspect, item.can_stop) {
        (true, true) => "inspect, stop",
        (true, false) => "inspect",
        (false, true) => "stop",
        (false, false) => "-",
    }
}

/// Returns the view `show` reads when the caller named none.
///
/// A process that runs a terminal has a rendered screen, while one that runs
/// over pipes has only its raw stream. The list names which shape the target
/// is, so an ordinary read never asks for a view the Computer cannot answer.
/// The lookup names the session, so an ended process older than the list's
/// window is still found. A session the lookup does not name falls back to the
/// screen; its answer tells the caller what is wrong instead of guessing twice.
async fn default_process_view(
    credential: &Credential,
    computer: Id,
    session_id: &str,
) -> Result<BackgroundProcessView> {
    let list: BackgroundProcessListResult = client::command_typed(
        credential,
        CommandCall::BackgroundProcessList(BackgroundProcessList {
            computer: Some(computer),
            session: Some(session_id.to_owned()),
            ..Default::default()
        }),
    )
    .await?;
    Ok(select_default_process_view(&list, session_id))
}

/// Chooses the default view for `computer process show` from a process listing.
fn select_default_process_view(
    list: &BackgroundProcessListResult,
    session_id: &str,
) -> BackgroundProcessView {
    let pty = list
        .sessions
        .iter()
        .find(|item| item.session_id == session_id && item.can_inspect)
        .and_then(|item| item.pty);
    if pty == Some(false) {
        BackgroundProcessView::Stream
    } else {
        BackgroundProcessView::Screen
    }
}

/// Prints one process's rendered terminal screen exactly as the Computer
/// rendered it.
fn print_process_screen(snapshot: &BackgroundProcessSnapshot) -> Result<()> {
    write_process_screen(&mut std::io::stdout().lock(), snapshot)
}

/// Writes one process's rendered terminal screen to `out`.
fn write_process_screen(
    out: &mut impl std::io::Write,
    snapshot: &BackgroundProcessSnapshot,
) -> Result<()> {
    let screen = snapshot.screen.as_ref().with_context(
        || "this background process has no terminal screen; pass --stream to read its output",
    )?;
    write!(out, "{}", screen.content)?;

    Ok(())
}

/// Prints one process's raw stream exactly, and names any loss or the end of
/// the retained output on stderr so stdout stays scriptable.
fn print_process_stream(snapshot: &BackgroundProcessSnapshot) -> Result<()> {
    write_process_stream(
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
        snapshot,
    )
}

/// Writes one process's raw stream to `out` and any truncation/end notes to `err`.
fn write_process_stream(
    out: &mut impl std::io::Write,
    err: &mut impl std::io::Write,
    snapshot: &BackgroundProcessSnapshot,
) -> Result<()> {
    let stream = snapshot
        .stream
        .as_ref()
        .context("the Space answered no stream for this background process")?;
    write!(out, "{}", stream.text)?;
    if stream.lost_bytes > 0 {
        writeln!(
            err,
            "note: the Computer dropped {} bytes before this output",
            stream.lost_bytes
        )?;
    }
    if stream.at_end {
        writeln!(err, "note: this is the end of the retained output")?;
    }

    Ok(())
}

/// Returns whether this Space runs worker-backed Hosted Computers, whose rows
/// carry a Worker phase.
fn worker_backed(capabilities: &ComputerCapability) -> bool {
    capabilities.compute_supported.unwrap_or(false) || capabilities.hosted_computers
}

/// Returns the rate every row shows, when this Space runs worker-backed
/// Hosted Computers that can be priced.
fn compute_rate(capabilities: &ComputerCapability) -> Option<u64> {
    worker_backed(capabilities).then(|| capabilities.compute_rate_micro_usd_per_hour.unwrap_or(0))
}

/// Returns the footer naming what Hosted Compute costs in this Space.
fn hosted_compute_footer(capabilities: &ComputerCapability) -> Option<String> {
    let rate = compute_rate(capabilities)?;
    let price = if capabilities.compute_billed_in_credits.unwrap_or(false) {
        format_compute_credits_price(rate)
    } else {
        format_compute_price(rate)
    };
    Some(if capabilities.compute_paused.unwrap_or(false) {
        format!("Hosted Compute: {price} (paused)")
    } else {
        format!("Hosted Compute: {price}")
    })
}

/// Renders one `computer list` row.
#[cfg(test)]
fn computer_row(
    view: &ComputerView,
    rate: Option<u64>,
    now_micros: i64,
    worker_backed: bool,
) -> Result<String> {
    computer_row_with_unit(view, rate, now_micros, worker_backed, false)
}

/// Renders one `computer list` row, formatting Hosted Compute rates in either
/// Credits/hr (multi-Space Hosted) or USD/hr (single-Space Hosted).
fn computer_row_with_unit(
    view: &ComputerView,
    rate: Option<u64>,
    now_micros: i64,
    worker_backed: bool,
    billed_in_credits: bool,
) -> Result<String> {
    let id = view.id;
    let mut name = view.name.clone();
    // Only a worker-backed Space has a Default Computer to point at: it is the
    // one the Space wakes and bills. A process-local Space Computer runs in
    // this process and names no Worker.
    if worker_backed && view.space {
        name.push_str(" [default]");
    }
    let kind = &view.kind;
    let sharing = view.sharing.as_str();
    // An SSH Computer has no Worker phase and no local Workspace on this
    // machine; its row names the endpoint it dials and its last connection
    // state, and marks a Computer that refuses actions that run or write.
    if kind == "ssh" {
        let mut row = format!(
            "{id}  {}  ssh  {sharing}  {}  {}",
            escape_text(&name),
            escape_text(&computer_state(view, now_micros, worker_backed)),
            escape_text(&ssh_endpoint(view))
        );
        if view.ssh.as_ref().is_some_and(|config| config.read_only) {
            row.push_str("  [read-only]");
        }
        return Ok(row);
    }
    // Only a worker-backed Hosted Computer is billed; a Local Computer is
    // never charged, so its row names no rate even while the deployment has
    // one.
    let rate = match rate.filter(|rate| *rate > 0) {
        Some(rate) if kind == "hosted" => format!(
            "  {}",
            if billed_in_credits {
                format_compute_credits_price(rate)
            } else {
                format_compute_price(rate)
            }
        ),
        _ => String::new(),
    };
    Ok(format!(
        "{id}  {}  {kind}  {sharing}  {}{rate}  {}",
        escape_text(&name),
        computer_state(view, now_micros, worker_backed),
        escape_text(&view.working_dir)
    ))
}

/// Returns the state a row shows.
///
/// A worker-backed Hosted Computer names its Worker phase in lower case, with
/// the time it has been awake and a drain it is serving. Every other Computer
/// has no Worker phase: it is simply online while its channel is up.
fn computer_state(view: &ComputerView, now_micros: i64, worker_backed: bool) -> String {
    if view.kind == "ssh" {
        return ssh_state(view);
    }
    if !worker_backed || view.kind != "hosted" {
        return if view.online {
            "online".to_owned()
        } else {
            "offline".to_owned()
        };
    }
    let phase = computer_phase(view);
    let mut state = match awake_seconds(view, now_micros) {
        Some(seconds) if phase == "awake" => format!("awake {}", format_duration(seconds)),
        _ => phase.to_owned(),
    };
    if view.draining_reason.is_some() {
        state.push_str(" · draining");
    }
    state
}

/// Returns the state word a row or a wake/stop answer names.
fn computer_phase(view: &ComputerView) -> String {
    if view.kind == "ssh" {
        return ssh_state(view);
    }
    if view.kind != "hosted" {
        return if view.online { "online" } else { "offline" }.to_owned();
    }
    if view.starting {
        "starting".to_owned()
    } else if view.start_failed == Some(true) && !view.online {
        "start failed".to_owned()
    } else if view.asleep {
        "asleep".to_owned()
    } else {
        "awake".to_owned()
    }
}

/// Formats one line per Hosted Computer in `neha computer admin list`.
fn computer_admin_rows(rows: &[ComputerAdminRow]) -> Vec<String> {
    rows.iter()
        .map(|row| {
            let state = if row.starting {
                "starting"
            } else if row.start_failed == Some(true) && !row.online {
                "start failed"
            } else if row.asleep {
                "asleep"
            } else if row.online {
                "awake"
            } else {
                "offline"
            };
            let space_tag = if row.space { "  space" } else { "" };
            format!(
                "{}  {}  owner {} ({})  {state}{space_tag}  {} bot(s)",
                row.id,
                escape_text(&row.name),
                escape_text(&row.owner_name),
                row.owner,
                row.bots.len()
            )
        })
        .collect()
}

/// Returns the connection state an SSH Computer's row shows.
fn ssh_state(view: &ComputerView) -> String {
    match &view.ssh_status {
        Some(SshStatus::Ready) => "Ready".to_owned(),
        Some(SshStatus::Connected) => "Connected".to_owned(),
        Some(SshStatus::Unreachable(reason)) => {
            format!("Unreachable: {}", one_line(reason))
        }
        // A Space from before the last connect attempt reports no status; the
        // row falls back to whether the Computer is online.
        None => {
            if view.online {
                "online".to_owned()
            } else {
                "offline".to_owned()
            }
        }
    }
}

/// Returns the endpoint an SSH Computer dials.
fn ssh_endpoint(view: &ComputerView) -> String {
    view.ssh.as_ref().map_or_else(
        || "unknown host".to_owned(),
        |config| ssh::Target::from_config(config).to_string(),
    )
}

/// Returns one line of a reason, capped so a row stays readable.
fn one_line(reason: &str) -> String {
    /// The longest reason a row shows, in characters.
    const LIMIT: usize = 120;

    let joined = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= LIMIT {
        joined
    } else {
        let mut shortened: String = joined.chars().take(LIMIT - 1).collect();
        shortened.push('…');
        shortened
    }
}

/// Returns how many whole seconds one Hosted Computer has been awake, when the
/// Space says when it woke.
fn awake_seconds(view: &ComputerView, now_micros: i64) -> Option<u64> {
    let since = view.awake_since?;
    let elapsed = now_micros.saturating_sub(since.as_microseconds());
    Some(u64::try_from(elapsed / 1_000_000).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::folder::PathStyle;
    use neha::id::Id;
    use neha::record::{ComputerSharing, SshAuthKind, SshComputerConfig};
    use neha::surface::{BackgroundProcessItem, BackgroundProcessStatus};
    use neha::time::Timestamp;
    use neha_record::state::{ComputerView, SshStatus};
    use neha_space_api::responses::ComputerCapability;
    use serde_json::json;

    use super::{
        ComputerCommand, LocalExecutionPolicy, ProcessCommand, computer_phase, computer_row,
        hosted_compute_footer, local_computer_lines, process_list_text, process_row,
    };
    use crate::cli::{Cli, Top};

    /// The instant a test's rows are rendered at.
    const NOW: i64 = 1_800_000_000_000_000;

    /// One Computer with every field a row reads, in the given state.
    fn computer(kind: &str, name: &str) -> ComputerView {
        ComputerView {
            id: Id::new(),
            owner: Id::new(),
            kind: kind.to_owned(),
            online: true,
            working_dir: if kind == "hosted" {
                "/var/neha/workspaces/one".to_owned()
            } else {
                "/home/ada/neha".to_owned()
            },
            name: name.to_owned(),
            sharing: ComputerSharing::Shared,
            screen_geometry: None,
            space: kind == "hosted",
            paired: None,
            screen: false,
            supports_local_viewing: false,
            supports_local_control: false,
            screen_viewers: None,
            app_control: false,
            permissions: Vec::new(),
            mcp_servers: None,
            mcp_error: None,
            asleep: false,
            starting: false,
            queued: None,
            start_failed: None,
            restoring: None,
            awake_since: None,
            draining_reason: None,
            supports_grants: true,
            supports_full_access: true,
            supports_cwd: true,
            execution_policy: None,
            app_grants: Vec::new(),
            require_foreground_consent: None,
            update_policy: None,
            path_style: PathStyle::Posix,
            sandboxed: None,
            granted_bots: Vec::new(),
            home_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
            update_status: None,
            update_target_version: None,
            update_target_build_id: None,
            update_capability: None,
            missing_capabilities: None,
            update_progress: None,
            max_background_processes: None,
            max_background_processes_pinned: None,
            desktop_auto_install: None,
        }
    }

    /// One Hosted Computer with the worker phase and wake time a row reads.
    fn hosted(asleep: bool, starting: bool, awake_seconds: Option<i64>) -> ComputerView {
        let mut view = computer("hosted", "Space Computer");
        view.online = !asleep && !starting;
        view.asleep = asleep;
        view.starting = starting;
        if let Some(seconds) = awake_seconds
            && let Some(since) = Timestamp::from_microseconds(NOW - seconds * 1_000_000)
        {
            view.awake_since = Some(since);
        }
        view
    }

    /// One SSH Computer with the endpoint and connection state a row reads.
    fn ssh_computer(
        host: &str,
        port: u16,
        status: Option<SshStatus>,
        read_only: bool,
    ) -> ComputerView {
        let mut view = computer("ssh", "Build Box");
        view.ssh = Some(SshComputerConfig {
            host: host.to_owned(),
            port,
            username: "ada".to_owned(),
            host_key_fingerprint: "SHA256:abc".to_owned(),
            auth_kind: SshAuthKind::PrivateKey,
            read_only,
        });
        view.ssh_status = status;
        view
    }

    /// One capabilities answer for the footer.
    fn capability(
        hosted_computers: bool,
        rate: Option<u64>,
        paused: Option<bool>,
    ) -> ComputerCapability {
        ComputerCapability {
            hosted_computers,
            limit: 1,
            used: 0,
            space_limit: 1,
            space_used: 0,
            always_on: false,
            max_hosted_computers_per_user: None,
            max_hosted_computers_per_space: None,
            compute_supported: None,
            compute_rate_micro_usd_per_hour: rate,
            compute_billed_in_credits: None,
            compute_paused: paused,
        }
    }

    #[test]
    fn a_default_worker_hosted_row_names_its_runtime_and_rate() {
        let row = computer_row(
            &hosted(false, false, Some(14 * 60)),
            Some(60_000),
            NOW,
            true,
        )
        .expect("a Computer row");

        assert!(row.contains("Space Computer [default]"), "{row}");
        assert!(row.contains("  hosted  shared  "), "{row}");
        assert!(row.contains("  awake 14m  "), "{row}");
        assert!(row.contains("$0.06/hr"), "{row}");
    }

    #[test]
    fn a_worker_hosted_row_names_each_phase() {
        let asleep = computer_row(&hosted(true, false, None), None, NOW, true).expect("a row");
        assert!(asleep.contains("  asleep  "), "{asleep}");

        let starting = computer_row(&hosted(false, true, None), None, NOW, true).expect("a row");
        assert!(starting.contains("  starting  "), "{starting}");

        let awake = computer_row(&hosted(false, false, None), None, NOW, true).expect("a row");
        assert!(awake.contains("  awake  "), "{awake}");

        let mut failed_view = hosted(true, false, None);
        failed_view.start_failed = Some(true);
        let failed = computer_row(&failed_view, None, NOW, true).expect("a row");
        assert!(failed.contains("  start failed  "), "{failed}");
    }

    #[test]
    fn a_draining_worker_says_it_is_draining() {
        let mut view = hosted(false, false, Some(60));
        view.draining_reason = Some("monthly limit reached".to_owned());

        let row = computer_row(&view, None, NOW, true).expect("a row");
        assert!(row.contains("  awake 1m · draining  "), "{row}");
    }

    #[test]
    fn a_process_local_hosted_row_is_online_without_a_default_marker() {
        // A process-local Space Computer has no Worker to be awake or asleep,
        // and no Default Computer marker that would suggest one.
        let row = computer_row(&hosted(false, false, None), None, NOW, false).expect("a row");
        assert!(row.contains("  online  "), "{row}");
        assert!(!row.contains("[default]"), "{row}");
        assert!(!row.contains("awake"), "{row}");
        assert!(!row.contains("asleep"), "{row}");

        let mut offline = hosted(false, false, None);
        offline.online = false;
        let row = computer_row(&offline, None, NOW, false).expect("a row");
        assert!(row.contains("  offline  "), "{row}");
    }

    #[test]
    fn a_local_row_keeps_its_online_word_and_never_names_a_rate() {
        let mut view = computer("local", "Laptop");
        view.space = false;
        view.sharing = ComputerSharing::Exclusive;

        let row = computer_row(&view, Some(60_000), NOW, true).expect("a Computer row");
        assert!(row.contains("  online  "), "{row}");
        assert!(!row.contains("$0.06/hr"), "{row}");
        assert!(!row.contains("[default]"), "{row}");

        let hosted_credits = super::computer_row_with_unit(
            &hosted(false, false, None),
            Some(60_000),
            NOW,
            true,
            true,
        )
        .expect("a multi-Space hosted Computer row");
        assert!(hosted_credits.contains("60 credits/hr"), "{hosted_credits}");
        assert!(!hosted_credits.contains("$0.06/hr"), "{hosted_credits}");

        let mut offline = view.clone();
        offline.online = false;
        let row = computer_row(&offline, None, NOW, true).expect("a Computer row");
        assert!(row.contains("  offline  "), "{row}");
    }

    #[test]
    fn a_local_row_lists_its_execution_policy() {
        let mut view = computer("local", "Laptop");
        view.space = false;
        view.execution_policy = Some(LocalExecutionPolicy::AskEvery);
        assert_eq!(
            local_computer_lines(&view),
            vec!["  Execution policy: ask_every".to_owned()]
        );

        let defaulted = computer("local", "Laptop");
        assert_eq!(
            local_computer_lines(&defaulted),
            vec!["  Execution policy: ask_first".to_owned()],
            "an older Space with no recorded policy shows the Ask once default"
        );

        assert!(local_computer_lines(&hosted(false, false, None)).is_empty());
        assert!(
            local_computer_lines(&ssh_computer(
                "build.example.com",
                2222,
                Some(SshStatus::Ready),
                false,
            ))
            .is_empty()
        );
    }

    #[test]
    fn an_ssh_row_names_its_endpoint_state_and_read_only_mark() {
        let ready = ssh_computer("build.example.com", 2222, Some(SshStatus::Ready), true);
        let row = computer_row(&ready, None, NOW, true).expect("a row");
        assert!(
            row.contains("  ssh  shared  Ready  ada@build.example.com:2222  [read-only]"),
            "{row}"
        );
        assert_eq!(computer_phase(&ready), "Ready");

        let connected = ssh_computer("build.example.com", 2222, Some(SshStatus::Connected), false);
        let row = computer_row(&connected, None, NOW, true).expect("a row");
        assert!(
            row.contains("  Connected  ada@build.example.com:2222"),
            "{row}"
        );
        assert_eq!(computer_phase(&connected), "Connected");
        assert!(!row.contains("[read-only]"), "{row}");

        // A reason with a line break stays on the row's one line.
        let unreachable = ssh_computer(
            "build.example.com",
            2222,
            Some(SshStatus::Unreachable(
                "connection refused\nretry later".to_owned(),
            )),
            false,
        );
        let row = computer_row(&unreachable, None, NOW, true).expect("a row");
        assert!(
            row.contains("  Unreachable: connection refused retry later  "),
            "{row}"
        );
        assert_eq!(
            computer_phase(&unreachable),
            "Unreachable: connection refused retry later"
        );

        let ipv6 = ssh_computer("::1", 22, Some(SshStatus::Ready), false);
        let row = computer_row(&ipv6, None, NOW, false).expect("a row");
        assert!(row.contains("  Ready  ada@[::1]:22"), "{row}");
    }

    #[test]
    fn a_footer_names_the_rate_free_or_paused() {
        assert_eq!(
            hosted_compute_footer(&capability(true, Some(60_000), None)).as_deref(),
            Some("Hosted Compute: $0.06/hr")
        );
        assert_eq!(
            hosted_compute_footer(&capability(true, Some(0), None)).as_deref(),
            Some("Hosted Compute: Free ($0/hr)")
        );
        assert_eq!(
            hosted_compute_footer(&capability(true, Some(60_000), Some(true))).as_deref(),
            Some("Hosted Compute: $0.06/hr (paused)")
        );
        // A Space with no worker-backed Desktops runs no billed compute.
        assert_eq!(
            hosted_compute_footer(&capability(false, Some(60_000), None)),
            None
        );
    }

    #[test]
    fn the_computer_grant_commands_parse() {
        let computer = Id::new();
        let bot = Id::new();
        let computer_text = computer.to_string();
        let bot_text = bot.to_string();
        match Cli::try_parse_from([
            "neha",
            "computer",
            "grant",
            computer_text.as_str(),
            bot_text.as_str(),
        ])
        .unwrap()
        .command
        {
            Top::Computer {
                command:
                    ComputerCommand::Grant {
                        computer: shown,
                        bot: shown_bot,
                    },
            } => {
                assert_eq!(shown, computer_text);
                assert_eq!(shown_bot, bot_text);
            }
            _ => panic!("computer grant did not parse"),
        }
        match Cli::try_parse_from([
            "neha",
            "computer",
            "ungrant",
            computer_text.as_str(),
            bot_text.as_str(),
        ])
        .unwrap()
        .command
        {
            Top::Computer {
                command:
                    ComputerCommand::Ungrant {
                        computer: shown,
                        bot: shown_bot,
                    },
            } => {
                assert_eq!(shown, computer_text);
                assert_eq!(shown_bot, bot_text);
            }
            _ => panic!("computer ungrant did not parse"),
        }
    }

    /// One background process a row reads, with every field a full row shows.
    fn process() -> BackgroundProcessItem {
        BackgroundProcessItem {
            session_id: "session-1".to_owned(),
            computer: Id::new(),
            bot: Id::new(),
            bot_name: None,
            conversation_name: None,
            status: BackgroundProcessStatus::Running,
            started_at: None,
            exit_code: None,
            can_inspect: true,
            can_stop: true,
            chat: Some(Id::new()),
            thread: None,
            label: Some("dev server".to_owned()),
            command: Some("npm run dev".to_owned()),
            cwd: Some("/home/ada/app".to_owned()),
            pty: Some(true),
            watch_armed: Some(false),
            notify_on_exit: Some(true),
            agent_tool: None,
            agent_session_id: None,
            origin_message: None,
            ended_at: None,
            conversation_available: None,
        }
    }

    #[test]
    fn the_process_commands_parse_their_filters_and_view() {
        let computer = Id::new();
        let chat = Id::new();
        let thread = Id::new();
        let computer_text = computer.to_string();
        let chat_text = chat.to_string();
        let thread_text = thread.to_string();
        match Cli::try_parse_from([
            "neha",
            "computer",
            "process",
            "list",
            "--computer",
            computer_text.as_str(),
            "--chat",
            chat_text.as_str(),
            "--thread",
            thread_text.as_str(),
            "--json",
        ])
        .unwrap()
        .command
        {
            Top::Computer {
                command:
                    ComputerCommand::Process {
                        command:
                            ProcessCommand::List {
                                computer: shown,
                                chat: shown_chat,
                                thread: shown_thread,
                                before_started_at,
                                before_session,
                                json,
                            },
                    },
            } => {
                assert_eq!(shown, Some(computer));
                assert_eq!(shown_chat, Some(chat));
                assert_eq!(shown_thread, Some(thread));
                assert!(before_started_at.is_none());
                assert!(before_session.is_none());
                assert!(json);
            }
            _ => panic!("computer process list did not parse"),
        }

        let started = neha::time::Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        match Cli::try_parse_from([
            "neha",
            "computer",
            "process",
            "list",
            "--before-started-at",
            &started.to_string(),
            "--before-session",
            "pipe-1",
        ])
        .unwrap()
        .command
        {
            Top::Computer {
                command:
                    ComputerCommand::Process {
                        command:
                            ProcessCommand::List {
                                before_started_at: Some(shown_started),
                                before_session: Some(shown_session),
                                ..
                            },
                    },
            } => {
                assert_eq!(shown_started, started);
                assert_eq!(shown_session, "pipe-1");
            }
            _ => panic!("computer process list cursor did not parse"),
        }
        assert!(
            Cli::try_parse_from([
                "neha",
                "computer",
                "process",
                "list",
                "--before-session",
                "pipe-1"
            ])
            .is_err(),
            "--before-session requires --before-started-at"
        );

        match Cli::try_parse_from([
            "neha",
            "computer",
            "process",
            "show",
            computer_text.as_str(),
            "session-1",
        ])
        .unwrap()
        .command
        {
            Top::Computer {
                command:
                    ComputerCommand::Process {
                        command:
                            ProcessCommand::Show {
                                computer: shown,
                                session_id,
                                screen,
                                stream,
                                json,
                            },
                    },
            } => {
                assert_eq!(shown, computer);
                assert_eq!(session_id, "session-1");
                assert!(!screen && !stream && !json);
            }
            _ => panic!("computer process show did not parse"),
        }

        match Cli::try_parse_from([
            "neha",
            "computer",
            "process",
            "stop",
            computer_text.as_str(),
            "session-1",
        ])
        .unwrap()
        .command
        {
            Top::Computer {
                command:
                    ComputerCommand::Process {
                        command:
                            ProcessCommand::Stop {
                                computer: shown,
                                session_id,
                            },
                    },
            } => {
                assert_eq!(shown, computer);
                assert_eq!(session_id, "session-1");
            }
            _ => panic!("computer process stop did not parse"),
        }
    }

    #[test]
    fn process_show_refuses_the_screen_and_stream_views_together() {
        let error = Cli::try_parse_from([
            "neha",
            "computer",
            "process",
            "show",
            &Id::new().to_string(),
            "session-1",
            "--screen",
            "--stream",
        ])
        .err()
        .expect("the two views conflict")
        .to_string();

        assert!(error.contains("--screen"), "{error}");
        assert!(error.contains("--stream"), "{error}");
    }

    #[test]
    fn process_rows_name_the_resource_and_hide_another_users_details() {
        let running = process();
        let row = process_row(&running);
        assert!(row.starts_with("session-1  "), "{row}");
        assert!(
            row.contains(&running.computer.to_string()[28..]),
            "the row shows the Computer's short id: {row}"
        );
        assert!(
            row.contains(&running.bot.to_string()[28..]),
            "the row shows the Bot's short id: {row}"
        );
        assert!(
            row.contains("  running  [dev server]  exit -  inspect, stop"),
            "{row}"
        );
        assert!(
            !row.contains("npm run dev"),
            "the label replaces the command: {row}"
        );
        assert!(
            !row.contains("/home/ada/app"),
            "the row omits the cwd: {row}"
        );

        let mut command_only = process();
        command_only.label = None;
        let row = process_row(&command_only);
        assert!(row.contains("  running  [npm run dev]  "), "{row}");

        let mut redacted = process();
        redacted.status = BackgroundProcessStatus::Exited;
        redacted.exit_code = Some(0);
        redacted.can_inspect = false;
        redacted.can_stop = true;
        let row = process_row(&redacted);
        assert!(row.contains("  exited  [redacted]  exit 0  stop"), "{row}");
        assert!(!row.contains("dev server"), "{row}");
        assert!(!row.contains("npm run dev"), "{row}");
        assert!(!row.contains("/home/ada/app"), "{row}");

        assert_eq!(
            process_list_text(&neha::surface::BackgroundProcessListResult::default()),
            "No background processes.\n"
        );
        let listed = process_list_text(&neha::surface::BackgroundProcessListResult {
            sessions: vec![running],
            has_more_ended: false,
            computer_background_limit: None,
        });
        assert_eq!(listed.lines().count(), 1, "{listed}");
        assert!(listed.ends_with('\n'), "{listed}");
    }

    #[test]
    fn a_policy_command_names_the_computer_and_the_policy() {
        let computer = Id::new();
        let parsed = Cli::try_parse_from([
            "neha",
            "computer",
            "policy",
            &computer.to_string(),
            "ask-every",
        ])
        .unwrap();
        let Top::Computer { command } = parsed.command else {
            panic!("expected a computer command");
        };
        let ComputerCommand::Policy {
            computer: named,
            policy,
        } = command
        else {
            panic!("expected a policy command");
        };
        assert_eq!(named, computer.to_string());
        assert_eq!(
            LocalExecutionPolicy::from(policy),
            LocalExecutionPolicy::AskEvery
        );
        // An unknown policy never reaches the command.
        assert!(
            Cli::try_parse_from([
                "neha",
                "computer",
                "policy",
                &computer.to_string(),
                "sometimes",
            ])
            .is_err()
        );
    }

    #[test]
    fn pairings_unpair_and_control_release_commands_parse_and_format() {
        assert!(matches!(
            Cli::try_parse_from(["neha", "computer", "pairings"])
                .unwrap()
                .command,
            Top::Computer {
                command: ComputerCommand::Pairings {
                    json: false,
                    command: None,
                },
            }
        ));
        assert!(matches!(
            Cli::try_parse_from([
                "neha",
                "computer",
                "unpair",
                "--space",
                "https://a.example.com",
            ])
            .unwrap()
            .command,
            Top::Computer {
                command: ComputerCommand::Unpair { space },
            } if space == "https://a.example.com"
        ));

        let bot = Id::new();
        assert!(matches!(
            Cli::try_parse_from(["neha", "computer", "control", "release", &bot.to_string()])
                .unwrap()
                .command,
            Top::Computer {
                command: ComputerCommand::Control {
                    command: super::ControlCommand::Release { bot: shown },
                },
            } if shown == bot
        ));

        let released: neha_space_api::responses::ControlReleaseResult =
            serde_json::from_value(serde_json::json!({
                "user": Id::new(),
                "bot": bot,
                "computer": Id::new(),
                "action": "released",
            }))
            .unwrap();
        assert_eq!(
            super::control_release_line(&released),
            format!("Released the screen of Bot {bot}.")
        );
        let withdrawn: neha_space_api::responses::ControlReleaseResult =
            serde_json::from_value(serde_json::json!({
                "user": Id::new(),
                "bot": bot,
                "computer": Id::new(),
                "action": "withdrawn",
                "session": null,
            }))
            .unwrap();
        assert_eq!(
            super::control_release_line(&withdrawn),
            format!("Withdrew the control request for Bot {bot}.")
        );
    }

    #[test]
    fn process_redaction_default_view_and_screen_stream_output() {
        use neha::surface::{
            BackgroundProcessListResult, BackgroundProcessScreen, BackgroundProcessSnapshot,
            BackgroundProcessStream, BackgroundProcessView,
        };

        let mut inspectable = process();
        inspectable.session_id = "pty-1".to_owned();
        inspectable.pty = Some(true);

        let mut pipe = process();
        pipe.session_id = "pipe-1".to_owned();
        pipe.pty = Some(false);

        let mut redacted = process();
        redacted.session_id = "secret-1".to_owned();
        redacted.can_inspect = false;
        redacted.thread = Some(Id::new());
        redacted.origin_message = Some(Id::new());
        redacted.ended_at = neha::time::Timestamp::from_microseconds(1_700_000_000_500_000);
        redacted.agent_tool = Some(neha::coding_conversation::CodingAgentKind::Dsh);
        redacted.agent_session_id = Some("sess-secret".to_owned());
        redacted.conversation_available = Some(true);

        let mut list = BackgroundProcessListResult {
            sessions: vec![inspectable, pipe, redacted],
            has_more_ended: false,
            computer_background_limit: None,
        };
        super::redact_process_list(&mut list);
        assert_eq!(list.sessions[0].label.as_deref(), Some("dev server"));
        let hidden = &list.sessions[2];
        assert!(hidden.chat.is_none());
        assert!(hidden.thread.is_none());
        assert!(hidden.label.is_none());
        assert!(hidden.command.is_none());
        assert!(hidden.cwd.is_none());
        assert!(hidden.pty.is_none() && hidden.watch_armed.is_none());
        assert!(
            hidden.agent_tool.is_none()
                && hidden.agent_session_id.is_none()
                && hidden.conversation_available.is_none(),
            "a redacted line clears coding identity and availability fields"
        );
        assert!(
            hidden.origin_message.is_none() && hidden.ended_at.is_none(),
            "a redacted line keeps neither the origin Message nor an end time"
        );

        assert_eq!(
            super::select_default_process_view(&list, "pty-1"),
            BackgroundProcessView::Screen
        );
        assert_eq!(
            super::select_default_process_view(&list, "pipe-1"),
            BackgroundProcessView::Stream
        );
        assert_eq!(
            super::select_default_process_view(&list, "unknown"),
            BackgroundProcessView::Screen
        );

        let mut snap = BackgroundProcessSnapshot {
            session_id: "session-1".to_owned(),
            computer: Id::new(),
            bot: Id::new(),
            status: BackgroundProcessStatus::Running,
            started_at: None,
            exit_code: None,
            pty: true,
            can_stop: true,
            label: Some("dev server".to_owned()),
            command: Some("npm run dev".to_owned()),
            cwd: Some("/home/ada/app".to_owned()),
            screen: Some(BackgroundProcessScreen {
                columns: 80,
                rows: 24,
                cursor_row: 1,
                cursor_col: 4,
                content: "hello\nworld".to_owned(),
            }),
            stream: None,
            conversation: None,
        };
        let mut out = Vec::new();
        super::write_process_screen(&mut out, &snap).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "hello\nworld");
        assert!(
            super::write_process_stream(&mut Vec::new(), &mut Vec::new(), &snap).is_err(),
            "missing stream is refused"
        );

        let tail = "日志已滚动，先前的输出不再保留\n构建完成 ✅\n";
        snap.screen = None;
        snap.pty = false;
        snap.stream = Some(BackgroundProcessStream {
            text: tail.to_owned(),
            stdout_cursor: 0,
            next_stdout_cursor: tail.len() as u64,
            lost_bytes: 12,
            at_end: true,
        });
        let missing_screen = super::write_process_screen(&mut Vec::new(), &snap)
            .unwrap_err()
            .to_string();
        assert!(missing_screen.contains("--stream"), "{missing_screen}");

        let mut out = Vec::new();
        let mut err = Vec::new();
        super::write_process_stream(&mut out, &mut err, &snap).unwrap();
        let stdout = String::from_utf8(out).unwrap();
        let stderr = String::from_utf8(err).unwrap();
        assert_eq!(stdout, tail);
        assert!(!stdout.contains('\u{fffd}'), "{stdout}");
        assert!(stderr.contains("12 bytes"), "{stderr}");
        assert!(stderr.contains("end of the retained output"), "{stderr}");
    }

    #[test]
    fn application_commands_parse_and_list_shows_each_grants_reach() {
        let mut view = computer("local", "Laptop");
        let computer = Id::new();
        let Top::Computer {
            command: ComputerCommand::Apps { command },
        } = Cli::try_parse_from([
            "neha",
            "computer",
            "apps",
            "list",
            &computer.to_string(),
            "--json",
        ])
        .unwrap()
        .command
        else {
            panic!("expected an apps list command");
        };
        assert!(matches!(
            command,
            super::AppsCommand::List { json: true, .. }
        ));

        let Top::Computer {
            command: ComputerCommand::Apps { command },
        } = Cli::try_parse_from([
            "neha",
            "computer",
            "apps",
            "revoke",
            &computer.to_string(),
            "com.example.notes",
        ])
        .unwrap()
        .command
        else {
            panic!("expected an apps revoke command");
        };
        assert!(matches!(
            command,
            super::AppsCommand::Revoke { app_id, .. } if app_id == "com.example.notes"
        ));

        for flag in ["--ask", "--allow"] {
            let Top::Computer {
                command: ComputerCommand::Apps { command },
            } = Cli::try_parse_from([
                "neha",
                "computer",
                "apps",
                "foreground",
                &computer.to_string(),
                flag,
            ])
            .unwrap()
            .command
            else {
                panic!("expected an apps foreground command");
            };
            assert!(matches!(
                command,
                super::AppsCommand::Foreground { ask, allow, .. }
                    if ask == (flag == "--ask") && allow == (flag == "--allow")
            ));
        }
        assert!(
            Cli::try_parse_from([
                "neha",
                "computer",
                "apps",
                "foreground",
                &computer.to_string(),
                "--ask",
                "--allow",
            ])
            .is_err()
        );

        view.app_grants = vec![
            neha_record::state::ComputerAppGrantView {
                app_id: "com.example.notes".to_owned(),
                app_name: "Notes".to_owned(),
                allow_foreground: false,
                granted_at: Timestamp::UNIX_EPOCH,
            },
            neha_record::state::ComputerAppGrantView {
                app_id: "com.example.chrome".to_owned(),
                app_name: "Chrome".to_owned(),
                allow_foreground: true,
                granted_at: Timestamp::UNIX_EPOCH,
            },
        ];
        let text = super::apps_list_text(&view);
        assert!(
            text.contains("Notes [com.example.notes] · background"),
            "{text}"
        );
        assert!(
            text.contains("Chrome [com.example.chrome] · foreground"),
            "{text}"
        );
        assert!(text.contains("granted "), "{text}");
        assert_eq!(
            super::apps_list_json(&view),
            json!({
                "computer": view.id,
                "computer_name": "Laptop",
                "require_foreground_consent": true,
                "apps": [
                    {
                        "app_id": "com.example.notes",
                        "app_name": "Notes",
                        "status": "background",
                        "allow_foreground": false,
                        "granted_at": Timestamp::UNIX_EPOCH.to_string(),
                    },
                    {
                        "app_id": "com.example.chrome",
                        "app_name": "Chrome",
                        "status": "foreground",
                        "allow_foreground": true,
                        "granted_at": Timestamp::UNIX_EPOCH.to_string(),
                    },
                ],
            })
        );
    }
}
