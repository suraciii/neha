//! The caller's recorded sending preference.
//!
//! The record is authoritative: a second client reads the same mode.

use anyhow::Result;
use clap::Subcommand;
use neha::record::{ApprovalMode, InFlightMode};
use neha::surface::CommandCall;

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
            let result = client::command(&credential, CommandCall::PreferenceList).await?;
            println!(
                "in-flight mode: {}",
                result["in_flight_mode"].as_str().unwrap_or("steer")
            );
            println!(
                "approval mode: {}",
                result["approval_mode"].as_str().unwrap_or("standard")
            );
            if result["approval_mode"].as_str() == Some("auto")
                && result["auto_review_available"].as_bool() == Some(false)
            {
                println!(
                    "auto review: unavailable (no active Space review model; using standard rules)"
                );
            }
        }
        PreferenceCommand::Set { mode } => {
            let mode = InFlightMode::parse(&mode).expect("clap checked the mode");
            let result = client::command(
                &credential,
                CommandCall::PreferenceSet {
                    in_flight_mode: mode,
                },
            )
            .await?;
            println!(
                "in-flight mode: {}",
                result["in_flight_mode"]
                    .as_str()
                    .unwrap_or_else(|| mode.as_str())
            );
        }
        PreferenceCommand::ApprovalMode { mode } => {
            let mode = ApprovalMode::parse(&mode.replace('-', "_")).expect("clap checked the mode");
            let result = client::command(
                &credential,
                CommandCall::PreferenceApprovalModeSet {
                    approval_mode: mode,
                },
            )
            .await?;
            println!(
                "approval mode: {}",
                result["approval_mode"]
                    .as_str()
                    .unwrap_or_else(|| mode.as_str())
            );
        }
    }

    Ok(())
}
