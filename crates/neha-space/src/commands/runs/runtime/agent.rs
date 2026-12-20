//! The trait adapters that hand a Run to this runtime and the Handoff tool.

use super::*;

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
