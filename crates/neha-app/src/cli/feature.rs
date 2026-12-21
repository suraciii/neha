//! Feature flags and experimental feature inspection from the CLI.

use anyhow::Result;
use clap::Subcommand;
use neha::flags::{FlagReason, FlagStage, LabsScope};
use neha::surface::CommandCall;
use neha_space::commands::responses::FeatureFlagsResult;

use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum FeatureCommand {
    /// List available experimental features, or all visible flags with --all.
    List {
        /// Include operational and enabled development flags alongside experimental features.
        #[arg(long)]
        all: bool,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(super) async fn run(command: FeatureCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        FeatureCommand::List { all, json } => {
            let result: FeatureFlagsResult =
                client::command_typed(&credential, CommandCall::FeatureFlags).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&result)?)?
                );
                return Ok(());
            }
            print!("{}", format_list(&result, all));
        }
    }
    Ok(())
}

pub(super) fn format_list(result: &FeatureFlagsResult, all: bool) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    if all {
        if result.details.is_empty() {
            let _ = writeln!(out, "No feature flags are visible.");
            return out;
        }
        for detail in &result.details {
            let state = if detail.enabled { "on" } else { "off" };
            let locked = if detail.locked_off {
                "\t[locked_off]"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "{}\t{}\t{}\t{}{}",
                detail.key,
                stage_label(detail.stage),
                state,
                reason_label(detail.reason),
                locked
            );
        }
        return out;
    }

    if result.labs.is_empty() {
        let _ = writeln!(out, "No experimental features are currently available.");
        return out;
    }

    for lab in &result.labs {
        let state = if lab.enabled { "on" } else { "off" };
        let mut qualifiers = Vec::new();
        if lab.locked_off {
            qualifiers.push("locked_off");
        } else if !lab.can_edit {
            qualifiers.push("read-only");
        }
        if qualifiers.is_empty() {
            let _ = writeln!(
                out,
                "{}\t{}\t{}\t{}",
                lab.key,
                scope_label(lab.scope),
                state,
                reason_label(lab.reason)
            );
        } else {
            let _ = writeln!(
                out,
                "{}\t{}\t{}\t{}\t[{}]",
                lab.key,
                scope_label(lab.scope),
                state,
                reason_label(lab.reason),
                qualifiers.join(", ")
            );
        }
    }
    out
}

fn stage_label(stage: FlagStage) -> &'static str {
    match stage {
        FlagStage::Ops => "ops",
        FlagStage::Wip => "wip",
        FlagStage::Labs {
            scope: LabsScope::User,
        } => "labs:user",
        FlagStage::Labs {
            scope: LabsScope::Space,
        } => "labs:space",
    }
}

fn scope_label(scope: LabsScope) -> &'static str {
    match scope {
        LabsScope::User => "user",
        LabsScope::Space => "space",
    }
}

fn reason_label(reason: FlagReason) -> &'static str {
    match reason {
        FlagReason::Default => "default",
        FlagReason::ConfigSeed => "config_seed",
        FlagReason::KillSwitch => "kill_switch",
        FlagReason::LabsOptIn => "labs_opt_in",
        FlagReason::LabsOptOut => "labs_opt_out",
    }
}
