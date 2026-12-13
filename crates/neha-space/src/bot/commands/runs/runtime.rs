//! The Computer and Model adapter one Run works through.
//!
//! [`RedactingRuntime`] delivers each action's Vault entries, records the use,
//! runs the action on its Computer, and scrubs the result with the run's
//! [`super::redaction`] rule. It also serves the calls the Space answers itself
//! and stands aside while a User holds the Bot's screen. The MCP answers it
//! records live in [`super::mcp`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use neha::id::Id;
use neha::record::EventKind;
use neha_computer::screen_driver::{Pointer, ScreenCommand};
use neha_computer::{Action, ActionResult, ComputerRuntime, ToolOutput};
use neha_loop::model::ReasoningCapture;
use neha_loop::run::Runtime;
use neha_loop::tools::TransferFileCall;
use neha_loop::{LoopError, ScreenBatch, ScreenStep, SpaceCall, Yield};
use serde_json::json;

use crate::blobs::Blobs;
use crate::bot::process_sessions::LaunchSecrets;
use crate::bot::run::{
    ActionScrubber, McpCatalog, ReasoningRedactor, RunActionRuntime, RunLog, RunRuntime,
};
use crate::commands::plane::CommandPlane;
use crate::local::LocalPluginRoot;
use crate::remote::RemoteConnector;
use crate::secrets::Secrets;
use crate::state::State;
use crate::store::Store;
use crate::vault::{VaultSelection, VaultValueRef, open_stored_vault_value, secret_environment};

#[cfg(any(test, feature = "test-support"))]
use crate::commands::pause_after_screen_check;

use super::redaction::{
    Scrubbed, reasoning_row, reasoning_row_with, redacted_result, withheld_vault_result,
};

/// Why a direct SSH action is refused when the bound runtime's snapshot no
/// longer decides it the same way.
const DIRECT_SSH_DECISION_CHANGED: &str =
    "the SSH Computer changed before the action ran; ask again";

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
    pub(crate) state: crate::state::StateRef<'a>,
    /// The record and its current Vault values.
    pub(crate) store: &'a Store,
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
    /// The Space's run dependencies, for a Group tool that starts a queued Run.
    pub(crate) deps: Option<&'a crate::bot::run::RunDeps>,
    /// Where this run records the Files an MCP answer carries.
    pub(crate) log: Option<RunLog<'a>>,
    /// The MCP tools this run offers, by the name the Model sees.
    pub(crate) mcp: McpCatalog,
    /// The screens the Space relays, so a run stands aside while a User holds
    /// its screen.
    pub(crate) screens: &'a crate::screens::Screens,
    /// The command authority shared with the server.
    pub(crate) plane: Option<Arc<CommandPlane>>,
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
}

