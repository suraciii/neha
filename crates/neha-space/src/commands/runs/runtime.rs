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
use crate::commands::GroupLocks;
use crate::commands::plane::CommandPlane;
use crate::local::LocalPluginRoot;
use crate::remote::RemoteConnector;
use crate::secrets::Secrets;
use neha_blob::blobs::Blobs;
use neha_bot::process_sessions::LaunchSecrets;
use neha_bot::run::journal::{HANDOFF_NOTE, group_bot_members, resolve_handoff_target};
use neha_bot::run::{McpCatalog, ReasoningRedactor, RunActionRuntime, RunLog};

/// Widens the Space's concrete secrets handle to the Bot port.
fn bot_secrets(secrets: Option<&Secrets>) -> Option<&dyn neha_bot::ports::BotSecrets> {
    secrets.map(|secrets| secrets as &dyn neha_bot::ports::BotSecrets)
}
#[cfg(test)]
use crate::vault::VaultValueRef;
use crate::vault::{VaultSelection, secret_environment, secret_scrubber_selection};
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

/// Returns why this Run may not call one Computer's local MCP servers.
///
/// Re-checked at approval, when an answered card resumes, and at dispatch:
/// only the acting User who owns the Computer may, only on the Run's Home
/// Computer, only while its owner is attending the Run, only while that
/// Computer is not paused, and only while its channel is live and speaks the
/// Computer MCP version.
pub(crate) fn computer_mcp_denial(
    state: neha_record::state::StateRef<'_>,
    acting: Id,
    run: Id,
    target: Id,
    links: &dyn neha_bot::ports::BotLinksPort,
) -> Option<String> {
    let state = match state.read() {
        Ok(state) => state,
        Err(_) => return Some("the Space state is locked".to_owned()),
    };
    let Some(run) = state.runs.get(&run) else {
        return Some("the run is gone".to_owned());
    };
    let Some(bot) = state.bots.get(&run.bot) else {
        return Some("the Bot is gone".to_owned());
    };
    neha_bot::computer_access::computer_mcp_refusal(&state, run, bot, acting, target, links)
}

/// Converts one Computer MCP result into the action result and one inline
/// picture, scrubbing the Run's secrets from its text.
pub(crate) fn computer_mcp_action_result(
    outcome: neha::computer::McpToolResult,
    scrubber: &Scrubbed,
) -> (ActionResult, Option<neha_computer::Picture>) {
    let mut parts: Vec<String> = Vec::new();
    let mut picture: Option<neha_computer::Picture> = None;
    for block in outcome.content {
        match block {
            neha::computer::McpContentBlock::Text { text } => parts.push(text),
            neha::computer::McpContentBlock::Image { picture: wire } => {
                let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(&wire.bytes)
                    .ok()
                    .and_then(|bytes| {
                        neha_computer::picture::from_encoded(
                            &wire.media_type,
                            bytes,
                            wire.width,
                            wire.height,
                            wire.display_width,
                            wire.display_height,
                        )
                    });
                match decoded {
                    Some(decoded) if picture.is_none() => {
                        picture = Some(decoded);
                        parts.push("[image attached]".to_owned());
                    }
                    Some(_) => parts.push(
                        "[an additional image was omitted: one picture per tool result]".to_owned(),
                    ),
                    None => {
                        parts.push("[an image from the MCP server could not be decoded]".to_owned())
                    }
                }
            }
        }
    }
    let mut text = parts.join("\n");
    if text.trim().is_empty() {
        text = "(no output)".to_owned();
    }
    let text = scrubber.text(&text);
    if scrubber.as_secret_set().contains_unredacted_in_text(&text) {
        let result = if outcome.is_error {
            ActionResult::failed(String::new())
        } else {
            ActionResult::succeeded(ToolOutput::full(String::new()))
        };
        return (withheld_vault_result(result), None);
    }
    let text = bound_mcp_text(text);
    let result = if outcome.is_error {
        ActionResult::failed(text)
    } else {
        ActionResult::succeeded(ToolOutput::full(text))
    };
    (result, picture)
}

/// Turns one Computer MCP error into a result scrubbed of the Run's secrets.
///
/// Fails closed: if the scrubber cannot prove the text is clean, the result
/// is replaced by the neutral withheld note instead of returning it.
fn computer_mcp_failure(detail: &str, scrubber: &Scrubbed) -> ActionResult {
    let text = scrubber.text(detail);
    if scrubber.as_secret_set().contains_unredacted_in_text(&text) {
        return withheld_vault_result(ActionResult::failed(String::new()));
    }
    ActionResult::failed(bound_mcp_text(text))
}

/// Bounds one Computer MCP result or error with the same 256 KiB limit the
/// Computer applies to result text, so a failed call cannot carry more than a
/// successful one into the record or the Model.
fn bound_mcp_text(mut text: String) -> String {
    const LIMIT: usize = neha_computer::local::mcp::MAX_RESULT_TEXT_BYTES;
    const MARKER: &str = "\n[truncated]";
    if text.len() <= LIMIT {
        return text;
    }
    let mut end = LIMIT.saturating_sub(MARKER.len()).min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(MARKER);
    text
}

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

/// A pause between a process frame's last awaited preparation and its send.
///
/// A test uses it to revoke a Grant, stop the Run, or start a drain while the
/// frame is ready to leave but not yet sent.
#[cfg(feature = "test-support")]
type DispatchPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(feature = "test-support")]
static PROCESS_DISPATCH_PAUSES: Mutex<Option<HashMap<Id, DispatchPause>>> = Mutex::new(None);

/// Installs a pause before the next process frame leaves; returns (reached, release).
#[cfg(feature = "test-support")]
pub(crate) fn pause_process_dispatch_for_test(run: Id) -> DispatchPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    PROCESS_DISPATCH_PAUSES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(run, pause.clone());
    pause
}

