//! The trait adapters that hand a Run to this runtime and the Handoff tool.

use super::redaction::{
    ViewCardScrubContext, scrub_task_status_card_for_run, scrub_view_card_for_run,
    scrub_widget_for_run, verify_deferred_wake_reason_for_run,
};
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
    let runtime = log.plane.runtime.clone();
    let token = {
        let state = log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
        let mut runtime = runtime
            .lock()
            .map_err(|_| LoopError::Record("the runtime state is locked".to_owned()))?;
        runtime
            .issue_run_token_for(
                &state,
                log.bot,
                log.chat,
                log.run,
                log.acting,
                None,
                Duration::from_secs(60),
            )
            .ok_or_else(|| LoopError::Record("the run is no longer active".to_owned()))?
            .binding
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
        log.automation().limits.max_thread_handoffs,
    )
    .await
    .map(|outcome| {
        let mut result = outcome.result;
        result["note"] = json!(HANDOFF_NOTE);
        (target, result)
    })
    .map_err(|error| LoopError::Record(error.to_string()))
}

/// Resolves a structured Task write's target and live external taint.
async fn resolve_task_write(
    log: &RunLog<'_>,
    group: Option<Id>,
) -> Result<(neha_record::state::WritableTarget, bool), String> {
    let state = log
        .state()
        .read()
        .map_err(|_| "the Space state is locked".to_owned())?;
    let run = state
        .runs
        .get(&log.run)
        .ok_or_else(|| "the run is gone".to_owned())?;
    let target = neha_record::state::resolve_writable_target_container(&state, run, group)
        .map_err(str::to_owned)?;
    Ok((
        target,
        neha_record::state::taint::run_external_tainted_hot(&state, log.run),
    ))
}

/// Checks the one-time approval a cross-container Task write needs.
///
/// A shared target always needs a matching allowed card. A tainted solo target
/// needs a matching card when one exists, while an Auto review Allow leaves no
/// card; a missing shared card (for example a solo container turned shared
/// after planning) fails closed.
async fn verify_task_write_approval(
    log: &RunLog<'_>,
    action: Id,
    tool: &str,
    expected: &neha_loop::tools::TaskCall,
    target: neha_record::state::WritableTarget,
    external_taint: bool,
) -> Result<bool, String> {
    crate::commands::task_write_approval(
        log.store(),
        log.run,
        action,
        tool,
        expected,
        target.cross_container,
        target.is_shared,
        external_taint,
    )
    .await
    .map_err(|error| error.to_string())
}

/// Runs one `task_attach` call, including its cross-container approval check
/// and the clickable Task Card posted back into the source 1:1 Chat.
#[allow(clippy::too_many_arguments)]
async fn attach_task_from_bot(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    groups: &GroupLocks,
    action: Id,
    group: Option<Id>,
    thread: Option<Id>,
    title: Option<String>,
    initial_state: Option<neha::record::TaskState>,
    tags: Vec<String>,
    needs: Vec<Id>,
    assignee: Option<Id>,
) -> Result<(Value, Vec<Id>), String> {
    let (target, external_taint) = resolve_task_write(log, group).await?;
    if !target.cross_container {
        if let Some(requested_thread) = thread {
            let current = {
                let state = log
                    .state()
                    .read()
                    .map_err(|_| "the Space state is locked".to_owned())?;
                state.runs.get(&log.run).and_then(|run| run.thread_id)
            };
            if current != Some(requested_thread) {
                return Err("In a Group or Board, task_attach attaches to the current Thread; omit `thread`.".to_owned());
            }
        }
    } else if thread.is_none() {
        return Err(
            "In a 1:1 Chat, task_attach needs both `group` and `thread` (call `group_read` to list Threads)."
                .to_owned(),
        );
    }
    let current_call = neha_loop::tools::TaskCall::Attach {
        group,
        thread,
        title: title.clone(),
        state: initial_state,
        tags: tags.clone(),
        needs: needs.clone(),
        assignee,
    };
    let approved_for_shared = verify_task_write_approval(
        log,
        action,
        neha_loop::tools::TASK_ATTACH,
        &current_call,
        target,
        external_taint,
    )
    .await?;
    let card_title = if target.cross_container {
        let preview = if title.is_none() {
            match thread {
                Some(thread) => log
                    .store()
                    .reader()
                    .message_by_id(thread)
                    .await
                    .ok()
                    .flatten()
                    .filter(|message| message.chat == target.container)
                    .map(|message| message.text)
                    .unwrap_or_default(),
                None => String::new(),
            }
        } else {
            String::new()
        };
        Some(neha::record::fallback_task_card_title(
            title.as_deref(),
            &preview,
        ))
    } else {
        None
    };
    let write = crate::commands::BoardWrite {
        store: log.store(),
        state: log.state(),
        groups,
        runs: log.runs(),
        plane,
    };
    let run = crate::commands::BoardRun {
        bot: log.bot,
        run: log.run,
        acting: log.acting,
    };
    let explicit_thread = target.cross_container.then_some(thread).flatten();
    let source_chat = target.cross_container.then_some(log.chat);
    let (mut value, queued) = crate::commands::attach_from_bot(
        write,
        run,
        target.container,
        action,
        explicit_thread,
        source_chat,
        approved_for_shared,
        title,
        initial_state,
        tags,
        needs,
        assignee,
    )
    .await
    .map_err(|error| error.to_string())?;
    if target.cross_container && value.get("existing").and_then(Value::as_bool) != Some(true) {
        let task_id = value
            .get("task")
            .and_then(Value::as_str)
            .and_then(|raw| raw.parse::<Id>().ok())
            .ok_or_else(|| "task_attach result missing task id".to_owned())?;
        let thread_id =
            explicit_thread.ok_or_else(|| "task_attach result missing thread id".to_owned())?;
        let final_state: neha::record::TaskState = value
            .get("state")
            .cloned()
            .and_then(|raw| serde_json::from_value(raw).ok())
            .unwrap_or(neha::record::TaskState::Ready);
        let core = plane.core();
        let card_message = super::self_containers::post_task_ref_card(
            &core,
            log,
            b"cross-task-attach-card",
            action,
            task_id,
            target.container,
            thread_id,
            card_title.unwrap_or_else(|| "Task".to_owned()),
            final_state,
        )
        .await
        .map_err(|error| error.to_string())?;
        value["card_message"] = json!(card_message);
    }
    Ok((value, queued))
}

