//! The `neha computer` command family.

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::record::ComputerSharing;
use neha::surface::{CommandCall, ComputerCreate, ComputerUpdate};

use super::{id_of, text_of};
use crate::client;
use crate::client::Credential;
use crate::computer as computer_runtime;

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
        /// The ticket file; defaults to a Space ticket under the Neha
        /// configuration directory.
        #[arg(long)]
        ticket_file: Option<std::path::PathBuf>,
        /// The Workspace root that holds one folder per Bot.
        #[arg(long)]
        workspace: Option<std::path::PathBuf>,
        /// Pair without asking for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Run this container as a Hosted Computer worker.
    Worker,
    /// Check the Local session's screen in a disposable process.
    #[command(hide = true)]
    ProbeScreen,
    /// Capture a frame on each request from the Local viewer.
    #[command(hide = true)]
    CaptureScreen,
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
        /// The Workspace root that holds one folder per Bot; with several
        /// Spaces, pass --space to choose which one gets it.
        #[arg(long)]
        workspace: Option<std::path::PathBuf>,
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
    /// Add the machine that printed a pairing code to this Space.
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
    /// Change who may use a Hosted Computer.
    Update {
        /// The Hosted Computer identifier.
        computer: Id,
        /// Let more than one Bot use it.
        #[arg(long)]
        shared: bool,
        /// Keep it to one Bot.
        #[arg(long)]
        exclusive: bool,
    },
    /// Clear a Hosted Computer's Workspace.
    Reset {
        /// The Hosted Computer identifier.
        computer: Id,
    },
    /// Revoke a Local Computer's credential and disconnect its daemon.
    Revoke {
        /// The Local Computer identifier.
        computer: Id,
    },
    /// Give a screen back from a terminal.
    Control {
        #[command(subcommand)]
        command: ControlCommand,
    },
    /// List the Computers you own.
    List,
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
        /// The Workspace an upsert records, or the old one a migrate moves.
        #[arg(long)]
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
}

pub(super) async fn run(command: ComputerCommand) -> Result<()> {
    match command {
        ComputerCommand::Pair {
            space,
            pairing_code,
            ticket_file,
            workspace,
            yes,
        } => {
            computer_runtime::pair(space, pairing_code, ticket_file, workspace, yes).await?;
        }
        ComputerCommand::Run { space, workspace } => {
            computer_runtime::run(space, workspace).await?;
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
        ComputerCommand::Worker => neha_computer::daemon::worker().await?,
        ComputerCommand::ProbeScreen | ComputerCommand::CaptureScreen => {
            unreachable!("synchronous helper")
        }
        ComputerCommand::Add { code } => {
            let credential = Credential::load()?;
            let computer = client::command(&credential, CommandCall::ComputerAdd { code }).await?;
            let id = id_of(&computer, "id")?;
            println!("Added Computer {id} ({}).", text_of(&computer, "kind")?);
            println!("  Workspace: {}", text_of(&computer, "workspace")?);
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
            let result = client::command(
                &credential,
                CommandCall::ComputerCreate(ComputerCreate { name, sharing }),
            )
            .await?;
            println!(
                "Created Computer {} ({}, {}).",
                id_of(&result, "id")?,
                text_of(&result, "name")?,
                text_of(&result, "sharing")?
            );
            println!("  Workspace: {}", text_of(&result, "workspace")?);
        }
        ComputerCommand::Update {
            computer,
            shared,
            exclusive,
        } => {
            if shared == exclusive {
                bail!("a Computer update names exactly one of --shared or --exclusive");
            }
            let credential = Credential::load()?;
            let sharing = if shared {
                ComputerSharing::Shared
            } else {
                ComputerSharing::Exclusive
            };
            let result = client::command(
                &credential,
                CommandCall::ComputerUpdate(ComputerUpdate { computer, sharing }),
            )
            .await?;
            println!(
                "Computer {} ({}) is now {}.",
                id_of(&result, "id")?,
                text_of(&result, "name")?,
                text_of(&result, "sharing")?
            );
        }
        ComputerCommand::Reset { computer } => {
            let credential = Credential::load()?;
            let result =
                client::command(&credential, CommandCall::ComputerReset { computer }).await?;
            let id = id_of(&result, "computer")?;
            println!("Reset Computer {id} ({}).", text_of(&result, "kind")?);
        }
        ComputerCommand::Revoke { computer } => {
            let credential = Credential::load()?;
            let result =
                client::command(&credential, CommandCall::ComputerRevoke { computer }).await?;
            let id = id_of(&result, "id")?;
            println!(
                "Revoked Computer {id}. Its daemon stops and the record stays offline; pair it again to use it."
            );
        }
        ComputerCommand::Control {
            command: ControlCommand::Release { bot },
        } => {
            let credential = Credential::load()?;
            let result = client::command(&credential, CommandCall::ControlRelease { bot }).await?;
            let bot = id_of(&result, "bot")?;
            // The Space says which of the two happened: a release gives the
            // screen back, and an accepted takeover nobody claimed is
            // withdrawn because the release names no screen to give back.
            if result["action"] == "withdrawn" {
                println!("Withdrew the takeover request for Bot {bot}.");
            } else {
                println!("Released the screen of Bot {bot}.");
            }
        }
        ComputerCommand::List => {
            let credential = Credential::load()?;
            let result = client::command(&credential, CommandCall::ComputerList).await?;
            for computer in result.as_array().context("no Computers in the answer")? {
                let online = if computer["online"].as_bool().unwrap_or(false) {
                    "online"
                } else {
                    "offline"
                };
                println!(
                    "{}  {}  {}  {}  {online}  {}",
                    id_of(computer, "id")?,
                    text_of(computer, "name")?,
                    text_of(computer, "kind")?,
                    text_of(computer, "sharing")?,
                    text_of(computer, "workspace")?
                );
            }
        }
    }

    Ok(())
}