/// Waits before one process frame leaves, when a test installed a pause.
#[cfg(feature = "test-support")]
async fn pause_process_dispatch(run: Id) {
    let pause = PROCESS_DISPATCH_PAUSES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_mut()
        .and_then(|pauses| pauses.remove(&run));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// No pause outside a test build.
#[cfg(not(feature = "test-support"))]
async fn pause_process_dispatch(_run: Id) {}

/// The Conversation identity one background process belongs to.
///
/// The tuple is written to the durable row once and then revalidated on every
/// read, write, stop, and wake: a member who left, a Board that was archived,
/// or a Thread that moved closes the process instead of letting a stale Run
/// reach it.
struct BackgroundStart {
    /// The Space-derived ownership key; never model input.
    owner_key: String,
    /// The Conversation the process belongs to.
    chat: Id,
    /// The Group Thread it belongs to, when its Conversation is a Group.
    thread: Option<Id>,
    /// The Message whose Run started it, the anchor a wake is routed through.
    origin_message: Id,
    /// The User whose access authorized the start.
    acting: Id,
    /// Whether it runs on a Hosted Computer that bills by wake time.
    hosted: bool,
}

/// Returns the session one managed process call addresses, when it names one.
fn process_call_session(call: &neha_computer::ProcessCall) -> Option<&str> {
    match call {
        neha_computer::ProcessCall::Read { session, .. }
        | neha_computer::ProcessCall::Write { session, .. }
        | neha_computer::ProcessCall::Stop { session } => Some(session),
        neha_computer::ProcessCall::Start { .. } | neha_computer::ProcessCall::List => None,
    }
}

/// Returns the one-shot watch one call arms or spends, if it names it.
fn process_call_watch(call: &neha_computer::ProcessCall) -> Option<u32> {
    match call {
        neha_computer::ProcessCall::Start {
            watch_idle_secs, ..
        }
        | neha_computer::ProcessCall::Read {
            watch_idle_secs, ..
        }
        | neha_computer::ProcessCall::Write {
            watch_idle_secs, ..
        } => *watch_idle_secs,
        neha_computer::ProcessCall::Stop { .. } | neha_computer::ProcessCall::List => None,
    }
}

/// Turns one manager answer into the tool result the loop records.
fn managed_reply(result: Result<neha_computer::ProcessReply, String>) -> ActionResult {
    match result {
        Ok(reply) => match serde_json::to_string(&reply) {
            Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
            Err(error) => {
                ActionResult::failed(format!("cannot describe the session's answer: {error}"))
            }
        },
        Err(message) => ActionResult::failed(message),
    }
}

/// Returns why one background process may not arm another silence watch.
///
/// An automatic wake is a provider call the User pays for, so one process may
/// arm only a bounded number of them between human Messages. Zero is an
/// explicit disarm and needs no budget; a process that already exited cannot
/// arm one either, because there is nothing left to observe.
pub(crate) fn watch_budget_refusal(
    row: &neha_record_sql::store::background::BackgroundProcessRow,
    watch: Option<u32>,
) -> Option<String> {
    watch.filter(|secs| *secs > 0)?;
    if row.status != neha_record_sql::store::background::BackgroundProcessStatus::Running {
        return Some(
            "this background process has already ended, so it cannot arm a silence watch; read its remaining output instead"
                .to_owned(),
        );
    }
    if row.consecutive_auto_wakes >= neha_bot::run::process_wake::MAX_PROCESS_AUTO_WAKES {
        return Some(format!(
            "this background process has used all {} automatic wakeups; wait for the User to write again before arming another watch (a read or write without watch_idle_secs, or watch_idle_secs 0, is still allowed)",
            neha_bot::run::process_wake::MAX_PROCESS_AUTO_WAKES
        ));
    }
    None
}

/// Turns one manager listing into the tool result the loop records.
fn managed_list(reply: neha_computer::ProcessListReply) -> ActionResult {
    match serde_json::to_string(&reply) {
        Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
        Err(error) => ActionResult::failed(format!("cannot describe the session listing: {error}")),
    }
}

/// The background-start eligibility rules, independent of one runtime handle.
///
/// Kept free so a unit test can state each context's Run, Bot, and Computer
/// without binding a channel: the rules are about the record, not a connection.
pub(crate) fn background_start_refusal(
    state: &neha_record::state::State,
    run_id: Id,
    bot_id: Id,
    acting: Id,
    target: Id,
) -> Option<String> {
    let run = state.runs.get(&run_id)?;
    if run.subagent.is_some() {
        return Some(
            "a Subagent cannot start a background process: its sessions end with the Subagent's Run, so a surviving process belongs to no Run. Start it from the main conversation instead"
                .to_owned(),
        );
    }
    match run.origin {
        neha::record::RunOrigin::User
        | neha::record::RunOrigin::BoardTask
        | neha::record::RunOrigin::ProcessEvent => {}
        neha::record::RunOrigin::StandingWork => {
            return Some(
                "Standing Work cannot start a background process: its standing Message is not a real Conversation anchor for a later wake"
                    .to_owned(),
            );
        }
        neha::record::RunOrigin::Subagent | neha::record::RunOrigin::SubagentDelivery => {
            return Some(
                "this Run was started by a Subagent, so it cannot own a background process that outlives it"
                    .to_owned(),
            );
        }
    }
    let bot = state.bots.get(&bot_id)?;
    if target != bot.computer {
        return Some(
            "a background process can start only on the Bot's own Home Computer, not on a Granted Computer"
                .to_owned(),
        );
    }
    let kind = state.computers.get(&target)?.kind.clone();
    if kind == "ssh" {
        return Some(
            "an SSH Computer cannot keep a background process; run it on a Local or Hosted Computer this Space hosts"
                .to_owned(),
        );
    }
    if kind == "local"
        && state.local_run_allowed(run_id)
        && !state.first_use_allowed(bot_id, acting, target)
    {
        return Some(
            "this Group allowed this Bot on the Computer for the current Run only; a background process outlives the Run, so allow the Bot on this Computer for good first"
                .to_owned(),
        );
    }
    None
}

/// Replaces each Workspace directory in a tool result with the redaction
/// marker, so a non-owner acting on a Local Computer never reads its path.
fn hide_workspace_paths(text: &str, prefixes: &[String]) -> String {
    let mut hidden = text.to_owned();
    for prefix in prefixes {
        let prefix = prefix.trim_end_matches(['/', '\\']);
        if !prefix.is_empty() && hidden.contains(prefix) {
            hidden = hidden.replace(prefix, neha::redact::REDACTED);
        }
    }
    hidden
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
    /// The local Package-data root, absent when this deployment refuses
    /// `stdio` MCP servers.
    pub(crate) local_plugins: Option<&'a LocalPluginRoot>,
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
}

impl RedactingRuntime<'_> {
    /// Returns the deployment's sign-in and egress policy.
    pub(crate) fn security(&self) -> crate::config::SecurityPolicy {
        self.plane
            .map(|plane| plane.config.policy.security.clone())
            .unwrap_or_default()
    }

    /// Returns the Bot-facing plane holder carried by this Run's log or deps.
    fn plane_holder(&self) -> Option<&neha_bot::ports::PlaneHolder> {
        self.log
            .as_ref()
            .map(|log| log.plane)
            .or_else(|| self.deps.map(|deps| deps.plane.as_ref()))
    }

    /// Returns whether the owning Space has stopped accepting work.
    fn is_closed(&self) -> bool {
        self.deps.is_some_and(|deps| deps.is_closed())
            || self.plane.is_some_and(|plane| plane.is_closed())
    }

    /// Returns this run's compiled redaction rule for one action's Vault values.
    pub(crate) fn scrubbed(&self, values: &[SecretString]) -> Scrubbed {
        Scrubbed::from_secret_values(self.secret.as_deref(), values)
    }

    /// Returns why this Run may not call one Computer's local MCP server.
    ///
    /// Re-checked at dispatch time, beside the app-control denial: the owner
    /// must be the acting User, the Computer must be the Run's Home Computer,
    /// the machine must not be paused, and its channel must be live and speak
    /// the Computer MCP version.
    fn computer_mcp_denial(&self, target: Id) -> Option<String> {
        let Some(log) = self.log.as_ref() else {
            return Some("this Run has no Computer channel".to_owned());
        };
        computer_mcp_denial(self.state, self.acting, self.run, target, log.links())
    }

    /// Calls one Computer-local MCP tool through its Computer's channel.
    ///
    /// Every success, failure, timeout, and refusal is scrubbed of the Run
    /// token and current and historical Vault values before the record or
    /// Model sees it; an unreadable Vault selection withholds the answer
    /// whole. The first inline picture is kept for the loop to attach beside
    /// the tool result.
    pub(crate) async fn computer_mcp_call(
        &self,
        _action: Id,
        tool: &neha_bot::run::ExposedMcpTool,
        arguments: &serde_json::Value,
    ) -> ActionResult {
        let Some(source) = &tool.computer else {
            return ActionResult::failed("this tool names no Computer MCP server");
        };
        let Some(scrubber) = self.computer_mcp_scrubber(source.computer).await else {
            return withheld_vault_result(ActionResult::failed(String::new()));
        };
        if let Some(reason) = self.computer_mcp_denial(source.computer) {
            return computer_mcp_failure(&reason, &scrubber);
        }
        let Some(log) = self.log.as_ref() else {
            return ActionResult::failed("this Run has no Computer channel");
        };
        let outcome = log
            .links()
            .mcp_call(
                source.computer,
                self.bot,
                &source.server,
                &tool.tool,
                arguments,
            )
            .await;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(reason) => return computer_mcp_failure(&reason, &scrubber),
        };
        let (result, picture) = computer_mcp_action_result(outcome, &scrubber);
        if let Some(picture) = picture
            && let Ok(mut slot) = self.mcp_picture.lock()
        {
            *slot = Some(picture);
        }
        result
    }

    /// Resolves the scrubber for one Computer MCP answer.
    ///
    /// The set joins this action's Vault selection with every value the source
    /// Computer was exposed to before, exactly as [`Self::finalize_result`]
    /// does for Computer actions. `None` means the Space cannot name every
    /// value, so the caller withholds the text fail-closed.
    async fn computer_mcp_scrubber(&self, computer: Id) -> Option<Scrubbed> {
        let selection = self.vault_selection().await.ok()?;
        if !selection.unreadable.is_empty() {
            tracing::warn!(
                target: "neha::vault",
                event = "vault.fail",
                "an unreadable Vault entry stops a Computer MCP answer"
            );
            return None;
        }
        let values = redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            computer,
            &selection,
        )
        .await?;
        Some(self.scrubbed(&values))
    }

    /// Resolves the Vault entries one action receives now.
    ///
    /// It reads the record and the sealed store each time, on purpose: the
    /// Vault is the User's, and the User may remove an entry while the Bot
    /// works. A value the Space cannot read is left out of the environment:
    /// the action still runs with the other entries. A strict caller (an MCP
    /// call, a recovered output) checks `unreadable` and refuses value-free
    /// instead of acting on a partial selection.
    pub(crate) async fn vault_selection(&self) -> Result<VaultSelection, String> {
        selected_vault_values(
            self.state,
            self.store,
            self.secrets,
            &self.system_env,
            self.acting,
            self.bot,
            self.run,
        )
        .await
    }

    /// Resolves only the Vault values a non-delivering action's scrubber
    /// needs; shell and process delivery stays on [`Self::vault_selection`].
    async fn vault_scrubber_selection(&self) -> Result<VaultSelection, String> {
        let Some(secrets) = self.secrets else {
            return Ok(VaultSelection::default());
        };
        secret_scrubber_selection(
            self.store,
            self.state,
            secrets,
            self.acting,
            self.bot,
            Some(self.run),
        )
        .await
    }

    /// Returns a failed action with the run's secrets removed from the text.
    ///
    /// An MCP server's own error is server-supplied text: it can echo its
    /// credential, URL, headers, or a Vault value an earlier action gave the
    /// server, so it passes through the unified `SecretSet` before it reaches
    /// the record and the Model.
    pub(crate) fn refused(
        &self,
        secrets: &crate::vault::SecretSet,
        detail: String,
    ) -> ActionResult {
        let scrubbed = secrets.scrub_text(&detail);
        if secrets.contains_unredacted_in_text(&scrubbed) {
            return ActionResult::failed(crate::commands::MCP_CREDENTIAL_REFUSAL);
        }
        ActionResult::failed(scrubbed)
    }

    /// Finalizes one Computer action's result: scrubs it or withholds it.
    ///
    /// The scrubber gets this action's delivered values plus every value the
    /// acting Computer was exposed to before. A historical value is
    /// redaction-only: opening it here never places it in the environment, the
    /// audit, the log, or the record; it only lets the result lose a copy the
    /// Computer's shared workspace may still hold, which a Bot that never
    /// selected the entry could otherwise echo.
    ///
    /// A historical entry that cannot be read now already has a value on the
    /// Computer that the Space cannot name, so the result is withheld whole
    /// with the neutral note instead of being scrubbed. The same withholding
    /// applies when the action's own selection named an entry this Computer was
    /// delivered before and that entry cannot be read now: its earlier value is
    /// unknown.
    #[cfg(test)]
    pub(crate) async fn finalize_result(
        &self,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
    ) -> neha_computer::ActionResult {
        self.finalize_result_for(self.computer, result, selection)
            .await
    }

    /// Finalizes one Computer action's result for `target`.
    ///
    /// A User acting for a Local Computer's owner sees the machine's
    /// directories; another User acting through a shared Bot does not.
    pub(crate) async fn finalize_result_for(
        &self,
        target: Id,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
    ) -> neha_computer::ActionResult {
        self.finalize_result_with_extra(target, result, selection, &[])
            .await
    }

    /// Finalizes one Computer action's result, also scrubbing any borrowed
    /// secret owner that was not copied into the ordinary selection values.
    async fn finalize_result_with_extra(
        &self,
        target: Id,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
        extra: &[&str],
    ) -> neha_computer::ActionResult {
        let Some(values) = redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            self.computer,
            selection,
        )
        .await
        else {
            return withheld_vault_result(result);
        };
        let scrubber = if extra.is_empty() {
            self.scrubbed(&values)
        } else {
            Scrubbed::new_with_extra(self.secret.as_deref(), &values, extra)
        };
        let result = self.hide_local_workspace(target, result);
        redacted_result(result, &scrubber)
    }

    /// Returns the Local Computer Workspace directories a non-owner acting for
    /// this Run must not see in a tool result.
    fn hidden_workspace_prefixes(&self, target: Id) -> Vec<String> {
        let computer = self
            .state
            .read()
            .ok()
            .and_then(|state| state.computers.get(&target).cloned());
        let Some(computer) = computer else {
            return Vec::new();
        };
        if computer.kind != "local" || computer.owner == self.acting {
            return Vec::new();
        }
        let mut prefixes = Vec::new();
        let pinned = if target == self.computer {
            self.inner.pinned_workspace()
        } else {
            self.granted.lock().ok().and_then(|granted| {
                granted
                    .get(&target)
                    .and_then(|(_, runtime)| runtime.pinned_workspace())
            })
        };
        if let Some(pinned) = pinned {
            prefixes.push(pinned);
        }
        if !computer.workspace.trim().is_empty() {
            prefixes.push(computer.workspace);
        }
        prefixes
    }

    /// Replaces the owner's Local Workspace paths in a tool result with the
    /// neutral redaction marker.
    fn hide_local_workspace(
        &self,
        target: Id,
        mut result: neha_computer::ActionResult,
    ) -> neha_computer::ActionResult {
        let prefixes = self.hidden_workspace_prefixes(target);
        if prefixes.is_empty() {
            return result;
        }
        result.output.text = hide_workspace_paths(&result.output.text, &prefixes);
        if let Some(error) = &mut result.error {
            *error = hide_workspace_paths(error, &prefixes);
        }
        if let Some(shell) = result.output.shell.as_mut() {
            shell.stdout = hide_workspace_paths(&shell.stdout, &prefixes);
        }
        result
    }

    /// Serves one managed process call, with the Vault and the withheld tail.
    ///
    /// A start is a shell command under the same fence, so it receives the
    /// Vault entries a shell would, records their use, and is approved as a
    /// shell. Every answer is scrubbed through the session's withheld tail: a
    /// byte reaches the Model only once the output that could complete a
    /// secret with it has arrived too.
    pub(crate) async fn run_process(
        &self,
        target: Option<Id>,
        mut call: neha_computer::ProcessCall,
    ) -> ActionResult {
        let target = target.unwrap_or(self.computer);
        if self.is_closed() {
            return ActionResult::failed("the Space is closed");
        }
        // The Computer may have begun to drain since the loop authorized this
        // call, and the owner may have revoked the grant while a card waited.
        if let Some(reason) = self.draining_denial(target) {
            return ActionResult::failed(reason);
        }
        if let Some(reason) = self.grant_denial(target) {
            return ActionResult::failed(reason);
        }
        let starting = matches!(call, neha_computer::ProcessCall::Start { .. });
        // Whether this call starts a background process. Only a main Run on
        // the Bot's own Home Computer may do so; the eligibility branch below
        // answers with the exact reason when it may not.
        let starting_background = matches!(
            &call,
            neha_computer::ProcessCall::Start {
                background: true,
                ..
            }
        );
        let mut background: Option<neha_record_sql::store::background::BackgroundProcessRow> = None;
        let mut background_start: Option<BackgroundStart> = None;
        if starting_background {
            if let Some(reason) = self.background_start_refusal(target) {
                return ActionResult::failed(reason);
            }
            // The durable table arrives with schema 44. A PostgreSQL Space
            // still rolling out the new reader version must not let a process
            // escape the record: SQLite answers `true` unconditionally, and a
            // mixed-version PostgreSQL deployment answers `false` until its
            // `--contract` step latches the table ready.
            match self.store.background_processes_ready().await {
                Ok(true) => {}
                Ok(false) => {
                    return ActionResult::failed(
                        "this Space is still rolling out background processes; try again after the upgrade completes",
                    );
                }
                Err(_) => {
                    return ActionResult::failed(
                        "the Space cannot confirm background process support right now; try again later",
                    );
                }
            }
            let Some((owner_key, start)) = self.derived_background_start(target) else {
                return ActionResult::failed(
                    "this Run has no Conversation to own a background process",
                );
            };
            background_start = Some(BackgroundStart { owner_key, ..start });
        }
        // A recorded background session is addressable only through the exact
        // ownership tuple. Every operation revalidates it, so a member who
        // left, a Board that was archived, or a revoked Grant closes the
        // session rather than letting a stale Model call through.
        if let Some(session) = process_call_session(&call)
            && let Ok(Some(row)) = self
                .store
                .background_process(target, session.to_owned())
                .await
        {
            if let Some(reason) = self.background_session_refusal(&row) {
                return ActionResult::failed(reason);
            }
            if let Some(reason) = watch_budget_refusal(&row, process_call_watch(&call)) {
                // The Computer-side watch is spent after it fires, so refusing
                // here leaves nothing armed; a previous arm that has not fired
                // is disarmed by the next read or write the Model makes
                // without a watch.
                return ActionResult::failed(reason);
            }
            background = Some(row);
        }
        let runtime = match self.runtime_for(target).await {
            Ok(runtime) => runtime,
            Err(error) => return ActionResult::failed(error),
        };
        // A lazy channel binds here, and the bind may wait for a Worker. The
        // checks above ran before that wait; the one below runs after it and
        // immediately before the frame, so a stop, a revocation, a drain, or
        // the Run's end that landed in between still stops it.
        if let Err(error) = runtime.bind().await {
            return ActionResult::failed(error);
        }
        // A Computer whose channel predates the process frames would drop the
        // whole channel on an unknown frame, and one older than
        // `PROCESS_CWD_WAIT_VERSION` would silently ignore `cwd` or
        // `wait_for_exit`. Plain reads on `< v17` clamp their wait to 30s so
        // rolling upgrades continue seamlessly.
        let list_owner = matches!(call, neha_computer::ProcessCall::List)
            .then(|| self.derived_owner_key())
            .flatten();
        let owner_key = background
            .as_ref()
            .map(|row| row.owner_key.clone())
            .or_else(|| {
                background_start
                    .as_ref()
                    .map(|start| start.owner_key.clone())
            })
            .or(list_owner);
        // A version 17 Computer still serves plain Run-bound sessions. It
        // cannot list an owner's background sessions, so that one field is
        // dropped instead of refusing a listing the Model may need for an
        // ordinary Run-bound session.
        let mut dispatch_owner = owner_key.clone();
        if let Some(version) = match runtime_channel_version(&runtime).await {
            Ok(version) => version,
            Err(error) => return ActionResult::failed(error),
        } {
            if let Some(reason) =
                crate::remote::process_call_version_refusal(version, &call, owner_key.as_deref())
            {
                if !(matches!(call, neha_computer::ProcessCall::List)
                    && version < neha_computer::channel::PROCESS_BACKGROUND_VERSION)
                {
                    return ActionResult::failed(reason);
                }
                dispatch_owner = None;
            }
            if version < neha_computer::channel::PROCESS_CWD_WAIT_VERSION
                && let neha_computer::ProcessCall::Read { wait_ms, .. } = &mut call
            {
                *wait_ms = (*wait_ms).min(crate::remote::LEGACY_PROCESS_READ_WAIT_MS);
            }
        }
        // One selection decides the environment, the audit, and the scrubber of
        // this call: the Vault may have changed since the call before it.
        let selection = match if starting {
            self.vault_selection().await
        } else {
            self.vault_scrubber_selection().await
        } {
            Ok(selection) => selection,
            Err(error) => return ActionResult::failed(error),
        };
        // A background process must not receive the short-lived Bot token:
        // the token is bound to the Run that started it and is revoked at
        // `RunFinished`, so injecting it would only leave a credential that
        // answers 401 later. Vault variables and secret files still apply.
        let environment = if starting_background {
            selection
                .environment
                .iter()
                .filter(|(key, _)| key != "NEHA_BOT_TOKEN")
                .cloned()
                .collect::<Vec<_>>()
        } else {
            selection.environment.clone()
        };
        if starting {
            runtime.set_env(plain_secret_pairs(&environment));
            runtime.set_secret_files(plain_secret_pairs(&selection.secret_files));
            if let Err(error) = self.audit_vault_use(&selection.entries, target).await {
                return ActionResult::failed(format!(
                    "the Vault's use could not be recorded: {error}"
                ));
            }
        } else {
            // A session already holds what it was given; a later read must not
            // hand it another Run's credentials.
            runtime.set_env(Vec::new());
            runtime.set_secret_files(Vec::new());
        }
        // The startup redaction rules are resolved before the process exists:
        // a session the Space cannot scrub is never started. A failure here
        // still answers with the neutral withholding result, so the Model
        // learns nothing about the values involved.
        let launch = if starting {
            let Some(values) = self.startup_redaction_values(target, &selection).await else {
                return withheld_vault_result(ActionResult::failed(String::new()));
            };
            // A start's display label is Model free text like a summary: it
            // passes the same Vault erasure rule before the process manager,
            // session registry, or durable row sees it. A label that matches a
            // secret is dropped; the command still starts.
            let scrubber = self.scrubbed(&values);
            if let neha_computer::ProcessCall::Start { label, .. } = &mut call {
                let cleaned = label.as_deref().and_then(|label| {
                    sanitize_summary(label, &scrubber, neha_loop::tools::MAX_PROCESS_LABEL_CHARS)
                });
                *label = cleaned;
            }
            Some(std::sync::Arc::new(LaunchSecrets {
                token: self.secret.as_deref().map(SecretString::from),
                values,
            }))
        } else {
            None
        };
        // A read or a stop names the Computer cursors the Space stopped
        // reading at: the Model counts the bytes it was answered, and the
        // withheld tail moves that count. The window translates back.
        let cursors = match &call {
            neha_computer::ProcessCall::Read { session, .. }
            | neha_computer::ProcessCall::Stop { session } => {
                let (stdout, stderr) = self.process_sessions().cursors(target, session);
                neha_computer::local::ProcessCursors { stdout, stderr }
            }
            _ => neha_computer::local::ProcessCursors::default(),
        };
        // Register the Run on the target before its start frame leaves. A
        // failure, a cancellation, or a timeout on that frame may leave a
        // session the Space never learned a session id for; the Run's end can
        // still end it by (bot, run) when the Computer was named this early.
        if starting && !starting_background {
            self.process_sessions().opening(target, self.bot, self.run);
        }
        // The connection the request travels on. A session's answer is
        // registered under it, so one that arrives after a replacement
        // registers nothing under the new connection.
        let connection = self.connection(target);
        // The last word before the frame: the Vault selection, the audit, and
        // the startup rules are all awaited work, and a stop, a revocation, a
        // drain, or the Run's end can land during any of them. The check runs
        // after that work, next to the dispatch, so none of them executes.
        pause_process_dispatch(self.run).await;
        if let Some(reason) = self.process_refusal(target) {
            return ActionResult::failed(reason);
        }
        // The frame may then wait for room in the channel's queue. The same
        // check has the last word once the room is there, with nothing
        // awaiting between it and the queue, so a revocation that lands
        // during that wait still stops the frame.
        let call_for_dispatch = call.clone();
        let result = match &*runtime {
            // A Computer this Space runs itself keeps its sessions in the
            // Space's own manager. Background sessions need the owner key on
            // every request, which the channel-shaped `Runtime::process`
            // cannot name, so they go to the manager directly.
            RunRuntime::Managed(local) if starting_background => match background_start.as_ref() {
                Some(start) => {
                    self.start_managed_background(
                        local,
                        target,
                        &call,
                        start,
                        &environment,
                        &selection,
                    )
                    .await
                }
                None => ActionResult::failed("this start lost its ownership metadata"),
            },
            RunRuntime::Managed(_) if owner_key.is_some() => {
                self.call_managed_background(
                    target,
                    call_for_dispatch,
                    dispatch_owner.as_deref().unwrap_or_default(),
                    cursors,
                )
                .await
            }
            RunRuntime::Remote(remote) => {
                remote
                    .process_as(
                        self.run,
                        call_for_dispatch,
                        cursors,
                        dispatch_owner.as_deref(),
                        || self.process_refusal(target),
                    )
                    .await
            }
            RunRuntime::Ssh(_) => ActionResult::failed(
                "an SSH Computer does not run managed process sessions; run them on a Computer this Space hosts",
            ),
            _ => {
                runtime
                    .process(self.bot, self.run, call_for_dispatch, cursors, || {
                        self.process_refusal(target)
                    })
                    .await
            }
        };
        self.finish_process(
            target,
            &call,
            result,
            &selection,
            launch,
            connection.as_deref(),
            background_start.as_ref(),
            dispatch_owner.as_deref(),
        )
        .await
    }

    /// Returns why this Run may not start a background process on a Computer.
    ///
    /// The rules close the ways a lasting process could escape the Run-level
    /// consent a single turn was given: a Subagent ends with its Run, a Granted
    /// Computer is only reachable for a User-originated turn, Standing Work
    /// holds a synthetic Message id that cannot anchor a Thread, and a Group's
    /// FirstUseLocal card covers only the Run that answered it.
    fn background_start_refusal(&self, target: Id) -> Option<String> {
        let state = match self.state.read() {
            Ok(state) => state,
            Err(_) => return Some("the Space state is locked".to_owned()),
        };
        background_start_refusal(&state, self.run, self.bot, self.acting, target)
    }

    /// Derives the ownership key and durable metadata of one background start.
    ///
    /// The key is never model input: it hashes the Conversation, its Thread,
    /// and the acting User. The same tuple also revalidates every later read,
    /// write, stop, and wake.
    fn derived_background_start(&self, target: Id) -> Option<(String, BackgroundStart)> {
        let state = self.state.read().ok()?;
        let run = state.runs.get(&self.run)?;
        let owner_key = neha_bot::process_events::owner_key(run.chat, run.thread_id, run.acting);
        let hosted = state
            .computers
            .get(&target)
            .is_some_and(|view| view.kind == "hosted");
        Some((
            owner_key.clone(),
            BackgroundStart {
                owner_key,
                chat: run.chat,
                thread: run.thread_id,
                origin_message: run.message,
                acting: run.acting,
                hosted,
            },
        ))
    }

    /// Derives the current Run's ownership key for a background listing.
    fn derived_owner_key(&self) -> Option<String> {
        let state = self.state.read().ok()?;
        let run = state.runs.get(&self.run)?;
        Some(neha_bot::process_events::owner_key(
            run.chat,
            run.thread_id,
            run.acting,
        ))
    }

    /// Returns why one recorded background session is not reachable here.
    ///
    /// The durable tuple is the authority, and the live access checks follow
    /// it: a member who left, a Board that was archived, or a Conversation the
    /// Bot may no longer act in closes the session even while its Computer
    /// still runs it.
    fn background_session_refusal(
        &self,
        row: &neha_record_sql::store::background::BackgroundProcessRow,
    ) -> Option<String> {
        if row.bot_id != self.bot {
            return Some("this background process belongs to another Bot".to_owned());
        }
        let state = match self.state.read() {
            Ok(state) => state,
            Err(_) => return Some("the Space state is locked".to_owned()),
        };
        let run = state.runs.get(&self.run)?;
        if run.chat != row.chat_id
            || run.thread_id != row.thread_id
            || run.acting != row.acting_user_id
        {
            return Some(
                "this background process belongs to another Conversation or User, so this Run cannot reach it"
                    .to_owned(),
            );
        }
        if !state.reads_conversation(row.chat_id, row.acting_user_id)
            || !state.can_act_in_conversation(row.chat_id, row.bot_id, row.acting_user_id)
        {
            return Some(
                "the background process's owner can no longer act in this Conversation".to_owned(),
            );
        }
        if state
            .container_kind(row.chat_id)
            .is_some_and(|kind| kind == neha_record::state::ContainerKind::Board)
            && state
                .boards
                .get(&row.chat_id)
                .is_some_and(|board| board.archived)
        {
            return Some(
                "this Board is archived, so its background processes are not reachable".to_owned(),
            );
        }
        None
    }

    /// Starts one background session in this process's own manager.
    ///
    /// The Space's `Runtime::process` path cannot name an owner key, so this
    /// mirrors it with the manager's background identity. The environment and
    /// file credentials are the ones this call already resolved; a background
    /// process gets no Bot token.
    async fn start_managed_background(
        &self,
        local: &neha_computer::LocalRuntime,
        computer: Id,
        call: &neha_computer::ProcessCall,
        start: &BackgroundStart,
        environment: &[(String, SecretString)],
        selection: &VaultSelection,
    ) -> ActionResult {
        let environment = plain_secret_pairs(environment);
        let secret_files = plain_secret_pairs(&selection.secret_files);
        let neha_computer::ProcessCall::Start {
            command,
            cwd,
            pty,
            wait_ms,
            label,
            notify_on_exit,
            watch_idle_secs,
            watch_max_secs,
            ..
        } = call
        else {
            return ActionResult::failed("this is not a process start");
        };
        let Some(plane) = self.plane else {
            return ActionResult::failed("the Space has no command plane");
        };
        let manager = plane.local_process_manager(computer);
        let request = neha_computer::local::ProcessStartRequest {
            bot: &self.bot.to_string(),
            run: &self.run.to_string(),
            command,
            cwd: cwd.as_deref(),
            pty: *pty,
            wait: std::time::Duration::from_millis(*wait_ms),
            env: &environment,
            secret_files: &secret_files,
            background: true,
            owner_key: Some(&start.owner_key),
            label: label.as_deref(),
            notify_on_exit: *notify_on_exit,
            watch: watch_idle_secs
                .filter(|secs| *secs > 0)
                .map(|secs| neha_computer::local::WatchRequest::from_secs(secs, *watch_max_secs)),
            // A Hosted Computer bills by the second, so its lifetime limits
            // are enforced inside the manager too: the Space sweep is the
            // belt to this brace, not the only guard.
            max_ttl: start
                .hosted
                .then_some(neha_computer::local::HOSTED_BACKGROUND_MAX_TTL),
            unwatched_idle_ttl: start
                .hosted
                .then_some(neha_computer::local::HOSTED_BACKGROUND_UNWATCHED_IDLE_TTL),
        };
        match manager.start_now(local, request).await {
            Ok(reply) => match serde_json::to_string(&reply) {
                Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
                Err(error) => {
                    ActionResult::failed(format!("cannot describe the session's output: {error}"))
                }
            },
            Err(message) => ActionResult::failed(message),
        }
    }

    /// Serves one background read, write, stop, or list in this process's own
    /// manager.
    async fn call_managed_background(
        &self,
        computer: Id,
        call: neha_computer::ProcessCall,
        owner_key: &str,
        cursors: neha_computer::local::ProcessCursors,
    ) -> ActionResult {
        let Some(plane) = self.plane else {
            return ActionResult::failed("the Space has no command plane");
        };
        let manager = plane.local_process_manager(computer);
        let bot = self.bot.to_string();
        let owner = neha_computer::local::SessionOwner::Background {
            bot: &bot,
            owner_key,
        };
        match call {
            neha_computer::ProcessCall::Read {
                session,
                wait_ms,
                wait_for_exit,
                view,
                watch_idle_secs,
                ..
            } => managed_reply(
                manager
                    .read(
                        owner,
                        &session,
                        cursors,
                        std::time::Duration::from_millis(wait_ms),
                        wait_for_exit,
                        view,
                        watch_idle_secs.map(neha_computer::local::WatchUpdate::from_secs),
                    )
                    .await,
            ),
            neha_computer::ProcessCall::Write {
                session,
                input,
                signal,
                watch_idle_secs,
            } => managed_reply(
                manager
                    .write(
                        owner,
                        &session,
                        input.as_deref(),
                        signal,
                        watch_idle_secs.map(neha_computer::local::WatchUpdate::from_secs),
                    )
                    .await,
            ),
            neha_computer::ProcessCall::Stop { session } => {
                managed_reply(manager.stop(owner, &session, cursors).await)
            }
            neha_computer::ProcessCall::List => managed_list(
                manager
                    .list_for(&bot, &self.run.to_string(), Some(owner_key), false)
                    .await,
            ),
            neha_computer::ProcessCall::Start { .. } => {
                ActionResult::failed("a background start is not a follow-up call")
            }
        }
    }

    /// Returns the connection a process answer for one Computer travels on.
    ///
    /// A Computer with a channel is identified by the connection that carries
    /// the request; a Computer this Space runs itself has none.
    fn connection(&self, target: Id) -> Option<String> {
        let links = self.plane.map(|plane| &plane.links)?;
        links
            .link(target)
            .and_then(|link| link.connection().map(ToOwned::to_owned))
    }

    /// Returns the Space's managed session registry.
    fn process_sessions(&self) -> Arc<neha_bot::process_sessions::ProcessSessions> {
        self.plane
            .map(|plane| plane.process_sessions())
            .or_else(|| self.plane_holder().map(|plane| plane.process_sessions()))
            .unwrap_or_default()
    }

    /// Marks the Computer interactive because a Run registered a background
    /// process on it.
    ///
    /// A background process is work a person can follow: when the Run that
    /// started it ends, the Computer keeps the interactive idle window rather
    /// than the short one a silent check gets.
    fn mark_background_interactive(&self, computer: Id) {
        if let Some(runtime) = self.plane.and_then(|plane| plane.worker_runtime.as_ref()) {
            runtime.mark_interactive(computer);
        }
    }

    /// Scrubs one process answer through its session's withheld tail.
    ///
    /// A session's answer is scrubbed with the rules it started under plus the
    /// target Computer's current rules. When the startup rules cannot be
    /// named, as after a Space restart, the answer is withheld: a value the
    /// session still holds could otherwise be printed unscrubbed.
    #[allow(clippy::too_many_arguments)]
    async fn finish_process(
        &self,
        computer: Id,
        call: &neha_computer::ProcessCall,
        result: ActionResult,
        selection: &VaultSelection,
        launch: Option<std::sync::Arc<LaunchSecrets>>,
        connection: Option<&str>,
        background_start: Option<&BackgroundStart>,
        owner_key: Option<&str>,
    ) -> ActionResult {
        let windowed = matches!(
            call,
            neha_computer::ProcessCall::Start { .. }
                | neha_computer::ProcessCall::Read { .. }
                | neha_computer::ProcessCall::Stop { .. }
        );
        let launch = if windowed {
            match call {
                neha_computer::ProcessCall::Start { .. } => launch,
                neha_computer::ProcessCall::Read { session, .. }
                | neha_computer::ProcessCall::Stop { session } => {
                    match self.process_sessions().launch_secrets(computer, session) {
                        Some(launch) => Some(launch),
                        None => return withheld_vault_result(result),
                    }
                }
                _ => None,
            }
        } else {
            None
        };
        let Some(values) = redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            computer,
            selection,
        )
        .await
        else {
            return withheld_vault_result(result);
        };
        let scrubber = match &launch {
            Some(launch) => self.process_scrubber(launch, &values),
            None => self.scrubbed(&values),
        };
        // A failed call changes no state: no session was registered, no row
        // was written, no watch was armed.
        let succeeded = result.status == neha_computer::ActionStatus::Succeeded;
        if succeeded && windowed {
            let launched_reply =
                serde_json::from_str::<neha_computer::ProcessReply>(&result.output.text).ok();
            if let (Some(start), Some(reply), Some(launch)) =
                (background_start, launched_reply.as_ref(), launch.clone())
            {
                // Register the background session before the row: an exit that
                // races the start answer is remembered by the registry, and the
                // row records the already-ended state.
                let active = self.process_sessions().opened_background(
                    computer,
                    self.bot,
                    &start.owner_key,
                    &reply.session,
                    Some(launch.clone()),
                );
                // The process now outlives this action: from here the Desktop
                // is doing work a person can follow, so it keeps the
                // interactive idle window once the Run ends.
                self.mark_background_interactive(computer);
                let command = match call {
                    neha_computer::ProcessCall::Start { command, .. } => command.as_str(),
                    _ => "",
                };
                if let Err(reason) = self
                    .record_background_start(
                        computer,
                        start,
                        call,
                        reply,
                        command,
                        &scrubber,
                        Some(std::sync::Arc::clone(&launch)),
                        active,
                    )
                    .await
                {
                    // The Computer accepted a process the Space cannot record.
                    // Left alone it would run (and bill) as an orphan no read,
                    // stop, cascade, or wake could ever reach, so the start is
                    // undone and its output is never handed to the Model.
                    self.stop_unrecorded_background(computer, start, reply)
                        .await;
                    return ActionResult::failed(reason);
                }
            }
        }
        let result = if succeeded && windowed {
            self.window_process_result(
                computer, call, result, &scrubber, launch, connection, owner_key,
            )
            .await
        } else if succeeded
            && matches!(call, neha_computer::ProcessCall::List)
            && owner_key.is_some()
        {
            self.enrich_process_list(computer, result, owner_key.unwrap_or_default())
                .await
        } else {
            result
        };
        let result = self.hide_local_workspace(computer, result);
        redacted_result(result, &scrubber)
    }

    /// Writes the durable row and sealed launch rules of one background start.
    #[allow(clippy::too_many_arguments)]
    async fn record_background_start(
        &self,
        computer: Id,
        start: &BackgroundStart,
        call: &neha_computer::ProcessCall,
        reply: &neha_computer::ProcessReply,
        command: &str,
        scrubber: &Scrubbed,
        launch: Option<std::sync::Arc<LaunchSecrets>>,
        active: bool,
    ) -> Result<(), String> {
        let neha_computer::ProcessCall::Start {
            cwd,
            pty: _,
            label,
            notify_on_exit,
            watch_idle_secs,
            watch_max_secs,
            ..
        } = call
        else {
            return Ok(());
        };
        let now = neha::time::Timestamp::now().as_microseconds() / 1_000;
        let watch_idle_secs = watch_idle_secs.filter(|secs| *secs > 0);
        let watch_max_secs = watch_idle_secs
            .map(|_| watch_max_secs.unwrap_or(neha_computer::local::DEFAULT_WATCH_MAX_SECS));
        let label = sanitize_summary(
            label.as_deref().unwrap_or_default(),
            scrubber,
            neha_loop::tools::MAX_PROCESS_LABEL_CHARS,
        )
        .unwrap_or_default();
        let row = neha_record_sql::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: reply.session.clone(),
            bot_id: self.bot,
            chat_id: start.chat,
            thread_id: start.thread,
            origin_message_id: start.origin_message,
            acting_user_id: start.acting,
            owner_key: start.owner_key.clone(),
            label: neha_bot::process_events::clean_text(
                &label,
                neha_bot::process_events::MAX_LABEL_CHARS,
            ),
            command_summary: neha_bot::process_events::clean_text(
                &scrubber.text(command),
                neha_bot::process_events::MAX_SUMMARY_CHARS,
            ),
            cwd: cwd.clone().unwrap_or_default(),
            pty: reply.pty,
            notify_on_exit: *notify_on_exit,
            // The Computer armed the start's watch before it answered, so the
            // row is born with the generation a fired frame would name.
            watch_id: reply.watch_id,
            watch_idle_secs,
            watch_max_secs,
            consecutive_auto_wakes: 0,
            status: if reply.exited {
                neha_record_sql::store::background::BackgroundProcessStatus::Exited
            } else {
                neha_record_sql::store::background::BackgroundProcessStatus::Running
            },
            exit_code: reply.exit_code,
            created_at: now,
            updated_at: now,
            exited_at: reply.exited.then_some(now),
            expires_at: if start.hosted && !reply.exited {
                Some(
                    now.saturating_add(
                        i64::try_from(neha_computer::local::HOSTED_BACKGROUND_MAX_TTL.as_millis())
                            .unwrap_or(i64::MAX),
                    ),
                )
            } else {
                None
            },
        };
        if let Err(error) = self.store.insert_background_process(row.clone()).await {
            tracing::warn!(
                target: "neha::process",
                event = "process.row_write_failed",
                computer = %computer,
                error = %error,
                "a background process's durable row could not be written"
            );
            return Err(format!(
                "the Computer started the background process but this Space could not record it, so it was stopped: {error}"
            ));
        }
        if let (Some(launch), Some(secrets)) = (launch, self.secrets)
            && let Err(error) = neha_bot::process_events::store_launch_secrets(
                secrets,
                computer,
                &row.session_id,
                &launch,
            )
            .await
        {
            tracing::warn!(
                target: "neha::process",
                event = "process.secret_write_failed",
                computer = %computer,
                error = %error,
                "a background process's launch rules could not be stored; its output will be withheld after a restart"
            );
        }
        if let Some(plane) = self.plane {
            plane
                .links
                .notify_background_changed(computer, Some(start.acting));
            // A short watch can fire while this answer is still in flight: the
            // row now exists, so its wake must not be lost.
            if let Some(holder) = self.plane_holder() {
                neha_bot::process_events::flush_early_watch(holder, computer, &row.session_id)
                    .await;
            }
        }
        if !active {
            // The process ended before its start answer registered it. The
            // exit is already durable, and the wake is owed if the start asked
            // for one.
            if let Some(deps) = self
                .plane
                .as_ref()
                .and_then(|plane| plane.process_sessions().event_scope())
                .and_then(|scope| scope.upgrade())
            {
                neha_bot::process_events::wake_unregistered_exit(
                    &deps,
                    computer,
                    row.session_id.clone(),
                    "the process ended before the Space registered it",
                )
                .await;
            }
        }
        Ok(())
    }

    /// Undoes one background start whose durable row could not be written.
    ///
    /// The session was registered in memory before the row, so both the
    /// Computer and this process must forget it: the Computer is told to stop
    /// exactly this session (never a broader scope), any launch rules already
    /// sealed are removed, and the registry drops the entry. A failed stop
    /// leaves the process to the next `ProcessSync`, which treats a session
    /// with no durable row as an orphan and stops it.
    async fn stop_unrecorded_background(
        &self,
        computer: Id,
        start: &BackgroundStart,
        reply: &neha_computer::ProcessReply,
    ) {
        if let Some(secrets) = self.secrets {
            neha_bot::process_events::delete_launch_secrets(secrets, computer, &reply.session)
                .await;
        }
        self.process_sessions()
            .forget_background(computer, &reply.session);
        if let Some(manager) = self.process_sessions().manager_if_any(computer) {
            manager.stop_scope(
                &self.bot.to_string(),
                Some(&start.owner_key),
                Some(&reply.session),
            );
            return;
        }
        let Some(plane) = &self.plane else {
            return;
        };
        let Some(link) = plane.links.link(computer) else {
            return;
        };
        if link.channel_version() < neha_computer::channel::PROCESS_BACKGROUND_VERSION {
            return;
        }
        link.notify_reliably(neha_computer::HostFrame::ProcessStopScope {
            bot: self.bot.to_string(),
            owner_key: Some(start.owner_key.clone()),
            session: Some(reply.session.clone()),
        });
    }

    /// Applies the session's withheld tail to one successful answer.
    #[allow(clippy::too_many_arguments)]
    async fn window_process_result(
        &self,
        computer: Id,
        call: &neha_computer::ProcessCall,
        result: ActionResult,
        scrubber: &Scrubbed,
        launch: Option<std::sync::Arc<LaunchSecrets>>,
        connection: Option<&str>,
        owner_key: Option<&str>,
    ) -> ActionResult {
        let Ok(reply) = serde_json::from_str::<neha_computer::ProcessReply>(&result.output.text)
        else {
            // A listing carries no stream output to window.
            return result;
        };
        let sessions = self.process_sessions();
        if matches!(call, neha_computer::ProcessCall::Start { .. }) {
            let Some(launch) = launch else {
                return ActionResult::failed(
                    "this session's startup rules are missing, so its answer was withheld",
                );
            };
            // A background start registered itself in `finish_process`; a
            // Run-bound one still registers here.
            if matches!(
                call,
                neha_computer::ProcessCall::Start {
                    background: false,
                    ..
                }
            ) && !sessions.opened(
                computer,
                self.bot,
                self.run,
                &reply.session,
                launch,
                connection,
            ) {
                // The connection that started the session was replaced before
                // its answer was registered: the Computer ended the session
                // with that connection, and nothing may be tracked under the
                // new one.
                return ActionResult::failed(
                    "the Computer reconnected before the session's start was answered, so the session is gone; start it again",
                );
            }
        }
        if reply.exited {
            if owner_key.is_some() {
                sessions.background_ended(computer, &reply.session);
            } else {
                sessions.ended(computer, self.run, &reply.session, connection);
            }
        }
        // A read names the cursors the Model was last answered at; a start
        // reads from the beginning and a stop carries none.
        let expected = match call {
            neha_computer::ProcessCall::Start { .. } => Some((0, 0)),
            neha_computer::ProcessCall::Read {
                stdout_cursor,
                stderr_cursor,
                view,
                ..
            } if view.is_stream() => Some((*stdout_cursor, *stderr_cursor)),
            _ => None,
        };
        if !reply.stdout.text.is_empty() || !reply.stderr.text.is_empty() {
            sessions.touch_output(computer, &reply.session);
        }
        let reply = match sessions.windowed(computer, expected, reply, scrubber) {
            Ok(reply) => reply,
            Err(message) => return ActionResult::failed(message),
        };
        // The rendered screen is not part of the stream window, so it is
        // scrubbed here, before serialization. Scrubbing the serialized JSON
        // instead would miss a short secret whose `"`, `\`, or newline
        // `serde_json` escapes first.
        let mut reply = reply;
        if let Some(screen) = reply.screen.as_mut() {
            screen.content = scrubber.text(&screen.content);
        }
        if owner_key.is_some() {
            // A read or write may arm or spend the one-shot silence watch; the
            // durable row carries what the next list shows and what the wake
            // text explains.
            if let Some(secs) = process_call_watch(call)
                && !matches!(call, neha_computer::ProcessCall::Start { .. })
            {
                let max_secs = match call {
                    neha_computer::ProcessCall::Start { watch_max_secs, .. } => *watch_max_secs,
                    _ => None,
                };
                if let Some(holder) = self.plane_holder() {
                    neha_bot::process_events::record_watch_request(
                        holder,
                        computer,
                        &reply.session,
                        reply.watch_id,
                        Some(secs),
                        max_secs,
                    )
                    .await;
                }
            }
        }
        // A stop that left the process running keeps its record: the session
        // still holds the Computer awake and keeps its read window, so a later
        // stop or read finds it. Only an ended session gives them up.
        if matches!(call, neha_computer::ProcessCall::Stop { .. }) && reply.exited {
            if let Some(holder) = self.plane_holder() {
                neha_bot::process_events::stop_background(
                    holder,
                    computer,
                    &reply.session,
                    owner_key,
                )
                .await;
            }
            sessions.finished(computer, &reply.session);
        }
        match serde_json::to_string(&reply) {
            Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
            Err(error) => {
                ActionResult::failed(format!("cannot describe the session's output: {error}"))
            }
        }
    }

    /// Merges the Computer's listing with the Space's durable metadata.
    async fn enrich_process_list(
        &self,
        computer: Id,
        result: ActionResult,
        owner_key: &str,
    ) -> ActionResult {
        let Ok(listed) =
            serde_json::from_str::<neha_computer::ProcessListReply>(&result.output.text)
        else {
            return result;
        };
        let rows = neha_bot::process_events::owner_rows(self.store, self.bot, owner_key).await;
        let sessions = self.process_sessions();
        let entries = listed
            .sessions
            .iter()
            .map(|info| {
                let row = info
                    .background
                    .then(|| rows.iter().find(|row| row.session_id == info.session));
                let cursors = info
                    .background
                    .then(|| sessions.model_cursors(computer, &info.session));
                neha_bot::process_events::listing_entry(
                    info,
                    row.flatten(),
                    cursors,
                    sessions.last_output_age_secs(computer, &info.session),
                )
            })
            .collect::<Vec<_>>();
        match serde_json::to_string(&serde_json::json!({"sessions": entries})) {
            Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
            Err(error) => {
                ActionResult::failed(format!("cannot describe the session listing: {error}"))
            }
        }
    }

    /// Builds the scrubber one session answer is read through.
    ///
    /// The rules the session started under join the target Computer's current
    /// ones. The startup Bot token is added as a value too: a Run recovery may
    /// issue a new token, and the old one is still a secret the session holds.
    fn process_scrubber(&self, launch: &LaunchSecrets, current: &[SecretString]) -> Scrubbed {
        process_scrubber(self.secret.as_deref(), launch, current)
    }

    /// Resolves the redaction rules a session's start pins.
    ///
    /// The set is the same one the start's answer is scrubbed with: the
    /// selection this call delivers plus the historical values the target
    /// Computer may already hold. `None` means the Space cannot name every
    /// value, so the start must not happen.
    async fn startup_redaction_values(
        &self,
        computer: Id,
        selection: &VaultSelection,
    ) -> Option<Vec<SecretString>> {
        redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            computer,
            selection,
        )
        .await
    }

    /// Opens the historical values this Computer may still hold.
    ///
    /// `None` means the output must be withheld: a batch query failed, or a
    /// still-owned historical entry no longer opens or changed generation.
    /// Entries deleted or owned by another User are skipped.
    #[cfg(test)]
    pub(crate) async fn historical_values(
        &self,
        secrets: &Secrets,
        previous: Vec<VaultValueRef>,
    ) -> Option<Vec<SecretString>> {
        historical_values(self.state, self.store, secrets, self.acting, previous).await
    }

    /// The values a recovered action's output is scrubbed with.
    ///
    /// A recovered action's output can repeat a Vault value an earlier action
    /// received, so the selection must be readable before the output enters
    /// the record. When it cannot be read the action records a value-free
    /// failure instead of the unscrubbed output.
    pub(crate) async fn recovered_action_values(&self) -> Result<Vec<SecretString>, String> {
        let selection = self.vault_selection().await?;
        // A recovered output can repeat a value an earlier action received, so
        // the selection must be whole: a partial scrubber would record the
        // unreadable entry's value in plain text.
        if let Some(unreadable) = selection.unreadable.first() {
            tracing::warn!(
                target: "neha::vault",
                event = "vault.fail",
                entry = %unreadable.entry,
                name = %unreadable.name,
                "an unreadable Vault entry stops a recovered action"
            );
            return Err(format!(
                "I could not read the Vault entry \"{}\".",
                unreadable.name
            ));
        }

        Ok(selection.values)
    }

    /// Records one `neha.vault.used` per entry this action carries.
    ///
    /// The audit is written before the action runs: a use that cannot be
    /// recorded stops the action, so a credential never runs unaudited. An
    /// action whose selection is empty records nothing.
    pub(crate) async fn audit_vault_use(
        &self,
        entries: &[Id],
        computer: Id,
    ) -> Result<(), LoopError> {
        if entries.is_empty() {
            return Ok(());
        }
        let Some(log) = &self.log else {
            return Err(LoopError::Record(
                "this runtime cannot record a Vault use".to_owned(),
            ));
        };
        let drafts = entries
            .iter()
            .map(|entry| {
                log.bot_draft(
                    EventKind::VaultUsed,
                    json!({"entry": entry, "bot": self.bot, "computer": computer}),
                )
            })
            .collect();

        log.append(drafts).await
    }
    /// Returns what the Model sees when it loads a skill or one reference.
    pub(crate) async fn skill_text(
        &self,
        name: &str,
        reference: Option<&str>,
    ) -> Result<String, String> {
        let skill = {
            let state = self
                .state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?;
            state.skill_named(self.bot, name).cloned()
        };
        // A user Skill keeps its name; only when it is absent does the
        // read-only embedded guide with the same reserved name answer.
        let Some(skill) = skill else {
            let (guide, visible) = {
                let state = self
                    .state
                    .read()
                    .map_err(|_| "the Space state is locked".to_owned())?;
                let chat = state.runs.get(&self.run).map(|run| run.chat);
                let Some(guide) = neha::guides::get(name) else {
                    return Err(format!("the Bot has no skill named {name:?}"));
                };
                let screen_tools = self.log.as_ref().is_some_and(|log| {
                    neha_bot::run::screen_tools_visible(
                        &state,
                        self.bot,
                        self.acting,
                        self.run,
                        log.links(),
                    )
                });
                if !neha_bot::run::guide_visible(
                    &state,
                    self.bot,
                    self.acting,
                    Some(self.run),
                    chat,
                    screen_tools,
                    guide.name,
                ) {
                    return Err(format!("the Bot has no skill named {name:?}"));
                }
                let visible = guide
                    .references
                    .iter()
                    .filter(|reference| {
                        neha_bot::run::guide_visible(
                            &state,
                            self.bot,
                            self.acting,
                            Some(self.run),
                            chat,
                            screen_tools,
                            reference.name,
                        )
                    })
                    .collect::<Vec<_>>();
                (guide, visible)
            };
            // Only the references this Run may read answer, and only those
            // names appear in the index or in an error.
            if visible.is_empty() {
                return Err(format!("the Bot has no skill named {name:?}"));
            }
            let Some(reference) = reference else {
                let mut text = format!(
                    "# {}\n\n{}\n\n{}",
                    guide.name, guide.description, guide.body
                );
                text.push_str("\n\nReferences available to this Run:");
                for reference in &visible {
                    text.push_str("\n- ");
                    text.push_str(reference.name);
                    text.push_str(": ");
                    text.push_str(reference.description);
                }
                return Ok(text);
            };
            let Some(found) = visible.iter().find(|candidate| candidate.name == reference) else {
                let available = visible
                    .iter()
                    .map(|candidate| candidate.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "the guide {name:?} has no such reference available to this Run; the references available to this Run are: {available}"
                ));
            };
            return Ok(found.body.to_owned());
        };
        if let Some(reference) = reference {
            let file = skill
                .references
                .iter()
                .find(|file| file.name == reference)
                .ok_or_else(|| {
                    format!("the skill {name:?} has no reference named {reference:?}")
                })?;
            let bytes = self
                .blobs
                .get(&file.sha256)
                .await
                .map_err(|_| "the skill's reference cannot be read".to_owned())?;
            if bytes.len() as u64 > crate::plugins::MAX_PACKAGE_FILE_BYTES
                || neha::blob::digest(&bytes) != file.sha256
            {
                return Err("the skill's reference is not the text the Space recorded".to_owned());
            }
            return String::from_utf8(bytes)
                .map_err(|_| "the skill's reference is not UTF-8 text".to_owned());
        }
        let mut text = format!(
            "# {}\n\n{}\n\n{}",
            skill.name, skill.description, skill.body
        );
        if !skill.references.is_empty() {
            text.push_str("\n\nReferences:");
            for file in skill.references {
                text.push_str("\n- ");
                text.push_str(&file.name);
            }
        }

        Ok(text)
    }
}

