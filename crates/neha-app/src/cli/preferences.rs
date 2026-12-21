//! The caller's recorded sending preference.
//!
//! The record is authoritative: a second client reads the same mode.

use anyhow::Result;
use clap::Subcommand;
use neha::record::{ApprovalMode, InFlightMode};
use neha::surface::CommandCall;
use neha_space::commands::responses::{
    PreferenceApprovalModeSetResult, PreferenceListResult, PreferenceSetResult, ReviewModelSource,
};

use super::spaces::write_review_model;
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum PreferenceCommand {
    /// Print how your Messages behave while a Bot is working.
    Show {
        /// Print preferences as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Choose how your Messages behave while a Bot is working.
    Set {
        /// steer joins the working Run; queue starts a new Run behind it.
        #[arg(value_parser = ["steer", "queue"])]
        mode: String,
    },
    /// Choose how often your Bots ask before acting.
    ApprovalMode {
        /// standard asks as the rules say; never-ask skips routine cards for
        /// you in private Chats and single-owner private Groups or Boards;
        /// auto also lets a review Model judge routine external writes and
        /// Local Computer mutations.
        #[arg(value_parser = ["standard", "never-ask", "auto"])]
        mode: String,
    },
}

pub(super) async fn run(command: PreferenceCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        PreferenceCommand::Show { json } => {
            let result: PreferenceListResult =
                client::command_typed(&credential, CommandCall::PreferenceList).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
                return Ok(());
            }
            println!("in-flight mode: {}", result.in_flight_mode.as_str());
            println!("approval mode: {}", result.approval_mode.as_str());
            {
                let mut output = std::io::stdout().lock();
                write_review_model(&mut output, &result, "")?;
            }
            if result.approval_mode == ApprovalMode::Auto && !result.auto_review_available {
                if result.review_model_effective.is_some() {
                    println!(
                        "auto review: unavailable (the review model's Provider key or runtime is unavailable; using standard rules)"
                    );
                } else {
                    println!(
                        "auto review: unavailable (no review model resolves; using standard rules)"
                    );
                }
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

/// The CLI's word for where the effective review Model came from.
pub(super) fn review_source(source: ReviewModelSource) -> &'static str {
    match source {
        ReviewModelSource::Space => "space",
        ReviewModelSource::Config => "config",
        ReviewModelSource::Default => "default",
        ReviewModelSource::Personal => "personal",
    }
}