impl RedactingRuntime<'_> {
    /// Returns the deployment's sign-in and egress policy.
    pub(crate) fn security(&self) -> crate::config::SecurityPolicy {
        self.plane
            .as_ref()
            .map(|plane| plane.config.policy.security.clone())
            .or_else(|| {
                self.deps
                    .map(|deps| deps.plane.config.policy.security.clone())
            })
            .unwrap_or_default()
    }

    /// Returns whether the owning Space has stopped accepting work.
    fn is_closed(&self) -> bool {
        self.deps.is_some_and(|deps| deps.is_closed())
            || self.plane.as_ref().is_some_and(|plane| plane.is_closed())
    }

    /// Returns this run's compiled redaction rule for one action's Vault values.
    pub(crate) fn scrubbed(&self, values: &[String]) -> Scrubbed {
        Scrubbed::new(self.secret.as_deref(), values)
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
    pub(crate) async fn finalize_result(
        &self,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
    ) -> neha_computer::ActionResult {
        let Some(values) = redaction_values(
            self.state,
            self.store,
            self.secrets,
            self.acting,
            self.computer,
            selection,
        )
        .await
        else {
            return withheld_vault_result(result);
        };
        redacted_result(result, &self.scrubbed(&values))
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
        if let Some(version) = match runtime_channel_version(&runtime).await {
            Ok(version) => version,
            Err(error) => return ActionResult::failed(error),
        } {
            if let Some(reason) = crate::remote::process_call_version_refusal(version, &call) {
                return ActionResult::failed(reason);
            }
            if version < neha_computer::channel::PROCESS_CWD_WAIT_VERSION
                && let neha_computer::ProcessCall::Read { wait_ms, .. } = &mut call
            {
                *wait_ms = (*wait_ms).min(crate::remote::LEGACY_PROCESS_READ_WAIT_MS);
            }
        }
        // One selection decides the environment, the audit, and the scrubber of
        // this call: the Vault may have changed since the call before it.
        let selection = match self.vault_selection().await {
            Ok(selection) => selection,
            Err(error) => return ActionResult::failed(error),
        };
        let starting = matches!(call, neha_computer::ProcessCall::Start { .. });
        if starting {
            runtime.set_env(selection.environment.clone());
            runtime.set_secret_files(selection.secret_files.clone());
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
            Some(std::sync::Arc::new(LaunchSecrets {
                token: self.secret.clone(),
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
        if starting {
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
        let result = runtime
            .process(self.bot, self.run, call.clone(), cursors, || {
                self.process_refusal(target)
            })
            .await;
        self.finish_process(
            target,
            &call,
            result,
            &selection,
            launch,
            connection.as_deref(),
        )
        .await
    }

    /// Returns the connection a process answer for one Computer travels on.
    ///
    /// A Computer with a channel is identified by the connection that carries
    /// the request; a Computer this Space runs itself has none.
    fn connection(&self, target: Id) -> Option<String> {
        let links = self
            .plane
            .as_ref()
            .map(|plane| &plane.links)
            .or_else(|| self.deps.map(|deps| &deps.plane.links))?;
        links
            .link(target)
            .and_then(|link| link.connection().map(ToOwned::to_owned))
    }

    /// Returns the Space's managed session registry.
    fn process_sessions(&self) -> Arc<crate::bot::process_sessions::ProcessSessions> {
        self.plane
            .as_ref()
            .map(|plane| plane.process_sessions())
            .or_else(|| self.deps.map(|deps| deps.plane.process_sessions()))
            .unwrap_or_default()
    }

    /// Scrubs one process answer through its session's withheld tail.
    ///
    /// A session's answer is scrubbed with the rules it started under plus the
    /// target Computer's current rules. When the startup rules cannot be
    /// named, as after a Space restart, the answer is withheld: a value the
    /// session still holds could otherwise be printed unscrubbed.
    async fn finish_process(
        &self,
        computer: Id,
        call: &neha_computer::ProcessCall,
        result: ActionResult,
        selection: &VaultSelection,
        launch: Option<std::sync::Arc<LaunchSecrets>>,
        connection: Option<&str>,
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
            self.secrets,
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
        let result = if result.status == neha_computer::ActionStatus::Succeeded && windowed {
            self.window_process_result(computer, call, result, &scrubber, launch, connection)
        } else {
            result
        };
        redacted_result(result, &scrubber)
    }

    /// Builds the scrubber one session answer is read through.
    ///
    /// The rules the session started under join the target Computer's current
    /// ones. The startup Bot token is added as a value too: a Run recovery may
    /// issue a new token, and the old one is still a secret the session holds.
    fn process_scrubber(&self, launch: &LaunchSecrets, current: &[String]) -> Scrubbed {
        let mut values = launch.values.clone();
        values.extend_from_slice(current);
        if let Some(token) = &launch.token
            && self.secret.as_deref() != Some(token.as_str())
        {
            values.push(token.clone());
        }
        self.scrubbed(&values)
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
    ) -> Option<Vec<String>> {
        redaction_values(
            self.state,
            self.store,
            self.secrets,
            self.acting,
            computer,
            selection,
        )
        .await
    }

    /// Applies the session's withheld tail to one successful answer.
    fn window_process_result(
        &self,
        computer: Id,
        call: &neha_computer::ProcessCall,
        result: ActionResult,
        scrubber: &Scrubbed,
        launch: Option<std::sync::Arc<LaunchSecrets>>,
        connection: Option<&str>,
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
            if !sessions.opened(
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
            sessions.ended(computer, self.run, &reply.session, connection);
        }
        // A read names the cursors the Model was last answered at; a start
        // reads from the beginning and a stop carries none.
        let expected = match call {
            neha_computer::ProcessCall::Start { .. } => Some((0, 0)),
            neha_computer::ProcessCall::Read {
                stdout_cursor,
                stderr_cursor,
                ..
            } => Some((*stdout_cursor, *stderr_cursor)),
            _ => None,
        };
        let reply = match sessions.windowed(computer, expected, reply, scrubber) {
            Ok(reply) => reply,
            Err(message) => return ActionResult::failed(message),
        };
        // A stop that left the process running keeps its record: the session
        // still holds the Computer awake and keeps its read window, so a later
        // stop or read finds it. Only an ended session gives them up.
        if matches!(call, neha_computer::ProcessCall::Stop { .. }) && reply.exited {
            sessions.finished(computer, &reply.session);
        }
        match serde_json::to_string(&reply) {
            Ok(text) => ActionResult::succeeded(ToolOutput::full(text)),
            Err(error) => {
                ActionResult::failed(format!("cannot describe the session's output: {error}"))
            }
        }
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
    ) -> Option<Vec<String>> {
        historical_values(self.state, self.store, secrets, self.acting, previous).await
    }

    /// The values a recovered action's output is scrubbed with.
    ///
    /// A recovered action's output can repeat a Vault value an earlier action
    /// received, so the selection must be readable before the output enters
    /// the record. When it cannot be read the action records a value-free
    /// failure instead of the unscrubbed output.
    pub(crate) async fn recovered_action_values(&self) -> Result<Vec<String>, String> {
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
            state
                .skill_named(self.bot, name)
                .cloned()
                .ok_or_else(|| format!("the Bot has no skill named {name:?}"))?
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
                || crate::blobs::digest(&bytes) != file.sha256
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
    state: crate::state::StateRef<'_>,
    store: &Store,
    secrets: Option<&Secrets>,
    system_env: &[(String, String)],
    acting: Id,
    bot: Id,
    run: Id,
) -> Result<VaultSelection, String> {
    let Some(secrets) = secrets else {
        return Ok(VaultSelection {
            environment: system_env.to_vec(),
            ..VaultSelection::default()
        });
    };
    let (environment, unreadable) =
        secret_environment(store, state, secrets, acting, bot, Some(run)).await?;
    let mut selection = VaultSelection {
        environment: system_env.to_vec(),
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

/// Returns every current and historical value one result must be scrubbed with.
///
/// `None` means the Space cannot name all values the Computer may hold, so the
/// caller must withhold the text rather than persist a partial scrub.
async fn redaction_values(
    state: crate::state::StateRef<'_>,
    store: &Store,
    secrets: Option<&Secrets>,
    acting: Id,
    computer: Id,
    selection: &VaultSelection,
) -> Option<Vec<String>> {
    let Some(secrets) = secrets else {
        return Some(selection.values.clone());
    };
    let previous = {
        let state = state.read().ok()?;
        previously_exposed(&state, computer, acting, selection)
    };
    let mut values = selection.values.clone();
    values.extend(historical_values(state, store, secrets, acting, previous).await?);
    // One value carried by several entries is searched once.
    values.sort_unstable();
    values.dedup();
    Some(values)
}

/// The entries of this run's User this Computer was exposed to before.
fn previously_exposed(
    state: &State,
    computer: Id,
    acting: Id,
    selection: &VaultSelection,
) -> Vec<VaultValueRef> {
    state
        .vault_uses_on(computer)
        .into_iter()
        .filter(|entry| !selection.entries.contains(entry))
        .filter_map(|entry| {
            let view = state.vault_entry(entry)?;
            let strict = selection
                .unreadable
                .iter()
                .find(|secret| {
                    secret.entry == entry && state.vault_use_seen(secret.entry, computer)
                })
                .map(|secret| secret.sealed);
            (view.owner == acting).then_some(VaultValueRef {
                entry,
                owner: view.owner,
                sealed: view.sealed,
                strict,
            })
        })
        .collect()
}

/// Opens the historical values this Computer may still hold.
async fn historical_values(
    state: crate::state::StateRef<'_>,
    store: &Store,
    secrets: &Secrets,
    acting: Id,
    mut previous: Vec<VaultValueRef>,
) -> Option<Vec<String>> {
    if previous.is_empty() {
        return Some(Vec::new());
    }
    let ids: Vec<Id> = previous.iter().map(|value| value.entry).collect();
    let rows = store.vault_values_for(&ids).await.ok()?;
    let mut values = Vec::with_capacity(previous.len());
    for selected in previous.drain(..) {
        let opened = open_stored_vault_value(
            secrets,
            selected.entry,
            selected.owner,
            selected.sealed,
            &rows,
        );
        let current = {
            let state = state.read().ok()?;
            state
                .vault_entry(selected.entry)
                .filter(|view| view.owner == acting)
                .map(|view| {
                    (
                        VaultValueRef {
                            entry: view.entry,
                            owner: view.owner,
                            sealed: view.sealed,
                            strict: None,
                        },
                        view.entry_schema(),
                    )
                })
        };
        let Some((current, schema)) = current else {
            // Deleted and foreign entries are not this run's history.
            continue;
        };
        // An entry that was unreadable in the action's selection must keep
        // the generation that selection named: a replacement makes the
        // value the Computer already holds impossible to name.
        if let Some(expected) = selected.strict
            && current.sealed != expected
        {
            return None;
        }
        if current.owner != selected.owner || current.sealed != selected.sealed {
            // A generation change makes the value the Computer may hold
            // impossible to name; scrubbing the new value would not help.
            return None;
        }
        // The scrubber registers each secret field, never the JSON envelope
        // that carries them.
        values.extend(crate::vault::scrub_field_values(
            schema.as_ref(),
            &opened.ok()?,
        )?);
    }

    Some(values)
}

/// The Vault-aware reasoning scrubber used by one Run execution.
pub(crate) struct VaultReasoningRedactor<'a> {
    secret: Option<String>,
    system_env: Vec<(String, String)>,
    state: crate::state::StateRef<'a>,
    store: &'a Store,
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
        state: crate::state::StateRef<'a>,
        store: &'a Store,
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
            dyn std::future::Future<Output = Result<crate::store::ReasoningRow, LoopError>>
                + Send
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
                self.secrets,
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
            let scrubbed = Scrubbed::new(self.secret.as_deref(), &values);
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
                self.secrets,
                self.acting,
                self.computer,
                &selection,
            )
            .await?;
            let scrubbed = Scrubbed::new(self.secret.as_deref(), &values);

            Some(texts.into_iter().map(|text| scrubbed.text(&text)).collect())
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
    pub(crate) fn script_still_answers(
        &self,
        action: Id,
        identity: &neha_loop::ScriptIdentity,
        call_skill: &str,
        call_script: &str,
    ) -> Result<(), String> {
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
        let answered = state.approvals.iter().find(|approval| {
            approval.run == self.run
                && approval.action == action
                && approval.tool == neha_loop::tools::RUN_SKILL_SCRIPT
        });
        if let Some(answered) = answered {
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
        let worker = self
            .plane
            .as_ref()
            .and_then(|plane| plane.worker_runtime.as_ref())
            .or_else(|| {
                self.deps
                    .and_then(|deps| deps.plane.worker_runtime.as_ref())
            })?;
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
            if result.status != neha_computer::ActionStatus::Succeeded {
                return Ok(screen_act_failure(
                    result,
                    format!("Completed {total}/{total} actions; the final screenshot failed"),
                ));
            }
            let text = result.output.text.trim();
            if !text.is_empty() {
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
        match crate::bot::computer_access::resolve_run_computer_use(&state, run, bot, target) {
            Ok(crate::bot::computer_access::ComputerUseKind::Granted) => None,
            Ok(crate::bot::computer_access::ComputerUseKind::Home) => None,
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
    fn approved_ssh_settings_changed(&self, target: Id, action: Option<Id>) -> Option<String> {
        // Fail closed: an unreadable state or a missing Run must stop the
        // action, never read as "the settings are unchanged".
        let state = match self.state.read() {
            Ok(state) => state,
            Err(_) => return Some("the Space state is locked".to_owned()),
        };
        let action = match action {
            Some(action) => action,
            None => {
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
        let recorded = state
            .approvals
            .iter()
            .find(|approval| approval.run == self.run && approval.action == action)
            .and_then(|approval| approval.ssh_settings.as_deref())?;
        let Some(computer) = state.computers.get(&target) else {
            return Some("that Computer does not exist".to_owned());
        };
        let current = computer
            .ssh
            .as_ref()
            .map(|config| crate::ssh::settings_digest(config, &computer.workspace));
        (current.as_deref() != Some(recorded))
            .then(|| crate::ssh::APPROVAL_SETTINGS_CHANGED.to_owned())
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
    fn direct_ssh_decision_holds(&self, target: Id, runtime: &RunRuntime) -> Result<(), String> {
        let RunRuntime::Ssh(ssh) = runtime else {
            return Ok(());
        };
        // Fail closed: an unreadable state or a missing Run must stop the
        // action, never read as "the decision still holds".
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
        let Some(action) = run
            .actions
            .iter()
            .rev()
            .find(|view| !view.finished && view.computer.unwrap_or(self.computer) == target)
        else {
            return Ok(());
        };
        // An answered card recorded the settings the User saw, and
        // `approved_ssh_settings_changed` compares them with this runtime.
        if state
            .approvals
            .iter()
            .any(|approval| approval.run == self.run && approval.action == action.id)
        {
            return Ok(());
        }
        let Some(log) = self.log.as_ref() else {
            return Err("the SSH Computer's settings could not be checked".to_owned());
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
        let call = neha_loop::RecordedCall {
            call: String::new(),
            tool: action.tool.clone(),
            server: action.server,
            tool_name: None,
            arguments,
            refused: None,
        };
        let bound = ssh.target();
        match crate::bot::run::journal::bound_ssh_decision_holds(
            &state,
            log,
            &call,
            (&bound.config, ssh.base()),
        ) {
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
        let command = match target_ref {
            Some(target) => ScreenCommand::AppTypeSecret {
                target: target.to_owned(),
                text: resolved.value.clone(),
            },
            None => ScreenCommand::TypeSecret {
                text: resolved.value.clone(),
            },
        };
        self.run_action_inner(
            None,
            Action::Screen { command },
            Some((resolved.entry, resolved.value)),
        )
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
        secret_screen: Option<(Id, String)>,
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
        // One selection decides the environment, the audit, and the scrubber
        // of this action: the Vault may have changed since the one before it.
        let mut selection = match self.vault_selection().await {
            Ok(selection) => selection,
            Err(error) => return neha_computer::ActionResult::failed(error),
        };
        if let Some((_, ref secret_value)) = secret_screen {
            selection.values.push(secret_value.clone());
        }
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
        if let Some(reason) = self.approved_ssh_settings_changed(target, None) {
            return neha_computer::ActionResult::failed(reason);
        }
        // A call the policy allowed without a card has no digest to compare:
        // the decision itself is the answer, so ask the same policy again with
        // the settings this runtime bound before anything reaches the host.
        if let Err(reason) = self.direct_ssh_decision_holds(target, &runtime) {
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
        let accepts_vault = crate::remote::action_accepts_vault_delivery(&action);
        if secret_screen.is_some() {
            let version = match runtime_channel_version(&runtime).await {
                Ok(version) => version,
                Err(error) => return neha_computer::ActionResult::failed(error),
            };
            if let Some(reason) = version.and_then(crate::remote::secret_screen_version_refusal) {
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
            if let Some((secret_entry, _)) = secret_screen
                && !self.is_ssh_computer(target)
                && let Err(error) = self.audit_vault_use(&[secret_entry], target).await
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

        self.finalize_result(result, &selection).await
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
        runtime.set_env(selection.environment.clone());
        runtime.set_secret_files(selection.secret_files.clone());
        self.audit_vault_use(&selection.entries, target)
            .await
            .map_err(|error| format!("the Vault's use could not be recorded: {error}"))
    }

    /// Builds the lazy bind authority for one target Computer.
    fn remote_connector(
        &self,
        plane: &Arc<CommandPlane>,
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
            Arc::clone(&plane.runs),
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
            .as_ref()
            .map(Arc::clone)
            .or_else(|| self.deps.map(|deps| Arc::clone(&deps.plane)))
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
        let (kind, owner) = {
            let state = self
                .state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?;
            let view = state
                .computers
                .get(&computer)
                .ok_or_else(|| "that Computer does not exist".to_owned())?;
            (view.kind.clone(), view.owner)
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
            let (runtime, generation) = crate::bot::run::ssh_runtime(
                Arc::clone(&plane.ssh),
                self.state,
                computer,
                None,
                timeout,
            )
            .await?;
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
            let bot_dir = local.bot_workspace_dir(computer, self.bot);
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
            .with_process_manager(plane.process_sessions().manager(computer))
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
        let runtime = Arc::new(RunRuntime::Remote(
            crate::remote::RemoteRuntime::lazy(
                self.remote_connector(&plane, computer, owner, hosted, "action"),
                self.bot,
                plane.links.ids(),
                timeout,
            )
            .with_access(crate::bot::run::run_access(&access, None))
            .with_env(self.system_env.clone()),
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
        let plane = self
            .plane
            .as_ref()
            .map(Arc::clone)
            .or_else(|| self.deps.map(|deps| Arc::clone(&deps.plane)))
            .ok_or_else(|| {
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
        crate::remote::RemoteRuntime::lazy(
            self.remote_connector(&plane, computer, owner, kind == "hosted", "action"),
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
        .with_env(self.system_env.clone())
        .write_bytes(path, bytes)
        .await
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
        let home = crate::bot::computer_access::home_computer(run, bot);
        // An SSH Computer is dialed by this process, so only the pool knows
        // whether its last attempt in this process worked. A fixture with no
        // command plane falls back to the projection's recorded answer.
        let ssh = self
            .plane
            .as_ref()
            .map(Arc::clone)
            .or_else(|| self.deps.map(|deps| Arc::clone(&deps.plane)));
        let mut computers = Vec::new();
        for (role, id) in std::iter::once(("home", home)).chain(
            crate::bot::computer_access::eligible_granted_computers(&state, run, bot)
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
                "ssh" => match ssh.as_ref().map(|plane| plane.ssh.status(id)) {
                    Some(crate::ssh::SshStatus::Connected) => "online",
                    Some(crate::ssh::SshStatus::Ready) => "ready",
                    Some(crate::ssh::SshStatus::Unreachable(_)) => "unreachable",
                    None if online => "online",
                    None => "offline",
                },
                "hosted" if !online => {
                    if matches!(
                        self.plane
                            .as_ref()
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
                .log
                .as_ref()
                .map(|log| log.links().screen(id, &view.kind))
                .unwrap_or((false, Vec::new()));
            let capabilities = self
                .log
                .as_ref()
                .and_then(|log| log.links().access_capabilities(id))
                .unwrap_or(crate::computer_link::AccessCapabilities::UNSUPPORTED);
            computers.push(json!({
                "id": id,
                "name": view.name,
                "role": role,
                "kind": view.kind,
                "path_style": match view.kind.as_str() {
                    "ssh" => view.path_style,
                    _ => self
                        .log
                        .as_ref()
                        .map(|log| log.links().path_style(id))
                        .unwrap_or_default(),
                },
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
    fn sealed_transfer_settings(
        &self,
        action: Id,
    ) -> Result<(Option<String>, Option<String>), String> {
        let state = self
            .state
            .read()
            .map_err(|_| "the Space state is locked".to_owned())?;
        Ok(state
            .approvals
            .iter()
            .find(|approval| approval.run == self.run && approval.action == action)
            .map_or((None, None), |approval| {
                (
                    approval.ssh_settings.clone(),
                    approval.transfer_from_settings.clone(),
                )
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
            let home = crate::bot::computer_access::home_computer(run, bot);
            // The answer named the Computer that receives the bytes. The
            // dispatch takes the target it selected, not the name the call
            // carried: a Computer renamed while the card waited cannot move
            // the copy to another host.
            let to = destination.unwrap_or(home);
            // The source is the Computer the card resolved. Only an action no
            // approval recorded — one a lasting rule allowed — reads the name
            // the call carries now.
            let recorded = state
                .approvals
                .iter()
                .find(|approval| approval.run == self.run && approval.action == action)
                .and_then(|approval| approval.transfer_from);
            let from = match recorded {
                Some(from) => from,
                None => crate::bot::computer_access::resolve_named_computer(
                    &state,
                    run,
                    bot,
                    call.from_computer.as_deref(),
                )
                .map_err(LoopError::Record)?,
            };
            for target in [from, to] {
                crate::bot::computer_access::resolve_run_computer_use(&state, run, bot, target)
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
                    && !roots.iter().any(|root| {
                        crate::bot::approval::under_root_for(&call.to_path, root, style)
                    })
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
        let (sealed_target, sealed_source) = match self.sealed_transfer_settings(action) {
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
        .then(|| crate::ssh::APPROVAL_SETTINGS_CHANGED.to_owned())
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
    secret_files: &[(String, String)],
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
                    Ok(self.mcp_call(action, &name, &arguments).await)
                }
                SpaceCall::ScreenAct(batch) => self.screen_act(batch).await,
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
                SpaceCall::LoadMcpTools(_) => Ok(ActionResult::failed(
                    "load_mcp_tools is answered by the Space's record, not by a Computer action",
                )),
                SpaceCall::HandoffToBot { to, text } => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed("the Group run is gone".to_owned()));
                    };
                    match log.handoff_to_bot(self.groups, &to, text).await {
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
                            match crate::commands::create_from_bot(
                                crate::commands::BoardWrite {
                                    store: log.store(),
                                    state: log.state(),
                                    groups: self.groups,
                                    runs: log.runs(),
                                    plane: log.plane,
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
                                    plane: log.plane,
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
                    match crate::bot::automation::commands::tool(log, action, call).await {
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
                    match crate::bot::management::tool(plane, log, action, call).await {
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
                    if let Err(error) =
                        self.script_still_answers(action, &identity, &skill, &script)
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
                    if crate::blobs::digest(content.as_bytes()) != identity.sha256 {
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
                    if let Some(reason) = self.approved_ssh_settings_changed(target, Some(action)) {
                        return Ok(ActionResult::failed(reason));
                    }
                    // A script a rule allowed without a card is re-decided
                    // against the runtime that would run it, as a direct
                    // action is, before any byte of it is delivered.
                    if let Err(reason) = self.direct_ssh_decision_holds(target, &runtime) {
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

                    Ok(self.finalize_result(result, &selection).await)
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

impl RunActionRuntime for RedactingRuntime<'_> {
    fn recovered_action_values(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<String>, String>> + Send {
        RedactingRuntime::recovered_action_values(self)
    }

    fn scrubbed<'a>(&'a self, values: &'a [String]) -> impl ActionScrubber + Send + 'a {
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

    use super::{DIRECT_SSH_DECISION_CHANGED, RedactingRuntime, RunRuntime};
    use crate::bot::run::{McpCatalog, PromptParts, RunLog};
    use crate::commands::fixtures::{TestSpace, ask, bot_view, run_view};
    use crate::computer_link::{AccessCapabilities, Answer, ComputerLink, ScreenDeclaration};
    use crate::locks::GroupLocks;
    use crate::remote::RemoteRuntime;
    use crate::ssh::{SshRuntime, SshTarget};
    use crate::state::{AccessView, ActionView, RunStatus, StateCollections as _};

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
                crate::entities::recorded_computer(
                    home,
                    owner,
                    "local".to_owned(),
                    String::new(),
                    "Laptop".to_owned(),
                    ComputerSharing::Shared,
                    false,
                    None,
                )
                .expect("a Local Computer view"),
            );
            state.computers.insert(
                target,
                crate::entities::recorded_computer(
                    target,
                    owner,
                    "ssh".to_owned(),
                    "/srv/a".to_owned(),
                    "Build Box".to_owned(),
                    ComputerSharing::Shared,
                    false,
                    Some(ssh_config(false)),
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
        ))
    }

    /// Builds the redacting runtime the dispatch check runs through.
    fn redacting<'a>(panel: &'a Pending, inner: RunRuntime) -> RedactingRuntime<'a> {
        let log = RunLog {
            plane: panel.space.plane.as_ref(),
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
                prerequisite_previews: HashMap::new(),
                runtime: panel.space.plane.runtime.clone(),
            },
            history_cursors: Vec::new(),
        };
        RedactingRuntime {
            inner: Arc::new(inner),
            secret: None,
            system_env: Vec::new(),
            computer: panel.home,
            state: &panel.space.plane.state,
            store: &panel.space.plane.store,
            local_plugins: panel.space.plane.local_plugins.as_ref(),
            blobs: &panel.space.plane.blobs,
            bot: panel.bot,
            run: panel.run,
            instructions_only: false,
            acting: panel.owner,
            secrets: Some(&panel.space.plane.secrets),
            groups: panel.space.plane.locks.groups(),
            deps: Some(panel.space.deps()),
            log: Some(log),
            mcp: super::McpCatalog::default(),
            screens: &panel.space.plane.screens,
            standing_aside: Mutex::new(None),
            granted: Mutex::new(HashMap::new()),
            last: Mutex::new(None),
            plane: Some(Arc::clone(&panel.space.plane)),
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
                .is_ok(),
            "the rule still allows the write in the directory it names"
        );
        assert_eq!(
            runtime
                .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/b", false))
                .expect_err("a write outside the rule's directory needs a card"),
            DIRECT_SSH_DECISION_CHANGED,
            "the bound snapshot no longer reaches the directory the rule covers"
        );
    }

    #[tokio::test]
    async fn a_read_only_ssh_snapshot_refuses_a_direct_shell() {
        let panel = pending("shell", json!({"command": "make"}), Some(""), None).await;
        let runtime = redacting(&panel, bound(&panel, "/srv/a", false));

        assert!(
            runtime
                .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/a", false))
                .is_ok(),
            "the rule allows the command on the writable snapshot"
        );
        assert_eq!(
            runtime
                .direct_ssh_decision_holds(panel.target, &bound(&panel, "/srv/a", true))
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
                vec![crate::store::VaultValueWrite::Upsert {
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
            plane: &space.plane,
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
                prerequisite_previews: HashMap::new(),
                runtime: space.plane.runtime.clone(),
            },
            history_cursors: Vec::new(),
        };
        RedactingRuntime {
            inner,
            secret: None,
            system_env: Vec::new(),
            computer,
            state: &space.plane.state,
            store: &space.plane.store,
            local_plugins: Some(space.local_plugins()),
            blobs: &space.plane.blobs,
            bot,
            run,
            instructions_only: false,
            acting: owner,
            secrets: Some(&space.plane.secrets),
            groups,
            deps: None,
            log: Some(log),
            mcp: McpCatalog::default(),
            screens: &space.plane.screens,
            standing_aside: Mutex::new(None),
            granted: Mutex::new(HashMap::new()),
            last: Mutex::new(None),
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
            Arc::clone(&space.plane.runs),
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
            Arc::clone(&space.plane.runs),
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
}
