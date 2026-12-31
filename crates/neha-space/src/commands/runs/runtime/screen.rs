//! Screen, app, and browser actions, including secret typing, tail
//! deduplication, and the observation guard.

use super::*;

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
        usage: result.usage,
    }
}

/// Returns one stopped `app_act` step, keeping the status the Computer reported.
fn app_act_failure(result: ActionResult, context: String) -> ActionResult {
    screen_act_failure(result, context)
}

/// The readable name of one application action in a stopped `app_act` batch.
/// Why a daemon without target-scroll support refuses a target-based app
/// scroll before it is sent.
///
/// The target form is only offered to daemons whose greeting carries the
/// optional `supports_app_scroll_target` capability; a daemon without it
/// expects numeric `x`/`y` and would fail to deserialize the whole `AppAct`
/// frame.
pub(super) fn scroll_target_refusal(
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
pub(super) fn last_screen_digest_in(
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
pub(super) fn unchanged_screen_act_streak_in(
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
    pub(super) async fn script_still_answers(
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
    /// Returns the screen generation one action's reply was decided from, when
    /// the action changes a Bot's screen.
    pub(super) fn screen_input_generation(&self, action: &neha_computer::Action) -> Option<u64> {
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

    /// Checks whether a granted Computer's screen allows one screen action
    /// under its control guard, returning the screen generation to attach when
    /// `screen_input` is true.
    pub(super) async fn granted_screen_check(
        &self,
        target: Id,
        screen_input: bool,
    ) -> Result<Option<u64>, &'static str> {
        let Ok(_ordering) = self.screens.lock_control(target, self.bot).await else {
            return Err("the Space is closed");
        };
        if self.screens.blocks_action(target, self.bot, true) {
            return Err("the User currently holds control of that Computer's screen");
        }
        if !screen_input {
            return Ok(None);
        }
        let Ok(state) = self.state.read() else {
            return Err("the Space state is locked");
        };
        Ok(Some(state.screen_generation(target, self.bot)))
    }

    /// Records that one run owes a fresh screenshot after a refused input.
    pub(super) fn require_observation(&self) {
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
    pub(super) async fn screen_act(&self, batch: ScreenBatch) -> Result<ActionResult, LoopError> {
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
            if let Some(refusal) = self
                .batch_step_refusal(self.computer, Some(step.is_input()))
                .await
            {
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
                    self.execute_secret_screen_input(None, None, entry, field.as_deref())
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
            if let Some(refusal) = self.batch_step_refusal(self.computer, Some(false)).await {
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
    pub(super) async fn app_act(
        &self,
        target: Option<Id>,
        batch: AppBatch,
    ) -> Result<ActionResult, LoopError> {
        let target = target.unwrap_or(self.computer);
        if let Some(reason) = self.draining_denial(target) {
            return Ok(ActionResult::failed(reason));
        }
        if let Some(reason) = self.grant_denial(target) {
            return Ok(ActionResult::failed(reason));
        }
        // Bind a lazy channel before any step runs: an offline Home Computer
        // fails as a record error before the first step leaves, while a
        // granted Local Computer fails cleanly as an action error.
        if target == self.computer {
            self.inner.bind().await.map_err(LoopError::Record)?;
        } else {
            let runtime = match self.runtime_for(target).await {
                Ok(runtime) => runtime,
                Err(error) => return Ok(ActionResult::failed(error)),
            };
            if let Err(error) = runtime.bind().await {
                return Ok(ActionResult::failed(error));
            }
        }
        let has_input = batch.steps.iter().any(AppStep::is_input);
        if has_input && target == self.computer {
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
            .is_some_and(|log| log.links().supports_app_scroll_target(target));
        // An `app_act` batch may omit top-level `app`/`window` when its steps
        // carry `@obs-N:e<id>` element refs. Track the latest resolved scope so
        // untargeted steps (`wait`, `key`, untargeted `type`/`paste`, `show`,
        // `activate`) and a trailing `observe: true` inherit it, while steps
        // carrying their own element ref keep the caller's explicit
        // `batch.app`/`batch.window` so multi-window same-app batches work.
        fn step_target_ref(step: &AppStep) -> Option<&str> {
            match step {
                AppStep::Command(
                    neha::computer::AppAction::Click {
                        target: Some(t), ..
                    }
                    | neha::computer::AppAction::Hover {
                        target: Some(t), ..
                    }
                    | neha::computer::AppAction::Scroll {
                        target: Some(t), ..
                    }
                    | neha::computer::AppAction::Type {
                        target: Some(t), ..
                    }
                    | neha::computer::AppAction::SetValue { target: t, .. }
                    | neha::computer::AppAction::SelectText { target: t, .. }
                    | neha::computer::AppAction::Paste {
                        target: Some(t), ..
                    }
                    | neha::computer::AppAction::Invoke { target: t }
                    | neha::computer::AppAction::PerformAction { target: t, .. },
                )
                | AppStep::TypeSecret { target: t, .. } => Some(t.as_str()),
                _ => None,
            }
        }
        let link = self.plane.and_then(|plane| plane.links.link(target));
        let mut inferred_app = batch.app.clone();
        let mut inferred_window = batch.window.clone();
        if inferred_app.is_none()
            && let Some(link) = &link
        {
            for step in &batch.steps {
                if let Some(target_ref) = step_target_ref(step)
                    && let Some((obs_app, obs_window)) =
                        link.resolve_observation_scope(self.bot, target_ref)
                {
                    inferred_app = Some(obs_app);
                    if inferred_window.is_none() {
                        inferred_window = obs_window;
                    }
                    break;
                }
            }
        }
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
            if let Some(refusal) = self.batch_step_refusal(target, Some(step.is_input())).await {
                return Ok(app_act_failure(
                    refusal,
                    format!("Completed {index}/{total} actions; the next action was refused"),
                ));
            }
            let targeted = step_target_ref(step);
            if let Some(target_ref) = targeted
                && let Some(link) = &link
                && let Some((obs_app, obs_window)) =
                    link.resolve_observation_scope(self.bot, target_ref)
            {
                inferred_app = Some(obs_app);
                if obs_window.is_some() {
                    inferred_window = obs_window;
                }
            }
            let (step_app, step_window) = if targeted.is_some() {
                (batch.app.clone(), batch.window.clone())
            } else {
                (inferred_app.clone(), inferred_window.clone())
            };
            let (result, kind) = match step {
                AppStep::Command(action) => (
                    self.run_action(
                        Some(target),
                        Action::Screen {
                            command: ScreenCommand::AppAct {
                                app: step_app,
                                window: step_window,
                                action: action.clone(),
                                authorized_app_id: None,
                                allow_foreground: false,
                                // Only the final command asks for a preview;
                                // earlier steps must not spend the daemon's
                                // per-window throttle or lose intermediate UX.
                                preview: index + 1 == total && !batch.observe,
                            },
                        },
                    )
                    .await,
                    app_action_kind(action),
                ),
                AppStep::TypeSecret {
                    target: control_ref,
                    entry,
                    field,
                } => (
                    self.execute_secret_screen_input(
                        Some(target),
                        Some(control_ref),
                        entry,
                        field.as_deref(),
                    )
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
            if let Some(refusal) = self.batch_step_refusal(target, Some(false)).await {
                return Ok(app_act_failure(
                    refusal,
                    format!("Completed {total}/{total} actions; the final observation was refused"),
                ));
            }
            let result = self
                .run_action_with_preview_state(
                    Some(target),
                    Action::Screen {
                        command: ScreenCommand::AppObserve {
                            app: inferred_app,
                            window: inferred_window,
                            query: None,
                            show_diff: false,
                            include_menus: false,
                            screenshot: false,
                            max_elements: None,
                            authorized_app_id: None,
                            preview: true,
                        },
                    },
                    None,
                    Some(neha::surface::WindowPreviewState::Acted),
                )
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
    pub(super) async fn browser_act(
        &self,
        batch: BrowserBatch,
        approved_http_origin: Option<&str>,
    ) -> Result<ActionResult, LoopError> {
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
            if let Some(refusal) = self
                .batch_step_refusal(self.computer, Some(step.is_input()))
                .await
            {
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
                    self.execute_browser_secret_fill(
                        target,
                        entry,
                        field.as_deref(),
                        approved_http_origin,
                    )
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
        approved_http_origin: Option<&str>,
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
        // Defense in depth: a payment card never receives an HTTP allowance,
        // even if a forged or stale approval carried one. An unreadable state
        // or missing entry is treated as a card (fail-closed).
        let is_card = self
            .state
            .read()
            .ok()
            .and_then(|state| {
                state
                    .vault_entry(entry)
                    .map(|view| view.template == Some(neha::vault::VaultTemplate::Card))
            })
            .unwrap_or(true);
        let (allow_http, expected_origin) = if is_card {
            (false, None)
        } else if let Some(origin) = approved_http_origin {
            (true, Some(origin.to_owned()))
        } else {
            (false, None)
        };
        let command = ScreenCommand::BrowserAct {
            action: neha_computer::BrowserAction::FillSecret {
                target: target.to_owned(),
                text: value.clone(),
                allow_http,
                expected_origin,
            },
        };
        // Both owners are `SecretText`: the action's copy, the scrubber copy,
        // every wire copy, and the copy in the daemon frame clear on drop even
        // when an early refusal or cancellation returns before delivery.
        self.run_action_inner(None, Action::Screen { command }, Some((entry, value)))
            .await
    }

    /// Refuses the next step of a batch when the Space, the run, the Grant, or
    /// the screen no longer allows it, recording the reason a resumed run stands
    /// aside for. `screen_input` names whether the step sends input.
    async fn batch_step_refusal(
        &self,
        target: Id,
        screen_input: Option<bool>,
    ) -> Option<ActionResult> {
        // Hosted Compute can revoke the Computer between two steps of one
        // batch. The remaining commands and the trailing picture must not run
        // on a Worker that is going away.
        if let Some(reason) = self.draining_denial(target) {
            return Some(ActionResult::failed(reason));
        }
        if let Some(reason) = self.grant_denial(target) {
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
        if target == self.computer {
            if let Some(reason) = self.yield_point(screen_input).await {
                if let Ok(mut aside) = self.standing_aside.lock() {
                    *aside = Some(reason);
                }
                return Some(ActionResult::failed(
                    "the screen changed hands before the action ran",
                ));
            }
        } else if let Err(reason) = self.granted_screen_check(target, false).await {
            return Some(ActionResult::failed(reason));
        }

        None
    }
}

impl RedactingRuntime<'_> {
    /// Runs one Computer action, binding the target Computer on first use.
    ///
    /// An action that names no Computer runs on the Run's Home Computer, which
    /// is already bound. A Computer Grant's first action binds its own runtime:
    /// a Local Computer must be online, and a Hosted Computer is woken through
    /// Hosted Compute under the same billing admission a Run start uses.
    /// Resolves one Vault secret field and dispatches blind typing to a Hosted
    /// Screen (`target_ref = None`) or Local app control (`target_ref = Some`).
    pub(super) async fn execute_secret_screen_input(
        &self,
        target: Option<Id>,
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
            Some(target_ref) => ScreenCommand::AppTypeSecret {
                target: target_ref.to_owned(),
                text: value.clone(),
                authorized_app_id: None,
            },
            None => ScreenCommand::TypeSecret {
                text: value.clone(),
            },
        };
        self.run_action_inner(target, Action::Screen { command }, Some((entry, value)))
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
}
