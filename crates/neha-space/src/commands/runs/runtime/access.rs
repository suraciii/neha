//! Access, drain, and grant refusals shared by every dispatch point.

use super::*;

impl RedactingRuntime<'_> {
    /// Re-checks one normalized app command against the current per-application
    /// policy and binds the daemon's authorization fields to the resolved
    /// identity.
    ///
    /// This is the dispatch half of the planner's AppAccess/AppForeground
    /// boundary. It deliberately reads the rolling-upgrade gate before State:
    /// an older reader floor keeps the previous dispatch behavior, while a
    /// current floor fails closed on unknown targets, protected applications,
    /// missing grants, and unconsented foreground activation. The fields are
    /// cleared first so a second check cannot carry authorization across a
    /// capability or policy change.
    pub(super) async fn authorize_app_action(
        &self,
        target: Id,
        action: &mut neha_computer::Action,
    ) -> Result<(), &'static str> {
        let neha_computer::Action::Screen { command } = action else {
            return Ok(());
        };
        let requested_app_act_preview = matches!(
            command,
            neha_computer::ScreenCommand::AppAct { preview: true, .. }
        );
        match command {
            neha_computer::ScreenCommand::AppObserve {
                authorized_app_id,
                preview,
                ..
            } => {
                *authorized_app_id = None;
                *preview = false;
            }
            neha_computer::ScreenCommand::AppAct {
                authorized_app_id,
                allow_foreground,
                preview,
                ..
            } => {
                *authorized_app_id = None;
                *allow_foreground = false;
                *preview = false;
            }
            neha_computer::ScreenCommand::AppTypeSecret {
                authorized_app_id, ..
            } => *authorized_app_id = None,
            _ => return Ok(()),
        }
        let writable = self
            .store
            .computer_app_policy_writable()
            .await
            .map_err(|_| "the application policy could not be checked")?;
        if !writable {
            return Ok(());
        }
        let link = self
            .plane
            .and_then(|plane| plane.links.link(target))
            .ok_or(neha::computer::APP_TARGET_UNKNOWN_REFUSAL)?;
        let resolved = link
            .resolve_command_target(self.bot, command)
            .ok_or(neha::computer::APP_TARGET_UNKNOWN_REFUSAL)?;
        let canonical = resolved.canonical_app_id.as_str();
        if neha::computer::protected_credential_app(
            Some(canonical),
            Some(canonical),
            &resolved.app_name,
        )
        .is_some()
        {
            return Err(neha::computer::PROTECTED_APP_REFUSAL);
        }
        let (grant, require_foreground_consent, run_allowed, run_foreground_allowed) = {
            let state = self.state.read().map_err(|_| "the Space state is locked")?;
            let computer = state
                .computers
                .get(&target)
                .ok_or("that Computer does not exist")?;
            state.runs.get(&self.run).ok_or("the run is gone")?;
            (
                computer
                    .app_grants
                    .iter()
                    .find(|grant| grant.app_id == resolved.canonical_app_id)
                    .cloned(),
                computer.require_foreground_consent,
                state.app_run_allowed(self.run, target, canonical),
                state.app_foreground_run_allowed(self.run, target, canonical),
            )
        };
        if grant.is_none() && !run_allowed {
            return Err(neha::computer::APP_NOT_GRANTED_REFUSAL);
        }
        let allow_foreground = match command {
            neha_computer::ScreenCommand::AppAct {
                action: neha::computer::AppAction::Activate,
                ..
            } => {
                let allowed = !require_foreground_consent.unwrap_or(true)
                    || grant.as_ref().is_some_and(|grant| grant.allow_foreground)
                    || run_foreground_allowed;
                if !allowed {
                    return Err(neha::computer::FOREGROUND_REFUSAL);
                }
                true
            }
            _ => false,
        };
        let preview_supported = link.has_capability(neha::computer::APP_AUTH_CAPABILITY);
        if preview_supported {
            match command {
                neha_computer::ScreenCommand::AppObserve {
                    authorized_app_id,
                    preview,
                    ..
                } => {
                    *authorized_app_id = Some(resolved.canonical_app_id);
                    // Direct observations always ask for the side channel.
                    *preview = true;
                }
                neha_computer::ScreenCommand::AppAct {
                    authorized_app_id,
                    preview,
                    ..
                } => {
                    *authorized_app_id = Some(resolved.canonical_app_id);
                    // The batch constructor asks only its final command. Keep
                    // that request, but never send it to an older daemon.
                    *preview = requested_app_act_preview;
                }
                neha_computer::ScreenCommand::AppTypeSecret {
                    authorized_app_id, ..
                } => *authorized_app_id = Some(resolved.canonical_app_id),
                _ => unreachable!("only app authorization commands reach injection"),
            }
            if let neha_computer::ScreenCommand::AppAct {
                allow_foreground: injected_foreground,
                ..
            } = command
            {
                *injected_foreground = allow_foreground;
            }
        }
        Ok(())
    }

    /// Returns the deployment's sign-in and egress policy.
    pub(crate) fn security(&self) -> crate::config::SecurityPolicy {
        self.plane
            .map(|plane| plane.config.policy.security.clone())
            .unwrap_or_default()
    }

    /// Returns the Bot-facing plane holder carried by this Run's log or deps.
    pub(super) fn plane_holder(&self) -> Option<&neha_bot::ports::PlaneHolder> {
        self.log
            .as_ref()
            .map(|log| log.plane)
            .or_else(|| self.deps.map(|deps| deps.plane.as_ref()))
    }

    /// Returns whether the owning Space has stopped accepting work.
    pub(super) fn is_closed(&self) -> bool {
        self.deps.is_some_and(|deps| deps.is_closed())
            || self.plane.is_some_and(|plane| plane.is_closed())
    }

    /// Returns this run's compiled redaction rule for one action's Vault values.
    pub(crate) fn scrubbed(&self, values: &[SecretString]) -> Scrubbed {
        Scrubbed::from_secret_values(self.secret.as_deref(), values)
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
}