/// Runs one `task_set_state` call, including its cross-container approval check.
#[allow(clippy::too_many_arguments)]
async fn set_task_state_from_bot(
    plane: &CommandPlane,
    log: &RunLog<'_>,
    groups: &GroupLocks,
    action: Id,
    group: Option<Id>,
    task: Id,
    state: Option<neha::record::TaskState>,
    title: Option<String>,
    assignee: Option<Id>,
    reason: Option<String>,
) -> Result<(Value, Vec<Id>), String> {
    let (target, external_taint) = resolve_task_write(log, group).await?;
    let current_call = neha_loop::tools::TaskCall::SetState {
        group,
        task,
        state,
        title: title.clone(),
        assignee,
        reason: reason.clone(),
    };
    let approved_for_shared = verify_task_write_approval(
        log,
        action,
        neha_loop::tools::TASK_SET_STATE,
        &current_call,
        target,
        external_taint,
    )
    .await?;
    let write = crate::commands::BoardWrite {
        store: log.store(),
        state: log.state(),
        groups,
        runs: log.runs(),
        plane,
    };
    let run = crate::commands::BoardRun {
        bot: log.bot,
        run: log.run,
        acting: log.acting,
    };
    crate::commands::set_state_from_bot(
        write,
        run,
        target.container,
        action,
        approved_for_shared,
        task,
        state,
        title,
        assignee,
        reason,
    )
    .await
    .map_err(|error| error.to_string())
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

    fn take_pictures(&self) -> Vec<neha_computer::Picture> {
        let mut pictures = Vec::new();
        if let Some(picture) = self
            .mcp_picture
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
        {
            pictures.push(picture);
        }
        let target = self.last.lock().ok().and_then(|last| *last);
        match target {
            Some(computer) if computer != self.computer => {
                if let Some(runtime) = self.granted.lock().ok().and_then(|granted| {
                    granted
                        .get(&computer)
                        .map(|(_, runtime)| Arc::clone(runtime))
                }) {
                    pictures.extend(runtime.take_pictures());
                }
            }
            _ => pictures.extend(self.inner.take_pictures()),
        }
        pictures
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
        self.state.read().is_ok_and(|state| {
            state.run_handed_off_without_later_steer(self.run)
                || state.run_presented_view_card(self.run)
        })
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
        self.serve_on_approved(computer, None, action, call)
    }

    #[allow(clippy::manual_async_fn)]
    fn serve_on_approved(
        &self,
        computer: Option<Id>,
        approved_http_origin: Option<&str>,
        action: Id,
        call: SpaceCall,
    ) -> impl std::future::Future<Output = Result<ActionResult, LoopError>> + Send {
        async move {
            let target = computer.unwrap_or(self.computer);
            match call {
                SpaceCall::ListComputers => Ok(self.list_computers()),
                SpaceCall::WebSearch { query } => Ok(self.web_search_call(&query).await),
                SpaceCall::WebFetch {
                    url,
                    offset,
                    max_chars,
                } => Ok(self.web_fetch_call(&url, offset, max_chars).await),
                SpaceCall::TransferFile(call) => self.transfer_file(computer, action, &call).await,
                SpaceCall::Skill { name, reference } => {
                    Ok(match self.skill_text(&name, reference.as_deref()).await {
                        Ok(body) => ActionResult::succeeded(ToolOutput::full(body)),
                        Err(error) => ActionResult::failed(error),
                    })
                }
                SpaceCall::Mcp { name, arguments }
                | SpaceCall::InvokeMcp(neha_loop::tools::CallMcpToolCall {
                    tool: name,
                    arguments,
                }) => {
                    if let Some(tool) = self
                        .mcp
                        .resolve_mcp_target(&name)
                        .filter(|tool| tool.computer.is_some())
                        .cloned()
                    {
                        Ok(Box::pin(self.computer_mcp_call(action, &tool, &arguments)).await)
                    } else {
                        let model_name = self
                            .mcp
                            .resolve_mcp_target(&name)
                            .map(|tool| tool.model_name.clone())
                            .unwrap_or(name);
                        Ok(Box::pin(self.mcp_call(action, &model_name, &arguments)).await)
                    }
                }
                SpaceCall::ScreenAct(batch) => self.screen_act(batch).await,
                SpaceCall::AppAct(batch) => self.app_act(computer, batch).await,
                SpaceCall::BrowserAct(batch) => self.browser_act(batch, approved_http_origin).await,
                SpaceCall::AppTypeSecret {
                    target: control,
                    entry,
                    field,
                } => Ok(self
                    .execute_secret_screen_input(computer, Some(&control), &entry, field.as_deref())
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
                        neha_loop::tools::TaskCall::List {
                            group,
                            activity,
                            mine_only,
                            states,
                            completed_since_hours,
                            limit,
                        } => {
                            let cross_container = {
                                let state = match self.state.read() {
                                    Ok(state) => state,
                                    Err(_) => {
                                        return Ok(ActionResult::failed("state lock".to_owned()));
                                    }
                                };
                                let Some(run) = state.runs.get(&log.run) else {
                                    return Ok(ActionResult::failed("the run is gone".to_owned()));
                                };
                                group.is_none()
                                    && !state.is_threaded_container(run.chat)
                                    && neha_record::state::cross_container_read_allowed(
                                        &state, log.bot, log.acting, run.chat, run,
                                    )
                            };
                            if cross_container {
                                let value = match crate::commands::list_from_bot_cross_container(
                                    log.store(),
                                    self.state,
                                    log.acting,
                                    log.bot,
                                    activity,
                                    mine_only,
                                    &states,
                                    completed_since_hours,
                                    limit,
                                )
                                .await
                                {
                                    Ok(value) => value,
                                    Err(error) => {
                                        return Ok(ActionResult::failed(error.to_string()));
                                    }
                                };
                                let still = {
                                    match self.state.read() {
                                        Ok(state) => state.runs.get(&log.run).is_some_and(|run| {
                                            !state.is_threaded_container(run.chat)
                                                && neha_record::state::cross_container_read_allowed(
                                                    &state, log.bot, log.acting, run.chat, run,
                                                )
                                        }),
                                        Err(_) => false,
                                    }
                                };
                                if !still {
                                    return Ok(ActionResult::failed(
                                        neha_record::state::NO_SUCH_READABLE_CONTAINER.to_owned(),
                                    ));
                                }
                                return Ok(ActionResult::succeeded(ToolOutput::full(
                                    serde_json::to_string(&value)
                                        .unwrap_or_else(|_| "{}".to_owned()),
                                )));
                            }
                            let target = {
                                let state = match self.state.read() {
                                    Ok(state) => state,
                                    Err(_) => {
                                        return Ok(ActionResult::failed("state lock".to_owned()));
                                    }
                                };
                                let Some(run) = state.runs.get(&log.run) else {
                                    return Ok(ActionResult::failed("the run is gone".to_owned()));
                                };
                                match neha_record::state::resolve_readable_target_container(
                                    &state, run, group, false,
                                ) {
                                    Ok(target) => target,
                                    Err(refusal) => {
                                        return Ok(ActionResult::failed(refusal.to_owned()));
                                    }
                                }
                            };
                            match crate::commands::list_from_bot(
                                log.store(),
                                self.state,
                                target,
                                log.acting,
                                log.bot,
                                activity,
                                mine_only,
                                &states,
                                completed_since_hours,
                                limit,
                            )
                            .await
                            {
                                Ok(value) => {
                                    let still = {
                                        match self.state.read() {
                                            Ok(state) => {
                                                match state.runs.get(&log.run).map(|run| {
                                                    neha_record::state::resolve_readable_target_container(
                                                        &state, run, group, false,
                                                    )
                                                }) {
                                                    Some(Ok(current)) if current == target => true,
                                                    Some(Err(refusal)) => {
                                                        return Ok(ActionResult::failed(
                                                            refusal.to_owned(),
                                                        ));
                                                    }
                                                    _ => false,
                                                }
                                            }
                                            Err(_) => false,
                                        }
                                    };
                                    if !still {
                                        return Ok(ActionResult::failed(
                                            neha_record::state::NO_SUCH_READABLE_CONTAINER
                                                .to_owned(),
                                        ));
                                    }
                                    Ok(ActionResult::succeeded(ToolOutput::full(
                                        serde_json::to_string(&value)
                                            .unwrap_or_else(|_| "{}".to_owned()),
                                    )))
                                }
                                Err(error) => Ok(ActionResult::failed(error.to_string())),
                            }
                        }
                        neha_loop::tools::TaskCall::Attach {
                            group,
                            thread,
                            title,
                            state,
                            tags,
                            needs,
                            assignee,
                        } => {
                            let Some(plane) = self.plane else {
                                return Ok(ActionResult::failed(
                                    "the Space has no command plane".to_owned(),
                                ));
                            };
                            match attach_task_from_bot(
                                plane,
                                log,
                                self.groups,
                                action,
                                group,
                                thread,
                                title,
                                state,
                                tags,
                                needs,
                                assignee,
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
                                Err(error) => Ok(ActionResult::failed(error)),
                            }
                        }
                        neha_loop::tools::TaskCall::SetState {
                            group,
                            task,
                            state,
                            title,
                            assignee,
                            reason,
                        } => {
                            let Some(plane) = self.plane else {
                                return Ok(ActionResult::failed(
                                    "the Space has no command plane".to_owned(),
                                ));
                            };
                            match set_task_state_from_bot(
                                plane,
                                log,
                                self.groups,
                                action,
                                group,
                                task,
                                state,
                                title,
                                assignee,
                                reason,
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
                                Err(error) => Ok(ActionResult::failed(error)),
                            }
                        }
                        neha_loop::tools::TaskCall::Create { .. }
                        | neha_loop::tools::TaskCall::Complete { .. }
                        | neha_loop::tools::TaskCall::Plan { .. } => {
                            let Some(plane) = self.plane else {
                                return Ok(ActionResult::failed(
                                    "the Space has no command plane".to_owned(),
                                ));
                            };
                            let write = crate::commands::BoardWrite {
                                store: log.store(),
                                state: log.state(),
                                groups: self.groups,
                                runs: log.runs(),
                                plane,
                            };
                            let run = crate::commands::BoardRun {
                                bot: log.bot,
                                run: log.run,
                                acting: log.acting,
                            };
                            let created = match call {
                                neha_loop::tools::TaskCall::Create {
                                    title,
                                    text,
                                    state,
                                    start_run,
                                    tags,
                                    needs,
                                    assignee,
                                } => {
                                    crate::commands::create_from_bot(
                                        write, run, log.chat, title, text, state, start_run, tags,
                                        needs, assignee,
                                    )
                                    .await
                                }
                                neha_loop::tools::TaskCall::Complete { task, summary } => {
                                    crate::commands::complete_from_bot(
                                        write, run, log.chat, task, summary,
                                    )
                                    .await
                                }
                                neha_loop::tools::TaskCall::Plan { call, title, tasks } => {
                                    crate::commands::plan_from_bot(
                                        write, run, log.chat, &call, action, title, tasks,
                                    )
                                    .await
                                }
                                _ => unreachable!(
                                    "only the create/complete/plan calls reach this arm"
                                ),
                            };
                            match created {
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
                                log.chat,
                                task,
                                target,
                                reason,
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
                    }
                }
                SpaceCall::Automation(call) => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed(
                            "the Automation run is gone".to_owned(),
                        ));
                    };
                    match Box::pin(crate::commands::automation::tool(log, action, call)).await {
                        Ok(value) => Ok(ActionResult::succeeded(ToolOutput::full(
                            serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()),
                        ))),
                        Err(error) => Ok(ActionResult::failed(error.to_string())),
                    }
                }
                SpaceCall::ScheduleWake(call) => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed("the active Run is gone".to_owned()));
                    };
                    let Some(plane) = &self.plane else {
                        return Ok(ActionResult::failed("the command plane is gone".to_owned()));
                    };
                    let call = match call {
                        neha_loop::tools::ScheduleWakeCall::Schedule {
                            delay_seconds,
                            reason,
                        } => {
                            let ctx = match self.view_card_scrub_context(log.chat) {
                                Ok(ctx) => ctx,
                                Err(error) => return Ok(ActionResult::failed(error)),
                            };
                            match verify_deferred_wake_reason_for_run(ctx, &reason).await {
                                Ok(verified) => neha_loop::tools::ScheduleWakeCall::Schedule {
                                    delay_seconds,
                                    reason: verified,
                                },
                                Err(error) => return Ok(ActionResult::failed(error)),
                            }
                        }
                        neha_loop::tools::ScheduleWakeCall::Cancel => {
                            neha_loop::tools::ScheduleWakeCall::Cancel
                        }
                    };
                    match Box::pin(crate::commands::deferred_wake::tool(plane, log, call)).await {
                        Ok(value) => Ok(ActionResult::succeeded(ToolOutput::full(
                            serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()),
                        ))),
                        Err(error) => Ok(ActionResult::failed(error)),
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
                    match Box::pin(crate::commands::management::tool(plane, log, action, call))
                        .await
                    {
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
                    match Box::pin(crate::commands::management::present_action(
                        plane, log, action, arguments,
                    ))
                    .await
                    {
                        Ok(value) => Ok(ActionResult::succeeded(ToolOutput::full(
                            serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()),
                        ))),
                        Err(error) => Ok(ActionResult::failed(error.to_string())),
                    }
                }
                SpaceCall::PresentCard(arguments) => {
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
                    Ok(Box::pin(self.present_view_card(plane, log, action, arguments)).await)
                }
                SpaceCall::PresentTaskStatus(arguments) => {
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
                    Ok(Box::pin(self.present_task_status(plane, log, action, arguments)).await)
                }
                SpaceCall::PresentWidget(arguments) => {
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
                    Ok(Box::pin(self.present_widget_card(plane, log, action, arguments)).await)
                }
                SpaceCall::BotTemplateInspect => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed(
                            "the Space template run is gone".to_owned(),
                        ));
                    };
                    Ok(self.bot_template_inspect(log).await)
                }
                SpaceCall::BotTemplateStage {
                    template,
                    excluded_notes,
                    excluded_plugins,
                } => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed(
                            "the Space template run is gone".to_owned(),
                        ));
                    };
                    Ok(self
                        .bot_template_stage(log, action, template, excluded_notes, excluded_plugins)
                        .await)
                }
                SpaceCall::SkillSave(call) => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed(
                            "the Space Skill run is gone".to_owned(),
                        ));
                    };
                    Ok(self.skill_save(log, action, call).await)
                }
                SpaceCall::SelfContainer(call) => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed(
                            "the Space container run is gone".to_owned(),
                        ));
                    };
                    let Some(plane) = &self.plane else {
                        return Ok(ActionResult::failed(
                            "the Space container command plane is gone".to_owned(),
                        ));
                    };
                    match super::self_containers::execute(plane, log, action, call).await {
                        Ok(value) => Ok(ActionResult::succeeded(ToolOutput::full(
                            serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()),
                        ))),
                        Err(error) => Ok(ActionResult::failed(error.to_string())),
                    }
                }
                // Asking the User to take control records nothing here: the
                // run ends standing aside and the wait is recorded once, with
                // the step's other results, by the loop's end.
                SpaceCall::ControlRequest { reason } => {
                    if let Some(denial) = self.control_request_denial().await {
                        return Ok(ActionResult::failed(denial));
                    }
                    if let Ok(mut aside) = self.standing_aside.lock() {
                        *aside = Some(Yield::ControlRequest { reason });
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
                    // The script runs as a Shell-class action, so a lazy
                    // Computer binds before the Vault use is recorded and an
                    // offline one fails visibly instead of recording a use.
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
                    // reconnect here determines the runtime the script will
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
                    // Bind a lazy channel before the Vault use is audited,
                    // so an offline Computer fails before `neha.vault.used`
                    // is recorded.
                    if !selection.entries.is_empty()
                        && let Err(error) = runtime.bind().await
                    {
                        return Ok(ActionResult::failed(error));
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

    fn targets_home_screen(&self, tool: &str, arguments: &serde_json::Value) -> bool {
        if !neha::tool::is_app_tool(tool) {
            return true;
        }
        let Ok(state) = self.state.read() else {
            return true;
        };
        // On a Hosted or SSH Home Computer, `app_*` tools never touch Home's
        // screen (even if target resolution later refuses an ambiguous call).
        if state
            .computers
            .get(&self.computer)
            .is_some_and(|view| view.kind != "local")
        {
            return false;
        }
        let Some(run) = state.runs.get(&self.run) else {
            return true;
        };
        let Some(bot) = state.bots.get(&self.bot) else {
            return true;
        };
        let Some(log) = self.log.as_ref() else {
            return true;
        };
        neha_bot::computer_access::resolve_call_target(
            &state,
            run,
            bot,
            tool,
            arguments,
            log.links(),
        )
        .is_ok_and(|target| target == self.computer)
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

/// The most declarative view Cards one Run may present.
const MAX_VIEW_CARDS_PER_RUN: usize = 2;

impl RedactingRuntime<'_> {
    /// Builds the shared redaction context for Cards, Widgets, and deferred
    /// wake reasons, snapshotting granted Computers and local pinned
    /// workspaces before taking `state` so the two locks are never held
    /// simultaneously.
    fn view_card_scrub_context(&self, chat: Id) -> Result<ViewCardScrubContext<'_>, String> {
        let (extra_computers, pinned_candidates) = {
            let Ok(granted) = self.granted.lock() else {
                return Err("granted computer lock".to_owned());
            };
            let mut computers = Vec::with_capacity(granted.len());
            let mut candidates = Vec::with_capacity(granted.len() + 1);
            if let Some(pinned) = self.inner.pinned_workspace() {
                candidates.push((self.computer, pinned));
            }
            for (&computer, (_, runtime)) in granted.iter() {
                computers.push(computer);
                if let Some(pinned) = runtime.pinned_workspace() {
                    candidates.push((computer, pinned));
                }
            }
            (computers, candidates)
        };
        let extra_prefixes = {
            let Ok(state) = self.state.read() else {
                return Err("the Space state is locked".to_owned());
            };
            let shared_container = state.is_threaded_container(chat);
            pinned_candidates
                .into_iter()
                .filter_map(|(computer, pinned)| {
                    let hide = state.computers.get(&computer).is_none_or(|comp| {
                        comp.kind == "local" && (comp.owner != self.acting || shared_container)
                    });
                    hide.then_some(pinned)
                })
                .collect()
        };
        Ok(ViewCardScrubContext {
            state: self.state,
            store: self.store,
            secrets: self.secrets,
            plane: self.plane,
            run_secret: self.secret.as_deref(),
            computer: self.computer,
            extra_computers,
            extra_prefixes,
            bot: self.bot,
            acting: self.acting,
            run: self.run,
        })
    }

    /// Stages one validated, secret-scrubbed declarative view Card for this Run.
    ///
    /// Available to every non-Subagent Bot across Chats, Groups, and Boards;
    /// fails closed if the Run's Vault scrubber cannot open exposed entries,
    /// scrubs every text field, refuses residual or base64-smuggled secrets,
    /// and caps each Run at [`MAX_VIEW_CARDS_PER_RUN`] view Cards.
    async fn present_view_card(
        &self,
        plane: &CommandPlane,
        log: &RunLog<'_>,
        action: Id,
        arguments: neha::record::ViewCardInput,
    ) -> ActionResult {
        let (run_seq, run_thread, run_automation) = {
            let Ok(state) = plane.state.read() else {
                return ActionResult::failed("the Space state is locked".to_owned());
            };
            let Some(run) = state.runs.get(&log.run) else {
                return ActionResult::failed("the run is gone".to_owned());
            };
            if run.subagent.is_some() {
                return ActionResult::failed("a Subagent cannot present a Card".to_owned());
            }
            if run.bot != log.bot || run.acting != log.acting {
                return ActionResult::failed(
                    "this Run cannot present a Card for another Bot or User".to_owned(),
                );
            }
            let thread = state
                .is_threaded_container(log.chat)
                .then(|| state.run_thread_id(run))
                .flatten();
            (run.seq, thread, state.automation_of(run))
        };
        let scrub_ctx = match self.view_card_scrub_context(log.chat) {
            Ok(ctx) => ctx,
            Err(error) => return ActionResult::failed(error),
        };
        let input = match scrub_view_card_for_run(scrub_ctx, arguments).await {
            Ok(scrubbed) => scrubbed,
            Err(error) => return ActionResult::failed(error),
        };
        // Every embedded image must be a safe raster File of this Conversation.
        // `files_in_scope` checks the Conversation's `file_scopes`, so a deleted
        // File or one owned by another Chat, Group, or Board is refused with
        // the same fixed error as a missing identifier and reveals nothing
        // about its existence elsewhere.
        let image_ids = input.image_ids();
        if !image_ids.is_empty() {
            let files = match plane
                .store
                .reader()
                .files_in_scope(log.chat, image_ids.clone())
                .await
            {
                Ok(files) => files,
                Err(_) => {
                    return ActionResult::failed(
                        "the Space could not verify the view Card's image files".to_owned(),
                    );
                }
            };
            for file_id in &image_ids {
                let Some(file) = files.get(file_id) else {
                    return ActionResult::failed(
                        "referenced image file was not found in this conversation".to_owned(),
                    );
                };
                if !neha::file::is_safe_raster_image_media_type(&file.media_type) {
                    return ActionResult::failed(
                        "a view Card image must be a PNG, JPEG, WebP, or GIF file; upload it \
                         with a matching .png, .jpg, .webp, or .gif extension"
                            .to_owned(),
                    );
                }
            }
        }
        let scrubbed_json = match serde_json::to_value(&input) {
            Ok(value) => value,
            Err(error) => return ActionResult::failed(error.to_string()),
        };
        let card = neha::record::CardData {
            kind: neha::record::VIEW_CARD_KIND.to_owned(),
            file: None,
            input: Some(scrubbed_json),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        if let Err(error) = card.validate() {
            return ActionResult::failed(error.to_string());
        }

        let recorded = match recorded_cards_of_kind(
            plane,
            log.chat,
            run_thread,
            log.run,
            run_seq,
            neha::record::VIEW_CARD_KIND,
        )
        .await
        {
            Ok(count) => count,
            Err(error) => return ActionResult::failed(error),
        };
        let draft = neha_record::conversation::drafts::MessageDraft::bot_card(
            log.bot,
            log.acting,
            log.chat,
            Id::new(),
            String::new(),
            Some(log.run),
            card,
        )
        .automation(run_automation)
        .into_draft();
        let Ok(mut cards) = log.cards.lock() else {
            return ActionResult::failed("card lock".to_owned());
        };
        let staged = cards
            .values()
            .flatten()
            .filter(|entry| {
                entry.kind == neha::record::EventKind::MessageAdded
                    && entry
                        .data
                        .get("card")
                        .and_then(|card| card.get("kind"))
                        .and_then(Value::as_str)
                        == Some(neha::record::VIEW_CARD_KIND)
            })
            .count();
        if recorded.saturating_add(staged) >= MAX_VIEW_CARDS_PER_RUN {
            return ActionResult::failed(
                "at most two view cards may be presented in one Run".to_owned(),
            );
        }
        cards.insert(action, vec![draft]);
        ActionResult::succeeded(ToolOutput::full(
            r#"{"presented":true,"note":"The Card is now on screen. Do not repeat its details in your text reply; add at most one short line of context or follow-up, or end your turn."}"#,
        ))
    }

    /// Stages one validated, secret-scrubbed Task Status Card for this Run.
    ///
    /// Enforces the v5 red lines (no Subagent, no self-ref, no read-only card
    /// while a native wait is pending, no unreadable or non-five-state detail
    /// target, no single simple item, state-dependent failure/next-step rules)
    /// and caps each Run at two Cards and at most one `detail` Card.
    async fn present_task_status(
        &self,
        plane: &CommandPlane,
        log: &RunLog<'_>,
        action: Id,
        call: neha_loop::tools::PresentTaskStatusCall,
    ) -> ActionResult {
        const MAX_TASK_STATUS_CARDS_PER_RUN: usize = 2;
        let (run_seq, run_thread, run_automation) = {
            let Ok(state) = plane.state.read() else {
                return ActionResult::failed("the Space state is locked".to_owned());
            };
            let Some(run) = state.runs.get(&log.run) else {
                return ActionResult::failed("the run is gone".to_owned());
            };
            if run.subagent.is_some() {
                return ActionResult::failed(
                    "a Subagent cannot present a Task Status Card".to_owned(),
                );
            }
            if run.bot != log.bot || run.acting != log.acting {
                return ActionResult::failed(
                    "this Run cannot present a Task Status Card for another Bot or User".to_owned(),
                );
            }
            let thread = state
                .is_threaded_container(log.chat)
                .then(|| state.run_thread(run));
            (run.seq, thread, state.automation_of(run))
        };
        let kind = call.card_kind();
        let is_detail = matches!(call, neha_loop::tools::PresentTaskStatusCall::Detail { .. });
        let recorded_total = {
            let Ok(state) = plane.state.read() else {
                return ActionResult::failed("the Space state is locked".to_owned());
            };
            state
                .runs
                .get(&log.run)
                .map(|run| {
                    run.actions
                        .iter()
                        .filter(|action| {
                            action.tool == neha_loop::tools::PRESENT_TASK_STATUS
                                && action.status == neha::record::ActionStatus::Succeeded
                        })
                        .count()
                })
                .unwrap_or(0)
        };
        let recorded_detail = if is_detail {
            match recorded_cards_of_kind(
                plane,
                log.chat,
                run_thread,
                log.run,
                run_seq,
                neha::record::TASK_DETAIL_CARD_KIND,
            )
            .await
            {
                Ok(count) => count,
                Err(error) => return ActionResult::failed(error),
            }
        } else {
            0
        };
        let (staged_total, staged_detail) = {
            let Ok(cards) = log.cards.lock() else {
                return ActionResult::failed("card lock".to_owned());
            };
            let mut total = 0usize;
            let mut detail = 0usize;
            for entry in cards.values().flatten() {
                if entry.kind != neha::record::EventKind::MessageAdded {
                    continue;
                }
                let Some(card_kind) = entry
                    .data
                    .get("card")
                    .and_then(|card| card.get("kind"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                if matches!(
                    card_kind,
                    neha::record::TASK_CARD_KIND
                        | neha::record::TASK_LIST_CARD_KIND
                        | neha::record::TASK_DETAIL_CARD_KIND
                ) {
                    total += 1;
                    if card_kind == neha::record::TASK_DETAIL_CARD_KIND {
                        detail += 1;
                    }
                }
            }
            (total, detail)
        };
        if recorded_total.saturating_add(staged_total) >= MAX_TASK_STATUS_CARDS_PER_RUN {
            return ActionResult::failed(
                "at most two Task Status Cards may be presented in one Run".to_owned(),
            );
        }
        if is_detail && recorded_detail.saturating_add(staged_detail) >= 1 {
            return ActionResult::failed(
                "at most one Task Status Card detail may be presented in one Run".to_owned(),
            );
        }

        let input = match call {
            neha_loop::tools::PresentTaskStatusCall::Ref { task: task_id } => {
                let target = match plane.store.reader().task_by_id(task_id).await {
                    Ok(Some(task)) => task,
                    Ok(None) => {
                        return ActionResult::failed("no such readable Task".to_owned());
                    }
                    Err(_) => {
                        return ActionResult::failed("the record could not be read".to_owned());
                    }
                };
                {
                    let Ok(state) = plane.state.read() else {
                        return ActionResult::failed("the Space state is locked".to_owned());
                    };
                    let Some(run) = state.runs.get(&log.run) else {
                        return ActionResult::failed("the run is gone".to_owned());
                    };
                    if neha_record::state::resolve_readable_target_container(
                        &state,
                        run,
                        Some(target.group),
                        false,
                    )
                    .is_err()
                    {
                        return ActionResult::failed("no such readable Task".to_owned());
                    }
                    if state.is_threaded_container(log.chat)
                        && state.run_thread(run) == target.thread
                    {
                        return ActionResult::failed(
                            "you are already in this Task's Thread; reply in text or use mode=detail for multi-item status"
                                .to_owned(),
                        );
                    }
                }
                match crate::commands::task_status::thread_activity(
                    &plane.store,
                    &plane.state,
                    target.group,
                    target.thread,
                )
                .await
                {
                    Ok(neha::surface::LiveActivity::Waiting) => {
                        return ActionResult::failed(
                            "this Task is waiting on an active interactive wait card; do not send a read-only ref card for a pending wait"
                                .to_owned(),
                        );
                    }
                    Ok(_) => {}
                    Err(_) => {
                        return ActionResult::failed("the record could not be read".to_owned());
                    }
                }
                let preview = if target
                    .title
                    .as_deref()
                    .is_some_and(|title| !title.trim().is_empty())
                {
                    String::new()
                } else {
                    match plane.store.reader().threads_by_ids(&[target.thread]).await {
                        Ok(snapshots) => snapshots
                            .into_iter()
                            .find(|snapshot| snapshot.thread.chat == target.group)
                            .map(|snapshot| {
                                neha::entity_ref::sanitize_display_text(
                                    &snapshot.thread.preview,
                                    120,
                                )
                            })
                            .unwrap_or_default(),
                        Err(_) => String::new(),
                    }
                };
                let title = neha::record::fallback_task_card_title(
                    target
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|title| !title.is_empty()),
                    &preview,
                );
                let reference = neha::record::TaskCardReference {
                    task: target.task,
                    group: target.group,
                    thread: target.thread,
                    title,
                    state: target.state,
                };
                match serde_json::to_value(reference) {
                    Ok(value) => value,
                    Err(error) => return ActionResult::failed(error.to_string()),
                }
            }
            neha_loop::tools::PresentTaskStatusCall::List {
                title,
                items,
                preserve_order,
                total_count,
                summary_bar,
            } => {
                let mut task_ids: Vec<Id> = Vec::new();
                let mut thread_pairs: Vec<(Id, Id)> = Vec::new();
                for item in &items {
                    if let Some(task) = item.task
                        && !task_ids.contains(&task)
                    {
                        task_ids.push(task);
                    }
                    if let Some(thread) = item.thread
                        && let Some(group) = item.group
                        && !thread_pairs.contains(&(group, thread))
                    {
                        thread_pairs.push((group, thread));
                    }
                }
                let tasks_map = match plane.store.reader().tasks_by_ids(&task_ids).await {
                    Ok(tasks) => tasks,
                    Err(_) => {
                        return ActionResult::failed("the record could not be read".to_owned());
                    }
                };
                let bound_tasks: HashMap<(Id, Id), neha_record::state::TaskView> =
                    match plane.store.reader().tasks_for_threads(&thread_pairs).await {
                        Ok(tasks) => tasks
                            .into_iter()
                            .map(|task| ((task.group, task.thread), task))
                            .collect(),
                        Err(_) => {
                            return ActionResult::failed("the record could not be read".to_owned());
                        }
                    };
                let mut thread_ids: Vec<Id> = Vec::new();
                for task in tasks_map.values() {
                    if !thread_ids.contains(&task.thread) {
                        thread_ids.push(task.thread);
                    }
                }
                for task in bound_tasks.values() {
                    if !thread_ids.contains(&task.thread) {
                        thread_ids.push(task.thread);
                    }
                }
                for (_, thread) in &thread_pairs {
                    if !thread_ids.contains(thread) {
                        thread_ids.push(*thread);
                    }
                }
                let thread_map: HashMap<Id, neha_record::store::read::ThreadSnapshot> =
                    match plane.store.reader().threads_by_ids(&thread_ids).await {
                        Ok(snapshots) => snapshots
                            .into_iter()
                            .map(|snapshot| (snapshot.thread.id, snapshot))
                            .collect(),
                        Err(_) => {
                            return ActionResult::failed("the record could not be read".to_owned());
                        }
                    };
                let built = {
                    let Ok(state) = plane.state.read() else {
                        return ActionResult::failed("the Space state is locked".to_owned());
                    };
                    let Some(run) = state.runs.get(&log.run) else {
                        return ActionResult::failed("the run is gone".to_owned());
                    };
                    let mut built = Vec::with_capacity(items.len());
                    for item in items {
                        if let Some(task_id) = item.task {
                            let Some(task) = tasks_map.get(&task_id) else {
                                return ActionResult::failed(
                                    "a listed Task does not exist or is not readable".to_owned(),
                                );
                            };
                            if neha_record::state::resolve_readable_target_container(
                                &state,
                                run,
                                Some(task.group),
                                false,
                            )
                            .is_err()
                            {
                                return ActionResult::failed(
                                    "a listed Task does not exist or is not readable".to_owned(),
                                );
                            }
                            if let Some(group) = item.group
                                && group != task.group
                            {
                                return ActionResult::failed(
                                    "a listed Task belongs to a different Group".to_owned(),
                                );
                            }
                            let preview = thread_map
                                .get(&task.thread)
                                .filter(|snapshot| snapshot.thread.chat == task.group)
                                .map(|snapshot| {
                                    neha::entity_ref::sanitize_display_text(
                                        &snapshot.thread.preview,
                                        120,
                                    )
                                })
                                .unwrap_or_default();
                            let item_title = neha::record::fallback_task_card_title(
                                task.title
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|title| !title.is_empty()),
                                &preview,
                            );
                            built.push(neha::record::TaskListCardItem {
                                kind: neha::record::TaskListCardItemKind::Task,
                                task: Some(task.task),
                                group: task.group,
                                thread: task.thread,
                                title: item_title,
                                state: Some(task.state),
                                note: item.note.clone(),
                                note_state: item.note.as_ref().map(|_| task.state),
                            });
                        } else if let Some(thread) = item.thread {
                            let Some(group) = item.group else {
                                return ActionResult::failed(
                                    "a listed Thread needs its Group".to_owned(),
                                );
                            };
                            if neha_record::state::resolve_readable_target_container(
                                &state,
                                run,
                                Some(group),
                                false,
                            )
                            .is_err()
                            {
                                return ActionResult::failed(
                                    "a listed Thread does not exist or is not readable".to_owned(),
                                );
                            }
                            let Some(snapshot) = thread_map
                                .get(&thread)
                                .filter(|snapshot| snapshot.thread.chat == group)
                            else {
                                return ActionResult::failed(
                                    "a listed Thread does not exist or is not readable".to_owned(),
                                );
                            };
                            if let Some(task) = bound_tasks.get(&(group, thread)) {
                                let preview = neha::entity_ref::sanitize_display_text(
                                    &snapshot.thread.preview,
                                    120,
                                );
                                let item_title = neha::record::fallback_task_card_title(
                                    task.title
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|title| !title.is_empty()),
                                    &preview,
                                );
                                built.push(neha::record::TaskListCardItem {
                                    kind: neha::record::TaskListCardItemKind::Task,
                                    task: Some(task.task),
                                    group,
                                    thread,
                                    title: item_title,
                                    state: Some(task.state),
                                    note: item.note.clone(),
                                    note_state: item.note.as_ref().map(|_| task.state),
                                });
                            } else {
                                let raw = neha::entity_ref::sanitize_display_text(
                                    &snapshot.thread.preview,
                                    120,
                                );
                                built.push(neha::record::TaskListCardItem {
                                    kind: neha::record::TaskListCardItemKind::Thread,
                                    task: None,
                                    group,
                                    thread,
                                    title: if raw.is_empty() {
                                        "Thread".to_owned()
                                    } else {
                                        raw
                                    },
                                    state: None,
                                    note: item.note.clone(),
                                    note_state: None,
                                });
                            }
                        } else {
                            return ActionResult::failed(
                                "each item names a Task or a Thread".to_owned(),
                            );
                        }
                    }
                    built
                };
                let mut seen: std::collections::HashSet<(u8, Id)> =
                    std::collections::HashSet::new();
                let mut deduped = Vec::with_capacity(built.len());
                for item in built {
                    let key = match item.kind {
                        neha::record::TaskListCardItemKind::Task => {
                            (0u8, item.task.expect("validated task"))
                        }
                        neha::record::TaskListCardItemKind::Thread => (1u8, item.thread),
                    };
                    if seen.insert(key) {
                        deduped.push(item);
                    }
                }
                if deduped.len() < neha::record::MIN_TASK_LIST_ITEMS {
                    return ActionResult::failed(
                        "a task_list Card needs at least two distinct readable items".to_owned(),
                    );
                }
                let input = neha::record::TaskListCardInput {
                    title,
                    items: deduped,
                    preserve_order,
                    total_count,
                    summary_bar,
                };
                match serde_json::to_value(input) {
                    Ok(value) => value,
                    Err(error) => return ActionResult::failed(error.to_string()),
                }
            }
            neha_loop::tools::PresentTaskStatusCall::Detail {
                task: requested_task,
                completed,
                next_steps,
                failure_reason,
                failure_link,
            } => {
                let own_thread_task = match run_thread {
                    Some(thread) => {
                        match plane.store.reader().task_for_thread(log.chat, thread).await {
                            Ok(task) => task,
                            Err(_) => {
                                return ActionResult::failed(
                                    "the record could not be read".to_owned(),
                                );
                            }
                        }
                    }
                    None => None,
                };
                let task = match requested_task {
                    Some(task_id) => {
                        if let Some(bound) = own_thread_task.filter(|task| task.task == task_id) {
                            bound
                        } else {
                            let target = match plane.store.reader().task_by_id(task_id).await {
                                Ok(Some(task)) => task,
                                Ok(None) | Err(_) => {
                                    return ActionResult::failed(
                                        "no such readable Task".to_owned(),
                                    );
                                }
                            };
                            {
                                let Ok(state) = plane.state.read() else {
                                    return ActionResult::failed(
                                        "the Space state is locked".to_owned(),
                                    );
                                };
                                let Some(run) = state.runs.get(&log.run) else {
                                    return ActionResult::failed("the run is gone".to_owned());
                                };
                                if neha_record::state::resolve_readable_target_container(
                                    &state,
                                    run,
                                    Some(target.group),
                                    false,
                                )
                                .is_err()
                                {
                                    return ActionResult::failed(
                                        "no such readable Task".to_owned(),
                                    );
                                }
                            }
                            target
                        }
                    }
                    None => match own_thread_task {
                        Some(task) => task,
                        None => {
                            return ActionResult::failed(
                                "mode=detail is only available inside a Thread bound to a Task"
                                    .to_owned(),
                            );
                        }
                    },
                };
                let mut failure_reason = failure_reason;
                if task.state == neha::record::TaskState::Failed && failure_reason.is_none() {
                    let raw = task.state_reason.as_deref().unwrap_or("");
                    let cleaned = neha::entity_ref::sanitize_display_text(raw, 80);
                    if cleaned.is_empty() {
                        return ActionResult::failed(
                            "a failed Task needs a failure reason; pass failure_reason".to_owned(),
                        );
                    }
                    failure_reason = Some(cleaned);
                }
                if completed.len() + next_steps.len() < 2 && failure_reason.is_none() {
                    return ActionResult::failed(
                        "use a short text reply for a single simple item instead of a Task Status Card"
                            .to_owned(),
                    );
                }
                match crate::commands::task_status::thread_activity(
                    &plane.store,
                    &plane.state,
                    task.group,
                    task.thread,
                )
                .await
                {
                    Ok(neha::surface::LiveActivity::Waiting) => {
                        return ActionResult::failed(
                            "an interactive wait card is already active in this Thread; let the User act on that card instead of posting a Task Status Card"
                                .to_owned(),
                        );
                    }
                    Ok(_) => {}
                    Err(_) => {
                        return ActionResult::failed("the record could not be read".to_owned());
                    }
                }
                let failure = match task.state {
                    neha::record::TaskState::Completed => {
                        if !next_steps.is_empty()
                            || failure_reason.is_some()
                            || failure_link.is_some()
                        {
                            return ActionResult::failed(
                                "a completed Task cannot carry next steps or a failure reason"
                                    .to_owned(),
                            );
                        }
                        None
                    }
                    neha::record::TaskState::Failed => {
                        let reason = match failure_reason {
                            Some(reason) => reason,
                            None => {
                                let raw = task.state_reason.as_deref().unwrap_or("");
                                let cleaned = neha::entity_ref::sanitize_display_text(raw, 80);
                                if cleaned.is_empty() {
                                    return ActionResult::failed(
                                        "a failed Task needs a failure reason; pass failure_reason"
                                            .to_owned(),
                                    );
                                }
                                cleaned
                            }
                        };
                        Some(neha::record::TaskDetailFailure {
                            reason,
                            link: failure_link,
                        })
                    }
                    neha::record::TaskState::Blocked => {
                        if failure_reason.is_some() || failure_link.is_some() {
                            return ActionResult::failed(
                                "failure_reason is only valid when the Task failed".to_owned(),
                            );
                        }
                        if next_steps
                            .iter()
                            .any(|step| step.owner == neha::record::TaskDetailNextStepOwner::Bot)
                        {
                            return ActionResult::failed(
                                "a blocked Task cannot carry a Bot next step".to_owned(),
                            );
                        }
                        None
                    }
                    neha::record::TaskState::InProgress | neha::record::TaskState::Claimed => {
                        if failure_reason.is_some() || failure_link.is_some() {
                            return ActionResult::failed(
                                "failure_reason is only valid when the Task failed".to_owned(),
                            );
                        }
                        None
                    }
                    _ => {
                        return ActionResult::failed(
                            "mode=detail requires a Task in progress, blocked, failed, or completed"
                                .to_owned(),
                        );
                    }
                };
                let input = neha::record::TaskDetailCardInput {
                    task: task.task,
                    group: task.group,
                    thread: task.thread,
                    state: task.state,
                    completed,
                    next_steps,
                    failure,
                };
                match serde_json::to_value(input) {
                    Ok(value) => value,
                    Err(error) => return ActionResult::failed(error.to_string()),
                }
            }
        };

        let (extra_computers, pinned_candidates) = {
            let Ok(granted) = self.granted.lock() else {
                return ActionResult::failed("granted computer lock".to_owned());
            };
            let mut computers = Vec::with_capacity(granted.len());
            let mut candidates = Vec::with_capacity(granted.len() + 1);
            if let Some(pinned) = self.inner.pinned_workspace() {
                candidates.push((self.computer, pinned));
            }
            for (&computer, (_, runtime)) in granted.iter() {
                computers.push(computer);
                if let Some(pinned) = runtime.pinned_workspace() {
                    candidates.push((computer, pinned));
                }
            }
            (computers, candidates)
        };
        let extra_prefixes = {
            let Ok(state) = self.state.read() else {
                return ActionResult::failed("the Space state is locked".to_owned());
            };
            let shared_container = state.is_threaded_container(log.chat);
            pinned_candidates
                .into_iter()
                .filter_map(|(computer, pinned)| {
                    let hide = state.computers.get(&computer).is_none_or(|comp| {
                        comp.kind == "local" && (comp.owner != self.acting || shared_container)
                    });
                    hide.then_some(pinned)
                })
                .collect()
        };
        let input = match scrub_task_status_card_for_run(
            ViewCardScrubContext {
                state: self.state,
                store: self.store,
                secrets: self.secrets,
                plane: self.plane,
                run_secret: self.secret.as_deref(),
                computer: self.computer,
                extra_computers,
                extra_prefixes,
                bot: self.bot,
                acting: self.acting,
                run: self.run,
            },
            kind,
            input,
        )
        .await
        {
            Ok(input) => input,
            Err(error) => return ActionResult::failed(error),
        };
        let card = neha::record::CardData {
            kind: kind.to_owned(),
            file: None,
            input: Some(input),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        if let Err(error) = card.validate() {
            return ActionResult::failed(error.to_string());
        }
        let draft = neha_record::conversation::drafts::MessageDraft::bot_card(
            log.bot,
            log.acting,
            log.chat,
            Id::new(),
            String::new(),
            Some(log.run),
            card,
        )
        .automation(run_automation)
        .into_draft();
        let Ok(mut cards) = log.cards.lock() else {
            return ActionResult::failed("card lock".to_owned());
        };
        cards.insert(action, vec![draft]);
        let receipt = json!({
            "presented": true,
            "kind": kind,
            "note": "The Task Status Card is now on screen. Do not repeat its tasks, statuses, or items in text; add at most one short line only for details outside the Card, or end your turn."
        });
        ActionResult::succeeded(ToolOutput::full(receipt.to_string()))
    }

    /// Stages one validated, secret-scrubbed inline interactive HTML widget
    /// Card for this Run.
    ///
    /// Stores the widget HTML bytes in content-addressed Blobs via an internal
    /// `FileAdded` (`media_type = "text/html+neha-widget"`) and stages a
    /// `MessageAdded` with `CardData { kind: "widget", file: Some(file), input }`.
    /// Refuses Subagents, fails closed on unreadable Vault entries or residual
    /// secrets, enforces Space File quota, and caps each Run at
    /// [`MAX_WIDGETS_PER_RUN`] widgets.
    async fn present_widget_card(
        &self,
        plane: &CommandPlane,
        log: &RunLog<'_>,
        action: Id,
        arguments: neha_loop::tools::PresentWidgetCall,
    ) -> ActionResult {
        const MAX_WIDGETS_PER_RUN: usize = 2;

        let (run_seq, run_thread, run_automation) = {
            let Ok(state) = plane.state.read() else {
                return ActionResult::failed("the Space state is locked".to_owned());
            };
            let Some(run) = state.runs.get(&log.run) else {
                return ActionResult::failed("the run is gone".to_owned());
            };
            if run.subagent.is_some() {
                return ActionResult::failed("a Subagent cannot present a widget".to_owned());
            }
            if run.bot != log.bot || run.acting != log.acting {
                return ActionResult::failed(
                    "this Run cannot present a widget for another Bot or User".to_owned(),
                );
            }
            let flag = neha::flags::FeatureFlag::InteractiveWidgets;
            if !plane
                .effective_flags()
                .is_enabled(flag, state.labs_override_for(log.acting, flag.as_key()))
            {
                return ActionResult::failed(
                    "interactive views are disabled; enable the experimental feature in Settings"
                        .to_owned(),
                );
            }
            let thread = state
                .is_threaded_container(log.chat)
                .then(|| state.run_thread_id(run))
                .flatten();
            (run.seq, thread, state.automation_of(run))
        };

        let scrub_ctx = match self.view_card_scrub_context(log.chat) {
            Ok(ctx) => ctx,
            Err(error) => return ActionResult::failed(error),
        };
        let scrubbed = match scrub_widget_for_run(scrub_ctx, arguments).await {
            Ok(scrubbed) => scrubbed,
            Err(error) => return ActionResult::failed(error),
        };

        let recorded = match recorded_cards_of_kind(
            plane,
            log.chat,
            run_thread,
            log.run,
            run_seq,
            neha::record::WIDGET_CARD_KIND,
        )
        .await
        {
            Ok(count) => count,
            Err(error) => return ActionResult::failed(error),
        };
        {
            let Ok(cards) = log.cards.lock() else {
                return ActionResult::failed("card lock".to_owned());
            };
            let staged = cards
                .values()
                .flatten()
                .filter(|entry| {
                    entry.kind == neha::record::EventKind::MessageAdded
                        && entry
                            .data
                            .get("card")
                            .and_then(|card| card.get("kind"))
                            .and_then(Value::as_str)
                            == Some(neha::record::WIDGET_CARD_KIND)
                })
                .count();
            if recorded.saturating_add(staged) >= MAX_WIDGETS_PER_RUN {
                return ActionResult::failed(
                    "at most two interactive widgets may be presented in one Run".to_owned(),
                );
            }
        }

        let html_bytes = scrubbed.html.as_bytes();
        let reservation = match plane
            .file_quota
            .reserve(plane.store.backend(), html_bytes.len() as u64)
            .await
        {
            Ok(reservation) => reservation,
            Err(error) => return ActionResult::failed(error.to_string()),
        };
        let sha256 = match plane.blobs.put_slice(html_bytes).await {
            Ok(sha256) => sha256,
            Err(error) => {
                return ActionResult::failed(format!(
                    "the widget HTML could not be stored: {error}"
                ));
            }
        };
        let file_id = Id::new();
        let scrubbed_json = match serde_json::to_value(&scrubbed.input) {
            Ok(value) => value,
            Err(error) => return ActionResult::failed(error.to_string()),
        };
        let card = neha::record::CardData {
            kind: neha::record::WIDGET_CARD_KIND.to_owned(),
            file: Some(file_id),
            input: Some(scrubbed_json),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        };
        if let Err(error) = card.validate() {
            return ActionResult::failed(error.to_string());
        }

        let file_draft = neha_record::conversation::drafts::file_added(
            neha::record::Author::Bot(log.bot),
            Some(log.acting),
            &neha::record::FileAdded {
                file: file_id,
                chat: log.chat,
                name: widget_file_name(&scrubbed.input.title),
                media_type: neha::record::WIDGET_MIME_TYPE.to_owned(),
                size: html_bytes.len() as u64,
                sha256,
            },
        );
        let message_draft = neha_record::conversation::drafts::MessageDraft::bot_card(
            log.bot,
            log.acting,
            log.chat,
            Id::new(),
            String::new(),
            Some(log.run),
            card,
        )
        .automation(run_automation)
        .into_draft();

        let Ok(mut cards) = log.cards.lock() else {
            return ActionResult::failed("card lock".to_owned());
        };
        let staged = cards
            .values()
            .flatten()
            .filter(|entry| {
                entry.kind == neha::record::EventKind::MessageAdded
                    && entry
                        .data
                        .get("card")
                        .and_then(|card| card.get("kind"))
                        .and_then(Value::as_str)
                        == Some(neha::record::WIDGET_CARD_KIND)
            })
            .count();
        if recorded.saturating_add(staged) >= MAX_WIDGETS_PER_RUN {
            return ActionResult::failed(
                "at most two interactive widgets may be presented in one Run".to_owned(),
            );
        }
        self.mcp_file_reservations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(reservation);
        cards.insert(action, vec![file_draft, message_draft]);
        ActionResult::succeeded(ToolOutput::full(
            r#"{"presented":true,"note":"The interactive widget is now live on screen. Add at most one short line of context or follow-up, or end your turn without repeating its contents."}"#,
        ))
    }
}

/// Builds a compact, safe internal filename for a widget's Blob File entry.
fn widget_file_name(title: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "widget.html".to_owned()
    } else {
        format!("{slug}.html")
    }
}

/// Counts committed Cards of `card_kind` that a Run's Messages already carry.
async fn recorded_cards_of_kind(
    plane: &CommandPlane,
    chat: Id,
    thread: Option<Id>,
    run: Id,
    run_seq: neha::seq::Seq,
    card_kind: &str,
) -> Result<usize, String> {
    let reader = plane.store.reader();
    let mut recorded = 0usize;
    let mut cursor = run_seq;
    loop {
        let Ok(page) = reader
            .message_page(neha_record_sql::store::read::MessagePageQuery {
                chat,
                thread,
                roots_only: false,
                after: Some(cursor),
                before: None,
                message: None,
                limit: 256,
            })
            .await
        else {
            return Err("the record could not be read".to_owned());
        };
        if page.messages.is_empty() {
            break;
        }
        let mut last = cursor;
        for message in &page.messages {
            last = message.seq;
            if message.run == Some(run)
                && message
                    .card
                    .as_ref()
                    .is_some_and(|card| card.kind == card_kind)
            {
                recorded += 1;
            }
        }
        if !page.has_more || last <= cursor {
            break;
        }
        cursor = last;
    }
    Ok(recorded)
}
