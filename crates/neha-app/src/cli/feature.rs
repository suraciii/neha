//! Feature flags and experimental feature management from the CLI.

use anyhow::{Result, bail};
use clap::Subcommand;
use neha::flags::{FlagReason, FlagStage, LabsScope};
use neha::surface::{CommandCall, LabsSet};
use neha_record::state::UserView;
use neha_space::commands::responses::{FeatureFlagsResult, LabsSetResult, SpaceInfoResult};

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
    /// Enable an experimental feature for yourself or (with --space) the whole Space.
    Enable {
        /// Canonical snake_case key of the experimental feature.
        key: String,
        /// Confirm applying a Space-scoped experimental feature to all Space members.
        #[arg(long)]
        space: bool,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Disable an experimental feature for yourself or (with --space) the whole Space.
    Disable {
        /// Canonical snake_case key of the experimental feature.
        key: String,
        /// Confirm applying a Space-scoped experimental feature to all Space members.
        #[arg(long)]
        space: bool,
        /// Print the answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Reset an experimental feature override back to its deployment default.
    Reset {
        /// Canonical snake_case key of the experimental feature.
        key: String,
        /// Confirm resetting a Space-scoped experimental feature for all Space members.
        #[arg(long)]
        space: bool,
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
        FeatureCommand::Enable { key, space, json } => {
            mutate_lab(&credential, "enable", key, Some(true), space, json).await?;
        }
        FeatureCommand::Disable { key, space, json } => {
            mutate_lab(&credential, "disable", key, Some(false), space, json).await?;
        }
        FeatureCommand::Reset { key, space, json } => {
            mutate_lab(&credential, "reset", key, None, space, json).await?;
        }
    }
    Ok(())
}

async fn mutate_lab(
    credential: &Credential,
    verb: &str,
    key: String,
    desired: Option<bool>,
    space_flag: bool,
    json: bool,
) -> Result<()> {
    // Open one socket and verify the Space advertises `labs` upfront so an N-1
    // Space fails fast before prompting for `--space` or issuing extra reads.
    let (mut socket, capabilities) = client::connect_with_capabilities(credential).await?;
    let probe = CommandCall::LabsSet(LabsSet {
        key: key.clone(),
        enabled: desired,
    });
    client::check_feature_flags_capability(&probe, &capabilities)?;
    client::check_feature_flags_capability(&CommandCall::FeatureFlags, &capabilities)?;

    // Inspect the current flag metadata before mutating so we can enforce the
    // multi-member `--space` safeguard and avoid creating redundant `Some(false)`
    // tombstones when turning off a feature whose base is already `false`.
    let current: FeatureFlagsResult =
        client::command_on_typed(&mut socket, CommandCall::FeatureFlags).await?;
    let mut effective_enabled = desired;
    if let Some(lab) = current.labs.iter().find(|item| item.key == key) {
        if lab.scope == LabsScope::Space && !space_flag {
            let info: SpaceInfoResult =
                client::command_on_typed(&mut socket, CommandCall::SpaceInfo).await?;
            let users: Vec<UserView> =
                client::command_on_typed(&mut socket, CommandCall::UserList).await?;
            require_space_confirmation(verb, &key, info.solo_local, users.len(), space_flag)?;
        }
        if desired == Some(false) && !lab.base_enabled {
            effective_enabled = None;
        }
    }

    let result: LabsSetResult = client::command_on_typed(
        &mut socket,
        CommandCall::LabsSet(LabsSet {
            key,
            enabled: effective_enabled,
        }),
    )
    .await?;

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::to_value(&result)?)?
        );
        return Ok(());
    }
    print!("{}", format_set(&result));
    Ok(())
}

/// Enforces the multi-member `--space` confirmation guard for Space-scoped
/// experimental features. Personal single-user Spaces (`solo_local` or 1
/// member) may omit `--space`.
pub(super) fn require_space_confirmation(
    verb: &str,
    key: &str,
    solo_local: bool,
    member_count: usize,
    space_flag: bool,
) -> Result<()> {
    if space_flag || solo_local || member_count <= 1 {
        return Ok(());
    }
    bail!(
        "`{key}` is a Space-scoped experimental feature affecting all {member_count} members; re-run with `neha feature {verb} {key} --space` to confirm"
    )
}

pub(super) fn format_set(result: &LabsSetResult) -> String {
    let lab = &result.lab;
    let state = if lab.enabled { "on" } else { "off" };
    let locked = if lab.locked_off { "\t[locked_off]" } else { "" };
    format!(
        "{}\t{}\t{}\t{}{}\n",
        lab.key,
        scope_label(lab.scope),
        state,
        reason_label(lab.reason),
        locked
    )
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