/// Resolves the Vault selection shared by action and reasoning redaction.
async fn selected_vault_values(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record_sql::store::RecordBackend,
    secrets: Option<&Secrets>,
    system_env: &[(String, String)],
    acting: Id,
    bot: Id,
    run: Id,
) -> Result<VaultSelection, String> {
    let Some(secrets) = secrets else {
        return Ok(VaultSelection {
            environment: secret_pairs_from_plain(system_env),
            ..VaultSelection::default()
        });
    };
    let (environment, unreadable) =
        secret_environment(store, state, secrets, acting, bot, Some(run)).await?;
    let mut selection = VaultSelection {
        environment: secret_pairs_from_plain(system_env),
        secret_files: Vec::new(),
        entries: Vec::with_capacity(environment.len()),
        values: Vec::new(),
        unreadable,
    };
    for secret in environment {
        selection.environment.extend(secret.variables);
        selection.secret_files.extend(secret.files);
        selection.entries.push(secret.entry);
        selection.values.extend(secret.values);
    }

    Ok(selection)
}

/// The Vault-aware reasoning scrubber used by one Run execution.
pub(crate) struct VaultReasoningRedactor<'a> {
    secret: Option<String>,
    system_env: Vec<(String, String)>,
    state: neha_record::state::StateRef<'a>,
    store: &'a dyn neha_record_sql::store::RecordBackend,
    secrets: Option<&'a Secrets>,
    computer: Id,
    bot: Id,
    acting: Id,
    run: Id,
}

impl<'a> VaultReasoningRedactor<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        secret: Option<String>,
        system_env: Vec<(String, String)>,
        state: neha_record::state::StateRef<'a>,
        store: &'a dyn neha_record_sql::store::RecordBackend,
        secrets: Option<&'a Secrets>,
        computer: Id,
        bot: Id,
        acting: Id,
        run: Id,
    ) -> Self {
        Self {
            secret,
            system_env,
            state,
            store,
            secrets,
            computer,
            bot,
            acting,
            run,
        }
    }
}

impl ReasoningRedactor for VaultReasoningRedactor<'_> {
    fn row(
        &self,
        capture: ReasoningCapture,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<neha_record_sql::store::ReasoningRow, LoopError>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            if capture.text.is_none() {
                return Ok(reasoning_row(capture));
            }
            let selection = selected_vault_values(
                self.state,
                self.store,
                self.secrets,
                &self.system_env,
                self.acting,
                self.bot,
                self.run,
            )
            .await;
            let Ok(selection) = selection else {
                return Ok(reasoning_row(ReasoningCapture {
                    text: None,
                    redacted: capture.redacted,
                }));
            };
            let Some(values) = redaction_values(
                self.state,
                self.store,
                bot_secrets(self.secrets),
                self.acting,
                self.computer,
                &selection,
            )
            .await
            else {
                // The reply still commits; only its reasoning is hidden when
                // the Space cannot name every value it must erase.
                return Ok(reasoning_row(ReasoningCapture {
                    text: None,
                    redacted: capture.redacted,
                }));
            };
            let scrubbed = Scrubbed::from_secret_values(self.secret.as_deref(), &values);
            Ok(reasoning_row_with(capture, &scrubbed))
        })
    }

    fn review_texts<'a>(
        &'a self,
        texts: Vec<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>> {
        Box::pin(async move {
            // Reviewing is never worth a partial scrub: when the Space cannot
            // name every value the Computer holds, the caller asks the User.
            let selection = selected_vault_values(
                self.state,
                self.store,
                self.secrets,
                &self.system_env,
                self.acting,
                self.bot,
                self.run,
            )
            .await
            .ok()?;
            let values = redaction_values(
                self.state,
                self.store,
                bot_secrets(self.secrets),
                self.acting,
                self.computer,
                &selection,
            )
            .await?;
            let scrubbed = Scrubbed::from_secret_values(self.secret.as_deref(), &values);

            Some(texts.into_iter().map(|text| scrubbed.text(&text)).collect())
        })
    }

    fn scrub_summary<'a>(
        &'a self,
        text: &'a str,
        limit: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            // Free-text display summaries fail closed: a Space that cannot
            // name every value this Run must erase drops the summary so the
            // caller falls back to its deterministic rule summary.
            let selection = selected_vault_values(
                self.state,
                self.store,
                self.secrets,
                &self.system_env,
                self.acting,
                self.bot,
                self.run,
            )
            .await
            .ok()?;
            let values = redaction_values(
                self.state,
                self.store,
                bot_secrets(self.secrets),
                self.acting,
                self.computer,
                &selection,
            )
            .await?;
            let scrubbed = Scrubbed::from_secret_values(self.secret.as_deref(), &values);
            sanitize_summary(text, &scrubbed, limit)
        })
    }
}

impl RedactingRuntime<'_> {
    /// Returns the script identity the action recorded when it started.
    ///
    /// The loop resolved it before the action started, so a name that changed
    /// since cannot make the action run another script.
    pub(crate) fn dispatched_script(
        &self,
        action: Id,
    ) -> Result<neha_loop::ScriptIdentity, String> {
        let state = self
            .state
            .read()
            .map_err(|_| "the Space state is locked".to_owned())?;
        let run = state
            .runs
            .get(&self.run)
            .ok_or_else(|| "the run is gone".to_owned())?;
        let view = run
            .actions
            .iter()
            .find(|view| view.id == action)
            .ok_or_else(|| "the action is gone".to_owned())?;
        match (view.skill, view.script.clone(), view.script_sha256.clone()) {
            (Some(skill), Some(name), Some(sha256)) => Ok(neha_loop::ScriptIdentity {
                skill,
                name,
                sha256,
            }),
            _ => Err("the action recorded no skill's script to run".to_owned()),
        }
    }

    /// Checks the skill still holds the script the action recorded, and that
    /// an answer covers exactly it.
    ///
    /// A card names the skill and the digest it was made for; a replacement
    /// under the same names carries another digest, so the answer can never
    /// run code the User did not see.
    pub(crate) async fn script_still_answers(
        &self,
        action: Id,
        identity: &neha_loop::ScriptIdentity,
        call_skill: &str,
        call_script: &str,
    ) -> Result<(), String> {
        let answered = self
            .store
            .reader()
            .approval_for_action(self.run, action)
            .await
            .map_err(|_| "the approval record could not be read".to_owned())?;
        let state = self
            .state
            .read()
            .map_err(|_| "the Space state is locked".to_owned())?;
        let live = state
            .skills_of(self.bot)
            .into_iter()
            .find(|view| view.id == identity.skill)
            .ok_or_else(|| format!("the skill {call_skill:?} is no longer enabled for this Bot"))?;
        let digest = live
            .scripts
            .iter()
            .find(|candidate| candidate.name == identity.name)
            .map(|candidate| candidate.sha256.as_str())
            .ok_or_else(|| {
                format!("the skill {call_skill:?} no longer carries the script {call_script:?}")
            })?;
        if live.name != call_skill || digest != identity.sha256 {
            return Err(
                "the skill changed before the script ran, so the answer does not cover it"
                    .to_owned(),
            );
        }
        if let Some(answered) = answered
            .as_ref()
            .filter(|approval| approval.tool == neha_loop::tools::RUN_SKILL_SCRIPT)
        {
            let covered = answered.skill == Some(identity.skill)
                && answered.script.as_deref() == Some(identity.name.as_str())
                && answered.script_sha256.as_deref() == Some(identity.sha256.as_str());
            if !covered {
                return Err(
                    "the skill changed before the script ran, so the answer does not cover it"
                        .to_owned(),
                );
            }
        }

        Ok(())
    }
}

impl RedactingRuntime<'_> {
    /// Why this Run's Computer stopped admitting new work, when Hosted Compute
    /// has begun to drain it. Every dispatch point repeats the check because
    /// the refusal can land between any two steps of one reply.
    fn draining_refusal(&self) -> Option<String> {
        self.log.as_ref().and_then(RunLog::draining_refusal)
    }

    /// Why the target Computer stopped admitting work, when Hosted Compute
    /// drained it. The Home check reads the Run's own Computer; a granted
    /// target reads that target's drain state.
    fn draining_denial(&self, target: Id) -> Option<String> {
        if target == self.computer
            && let Some(reason) = self.draining_refusal()
        {
            return Some(reason);
        }
        // The projection carries the same privacy-safe reason the manager
        // wrote, including on a command plane that has no worker handle.
        if let Ok(state) = self.state.read()
            && let Some(reason) = state
                .computers
                .get(&target)
                .and_then(|view| view.draining_reason.clone())
        {
            return Some(reason);
        }
        let worker = self.plane.and_then(|plane| plane.worker_runtime.as_ref())?;
        worker.draining_reason(target)
    }

    /// Why this Run may no longer send a frame to one Computer.
    ///
    /// A lazy Computer bind, a Vault selection, and the audit can each wait;
    /// any of them may observe a stop, a revocation, a drain, or the Run's end
    /// that arrived in between. The dispatch path repeats this check after the
    /// bind and immediately before the frame, so none of those can execute.
    fn process_refusal(&self, target: Id) -> Option<String> {
        if self.is_closed() {
            return Some("the Space is closed".to_owned());
        }
        if let Some(reason) = self.draining_denial(target) {
            return Some(reason);
        }
        if let Some(reason) = self.grant_denial(target) {
            return Some(reason);
        }
        // Fail closed: a state lock that cannot be read must stop the frame,
        // never read as "the Run is still active".
        let state = match self.state.read() {
            Ok(state) => state,
            Err(_) => return Some("the Space state is locked".to_owned()),
        };
        match state.runs.get(&self.run) {
            Some(run) if run.status.is_active() => None,
            Some(_) => Some("the run is no longer active".to_owned()),
            None => Some("the run is gone".to_owned()),
        }
    }

    /// Returns the screen generation one action's reply was decided from, when
    /// the action changes a Bot's screen.
    fn screen_input_generation(&self, action: &neha_computer::Action) -> Option<u64> {
        let neha_computer::Action::Screen { command } = action else {
            return None;
        };
        if !command.is_input() {
            return None;
        }
        self.state
            .read()
            .ok()
            .and_then(|state| state.run_decision(self.run))
    }

    /// Returns whether one screen input must not run, reading the screen's
    /// control guard.
    ///
    /// The final read happens under the guard, which every claim, release,
    /// expiry, move, and restatement takes: a control change is ordered before
    /// this check or after the whole dispatch. A run that already owes a fresh
    /// screenshot refuses every input whatever the generation comparison says,
    /// and a decision the screen moved past is refused too. The action then
    /// carries the generation it was checked at, so the Computer refuses it if
    /// a change lands in the moment before it executes.
    pub(crate) async fn screen_input_is_refused(&self, expected: Option<u64>) -> bool {
        let Ok(_ordering) = self.screens.lock_control(self.computer, self.bot).await else {
            // The Space is closing: an input the projection cannot vouch for
            // must not run.
            return true;
        };
        let Ok(state) = self.state.read() else {
            return true;
        };
        if state.observation_required(self.run) {
            return true;
        }
        expected
            .is_some_and(|expected| state.screen_generation(self.computer, self.bot) != expected)
    }

    /// Records that one run owes a fresh screenshot after a refused input.
    fn require_observation(&self) {
        if let Ok(mut state) = self.state.write() {
            state.require_observation(self.run);
        }
    }
}

impl RedactingRuntime<'_> {
    /// Runs one `screen_act` batch against the Bot's screen.
    ///
    /// Commands run in the order the Model wrote them. The batch checks the
    /// Space and the run before each command, and a handoff stops it before
    /// the next one. The first failure stops the batch: the whole call is one
    /// Action, and its result names how far it got. A batch that still wants
    /// a trailing picture takes it only after every command succeeded, so a
    /// stopped batch never returns pixels.
    async fn screen_act(&self, batch: ScreenBatch) -> Result<ActionResult, LoopError> {
        let required = match self.state.read() {
            Ok(state) => state.observation_required(self.run),
            Err(_) => true,
        };
        if required {
            return Ok(ActionResult::failed(
                "take a screenshot before acting on the screen",
            ));
        }
        let total = batch.commands.len();
        let mut details: Vec<String> = Vec::new();
        for (index, step) in batch.commands.iter().enumerate() {
            if let Some(refusal) = self.batch_step_refusal(Some(step.is_input())).await {
                return Ok(refusal);
            }
            let (result, kind) = match step {
                ScreenStep::Command(command) => (
                    self.execute(Action::Screen {
                        command: command.clone(),
                    })
                    .await,
                    screen_command_kind(command),
                ),
                ScreenStep::TypeSecret { entry, field } => (
                    self.execute_secret_screen_input(None, entry, field.as_deref())
                        .await,
                    "type_secret",
                ),
            };
            if result.status != neha_computer::ActionStatus::Succeeded {
                return Ok(screen_act_failure(
                    result,
                    format!(
                        "Completed {index}/{total} actions; action {} ({kind}) failed",
                        index + 1,
                    ),
                ));
            }
            let text = result.output.text.trim();
            if !text.is_empty() && text != "done" {
                details.push(format!("{kind}: {text}"));
            }
        }
        if batch.observe {
            // A User who takes the screen after the last command keeps the
            // batch from returning pixels: the picture is a fresh look, and a
            // look the run did not get leaves the batch with no image.
            if let Some(refusal) = self.batch_step_refusal(Some(false)).await {
                return Ok(refusal);
            }
            let result = self
                .execute(Action::Screen {
                    command: ScreenCommand::Screenshot,
                })
                .await;
            // Only a screen_act tail may be deduplicated, and only while the
            // previous picture is still in the model's untrimmed, uncompressed
            // context. An explicit `screenshot` always returns its pixels.
            let result = self
                .deduplicate_screen_act_tail(self.computer, &self.inner, result)
                .await;
            if result.status != neha_computer::ActionStatus::Succeeded {
                return Ok(screen_act_failure(
                    result,
                    format!("Completed {total}/{total} actions; the final screenshot failed"),
                ));
            }
            let text = result.output.text.trim().to_owned();
            if text == UNCHANGED_SCREEN_TEXT {
                let streak = self.unchanged_screen_act_streak(self.computer) + 1;
                details.push(format!("screenshot: {text}"));
                if streak >= UNCHANGED_SCREEN_LOOP {
                    details.push(format!(
                        "Screen unchanged {streak} times in a row after screen_act. Stop repeating the same action: call browser_snapshot to inspect the page semantically, or choose a different action."
                    ));
                }
            } else if !text.is_empty() {
                details.push(format!("screenshot: {text}"));
            }
        }

        let mut output = match total {
            1 => "1 action completed".to_owned(),
            count => format!("{count} actions completed"),
        };
        for detail in details {
            output.push('\n');
            output.push_str(&detail);
        }

        Ok(ActionResult::succeeded(ToolOutput::full(output)))
    }

    /// Runs one `app_act` batch against a Local Computer application.
    ///
    /// Steps run in the order the Model wrote them. Each step re-checks the
    /// Space, the Run, the screen control guard, and the application-control
    /// grant before it leaves. The first failure stops the batch and reports
    /// how many completed; a trailing `observe` returns one fresh observation
    /// text only after every step succeeded.
    async fn app_act(&self, batch: AppBatch) -> Result<ActionResult, LoopError> {
        // The batch is a version-22 surface even when its first step is a
        // Vault fill that executes as AppTypeSecret; refuse before any step
        // reaches an older daemon.
        let version = runtime_channel_version(&self.inner)
            .await
            .map_err(LoopError::Record)?;
        if let Some(reason) = version.and_then(neha::computer::app_observe_version_refusal) {
            return Ok(ActionResult::failed(reason));
        }
        let has_input = batch.steps.iter().any(AppStep::is_input);
        if has_input {
            let required = self
                .state
                .read()
                .is_ok_and(|state| state.observation_required(self.run));
            if required {
                return Ok(ActionResult::failed(
                    "take an app_observe or screenshot before acting on the screen",
                ));
            }
        }
        let total = batch.steps.len();
        let mut details: Vec<String> = Vec::new();
        let supports_scroll_target = self
            .log
            .as_ref()
            .is_some_and(|log| log.links().supports_app_scroll_target(self.computer));
        for (index, step) in batch.steps.iter().enumerate() {
            if let AppStep::Command(action) = step
                && let Some(reason) = scroll_target_refusal(action, supports_scroll_target)
            {
                return Ok(app_act_failure(
                    ActionResult::failed(reason),
                    format!(
                        "Completed {index}/{total} actions; action {} (scroll) was refused",
                        index + 1,
                    ),
                ));
            }
            if let Some(refusal) = self.batch_step_refusal(Some(step.is_input())).await {
                return Ok(app_act_failure(
                    refusal,
                    format!("Completed {index}/{total} actions; the next action was refused"),
                ));
            }
            let (result, kind) = match step {
                AppStep::Command(action) => (
                    self.execute(Action::Screen {
                        command: ScreenCommand::AppAct {
                            app: batch.app.clone(),
                            window: batch.window.clone(),
                            action: action.clone(),
                        },
                    })
                    .await,
                    app_action_kind(action),
                ),
                AppStep::TypeSecret {
                    target,
                    entry,
                    field,
                } => (
                    self.execute_secret_screen_input(Some(target), entry, field.as_deref())
                        .await,
                    "type_secret",
                ),
            };
            if result.status != neha_computer::ActionStatus::Succeeded {
                return Ok(app_act_failure(
                    result,
                    format!(
                        "Completed {index}/{total} actions; action {} ({kind}) failed",
                        index + 1,
                    ),
                ));
            }
            let text = result.output.text.trim();
            if !text.is_empty() && text != "done" {
                details.push(format!("{kind}: {text}"));
            }
        }
        if batch.observe {
            if let Some(refusal) = self.batch_step_refusal(Some(false)).await {
                return Ok(app_act_failure(
                    refusal,
                    format!("Completed {total}/{total} actions; the final observation was refused"),
                ));
            }
            let result = self
                .execute(Action::Screen {
                    command: ScreenCommand::AppObserve {
                        app: batch.app.clone(),
                        window: batch.window.clone(),
                        query: None,
                        show_diff: false,
                        include_menus: false,
                        screenshot: false,
                        max_elements: None,
                    },
                })
                .await;
            if result.status != neha_computer::ActionStatus::Succeeded {
                return Ok(app_act_failure(
                    result,
                    format!("Completed {total}/{total} actions; the final observation failed"),
                ));
            }
            let text = result.output.text.trim();
            if !text.is_empty() {
                details.push(format!("observe: {text}"));
            }
        }
        let mut output = match total {
            1 => "1 action completed".to_owned(),
            count => format!("{count} actions completed"),
        };
        for detail in details {
            output.push('\n');
            output.push_str(&detail);
        }
        Ok(ActionResult::succeeded(ToolOutput::full(output)))
    }

    /// Runs one `browser_act` batch against the Hosted browser.
    ///
    /// Every step checks the Space, the Run, and the screen before it runs.
    /// The first failure stops the batch and reports how far it got. A
    /// `fill_secret` step resolves one Vault secret field in the Space and
    /// moves it into a value that clears itself; the Computer fills it only
    /// after verifying the page's HTTPS origin. The browser command returns a
    /// fixed `done`; a batch reports only how many actions completed.
    async fn browser_act(&self, batch: BrowserBatch) -> Result<ActionResult, LoopError> {
        let required = match self.state.read() {
            Ok(state) => state.observation_required(self.run),
            Err(_) => true,
        };
        if required {
            return Ok(ActionResult::failed(
                "call browser_snapshot for a fresh page observation before acting",
            ));
        }
        let total = batch.actions.len();
        let mut details: Vec<String> = Vec::new();
        for (index, step) in batch.actions.iter().enumerate() {
            if let Some(refusal) = self.batch_step_refusal(Some(step.is_input())).await {
                return Ok(refusal);
            }
            let kind = step.kind();
            let result = match step {
                BrowserStep::Action(action) => {
                    self.execute(Action::Screen {
                        command: ScreenCommand::BrowserAct {
                            action: action.clone(),
                        },
                    })
                    .await
                }
                BrowserStep::FillSecret {
                    target,
                    entry,
                    field,
                } => {
                    self.execute_browser_secret_fill(target, entry, field.as_deref())
                        .await
                }
            };
            if result.status != neha_computer::ActionStatus::Succeeded {
                return Ok(screen_act_failure(
                    result,
                    format!(
                        "Completed {index}/{total} actions; action {} ({kind}) failed",
                        index + 1,
                    ),
                ));
            }
            let text = result.output.text.trim();
            if !text.is_empty() && text != "done" {
                details.push(format!("{kind}: {text}"));
            }
        }

        let mut output = match total {
            1 => "1 action completed".to_owned(),
            count => format!("{count} actions completed"),
        };
        for detail in details {
            output.push('\n');
            output.push_str(&detail);
        }

        Ok(ActionResult::succeeded(ToolOutput::full(output)))
    }

    /// Resolves one Vault secret field and sends it to the Hosted browser to
    /// fill blindly after the daemon verifies the page's HTTPS origin.
    async fn execute_browser_secret_fill(
        &self,
        target: &str,
        entry: &str,
        field: Option<&str>,
    ) -> ActionResult {
        let Some(secrets) = self.secrets else {
            return ActionResult::failed("the Space Vault is not available");
        };
        let resolved = match crate::vault::resolve_secret_field(
            self.store,
            self.state,
            secrets,
            crate::vault::SecretFieldTarget {
                owner: self.acting,
                bot: self.bot,
                run: self.run,
                entry_name: entry,
                field,
            },
        )
        .await
        {
            Ok(resolved) => resolved,
            Err(reason) => return ActionResult::failed(reason),
        };
        let entry = resolved.entry;
        let value = resolved.value;
        let command = ScreenCommand::BrowserAct {
            action: neha_computer::BrowserAction::FillSecret {
                target: target.to_owned(),
                text: value.clone(),
            },
        };
        // Both owners are `SecretText`: the action's copy, the scrubber copy,
        // every wire copy, and the copy in the daemon frame clear on drop even
        // when an early refusal or cancellation returns before delivery.
        self.run_action_inner(None, Action::Screen { command }, Some((entry, value)))
            .await
    }

    /// Refuses the next step of a batch when the Space, the run, or the screen
    /// no longer allows it, recording the reason a resumed run stands aside
    /// for. `screen_input` names whether the step sends input.
    async fn batch_step_refusal(&self, screen_input: Option<bool>) -> Option<ActionResult> {
        // Hosted Compute can revoke the Computer between two steps of one
        // batch. The remaining commands and the trailing picture must not run
        // on a Worker that is going away.
        if let Some(reason) = self.draining_refusal() {
            return Some(ActionResult::failed(reason));
        }
        if self.is_closed() {
            return Some(ActionResult::failed("the Space is closed"));
        }
        let active = self.state.read().is_ok_and(|state| {
            state
                .runs
                .get(&self.run)
                .is_some_and(|run| run.status.is_active())
        });
        if !active {
            return Some(ActionResult::failed("the run was stopped"));
        }
        if let Some(reason) = self.yield_point(screen_input).await {
            if let Ok(mut aside) = self.standing_aside.lock() {
                *aside = Some(reason);
            }
            return Some(ActionResult::failed(
                "the screen changed hands before the action ran",
            ));
        }

        None
    }
}

