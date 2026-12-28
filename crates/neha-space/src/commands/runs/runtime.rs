//! The Computer and Model adapter one Run works through.
//!
//! [`RedactingRuntime`] delivers each action's Vault entries, records the use,
//! runs the action on its Computer, and scrubs the result with the run's
//! [`neha_bot::run::redaction`] rule. It also serves the calls the Space
//! answers itself and stands aside while a User holds the Bot's screen. The
//! MCP answers it records live in [`super::mcp`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use std::time::{Duration, Instant};

use neha::computer::SecretText;
use neha::id::Id;
use neha::record::EventKind;
use neha::vault::SecretString;
use neha_computer::screen_driver::{Pointer, ScreenCommand};
use neha_computer::{Action, ActionResult, ComputerRuntime, ToolOutput};
use neha_loop::model::ReasoningCapture;
use neha_loop::run::Runtime;
use neha_loop::tools::TransferFileCall;
use neha_loop::tools::{AppBatch, AppStep, BrowserBatch, BrowserStep};
use neha_loop::{LoopError, ScreenBatch, ScreenStep, SpaceCall, Yield};
use serde_json::{Value, json};

use super::{RunRuntime, ssh_runtime};
use crate::commands::FileReservation;
use crate::commands::GroupLocks;
use crate::commands::plane::CommandPlane;
use crate::remote::RemoteConnector;
use crate::secrets::Secrets;
use neha_blob::blobs::Blobs;
use neha_bot::process_sessions::LaunchSecrets;
use neha_bot::run::journal::{HANDOFF_NOTE, group_bot_members, resolve_handoff_target};
use neha_bot::run::{McpCatalog, ReasoningRedactor, RunActionRuntime, RunLog};

mod access;
mod action;
mod agent;
pub(crate) mod bot_template;
mod mcp;
mod process;
mod redaction;
mod screen;
pub(crate) mod self_containers;
pub(crate) mod skill_save;
#[cfg(test)]
mod tests;
mod web;

#[cfg(test)]
pub(crate) use self::mcp::{computer_mcp_action_result, computer_mcp_denial};
#[cfg(feature = "test-support")]
pub(crate) use self::process::pause_process_dispatch_for_test;
pub(crate) use self::redaction::VaultReasoningRedactor;

#[cfg(test)]
use self::mcp::computer_mcp_failure;
#[cfg(test)]
use self::process::{BackgroundStart, background_start_refusal, watch_budget_refusal};
#[cfg(test)]
use self::screen::{last_screen_digest_in, scroll_target_refusal, unchanged_screen_act_streak_in};

/// Widens the Space's concrete secrets handle to the Bot port.
fn bot_secrets(secrets: Option<&Secrets>) -> Option<&dyn neha_bot::ports::BotSecrets> {
    secrets.map(|secrets| secrets as &dyn neha_bot::ports::BotSecrets)
}
#[cfg(test)]
use crate::vault::VaultValueRef;
use crate::vault::{VaultSelection, secret_scrubber_selection};
use neha_record::state::StateAccess as _;

#[cfg(any(test, feature = "test-support"))]
use crate::commands::pause_after_screen_check;

#[cfg(test)]
use neha_bot::run::redaction::historical_values;
use neha_bot::run::redaction::{
    Scrubbed, process_scrubber, reasoning_row, reasoning_row_with, redacted_result,
    redaction_values, sanitize_summary, withheld_vault_result,
};

/// Why a direct SSH action is refused when the bound runtime's snapshot no
/// longer decides it the same way.
const DIRECT_SSH_DECISION_CHANGED: &str =
    "the SSH Computer changed before the action ran; ask again";

/// The text a screenshot result carries when its pixels match the previous
/// screen picture, so the Model gets coordinates without a duplicate image.
pub(crate) const UNCHANGED_SCREEN_TEXT: &str =
    "Screen unchanged since previous screenshot; coordinates remain valid.";

/// How many consecutive unchanged `screen_act` tails warn about a loop.
const UNCHANGED_SCREEN_LOOP: usize = 3;

/// Copies clearing Vault pairs into the ordinary strings the existing wire and
/// process APIs take. The clearing owner remains the source of truth until
/// this delivery boundary, where the Computer's protocol owns its own copies.
fn plain_secret_pairs(pairs: &[(String, SecretString)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.clone(), value.as_str().to_owned()))
        .collect()
}

