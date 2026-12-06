//! The `neha subagent` command family.

use anyhow::Result;
use clap::Subcommand;
use neha::id::Id;
use neha::surface::CommandCall;

use crate::client::Credential;

#[derive(Subcommand)]
pub(super) enum SubagentCommand {
    /// List the Subagents in one Conversation.
    List {
        /// The Chat or Group.
        #[arg(long)]
        chat: Id,
    },
    /// Show one Subagent.
    Show {
        /// The Subagent identifier.
        subagent: Id,
    },
    /// Stop one Subagent's active Run.
    Stop {
        /// The Subagent identifier.
        subagent: Id,
    },
}

pub(super) async fn subagents(command: SubagentCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        SubagentCommand::List { chat } => {
            let result =
                crate::client::command(&credential, CommandCall::SubagentList { chat }).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        SubagentCommand::Show { subagent } => {
            let result =
                crate::client::command(&credential, CommandCall::SubagentShow { subagent }).await?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        SubagentCommand::Stop { subagent } => {
            let result =
                crate::client::command(&credential, CommandCall::SubagentStop { subagent }).await?;
            let status = crate::cli::text_of(&result, "status")?;
            if status == "cancelled" {
                println!("Stopped Subagent {subagent}.");
            } else {
                println!("Subagent {subagent} is {status}.");
            }
        }
    }
    Ok(())
}