impl RedactingRuntime<'_> {
    /// Returns why this Run may no longer act on one granted Computer.
    ///
    /// Dispatch calls it immediately before the action leaves, so a Grant
    /// revoked while a card or a waking Worker waited cannot execute.
    fn app_control_denial(
        &self,
        action: &neha_computer::Action,
        target: Id,
    ) -> Option<&'static str> {
        let is_app = matches!(
            action,
            neha_computer::Action::Screen { command } if command.is_app()
        );
        if !is_app {
            return None;
        }
        let offered = self.log.as_ref().is_some_and(|log| {
            self.state.read().is_ok_and(|state| {
                state
                    .computers
                    .get(&target)
                    .is_some_and(|view| log.links().offers_apps(view, self.acting))
            })
        });
        (!offered).then_some("Local app control requires the Computer owner and a ready driver")
    }

    fn grant_denial(&self, target: Id) -> Option<String> {
        if target == self.computer {
            return None;
        }
        // Fail closed: a state lock or a missing Run/Bot must stop the action,
        // never read as "the Grant is still there".
        let state = match self.state.read() {
            Ok(state) => state,
            Err(_) => return Some("the Space state is locked".to_owned()),
        };
        let run = match state.runs.get(&self.run) {
            Some(run) => run,
            None => return Some("the run is gone".to_owned()),
        };
        let bot = match state.bots.get(&run.bot) {
            Some(bot) => bot,
            None => return Some("the Bot is gone".to_owned()),
        };
        match neha_bot::computer_access::resolve_run_computer_use(&state, run, bot, target) {
            Ok(neha_bot::computer_access::ComputerUseKind::Granted) => None,
            Ok(neha_bot::computer_access::ComputerUseKind::Home) => None,
            Err(error) => Some(error.message().to_owned()),
        }
    }

    /// Returns why an answered approval no longer names the SSH Computer it
    /// was given for.
    ///
    /// A card about an SSH Computer recorded a digest of that Computer's
    /// settings. Dispatch compares it with the digest of the Computer as it is
    /// now, so an owner who moved the default directory, re-pointed the host,
    /// re-pinned the key, changed the credential kind, or made the host
    /// read-only while the card waited has not authorised the action that
    /// would run.
    ///
    /// `action` names the answered action when the caller has its identifier.
    /// A Computer action carries none to its runtime, so the newest unfinished
    /// action the Run recorded for this target answers instead: the loop
    /// records `ActionStarted` before it asks the runtime to run it.
    async fn approved_ssh_settings_changed(
        &self,
        target: Id,
        action: Option<Id>,
    ) -> Option<String> {
        // Fail closed: an unreadable state or a missing Run must stop the
        // action, never read as "the settings are unchanged".
        let action = match action {
            Some(action) => action,
            None => {
                let state = match self.state.read() {
                    Ok(state) => state,
                    Err(_) => return Some("the Space state is locked".to_owned()),
                };
                let run = match state.runs.get(&self.run) {
                    Some(run) => run,
                    None => return Some("the run is gone".to_owned()),
                };
                let view = run.actions.iter().rev().find(|view| {
                    !view.finished && view.computer.unwrap_or(self.computer) == target
                })?;
                view.id
            }
        };
        let approval = match self
            .store
            .reader()
            .approval_for_action(self.run, action)
            .await
        {
            Ok(approval) => approval,
            Err(_) => return Some("the approval record could not be read".to_owned()),
        };
        let recorded = approval
            .as_ref()
            .and_then(|approval| approval.ssh_settings.as_deref())?;
        let state = match self.state.read() {
            Ok(state) => state,
            Err(_) => return Some("the Space state is locked".to_owned()),
        };
        let Some(computer) = state.computers.get(&target) else {
            return Some("that Computer does not exist".to_owned());
        };
        let current = computer
            .ssh
            .as_ref()
            .map(|config| neha_ssh::settings_digest(config, &computer.workspace));
        (current.as_deref() != Some(recorded))
            .then(|| neha_ssh::APPROVAL_SETTINGS_CHANGED.to_owned())
    }

    /// Refuses an SSH action a rule allowed when the bound snapshot no longer
    /// decides it the same way.
    ///
    /// A call the approval policy allowed without a card has no settings
    /// digest to compare: the policy's decision is its answer. The loop
    /// records the action before it asks the runtime to run it, so the newest
    /// unfinished action for the target is the one being dispatched. The
    /// policy is asked again with the settings and base directory the runtime
    /// actually bound; anything but the same `Allow` means the action would
    /// reach a machine or directory the User never approved. An answered
    /// card's action is skipped: `approved_ssh_settings_changed` covers it.
    async fn direct_ssh_decision_holds(
        &self,
        target: Id,
        runtime: &RunRuntime,
    ) -> Result<(), String> {
        let RunRuntime::Ssh(ssh) = runtime else {
            return Ok(());
        };
        // Fail closed: an unreadable state or a missing Run must stop the
        // action, never read as "the decision still holds". Release the read
        // lock before querying cold taint evidence from the projection.
        let (action_id, call) =
            {
                let state = self
                    .state
                    .read()
                    .map_err(|_| "the Space state is locked".to_owned())?;
                // Only an SSH Computer carries settings a decision can be re-judged
                // against; every other Computer's fence answers for it.
                if !state
                    .computers
                    .get(&target)
                    .is_some_and(|view| view.kind == "ssh")
                {
                    return Ok(());
                }
                let Some(run) = state.runs.get(&self.run) else {
                    return Err("the run is gone".to_owned());
                };
                let Some(action) = run.actions.iter().rev().find(|view| {
                    !view.finished && view.computer.unwrap_or(self.computer) == target
                }) else {
                    return Ok(());
                };
                // The policy resolves the target from the call's `computer`. The
                // recorded arguments may omit it (a Home action) or name it by a name
                // an owner can move, so the rebuilt call names the action's own id.
                let mut arguments = action.arguments.clone();
                if neha_loop::tools::offers_computer_parameter(&action.tool)
                    && let Some(object) = arguments.as_object_mut()
                {
                    object.insert("computer".to_owned(), json!(target.to_string()));
                }
                (
                    action.id,
                    neha_loop::RecordedCall {
                        call: String::new(),
                        tool: action.tool.clone(),
                        server: action.server,
                        tool_name: None,
                        arguments,
                        refused: None,
                    },
                )
            };
        // An answered card recorded the settings the User saw, and
        // `approved_ssh_settings_changed` compares them with this runtime.
        let answered = self
            .store
            .reader()
            .approval_for_action(self.run, action_id)
            .await
            .map_err(|_| "the approval record could not be read".to_owned())?;
        if answered.is_some() {
            return Ok(());
        }
        let Some(log) = self.log.as_ref() else {
            return Err("the SSH Computer's settings could not be checked".to_owned());
        };
        let bound = ssh.target();
        match neha_bot::run::journal::bound_ssh_decision_holds(
            log,
            &call,
            (&bound.config, ssh.base()),
        )
        .await
        {
            Ok(true) => Ok(()),
            Ok(false) => Err(DIRECT_SSH_DECISION_CHANGED.to_owned()),
            Err(_) => Err("the SSH Computer's settings could not be checked".to_owned()),
        }
    }

    /// Runs one Computer action, binding the target Computer on first use.
    ///
    /// An action that names no Computer runs on the Run's Home Computer, which
    /// is already bound. A Computer Grant's first action binds its own runtime:
    /// a Local Computer must be online, and a Hosted Computer is woken through
    /// Hosted Compute under the same billing admission a Run start uses.
    /// Resolves one Vault secret field and dispatches blind typing to a Hosted
    /// Screen (`target_ref = None`) or Local app control (`target_ref = Some`).
    async fn execute_secret_screen_input(
        &self,
        target_ref: Option<&str>,
        entry: &str,
        field: Option<&str>,
    ) -> ActionResult {
        let Some(secrets) = self.secrets else {
            return ActionResult::failed("the Space Vault is not available");
        };
        let resolved = match crate::vault::resolve_secret_field(
            self.store,
            self.state,
            secrets,
            crate::vault::SecretFieldTarget {
                owner: self.acting,
                bot: self.bot,
                run: self.run,
                entry_name: entry,
                field,
            },
        )
        .await
        {
            Ok(resolved) => resolved,
            Err(reason) => return ActionResult::failed(reason),
        };
        let entry = resolved.entry;
        let value = resolved.value;
        let command = match target_ref {
            Some(target) => ScreenCommand::AppTypeSecret {
                target: target.to_owned(),
                text: value.clone(),
            },
            None => ScreenCommand::TypeSecret {
                text: value.clone(),
            },
        };
        self.run_action_inner(None, Action::Screen { command }, Some((entry, value)))
            .await
    }

    pub(crate) async fn run_action(
        &self,
        target: Option<Id>,
        action: neha_computer::Action,
    ) -> neha_computer::ActionResult {
        self.run_action_inner(target, action, None).await
    }

    async fn run_action_inner(
        &self,
        target: Option<Id>,
        action: neha_computer::Action,
        secret_screen: Option<(Id, SecretText)>,
    ) -> neha_computer::ActionResult {
        let target = target.unwrap_or(self.computer);
        if self.is_closed() {
            return neha_computer::ActionResult::failed("the Space is closed");
        }
        // The Computer may have begun to drain since the loop authorized this
        // Action. Nothing more may reach a Worker that is going away.
        if let Some(reason) = self.draining_denial(target) {
            return neha_computer::ActionResult::failed(reason);
        }
        // The grant is checked again here, after the answer and before the
        // bytes leave: an owner who revoked it while the card waited must not
        // see the action run.
        if let Some(reason) = self.grant_denial(target) {
            return neha_computer::ActionResult::failed(reason);
        }
        // The last word on a screen input belongs to the screen's guard: a
        // handoff that landed after the loop's generation check means the
        // action must not run, so it fails here instead of reaching the
        // Computer with an old decision. The refusal leaves the run owing a
        // fresh screenshot: asking the Model again is not a look at the
        // screen. An action that never runs records no Vault use.
        if let Some(reason) = self.app_control_denial(&action, target) {
            return neha_computer::ActionResult::failed(reason);
        }
        let screen_generation = self.screen_input_generation(&action);
        let screen_input = matches!(
            &action,
            neha_computer::Action::Screen { command } if command.is_input()
        );
        if screen_input
            && target == self.computer
            && self.screen_input_is_refused(screen_generation).await
        {
            self.require_observation();
            return neha_computer::ActionResult::failed(neha_computer::SCREEN_CHANGED_WHILE_READY);
        }
        if self.is_closed() {
            return neha_computer::ActionResult::failed("the Space is closed");
        }
        let accepts_vault = crate::remote::action_accepts_vault_delivery(&action);
        // One selection decides the environment, the audit, and the scrubber
        // of this action: the Vault may have changed since the one before it.
        let selection = match if accepts_vault {
            self.vault_selection().await
        } else {
            self.vault_scrubber_selection().await
        } {
            Ok(selection) => selection,
            Err(error) => return neha_computer::ActionResult::failed(error),
        };
        if self.is_closed() {
            return neha_computer::ActionResult::failed("the Space is closed");
        }
        // Bind the Computer first: a granted worker-backed one may wake here,
        // and the version that decides delivery is the one its bound channel
        // negotiated, not one some other link reported before the wake.
        let runtime = match self.runtime_for(target).await {
            Ok(runtime) => runtime,
            Err(error) => return neha_computer::ActionResult::failed(error),
        };
        // An answered card names the SSH Computer's settings as they were when
        // it was written. A granted runtime has by now been rebuilt from the
        // settings as they are, so the digest is the only thing left that can
        // tell the User approved a machine the action would no longer reach.
        if let Some(reason) = self.approved_ssh_settings_changed(target, None).await {
            return neha_computer::ActionResult::failed(reason);
        }
        // A call the policy allowed without a card has no digest to compare:
        // the decision itself is the answer, so ask the same policy again with
        // the settings this runtime bound before anything reaches the host.
        if let Err(reason) = self.direct_ssh_decision_holds(target, &runtime).await {
            return neha_computer::ActionResult::failed(reason);
        }
        // The Home runtime keeps the SSH snapshot the Run began with. An owner
        // who changed that Computer's settings or credential while the Run
        // works must not see the action reach the host under the old snapshot;
        // the granted runtimes are rebuilt above, so only this one can be
        // stale here.
        if let Some(reason) = runtime.stale_reason() {
            return neha_computer::ActionResult::failed(reason);
        }
        // The new Local application surface arrived in channel version 22. A
        // Space must never send an AppObserve, AppAct, or filtered AppWindows
        // to an older daemon: it would reject the unknown command or ignore
        // the query. Check again at dispatch, after the runtime bound.
        if let Action::Screen { command } = &action
            && app_command_needs_v22(command)
        {
            let version = match runtime_channel_version(&runtime).await {
                Ok(version) => version,
                Err(error) => return neha_computer::ActionResult::failed(error),
            };
            if let Some(reason) = version.and_then(neha::computer::app_observe_version_refusal) {
                return neha_computer::ActionResult::failed(reason);
            }
        }
        if secret_screen.is_some() {
            let version = match runtime_channel_version(&runtime).await {
                Ok(version) => version,
                Err(error) => return neha_computer::ActionResult::failed(error),
            };
            if let Some(reason) = version.and_then(crate::remote::secret_screen_version_refusal) {
                return neha_computer::ActionResult::failed(reason);
            }
        }
        // A daemon that predates Hosted browser tools or the horizontal scroll
        // axis closes its channel on the command or ignores the axis. Refuse
        // before a secret fill records a Vault use that never reaches it.
        if let neha_computer::Action::Screen { command } = &action
            && (command.is_browser() || command.has_horizontal_scroll())
        {
            let version = match runtime_channel_version(&runtime).await {
                Ok(version) => version,
                Err(error) => return neha_computer::ActionResult::failed(error),
            };
            let refusal = version.and_then(|version| {
                if command.is_browser() {
                    neha::computer::browser_cdp_version_refusal(version)
                } else {
                    neha::computer::horizontal_scroll_version_refusal(version)
                }
            });
            if let Some(reason) = refusal {
                return neha_computer::ActionResult::failed(reason);
            }
        }
        if accepts_vault && !selection.entries.is_empty() {
            // A lazy runtime learns its channel version only when it binds.
            // Bind now so an offline Computer or a channel that predates secret
            // files fails visibly before `neha.vault.used` records a use that
            // never happened.
            let version = match runtime_channel_version(&runtime).await {
                Ok(version) => version,
                Err(error) => return neha_computer::ActionResult::failed(error),
            };
            if let Some(reason) = vault_delivery_refusal(&action, &selection.secret_files, version)
            {
                return neha_computer::ActionResult::failed(reason);
            }
        }
        if self.is_closed() {
            return neha_computer::ActionResult::failed("the Space is closed");
        }
        if let Some(reason) = self.draining_denial(target) {
            return neha_computer::ActionResult::failed(reason);
        }
        // The final check: everything the action needed to build is ready,
        // and a revocation that landed while a Worker woke or the Vault was
        // read still stops it here before any Vault use is recorded.
        if let Some(reason) = self.grant_denial(target) {
            return neha_computer::ActionResult::failed(reason);
        }
        // Re-check Local app control post-bind too: permissions or ownership
        // could have changed while Vault selection or channel binding awaited.
        if let Some(reason) = self.app_control_denial(&action, target) {
            return neha_computer::ActionResult::failed(reason);
        }
        // Fence every screen action against a Hosted screen-size change: a
        // size change holds this Computer's gate from before it sends the
        // request until the record and generations are updated, so a screen
        // action waits here and then checks the new generation, while an
        // action already inside the gate finishes before the resize starts.
        // The gate is taken before the screen control guard and the Bot gate
        // (Vault audit), both of which rank above it.
        let screen_action = matches!(&action, neha_computer::Action::Screen { .. });
        let _screen_geometry = if screen_action {
            Some(self.locks.screen_geometry(target).await)
        } else {
            None
        };
        // The final check under the fence: a geometry change that committed
        // while this action waited at the gate moved the generation, so an
        // input decided before it is refused here before any Vault use is
        // recorded or any frame leaves.
        if screen_input
            && target == self.computer
            && self.screen_input_is_refused(screen_generation).await
        {
            self.require_observation();
            return neha_computer::ActionResult::failed(neha_computer::SCREEN_CHANGED_WHILE_READY);
        }
        // Only a shell and a skill script can read the Vault's values: another
        // action receives none and records no use. The selection still scrubs
        // its output, because a File may repeat a value the Computer holds. An
        // SSH Computer receives nothing from the Space and records no use, and
        // `deliver_vault` answers that case without touching the host.
        if accepts_vault {
            if let Err(error) = self.deliver_vault(&runtime, &selection, target).await {
                return neha_computer::ActionResult::failed(error);
            }
        } else {
            runtime.set_env(Vec::new());
            runtime.set_secret_files(Vec::new());
            if let Some((secret_entry, _)) = &secret_screen
                && !self.is_ssh_computer(target)
                && let Err(error) = self.audit_vault_use(&[*secret_entry], target).await
            {
                return neha_computer::ActionResult::failed(format!(
                    "the Vault's use could not be recorded: {error}"
                ));
            }
        }
        if let Ok(mut last) = self.last.lock() {
            *last = Some(target);
        }
        let result = runtime.execute_screen(action, screen_generation).await;
        drop(_screen_geometry);
        let extra: Vec<&str> = secret_screen
            .as_ref()
            .map(|(_, value)| value.as_str())
            .into_iter()
            .collect();
        self.finalize_result_with_extra(target, result, &selection, &extra)
            .await
    }

    /// Returns the digest of the last screen picture recorded for one target
    /// Computer in this Run, if the record holds one.
    fn previous_screen_digest(&self, target: Id) -> Option<String> {
        let state = self.state.read().ok()?;
        let run = state.runs.get(&self.run)?;
        last_screen_digest_in(run, self.computer, target)
    }

    /// Returns how many consecutive successful `screen_act` tails stayed
    /// visually unchanged since the last new screen picture.
    fn unchanged_screen_act_streak(&self, target: Id) -> usize {
        let Ok(state) = self.state.read() else {
            return 0;
        };
        let Some(run) = state.runs.get(&self.run) else {
            return 0;
        };
        unchanged_screen_act_streak_in(run, self.computer, target)
    }

    /// Whether a `screen_act` tail may replace identical pixels with text.
    ///
    /// The previous picture must still be in the current untrimmed and
    /// uncompressed model context: among the newest
    /// [`neha_loop::KEPT_TOOL_RESULTS`] tool results and taken after the latest
    /// compaction of this conversation. A picture that may have been pruned or
    /// summarized away is never deduplicated, so the Model always sees it
    /// again when it asks.
    async fn screen_act_tail_can_deduplicate(&self, target: Id) -> bool {
        let (chat, thread, bot, reply_seq, results_after) = {
            let Ok(state) = self.state.read() else {
                return false;
            };
            let Some(run) = state.runs.get(&self.run) else {
                return false;
            };
            let Some(previous) = run.actions.iter().rev().find(|action| {
                action.computer.unwrap_or(self.computer) == target
                    && action.image.is_some()
                    && neha::tool::observes_screen(&action.tool, true)
            }) else {
                return false;
            };
            // Every call the Model asked for is answered with a `Role::Tool`
            // message, whether it ran as an Action or as a record operation
            // (`load_tools`, `plan`, `remember`, `subagent_*`, `vault_*`,
            // `ask_user`). Count the calls after the previous picture from the
            // replies so a record operation in between moves the picture out
            // of the projection window too. The current in-flight screenshot
            // counts: it is already an Action and will be one more tool
            // result in the next request.
            let calls_after: usize = state
                .run_replies(self.run)
                .iter()
                .map(|reply| {
                    if reply.step < previous.step {
                        0
                    } else if reply.step == previous.step {
                        reply.calls.len().saturating_sub(1)
                    } else {
                        reply.calls.len()
                    }
                })
                .sum();
            let actions_after = run
                .actions
                .iter()
                .rev()
                .take_while(|action| action.id != previous.id)
                .count();
            (
                run.chat,
                state.run_thread_id(run),
                run.bot,
                state.run_reply_seq(self.run, previous.step),
                calls_after.max(actions_after),
            )
        };
        if results_after >= neha_loop::KEPT_TOOL_RESULTS {
            return false;
        }
        // Compactions are cold history: `#1056` drops them from Hot state
        // after every append, so the record's reader is the only authority.
        let Ok(compaction) = self.store.reader().compaction(chat, thread, bot).await else {
            return false;
        };
        if let Some(compaction) = compaction {
            let Some(reply) = reply_seq else {
                return false;
            };
            if compaction.seq > reply {
                return false;
            }
        }
        true
    }

    /// Replaces a repeated `screen_act` trailing screenshot with its text
    /// result and drops the duplicate picture while the previous picture is
    /// still in context; a changed picture, a pruned or compacted-away
    /// picture, and every explicit `screenshot` keep their pixels.
    async fn deduplicate_screen_act_tail(
        &self,
        target: Id,
        runtime: &RunRuntime,
        mut result: neha_computer::ActionResult,
    ) -> neha_computer::ActionResult {
        if result.status != neha_computer::ActionStatus::Succeeded
            || !self.screen_act_tail_can_deduplicate(target).await
        {
            return result;
        }
        let Some(picture) = runtime.take_picture() else {
            return result;
        };
        let digest = neha::blob::digest(&picture.bytes);
        if self.previous_screen_digest(target).as_deref() == Some(digest.as_str()) {
            result.output = ToolOutput::full(UNCHANGED_SCREEN_TEXT.to_owned());
            result.error = None;
            return result;
        }
        runtime.put_picture(picture);
        result
    }

    /// Hands one action its Vault entries and records their use.
    ///
    /// An SSH Computer receives no credential from the Space: its actions run
    /// with the remote account's own rights, so nothing is delivered there and
    /// no use is recorded for it. Elsewhere a refused call never reaches here,
    /// so the audit marks only the actions that actually run.
    async fn deliver_vault(
        &self,
        runtime: &RunRuntime,
        selection: &VaultSelection,
        target: Id,
    ) -> Result<(), String> {
        if self.is_ssh_computer(target) {
            return Ok(());
        }
        runtime.set_env(plain_secret_pairs(&selection.environment));
        runtime.set_secret_files(plain_secret_pairs(&selection.secret_files));
        self.audit_vault_use(&selection.entries, target)
            .await
            .map_err(|error| format!("the Vault's use could not be recorded: {error}"))
    }

    /// Builds the lazy bind authority for one target Computer.
    fn remote_connector(
        &self,
        plane: &CommandPlane,
        computer: Id,
        owner: Id,
        hosted: bool,
        reason: &'static str,
    ) -> Arc<RemoteConnector> {
        let budget = self.state.read().ok().and_then(|state| {
            state
                .runs
                .get(&self.run)
                .and_then(|run| run.budget_deadline)
        });
        Arc::new(RemoteConnector::new(
            computer,
            owner,
            self.acting,
            self.run,
            hosted,
            reason,
            Arc::clone(&plane.links),
            plane.worker_runtime.clone(),
            plane.compute_meter.clone(),
            plane.runs.drain_changes(),
            plane.state.clone(),
            plane.runs.stop_changes(),
            budget,
        ))
    }

    /// Returns the runtime for one Computer, binding a granted one on first use.
    async fn runtime_for(&self, computer: Id) -> Result<Arc<RunRuntime>, String> {
        if computer == self.computer {
            return Ok(Arc::clone(&self.inner));
        }
        // A granted Computer is checked again when its runtime is bound: a
        // skill's script reaches this path after the answer, and the owner may
        // have revoked the Grant while the card waited.
        if let Some(reason) = self.grant_denial(computer) {
            return Err(reason);
        }
        let plane = self
            .plane
            .ok_or_else(|| "the Space has no command plane".to_owned())?;
        // A cached runtime is reused only while its Computer still has the
        // settings generation it was built from. A granted SSH Computer whose
        // owner changed its settings or credential while this Run held the old
        // snapshot is rebuilt from the state as it is now: the next action
        // runs under the new settings instead of the snapshot the Run began
        // with. The Home runtime is never replaced; `RunRuntime::stale_reason`
        // refuses its actions instead.
        if let Ok(mut granted) = self.granted.lock() {
            let cached = granted
                .get(&computer)
                .map(|(generation, runtime)| (*generation, Arc::clone(runtime)));
            match cached {
                Some((generation, runtime)) if plane.ssh.generation(computer) == generation => {
                    return Ok(runtime);
                }
                Some(_) => {
                    granted.remove(&computer);
                }
                None => {}
            }
        }
        let (kind, owner, recorded_workspace) = {
            let state = self
                .state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?;
            let view = state
                .computers
                .get(&computer)
                .ok_or_else(|| "that Computer does not exist".to_owned())?;
            (view.kind.clone(), view.owner, view.workspace.clone())
        };
        if plane
            .runtime
            .lock()
            .map(|runtime| runtime.is_resetting(computer))
            .unwrap_or(true)
        {
            return Err("the Computer is resetting".to_owned());
        }
        // An SSH Computer has no channel to bind and no directory to prepare:
        // the Space dials it when an action runs, with the configured remote
        // workspace as the base directory. Its settings and generation are
        // read as one snapshot under the pool's change barrier, so a settings
        // change cannot land between them; the cached runtime carries the
        // generation it was built from, and a later change rebuilds it.
        if kind == "ssh" {
            let timeout = self
                .deps
                .map(|deps| deps.tool_timeout)
                .unwrap_or_default()
                .saturating_add(crate::remote::TIMEOUT_GRACE);
            let (runtime, generation) =
                ssh_runtime(Arc::clone(&plane.ssh), self.state, computer, None, timeout).await?;
            let runtime = Arc::new(runtime);
            if let Ok(mut granted) = self.granted.lock() {
                granted.insert(computer, (generation, Arc::clone(&runtime)));
            }
            return Ok(runtime);
        }
        // A Hosted Computer this process runs has no channel of its own: it is
        // a sandbox directory, and its runtime is built like the Home
        // Computer's.
        if kind == "hosted" && !plane.links.hosted_workers() {
            let local = plane
                .local_hosted
                .as_ref()
                .ok_or_else(|| "this Space has no local sandbox root".to_owned())?;
            let workspace = plane
                .runtime
                .lock()
                .ok()
                .and_then(|runtime| runtime.hosted_workspace(computer).cloned())
                .unwrap_or_else(|| local.workspace_dir(computer));
            let bot_view = self
                .state
                .read()
                .ok()
                .and_then(|state| state.bots.get(&self.bot).cloned());
            let bot_dir = match &bot_view {
                Some(bot) => local.bot_workspace_dir(computer, bot),
                None => local.workspace_dir(computer).join(self.bot.to_string()),
            };
            std::fs::create_dir_all(&bot_dir).map_err(|error| error.to_string())?;
            let bot_path = bot_dir.to_string_lossy().into_owned();
            let runtime = neha_computer::LocalRuntime::hosted_with_hidden(
                &workspace,
                vec![local.root().to_path_buf()],
            )
            .and_then(|runtime| runtime.with_working_dir(&bot_path))
            .map_err(|error| error.to_string())?
            .with_timeout(self.deps.map(|deps| deps.tool_timeout).unwrap_or_default())
            // This Computer runs inside the Space, so its sessions are kept
            // across the Run's actions by the Space's own manager.
            .with_process_manager(plane.local_process_manager(computer))
            .with_env(self.system_env.clone());
            let runtime = Arc::new(RunRuntime::Managed(runtime));
            if let Ok(mut granted) = self.granted.lock() {
                granted.insert(
                    computer,
                    (plane.ssh.generation(computer), Arc::clone(&runtime)),
                );
            }
            return Ok(runtime);
        }
        let access = self
            .log
            .as_ref()
            .map(|log| log.access.scoped(self.computer, computer))
            .unwrap_or_default();
        let timeout = self
            .deps
            .map(|deps| deps.tool_timeout)
            .unwrap_or_default()
            .saturating_add(crate::remote::TIMEOUT_GRACE);
        let hosted = kind == "hosted";
        let pinned_workspace = super::computer::pinned_workspace_for_run(
            plane,
            self.run,
            computer,
            &kind,
            &recorded_workspace,
        );
        let bot_folder = self.state.read().ok().and_then(|state| {
            state
                .bots
                .get(&self.bot)
                .and_then(|bot| bot.workspace_dir.clone())
        });
        let ensure_shared = kind == "local"
            && self
                .state
                .read()
                .map(|state| crate::commands::computers::computer_users(&state, computer).len() > 1)
                .unwrap_or(false);
        let runtime = Arc::new(RunRuntime::Remote(
            crate::remote::RemoteRuntime::lazy(
                self.remote_connector(plane, computer, owner, hosted, "action"),
                self.bot,
                plane.links.ids(),
                timeout,
            )
            .with_access(neha_bot::run::run_access(&access, None))
            .with_bot_folder(bot_folder)
            .with_ensure_shared(ensure_shared)
            .with_workspace(pinned_workspace)
            .with_env(self.system_env.clone())
            // A Hosted background start carries its lifetime limits so the
            // Worker enforces them even while the Space is unreachable.
            .with_hosted(hosted),
        ));
        if let Ok(mut granted) = self.granted.lock() {
            granted.insert(
                computer,
                (plane.ssh.generation(computer), Arc::clone(&runtime)),
            );
        }
        Ok(runtime)
    }

    /// Writes one transferred file through the destination runtime the copy
    /// bound and checked.
    ///
    /// A full-access destination must not be demoted by the daemon's narrower
    /// delivery runtime, and an ordinary destination must not widen. The
    /// temporary frame names the file's own directory, so both cases write
    /// exactly the path the User approved. An SSH end writes through the
    /// runtime already validated, so a Computer that changed while the source
    /// was read is never re-bound to another directory or host.
    async fn write_transfer(
        &self,
        computer: Id,
        destination: &RunRuntime,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<(), neha_computer::ByteError> {
        // An SSH Computer has no daemon to receive a write frame. The approval
        // card is its boundary, and the runtime this copy checked writes the
        // approved path.
        if matches!(destination, RunRuntime::Ssh(_)) {
            return destination.write_bytes(path, bytes).await;
        }
        let access = self
            .log
            .as_ref()
            .map(|log| log.access.scoped(self.computer, computer))
            .unwrap_or_default();
        let style = self
            .log
            .as_ref()
            .map(|log| log.links().path_style(computer))
            .unwrap_or_default();
        let absolute =
            path.starts_with('/') || path.starts_with('\\') || path.get(1..2) == Some(":");
        let roots = if absolute {
            let lexical = neha::folder::lexical_for(path, style);
            vec![neha::folder::parent_for(&lexical, style)]
        } else {
            Vec::new()
        };
        let plane = self.plane.ok_or_else(|| {
            neha_computer::ByteError::Failed("the Space has no command plane".to_owned())
        })?;
        let (kind, owner) = {
            let state = self.state.read().map_err(|_| {
                neha_computer::ByteError::Failed("the Space state is locked".to_owned())
            })?;
            let view = state.computers.get(&computer).ok_or_else(|| {
                neha_computer::ByteError::Failed("that Computer does not exist".to_owned())
            })?;
            (view.kind.clone(), view.owner)
        };
        if plane
            .runtime
            .lock()
            .map(|runtime| runtime.is_resetting(computer))
            .unwrap_or(true)
        {
            return Err(neha_computer::ByteError::Failed(
                "the Computer is resetting".to_owned(),
            ));
        }
        // A process-local Hosted Computer has no channel: its own sandbox
        // runtime writes inside its Workspace, never the Home Computer's.
        if kind == "hosted" && !plane.links.hosted_workers() {
            return destination.write_bytes(path, bytes).await;
        }
        let timeout = self
            .deps
            .map(|deps| deps.tool_timeout)
            .unwrap_or_default()
            .saturating_add(crate::remote::TIMEOUT_GRACE);
        // A sleeping Hosted destination binds here, with its Run demand, and
        // writes through the narrow one-shot frame: never the Home runtime.
        let (working_dir, working_dir_fallback) = match destination {
            RunRuntime::Remote(remote) => remote.working_dir_config(),
            _ => (None, false),
        };
        let pinned_workspace = match destination {
            RunRuntime::Remote(remote) => remote.pinned_workspace(),
            _ => None,
        };
        let bot_folder = self.state.read().ok().and_then(|state| {
            state
                .bots
                .get(&self.bot)
                .and_then(|bot| bot.workspace_dir.clone())
        });
        let mut runtime = crate::remote::RemoteRuntime::lazy(
            self.remote_connector(plane, computer, owner, kind == "hosted", "action"),
            self.bot,
            plane.links.ids(),
            timeout,
        )
        .with_access(neha_computer::channel::AccessFrame {
            full_access: false,
            write_roots: roots,
            read_roots: access.read_grants,
            current_grants: None,
            current_read_grants: None,
        })
        .with_bot_folder(bot_folder)
        .with_workspace(pinned_workspace)
        .with_env(self.system_env.clone());
        if let Some(directory) = working_dir {
            runtime = runtime.with_working_dir(directory);
        }
        if working_dir_fallback {
            runtime = runtime.with_working_dir_fallback(true);
        }
        runtime.write_bytes(path, bytes).await
    }

    /// Whether the Space dials one Computer itself instead of through a channel.
    fn is_ssh_computer(&self, computer: Id) -> bool {
        self.state.read().is_ok_and(|state| {
            state
                .computers
                .get(&computer)
                .is_some_and(|view| view.kind == "ssh")
        })
    }

    /// Answers `list_computers` from the projection and the live links.
    fn list_computers(&self) -> neha_computer::ActionResult {
        let Ok(state) = self.state.read() else {
            return neha_computer::ActionResult::failed("the Space state is locked");
        };
        let Some(run) = state.runs.get(&self.run) else {
            return neha_computer::ActionResult::failed("the run is gone");
        };
        let Some(bot) = state.bots.get(&run.bot) else {
            return neha_computer::ActionResult::failed("the Bot is gone");
        };
        let home = neha_bot::computer_access::home_computer(run, bot);
        // An SSH Computer is dialed by this process, so only the pool knows
        // whether its last attempt in this process worked. A fixture with no
        // command plane falls back to the projection's recorded answer.
        let ssh = self.plane;
        let mut computers = Vec::new();
        for (role, id) in std::iter::once(("home", home)).chain(
            neha_bot::computer_access::eligible_granted_computers(&state, run, bot)
                .into_iter()
                .map(|id| ("granted", id)),
        ) {
            let Some(view) = state.computers.get(&id) else {
                continue;
            };
            let online = match (view.kind.as_str(), self.log.as_ref()) {
                ("local", Some(log)) => log.links().online(id),
                ("hosted", Some(log)) => !log.links().hosted_workers() || log.links().online(id),
                _ => view.online,
            };
            let status = match view.kind.as_str() {
                "ssh" => match ssh.map(|plane| plane.ssh.status(id)) {
                    Some(neha_ssh::SshStatus::Connected) => "online",
                    Some(neha_ssh::SshStatus::Ready) => "ready",
                    Some(neha_ssh::SshStatus::Unreachable(_)) => "unreachable",
                    None if online => "online",
                    None => "offline",
                },
                "hosted" if !online => {
                    if matches!(
                        self.plane
                            .and_then(|plane| plane.worker_runtime.as_ref())
                            .map(|worker| worker.phase(id)),
                        Some(crate::workers::WorkerPhase::Starting)
                    ) {
                        "starting"
                    } else {
                        "asleep"
                    }
                }
                _ if online => "online",
                _ => "offline",
            };
            let (screen, _) = self
                .plane
                .map(|plane| plane.links.screen(id, &view.kind))
                .unwrap_or((false, Vec::new()));
            let capabilities = self
                .plane
                .and_then(|plane| plane.links.access_capabilities(id))
                .unwrap_or(crate::computer_link::AccessCapabilities::UNSUPPORTED);
            computers.push(json!({
                "id": id,
                "name": view.name,
                "role": role,
                "kind": view.kind,
                "path_style": neha_bot::computer_access::computer_path_style(
                    view,
                    (id == home).then_some(run.cwd.as_deref()).flatten(),
                    self.log
                        .as_ref()
                        .and_then(|log| log.links().declared_path_style(id)),
                ),
                "status": status,
                "capabilities": {
                    "screen": screen,
                    "app_control": self
                        .log
                        .as_ref()
                        .is_some_and(|log| {
                            state
                                .computers
                                .get(&id)
                                .is_some_and(|view| log.links().offers_apps(view, self.acting))
                        }),
                    "grants": capabilities.grants,
                    "full_access": capabilities.full_access,
                    // A read-only SSH Computer refuses execution and writes;
                    // every other Computer answers false.
                    "read_only": view
                        .ssh
                        .as_ref()
                        .is_some_and(|config| config.read_only),
                }
            }));
        }
        neha_computer::ActionResult::succeeded(ToolOutput::full(
            json!({ "computers": computers }).to_string(),
        ))
    }

    /// Returns the SSH settings digests an answered card sealed for one
    /// `transfer_file` action's two ends.
    ///
    /// The target's digest is the card's `ssh_settings` and the source's is
    /// its `transfer_from_settings`. A copy no card recorded has neither: a
    /// lasting rule allowed it, and each Computer's own fence answers. A state
    /// this call cannot read is an error, never "the settings are unchanged".
    async fn sealed_transfer_settings(
        &self,
        action: Id,
    ) -> Result<(Option<String>, Option<String>), String> {
        let approval = self
            .store
            .reader()
            .approval_for_action(self.run, action)
            .await
            .map_err(|_| "the approval record could not be read".to_owned())?;
        Ok(approval.map_or((None, None), |approval| {
            (approval.ssh_settings, approval.transfer_from_settings)
        }))
    }

    /// Serves one cross-Computer file copy.
    ///
    /// The destination is the Computer the answer selected and the source is
    /// the one the card recorded. Only an action no card recorded falls back to
    /// the names the call carries. Both ends are bound and re-checked here,
    /// after the approval, so a revoked grant or a Computer that moved cannot
    /// let a copy run. The bytes never reach the Model: only the sizes and
    /// paths it asked about are answered.
    async fn transfer_file(
        &self,
        destination: Option<Id>,
        action: Id,
        call: &TransferFileCall,
    ) -> Result<neha_computer::ActionResult, LoopError> {
        // The source is the Computer the card resolved. Only an action no
        // approval recorded — one a lasting rule allowed — reads the name
        // the call carries now.
        let recorded = self
            .store
            .reader()
            .approval_for_action(self.run, action)
            .await
            .map_err(|_| LoopError::Record("the approval record could not be read".to_owned()))?
            .and_then(|approval| approval.transfer_from);
        let (home, from, to, to_view) = {
            let state = self
                .state
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            let run = state
                .runs
                .get(&self.run)
                .ok_or_else(|| LoopError::Record("the run is gone".to_owned()))?;
            let bot = state
                .bots
                .get(&run.bot)
                .ok_or_else(|| LoopError::Record("the Bot is gone".to_owned()))?;
            let home = neha_bot::computer_access::home_computer(run, bot);
            // The answer named the Computer that receives the bytes. The
            // dispatch takes the target it selected, not the name the call
            // carried: a Computer renamed while the card waited cannot move
            // the copy to another host.
            let to = destination.unwrap_or(home);
            let from = match recorded {
                Some(from) => from,
                None => neha_bot::computer_access::resolve_named_computer(
                    &state,
                    run,
                    bot,
                    call.from_computer.as_deref(),
                )
                .map_err(LoopError::Record)?,
            };
            for target in [from, to] {
                neha_bot::computer_access::resolve_run_computer_use(&state, run, bot, target)
                    .map_err(|error| LoopError::Record(error.message().to_owned()))?;
            }
            (home, from, to, state.computers.get(&to).cloned())
        };
        if from == to {
            return Ok(neha_computer::ActionResult::failed(
                "transfer_file needs two different Computers",
            ));
        }
        let destination_is_ssh = to_view.as_ref().is_some_and(|view| view.kind == "ssh");
        if let Some(view) = to_view.as_ref().filter(|view| view.kind == "ssh")
            && view.ssh.as_ref().is_some_and(|config| config.read_only)
        {
            return Ok(neha_computer::ActionResult::failed(format!(
                "{} is a read-only SSH Computer, so it cannot receive a file",
                view.name
            )));
        }
        // The destination write fence is checked before any bytes cross: the
        // channel's write frame carries no folder roots, so the Space must
        // refuse a path outside the Bot's grants itself. An SSH Computer has no
        // daemon fence, so the approved card is its boundary.
        if !destination_is_ssh && let Some(log) = self.log.as_ref() {
            let access = log.access.scoped(home, to);
            if !access.full_access {
                let style = log.links().path_style(to);
                let mut roots = access.grants.clone();
                if access.cwd_writable && log.cwd.is_some() && to == home {
                    roots.extend(log.cwd.clone());
                }
                // The Bot's own directory inside the Computer's Workspace is
                // always writable and is not a grant.
                if let Ok(state) = self.state.read()
                    && let Some(computer) = state.computers.get(&to)
                    && !computer.workspace.is_empty()
                {
                    let separator = if style == neha::folder::PathStyle::Windows {
                        '\\'
                    } else {
                        '/'
                    };
                    roots.push(format!(
                        "{}{separator}{}",
                        computer.workspace.trim_end_matches(['/', '\\']),
                        self.bot
                    ));
                }
                // A relative destination resolves inside the Bot's Workspace,
                // which the daemon already allows; only an absolute path needs
                // the roots comparison.
                let absolute = call.to_path.starts_with('/')
                    || call.to_path.starts_with('\\')
                    || call.to_path.get(1..2) == Some(":");
                if absolute
                    && !roots
                        .iter()
                        .any(|root| neha_bot::approval::under_root_for(&call.to_path, root, style))
                {
                    return Ok(neha_computer::ActionResult::failed(
                        "the destination path is outside what this Bot may write on that Computer",
                    ));
                }
            }
        }
        // Both ends are bound before either is checked, and each is bound only
        // once: the runtimes below are the ones the copy reads and writes
        // through, so nothing can rebind a Computer after its card was
        // checked. A granted runtime is rebuilt from the settings as they are
        // now, and the Home one keeps the snapshot its Run began with.
        let from_runtime = match self.runtime_for(from).await {
            Ok(runtime) => runtime,
            Err(error) => return Ok(neha_computer::ActionResult::failed(error)),
        };
        let to_runtime = match self.runtime_for(to).await {
            Ok(runtime) => runtime,
            Err(error) => return Ok(neha_computer::ActionResult::failed(error)),
        };
        // The card recorded the digest of each SSH end it approved. The bound
        // runtimes hold the settings the copy would use, so a mismatch means
        // the answer no longer names this machine and no byte is read.
        let (sealed_target, sealed_source) = match self.sealed_transfer_settings(action).await {
            Ok(sealed) => sealed,
            Err(reason) => return Ok(neha_computer::ActionResult::failed(reason)),
        };
        if let Some(reason) = sealed_settings_changed(sealed_target.as_deref(), &to_runtime)
            .or_else(|| sealed_settings_changed(sealed_source.as_deref(), &from_runtime))
        {
            return Ok(neha_computer::ActionResult::failed(reason));
        }
        let bytes = match from_runtime.read_bytes(&call.from_path).await {
            Ok(bytes) => bytes,
            Err(neha_computer::ByteError::Lost(message)) => return Ok(lost_result(message)),
            Err(neha_computer::ByteError::TimedOut(message)) => {
                return Ok(timed_out_result(message));
            }
            Err(error) => return Ok(neha_computer::ActionResult::failed(error.to_string())),
        };
        if bytes.len() > neha_loop::tools::MAX_TRANSFER_FILE_BYTES {
            return Ok(neha_computer::ActionResult::failed(format!(
                "the file is larger than {} bytes",
                neha_loop::tools::MAX_TRANSFER_FILE_BYTES
            )));
        }
        let size = bytes.len();
        // The read may have waited on a Worker or a channel. Re-check the Run,
        // the Grant, and the Space before the destination changes.
        if self.is_closed() {
            return Ok(neha_computer::ActionResult::failed("the Space is closed"));
        }
        if let Some(reason) = self.grant_denial(to) {
            return Ok(neha_computer::ActionResult::failed(reason));
        }
        let run_active = self.state.read().is_ok_and(|state| {
            state
                .runs
                .get(&self.run)
                .is_some_and(|run| run.status.is_active())
        });
        if !run_active {
            return Ok(neha_computer::ActionResult::failed(
                "the run is no longer active",
            ));
        }
        // The read may have waited on a Worker or a channel. Both ends must
        // still be the snapshots this copy bound: a Computer changed while the
        // bytes were read would read from or write to a machine the answer
        // never named, so the copy stops before the destination changes.
        if let Some(reason) = from_runtime
            .stale_reason()
            .or_else(|| to_runtime.stale_reason())
        {
            return Ok(neha_computer::ActionResult::failed(reason));
        }
        match self
            .write_transfer(to, &to_runtime, &call.to_path, bytes)
            .await
        {
            Ok(()) => Ok(neha_computer::ActionResult::succeeded(ToolOutput::full(
                json!({
                    "from_computer": from,
                    "from_path": call.from_path,
                    "to_computer": to,
                    "to_path": call.to_path,
                    "bytes": size,
                })
                .to_string(),
            ))),
            Err(neha_computer::ByteError::Lost(message)) => Ok(lost_result(message)),
            Err(neha_computer::ByteError::TimedOut(message)) => Ok(timed_out_result(message)),
            Err(error) => Ok(neha_computer::ActionResult::failed(error.to_string())),
        }
    }
}

