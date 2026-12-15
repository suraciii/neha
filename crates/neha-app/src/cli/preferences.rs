//! The caller's recorded sending preference.
//!
//! The record is authoritative: a second client reads the same mode.

use anyhow::Result;
use clap::Subcommand;
use neha::id::Id;
use neha::record::{ApprovalMode, InFlightMode};
use neha::surface::CommandCall;
use neha_space::commands::responses::{
    PreferenceApprovalModeSetResult, PreferenceListResult, PreferenceSetResult, ReviewModelSource,
    SpaceReviewModelSetResult,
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
    /// Choose the Model the Space's Auto review calls.
    #[command(group(
        clap::ArgGroup::new("review_model_choice")
            .args(["model", "clear"])
            .required(true)
    ))]
    ReviewModel {
        /// The Space or deployment Model id; pass --clear to follow the
        /// automatic choice.
        #[arg(value_name = "MODEL_ID")]
        model: Option<Id>,
        /// Clear the Space's choice and follow the automatic choice.
        #[arg(long, conflicts_with = "model")]
        clear: bool,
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
        PreferenceCommand::Show => {
            let result: PreferenceListResult =
                client::command_typed(&credential, CommandCall::PreferenceList).await?;
            println!("in-flight mode: {}", result.in_flight_mode.as_str());
            println!("approval mode: {}", result.approval_mode.as_str());
            match result.review_model_configured {
                Some(model) => println!("review model: {model}"),
                None => println!("review model: follow automatic"),
            }
            match &result.review_model_effective {
                Some(effective) => println!(
                    "review model effective: {} ({})",
                    effective.name,
                    review_source(effective.source)
                ),
                None => println!("review model effective: none"),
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
        PreferenceCommand::ReviewModel { model, clear } => {
            let model = if clear { None } else { model };
            let result: SpaceReviewModelSetResult =
                client::command_typed(&credential, CommandCall::SpaceReviewModelSet { model })
                    .await?;
            match result.model {
                Some(model) => println!("review model: {model}"),
                None => println!("review model: follow automatic"),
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
fn review_source(source: ReviewModelSource) -> &'static str {
    match source {
        ReviewModelSource::Space => "space",
        ReviewModelSource::Config => "config",
        ReviewModelSource::Default => "default",
        ReviewModelSource::Personal => "personal",
    }
}