impl RedactingRuntime<'_> {
    /// Why this Run's Computer stopped admitting new work, when Hosted Compute
    /// has begun to drain it. Every dispatch point repeats the check because
    /// the refusal can land between any two steps of one reply.
    pub(super) fn draining_refusal(&self) -> Option<String> {
        self.log.as_ref().and_then(RunLog::draining_refusal)
    }

    /// Why the target Computer stopped admitting work, when Hosted Compute
    /// drained it. The Home check reads the Run's own Computer; a granted
    /// target reads that target's drain state.
    pub(super) fn draining_denial(&self, target: Id) -> Option<String> {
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

    /// Why a `request_control` call cannot promise a usable screen right now.
    ///
    /// This is a zero-cold-start check over Space state: it never wakes a
    /// Worker or probes a VNC socket. A Computer without a screen, a draining
    /// Worker, a paused/quota-refused Hosted Compute policy, or a closed Space
    /// refuses the tool call instead of showing a takeover card nobody can use.
    pub(super) async fn control_request_denial(&self) -> Option<String> {
        if self.is_closed() {
            return Some("the Space is closed".to_owned());
        }
        let target = self.computer;
        let (kind, owner) = match self.state.read() {
            Ok(state) => match state.computers.get(&target) {
                Some(view) => (view.kind.clone(), view.owner),
                None => return Some("that Computer does not exist".to_owned()),
            },
            Err(_) => return Some("the Space state is locked".to_owned()),
        };
        let links: Option<&dyn neha_bot::ports::BotLinksPort> =
            self.log.as_ref().map(|log| log.links()).or_else(|| {
                self.plane
                    .map(|plane| plane.links.as_ref() as &dyn neha_bot::ports::BotLinksPort)
            });
        let screen_available = match kind.as_str() {
            "hosted" => links.is_some_and(|links| links.offers_screen(target, "hosted")),
            "local" => links.is_some_and(|links| links.supports_local_control(target)),
            _ => false,
        };
        if !screen_available {
            return Some(if kind == "local" {
                "this Local screen is read-only".to_owned()
            } else {
                "the Bot's Computer has no screen".to_owned()
            });
        }
        if let Some(reason) = self.draining_denial(target) {
            return Some(reason);
        }
        if kind == "hosted"
            && let Some(plane) = self.plane
            && let Some(meter) = plane.compute_meter.as_ref()
            && let Err(refusal) = meter.check_allowed(owner, self.acting).await
        {
            return Some(refusal.message());
        }
        None
    }

    /// Why this Run may no longer send a frame to one Computer.
    ///
    /// A lazy Computer bind, a Vault selection, and the audit can each wait;
    /// any of them may observe a stop, a revocation, a drain, or the Run's end
    /// that arrived in between. The dispatch path repeats this check after the
    /// bind and immediately before the frame, so none of those can execute.
    pub(super) fn process_refusal(&self, target: Id) -> Option<String> {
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
}

impl RedactingRuntime<'_> {
    /// Returns why this Run may no longer act on one granted Computer.
    ///
    /// Dispatch calls it immediately before the action leaves, so a Grant
    /// revoked while a card or a waking Worker waited cannot execute.
    pub(super) fn app_control_denial(
        &self,
        action: &neha_computer::Action,
        target: Id,
    ) -> Option<String> {
        let command = match action {
            neha_computer::Action::Screen { command } if command.is_app() => command,
            _ => return None,
        };
        let offered = self.log.as_ref().is_some_and(|log| {
            self.state.read().is_ok_and(|state| {
                state.runs.get(&self.run).is_some_and(|run| {
                    neha_bot::computer_access::run_allows_app_control(&state, run)
                }) && state
                    .computers
                    .get(&target)
                    .is_some_and(|view| log.links().offers_apps(&state, view, self.acting))
            })
        });
        if !offered {
            return Some(neha::computer::LOCAL_APP_CONTROL_REFUSAL.to_owned());
        }
        // The approval planner asks the User for a missing operating-system
        // permission first. This is the dispatch safety net for a call that
        // reaches the Computer before the grant lands, so it fails closed on an
        // unknown observation instead of letting the daemon report a technical
        // error.
        let log = self.log.as_ref()?;
        let links = log.links();
        let accessibility_granted = links.permission_granted(target, "accessibility") == Some(true)
            || links.permission_granted(target, "atspi") == Some(true);
        let screen_recording_granted =
            links.permission_granted(target, "screen_recording") == Some(true);
        let platform_os = links.platform_os(target);
        let is_windows = neha::computer::is_windows_platform(platform_os, links.path_style(target));
        if is_windows && !accessibility_granted {
            let computer_name = self
                .state
                .read()
                .ok()
                .and_then(|state| state.computers.get(&target).map(|view| view.name.clone()))
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "This computer".to_owned());
            return Some(neha::computer::windows_desktop_locked_refusal(
                &computer_name,
            ));
        }
        app_permission_missing(
            accessibility_granted,
            screen_recording_granted,
            platform_os,
            command,
        )
        .then(|| neha::computer::APP_PERMISSION_REFUSAL.to_owned())
    }

    pub(super) fn grant_denial(&self, target: Id) -> Option<String> {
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
    pub(super) async fn approved_ssh_settings_changed(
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
            .map(|config| neha_ssh::settings_digest(config, &computer.working_dir));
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
    pub(super) async fn direct_ssh_decision_holds(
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
}

/// Whether one Local app action still lacks the operating-system permission
/// its driver needs.
///
/// Every app action needs accessibility (or Linux `atspi`); a macOS
/// `app_observe` with `screenshot: true` also needs screen recording. An
/// unknown OS never enforces screen recording.
fn app_permission_missing(
    accessibility_granted: bool,
    screen_recording_granted: bool,
    platform_os: Option<&str>,
    command: &neha_computer::ScreenCommand,
) -> bool {
    if !accessibility_granted {
        return true;
    }
    let screenshot = matches!(
        command,
        neha_computer::ScreenCommand::AppObserve {
            screenshot: true,
            ..
        }
    );
    screenshot && platform_os == Some("macos") && !screen_recording_granted
}

#[cfg(test)]
mod tests {
    use super::app_permission_missing;
    use neha_computer::ScreenCommand;

    #[test]
    fn app_permission_fallback_requires_accessibility_and_macos_screen_recording() {
        let observe_screenshot = ScreenCommand::AppObserve {
            app: None,
            window: None,
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: true,
            preview: false,
            max_elements: None,
            authorized_app_id: None,
        };
        let observe_text = ScreenCommand::AppObserve {
            app: None,
            window: None,
            query: None,
            show_diff: false,
            include_menus: false,
            screenshot: false,
            preview: false,
            max_elements: None,
            authorized_app_id: None,
        };
        let windows = ScreenCommand::AppWindows { query: None };

        // An unknown observation fails closed: missing accessibility refuses
        // every app action.
        assert!(app_permission_missing(false, true, Some("macos"), &windows));
        assert!(app_permission_missing(
            false,
            false,
            Some("windows"),
            &observe_screenshot
        ));

        // A macOS screenshot observation also needs screen recording.
        assert!(app_permission_missing(
            true,
            false,
            Some("macos"),
            &observe_screenshot
        ));
        assert!(!app_permission_missing(
            true,
            true,
            Some("macos"),
            &observe_screenshot
        ));
        // Text observations and other platforms never require screen
        // recording.
        assert!(!app_permission_missing(
            true,
            false,
            Some("macos"),
            &observe_text
        ));
        assert!(!app_permission_missing(
            true,
            false,
            Some("windows"),
            &observe_screenshot
        ));
        assert!(!app_permission_missing(
            true,
            false,
            None,
            &observe_screenshot
        ));
        assert!(!app_permission_missing(
            true,
            false,
            Some("linux"),
            &windows
        ));
    }
}