/// Returns why one end of an answered action no longer matches the runtime
/// dispatch bound for it.
///
/// A card records the digest of each SSH Computer it approved. The runtime
/// bound for dispatch holds the settings the action will actually use, so a
/// mismatch means the answer no longer names this machine. An end the card
/// sealed no digest for is not checked here: a Local or Hosted Computer has
/// its own fence.
fn sealed_settings_changed(sealed: Option<&str>, runtime: &RunRuntime) -> Option<String> {
    let sealed = sealed?;
    (runtime.ssh_settings_digest().as_deref() != Some(sealed))
        .then(|| neha_ssh::APPROVAL_SETTINGS_CHANGED.to_owned())
}

/// Builds the result of a transfer whose outcome never came back.
fn lost_result(message: String) -> neha_computer::ActionResult {
    neha_computer::ActionResult {
        status: neha_computer::ActionStatus::Unknown,
        output: ToolOutput::full(message.clone()),
        error: Some(message),
    }
}

/// Builds the result of a transfer that ran past its time limit.
fn timed_out_result(message: String) -> neha_computer::ActionResult {
    neha_computer::ActionResult {
        status: neha_computer::ActionStatus::TimedOut,
        output: ToolOutput::full(message.clone()),
        error: Some(message),
    }
}

/// Returns the channel version the bound runtime sends its actions over,
/// binding a lazy remote runtime first.
///
/// A process-local runtime has no channel, and neither does an SSH Computer:
/// neither negotiates a version.
async fn runtime_channel_version(runtime: &RunRuntime) -> Result<Option<u32>, String> {
    match runtime {
        RunRuntime::Remote(remote) => remote.bind_channel_version().await.map(Some),
        // An SSH Computer receives no Vault delivery, so it has no channel
        // version to refuse.
        RunRuntime::Managed(_) | RunRuntime::Ssh(_) => Ok(None),
    }
}

/// Whether one screen command requires channel version 22 or newer.
fn app_command_needs_v22(command: &ScreenCommand) -> bool {
    matches!(
        command,
        ScreenCommand::AppObserve { .. }
            | ScreenCommand::AppAct { .. }
            | ScreenCommand::AppWindows { query: Some(_) }
    )
}

/// Returns why an Action may not run, when the Vault delivered file
/// credentials the Computer's channel cannot receive.
///
/// A Computer speaking an older channel ignores
/// `HostFrame::Action::secret_files`, so the action would run without the
/// file its command reads. The refusal fails the action visibly before the
/// Vault use is recorded, instead of letting a server-side strip warning be
/// the only trace of the lost credential. Only an Action that consumes file
/// credentials is refused: a File or screen action never carries them, so an
/// older Computer still serves it. A process-local runtime, and a Computer
/// whose bound runtime holds no channel, negotiate no version: their own
/// execution path decides what they can receive.
fn vault_delivery_refusal(
    action: &Action,
    secret_files: &[(String, SecretString)],
    version: Option<u32>,
) -> Option<String> {
    if !crate::remote::action_accepts_vault_delivery(action) || secret_files.is_empty() {
        return None;
    }
    let version = version?;
    if version >= neha_computer::channel::SECRET_FILES_VERSION {
        return None;
    }
    Some(format!(
        "this Computer speaks channel version {version}, which cannot receive the Vault file credential(s) this action needs; update the Computer to version {} and reconnect it, then try again",
        neha_computer::channel::SECRET_FILES_VERSION
    ))
}

impl neha_computer::ComputerRuntime for RedactingRuntime<'_> {
    fn execute(
        &self,
        action: neha_computer::Action,
    ) -> impl std::future::Future<Output = neha_computer::ActionResult> + Send {
        self.run_action(None, action)
    }

    fn take_picture(&self) -> Option<neha_computer::Picture> {
        if let Some(picture) = self
            .mcp_picture
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        {
            return Some(picture);
        }
        let target = self.last.lock().ok().and_then(|last| *last);
        match target {
            Some(computer) if computer != self.computer => self
                .granted
                .lock()
                .ok()
                .and_then(|granted| {
                    granted
                        .get(&computer)
                        .map(|(_, runtime)| Arc::clone(runtime))
                })
                .and_then(|runtime| runtime.take_picture()),
            _ => self.inner.take_picture(),
        }
    }

    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, neha_computer::ByteError>> + Send {
        let path = path.to_owned();
        async move { self.inner.read_bytes(&path).await }
    }

    fn write_bytes(
        &self,
        path: &str,
        bytes: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(), neha_computer::ByteError>> + Send {
        let path = path.to_owned();
        async move { self.inner.write_bytes(&path, bytes).await }
    }
}

impl neha_loop::run::Runtime for RedactingRuntime<'_> {
    fn execute_on(
        &self,
        computer: Option<Id>,
        action: neha_computer::Action,
    ) -> impl std::future::Future<Output = neha_computer::ActionResult> + Send {
        self.run_action(computer, action)
    }

    #[allow(clippy::manual_async_fn)]
    fn process_on(
        &self,
        computer: Option<Id>,
        call: neha_computer::ProcessCall,
    ) -> impl std::future::Future<Output = neha_computer::ActionResult> + Send {
        self.run_process(computer, call)
    }

    fn may_finish_silently(&self) -> bool {
        self.state
            .read()
            .is_ok_and(|state| state.run_handed_off_without_later_steer(self.run))
    }

    #[allow(clippy::manual_async_fn)]
    fn serve(
        &self,
        action: Id,
        call: SpaceCall,
    ) -> impl std::future::Future<Output = Result<ActionResult, LoopError>> + Send {
        self.serve_on(None, action, call)
    }

    #[allow(clippy::manual_async_fn)]
    fn serve_on(
        &self,
        computer: Option<Id>,
        action: Id,
        call: SpaceCall,
    ) -> impl std::future::Future<Output = Result<ActionResult, LoopError>> + Send {
        async move {
            let target = computer.unwrap_or(self.computer);
            match call {
                SpaceCall::ListComputers => Ok(self.list_computers()),
                SpaceCall::TransferFile(call) => self.transfer_file(computer, action, &call).await,
                SpaceCall::Skill { name, reference } => {
                    Ok(match self.skill_text(&name, reference.as_deref()).await {
                        Ok(body) => ActionResult::succeeded(ToolOutput::full(body)),
                        Err(error) => ActionResult::failed(error),
                    })
                }
                SpaceCall::Mcp { name, arguments } => {
                    if let Some(tool) = self
                        .mcp
                        .mcp_tool(&name)
                        .filter(|tool| tool.computer.is_some())
                        .cloned()
                    {
                        Ok(self.computer_mcp_call(action, &tool, &arguments).await)
                    } else {
                        Ok(self.mcp_call(action, &name, &arguments).await)
                    }
                }
                SpaceCall::ScreenAct(batch) => self.screen_act(batch).await,
                SpaceCall::AppAct(batch) => self.app_act(batch).await,
                SpaceCall::BrowserAct(batch) => self.browser_act(batch).await,
                SpaceCall::AppTypeSecret {
                    target: control,
                    entry,
                    field,
                } => Ok(self
                    .execute_secret_screen_input(Some(&control), &entry, field.as_deref())
                    .await),
                // The loop answers a load from the recorder before it asks
                // the runtime to serve anything: the catalog is Space state,
                // not a Computer action.
                SpaceCall::LoadTools(_) => Ok(ActionResult::failed(
                    "load_tools is answered by the Space's record, not by a Computer action",
                )),
                SpaceCall::HandoffToBot { to, text } => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed("the Group run is gone".to_owned()));
                    };
                    match handoff_to_bot(log, self.groups, &to, text).await {
                        Ok((target, value)) => {
                            if let Some(deps) = self.deps {
                                deps.plane.runs.enqueue_deps(deps, target);
                            }
                            Ok(ActionResult::succeeded(ToolOutput::full(
                                serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()),
                            )))
                        }
                        Err(error) => Ok(ActionResult::failed(error.to_string())),
                    }
                }
                SpaceCall::Task(call) => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed("the Group run is gone".to_owned()));
                    };
                    match call {
                        neha_loop::tools::TaskCall::List => {
                            match crate::commands::list_from_bot(
                                log.store(),
                                self.state,
                                log.chat,
                                log.acting,
                            )
                            .await
                            {
                                Ok(value) => Ok(ActionResult::succeeded(ToolOutput::full(
                                    serde_json::to_string(&value)
                                        .unwrap_or_else(|_| "[]".to_owned()),
                                ))),
                                Err(error) => Ok(ActionResult::failed(error.to_string())),
                            }
                        }
                        neha_loop::tools::TaskCall::Create { text, tags, needs } => {
                            let Some(plane) = self.plane else {
                                return Ok(ActionResult::failed(
                                    "the Space has no command plane".to_owned(),
                                ));
                            };
                            match crate::commands::create_from_bot(
                                crate::commands::BoardWrite {
                                    store: log.store(),
                                    state: log.state(),
                                    groups: self.groups,
                                    runs: log.runs(),
                                    plane,
                                },
                                crate::commands::BoardRun {
                                    bot: log.bot,
                                    run: log.run,
                                    acting: log.acting,
                                },
                                log.chat,
                                text,
                                tags,
                                needs,
                            )
                            .await
                            {
                                Ok((value, queued)) => {
                                    if let Some(deps) = self.deps {
                                        for bot in queued {
                                            deps.plane.runs.enqueue_deps(deps, bot);
                                        }
                                    }
                                    Ok(ActionResult::succeeded(ToolOutput::full(
                                        serde_json::to_string(&value)
                                            .unwrap_or_else(|_| "{}".to_owned()),
                                    )))
                                }
                                Err(error) => Ok(ActionResult::failed(error.to_string())),
                            }
                        }
                        neha_loop::tools::TaskCall::Release { task }
                        | neha_loop::tools::TaskCall::Fail { task, reason: _ } => {
                            let Some(plane) = self.plane else {
                                return Ok(ActionResult::failed(
                                    "the Space has no command plane".to_owned(),
                                ));
                            };
                            let (target, reason) = match &call {
                                neha_loop::tools::TaskCall::Release { .. } => {
                                    (neha::record::TaskState::Ready, None)
                                }
                                neha_loop::tools::TaskCall::Fail { reason, .. } => {
                                    (neha::record::TaskState::Failed, reason.clone())
                                }
                                _ => unreachable!(),
                            };
                            match crate::commands::settle_from_bot(
                                crate::commands::BoardWrite {
                                    store: log.store(),
                                    state: log.state(),
                                    groups: self.groups,
                                    runs: log.runs(),
                                    plane,
                                },
                                crate::commands::BoardRun {
                                    bot: log.bot,
                                    run: log.run,
                                    acting: log.acting,
                                },
                                task,
                                target,
                                reason,
                            )
                            .await
                            {
                                Ok(value) => Ok(ActionResult::succeeded(ToolOutput::full(
                                    serde_json::to_string(&value)
                                        .unwrap_or_else(|_| "{}".to_owned()),
                                ))),
                                Err(error) => Ok(ActionResult::failed(error.to_string())),
                            }
                        }
                    }
                }
                SpaceCall::StandingWork(call) => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed(
                            "the Standing Work run is gone".to_owned(),
                        ));
                    };
                    match crate::commands::standing::tool(log, action, call).await {
                        Ok(value) => Ok(ActionResult::succeeded(ToolOutput::full(
                            serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()),
                        ))),
                        Err(error) => Ok(ActionResult::failed(error.to_string())),
                    }
                }
                SpaceCall::SpaceManagement(call) => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed(
                            "the Space management run is gone".to_owned(),
                        ));
                    };
                    let Some(plane) = &self.plane else {
                        return Ok(ActionResult::failed(
                            "the Space management command plane is gone".to_owned(),
                        ));
                    };
                    match crate::commands::management::tool(plane, log, action, call).await {
                        Ok(value) => Ok(ActionResult::succeeded(ToolOutput::full(
                            serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()),
                        ))),
                        Err(error) => Ok(ActionResult::failed(error.to_string())),
                    }
                }
                SpaceCall::PresentAction(arguments) => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed(
                            "the Space presentation run is gone".to_owned(),
                        ));
                    };
                    let Some(plane) = &self.plane else {
                        return Ok(ActionResult::failed(
                            "the Space presentation command plane is gone".to_owned(),
                        ));
                    };
                    match crate::commands::management::present_action(plane, log, action, arguments)
                        .await
                    {
                        Ok(value) => Ok(ActionResult::succeeded(ToolOutput::full(
                            serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()),
                        ))),
                        Err(error) => Ok(ActionResult::failed(error.to_string())),
                    }
                }
                // Asking the User to take control records nothing here: the
                // run ends standing aside and the wait is recorded once, with
                // the step's other results, by the loop's end.
                SpaceCall::Takeover { reason } => {
                    if let Ok(mut aside) = self.standing_aside.lock() {
                        *aside = Some(Yield::Takeover { reason });
                    }
                    Ok(ActionResult::succeeded(ToolOutput::full(
                        "I asked the User to take control of the screen.",
                    )))
                }
                SpaceCall::Script {
                    skill,
                    script,
                    arguments,
                } => {
                    if self.instructions_only {
                        return Ok(ActionResult::failed(
                            "this Space treats skills as instructions only, so a skill's script never runs",
                        ));
                    }
                    let identity = match self.dispatched_script(action) {
                        Ok(identity) => identity,
                        Err(error) => return Ok(ActionResult::failed(error)),
                    };
                    if let Err(error) = self
                        .script_still_answers(action, &identity, &skill, &script)
                        .await
                    {
                        return Ok(ActionResult::failed(error));
                    }
                    let content = match self.blobs.get(&identity.sha256).await {
                        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                        Err(error) => {
                            return Ok(ActionResult::failed(format!(
                                "the script {script:?} of {skill:?} is missing: {error}"
                            )));
                        }
                    };
                    if neha::blob::digest(content.as_bytes()) != identity.sha256 {
                        return Ok(ActionResult::failed(
                            "the script's bytes are not the ones the Space recorded",
                        ));
                    }
                    // A script runs through the inner runtime, so its
                    // environment, its use, and its scrubber are resolved here
                    // before it starts.
                    let selection = match self.vault_selection().await {
                        Ok(selection) => selection,
                        Err(error) => return Ok(ActionResult::failed(error)),
                    };
                    // The script runs as a Shell-class action, so a Computer
                    // that cannot receive the file credential must fail the
                    // action before the Vault use is recorded.
                    let script_action = Action::RunScript {
                        name: identity.name,
                        content,
                        arguments,
                    };
                    if let Some(reason) = self.draining_denial(target) {
                        return Ok(ActionResult::failed(reason));
                    }
                    if let Some(reason) = self.grant_denial(target) {
                        return Ok(ActionResult::failed(reason));
                    }
                    // Bind the Computer before deciding delivery: a wake or a
                    // reconnect here exposes the version the script will
                    // actually travel over.
                    let runtime = match self.runtime_for(target).await {
                        Ok(runtime) => runtime,
                        Err(error) => return Ok(ActionResult::failed(error)),
                    };
                    // An answered script card names the SSH Computer's
                    // settings as they were when the card was written. A
                    // granted runtime has by now been rebuilt from the
                    // settings as they are, so the digest is the only thing
                    // left that can tell the answer still names this machine.
                    if let Some(reason) = self
                        .approved_ssh_settings_changed(target, Some(action))
                        .await
                    {
                        return Ok(ActionResult::failed(reason));
                    }
                    // A script a rule allowed without a card is re-decided
                    // against the runtime that would run it, as a direct
                    // action is, before any byte of it is delivered.
                    if let Err(reason) = self.direct_ssh_decision_holds(target, &runtime).await {
                        return Ok(ActionResult::failed(reason));
                    }
                    // A script reaches the host as one delivered action, so a
                    // stale SSH snapshot must stop it here, before anything is
                    // sent.
                    if let Some(reason) = runtime.stale_reason() {
                        return Ok(ActionResult::failed(reason));
                    }
                    if !selection.entries.is_empty() {
                        let version = match runtime_channel_version(&runtime).await {
                            Ok(version) => version,
                            Err(error) => return Ok(ActionResult::failed(error)),
                        };
                        if let Some(reason) =
                            vault_delivery_refusal(&script_action, &selection.secret_files, version)
                        {
                            return Ok(ActionResult::failed(reason));
                        }
                    }
                    if self.is_closed() {
                        return Ok(ActionResult::failed("the Space is closed"));
                    }
                    if let Some(reason) = self.grant_denial(target) {
                        return Ok(ActionResult::failed(reason));
                    }
                    if let Some(reason) = self.draining_denial(target) {
                        return Ok(ActionResult::failed(reason));
                    }
                    // An SSH Computer receives no Vault delivery and records
                    // no use; every other Computer gets both here.
                    if let Err(error) = self.deliver_vault(&runtime, &selection, target).await {
                        return Ok(ActionResult::failed(error));
                    }
                    let result = runtime.execute(script_action).await;

                    Ok(self.finalize_result_for(target, result, &selection).await)
                }
            }
        }
    }

    // The loop asks before a Model request: the reply it produces is bound to
    // the picture the run holds now, so a screenshot inside that reply cannot
    // count as the look the Model decided from.
    fn begin_decision(&self) {
        if let Ok(mut state) = self.state.write() {
            state.begin_decision(self.run, self.computer, self.bot);
        }
    }

    // The loop asks before an action would start: while a User holds the
    // Bot's screen, nothing the Bot does may land on it, so the run stands
    // aside and the action waits for the resume. A screen whose handoff
    // generation moved since the run last looked is the same case for an input
    // action: its coordinates came from a picture the User changed.
    #[allow(clippy::manual_async_fn)]
    fn yield_point(
        &self,
        screen_input: Option<bool>,
    ) -> impl std::future::Future<Output = Option<Yield>> + Send {
        let controlled =
            self.screens
                .blocks_action(self.computer, self.bot, screen_input.is_some());
        let screen_input = screen_input == Some(true);
        let stale = !controlled
            && screen_input
            && self
                .state
                .read()
                .is_ok_and(|state| state.screen_input_is_stale(self.run, self.computer, self.bot));
        #[cfg(any(test, feature = "test-support"))]
        let bot = self.bot;
        async move {
            // A test pauses here with the generation check already made, so a
            // claim and a release can complete before the action's dispatch.
            #[cfg(any(test, feature = "test-support"))]
            if screen_input {
                pause_after_screen_check(bot).await;
            }
            (controlled || stale).then_some(Yield::Control)
        }
    }

    fn standing_aside(&self) -> Option<Yield> {
        self.standing_aside
            .lock()
            .ok()
            .and_then(|mut aside| aside.take())
    }
}

