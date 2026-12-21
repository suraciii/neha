//! Computer action dispatch, transfer, and Skill body access.

use super::*;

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
pub(super) async fn runtime_channel_version(runtime: &RunRuntime) -> Result<Option<u32>, String> {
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

/// Evaluates channel-version refusals for an action after binding its channel.
///
/// Enforces exact precedence:
/// 1. Local app observation/action/filtered-windows (v22)
/// 2. Blind Vault secret screen typing (v16)
/// 3. Hosted browser tools (v23) or horizontal scroll (v21)
/// 4. Vault file credentials delivery (`SECRET_FILES_VERSION`)
fn action_channel_version_refusal(
    action: &Action,
    has_secret_screen: bool,
    needs_vault_bind: bool,
    secret_files: &[(String, SecretString)],
    version: Option<u32>,
) -> Option<String> {
    let screen_command = match action {
        Action::Screen { command } => Some(command),
        _ => None,
    };
    if screen_command.is_some_and(app_command_needs_v22)
        && let Some(reason) = version.and_then(neha::computer::app_observe_version_refusal)
    {
        return Some(reason);
    }
    if has_secret_screen
        && let Some(reason) = version.and_then(neha::computer::secret_screen_version_refusal)
    {
        return Some(reason);
    }
    if let Some(command) = screen_command {
        if command.is_browser() {
            if let Some(reason) = version.and_then(neha::computer::browser_cdp_version_refusal) {
                return Some(reason);
            }
        } else if command.has_horizontal_scroll()
            && let Some(reason) =
                version.and_then(neha::computer::horizontal_scroll_version_refusal)
        {
            return Some(reason);
        }
    }
    if needs_vault_bind && let Some(reason) = vault_delivery_refusal(action, secret_files, version)
    {
        return Some(reason);
    }
    None
}

/// Returns whether this action must eagerly bind a lazy remote channel before
/// Vault audit runs.
///
/// Preserves all four bind triggers:
/// 1. `app_command_needs_v22`
/// 2. `has_secret_screen`
/// 3. `command.is_browser() || command.has_horizontal_scroll()`
/// 4. `accepts_vault && has_vault_entries` (even when `secret_files` is empty,
///    so an offline lazy Computer fails visibly before `deliver_vault` records
///    `neha.vault.used`)
fn action_needs_channel_version_bind(
    action: &Action,
    has_secret_screen: bool,
    accepts_vault: bool,
    has_vault_entries: bool,
) -> bool {
    let screen_bind = matches!(
        action,
        Action::Screen { command }
            if app_command_needs_v22(command)
                || command.is_browser()
                || command.has_horizontal_scroll()
    );
    screen_bind || has_secret_screen || (accepts_vault && has_vault_entries)
}

/// Binds the action's runtime channel when any channel-version or Vault
/// pre-audit gate applies, refusing incompatible or offline channels before
/// Vault use is audited.
async fn preflight_action_channel_version(
    runtime: &RunRuntime,
    action: &Action,
    has_secret_screen: bool,
    accepts_vault: bool,
    has_vault_entries: bool,
    secret_files: &[(String, SecretString)],
) -> Result<(), String> {
    if !action_needs_channel_version_bind(
        action,
        has_secret_screen,
        accepts_vault,
        has_vault_entries,
    ) {
        return Ok(());
    }
    let version = runtime_channel_version(runtime).await?;
    if let Some(reason) = action_channel_version_refusal(
        action,
        has_secret_screen,
        accepts_vault && has_vault_entries,
        secret_files,
        version,
    ) {
        return Err(reason);
    }
    Ok(())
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
pub(super) fn vault_delivery_refusal(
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

/// The name of the built-in read-only Office Skill.
const OFFICE_SKILL: &str = "office";

/// Returns the embedded Office Skill's body or one of its declared references.
///
/// The package files are compiled into the binary, so reading them touches no
/// blob, Computer, or approval. `Ok(None)` means this build embeds no `office`
/// package or no `SKILL.md` for it; a reference resolves only to a declared
/// file under `references/`, and an unknown one is an error.
fn builtin_office_skill_text(reference: Option<&str>) -> Result<Option<String>, String> {
    let Some(package) = neha::builtin_plugins::find(OFFICE_SKILL) else {
        return Ok(None);
    };
    let read = |path: &str| {
        package
            .files
            .iter()
            .find(|(candidate, _)| *candidate == path)
            .and_then(|(_, bytes)| std::str::from_utf8(bytes).ok())
    };
    let skill_path = format!("skills/{OFFICE_SKILL}/SKILL.md");
    let Some(skill_text) = read(&skill_path) else {
        return Ok(None);
    };
    if let Some(reference) = reference {
        let path = format!("skills/{OFFICE_SKILL}/references/{reference}");
        return read(&path)
            .map(|text| Some(text.to_owned()))
            .ok_or_else(|| {
                format!("the skill {OFFICE_SKILL:?} has no reference named {reference:?}")
            });
    }
    let document = crate::skills::parse(skill_text)
        .map_err(|error| format!("the built-in {OFFICE_SKILL} skill is invalid: {error}"))?;
    let prefix = format!("skills/{OFFICE_SKILL}/references/");
    let mut references = package
        .files
        .iter()
        .filter_map(|(path, _)| path.strip_prefix(&prefix))
        .collect::<Vec<_>>();
    references.sort_unstable();
    let mut text = format!(
        "# {}\n\n{}\n\n{}",
        document.name, document.description, document.body
    );
    if !references.is_empty() {
        text.push_str("\n\nReferences:");
        for reference in references {
            text.push_str("\n- ");
            text.push_str(reference);
        }
    }
    Ok(Some(text))
}

impl RedactingRuntime<'_> {
    /// Returns what the Model sees when it loads a skill or one reference.
    pub(crate) async fn skill_text(
        &self,
        name: &str,
        reference: Option<&str>,
    ) -> Result<String, String> {
        let (skill, implicit_office) = {
            let state = self
                .state
                .read()
                .map_err(|_| "the Space state is locked".to_owned())?;
            let skill = state.skill_named(self.bot, name).cloned();
            let implicit_office = skill.is_none()
                && name == OFFICE_SKILL
                && state.offers_implicit_office_skill(self.bot);
            (skill, implicit_office)
        };
        // A user Skill keeps its name; only when it is absent does the
        // read-only built-in Office Skill, then the embedded guide with the
        // same reserved name, answer.
        let Some(skill) = skill else {
            if implicit_office && let Some(text) = builtin_office_skill_text(reference)? {
                return Ok(text);
            }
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

impl RedactingRuntime<'_> {
    pub(crate) async fn run_action(
        &self,
        target: Option<Id>,
        action: neha_computer::Action,
    ) -> neha_computer::ActionResult {
        self.run_action_inner(target, action, None).await
    }

    pub(super) async fn run_action_inner(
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
        let screen_action = matches!(&action, neha_computer::Action::Screen { .. });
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
        // Fail fast before Vault resolution or Worker wake when another active
        // Run already holds this screen's Run-level lease.
        if screen_action
            && let Err(refusal) =
                self.screens
                    .check_run_lease(target, self.bot, self.run, self.acting)
        {
            return neha_computer::ActionResult::failed(refusal.to_string());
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
        // Bind and validate the negotiated channel version whenever any
        // version-gated surface or Vault delivery applies, strictly before
        // Vault use is audited (`deliver_vault` / `audit_vault_use`).
        if let Err(reason) = preflight_action_channel_version(
            &runtime,
            &action,
            secret_screen.is_some(),
            accepts_vault,
            !selection.entries.is_empty(),
            &selection.secret_files,
        )
        .await
        {
            return neha_computer::ActionResult::failed(reason);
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
        // Acquire the Run-level screen lease atomically after User takeover
        // and geometry checks pass and before any Vault audit or screen frame
        // leaves. Re-acquiring for the same Run is idempotent.
        if screen_action
            && let Err(refusal) = self.screens.acquire_run_lease(
                target,
                self.bot,
                self.run,
                self.run_chat(),
                self.acting,
            )
        {
            return neha_computer::ActionResult::failed(refusal.to_string());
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

    /// Hands one action its Vault entries and records their use.
    ///
    /// An SSH Computer receives no credential from the Space: its actions run
    /// with the remote account's own rights, so nothing is delivered there and
    /// no use is recorded for it. Elsewhere a refused call never reaches here,
    /// so the audit marks only the actions that actually run.
    pub(super) async fn deliver_vault(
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
    pub(super) async fn runtime_for(&self, computer: Id) -> Result<Arc<RunRuntime>, String> {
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
        let pinned_workspace = crate::commands::runs::computer::pinned_workspace_for_run(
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
    pub(super) async fn write_transfer(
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

    /// Returns the Conversation identifier for this Run.
    fn run_chat(&self) -> Id {
        if let Some(log) = &self.log {
            return log.chat;
        }
        self.state
            .read()
            .ok()
            .and_then(|state| state.runs.get(&self.run).map(|run| run.chat))
            .unwrap_or(self.run)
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
    pub(super) fn list_computers(&self) -> neha_computer::ActionResult {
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
    pub(super) async fn transfer_file(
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

#[cfg(test)]
mod tests {
    use neha::computer::{Action, AppAction, Pointer, ScreenCommand};
    use neha::vault::SecretString;

    use super::{action_channel_version_refusal, action_needs_channel_version_bind};

    #[test]
    fn channel_version_preflight_preserves_all_four_bind_triggers_and_precedence() {
        let shell = Action::Shell {
            command: "echo hi".to_owned(),
        };
        // Non-vault shell without screen secret does not trigger an eager bind.
        assert!(!action_needs_channel_version_bind(
            &shell, false, true, false
        ));
        // Trigger 4: accepts_vault && has_vault_entries binds even when secret_files is empty!
        assert!(action_needs_channel_version_bind(&shell, false, true, true));

        // Trigger 1: app_command_needs_v22
        let filtered_windows = Action::Screen {
            command: ScreenCommand::AppWindows {
                query: Some("Safari".to_owned()),
            },
        };
        assert!(action_needs_channel_version_bind(
            &filtered_windows,
            false,
            false,
            false
        ));
        let unfiltered_windows = Action::Screen {
            command: ScreenCommand::AppWindows { query: None },
        };
        assert!(!action_needs_channel_version_bind(
            &unfiltered_windows,
            false,
            false,
            false
        ));

        // Trigger 2: secret_screen
        assert!(action_needs_channel_version_bind(
            &unfiltered_windows,
            true,
            false,
            false
        ));

        // Trigger 3: browser and horizontal scroll
        let hscroll = Action::Screen {
            command: ScreenCommand::Pointer {
                pointer: Pointer::Scroll {
                    x: 10,
                    y: 20,
                    delta: 0,
                    dx: 5,
                },
            },
        };
        assert!(action_needs_channel_version_bind(
            &hscroll, false, false, false
        ));
        let browser = Action::Screen {
            command: ScreenCommand::BrowserSnapshot { query: None },
        };
        assert!(action_needs_channel_version_bind(
            &browser, false, false, false
        ));

        // Precedence: app v22 beats secret_screen v16 on an AppAct with secret_screen.
        let app_act = Action::Screen {
            command: ScreenCommand::AppAct {
                app: None,
                window: Some("w1".to_owned()),
                action: AppAction::Activate,
            },
        };
        assert_eq!(
            action_channel_version_refusal(&app_act, true, false, &[], Some(15)),
            neha::computer::app_observe_version_refusal(15)
        );
        // Secret screen v16 beats browser v23 when both fail on v15.
        assert_eq!(
            action_channel_version_refusal(&browser, true, false, &[], Some(15)),
            neha::computer::secret_screen_version_refusal(15)
        );
        // Browser v23 refuses on v22 once v16 passes.
        assert_eq!(
            action_channel_version_refusal(&browser, true, false, &[], Some(22)),
            neha::computer::browser_cdp_version_refusal(22)
        );
        // Horizontal scroll v21 refuses on v20.
        assert_eq!(
            action_channel_version_refusal(&hscroll, false, false, &[], Some(20)),
            neha::computer::horizontal_scroll_version_refusal(20)
        );
        // Secret files version refuses on older channels when secret_files non-empty.
        let files = vec![("token".to_owned(), SecretString::new("s".to_owned()))];
        assert!(
            action_channel_version_refusal(
                &shell,
                false,
                true,
                &files,
                Some(neha_computer::channel::SECRET_FILES_VERSION - 1),
            )
            .is_some()
        );
        assert!(
            action_channel_version_refusal(
                &shell,
                false,
                true,
                &files,
                Some(neha_computer::channel::SECRET_FILES_VERSION),
            )
            .is_none()
        );
    }
}