/// Wraps ordinary environment pairs into clearing owners.
fn secret_pairs_from_plain(pairs: &[(String, String)]) -> Vec<(String, SecretString)> {
    pairs
        .iter()
        .map(|(key, value)| (key.clone(), SecretString::from(value.as_str())))
        .collect()
}

/// The same Model and credential as the conversation, even if settings change
/// between offering a tool and executing it. Quiet checks have no Model.
pub(crate) struct RunModelSearchContext {
    pub(super) provider: neha_record::state::ProviderView,
    pub(super) model: neha_record::state::ModelView,
    pub(super) api_key: SecretString,
    pub(super) meter: Arc<neha_record::billing::RunUsageMeter>,
}

/// Wraps a run's runtime so the run token never reaches the Model or the
/// record, even when a shell command prints its environment.
///
/// It also serves the tool calls the Space answers itself: a skill's body
/// comes from the record, and a skill's script goes to the Computer as one
/// delivered action.
pub(crate) struct RedactingRuntime<'a> {
    pub(crate) inner: Arc<RunRuntime>,
    pub(crate) secret: Option<String>,
    /// The Space's own variables every action starts with. The Vault's are
    /// resolved for each action, so an entry removed while the run works drops
    /// out at the next one.
    pub(crate) system_env: Vec<(String, String)>,
    /// The Computer the run works on: its actions run there, and a User may
    /// hold its screen.
    pub(crate) computer: Id,
    pub(crate) state: neha_record::state::StateRef<'a>,
    /// The record and its current Vault values.
    pub(crate) store: &'a dyn neha_record_sql::store::RecordBackend,
    pub(crate) blobs: &'a Blobs,
    pub(crate) bot: Id,
    pub(crate) run: Id,
    /// Whether this Space treats skills as instructions only.
    pub(crate) instructions_only: bool,
    /// The User the Bot acts for.
    pub(crate) acting: Id,
    /// The Vault, where an MCP server's credential lives.
    pub(crate) secrets: Option<&'a Secrets>,
    /// The Space's Group locks, for a Group tool that records a Handoff.
    pub(crate) groups: &'a crate::commands::GroupLocks,
    /// The command-plane locks, for the screen-size fence around a screen
    /// action's final generation check and dispatch.
    pub(crate) locks: &'a crate::commands::Locks,
    /// The Space's run dependencies, for a Group tool that starts a queued Run.
    pub(crate) deps: Option<&'a neha_bot::run::RunDeps>,
    /// Where this run records the Files an MCP answer carries.
    pub(crate) log: Option<RunLog<'a>>,
    /// The MCP tools this run offers, by the name the Model sees.
    pub(crate) mcp: McpCatalog,
    /// The screens the Space relays, so a run stands aside while a User holds
    /// its screen.
    pub(crate) screens: &'a crate::screens::Screens,
    /// The command authority shared with the server.
    pub(crate) plane: Option<&'a CommandPlane>,
    pub(crate) search_model: Option<RunModelSearchContext>,
    /// Why a served call wants the run to wait, once.
    pub(crate) standing_aside: Mutex<Option<Yield>>,
    /// Every other Computer this Run bound, by identifier.
    ///
    /// A slot is created only when an action names its Computer, so a Run
    /// that never leaves its Home Computer pays nothing and wakes no Worker.
    /// Each slot carries the SSH settings generation it was built from: a
    /// granted SSH Computer's settings or credential may change while this Run
    /// works, and an action after that change runs under the new settings
    /// instead of the snapshot the Run began with.
    pub(crate) granted: Mutex<HashMap<Id, (u64, Arc<RunRuntime>)>>,
    /// The Computer the last action ran on, so its picture is taken from the
    /// runtime that made it.
    pub(crate) last: Mutex<Option<Id>>,
    /// The picture a Computer-local MCP result returned inline, waiting for
    /// the loop to attach it beside the tool result.
    pub(crate) mcp_picture: Mutex<Option<neha_computer::Picture>>,
    /// MCP App HTML is staged until the action's result append. Keep its quota
    /// reservation until the next action (whose start proves the prior append
    /// completed) or until this Run drops, so no other write can consume the
    /// bytes between staging and that append.
    pub(crate) mcp_file_reservations: Mutex<Vec<FileReservation>>,
}