/// Records a Handoff from this Run to another Bot in the same Thread.
///
/// The target resolves from the Group's Bot members, so the Model names
/// either a Bot id or its exact Group Bot name. A target that does not
/// resolve refuses the call as a tool result and records no Message.
///
/// Returns the resolved target with the tool result the Model reads.
async fn handoff_to_bot(
    log: &RunLog<'_>,
    groups: &GroupLocks,
    to: &str,
    text: String,
) -> Result<(Id, Value), LoopError> {
    let target = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let members = group_bot_members(&state, log.chat)?;
        resolve_handoff_target(&members, log.bot, to).map_err(LoopError::Record)?
    };
    // A Handoff writes a Message, so it admits like every other write.
    // The dispatched action already checked the acting Member.
    log.admit_write(true, false)
        .await
        .map_err(|error| LoopError::Record(error.to_string()))?;
    let runtime = log.plane.runtime.clone();
    let token = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let mut runtime = runtime
            .lock()
            .map_err(|_| LoopError::Record("the runtime state is locked".to_owned()))?;
        let token = neha_record::state::BotToken {
            bot: log.bot,
            chat: log.chat,
            run: log.run,
            acting: log.acting,
            subagent: None,
            expires: Instant::now() + Duration::from_secs(60),
        };
        runtime
            .issue_run_token(&state, token.clone())
            .ok_or_else(|| LoopError::Record("the run is no longer active".to_owned()))?;
        token
    };
    crate::commands::bot_handoff_message(
        crate::commands::HandoffDeps {
            store: log.store(),
            state: log.state(),
            runtime: &runtime,
            groups,
            runs: log.runs(),
        },
        crate::commands::HandoffRequest {
            token: &token,
            chat: log.chat,
            to: target,
            text,
            file: None,
        },
        Id::new(),
        log.standing().limits.max_thread_handoffs,
    )
    .await
    .map(|outcome| {
        let mut result = outcome.result;
        result["note"] = json!(HANDOFF_NOTE);
        (target, result)
    })
    .map_err(|error| LoopError::Record(error.to_string()))
}

impl RunActionRuntime for RedactingRuntime<'_> {
    fn recovered_action_values(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<SecretString>, String>> + Send {
        RedactingRuntime::recovered_action_values(self)
    }

    fn scrubbed(&self, values: &[SecretString]) -> Scrubbed {
        RedactingRuntime::scrubbed(self, values)
    }
}

/// Returns one stopped `screen_act` step, keeping the status the Computer
/// reported.
///
/// A step whose result never returned stays `Unknown` or `TimedOut`: the Run
/// must stop on that status rather than read the batch as a plain failure it
/// may continue from. The message names how far the batch got.
fn screen_act_failure(result: ActionResult, context: String) -> ActionResult {
    let reason = result
        .error
        .clone()
        .unwrap_or_else(|| result.output.text.clone());
    let message = format!("{context}: {reason}");
    ActionResult {
        status: result.status,
        output: ToolOutput::full(message.clone()),
        error: Some(message),
    }
}

/// Returns one stopped `app_act` step, keeping the status the Computer reported.
fn app_act_failure(result: ActionResult, context: String) -> ActionResult {
    screen_act_failure(result, context)
}

/// The readable name of one application action in a stopped `app_act` batch.
/// Why an older daemon refuses a target-based app scroll before it is sent.
///
/// The target form is only offered to daemons whose greeting carries the
/// optional `supports_app_scroll_target` capability; older v22 daemons expect
/// numeric `x`/`y` and would fail to deserialize the whole `AppAct` frame.
fn scroll_target_refusal(
    action: &neha::computer::AppAction,
    supported: bool,
) -> Option<&'static str> {
    if supported {
        return None;
    }
    matches!(
        action,
        neha::computer::AppAction::Scroll {
            target: Some(_),
            ..
        }
    )
    .then_some(
        "this Computer's daemon is older than target-based scrolling; pass x and y for scroll or update the Computer, then reconnect it",
    )
}

fn app_action_kind(action: &neha::computer::AppAction) -> &'static str {
    use neha::computer::AppAction;
    match action {
        AppAction::Click { count: 2, .. } => "double_click",
        AppAction::Click {
            button: neha::computer::AppMouseButton::Right,
            ..
        } => "right_click",
        AppAction::Click { .. } => "click",
        AppAction::Hover { .. } => "hover",
        AppAction::Drag { .. } => "drag",
        AppAction::Scroll { .. } => "scroll",
        AppAction::Type { .. } => "type",
        AppAction::SetValue { .. } => "set_value",
        AppAction::SelectText { .. } => "select_text",
        AppAction::Key { .. } => "key",
        AppAction::Paste { .. } => "paste",
        AppAction::Invoke { .. } => "invoke",
        AppAction::PerformAction { .. } => "perform_action",
        AppAction::Show => "show",
        AppAction::Activate => "activate",
        AppAction::Wait { .. } => "wait",
    }
}

/// Returns the digest of the last screen picture recorded for one target
/// Computer of a Run.
///
/// Only a screen observation with a recorded picture counts: an image file
/// read is not a look at the screen, and a text-only unchanged screenshot
/// carries no new digest, so the last actual picture stays the comparison
/// point across restarts and replay.
fn last_screen_digest_in(
    run: &neha_record::state::RunView,
    home: Id,
    target: Id,
) -> Option<String> {
    run.actions.iter().rev().find_map(|action| {
        if action.computer.unwrap_or(home) != target {
            return None;
        }
        action
            .image
            .clone()
            .filter(|_| neha::tool::observes_screen(&action.tool, true))
    })
}

/// Returns how many consecutive successful `screen_act` tails stayed visually
/// unchanged since the last new screen picture.
///
/// Only a successful observing `screen_act` whose output says the screen was
/// unchanged adds to the count; a failed or `observe: false` batch adds
/// nothing. Any other action (including a text-only deduplicated screenshot or
/// a semantic `browser_snapshot`) neither adds nor resets it: the count is
/// about repeated blind screen actions, and only a newly recorded screen
/// picture resets the baseline. A plain screenshot with a new picture is such
/// a reset.
///
/// This is derived from the record's actions, so a Space restart or resume
/// continues the count from the recorded outputs rather than starting over.
fn unchanged_screen_act_streak_in(
    run: &neha_record::state::RunView,
    home: Id,
    target: Id,
) -> usize {
    let mut count = 0;
    for action in run.actions.iter().rev() {
        if action.computer.unwrap_or(home) != target {
            continue;
        }
        if action.image.is_some() && neha::tool::observes_screen(&action.tool, true) {
            break;
        }
        if action.tool == neha_loop::tools::SCREEN_ACT
            && action.status == neha::record::ActionStatus::Succeeded
            && action.arguments.get("observe").and_then(Value::as_bool) != Some(false)
            && action.output.contains(UNCHANGED_SCREEN_TEXT)
        {
            count += 1;
        }
    }
    count
}

