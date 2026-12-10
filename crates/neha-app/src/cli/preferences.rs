//! The caller's recorded sending preference.
//!
//! The record is authoritative: a second client reads the same mode.

use anyhow::Result;
use clap::Subcommand;
use neha::record::{ApprovalMode, InFlightMode};
use neha::surface::CommandCall;
use neha_space::commands::responses::{
    PreferenceApprovalModeSetResult, PreferenceListResult, PreferenceSetResult,
};

use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum PreferenceCommand {
    /// Print how your Messages behave while a Bot is working.
    Show,
    /// Choose how your Messages behave while a Bot is working.
    Set {
        /// steer joins the working Run; queue starts a new Run behind it.
        #[arg(value_parser = ["steer", "queue"])]
        mode: String,
    },
    /// Choose how often your Bots ask before acting.
    ApprovalMode {
        /// standard asks as the rules say; never-ask skips routine cards;
        /// auto lets the Space's review Model judge a routine external write.
        #[arg(value_parser = ["standard", "never-ask", "auto"])]
        mode: String,
    },
}

pub(super) async fn run(command: PreferenceCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        PreferenceCommand::Show => {
            let result: PreferenceListResult =
                client::command_typed(&credential, CommandCall::PreferenceList).await?;
            println!("in-flight mode: {}", result.in_flight_mode.as_str());
            println!("approval mode: {}", result.approval_mode.as_str());
            if result.approval_mode == ApprovalMode::Auto && !result.auto_review_available {
                println!(
                    "auto review: unavailable (no active Space review model; using standard rules)"
                );
            }
        }
        PreferenceCommand::Set { mode } => {
            let mode = InFlightMode::parse(&mode).expect("clap checked the mode");
            let result: PreferenceSetResult = client::command_typed(
                &credential,
                CommandCall::PreferenceSet {
                    in_flight_mode: mode,
                },
            )
            .await?;
            println!("in-flight mode: {}", result.in_flight_mode.as_str());
        }
        PreferenceCommand::ApprovalMode { mode } => {
            let mode = ApprovalMode::parse(&mode.replace('-', "_")).expect("clap checked the mode");
            let result: PreferenceApprovalModeSetResult = client::command_typed(
                &credential,
                CommandCall::PreferenceApprovalModeSet {
                    approval_mode: mode,
                },
            )
            .await?;
            println!("approval mode: {}", result.approval_mode.as_str());
        }
    }

    Ok(())
}