/// The readable name of one screen command, as a stopped `screen_act` batch
/// reports the action that failed.
fn screen_command_kind(command: &ScreenCommand) -> &'static str {
    match command {
        ScreenCommand::Pointer { pointer } => match pointer {
            Pointer::Click {
                button: 1,
                count: 1,
                ..
            } => "left_click",
            Pointer::Click {
                button: 1,
                count: 2,
                ..
            } => "double_click",
            Pointer::Click {
                button: 1,
                count: 3,
                ..
            } => "triple_click",
            Pointer::Click { button: 3, .. } => "right_click",
            Pointer::Click { .. } => "click",
            Pointer::Move { .. } => "mouse_move",
            Pointer::Drag { .. } => "left_click_drag",
            Pointer::Press { .. } => "left_mouse_down",
            Pointer::Release { .. } => "left_mouse_up",
            Pointer::Scroll { .. } => "scroll",
        },
        ScreenCommand::Type { .. } => "type",
        ScreenCommand::TypeSecret { .. } => "type_secret",
        ScreenCommand::AppTypeSecret { .. } => "app_type_secret",
        ScreenCommand::Key { .. } => "key",
        ScreenCommand::CursorPosition => "cursor_position",
        ScreenCommand::Wait { .. } => "wait",
        ScreenCommand::Screenshot => "screenshot",
        ScreenCommand::AppWindows { .. } => "app_windows",
        ScreenCommand::AppObserve { .. } => "app_observe",
        ScreenCommand::AppAct { action, .. } => app_action_kind(action),
        _ => "screen",
    }
}
#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use neha::id::Id;
    use neha::record::{
        ActionStatus, Author, ComputerSharing, EventDraft, EventKind, RuleEffect, SshAuthKind,
        SshComputerConfig, VaultSaved,
    };
    use neha::seq::Seq;
    use neha::vault::{VaultBots, VaultKind, VaultSchema, VaultTemplate, encode_secret_values};
    use serde_json::{Value, json};

    use super::{
        DIRECT_SSH_DECISION_CHANGED, RedactingRuntime, RunRuntime, background_start_refusal,
        watch_budget_refusal,
    };
    use crate::commands::fixtures::{TestSpace, ask, bot_view, run_view};
    use crate::computer_link::{AccessCapabilities, Answer, ComputerLink, ScreenDeclaration};
    use crate::remote::RemoteRuntime;
    use neha_bot::run::redaction::process_scrubber;
    use neha_bot::run::{McpCatalog, PromptParts, RunLog};
    use neha_record::locks::GroupLocks;
    use neha_record::state::{AccessView, ActionView, RunStatus, StateCollections as _};
    use neha_ssh::{SshRuntime, SshTarget};

    /// One Computer as the live State holds it.
    fn computer_view(id: Id, kind: &str) -> neha_record::state::ComputerView {
        neha_record::state::ComputerView {
            id,
            paired: None,
            owner: Id::new(),
            kind: kind.to_owned(),
            online: true,
            workspace: "/deployment/specific".to_owned(),
            name: kind.to_owned(),
            sharing: ComputerSharing::Exclusive,
            space: false,
            screen_geometry: None,
            screen: true,
            supports_local_viewing: false,
            supports_local_control: false,
            screen_viewers: Some(0),
            app_control: false,
            permissions: Vec::new(),
            mcp_servers: None,
            mcp_error: None,
            asleep: false,
            starting: false,
            start_failed: None,
            restoring: None,
            awake_since: None,
            draining_reason: None,
            supports_grants: true,
            supports_full_access: true,
            supports_cwd: true,
            execution_policy: None,
            path_style: neha::folder::PathStyle::Posix,
            sandboxed: Some(true),
            granted_bots: Vec::new(),
            home_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
        }
    }

    /// Builds one Run/Bot/Computer context and asks the eligibility rule.
    #[allow(clippy::too_many_arguments)]
    async fn background_eligibility(
        kind: &str,
        origin: neha::record::RunOrigin,
        subagent: Option<Id>,
        target_home: bool,
        local_run: bool,
        first_use: bool,
    ) -> (Option<String>, Option<String>) {
        let space = TestSpace::open().await;
        let bot_id = Id::new();
        let home = Id::new();
        let granted = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let mut bot = bot_view();
        bot.id = bot_id;
        bot.owner = acting;
        bot.computer = home;
        let mut run = run_view(None);
        run.id = Id::new();
        run.chat = chat;
        run.bot = bot_id;
        run.acting = acting;
        run.computer = Some(home);
        run.origin = origin;
        run.subagent = subagent;
        {
            let mut state = space.state.write().unwrap();
            state.bots.insert(bot_id, bot.clone());
            state.computers.insert(home, computer_view(home, kind));
            state
                .computers
                .insert(granted, computer_view(granted, "local"));
            state.runs.insert(run.id, run.clone());
            if local_run {
                state.insert_local_run(run.id);
            }
            if first_use {
                state.insert_first_use_allowed((bot_id, acting, home));
            }
        }
        let state = space.state.read().unwrap();
        let home_answer = background_start_refusal(
            &state,
            run.id,
            bot_id,
            acting,
            if target_home { home } else { granted },
        );
        let ssh_answer = background_start_refusal(&state, run.id, bot_id, acting, home);
        (home_answer, ssh_answer)
    }

    /// Every context the plan forbids is refused with a reason the Model can
    /// act on, and every allowed one passes.
    #[tokio::test]
    async fn background_start_eligibility_closes_each_forbidden_context() {
        let user = neha::record::RunOrigin::User;
        // The main Run on the Bot's Home Local Computer may start one.
        let (home, _) = background_eligibility("local", user, None, true, false, false).await;
        assert_eq!(home, None, "a main Home Local Run is allowed");
        // A Granted Computer is never a lasting process host.
        let (granted, _) = background_eligibility("local", user, None, false, false, false).await;
        assert!(
            granted
                .as_deref()
                .is_some_and(|reason| reason.contains("Home Computer")),
            "{granted:?}"
        );
        // A Subagent ends with its Run.
        let (subagent, _) =
            background_eligibility("local", user, Some(Id::new()), true, false, false).await;
        assert!(
            subagent
                .as_deref()
                .is_some_and(|reason| reason.contains("Subagent")),
            "{subagent:?}"
        );
        // Standing Work has no real Message anchor.
        let (standing, _) = background_eligibility(
            "local",
            neha::record::RunOrigin::StandingWork,
            None,
            true,
            false,
            false,
        )
        .await;
        assert!(
            standing
                .as_deref()
                .is_some_and(|reason| reason.contains("Standing Work")),
            "{standing:?}"
        );
        // An SSH Home has no managed session host.
        let (_, ssh) = background_eligibility("ssh", user, None, true, false, false).await;
        assert!(
            ssh.as_deref().is_some_and(|reason| reason.contains("SSH")),
            "{ssh:?}"
        );
        // A Group's run-level FirstUseLocal answer covers one Run only.
        let (group_only, _) = background_eligibility("local", user, None, true, true, false).await;
        assert!(
            group_only
                .as_deref()
                .is_some_and(|reason| reason.contains("current Run only")),
            "{group_only:?}"
        );
        let (group_lasted, _) = background_eligibility("local", user, None, true, true, true).await;
        assert_eq!(
            group_lasted, None,
            "a lasting first-use answer covers a background start"
        );
        // A wake Run may start its own follow-up process on the same machine.
        let (wake, _) = background_eligibility(
            "local",
            neha::record::RunOrigin::ProcessEvent,
            None,
            true,
            false,
            false,
        )
        .await;
        assert_eq!(wake, None, "a ProcessEvent Run acts on its Home Computer");
        // A Board Task Run is a real Conversation anchor.
        let (board, _) = background_eligibility(
            "local",
            neha::record::RunOrigin::BoardTask,
            None,
            true,
            false,
            false,
        )
        .await;
        assert_eq!(
            board, None,
            "a Board Task Run may start a background process"
        );
    }

    /// A process at the wake-budget boundary may still read and write; only
    /// arming another automatic wake waits for the User's next Message.
    #[test]
    fn target_app_scroll_is_refused_until_the_daemon_declares_the_capability() {
        let target = neha::computer::AppAction::Scroll {
            target: Some("@obs-1:e4".to_owned()),
            x: None,
            y: None,
            relative: false,
            delta_x: 0,
            delta_y: 2,
        };
        assert!(super::scroll_target_refusal(&target, true).is_none());
        let reason = super::scroll_target_refusal(&target, false).unwrap();
        assert!(reason.contains("target-based scrolling"), "{reason}");
        let coordinates = neha::computer::AppAction::Scroll {
            target: None,
            x: Some(10),
            y: Some(20),
            relative: false,
            delta_x: 0,
            delta_y: 2,
        };
        assert!(super::scroll_target_refusal(&coordinates, false).is_none());
    }

    #[test]
    fn the_automatic_wake_budget_refuses_only_a_new_watch() {
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let acting = Id::new();
        let mut row = neha_record_sql::store::background::BackgroundProcessRow {
            computer_id: computer,
            session_id: "bg-1".to_owned(),
            bot_id: bot,
            chat_id: chat,
            thread_id: None,
            origin_message_id: Id::new(),
            acting_user_id: acting,
            owner_key: "owner".to_owned(),
            label: String::new(),
            command_summary: String::new(),
            cwd: String::new(),
            pty: false,
            notify_on_exit: true,
            watch_id: None,
            watch_idle_secs: None,
            watch_max_secs: None,
            consecutive_auto_wakes: 7,
            status: neha_record_sql::store::background::BackgroundProcessStatus::Running,
            exit_code: None,
            created_at: 0,
            updated_at: 0,
            exited_at: None,
            expires_at: None,
        };
        assert_eq!(
            watch_budget_refusal(&row, Some(5)),
            None,
            "the eighth automatic wake is still allowed"
        );
        row.consecutive_auto_wakes = 8;
        assert!(
            watch_budget_refusal(&row, Some(5))
                .as_deref()
                .is_some_and(|reason| reason.contains("automatic wakeups")),
            "a spent budget refuses another watch"
        );
        assert_eq!(
            watch_budget_refusal(&row, Some(0)),
            None,
            "an explicit disarm is always allowed"
        );
        assert_eq!(
            watch_budget_refusal(&row, None),
            None,
            "a read or write without a watch is always allowed"
        );
        row.consecutive_auto_wakes = 0;
        assert_eq!(
            watch_budget_refusal(&row, Some(5)),
            None,
            "a human Message's reset makes a new watch possible"
        );
    }

    /// One Run waiting to dispatch a started action on a granted SSH Computer.
    struct Pending {
        space: TestSpace,
        owner: Id,
        bot: Id,
        chat: Id,
        run: Id,
        home: Id,
        target: Id,
    }

    fn ssh_config(read_only: bool) -> SshComputerConfig {
        SshComputerConfig {
            host: "build.example.com".to_owned(),
            port: 22,
            username: "ada".to_owned(),
            host_key_fingerprint: "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
            auth_kind: SshAuthKind::PrivateKey,
            read_only,
        }
    }

    /// Opens a Space with one unfinished action for a granted SSH Computer and
    /// one Allow rule for it.
    async fn pending(
        tool: &str,
        arguments: Value,
        command_prefix: Option<&str>,
        path_prefix: Option<&str>,
    ) -> Pending {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let home = Id::new();
        let target = Id::new();
        let mut bot = bot_view();
        bot.owner = owner;
        bot.computer = home;
        let mut run = run_view(None);
        run.bot = bot.id;
        run.chat = bot.chat;
        run.acting = owner;
        run.computer = Some(home);
        run.status = RunStatus::Running;
        run.actions.push(ActionView {
            id: Id::new(),
            step: 1,
            tool: tool.to_owned(),
            arguments,
            server: None,
            computer: Some(target),
            skill: None,
            script: None,
            script_sha256: None,
            finished: false,
            status: ActionStatus::Unknown,
            output: String::new(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
        });
        {
            let mut state = space.state.write().expect("the Space state");
            state.computers.insert(
                home,
                neha_record::entities::recorded_computer(
                    home,
                    owner,
                    "local".to_owned(),
                    String::new(),
                    "Laptop".to_owned(),
                    ComputerSharing::Shared,
                    false,
                    None,
                    None,
                    None,
                )
                .expect("a Local Computer view"),
            );
            state.computers.insert(
                target,
                neha_record::entities::recorded_computer(
                    target,
                    owner,
                    "ssh".to_owned(),
                    "/srv/a".to_owned(),
                    "Build Box".to_owned(),
                    ComputerSharing::Shared,
                    false,
                    Some(ssh_config(false)),
                    None,
                    None,
                )
                .expect("an SSH Computer view"),
            );
            state.computer_order.push(home);
            state.computer_order.push(target);
            state
                .chats
                .insert(bot.chat, crate::commands::fixtures::private_chat(&bot));
            state.bots.insert(bot.id, bot.clone());
            state.runs.insert(run.id, run.clone());
            state.insert_computer_grant((target, bot.id));
            let mut rule = ask(tool, command_prefix, path_prefix);
            rule.effect = RuleEffect::Allow;
            rule.bot = bot.id;
            rule.user = owner;
            rule.computer = Some(target);
            state.rules.push(rule);
        }

        Pending {
            space,
            owner,
            bot: bot.id,
            chat: bot.chat,
            run: run.id,
            home,
            target,
        }
    }

    /// Builds the SSH runtime one dispatch would bind for the granted target.
    fn bound(panel: &Pending, workspace: &str, read_only: bool) -> RunRuntime {
        let target = SshTarget {
            computer: panel.target,
            config: ssh_config(read_only),
            workspace: workspace.to_owned(),
        };
        let pool = Arc::clone(&panel.space.plane.ssh);
        let generation = pool.generation(panel.target);
        RunRuntime::Ssh(SshRuntime::new(
            pool,
            target,
            generation,
            Duration::from_secs(10),
            neha_computer::picture::encode_image,
        ))
    }

    /// Builds the redacting runtime the dispatch check runs through.
    fn redacting<'a>(panel: &'a Pending, inner: RunRuntime) -> RedactingRuntime<'a> {
        let log = RunLog {
            plane: panel.space.deps().plane.as_ref(),
            deps: panel.space.deps(),
            bot: panel.bot,
            acting: panel.owner,
            run: panel.run,
            chat: panel.chat,
            cwd: None,
            access: AccessView::default(),
            cards: Arc::new(Mutex::new(HashMap::new())),
            attempted: Arc::new(AtomicBool::new(false)),
            parts: PromptParts {
                bot_name: "Scout".to_owned(),
                bot: panel.bot,
                chat: panel.chat,
                run: panel.run,
                acting: panel.owner,
                skills: String::new(),
                unavailable_mcps: Vec::new(),
                prerequisite_evidence: HashMap::new(),
                runtime: panel.space.plane.bot_runtime.clone(),
            },
            history_cursors: Vec::new(),
        };
        RedactingRuntime {
            inner: Arc::new(inner),
            secret: None,
            system_env: Vec::new(),
            computer: panel.home,
            state: &panel.space.plane.state,
            store: panel.space.plane.store.as_ref(),
            local_plugins: panel.space.plane.local_plugins.as_ref(),
            blobs: &panel.space.plane.blobs,
            bot: panel.bot,
            run: panel.run,
            instructions_only: false,
            acting: panel.owner,
            secrets: Some(&panel.space.plane.secrets),
            groups: panel.space.plane.locks.groups(),
            locks: panel.space.plane.locks.as_ref(),
            deps: Some(panel.space.deps()),
            log: Some(log),
            mcp: super::McpCatalog::default(),
            screens: &panel.space.plane.screens,
            standing_aside: Mutex::new(None),
            granted: Mutex::new(HashMap::new()),
            last: Mutex::new(None),
            mcp_picture: Mutex::new(None),
            plane: Some(&panel.space.plane),
        }
    }

    #[tokio::test]
    async fn a_direct_ssh_allow_holds_only_for_the_bound_snapshot() {
        let panel = pending(
            "write_file",
            json!({"path": "x", "content": "done"}),
            None,
            Some("/srv/a"),
        )
        .await;
        let runtime = redacting(&panel, bound(&panel, "/srv/a", false));

        assert!(
            runtime
                .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/a", false))
                .await
                .is_ok(),
            "the rule still allows the write in the directory it names"
        );
        assert_eq!(
            runtime
                .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/b", false))
                .await
                .expect_err("a write outside the rule's directory needs a card"),
            DIRECT_SSH_DECISION_CHANGED,
            "the bound snapshot no longer reaches the directory the rule covers"
        );
    }

    #[tokio::test]
    async fn a_transfer_write_carries_the_destination_working_directory_or_refuses_old_daemons() {
        use neha_computer::channel::HostFrame;

        let panel = pending(
            "transfer_file",
            json!({"from_path": "x", "to_path": "copied.txt"}),
            None,
            None,
        )
        .await;

        // The current daemon receives the Run's pinned working folder on the
        // destination write, so a relative transfer lands in that folder.
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
        let link =
            panel
                .space
                .plane
                .links
                .connect(panel.home, frames, AccessCapabilities::SUPPORTED);
        let destination = RunRuntime::Remote(
            RemoteRuntime::new(
                Arc::clone(&link),
                panel.bot,
                panel.space.plane.links.ids(),
                Duration::from_secs(5),
            )
            .with_working_dir("/configured")
            .with_working_dir_fallback(true),
        );
        let runtime = redacting(&panel, destination);
        let write =
            runtime.write_transfer(panel.home, &runtime.inner, "copied.txt", b"hello".to_vec());
        tokio::pin!(write);
        let frame = tokio::select! {
            frame = outgoing.recv() => frame.expect("the destination receives the write frame"),
            result = &mut write => panic!("the write finished before framing: {result:?}"),
        };
        let HostFrame::Write {
            id,
            working_dir,
            working_dir_fallback,
            ..
        } = frame
        else {
            panic!("expected a write frame, got {frame:?}");
        };
        assert_eq!(working_dir.as_deref(), Some("/configured"));
        assert!(working_dir_fallback);
        link.deliver(id, Answer::Bytes(Vec::new()));
        write.await.unwrap();

        // A v20 daemon ignores the working-directory fields; a relative
        // transfer to it is refused before any Write frame is sent.
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(crate::computer_link::FRAME_QUEUE);
        let link = panel.space.plane.links.connect_with_version(
            panel.home,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            neha_computer::channel::WRITE_WORKING_DIR_VERSION - 1,
            None,
        );
        let destination = RunRuntime::Remote(
            RemoteRuntime::new(
                Arc::clone(&link),
                panel.bot,
                panel.space.plane.links.ids(),
                Duration::from_millis(200),
            )
            .with_working_dir("/configured")
            .with_working_dir_fallback(true),
        );
        let runtime = redacting(&panel, destination);
        let refused = runtime
            .write_transfer(panel.home, &runtime.inner, "copied.txt", b"hello".to_vec())
            .await;
        let Err(neha_computer::ByteError::Failed(message)) = refused else {
            panic!(
                "a v20 daemon must refuse a relative transfer into the working folder: {refused:?}"
            );
        };
        assert!(message.contains("channel version 20"), "{message}");
        assert!(message.contains("21"), "{message}");
        assert!(
            outgoing.try_recv().is_err(),
            "no Write frame reaches a daemon that cannot honor the folder"
        );
    }

    #[tokio::test]
    async fn a_read_only_ssh_snapshot_refuses_a_direct_shell() {
        let panel = pending("shell", json!({"command": "make"}), Some(""), None).await;
        let runtime = redacting(&panel, bound(&panel, "/srv/a", false));

        assert!(
            runtime
                .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/a", false))
                .await
                .is_ok(),
            "the rule allows the command on the writable snapshot"
        );
        assert_eq!(
            runtime
                .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/a", true))
                .await
                .expect_err("a read-only snapshot refuses the command"),
            DIRECT_SSH_DECISION_CHANGED,
            "the read-only setting is part of the snapshot the decision is judged against"
        );
    }

    /// Returns one Space with an owner, a Local Computer, a Bot, a Chat, and a
    /// started Run.
    async fn protocol_space() -> (TestSpace, Id, Id, Id, Id, Id) {
        let space = TestSpace::open().await;
        // A live pump would consume the started Run; this test drives the
        // runtime by hand.
        space.plane.runs.stop();
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let command = Id::new();
        space
            .record(
                command,
                "vault-protocol-space",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": command,
                            "message": Id::new(),
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": Id::new(),
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        (space, owner, computer, bot, chat, run)
    }

    /// Saves one schema-shaped SSH entry whose private key arrives as a file.
    async fn save_file_credential(space: &TestSpace, owner: Id) -> Id {
        let entry = Id::new();
        let sealed = Id::new();
        let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nbody\n-----END OPENSSH PRIVATE KEY-----";
        let plaintext = encode_secret_values(
            Some(&VaultSchema::ssh()),
            &BTreeMap::from([("private_key".to_owned(), key.to_owned())]),
        )
        .unwrap();
        let saved = VaultSaved {
            entry,
            owner,
            kind: VaultKind::Secret,
            name: "prod-bastion".to_owned(),
            label: "Bastion".to_owned(),
            hint: "Reach the bastion.".to_owned(),
            bots: VaultBots::All,
            request: None,
            replaced: None,
            sealed: Some(sealed),
            template: Some(VaultTemplate::Ssh),
            schema: None,
            values: None,
            ephemeral_run: None,
        };
        save_entry(space, owner, entry, sealed, &plaintext, saved, 2).await;
        entry
    }

    /// Saves one single-line entry so a shell action's environment carries it.
    async fn save_environment_credential(
        space: &TestSpace,
        owner: Id,
        name: &str,
        value: &str,
    ) -> Id {
        let entry = Id::new();
        let sealed = Id::new();
        let saved = VaultSaved {
            entry,
            owner,
            kind: VaultKind::Secret,
            name: name.to_owned(),
            label: name.to_owned(),
            hint: "Use it for the site.".to_owned(),
            bots: VaultBots::All,
            request: None,
            replaced: None,
            sealed: Some(sealed),
            template: None,
            schema: None,
            values: None,
            ephemeral_run: None,
        };
        save_entry(space, owner, entry, sealed, value, saved, 1).await;
        entry
    }

    /// Records one saved entry and its sealed bytes.
    async fn save_entry(
        space: &TestSpace,
        owner: Id,
        entry: Id,
        sealed: Id,
        plaintext: &str,
        saved: VaultSaved,
        version: u16,
    ) {
        let ciphertext = space
            .plane
            .secrets
            .seal_vault_value(entry, owner, sealed, plaintext)
            .unwrap();
        space
            .record_with_vault(
                Id::new(),
                "vault-protocol-saved",
                vec![
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(owner),
                        serde_json::to_value(saved).unwrap(),
                    )
                    .at_version(version)
                    .acting(owner),
                ],
                json!({}),
                vec![neha_record_sql::store::VaultValueWrite::Upsert {
                    entry,
                    owner,
                    sealed,
                    ciphertext,
                }],
            )
            .await;
    }

    /// Builds the run's runtime over a bound Computer runtime.
    fn runtime<'a>(
        space: &'a TestSpace,
        (owner, computer, bot, chat, run): (Id, Id, Id, Id, Id),
        inner: Arc<RunRuntime>,
        groups: &'a GroupLocks,
    ) -> RedactingRuntime<'a> {
        let log = RunLog {
            plane: space.deps().plane.as_ref(),
            deps: space.deps(),
            bot,
            acting: owner,
            run,
            chat,
            cwd: None,
            access: AccessView::default(),
            cards: Arc::new(Mutex::new(HashMap::new())),
            attempted: Arc::new(AtomicBool::new(false)),
            parts: PromptParts {
                bot_name: "Scout".to_owned(),
                bot,
                chat,
                run,
                acting: owner,
                skills: String::new(),
                unavailable_mcps: Vec::new(),
                prerequisite_evidence: HashMap::new(),
                runtime: space.plane.bot_runtime.clone(),
            },
            history_cursors: Vec::new(),
        };
        RedactingRuntime {
            inner,
            secret: None,
            system_env: Vec::new(),
            computer,
            state: &space.plane.state,
            store: space.plane.store.as_ref(),
            local_plugins: Some(space.local_plugins()),
            blobs: &space.plane.blobs,
            bot,
            run,
            instructions_only: false,
            acting: owner,
            secrets: Some(&space.plane.secrets),
            groups,
            locks: space.plane.locks.as_ref(),
            deps: None,
            log: Some(log),
            mcp: McpCatalog::default(),
            screens: &space.plane.screens,
            standing_aside: Mutex::new(None),
            granted: Mutex::new(HashMap::new()),
            last: Mutex::new(None),
            mcp_picture: Mutex::new(None),
            plane: None,
        }
    }

    /// Builds a remote runtime over a fresh channel at `version`, and returns
    /// the frames the runtime sends and the link that answers them.
    fn remote_runtime(
        computer: Id,
        bot: Id,
        version: u32,
    ) -> (
        Arc<RunRuntime>,
        tokio::sync::mpsc::Receiver<neha_computer::channel::HostFrame>,
        Arc<ComputerLink>,
    ) {
        let (frames, outgoing) = tokio::sync::mpsc::channel(8);
        let link = crate::computer_link::ComputerLinks::new().connect_with_version(
            computer,
            frames,
            AccessCapabilities::UNSUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            version,
            None,
        );
        let runtime = RemoteRuntime::new(
            Arc::clone(&link),
            bot,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Duration::from_secs(5),
        );
        (Arc::new(RunRuntime::Remote(runtime)), outgoing, link)
    }

    fn answer(text: &str) -> Answer {
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(text)),
            picture: None,
        }
    }

    fn failed_answer(reason: &str) -> Answer {
        Answer::ActionResult {
            result: neha_computer::ActionResult::failed(reason),
            picture: None,
        }
    }

    /// Returns the data of every `neha.vault.used` in the record.
    async fn vault_uses(space: &TestSpace) -> Vec<serde_json::Value> {
        let page = space.plane.store.events_from(Seq::ZERO, 100).await.unwrap();
        page.events
            .iter()
            .filter(|event| event.kind == EventKind::VaultUsed)
            .map(|event| event.data.clone())
            .collect()
    }

    /// A Computer that reaches the action at version 12, after the run's Vault
    /// read saw no live link, cannot receive the file credential: the action
    /// fails visibly before its use is recorded, and the ordinary shell path
    /// still works.
    #[tokio::test]
    async fn a_computer_that_reaches_the_action_at_version_twelve_refuses_the_file_credential() {
        use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let entry = save_file_credential(&space, owner).await;
        // The wake/reconnect window the old pre-bind check missed: no live
        // link when the run reads the Vault, but the bound runtime speaks 12.
        assert_eq!(space.plane.links.channel_version(computer), None);
        let (inner, mut outgoing, link) = remote_runtime(
            computer,
            bot,
            neha_computer::channel::SECRET_FILES_VERSION - 1,
        );
        let groups = GroupLocks::default();
        let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);

        let refused = runtime
            .execute(Action::Shell {
                command: "printf '%s' \"$PROD_BASTION_PRIVATE_KEY_FILE\"".to_owned(),
            })
            .await;
        assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
        let error = refused.error.unwrap_or_default();
        assert!(
            error.contains("cannot receive the Vault file credential"),
            "the refusal is visible to the run: {error}"
        );
        assert!(
            error.contains(&format!(
                "channel version {}",
                neha_computer::channel::SECRET_FILES_VERSION - 1
            )),
            "the refusal names the version the runtime will send over: {error}"
        );
        assert!(
            outgoing.try_recv().is_err(),
            "a refused action sends no frame"
        );
        assert!(
            vault_uses(&space).await.is_empty(),
            "a refused action records no Vault use"
        );

        // The User removes the entry: the same version 12 runtime runs an
        // ordinary shell action, so the refusal gates only the credential it
        // cannot deliver.
        space
            .record(
                Id::new(),
                "vault-protocol-removed",
                vec![
                    EventDraft::new(
                        EventKind::VaultRemoved,
                        Author::User(owner),
                        json!({"entry": entry}),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let (ran, ()) = tokio::join!(
            runtime.execute(Action::Shell {
                command: "printf '%s' 'plain output'".to_owned(),
            }),
            async {
                let neha_computer::channel::HostFrame::Action { id, .. } =
                    outgoing.recv().await.unwrap()
                else {
                    panic!("expected an action frame");
                };
                link.deliver(id, answer("plain output"));
            }
        );
        assert_eq!(ran.status, ActionStatus::Succeeded, "{ran:?}");
        assert!(ran.output.text.contains("plain output"));
    }

    /// The Vault reaches the actions that can read it, and no other: a File or
    /// screen action carries no Vault value and records no use.
    #[tokio::test]
    async fn vault_delivery_follows_the_action_not_the_selection() {
        use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let _file = save_file_credential(&space, owner).await;
        let _env = save_environment_credential(&space, owner, "legacy-key", "sk-live-value").await;
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let groups = GroupLocks::default();
        let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);

        // A File read receives no Vault value and records no use.
        let (read, ()) = tokio::join!(
            runtime.execute(Action::ReadFile {
                path: "notes.txt".to_owned(),
            }),
            async {
                let neha_computer::channel::HostFrame::Action {
                    id,
                    env,
                    secret_files,
                    ..
                } = outgoing.recv().await.unwrap()
                else {
                    panic!("expected an action frame");
                };
                assert!(env.is_empty(), "a File read carries no Vault environment");
                assert!(
                    secret_files.is_empty(),
                    "a File read carries no file credential"
                );
                link.deliver(id, answer("notes"));
            }
        );
        assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
        assert!(
            vault_uses(&space).await.is_empty(),
            "a File read records no Vault use"
        );

        // A screen action receives none either.
        let (shot, ()) = tokio::join!(
            runtime.execute(Action::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            }),
            async {
                let neha_computer::channel::HostFrame::Action {
                    id,
                    env,
                    secret_files,
                    ..
                } = outgoing.recv().await.unwrap()
                else {
                    panic!("expected an action frame");
                };
                assert!(
                    env.is_empty(),
                    "a screen action carries no Vault environment"
                );
                assert!(
                    secret_files.is_empty(),
                    "a screen action carries no file credential"
                );
                link.deliver(id, failed_answer("this Computer has no screen"));
            }
        );
        assert_eq!(shot.status, ActionStatus::Failed);
        assert!(
            vault_uses(&space).await.is_empty(),
            "a screen action records no Vault use"
        );

        // A shell receives both and records every delivered entry.
        let (shell, ()) = tokio::join!(
            runtime.execute(Action::Shell {
                command: "true".to_owned(),
            }),
            async {
                let neha_computer::channel::HostFrame::Action {
                    id,
                    env,
                    secret_files,
                    ..
                } = outgoing.recv().await.unwrap()
                else {
                    panic!("expected an action frame");
                };
                assert!(
                    env.contains(&("LEGACY_KEY".to_owned(), "sk-live-value".to_owned())),
                    "a shell receives the Vault environment: {env:?}"
                );
                assert_eq!(
                    secret_files
                        .iter()
                        .map(|(name, _)| name.as_str())
                        .collect::<Vec<_>>(),
                    ["PROD_BASTION_PRIVATE_KEY_FILE"],
                    "a shell receives the file credential"
                );
                link.deliver(id, answer("done"));
            }
        );
        assert_eq!(shell.status, ActionStatus::Succeeded, "{shell:?}");
        assert_eq!(
            vault_uses(&space).await.len(),
            2,
            "a shell records both delivered entries"
        );

        // A skill script is a Shell-class action: it receives and audits too.
        let (script, ()) = tokio::join!(
            runtime.execute(Action::RunScript {
                name: "deploy.sh".to_owned(),
                content: "#!/bin/sh\n".to_owned(),
                arguments: Vec::new(),
            }),
            async {
                let neha_computer::channel::HostFrame::Action {
                    id,
                    env,
                    secret_files,
                    ..
                } = outgoing.recv().await.unwrap()
                else {
                    panic!("expected an action frame");
                };
                assert!(
                    env.contains(&("LEGACY_KEY".to_owned(), "sk-live-value".to_owned())),
                    "a skill script receives the Vault environment: {env:?}"
                );
                assert_eq!(secret_files.len(), 1, "a skill script receives the file");
                link.deliver(id, answer("deployed"));
            }
        );
        assert_eq!(script.status, ActionStatus::Succeeded, "{script:?}");
        assert_eq!(
            vault_uses(&space).await.len(),
            4,
            "a skill script records its delivered entries"
        );
    }

    /// A lazy remote runtime binds on the first action that delivers Vault
    /// credentials: an offline Computer or a version 12 channel fails before
    /// any `neha.vault.used` records a use that never reached the Computer.
    #[tokio::test]
    async fn a_lazy_computer_refuses_offline_or_v12_delivery_before_auditing_use() {
        use super::RemoteConnector;
        use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let _entry = save_file_credential(&space, owner).await;
        let groups = GroupLocks::default();

        // First: an offline lazy Local Computer fails before auditing use.
        let offline_connector = Arc::new(RemoteConnector::new(
            computer,
            owner,
            owner,
            run,
            false,
            "test-offline",
            Arc::clone(&space.plane.links),
            None,
            None,
            space.plane.runs.drain_changes(),
            space.plane.state.clone(),
            space.plane.runs.stop_changes(),
            None,
        ));
        let offline_inner = Arc::new(RunRuntime::Remote(RemoteRuntime::lazy(
            offline_connector,
            bot,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Duration::from_secs(5),
        )));
        let offline_runtime = runtime(
            &space,
            (owner, computer, bot, chat, run),
            offline_inner,
            &groups,
        );
        let offline = offline_runtime
            .execute(Action::Shell {
                command: "printf '%s' \"$PROD_BASTION_PRIVATE_KEY_FILE\"".to_owned(),
            })
            .await;
        assert_eq!(offline.status, ActionStatus::Failed, "{offline:?}");
        assert!(
            vault_uses(&space).await.is_empty(),
            "an offline lazy Computer records no Vault use"
        );

        // Second: a lazy runtime that binds to a version 12 link refuses the
        // file credential before auditing use and sends no frame.
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
        let _link = space.plane.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::UNSUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            neha_computer::channel::SECRET_FILES_VERSION - 1,
            None,
        );
        let v12_connector = Arc::new(RemoteConnector::new(
            computer,
            owner,
            owner,
            run,
            false,
            "test-v12",
            Arc::clone(&space.plane.links),
            None,
            None,
            space.plane.runs.drain_changes(),
            space.plane.state.clone(),
            space.plane.runs.stop_changes(),
            None,
        ));
        let v12_remote = RemoteRuntime::lazy(
            v12_connector,
            bot,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Duration::from_secs(5),
        );
        assert_eq!(
            v12_remote.channel_version(),
            None,
            "lazy runtime starts unbound"
        );
        let v12_runtime = runtime(
            &space,
            (owner, computer, bot, chat, run),
            Arc::new(RunRuntime::Remote(v12_remote)),
            &groups,
        );
        let refused = v12_runtime
            .execute(Action::Shell {
                command: "printf '%s' \"$PROD_BASTION_PRIVATE_KEY_FILE\"".to_owned(),
            })
            .await;
        assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
        let error = refused.error.unwrap_or_default();
        assert!(
            error.contains("cannot receive the Vault file credential"),
            "the refusal is visible to the run: {error}"
        );
        assert!(
            outgoing.try_recv().is_err(),
            "a refused lazy v12 action sends no frame"
        );
        assert!(
            vault_uses(&space).await.is_empty(),
            "a refused lazy v12 action records no Vault use"
        );
    }
    /// A start the Space cannot record is stopped again, never handed to the
    /// Model as a success: an unrecorded background process would be an orphan
    /// no read, stop, cascade, or wake could reach.
    #[tokio::test]
    async fn an_unrecordable_background_start_is_stopped_and_fails() {
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let (frames, mut outgoing) = tokio::sync::mpsc::channel(8);
        let link = space.plane.links.connect_with_version(
            computer,
            frames,
            crate::computer_link::AccessCapabilities::UNSUPPORTED,
            None,
            None,
            crate::computer_link::ScreenDeclaration::default(),
            neha_computer::channel::PROCESS_BACKGROUND_VERSION,
            None,
        );
        let inner = Arc::new(RunRuntime::Remote(RemoteRuntime::new(
            link,
            bot,
            Arc::new(std::sync::atomic::AtomicU64::new(0)),
            Duration::from_secs(5),
        )));
        let groups = GroupLocks::default();
        let mut runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        runtime.plane = Some(&space.plane);
        let start = super::BackgroundStart {
            owner_key: "owner-a".to_owned(),
            chat,
            thread: None,
            origin_message: Id::new(),
            acting: owner,
            hosted: false,
        };
        let call = neha_computer::ProcessCall::Start {
            command: "sleep 5".to_owned(),
            cwd: None,
            pty: false,
            wait_ms: 0,
            background: true,
            label: None,
            notify_on_exit: true,
            watch_idle_secs: None,
            watch_max_secs: None,
        };
        let reply = neha_computer::ProcessReply {
            watch_id: None,
            session: "bg-1".to_owned(),
            stdout: neha_computer::local::ProcessChunk::default(),
            stderr: neha_computer::local::ProcessChunk::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: false,
            screen: None,
            written: 0,
            note: None,
        };
        neha_record_sql::store::refuse_next_background_insert_for_test();
        let failed = runtime
            .record_background_start(
                computer,
                &start,
                &call,
                &reply,
                "sleep 5",
                &runtime.scrubbed(&[]),
                None,
                true,
            )
            .await;
        assert!(
            failed.is_err(),
            "a start whose row cannot be written is an error"
        );
        runtime
            .stop_unrecorded_background(computer, &start, &reply)
            .await;
        let frame = tokio::time::timeout(Duration::from_secs(2), outgoing.recv())
            .await
            .expect("the Computer hears the rollback")
            .expect("the link stays open");
        match frame {
            neha_computer::HostFrame::ProcessStopScope {
                bot: stopped_bot,
                owner_key,
                session,
            } => {
                assert_eq!(stopped_bot, bot.to_string());
                assert_eq!(owner_key, Some("owner-a".to_owned()));
                assert_eq!(session, Some("bg-1".to_owned()));
            }
            other => panic!("expected a session-scoped stop, got {other:?}"),
        }
        assert!(
            space
                .plane
                .store
                .background_process(computer, "bg-1".to_owned())
                .await
                .unwrap()
                .is_none(),
            "no durable row survives the failed start"
        );
    }

    /// A short Vault value containing a JSON quote must be scrubbed on the
    /// rendered screen before serialization: scrubbing the serialized JSON
    /// would search for the raw quote while the answer carries `\"`.
    #[tokio::test]
    async fn a_short_screen_secret_with_a_quote_is_scrubbed_before_serialization() {
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let groups = GroupLocks::default();
        let (inner, _outgoing, _link) =
            remote_runtime(computer, bot, neha_computer::PROCESS_BACKGROUND_VERSION);
        let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let secret = "a\"b";
        let launch = Arc::new(super::LaunchSecrets {
            token: None,
            values: vec![secret.into()],
        });
        let scrubber = process_scrubber(None, &launch, &[]);
        let reply = neha_computer::ProcessReply {
            watch_id: None,
            session: "bg-1".to_owned(),
            stdout: Default::default(),
            stderr: Default::default(),
            exited: false,
            exit_code: None,
            signal: None,
            pty: true,
            screen: Some(neha_computer::ProcessScreen {
                columns: 80,
                rows: 24,
                cursor_row: 1,
                cursor_col: 0,
                content: format!("value {secret} done"),
                hash: 1,
            }),
            written: 0,
            note: None,
        };
        let call = neha_computer::ProcessCall::Read {
            session: "bg-1".to_owned(),
            stdout_cursor: 0,
            stderr_cursor: 0,
            wait_ms: 0,
            wait_for_exit: false,
            view: neha_computer::ProcessReadView::Screen,
            watch_idle_secs: None,
        };
        let result = neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(
            serde_json::to_string(&reply).unwrap(),
        ));
        let answer = runtime
            .window_process_result(
                computer,
                &call,
                result,
                &scrubber,
                Some(launch),
                None,
                Some("owner-a"),
            )
            .await;
        let parsed: Value = serde_json::from_str(&answer.output.text).unwrap();
        let content = parsed["screen"]["content"].as_str().unwrap();
        assert!(
            content.contains("[redacted]"),
            "the short secret is replaced: {content:?}"
        );
        assert!(
            !content.contains(secret) && !answer.output.text.contains("a\\\"b"),
            "neither the value nor its JSON-escaped form survives: {:?}",
            answer.output.text
        );
    }

    /// Saves a Vault entry the Bot's current selection never carries, but the
    /// Computer was exposed to before, so the history scrubber must include it.
    async fn save_mcp_history_credential(
        space: &TestSpace,
        owner: Id,
        bot: Id,
        computer: Id,
        name: &str,
        value: Option<&str>,
    ) -> Id {
        let entry = Id::new();
        let sealed = Id::new();
        let saved = VaultSaved {
            entry,
            owner,
            kind: VaultKind::Secret,
            name: name.to_owned(),
            label: name.to_owned(),
            hint: "Previously exposed.".to_owned(),
            bots: VaultBots::Chosen(Vec::new()),
            request: None,
            replaced: None,
            sealed: Some(sealed),
            template: None,
            schema: None,
            values: None,
            ephemeral_run: None,
        };
        let mut writes = Vec::new();
        if let Some(value) = value {
            let ciphertext = space
                .plane
                .secrets
                .seal_vault_value(entry, owner, sealed, value)
                .unwrap();
            writes.push(neha_record_sql::store::VaultValueWrite::Upsert {
                entry,
                owner,
                sealed,
                ciphertext,
            });
        }
        space
            .record_with_vault(
                Id::new(),
                "vault-history",
                vec![
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(owner),
                        serde_json::to_value(saved).unwrap(),
                    )
                    .at_version(1)
                    .acting(owner),
                    EventDraft::new(
                        EventKind::VaultUsed,
                        Author::Bot(bot),
                        json!({"entry": entry, "bot": bot, "computer": computer}),
                    )
                    .acting(owner),
                ],
                json!({}),
                writes,
            )
            .await;
        entry
    }

    fn mcp_test_tool(computer: Id, tool: &str) -> neha_bot::run::ExposedMcpTool {
        neha_bot::run::ExposedMcpTool {
            model_name: String::new(),
            server: neha::computer::computer_mcp_server_id(computer, "fake"),
            server_name: "computer:fake".to_owned(),
            tool: tool.to_owned(),
            description: "Test tool.".to_owned(),
            input_schema: json!({"type": "object"}),
            ui_resource: None,
            read_only_hint: Some(true),
            destructive_hint: false,
            computer: Some(neha_bot::run::ComputerMcpSource {
                computer,
                server: "fake".to_owned(),
            }),
        }
    }

    #[tokio::test]
    async fn computer_mcp_answers_and_errors_scrub_current_and_historical_vault_values() {
        use crate::computer_link::{AccessCapabilities, Answer, McpResultBlock, ScreenDeclaration};
        use neha_computer::channel::COMPUTER_MCP_VERSION;

        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        space.plane.state.write().unwrap().attended_runs.insert(run);
        save_environment_credential(&space, owner, "current", "current-secret-111").await;
        save_mcp_history_credential(
            &space,
            owner,
            bot,
            computer,
            "history",
            Some("history-secret-222"),
        )
        .await;
        let (frames, mut incoming) = tokio::sync::mpsc::channel(8);
        let link = space.plane.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::UNSUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            COMPUTER_MCP_VERSION,
            None,
        );
        let responder = {
            let link = Arc::clone(&link);
            tokio::spawn(async move {
                while let Some(frame) = incoming.recv().await {
                    let neha_computer::channel::HostFrame::McpCall { id, tool, .. } = frame else {
                        continue;
                    };
                    let answer = if tool == "fail" {
                        Answer::Failed(
                            "server error: current-secret-111 history-secret-222".to_owned(),
                        )
                    } else {
                        Answer::McpResult {
                            content: vec![McpResultBlock::Text(
                                "ok current-secret-111 history-secret-222".to_owned(),
                            )],
                            is_error: false,
                        }
                    };
                    link.deliver(id, answer);
                }
            })
        };
        let groups = GroupLocks::default();
        let (inner, _outgoing, _remote) = remote_runtime(computer, bot, COMPUTER_MCP_VERSION);
        let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let failed = runtime
            .computer_mcp_call(Id::new(), &mcp_test_tool(computer, "fail"), &json!({}))
            .await;
        assert_eq!(failed.status, neha_computer::ActionStatus::Failed);
        assert!(
            !failed.output.text.contains("current-secret-111")
                && !failed.output.text.contains("history-secret-222"),
            "the MCP error is scrubbed: {:?}",
            failed.output.text
        );
        assert!(
            failed.output.text.contains("[redacted]"),
            "{:?}",
            failed.output.text
        );
        let ok = runtime
            .computer_mcp_call(Id::new(), &mcp_test_tool(computer, "ok"), &json!({}))
            .await;
        assert_eq!(ok.status, neha_computer::ActionStatus::Succeeded);
        assert!(
            !ok.output.text.contains("current-secret-111")
                && !ok.output.text.contains("history-secret-222"),
            "the MCP answer is scrubbed: {:?}",
            ok.output.text
        );
        assert!(
            ok.output.text.contains("[redacted]"),
            "{:?}",
            ok.output.text
        );
        // The dispatch path rechecks attendance too: an owner who left after
        // approval cannot have a Computer MCP call run unattended.
        space
            .plane
            .state
            .write()
            .unwrap()
            .attended_runs
            .remove(&run);
        let unattended = runtime
            .computer_mcp_call(Id::new(), &mcp_test_tool(computer, "ok"), &json!({}))
            .await;
        assert_eq!(unattended.status, neha_computer::ActionStatus::Failed);
        assert!(
            unattended.output.text.contains("watching"),
            "the dispatch refusal names attendance: {:?}",
            unattended.output.text
        );
        responder.abort();
    }

    #[tokio::test]
    async fn computer_mcp_withholds_text_when_vault_history_is_unreadable() {
        use crate::computer_link::{AccessCapabilities, ScreenDeclaration};
        use neha_computer::channel::COMPUTER_MCP_VERSION;

        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        space.plane.state.write().unwrap().attended_runs.insert(run);
        // A Vault history entry this Computer used before has no readable
        // value, so the Space cannot name every secret the machine may hold.
        save_mcp_history_credential(&space, owner, bot, computer, "unreadable", None).await;
        let (frames, mut incoming) = tokio::sync::mpsc::channel(8);
        let _link = space.plane.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::UNSUPPORTED,
            None,
            None,
            ScreenDeclaration::default(),
            COMPUTER_MCP_VERSION,
            None,
        );
        let groups = GroupLocks::default();
        let (inner, _outgoing, _remote) = remote_runtime(computer, bot, COMPUTER_MCP_VERSION);
        let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let result = runtime
            .computer_mcp_call(Id::new(), &mcp_test_tool(computer, "ok"), &json!({}))
            .await;
        assert_eq!(result.status, neha_computer::ActionStatus::Failed);
        assert!(
            !result.output.text.contains("secret"),
            "the answer is withheld, not sent: {:?}",
            result.output.text
        );
        assert!(
            incoming.try_recv().is_err(),
            "an answer that cannot be scrubbed is never requested from the Computer"
        );
    }

    #[test]
    fn computer_mcp_results_and_failures_are_bounded_like_success_text() {
        use neha_computer::channel::{McpContentBlock, McpToolResult};

        let scrubber = neha_bot::run::redaction::Scrubbed::new(
            Some("run-token-123"),
            &["vault-secret-456".to_owned()],
        );
        let limit = neha_computer::local::mcp::MAX_RESULT_TEXT_BYTES;
        let huge = format!(
            "vault-secret-456 run-token-123 {}",
            "x".repeat(limit + 1024)
        );
        let failure = super::computer_mcp_failure(&huge, &scrubber);
        assert_eq!(failure.status, neha_computer::ActionStatus::Failed);
        assert!(failure.output.text.len() <= limit);
        assert!(failure.output.text.contains("[redacted]"));
        assert!(failure.output.text.contains("[truncated]"));
        assert!(!failure.output.text.contains("vault-secret-456"));

        let outcome = |is_error| McpToolResult {
            content: vec![McpContentBlock::Text { text: huge.clone() }],
            is_error,
        };
        let (success, picture) = super::computer_mcp_action_result(outcome(false), &scrubber);
        assert_eq!(success.status, neha_computer::ActionStatus::Succeeded);
        assert!(success.output.text.len() <= limit);
        assert!(success.output.text.contains("[truncated]"));
        assert!(picture.is_none());
        let (error, _) = super::computer_mcp_action_result(outcome(true), &scrubber);
        assert_eq!(error.status, neha_computer::ActionStatus::Failed);
        assert!(error.output.text.len() <= limit);
        assert!(error.output.text.contains("[truncated]"));
        assert!(!error.output.text.contains("vault-secret-456"));
    }

    #[test]
    fn computer_mcp_text_crossing_the_result_limit_is_scrubbed_before_bounding() {
        use neha_computer::channel::{McpContentBlock, McpToolResult};

        let limit = neha_computer::local::mcp::MAX_RESULT_TEXT_BYTES;
        let secret = "vault-secret-456";
        let text = format!(
            "{}vault-secret-456{}",
            "a".repeat(limit - 8),
            "z".repeat(100)
        );
        let scrubber =
            neha_bot::run::redaction::Scrubbed::new(Some("run-token-123"), &[secret.to_owned()]);
        let (result, _) = super::computer_mcp_action_result(
            McpToolResult {
                content: vec![McpContentBlock::Text { text }],
                is_error: false,
            },
            &scrubber,
        );
        assert_eq!(result.status, neha_computer::ActionStatus::Succeeded);
        assert!(result.output.text.len() <= limit);
        assert!(!result.output.text.contains(secret));
        assert!(
            !result.output.text.contains("vault-"),
            "no partial secret prefix survives the Space bound"
        );
        assert!(
            result.output.text.contains("[truncated]"),
            "the Space bounds only after scrubbing"
        );
    }

    /// Builds one recorded action view for screen-history tests.
    fn screen_action_view(
        tool: &str,
        arguments: Value,
        status: neha::record::ActionStatus,
        output: &str,
        image: Option<&str>,
    ) -> ActionView {
        ActionView {
            id: Id::new(),
            step: 1,
            tool: tool.to_owned(),
            arguments,
            server: None,
            computer: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status,
            output: output.to_owned(),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: image.map(str::to_owned),
        }
    }

    /// Answers one screenshot frame with a real JPEG picture.
    fn picture_answer(picture: &neha_computer::Picture, text: &str) -> Answer {
        Answer::ActionResult {
            result: neha_computer::ActionResult::succeeded(neha_computer::ToolOutput::full(text)),
            picture: Some(crate::computer_link::PictureBytes {
                media_type: picture.media_type.to_owned(),
                bytes: picture.bytes.clone(),
                width: picture.width,
                height: picture.height,
                display_width: picture.display_width,
                display_height: picture.display_height,
            }),
        }
    }

    #[test]
    fn screen_picture_history_ignores_files_and_resets_on_a_new_picture() {
        use super::{UNCHANGED_SCREEN_TEXT, last_screen_digest_in, unchanged_screen_act_streak_in};

        let home = Id::new();
        let mut run = run_view(None);
        run.computer = Some(home);
        let digest_a = neha::blob::digest(b"picture-a");
        let digest_b = neha::blob::digest(b"picture-b");
        run.actions.push(screen_action_view(
            "read_file",
            json!({"path": "diagram.jpg"}),
            neha::record::ActionStatus::Succeeded,
            "image",
            Some(&digest_a),
        ));
        assert_eq!(
            last_screen_digest_in(&run, home, home),
            None,
            "an image file is not a screen picture"
        );
        run.actions.push(screen_action_view(
            "screenshot",
            json!({}),
            neha::record::ActionStatus::Succeeded,
            "screenshot 2x2",
            Some(&digest_a),
        ));
        assert_eq!(
            last_screen_digest_in(&run, home, home).as_deref(),
            Some(digest_a.as_str())
        );
        let unchanged = format!("1 action completed\nscreenshot: {UNCHANGED_SCREEN_TEXT}");
        run.actions.push(screen_action_view(
            "screen_act",
            json!({"actions": [], "observe": true}),
            neha::record::ActionStatus::Succeeded,
            &unchanged,
            None,
        ));
        assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 1);
        // Other actions neither add nor reset the blind screen_act count:
        // a text-only deduplicated screenshot is still the same picture, and a
        // semantic snapshot or shell action does not change the screen state
        // recorded here.
        run.actions.push(screen_action_view(
            "screenshot",
            json!({}),
            neha::record::ActionStatus::Succeeded,
            UNCHANGED_SCREEN_TEXT,
            None,
        ));
        run.actions.push(screen_action_view(
            "browser_snapshot",
            json!({}),
            neha::record::ActionStatus::Succeeded,
            "URL: https://example.com\nTitle: Example",
            None,
        ));
        run.actions.push(screen_action_view(
            "shell",
            json!({"command": "true"}),
            neha::record::ActionStatus::Succeeded,
            "",
            None,
        ));
        assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 1);
        run.actions.push(screen_action_view(
            "screen_act",
            json!({"actions": [], "observe": true}),
            neha::record::ActionStatus::Succeeded,
            &unchanged,
            None,
        ));
        assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 2);
        // A batch that did not ask for a trailing look does not count.
        run.actions.push(screen_action_view(
            "screen_act",
            json!({"actions": [], "observe": false}),
            neha::record::ActionStatus::Succeeded,
            &format!("text mentions {UNCHANGED_SCREEN_TEXT}"),
            None,
        ));
        assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 2);
        // A failed batch does not count either.
        run.actions.push(screen_action_view(
            "screen_act",
            json!({"actions": [], "observe": true}),
            neha::record::ActionStatus::Failed,
            UNCHANGED_SCREEN_TEXT,
            None,
        ));
        assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 2);
        // A plain screenshot whose picture is new resets the streak and
        // becomes the comparison point.
        run.actions.push(screen_action_view(
            "screenshot",
            json!({}),
            neha::record::ActionStatus::Succeeded,
            "screenshot 2x2",
            Some(&digest_b),
        ));
        assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 0);
        assert_eq!(
            last_screen_digest_in(&run, home, home).as_deref(),
            Some(digest_b.as_str())
        );
        run.actions.push(screen_action_view(
            "screen_act",
            json!({"actions": [], "observe": true}),
            neha::record::ActionStatus::Succeeded,
            &unchanged,
            None,
        ));
        assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 1);
        // An action on another Computer does not extend this screen's streak.
        let mut other = screen_action_view(
            "screen_act",
            json!({"actions": [], "observe": true}),
            neha::record::ActionStatus::Succeeded,
            &unchanged,
            None,
        );
        other.computer = Some(Id::new());
        run.actions.push(other);
        assert_eq!(unchanged_screen_act_streak_in(&run, home, home), 1);
    }

    #[tokio::test]
    async fn an_explicit_screenshot_always_returns_its_picture_even_when_unchanged() {
        use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let picture = neha_computer::encode_picture(&[0u8; 12], 2, 2).expect("a JPEG");
        let digest = neha::blob::digest(&picture.bytes);
        {
            let mut state = space.plane.state.write().unwrap();
            state
                .runs
                .get_mut(&run)
                .expect("the run")
                .actions
                .push(screen_action_view(
                    "screenshot",
                    json!({}),
                    neha::record::ActionStatus::Succeeded,
                    "screenshot 2x2",
                    Some(&digest),
                ));
        }
        let groups = GroupLocks::default();
        let screenshot = || Action::Screen {
            command: neha_computer::ScreenCommand::Screenshot,
        };

        // An explicit screenshot is never deduplicated: the Model asked to see
        // the screen, so identical pixels still attach their picture.
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let first_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let (unchanged, ()) = tokio::join!(first_runtime.execute(screenshot()), async {
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing.recv().await.expect("a frame")
            else {
                panic!("expected an action frame");
            };
            link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
        });
        assert_eq!(unchanged.status, ActionStatus::Succeeded, "{unchanged:?}");
        assert_eq!(unchanged.output.text, "screenshot 2x2 (321 bytes)");
        assert!(unchanged.error.is_none());
        assert!(
            first_runtime.take_picture().is_some(),
            "an explicit screenshot keeps its picture even unchanged"
        );

        // A second unchanged explicit screenshot also keeps its picture.
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let second_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let (still_unchanged, ()) = tokio::join!(second_runtime.execute(screenshot()), async {
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing.recv().await.expect("a frame")
            else {
                panic!("expected an action frame");
            };
            link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
        });
        assert_eq!(still_unchanged.output.text, "screenshot 2x2 (321 bytes)");
        assert!(second_runtime.take_picture().is_some());

        // Changed pixels are attached as before.
        let changed = neha_computer::encode_picture(&[0xff; 12], 2, 2).expect("a JPEG");
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let third_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let (fresh, ()) = tokio::join!(third_runtime.execute(screenshot()), async {
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing.recv().await.expect("a frame")
            else {
                panic!("expected an action frame");
            };
            link.deliver(id, picture_answer(&changed, "screenshot 2x2 (456 bytes)"));
        });
        assert_eq!(fresh.status, ActionStatus::Succeeded, "{fresh:?}");
        assert_eq!(fresh.output.text, "screenshot 2x2 (456 bytes)");
        assert!(
            third_runtime.take_picture().is_some(),
            "a changed screenshot keeps its picture"
        );
    }

    #[tokio::test]
    async fn a_screen_act_tail_deduplicates_only_while_the_previous_picture_is_in_context() {
        use super::UNCHANGED_SCREEN_TEXT;
        use neha_computer::{ComputerRuntime as _, ScreenCommand};

        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let picture = neha_computer::encode_picture(&[0u8; 12], 2, 2).expect("a JPEG");
        let digest = neha::blob::digest(&picture.bytes);
        {
            let mut state = space.plane.state.write().unwrap();
            state
                .runs
                .get_mut(&run)
                .expect("the run")
                .actions
                .push(screen_action_view(
                    "screenshot",
                    json!({}),
                    neha::record::ActionStatus::Succeeded,
                    "screenshot 2x2",
                    Some(&digest),
                ));
            // Older than the newest KEPT_TOOL_RESULTS results: the projection
            // may already have pruned this picture.
            for _ in 0..neha_loop::KEPT_TOOL_RESULTS {
                state
                    .runs
                    .get_mut(&run)
                    .expect("the run")
                    .actions
                    .push(screen_action_view(
                        "screen_act",
                        json!({"actions": []}),
                        neha::record::ActionStatus::Succeeded,
                        "done",
                        None,
                    ));
            }
        }
        let groups = GroupLocks::default();
        let batch = neha_loop::ScreenBatch {
            commands: vec![neha_loop::ScreenStep::Command(
                ScreenCommand::CursorPosition,
            )],
            observe: true,
        };
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let redacting = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let call = neha_loop::run::Runtime::serve_on(
            &redacting,
            None,
            Id::new(),
            neha_loop::SpaceCall::ScreenAct(batch.clone()),
        );
        let (result, ()) = tokio::join!(call, async {
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing.recv().await.expect("the command frame")
            else {
                panic!("expected a command frame");
            };
            link.deliver(id, answer("10,20"));
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing.recv().await.expect("the screenshot frame")
            else {
                panic!("expected a screenshot frame");
            };
            link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
        });
        let result = result.expect("screen_act serves");
        assert!(
            !result.output.text.contains(UNCHANGED_SCREEN_TEXT),
            "a picture that may have been pruned is never deduplicated: {}",
            result.output.text
        );
        assert!(
            redacting.take_picture().is_some(),
            "the pruned-context tail keeps its picture"
        );

        // A compaction after the previous picture likewise disables dedup.
        // It is appended through the real ProjectedStore: reducers write
        // Compactions into the cold projection and keep them out of Hot state,
        // so the runtime must read the durable projection rather than a Hot
        // `state.compactions` map.
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let message = Id::new();
        let message_event = space
            .record_events(
                Id::new(),
                "f2-message",
                vec![EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": chat, "text": "go", "run": run}),
                )],
                json!({}),
            )
            .await;
        let message_seq = message_event
            .last()
            .expect("the message event was appended")
            .seq;
        {
            let mut state = space.plane.state.write().unwrap();
            state
                .runs
                .get_mut(&run)
                .expect("the run")
                .actions
                .push(screen_action_view(
                    "screenshot",
                    json!({}),
                    neha::record::ActionStatus::Succeeded,
                    "screenshot 2x2",
                    Some(&digest),
                ));
        }
        // The reply whose picture the compaction covers was recorded at an
        // earlier cursor; the compaction event follows it.
        space
            .record(
                Id::new(),
                "f2-reply",
                vec![
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "step": 1,
                            "content": null,
                            "calls": [],
                            "usage": null,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        space
            .record(
                Id::new(),
                "f2-compaction",
                vec![
                    EventDraft::new(
                        EventKind::ChatCompacted,
                        Author::Bot(bot),
                        json!({
                            "chat": chat,
                            "bot": bot,
                            "up_to_seq": message_seq,
                            "summary": "summary",
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        assert!(
            space
                .plane
                .store
                .reader()
                .compaction(chat, None, bot)
                .await
                .unwrap()
                .is_some(),
            "the durable compaction row is the authority"
        );
        let screenshot_tail = || neha_loop::ScreenBatch {
            commands: vec![neha_loop::ScreenStep::Command(
                ScreenCommand::CursorPosition,
            )],
            observe: true,
        };
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let redacting = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let call = neha_loop::run::Runtime::serve_on(
            &redacting,
            None,
            Id::new(),
            neha_loop::SpaceCall::ScreenAct(screenshot_tail()),
        );
        let (result, ()) = tokio::join!(call, async {
            for expected in ["the command frame", "the screenshot frame"] {
                let neha_computer::channel::HostFrame::Action { id, .. } = outgoing
                    .recv()
                    .await
                    .unwrap_or_else(|| panic!("missing {expected}"))
                else {
                    panic!("expected {expected}");
                };
                if expected == "the command frame" {
                    link.deliver(id, answer("10,20"));
                } else {
                    link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
                }
            }
        });
        let result = result.expect("screen_act serves");
        assert!(
            !result.output.text.contains(UNCHANGED_SCREEN_TEXT),
            "a picture taken before a compaction is never deduplicated: {}",
            result.output.text
        );
        assert!(redacting.take_picture().is_some());
        assert_eq!(neha_loop::KEPT_TOOL_RESULTS, 3);

        // Four recorded non-Action Role::Tool results between the pictures
        // (load_tools and friends) move the previous picture out of the
        // projection window exactly as Actions do.
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        {
            let mut state = space.plane.state.write().unwrap();
            state
                .runs
                .get_mut(&run)
                .expect("the run")
                .actions
                .push(screen_action_view(
                    "screenshot",
                    json!({}),
                    neha::record::ActionStatus::Succeeded,
                    "screenshot 2x2",
                    Some(&digest),
                ));
        }
        let calls: Vec<Value> = (0..4)
            .map(|index| {
                json!({
                    "call": format!("load-{index}"),
                    "tool": "load_tools",
                    "arguments": {"tools": ["x"]},
                    "refused": null,
                })
            })
            .collect();
        space
            .record(
                Id::new(),
                "f2-load-calls",
                vec![
                    EventDraft::new(
                        EventKind::RunReply,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "step": 2,
                            "content": null,
                            "calls": calls,
                            "usage": null,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let redacting = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let call = neha_loop::run::Runtime::serve_on(
            &redacting,
            None,
            Id::new(),
            neha_loop::SpaceCall::ScreenAct(screenshot_tail()),
        );
        let (result, ()) = tokio::join!(call, async {
            for expected in ["the command frame", "the screenshot frame"] {
                let neha_computer::channel::HostFrame::Action { id, .. } = outgoing
                    .recv()
                    .await
                    .unwrap_or_else(|| panic!("missing {expected}"))
                else {
                    panic!("expected {expected}");
                };
                if expected == "the command frame" {
                    link.deliver(id, answer("10,20"));
                } else {
                    link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
                }
            }
        });
        let result = result.expect("screen_act serves");
        assert!(
            !result.output.text.contains(UNCHANGED_SCREEN_TEXT),
            "non-Action tool results also move the picture out of the window: {}",
            result.output.text
        );
        assert!(redacting.take_picture().is_some());
    }

    #[tokio::test]
    async fn three_unchanged_screen_act_tails_warn_about_the_loop() {
        use neha_computer::ComputerRuntime as _;

        use super::{UNCHANGED_SCREEN_LOOP, UNCHANGED_SCREEN_TEXT};

        assert_eq!(UNCHANGED_SCREEN_LOOP, 3);
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let picture = neha_computer::encode_picture(&[0u8; 12], 2, 2).expect("a JPEG");
        let digest = neha::blob::digest(&picture.bytes);
        let unchanged = format!("1 action completed\nscreenshot: {UNCHANGED_SCREEN_TEXT}");
        {
            let mut state = space.plane.state.write().unwrap();
            let actions = &mut state.runs.get_mut(&run).expect("the run").actions;
            actions.push(screen_action_view(
                "screenshot",
                json!({}),
                neha::record::ActionStatus::Succeeded,
                "screenshot 2x2",
                Some(&digest),
            ));
            for _ in 0..(UNCHANGED_SCREEN_LOOP - 1) {
                actions.push(screen_action_view(
                    "screen_act",
                    json!({"actions": [], "observe": true}),
                    neha::record::ActionStatus::Succeeded,
                    &unchanged,
                    None,
                ));
            }
        }
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let groups = GroupLocks::default();
        let runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let batch = neha_loop::ScreenBatch {
            commands: vec![neha_loop::ScreenStep::Command(
                neha_computer::ScreenCommand::CursorPosition,
            )],
            observe: true,
        };
        let call = neha_loop::run::Runtime::serve_on(
            &runtime,
            None,
            Id::new(),
            neha_loop::SpaceCall::ScreenAct(batch),
        );
        let (result, ()) = tokio::join!(call, async {
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing.recv().await.expect("the command frame")
            else {
                panic!("expected a command frame");
            };
            link.deliver(id, answer("10,20"));
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing.recv().await.expect("the screenshot frame")
            else {
                panic!("expected a screenshot frame");
            };
            link.deliver(id, picture_answer(&picture, "screenshot 2x2 (321 bytes)"));
        });
        let result = result.expect("screen_act serves");
        assert_eq!(
            result.status,
            neha_computer::ActionStatus::Succeeded,
            "{result:?}"
        );
        assert!(
            result
                .output
                .text
                .contains("Screen unchanged 3 times in a row"),
            "{}",
            result.output.text
        );
        assert!(
            result.output.text.contains("browser_snapshot"),
            "{}",
            result.output.text
        );
        assert!(
            runtime.take_picture().is_none(),
            "a repeated third tail attaches no duplicate picture"
        );
    }

    #[tokio::test]
    async fn an_older_computer_refuses_browser_tools_and_horizontal_scroll_before_sending() {
        use neha_computer::{Action, ActionStatus, ComputerRuntime as _};

        let old_version = neha_computer::channel::BROWSER_CDP_VERSION - 1;
        let (inner, mut outgoing, _link) = remote_runtime(Id::new(), Id::new(), old_version);
        let navigate = Action::Screen {
            command: neha_computer::ScreenCommand::BrowserNavigate {
                url: "https://example.com".to_owned(),
            },
        };
        let refused = inner.execute(navigate).await;
        assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
        let error = refused.error.unwrap_or_default();
        assert!(
            error.contains(&format!("channel version {old_version}")),
            "{error}"
        );
        assert!(
            error.contains(&neha::computer::BROWSER_CDP_VERSION.to_string()),
            "{error}"
        );
        assert!(
            outgoing.try_recv().is_err(),
            "an old daemon receives no unknown command variant"
        );

        let horizontal = Action::Screen {
            command: neha_computer::ScreenCommand::Pointer {
                pointer: neha_computer::Pointer::Scroll {
                    x: 1,
                    y: 2,
                    delta: 0,
                    dx: 3,
                },
            },
        };
        let refused = inner.execute(horizontal).await;
        let error = refused.error.unwrap_or_default();
        assert!(error.contains("scroll horizontally"), "{error}");
        assert!(
            error.contains(&neha::computer::HORIZONTAL_SCROLL_VERSION.to_string()),
            "{error}"
        );
        assert!(
            outgoing.try_recv().is_err(),
            "an old daemon never receives the horizontal axis"
        );

        // A current daemon receives the same browser command.
        let (inner, mut outgoing, link) = remote_runtime(
            Id::new(),
            Id::new(),
            neha_computer::channel::CHANNEL_VERSION,
        );
        let navigate = Action::Screen {
            command: neha_computer::ScreenCommand::BrowserNavigate {
                url: "https://example.com".to_owned(),
            },
        };
        let (ran, ()) = tokio::join!(inner.execute(navigate), async {
            let neha_computer::channel::HostFrame::Action { id, action, .. } =
                outgoing.recv().await.expect("a frame")
            else {
                panic!("expected an action frame");
            };
            assert!(matches!(
                action,
                neha_computer::channel::WireAction::Screen {
                    command: neha_computer::ScreenCommand::BrowserNavigate { .. }
                }
            ));
            link.deliver(id, answer("navigated"));
        });
        assert_eq!(ran.status, ActionStatus::Succeeded, "{ran:?}");
    }

    #[tokio::test]
    async fn browser_act_requires_a_look_and_fills_vault_secrets_without_echoing_them() {
        use neha_computer::ActionStatus;
        use neha_loop::{BrowserBatch, BrowserStep, SpaceCall};

        // A run that owes a fresh observation refuses browser_act before the
        // Vault is resolved or a frame leaves, so a secret fill records no use.
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        save_environment_credential(&space, owner, "site-login", "blocked-secret-value").await;
        space.plane.state.write().unwrap().require_observation(run);
        let (inner, mut outgoing, _link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let groups = GroupLocks::default();
        let blocked_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let blocked = neha_loop::run::Runtime::serve_on(
            &blocked_runtime,
            None,
            Id::new(),
            SpaceCall::BrowserAct(BrowserBatch {
                actions: vec![BrowserStep::FillSecret {
                    target: "@e2".to_owned(),
                    entry: "site-login".to_owned(),
                    field: None,
                }],
            }),
        )
        .await
        .expect("the runtime answers");
        assert_eq!(blocked.status, ActionStatus::Failed, "{blocked:?}");
        assert!(
            blocked.output.text.contains("browser_snapshot"),
            "{}",
            blocked.output.text
        );
        assert!(!blocked.output.text.contains("blocked-secret-value"));
        assert!(outgoing.try_recv().is_err());
        assert!(
            vault_uses(&space).await.is_empty(),
            "a refused fill never records a Vault use"
        );

        // A resolved Vault secret reaches the Computer frame and the record
        // keeps only the entry use; the tool result never contains the value.
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let entry = save_environment_credential(&space, owner, "site-login", "s3cr3t-value").await;
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let fill_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let filled = neha_loop::run::Runtime::serve_on(
            &fill_runtime,
            None,
            Id::new(),
            SpaceCall::BrowserAct(BrowserBatch {
                actions: vec![BrowserStep::FillSecret {
                    target: "@e2".to_owned(),
                    entry: "site-login".to_owned(),
                    field: None,
                }],
            }),
        );
        let (result, ()) = tokio::join!(filled, async {
            let neha_computer::channel::HostFrame::Action { id, action, .. } =
                outgoing.recv().await.expect("the fill frame")
            else {
                panic!("expected an action frame");
            };
            match action {
                neha_computer::channel::WireAction::Screen {
                    command:
                        neha_computer::ScreenCommand::BrowserAct {
                            action: neha::computer::BrowserAction::FillSecret { target, text },
                        },
                } => {
                    assert_eq!(target, "@e2");
                    assert_eq!(text.as_str(), "s3cr3t-value");
                }
                other => panic!("unexpected action frame: {other:?}"),
            }
            link.deliver(id, answer("done"));
        });
        let result = result.expect("browser_act serves");
        assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
        assert!(
            !result.output.text.contains("s3cr3t-value"),
            "the tool result never echoes the secret: {}",
            result.output.text
        );
        assert_eq!(result.output.text, "1 action completed");
        let uses = format!("{:?}", vault_uses(&space).await);
        assert!(
            uses.contains(&entry.to_string()),
            "the Vault entry use is recorded: {uses}"
        );

        // An older Computer refuses the browser secret fill before the Vault
        // use is recorded or a frame leaves.
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        save_environment_credential(&space, owner, "site-login", "s3cr3t-value").await;
        let old_version = neha_computer::channel::BROWSER_CDP_VERSION - 1;
        let (inner, mut outgoing, _link) = remote_runtime(computer, bot, old_version);
        let old_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let refused = neha_loop::run::Runtime::serve_on(
            &old_runtime,
            None,
            Id::new(),
            SpaceCall::BrowserAct(BrowserBatch {
                actions: vec![BrowserStep::FillSecret {
                    target: "@e2".to_owned(),
                    entry: "site-login".to_owned(),
                    field: None,
                }],
            }),
        )
        .await
        .expect("the runtime answers");
        assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
        assert!(
            refused
                .output
                .text
                .contains(&format!("channel version {old_version}"))
                && refused
                    .output
                    .text
                    .contains(&neha::computer::BROWSER_CDP_VERSION.to_string()),
            "{}",
            refused.output.text
        );
        assert!(outgoing.try_recv().is_err());
        assert!(
            vault_uses(&space).await.is_empty(),
            "a refused browser command records no Vault use"
        );

        // A buggy daemon that echoes the value back is still scrubbed through
        // the clearing secret owner, never through an ordinary String copy.
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        save_environment_credential(&space, owner, "site-login", "echoed-secret-value").await;
        let (inner, mut outgoing, link) =
            remote_runtime(computer, bot, neha_computer::channel::CHANNEL_VERSION);
        let echo_runtime = runtime(&space, (owner, computer, bot, chat, run), inner, &groups);
        let echoed = neha_loop::run::Runtime::serve_on(
            &echo_runtime,
            None,
            Id::new(),
            SpaceCall::BrowserAct(BrowserBatch {
                actions: vec![BrowserStep::FillSecret {
                    target: "@e2".to_owned(),
                    entry: "site-login".to_owned(),
                    field: None,
                }],
            }),
        );
        let (result, ()) = tokio::join!(echoed, async {
            let neha_computer::channel::HostFrame::Action { id, .. } =
                outgoing.recv().await.expect("the fill frame")
            else {
                panic!("expected an action frame");
            };
            link.deliver(id, answer("leaked echoed-secret-value"));
        });
        let result = result.expect("browser_act serves");
        assert!(
            !result.output.text.contains("echoed-secret-value"),
            "the echoed value is scrubbed: {}",
            result.output.text
        );
        assert!(
            result.output.text.contains("[redacted]"),
            "the extra zeroizing owner feeds the scrubber: {}",
            result.output.text
        );
    }
}
