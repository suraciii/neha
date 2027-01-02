//! Completing a Run: the model loop, quiet checks, and tool offers.
//!
//! The pump starts a Run here through [`finish_run`] or resumes one through
//! [`super::recovery::resume_run`], and a quiet Watcher check finishes through
//! [`finish_quiet_run`]. The completion write and the tool offer live here;
//! resume and recovery planning live in [`super::recovery`].

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::id::Id;
use neha::record::Event;
use neha_computer::{ComputerRuntime, LocalRuntime};
use neha_loop::{LoopError, RecordedCall as LoopCall, Recorder, Resume, RunOutcome};
use serde_json::json;

use super::mcp::discover_tools;
use super::runtime::{bot_template, self_containers, skill_save};
use crate::commands::mcp_discovery::CommandMcp;
use crate::commands::plane::CommandPlane;
use crate::commands::runs::{RunRuntime, ssh_runtime};
use crate::commands::store_error;
use crate::computer::roster::computer_users;
use crate::computer_link::ComputerLinks;
use crate::error::ApiError;
use crate::local::LocalSandboxRoot;
use crate::remote::{RemoteConnector, RemoteRuntime, TIMEOUT_GRACE, is_unattended_origin};
use crate::secrets::Secrets;
use crate::workers::{DemandKind, WorkerPhase};
use neha_blob::blobs::Blobs;
use neha_bot::expiry::Expiry;
use neha_bot::ports::BotModelPort;
use neha_bot::run::RunDeps;
use neha_bot::run::provider_protocol;
use neha_bot::run::{
    CallIndex, Compactor, Finished, HostedComputerAvailability, InstructionState, McpCatalog,
    OfferedTools, PendingRun, PromptParts, RunExecution, RunLog, RunQueue, RunRecorder, TrustedMcp,
    bot_environment, build_history_from_snapshot, cache_key_for_run, compact_history,
    exceeded_budget, execute_run, finish_completion, load_history_snapshot,
    retain_channel_plain_text_tools, run_access, run_is_active, screens_offered,
    task_status_visible_for_run,
};
use neha_record::state::{RunStatus, has_readable_container};
use neha_record_sql::store::ProjectedStore;

use super::runtime::{RedactingRuntime, RunModelSearchContext, VaultReasoningRedactor};

/// Builds the lazy Computer authority for one Run.
///
/// The connector owns the billing, Worker, queue, and cancel seams; the
/// Runtime that wraps it binds only when a tool first needs the machine.
fn lazy_connector(
    plane: &CommandPlane,
    pending: &PendingRun,
    computer: Id,
    owner: Id,
    hosted: bool,
    reason: &'static str,
) -> Arc<RemoteConnector> {
    let budget = plane.state.read().ok().and_then(|state| {
        state
            .runs
            .get(&pending.run)
            .and_then(|run| run.budget_deadline)
    });
    let connector = RemoteConnector::new(
        computer,
        owner,
        pending.acting,
        pending.run,
        hosted,
        reason,
        Arc::clone(&plane.links),
        plane.worker_runtime.clone(),
        plane.compute_meter.clone(),
        plane.runs.drain_changes(),
        plane.state.clone(),
        plane.runs.stop_changes(),
        budget,
    )
    // A Schedule Automation Run is unattended even when it is not a quiet
    // check: it queues and idles at Watcher priority, not the User's.
    // Only a foreground User Chat Run's Home Hosted Computer may yield its
    // initial queued bind to a newer Chat message.
    .with_unattended(is_unattended_origin(pending.origin))
    .with_yieldable(
        hosted && pending.origin == neha::record::RunOrigin::User && pending.subagent.is_none(),
    );
    Arc::new(connector)
}

/// Classifies a Run's Hosted Home Computer for its prompt.
///
/// Reads the live Worker runtime only: a Worker waiting in the Supervisor
/// queue is [`HostedComputerAvailability::Queued`], and one the queue refused
/// recently is [`HostedComputerAvailability::Busy`]. A Local or SSH Computer,
/// an in-process Hosted Space, and a satisfied or sleeping Worker stay
/// `Available`, so their prompt bytes never change.
fn hosted_computer_availability(
    plane: &CommandPlane,
    pending: &PendingRun,
) -> HostedComputerAvailability {
    // Only a User's Chat Run may be told to keep talking without Computer
    // tools. An unattended Schedule, a Board Task, a process wake, or a
    // delegated delivery exists to do the Computer work it was recorded for,
    // so it keeps waiting for the queue instead of being steered away.
    if pending.origin != neha::record::RunOrigin::User {
        return HostedComputerAvailability::Available;
    }
    let Some(worker) = plane.worker_runtime.as_deref() else {
        return HostedComputerAvailability::Available;
    };
    // A Computer this Run does not run on a Worker has no queue to wait in.
    // Read Hot state briefly and drop the guard before the runtime locks.
    let hosted = plane
        .state
        .read()
        .ok()
        .and_then(|state| {
            state
                .computers
                .get(&pending.computer)
                .map(|c| c.kind == "hosted")
        })
        .unwrap_or(false);
    if !hosted {
        return HostedComputerAvailability::Available;
    }
    worker_computer_availability(worker, pending.computer)
}

/// Reads the Worker runtime's live state for one Hosted Computer.
fn worker_computer_availability(
    worker: &crate::workers::WorkerRuntime,
    computer: Id,
) -> HostedComputerAvailability {
    if worker.phase(computer) == WorkerPhase::Queued {
        return HostedComputerAvailability::Queued;
    }
    if worker.recent_queue_rejected(computer, std::time::Instant::now()) {
        return HostedComputerAvailability::Busy;
    }
    HostedComputerAvailability::Available
}

/// Runs one quiet Watcher check without calling the Model.
///
/// It still uses the ordinary Action approval gate and runtime redaction. The
/// only record effects are one Action (plus its possible Approval) and the run's
/// terminal event: no Message, Conversation activity, or push.
pub(crate) async fn finish_quiet_run(
    plane: &CommandPlane,
    deps: &RunDeps,
    pending: PendingRun,
) -> Result<Finished, ApiError> {
    let store: &ProjectedStore = plane.store.as_ref();
    let state: neha_record::state::StateRef<'_> = &plane.state;
    let blobs: &Blobs = &plane.blobs;
    let local: Option<&LocalSandboxRoot> = plane.local_hosted.as_ref();
    let instructions_only: bool = plane.config.skills.instructions_only;
    let secrets: &Secrets = &plane.secrets;
    let model: &dyn BotModelPort = deps.model.as_ref();
    let tool_timeout: Duration = deps.tool_timeout;
    let links: &ComputerLinks = &plane.links;
    let screens: &crate::screens::Screens = &plane.screens;
    let locks: &crate::commands::Locks = &plane.locks;
    let runs: &RunQueue = &plane.runs;
    let expiry: &Expiry = &plane.expiry;
    let automation: &neha_bot::automation::AutomationControl = &plane.automation;
    // A stop records the Run's end and then signals this channel. The one
    // Action of a quiet check listens for it, instead of holding the Bot's
    // lane until the shell ends on its own.
    let (_cancel_hold, mut cancel) = runs.hold_cancel(pending.run);

    if !pending.quiet {
        return Err(ApiError::internal("a quiet finish needs a quiet run"));
    }
    let command = pending
        .automation_command
        .clone()
        .ok_or_else(|| ApiError::internal("the quiet check has no recorded command"))?;
    let approval = store
        .reader()
        .latest_approvals_for_runs(&[pending.run])
        .await
        .map_err(store_error)?
        .remove(&pending.run);
    let existing_action = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .get(&pending.run)
            .and_then(|run| run.actions.first().cloned())
    };
    if let Some(action) = existing_action {
        if !action.finished {
            return finish_quiet_cancelled(
                store,
                state,
                &pending,
                runs,
                "the Watcher action was interrupted, so it was not run again",
            )
            .await;
        }
        return finish_quiet_terminal(
            store,
            state,
            &pending,
            runs,
            action.shell.is_some(),
            action
                .error
                .as_deref()
                .unwrap_or("the Watcher command failed"),
        )
        .await;
    }
    let space_url = plane
        .runtime
        .lock()
        .map_err(|_| ApiError::internal("runtime state lock"))?
        .url
        .clone();
    let system_env = bot_environment(
        state,
        &plane.bot_runtime,
        space_url.as_deref(),
        &pending,
        links.hosted_workers(),
        links,
    )?;
    let computer_view = state
        .read()
        .ok()
        .and_then(|state| state.computers.get(&pending.computer).cloned());
    let kind = computer_view.as_ref().map(|view| view.kind.clone());
    let shared = computer_view
        .as_ref()
        .is_some_and(|view| view.sharing == neha::record::ComputerSharing::Shared);
    // A Local Computer prepares `shared/` only when more than one Bot uses it,
    // so a single-Bot machine keeps its Workspace clean.
    let ensure_shared = kind.as_deref() == Some("local")
        && state
            .read()
            .map(|state| computer_users(&state, pending.computer).len() > 1)
            .unwrap_or(false);
    let hosted_worker = kind.as_deref() == Some("hosted") && links.hosted_workers();
    let inner = match (kind.as_deref(), links.hosted_workers()) {
        (Some("ssh"), _) => {
            // An SSH Computer is dialed by this process: no channel, no local
            // sandbox root, and no directory the Space creates there. The
            // snapshot and its generation are read as one, under the pool's
            // change barrier.
            match ssh_runtime(
                Arc::clone(&plane.ssh),
                state,
                pending.computer,
                pending.cwd.as_deref(),
                tool_timeout.saturating_add(TIMEOUT_GRACE),
            )
            .await
            {
                Ok((runtime, _generation)) => runtime,
                Err(error) => {
                    return finish_quiet_terminal(store, state, &pending, runs, false, &error)
                        .await;
                }
            }
        }
        (Some("local"), _) | (Some("hosted"), true) => {
            let hosted = kind.as_deref() == Some("hosted");
            let owner = computer_view
                .as_ref()
                .map_or(pending.acting, |view| view.owner);
            let mut runtime = RemoteRuntime::lazy(
                lazy_connector(plane, &pending, pending.computer, owner, hosted, "watcher"),
                pending.bot.id,
                links.ids(),
                tool_timeout.saturating_add(TIMEOUT_GRACE),
            )
            .with_access(run_access(
                &pending.access.scoped(pending.computer, pending.computer),
                pending.cwd.as_deref(),
            ))
            .with_bot_folder(pending.bot.working_dir.clone())
            .with_ensure_shared(ensure_shared)
            .with_workspace(computer_view.as_ref().and_then(|view| {
                super::computer::pinned_workspace_for_run(
                    plane,
                    pending.run,
                    view.id,
                    &view.kind,
                    &view.working_dir,
                )
            }));
            if let Some(cwd) = &pending.cwd {
                runtime = runtime.with_working_dir(cwd);
            }
            RunRuntime::Remote(runtime.with_env(system_env.clone()).with_hosted(hosted))
        }
        _ => {
            let local =
                local.ok_or_else(|| ApiError::internal("this Space has no local sandbox root"))?;
            let workspace = plane
                .runtime
                .lock()
                .ok()
                .and_then(|runtime| runtime.hosted_workspace(pending.computer).cloned())
                .unwrap_or_else(|| local.workspace_dir(pending.computer));
            let bot_dir = local.bot_workspace_dir(pending.computer, &pending.bot);
            std::fs::create_dir_all(&bot_dir)
                .map_err(|error| ApiError::internal(error.to_string()))?;
            if shared {
                // A Shared Hosted Computer keeps one directory beside the Bot
                // ones for files more than one Bot uses. A stray file with the
                // name must not stop the run.
                let _ = std::fs::create_dir_all(workspace.join("shared"));
            }
            let runtime =
                LocalRuntime::hosted_with_hidden(&workspace, vec![local.root().to_path_buf()])
                    .and_then(|runtime| runtime.with_working_dir(&bot_dir.to_string_lossy()))
                    .map_err(|error| ApiError::internal(error.to_string()))?;
            RunRuntime::Managed(
                runtime
                    .with_timeout(tool_timeout)
                    // This Computer runs inside the Space, so its managed
                    // sessions live in the Space's own registry.
                    .with_process_manager(plane.local_process_manager(pending.computer))
                    .with_env(system_env.clone()),
            )
        }
    };
    let log = RunLog {
        plane: deps.plane.as_ref(),
        deps,
        bot: pending.bot.id,
        acting: pending.acting,
        run: pending.run,
        chat: pending.chat.id(),
        cwd: pending.cwd.clone(),
        access: pending.access.clone(),
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: std::sync::Arc::new(AtomicBool::new(false)),
        parts: PromptParts {
            bot_name: pending.bot.name.clone(),
            bot: pending.bot.id,
            chat: pending.chat.id(),
            run: pending.run,
            acting: pending.acting,
            skills: String::new(),
            unavailable_mcps: Vec::new(),
            prerequisite_evidence: HashMap::new(),
            capabilities: neha_bot::run::PromptCapabilities {
                reads_images: false,
                ..Default::default()
            },
            runtime: deps.plane.runtime.clone(),
        },
        // A quiet check runs one recorded command and never enters the model
        // loop, so it has no prompt history to compact.
        history_cursors: Vec::new(),
    };
    let secret = system_env
        .iter()
        .find(|(key, _)| key == "NEHA_BOT_TOKEN")
        .map(|(_, value)| value.clone());
    let reasoning_redactor = VaultReasoningRedactor::new(
        secret.clone(),
        system_env.clone(),
        state,
        store.backend(),
        Some(secrets),
        pending.computer,
        pending.bot.id,
        pending.acting,
        pending.run,
    )
    .with_plane(plane);
    let runtime = RedactingRuntime {
        inner: Arc::new(inner),
        search_model: None,
        secret,
        system_env,
        computer: pending.computer,
        state,
        store: store.backend(),
        blobs,
        bot: pending.bot.id,
        run: pending.run,
        instructions_only,
        acting: pending.acting,
        secrets: Some(secrets),
        groups: locks.groups(),
        locks,
        deps: Some(deps),
        log: Some(log.clone()),
        mcp: McpCatalog::default(),
        screens,
        standing_aside: Mutex::new(None),
        granted: Mutex::new(HashMap::new()),
        last: Mutex::new(None),
        mcp_picture: Mutex::new(None),
        mcp_file_reservations: Mutex::new(Vec::new()),
        plane: Some(plane),
    };
    // A quiet check reads no history: its own shell result taints it while it
    // runs, and a recorded Action rebuilds that from the record. The record
    // read happens after the lock is released, so no read guard crosses the
    // await.
    let taint = neha_bot::run::auto_review::run_taint(store, state, pending.run).await;
    let created_bots = state
        .read()
        .ok()
        .and_then(|state| {
            state
                .runs
                .get(&pending.run)
                .map(neha_bot::run::journal::created_bots_in_run)
        })
        .unwrap_or_default();
    let mut recorder = RunRecorder {
        log: log.clone(),
        model_name: pending.model.name.clone(),
        thinking_level: pending.thinking,
        reasoning_redactor: Some(&reasoning_redactor),
        call_index: CallIndex::default(),
        mcp: McpCatalog::default(),
        identities: HashMap::new(),
        created_bots,
        pending_control_request: None,
        recorded_control_request_wait: false,
        meter: None,
        compactor: Compactor::new(model, &pending, provider_protocol(&pending.provider)?),
        trusted_mcp: TrustedMcp::default(),
        tainted: taint.tainted,
        external_taint: taint.external,
        instruction: InstructionState::default(),
        web_search: None,
        visible_text_seen: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        steer_preempt_debounce: neha_bot::run::journal::DEFAULT_STEER_PREEMPT_DEBOUNCE,
        task_reminder: Default::default(),
    };
    let arguments = json!({"command": command});
    let parsed = neha_loop::tools::action(neha_loop::tools::SHELL, &arguments.to_string())
        .map_err(ApiError::internal)?;
    let call = LoopCall {
        call: "automation-check".to_owned(),
        tool: neha_loop::tools::SHELL.to_owned(),
        server: None,
        tool_name: None,
        arguments,
        refused: None,
    };
    // A quiet check has no Model reply, but the ordinary approval gate still
    // needs the call's position in its step.
    recorder.call_index.remember(1, std::slice::from_ref(&call));
    // A finished Action is already billed and recorded. Recovery settles that
    // work before considering whether another Action may start.
    let exceeded = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        state.runs.get(&pending.run).and_then(|run| {
            exceeded_budget(
                run.origin,
                false,
                run.actions.len(),
                run.budget_deadline,
                run.started_at,
                automation.limits,
                expiry.clock().now(),
            )
        })
    };
    if let Some(exceeded) = exceeded {
        return finish_quiet_terminal(store, state, &pending, runs, false, &exceeded.message())
            .await;
    }
    // Hosted Compute may have drained this Computer since the quiet check was
    // selected. The Worker behind it is going away, so the check ends here
    // instead of dispatching the one action it would be interrupted under.
    if let Some(reason) = log.draining_refusal() {
        return finish_quiet_terminal(store, state, &pending, runs, false, &reason).await;
    }
    // A Pod handing the Space to a new owner dispatches no Action here: the
    // quiet check stops at its safe point and its new owner resumes it.
    if log.pod_draining() {
        return Ok(Finished::Draining);
    }
    let action = approval
        .as_ref()
        .map(|approval| approval.action)
        .unwrap_or_else(|| quiet_action_id(pending.run));
    let authorization = if let Some(approval) = approval {
        if approval.expired {
            return finish_quiet_cancelled(
                store,
                state,
                &pending,
                runs,
                "the Watcher approval expired",
            )
            .await;
        }
        if approval.decided != Some(true)
            || approval.tool != neha_loop::tools::SHELL
            || neha::tool::identity_arguments_for_tool(
                &call.tool,
                approval.server,
                &approval.arguments,
            ) != neha::tool::identity_arguments_for_tool(
                &call.tool,
                call.server,
                &call.arguments,
            )
        {
            return finish_quiet_cancelled(
                store,
                state,
                &pending,
                runs,
                "the recorded Watcher approval does not authorize this command",
            )
            .await;
        }
        match recorder.authorized_action(action, &call).await {
            Ok(authorization) => authorization,
            Err(LoopError::Draining) => return Ok(Finished::Draining),
            Err(LoopError::Cancelled) => return Ok(Finished::Cancelled),
            Err(error) => return Err(quiet_error(error)),
        }
    } else {
        match recorder.approve(1, &call, action, &[], false).await {
            Ok(authorization) => authorization,
            Err(LoopError::Draining) => return Ok(Finished::Draining),
            Err(LoopError::Cancelled) => return Ok(Finished::Cancelled),
            Err(error) => return Err(quiet_error(error)),
        }
    };
    let mut refused = None;
    match authorization {
        neha_loop::Authorization::Wait(_) => return Ok(Finished::Waiting),
        neha_loop::Authorization::Refuse(reason) => refused = Some(reason),
        neha_loop::Authorization::Allow(_) => {}
    }
    // The approval gate can wait on Auto review or the record. A drain that
    // landed meanwhile starts no Action.
    if log.pod_draining() {
        return Ok(Finished::Draining);
    }
    if let Some(budget) = log.budget_exceeded().await {
        return finish_quiet_terminal(store, state, &pending, runs, false, &budget.message()).await;
    }
    // The gate re-checks the Computer's drain state at the dispatch itself: a
    // refusal there ends the quiet check instead of reaching the pump as a
    // record error.
    match recorder
        .action_started(
            1,
            action,
            call.tool.clone(),
            call.arguments.clone(),
            &neha_loop::Dispatched::default(),
            &[],
        )
        .await
    {
        Ok(()) => {}
        Err(LoopError::Draining) => return Ok(Finished::Draining),
        Err(LoopError::Cancelled) => return Ok(Finished::Cancelled),
        Err(LoopError::Refused(reason)) => {
            return finish_quiet_terminal(store, state, &pending, runs, false, &reason).await;
        }
        Err(error) => return Err(quiet_error(error)),
    }
    // A quiet check that reaches the machine is demand for its Worker, but it
    // is not interactive work. Registering Watcher demand before the Computer
    // call fixes the Run's kind, so the bind's ordinary interactive acquire
    // merges into this entry and the short Watcher idle window survives the
    // check. The guard is kept until the check's outcome is written.
    let _watcher_demand = if refused.is_none() && hosted_worker {
        plane.worker_runtime.as_ref().map(|worker| {
            worker.acquire_run_demand_of_kind(
                pending.computer,
                pending.run,
                pending.acting,
                DemandKind::Watcher,
            )
        })
    } else {
        None
    };
    let result = match refused {
        Some(reason) => neha_computer::ActionResult::failed(reason),
        None => match parsed {
            neha_computer::Action::Shell { command } => tokio::select! {
                biased;
                // The stop already recorded the `unknown` outcome of the
                // Action this check left open.
                _ = cancel.cancelled() => return Ok(Finished::Cancelled),
                result = runtime.execute(neha_computer::Action::Shell { command }) => result,
            },
            _ => neha_computer::ActionResult::failed(
                "the Watcher did not name a shell command".to_owned(),
            ),
        },
    };
    let succeeded = result.output.shell.is_some();
    let error = result.error.clone();
    match recorder
        .action_finished(
            1,
            action,
            call.tool,
            result.status,
            result.output,
            result.error,
            None,
            &[],
        )
        .await
    {
        Ok(()) => {}
        Err(LoopError::Cancelled) => return Ok(Finished::Cancelled),
        Err(error) => return Err(quiet_error(error)),
    }
    match recorder
        .step(1, neha::usage::Usage::default(), 1, Vec::new(), Vec::new())
        .await
    {
        Ok(()) => {}
        Err(LoopError::Cancelled) => return Ok(Finished::Cancelled),
        Err(error) => return Err(quiet_error(error)),
    }
    #[cfg(any(test, feature = "test-support"))]
    super::pause_quiet_finish_reached(pending.run).await;
    finish_quiet_terminal(
        store,
        state,
        &pending,
        runs,
        succeeded,
        error.as_deref().unwrap_or("the Watcher command failed"),
    )
    .await
}

fn quiet_action_id(run: Id) -> Id {
    Id::from_deterministic(0, &[b"automation-check-action", run.as_uuid().as_bytes()])
}

fn quiet_error(error: LoopError) -> ApiError {
    ApiError::internal(error.to_string())
}

async fn finish_quiet_terminal(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    runs: &RunQueue,
    succeeded: bool,
    error: &str,
) -> Result<Finished, ApiError> {
    // The recorded Actions rebuild the taint this quiet check already read;
    // the end persists it so a child delivery cannot launder it.
    let taint = neha_bot::run::auto_review::run_taint(store, state, pending.run).await;
    let _gate = runs.gate(pending.bot.id).await;
    if !run_is_active(state, pending.run)? {
        return Ok(Finished::Cancelled);
    }
    let draft = neha_bot::run::finish_run(
        pending.bot.id,
        pending.acting,
        pending.run,
        if succeeded {
            RunStatus::Succeeded
        } else {
            RunStatus::Failed
        },
        None,
        neha::usage::Usage::default(),
        (!succeeded).then(|| error.to_owned()),
        Some(taint.tainted),
        Some(taint.external),
        false,
    );
    let pending_approval = neha_bot::run::drafts::load_pending_approvals_for_runs(
        &store.reader(),
        state,
        &[pending.run],
    )
    .await
    .map_err(store_error)?
    .remove(&pending.run);
    let mut drafts = Vec::new();
    if let Some(expired) = state.read().ok().and_then(|state| {
        neha_bot::run::drafts::close_pending_approval_draft_with(
            &state,
            pending.run,
            pending_approval.as_ref(),
        )
    }) {
        drafts.push(expired);
    }
    drafts.push(draft);
    let appended = crate::commit::append(
        store,
        pending.acting,
        Id::new(),
        format!("quiet.finish:{}", pending.run),
        drafts,
        None,
        None,
    )
    .await?;
    Ok(Finished::Completed(appended.events))
}

async fn finish_quiet_cancelled(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    pending: &PendingRun,
    runs: &RunQueue,
    error: &str,
) -> Result<Finished, ApiError> {
    // The recorded Actions rebuild the taint this quiet check already read;
    // the end persists it so a child delivery cannot launder it.
    let taint = neha_bot::run::auto_review::run_taint(store, state, pending.run).await;
    let _gate = runs.gate(pending.bot.id).await;
    if !run_is_active(state, pending.run)? {
        return Ok(Finished::Cancelled);
    }
    let draft = neha_bot::run::finish_run(
        pending.bot.id,
        pending.acting,
        pending.run,
        RunStatus::Cancelled,
        None,
        neha::usage::Usage::default(),
        Some(error.to_owned()),
        Some(taint.tainted),
        Some(taint.external),
        false,
    );
    let pending_approval = neha_bot::run::drafts::load_pending_approvals_for_runs(
        &store.reader(),
        state,
        &[pending.run],
    )
    .await
    .map_err(store_error)?
    .remove(&pending.run);
    let mut drafts = Vec::new();
    if let Some(expired) = state.read().ok().and_then(|state| {
        neha_bot::run::drafts::close_pending_approval_draft_with(
            &state,
            pending.run,
            pending_approval.as_ref(),
        )
    }) {
        drafts.push(expired);
    }
    drafts.push(draft);
    let appended = crate::commit::append(
        store,
        pending.acting,
        Id::new(),
        format!("quiet.cancel:{}", pending.run),
        drafts,
        None,
        None,
    )
    .await?;
    Ok(Finished::Completed(appended.events))
}

/// Runs the Bot loop and records the reply or the failure.
///
/// Steps, replies, and actions are recorded as they happen; the final Message,
/// the finished run, and the starting command's result are written in one
/// transaction, so a retry never sees a finished run without a result. A run
/// whose Computer action waits for an approval returns [`Finished::Waiting`];
/// the approval request is already recorded and the run finishes after the
/// acting User answers.
fn build_run_usage_meter(
    plane: &CommandPlane,
    pending: &PendingRun,
) -> Arc<neha_record::billing::RunUsageMeter> {
    let (space_id, delegated_models) = match plane.delegated_models() {
        Some((space_id, delegated)) => (Some(space_id), Some(Arc::clone(delegated))),
        // A single-Space deployment has no delegated seam but still carries
        // its stable Space identity.
        None => (plane.space_id.parse::<Id>().ok(), None),
    };
    // Both kinds of Thread use the shared Conversation billing category.
    let is_group = pending.chat.is_threaded();
    let mut meter = neha_record::billing::RunUsageMeter::new(
        plane.store.record().clone(),
        plane.expiry.clock(),
        delegated_models,
        space_id,
        pending.acting,
        pending.bot.id,
        pending.bot.name.clone(),
        pending.run,
        neha_record::billing::call_kind_for_run(pending.origin, is_group),
        pending.provider.scope,
        pending.provider.id,
        neha_record::billing::provider_label(&pending.provider),
        pending.model.id,
        pending.model.name.clone(),
        pending.model.pricing.clone(),
    )
    .with_reservations(Arc::clone(&plane.quota_reservations))
    .with_unsynced_deployment(Arc::clone(&plane.unsynced_deployment))
    .with_subject_resolver(plane.identity.subject_resolver())
    .with_shared_audience(is_group);
    if let Some(worker) = plane.worker_runtime.as_ref() {
        meter = meter.with_billing_notifier(crate::workers::billing_notifier_weak(worker));
    }
    Arc::new(meter)
}

/// Origins accepted as this Space's own Thread deep links in a trigger turn.
pub(crate) fn link_allowed_origins(plane: &CommandPlane) -> Vec<String> {
    let mut origins = vec![plane.browser_origin()];
    if let Some(external) = plane.external_origin.as_deref()
        && !origins.iter().any(|origin| origin == external)
    {
        origins.push(external.to_owned());
    }
    origins
}

pub(crate) async fn finish_run(
    plane: &CommandPlane,
    deps: &RunDeps,
    mut pending: PendingRun,
) -> Result<Finished, ApiError> {
    pending.allowed_origins = link_allowed_origins(plane);
    let store: &ProjectedStore = plane.store.as_ref();
    let state: neha_record::state::StateRef<'_> = &plane.state;
    let instructions_only: bool = plane.config.skills.instructions_only;
    let secrets: &Secrets = &plane.secrets;
    let model: &dyn BotModelPort = deps.model.as_ref();
    let _events: &tokio::sync::broadcast::Sender<Arc<Event>> = &plane.events;

    let prerequisite_evidence =
        neha_bot::run::load_prerequisite_evidence(store.backend(), state, pending.run).await;
    let (history_snapshot, mut history) = {
        let (snapshot, state_guard) = load_history_snapshot(store, state, pending.run).await?;
        let history =
            build_history_from_snapshot(&snapshot, &state_guard, &pending, &prerequisite_evidence);
        (snapshot, history)
    };
    let yielded_run = plane.worker_runtime.as_deref().and_then(|worker| {
        let thread = history_snapshot
            .message(pending.message)
            .and_then(|message| message.thread_id);
        worker.yielded_run_for_conversation(pending.chat.id(), pending.bot.id, thread)
    });
    let interrupted_context =
        neha_bot::run::load_interrupted_context(store.backend(), &history_snapshot, yielded_run)
            .await;
    let background_processes = Box::pin(neha_bot::run::load_background_processes(
        store.backend(),
        state,
        &history_snapshot,
    ))
    .await;
    let task_context = Box::pin(neha_bot::run::load_task_context(
        store.backend(),
        &history_snapshot,
    ))
    .await;
    let referenced_threads = if pending.subagent.is_none()
        && !matches!(
            pending.origin,
            neha::record::RunOrigin::Subagent
                | neha::record::RunOrigin::SubagentDelivery
                | neha::record::RunOrigin::ProcessEvent
        ) {
        Box::pin(neha_bot::run::load_referenced_threads_note(
            store.backend(),
            state,
            &history_snapshot,
            &pending.allowed_origins,
        ))
        .await?
    } else {
        None
    };
    let history_cursors =
        neha_bot::run::history_cursors_from_snapshot(&history_snapshot, Some(pending.message));
    let memory_window = if pending.subagent.is_some() {
        None
    } else {
        neha_bot::run::history_memory_window(&history_snapshot, Some(pending.message))
    };
    let memory_cutoff_seq = memory_window.map(|window| window.cutoff_seq);
    if let Some(window) = memory_window {
        let bot_memories = store
            .reader()
            .bot_memories(pending.bot.id, true)
            .await
            .unwrap_or_default();
        neha_bot::run::attach_window_memories(
            state,
            pending.bot.id,
            pending.chat.id(),
            pending.acting,
            &bot_memories,
            &history_cursors,
            &mut history,
            window.has_summary,
            window.cutoff_seq,
        );
    }
    neha_bot::run::append_background_processes(&mut history, background_processes.as_deref());
    neha_bot::run::apply_interrupted_context(
        &mut history,
        &history_cursors,
        memory_window,
        &interrupted_context,
    );
    neha_bot::run::append_task_context(&mut history, task_context.as_deref());
    neha_bot::run::append_referenced_threads_note(&mut history, referenced_threads.as_deref());
    let deployment_oauth_clients =
        deployment_oauth_clients_for_run(plane, pending.bot.id, pending.acting).await?;
    let solo_local = plane.solo_local();
    // The tools and skills one run offers are read once: the estimate reads
    // the prompt they shape, and the run itself uses the same offer.
    let bot_links: &dyn neha_bot::ports::BotLinksPort = deps.plane.links.as_ref();
    let interactive_widgets = deps
        .plane
        .flags
        .is_enabled(neha::flags::FeatureFlag::InteractiveWidgets, pending.acting);
    let webhook_triggers = deps
        .plane
        .flags
        .is_enabled(neha::flags::FeatureFlag::WebhookTriggers, pending.acting);
    let channel_plain_text = store
        .channels()
        .channel_run_origin(pending.run)
        .await
        .ok()
        .flatten()
        .is_some();
    let mut offered = offered_tools_with(
        state,
        store.backend(),
        plane.config.policy.security.clone(),
        &plane.oauth,
        &deployment_oauth_clients,
        Some(&plane.mcp_tools),
        secrets,
        pending.bot.id,
        pending.acting,
        instructions_only,
        solo_local,
        screens_offered(state, &pending, bot_links),
        Some(pending.chat.id()),
        Some(pending.run),
        Some(bot_links),
        None,
        pending.model.context_limit,
        interactive_widgets,
        webhook_triggers,
    )
    .await;
    offer_subagent_tools(&mut offered, pending.subagent, pending.origin);
    offer_multi_computer_tools(&mut offered, state, pending.run, pending.bot.id);
    if channel_plain_text {
        retain_channel_plain_text_tools(&mut offered.tools);
    }
    let thread = history_snapshot
        .message(pending.message)
        .and_then(|message| message.thread_id);
    let raw_offered = Box::new(offered.clone());
    let initial_memory_window = memory_window;
    apply_tool_window_and_builtins(
        state,
        &deps.plane.runtime,
        &pending,
        thread,
        initial_memory_window,
        &history_cursors,
        &mut history,
        &mut offered,
    );
    let attempted = std::sync::Arc::new(AtomicBool::new(false));
    let log = RunLog {
        plane: deps.plane.as_ref(),
        deps,
        bot: pending.bot.id,
        acting: pending.acting,
        run: pending.run,
        chat: pending.chat.id(),
        cwd: pending.cwd.clone(),
        access: pending.access.clone(),
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted: std::sync::Arc::clone(&attempted),
        parts: PromptParts {
            bot_name: pending.bot.name.clone(),
            bot: pending.bot.id,
            chat: pending.chat.id(),
            run: pending.run,
            acting: pending.acting,
            skills: offered.skills.clone(),
            unavailable_mcps: offered.unavailable_mcps.clone(),
            prerequisite_evidence,
            capabilities: neha_bot::run::prompt_capabilities(&pending, offered.screens)
                .with_channel_plain_text(channel_plain_text)
                .with_interactive_widgets(offered.interactive_widgets)
                .with_offers_task_status(
                    offered
                        .tools
                        .iter()
                        .any(|tool| tool.name == neha_loop::tools::PRESENT_TASK_STATUS),
                )
                .with_hosted_computer_availability(hosted_computer_availability(plane, &pending))
                .with_memory_cutoff_seq(memory_cutoff_seq),
            runtime: deps.plane.runtime.clone(),
        },
        history_cursors: history_cursors.clone(),
    };
    let automation_derived =
        neha_bot::run::resolve_subagent_automation_derived(store, state, pending.run).await;
    let budget = || {
        // The Pod is handing this Run to a new owner: the compaction before
        // the first step pays for no Model work. The Run's own loop turns the
        // refusal into a clean drain stop.
        if log.pod_draining() {
            return Err("the Pod is draining".to_owned());
        }
        // Hosted Compute draining refuses Computer tools, not the compaction
        // that prepares a textual step.
        match log.budget_exceeded_with(automation_derived) {
            Some(budget) => Err(budget.message()),
            None => Ok(()),
        }
    };
    let meter = build_run_usage_meter(plane, &pending);
    let cache_key = cache_key_for_run(state, pending.run);
    let compactor = Compactor::new(model, &pending, provider_protocol(&pending.provider)?)
        .with_budget_guard(&budget)
        .with_usage_meter(meter.for_compaction())
        .with_cache_key(cache_key);
    // The pre-run summary must see the prior tool work it is about to replace.
    // Load the traces before compaction; without a compaction they are the
    // traces the Run will read.
    let initial_prior_tool_traces = if pending.subagent.is_none() {
        neha_bot::run::load_prior_tool_traces(store.backend(), &history_snapshot).await
    } else {
        Vec::new()
    };
    let (mut history, history_cursors, memory_window) = Box::pin(compact_history(
        store,
        state,
        &log,
        &compactor,
        &pending,
        &offered,
        history,
        history_cursors,
        memory_window,
        &history_snapshot,
        &interrupted_context.stopped_message_seqs,
        &initial_prior_tool_traces,
    ))
    .await;
    let memory_cutoff_seq = memory_window.map(|window| window.cutoff_seq);
    let compaction_happened = memory_window != initial_memory_window;
    if compaction_happened {
        // Pre-run compaction advanced the window boundary: open a fresh
        // ToolWindow from the live discovered offer and carry over recently
        // used deferred MCP definitions onto the new compaction summary.
        offered = *raw_offered;
        apply_tool_window_and_builtins(
            state,
            &deps.plane.runtime,
            &pending,
            thread,
            memory_window,
            &history_cursors,
            &mut history,
            &mut offered,
        );
    }
    // A pre-run compaction rebuilt the history from the record, so read the
    // prior tool traces against that final snapshot. Without a compaction the
    // snapshot already loaded for the history is authoritative.
    let trace_snapshot = if pending.subagent.is_none() && compaction_happened {
        match load_history_snapshot(store, state, pending.run).await {
            Ok((snapshot, _guard)) => Some(snapshot),
            Err(_) => None,
        }
    } else {
        None
    };
    let prior_tool_traces = if pending.subagent.is_none() {
        if compaction_happened {
            match trace_snapshot.as_ref() {
                Some(snapshot) => {
                    neha_bot::run::load_prior_tool_traces(store.backend(), snapshot).await
                }
                // A failed reload must not replay traces the new summary just
                // covered; fall back to the message-only history.
                None => Vec::new(),
            }
        } else {
            initial_prior_tool_traces
        }
    } else {
        Vec::new()
    };
    neha_bot::run::append_background_processes(&mut history, background_processes.as_deref());
    neha_bot::run::apply_interrupted_context(
        &mut history,
        &history_cursors,
        memory_window,
        &interrupted_context,
    );
    neha_bot::run::append_task_context(&mut history, task_context.as_deref());
    neha_bot::run::append_referenced_threads_note(&mut history, referenced_threads.as_deref());
    // A compacted Conversation can still answer the latest Message from its
    // record; attach a few bounded pointers to the last User turn so the Model
    // knows to read the exact earlier wording. The block is data, never a new
    // turn, and a Run without a summary or a trusted match changes nothing.
    if let Some(hints) = neha_bot::run::recall::recall_history_hints(
        store,
        plane.clock().as_ref(),
        &pending,
        &history_snapshot,
        memory_window,
    )
    .await
    {
        neha_bot::run::attach_recalled_history_hints(&mut history, &hints);
    }
    // Insert replayed tool traces only after every cursor-based annotation and
    // pre-run compaction: those readers map history indices through
    // `history_cursors`, and the loop's own compaction maps Chat Messages past
    // replayed tool work.
    if !prior_tool_traces.is_empty() {
        let snapshot = trace_snapshot.as_ref().unwrap_or(&history_snapshot);
        neha_bot::run::insert_prior_tool_traces(
            &mut history,
            &history_cursors,
            memory_window.is_some_and(|window| window.has_summary),
            snapshot,
            &prior_tool_traces,
        );
    }
    // The finish and loop futures are large in a debug build. Boxing each
    // boundary keeps the pump's poll frames within a worker's stack.
    Box::pin(finish_run_with(
        plane,
        deps,
        FinishInput {
            pending,
            history,
            history_cursors,
            continuation: None,
            resume: None,
            base_usage: neha::usage::Usage::default(),
            recovery: None,
            attempted,
            offered,
            meter: Some(meter),
            channel_plain_text: Some(channel_plain_text),
            memory_cutoff_seq,
            yielded_run,
        },
    ))
    .await
}

/// The one Run a finish call continues, and what the caller already read
/// about it.
///
/// The caller builds it while holding the Run's `PendingRun`; the finish never
/// re-reads these, so a retry continues exactly what it started.
pub(crate) struct FinishInput {
    pub(super) pending: PendingRun,
    pub(super) history: Vec<neha_loop::Message>,
    /// The record cursor of every Chat-history entry in `history`.
    pub(super) history_cursors: Vec<neha_bot::run::HistoryCursor>,
    pub(super) continuation: Option<neha_loop::Continuation>,
    pub(super) resume: Option<Resume>,
    pub(super) base_usage: neha::usage::Usage,
    pub(super) recovery: Option<(u32, Option<neha_record::state::ActionView>)>,
    pub(super) attempted: std::sync::Arc<AtomicBool>,
    pub(super) offered: OfferedTools,
    pub(super) meter: Option<Arc<neha_record::billing::RunUsageMeter>>,
    /// Already-resolved plain-text channel origin when coming from `finish_run`.
    pub(super) channel_plain_text: Option<bool>,
    /// Baseline memory cutoff for the system prompt when window-delta memories
    /// were attached to `history` (`None` on recovery or Subagent Runs, which
    /// keep all active memories in the system prompt).
    pub(super) memory_cutoff_seq: Option<neha::seq::Seq>,
    /// Yielded prior Run in this Conversation/Thread that must be excluded from
    /// interrupted-Run handoff and stopped-message annotation.
    pub(super) yielded_run: Option<Id>,
}

pub(crate) async fn finish_run_with(
    plane: &CommandPlane,
    deps: &RunDeps,
    input: FinishInput,
) -> Result<Finished, ApiError> {
    let FinishInput {
        pending,
        history,
        history_cursors,
        continuation,
        resume,
        base_usage,
        recovery,
        attempted,
        mut offered,
        meter,
        channel_plain_text,
        memory_cutoff_seq,
        yielded_run,
    } = input;
    let store: &ProjectedStore = plane.store.as_ref();
    let state: neha_record::state::StateRef<'_> = &plane.state;
    let blobs: &Blobs = &plane.blobs;
    let local: Option<&LocalSandboxRoot> = plane.local_hosted.as_ref();
    let instructions_only: bool = plane.config.skills.instructions_only;
    let secrets: &Secrets = &plane.secrets;
    let model: &dyn BotModelPort = deps.model.as_ref();
    let events: &tokio::sync::broadcast::Sender<Arc<Event>> = &plane.events;
    let tool_timeout: Duration = deps.tool_timeout;
    let links: &ComputerLinks = &plane.links;
    let screens: &crate::screens::Screens = &plane.screens;
    let locks: &crate::commands::Locks = &plane.locks;
    let runs: &RunQueue = &plane.runs;
    let mut screen_lease_guard = crate::screens::RunScreenLeaseGuard::new(screens, pending.run);

    let computer = pending.computer;
    // A Vault entry that cannot be read no longer stops the run: each
    // action resolves its own entries, delivers the readable ones, and leaves
    // an unreadable one out.
    let space_url = plane
        .runtime
        .lock()
        .map_err(|_| ApiError::internal("runtime state lock"))?
        .url
        .clone();
    let system_env = bot_environment(
        state,
        &plane.bot_runtime,
        space_url.as_deref(),
        &pending,
        links.hosted_workers(),
        links,
    )?;
    let secret = system_env
        .iter()
        .find(|(key, _)| key == "NEHA_BOT_TOKEN")
        .map(|(_, value)| value.clone());
    // The Computer's kind picks the runtime: a hosted Computer runs inside
    // the Space, a local one across its lazy channel. A purely textual Run
    // never binds, so an offline Local Computer does not block the Model; the
    // first Computer tool answers with the bind failure.
    let computer_view = state
        .read()
        .ok()
        .and_then(|state| state.computers.get(&computer).cloned());
    let kind = computer_view.as_ref().map(|view| view.kind.clone());
    let shared = computer_view
        .as_ref()
        .is_some_and(|view| view.sharing == neha::record::ComputerSharing::Shared);
    // A Local Computer prepares `shared/` only when more than one Bot uses it,
    // so a single-Bot machine keeps its Workspace clean.
    let ensure_shared = kind.as_deref() == Some("local")
        && state
            .read()
            .map(|state| computer_users(&state, computer).len() > 1)
            .unwrap_or(false);
    let runtime = match (kind.as_deref(), links.hosted_workers()) {
        (Some("ssh"), _) => {
            // An SSH Computer runs off this process's own client: the Space
            // neither waits for a channel nor creates a directory on the host,
            // and the run's directory is the remote base directory. The
            // settings and their generation come from one snapshot.
            match ssh_runtime(
                Arc::clone(&plane.ssh),
                state,
                computer,
                pending.cwd.as_deref(),
                tool_timeout.saturating_add(TIMEOUT_GRACE),
            )
            .await
            {
                Ok((runtime, _generation)) => runtime,
                Err(error) => {
                    let outcome = RunOutcome::Reply {
                        text: format!("I could not start my Computer: {error}."),
                        usage: neha::usage::Usage::default(),
                        succeeded: false,
                        error_code: None,
                        error: None,
                    };
                    return Box::pin(finish_completion(
                        store,
                        state,
                        &pending,
                        outcome,
                        runs,
                        deps.plane.host.as_ref(),
                        None,
                        None,
                    ))
                    .await
                    .map_err(ApiError::from);
                }
            }
        }
        (Some("local"), _) | (Some("hosted"), true) => {
            if kind.as_deref() == Some("hosted") && pending.cwd.is_some() {
                let outcome = RunOutcome::Reply {
                    text: "I could not start my Computer: a Hosted Computer works only in its working directory."
                        .to_owned(),
                    usage: neha::usage::Usage::default(),
                    succeeded: false,
                    error_code: None,
                    error: None,
                };
                return Box::pin(finish_completion(
                    store,
                    state,
                    &pending,
                    outcome,
                    runs,
                    deps.plane.host.as_ref(),
                    None,
                    None,
                ))
                .await
                .map_err(ApiError::from);
            }
            let hosted = kind.as_deref() == Some("hosted");
            let owner = computer_view
                .as_ref()
                .map_or(pending.acting, |view| view.owner);
            RunRuntime::Remote({
                let mut runtime = RemoteRuntime::lazy(
                    lazy_connector(plane, &pending, computer, owner, hosted, "action"),
                    pending.bot.id,
                    links.ids(),
                    tool_timeout.saturating_add(TIMEOUT_GRACE),
                )
                .with_access(run_access(
                    &pending.access.scoped(pending.computer, pending.computer),
                    pending.cwd.as_deref(),
                ))
                .with_bot_folder(pending.bot.working_dir.clone())
                .with_ensure_shared(ensure_shared)
                .with_workspace(computer_view.as_ref().and_then(|view| {
                    super::computer::pinned_workspace_for_run(
                        plane,
                        pending.run,
                        view.id,
                        &view.kind,
                        &view.working_dir,
                    )
                }));
                if let Some(cwd) = &pending.cwd {
                    runtime = runtime.with_working_dir(cwd);
                }
                if let Some(folder) = &pending.once_grant {
                    runtime = runtime.with_once_grant(folder);
                }
                if let Some(folder) = &pending.once_read_grant {
                    runtime = runtime.with_once_read_grant(folder);
                }
                runtime.with_env(system_env.clone()).with_hosted(hosted)
            })
        }
        _ => {
            if pending.cwd.is_some() {
                let outcome = RunOutcome::Reply {
                    text: "I could not start my Computer: a Hosted Computer works only in its working directory."
                        .to_owned(),
                    usage: neha::usage::Usage::default(),
                    succeeded: false,
                    error_code: None,
                    error: None,
                };
                return Box::pin(finish_completion(
                    store,
                    state,
                    &pending,
                    outcome,
                    runs,
                    deps.plane.host.as_ref(),
                    None,
                    None,
                ))
                .await
                .map_err(ApiError::from);
            }
            // The sandbox sees the whole Computer Workspace at /workspace,
            // so Bots on the same Computer share its files. The run starts in
            // its own Bot's directory inside that tree.
            let Some(local) = local else {
                let outcome = RunOutcome::Reply {
                    text: "I could not start my Computer: this Space has no local sandbox root."
                        .to_owned(),
                    usage: neha::usage::Usage::default(),
                    succeeded: false,
                    error_code: None,
                    error: None,
                };
                return Box::pin(finish_completion(
                    store,
                    state,
                    &pending,
                    outcome,
                    runs,
                    deps.plane.host.as_ref(),
                    None,
                    None,
                ))
                .await
                .map_err(ApiError::from);
            };
            let workspace = plane
                .runtime
                .lock()
                .ok()
                .and_then(|runtime| runtime.hosted_workspace(computer).cloned())
                .unwrap_or_else(|| local.workspace_dir(computer));
            let bot_dir = local.bot_workspace_dir(computer, &pending.bot);
            let bot_path = bot_dir.to_string_lossy().into_owned();
            let shared_dir = workspace.join("shared");
            if shared {
                // A Shared Hosted Computer keeps one directory beside the Bot
                // ones for files more than one Bot uses. A stray file with the
                // name must not stop the run.
                let _ = std::fs::create_dir_all(&shared_dir);
            }
            let prepared = std::fs::create_dir_all(&bot_dir)
                .map_err(|error| error.to_string())
                .and_then(|()| {
                    LocalRuntime::hosted_with_hidden(&workspace, vec![local.root().to_path_buf()])
                        .and_then(|runtime| runtime.with_working_dir(&bot_path))
                        .map_err(|error| error.to_string())
                });
            match prepared {
                Ok(runtime) => RunRuntime::Managed(
                    runtime
                        .with_timeout(tool_timeout)
                        .with_process_manager(plane.local_process_manager(pending.computer))
                        .with_env(system_env.clone()),
                ),
                Err(error) => {
                    let outcome = RunOutcome::Reply {
                        text: format!("I could not start my Computer: {error}"),
                        usage: neha::usage::Usage::default(),
                        succeeded: false,
                        error_code: None,
                        error: None,
                    };
                    return Box::pin(finish_completion(
                        store,
                        state,
                        &pending,
                        outcome,
                        runs,
                        deps.plane.host.as_ref(),
                        None,
                        None,
                    ))
                    .await
                    .map_err(ApiError::from);
                }
            }
        }
    };
    let prerequisite_evidence =
        neha_bot::run::load_prerequisite_evidence(store.backend(), state, pending.run).await;
    let channel_plain_text = match channel_plain_text {
        Some(value) => value,
        None => store
            .channels()
            .channel_run_origin(pending.run)
            .await
            .ok()
            .flatten()
            .is_some(),
    };
    if channel_plain_text {
        retain_channel_plain_text_tools(&mut offered.tools);
    }
    let log = RunLog {
        plane: deps.plane.as_ref(),
        deps,
        bot: pending.bot.id,
        acting: pending.acting,
        run: pending.run,
        chat: pending.chat.id(),
        cwd: pending.cwd.clone(),
        access: pending.access.clone(),
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        card_locks: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        attempted,
        parts: PromptParts {
            bot_name: pending.bot.name.clone(),
            bot: pending.bot.id,
            chat: pending.chat.id(),
            run: pending.run,
            acting: pending.acting,
            skills: offered.skills.clone(),
            unavailable_mcps: offered.unavailable_mcps.clone(),
            prerequisite_evidence,
            capabilities: neha_bot::run::prompt_capabilities(&pending, offered.screens)
                .with_channel_plain_text(channel_plain_text)
                .with_interactive_widgets(offered.interactive_widgets)
                .with_offers_task_status(
                    offered
                        .tools
                        .iter()
                        .any(|tool| tool.name == neha_loop::tools::PRESENT_TASK_STATUS),
                )
                .with_hosted_computer_availability(hosted_computer_availability(plane, &pending))
                .with_memory_cutoff_seq(memory_cutoff_seq),
            runtime: deps.plane.runtime.clone(),
        },
        history_cursors,
    };
    let reasoning_redactor = VaultReasoningRedactor::new(
        secret.clone(),
        system_env.clone(),
        state,
        store.backend(),
        Some(secrets),
        pending.computer,
        pending.bot.id,
        pending.acting,
        pending.run,
    )
    .with_plane(plane);
    let meter = meter.unwrap_or_else(|| build_run_usage_meter(plane, &pending));
    let runtime = RedactingRuntime {
        inner: Arc::new(runtime),
        search_model: Some(RunModelSearchContext {
            provider: pending.provider.clone(),
            model: pending.model.clone(),
            api_key: pending.api_key.as_str().into(),
            meter: Arc::clone(&meter),
        }),
        secret,
        system_env,
        computer,
        state,
        store: store.backend(),
        blobs,
        bot: pending.bot.id,
        run: pending.run,
        instructions_only,
        acting: pending.acting,
        secrets: Some(secrets),
        groups: locks.groups(),
        locks,
        deps: Some(deps),
        log: Some(log.clone()),
        mcp: offered.mcp.clone(),
        screens,
        standing_aside: Mutex::new(None),
        granted: Mutex::new(HashMap::new()),
        last: Mutex::new(None),
        mcp_picture: Mutex::new(None),
        mcp_file_reservations: Mutex::new(Vec::new()),
        plane: Some(plane),
    };
    let run_id = pending.run;
    let result = Box::pin(execute_run(RunExecution {
        store,
        state,
        model,
        events,
        blobs: deps.plane.blobs.as_ref(),
        computer: deps.plane.computer.as_ref(),
        pending,
        history,
        continuation,
        resume,
        base_usage,
        recovery,
        offered,
        runs,
        deps: deps.clone(),
        log,
        reasoning_redactor: &reasoning_redactor,
        runtime,
        provider_protocol,
        meter: Some(meter),
        yielded_run,
    }))
    .await
    .map_err(ApiError::from);
    if matches!(
        result,
        Ok(Finished::Completed(_) | Finished::Cancelled | Finished::Draining)
    ) {
        neha_mcp::forget_session_scope(run_id);
    }
    if matches!(result, Ok(Finished::SteersPending)) {
        screen_lease_guard.keep();
    }
    result
}

/// Reads the Deployment's preconfigured OAuth clients only when the Bot has
/// at least one Streamable HTTP MCP server enabled for this acting User.
///
/// Bots with no HTTP MCP servers avoid an unnecessary Control Plane read and
/// cannot fail a Run when the Deployment plugin store is transiently
/// unavailable.
pub(super) async fn deployment_oauth_clients_for_run(
    plane: &CommandPlane,
    bot: Id,
    acting: Id,
) -> Result<Vec<crate::config::OAuthClientConfig>, ApiError> {
    let needs_http_mcp = plane
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .mcps_of(bot, acting)
        .into_iter()
        .any(|server| server.transport() == neha::record::McpTransport::StreamableHttp);
    if !needs_http_mcp {
        return Ok(Vec::new());
    }
    Ok(plane.deployment_plugins().await?.oauth_clients)
}

/// Returns the Run token this process already issued for one Run, when one is
/// live. Discovery on a resumed Run scrubs its failures with the same token
/// the Run's environment carries.
pub(crate) fn existing_run_token(plane: &CommandPlane, run: Id) -> Option<String> {
    plane
        .bot_runtime
        .lock()
        .ok()?
        .bot_tokens
        .iter()
        .find(|(_, binding)| binding.run == run)
        .map(|(token, _)| token.clone())
}

/// Adjusts one Run's tool offer for Subagents.
///
/// A parent Run gets the Subagent tools unless it is an unattended
/// `ProcessEvent` wake: terminal output must not spawn background Subagents or
/// launder itself into a watched delivery through the anchor User Message. A
/// Board Task defers settlement until its Subagents finish and deliver. A
/// Subagent Run gets the ordinary work tools without the ones that address the
/// User, hold the desktop, or govern the Bot. The built-in `document` group
/// stays: the `office` Skill routes delivery through Subagents, and its
/// document tools are work tools rather than Space or Automation management.
/// The `skill` and `template` groups stay out of a Subagent: saving a Skill or
/// curating a template is an owner 1:1 Chat action only.
pub(crate) fn offer_subagent_tools(
    offered: &mut OfferedTools,
    subagent: Option<Id>,
    origin: neha::record::RunOrigin,
) {
    if subagent.is_some() {
        // A Subagent never reaches the `neha`, `automation`, `skill`, or
        // `template` group or any interactive UI surface (screen, browser,
        // desktop app, or takeover).
        offered.mcp.remove_neha_group();
        offered.mcp.remove_automation_group();
        offered.mcp.remove_skill_group();
        offered.mcp.remove_template_group();
        offered.mcp.remove_containers_group();
        offered.screens = neha_bot::run::ScreenOffer::NONE;
        offered.interactive_widgets = false;
        offered
            .tools
            .retain(|tool| neha_loop::tools::offered_to_subagent(&tool.name));
    } else if origin != neha::record::RunOrigin::ProcessEvent {
        offered.tools.extend(neha_loop::tools::subagent_specs());
    }
}

/// Reconciles one non-Subagent Run's offered tools against its Compaction
/// Window cache, attaches any anchored `<tool-availability-update>` deltas and
/// post-compaction `<loaded-mcp-tools>` carry-over, and inherits built-in
/// on-demand group tools loaded earlier in the same Compaction Window.
#[allow(clippy::too_many_arguments)]
fn apply_tool_window_and_builtins(
    state: neha_record::state::StateRef<'_>,
    runtime: &neha_bot::runtime::SharedRuntime,
    pending: &PendingRun,
    thread: Option<Id>,
    memory_window: Option<neha_bot::run::HistoryMemoryWindow>,
    history_cursors: &[neha_bot::run::HistoryCursor],
    history: &mut [neha_loop::Message],
    offered: &mut OfferedTools,
) {
    if pending.subagent.is_some() {
        return;
    }
    let Some(window) = memory_window else {
        return;
    };
    let carried_mcp = if window.has_summary {
        let mut recent = runtime
            .lock()
            .ok()
            .map(|guard| {
                guard.tool_windows.recent_deferred_mcp_for(
                    pending.bot.id,
                    pending.chat.id(),
                    thread,
                    pending.acting,
                )
            })
            .unwrap_or_default();
        if let Ok(state_guard) = state.read() {
            for name in neha_bot::run::collect_recent_deferred_mcp_names(
                &state_guard,
                pending.bot.id,
                pending.chat.id(),
                thread,
                pending.acting,
                None,
                Some(window.cutoff_seq),
            ) {
                if !recent.contains(&name) {
                    recent.push(name);
                }
            }
        }
        neha_bot::run::render_carried_mcp_definitions(
            &offered.mcp,
            &recent,
            neha_bot::run::COMPACTION_MCP_CARRY_MAX_BYTES,
        )
    } else {
        None
    };
    let key = neha_bot::run::ToolWindowKey {
        bot: pending.bot.id,
        chat: pending.chat.id(),
        thread,
        acting: pending.acting,
        cutoff_seq: window.cutoff_seq,
    };
    let provider_id = pending.provider.id.to_string();
    let builtin_groups = offered.mcp.builtin_group_names();
    let fingerprint = neha_bot::run::tool_window_fingerprint(
        &provider_id,
        &pending.model.name,
        pending.model.context_limit,
        &builtin_groups,
    );
    let summary_offset = usize::from(window.has_summary);
    let current_user_seq = history_cursors
        .iter()
        .enumerate()
        .rev()
        .find_map(|(idx, cursor)| {
            history
                .get(idx + summary_offset)
                .is_some_and(|message| message.role == neha_loop::Role::User)
                .then_some(cursor.seq)
        })
        .or_else(|| history_cursors.last().map(|cursor| cursor.seq));
    let outcome = runtime.lock().ok().map(|mut guard| {
        neha_bot::run::reconcile_tool_window(
            &mut guard.tool_windows,
            key,
            fingerprint,
            current_user_seq,
            offered,
            carried_mcp,
        )
    });
    let mut cached_builtins = Vec::new();
    if let Some(outcome) = outcome {
        if window.has_summary
            && let Some(carried) = outcome.carried_mcp.as_deref()
            && let Some(first) = history.first_mut()
        {
            neha_bot::run::append_carried_mcp_definitions_to_message(first, carried);
        }
        neha_bot::run::attach_tool_availability_updates(
            history_cursors,
            history,
            window.has_summary,
            &outcome.anchored_updates,
        );
        cached_builtins = outcome.inherited_builtins;
    }
    neha_bot::run::restore_window_builtin_tools(
        state,
        pending.bot.id,
        pending.chat.id(),
        thread,
        pending.acting,
        pending.run,
        window.cutoff_seq,
        &cached_builtins,
        &offered.mcp,
        &mut offered.tools,
    );
}

/// Adds the multi-Computer offer when this Run may act on a granted Computer.
///
/// A Run with no grant keeps exactly the schemas it always had, so a single
/// Computer Bot pays no token and its prompt prefix does not move. A Run with
/// a grant takes the optional `computer` argument on every direct Computer
/// tool and on the document tools it may load, so a `document_render` it
/// loads names its target the same way a `read_file` does. A resumed Run
/// restores its loaded schemas from the same catalog after this offer, so the
/// restored `document` schemas carry the argument too.
pub(crate) fn offer_multi_computer_tools(
    offered: &mut OfferedTools,
    state: neha_record::state::StateRef<'_>,
    run: Id,
    bot: Id,
) {
    let Ok(state) = state.read() else {
        return;
    };
    let Some(run) = state.runs.get(&run) else {
        return;
    };
    let Some(bot) = state.bots.get(&bot) else {
        return;
    };
    if neha_bot::computer_access::eligible_granted_computers(&state, run, bot).is_empty() {
        return;
    }
    for tool in &mut offered.tools {
        if neha_loop::tools::offers_computer_parameter(&tool.name) {
            neha_loop::tools::with_computer_parameter(tool);
        }
    }
    offered.mcp.with_computer_parameter();
    offered
        .tools
        .extend(neha_loop::tools::multi_computer_specs());
}

/// Builds the tools one run offers through the command surface's MCP capabilities.
///
/// `context_window` is the Run's Model window in tokens, so the Skills index can
/// keep its descriptions within a share of it; it is passed through to
/// `discover_tools` unchanged.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn offered_tools(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record_sql::store::RecordBackend,
    security: crate::config::SecurityPolicy,
    oauth: &crate::oauth::OAuthClient,
    deployment: &[crate::config::OAuthClientConfig],
    mcp_tools: Option<&crate::commands::mcp_discovery::McpToolsCache>,
    secrets: &Secrets,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    solo_local: bool,
    screens: neha_bot::run::ScreenOffer,
    chat: Option<Id>,
    run: Option<Id>,
    links: Option<&dyn neha_bot::ports::BotLinksPort>,
    run_token: Option<&str>,
    context_window: u32,
    interactive_widgets: bool,
) -> OfferedTools {
    offered_tools_with(
        state,
        store,
        security,
        oauth,
        deployment,
        mcp_tools,
        secrets,
        bot,
        acting,
        instructions_only,
        solo_local,
        screens,
        chat,
        run,
        links,
        run_token,
        context_window,
        interactive_widgets,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn offered_tools_with(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record_sql::store::RecordBackend,
    security: crate::config::SecurityPolicy,
    oauth: &crate::oauth::OAuthClient,
    deployment: &[crate::config::OAuthClientConfig],
    mcp_tools: Option<&crate::commands::mcp_discovery::McpToolsCache>,
    secrets: &Secrets,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    solo_local: bool,
    screens: neha_bot::run::ScreenOffer,
    chat: Option<Id>,
    run: Option<Id>,
    links: Option<&dyn neha_bot::ports::BotLinksPort>,
    run_token: Option<&str>,
    context_window: u32,
    interactive_widgets: bool,
    webhook_triggers: bool,
) -> OfferedTools {
    let mut offered = discover_tools(
        state,
        store,
        secrets,
        bot,
        acting,
        instructions_only,
        solo_local,
        screens,
        run,
        chat,
        links,
        run_token,
        &CommandMcp {
            security,
            oauth,
            deployment,
            mcp_tools,
        },
        context_window,
        interactive_widgets,
        webhook_triggers,
    )
    .await;
    // Thread history, Tasks and handoffs are available on Boards too. A 1:1
    // Chat keeps the read-only Group tools directly when cross-container reads
    // are allowed, and offers `list_my_groups` to a non-Primary Bot so it can
    // find its own Groups and Boards without a `load_tools` turn.
    let (in_group, cross_container_read, manages_space) =
        chat.map_or((false, false, false), |chat| {
            state.read().map_or((false, false, false), |state| {
                let in_group =
                    neha_record::state::StateAccess::is_threaded_container(&*state, chat);
                let cross_container_read = !in_group
                    && has_readable_container(&state, bot, acting)
                    && run.is_some_and(|run| {
                        state.runs.get(&run).is_some_and(|view| {
                            neha_record::state::cross_container_read_allowed(
                                &state, bot, acting, chat, view,
                            )
                        })
                    });
                (
                    in_group,
                    cross_container_read,
                    state.manages_space(bot, acting),
                )
            })
        });
    let task_status_visible = state
        .read()
        .is_ok_and(|state| task_status_visible_for_run(&state, bot, acting, chat));
    if !task_status_visible {
        offered
            .tools
            .retain(|tool| tool.name != neha_loop::tools::PRESENT_TASK_STATUS);
    }
    if !in_group {
        if cross_container_read {
            offered.tools.retain(|tool| {
                tool.name != neha_loop::tools::HANDOFF_TO_BOT
                    && tool.name != neha_loop::tools::CANVAS_EDIT
                    && !(neha_loop::tools::is_task(&tool.name)
                        && tool.name != neha_loop::tools::TASK_LIST)
            });
            if !manages_space
                && !offered
                    .tools
                    .iter()
                    .any(|tool| tool.name == neha_loop::tools::LIST_MY_GROUPS)
            {
                offered.tools.push(neha_loop::tools::list_my_groups_spec());
            }
        } else {
            offered.tools.retain(|tool| {
                tool.name != neha_loop::tools::HANDOFF_TO_BOT
                    && !neha_loop::tools::is_task(&tool.name)
                    && !neha_loop::tools::GROUP_NAMES.contains(&tool.name.as_str())
                    && !neha_loop::tools::CANVAS_NAMES.contains(&tool.name.as_str())
            });
        }
    }
    // The Skill save and Bot template tools are offered on demand only to an
    // eligible owner 1:1 Chat. Each gate reads Hot state and fails closed; the
    // execution handlers re-check it. The loader schema is added when a group
    // is present but nothing else already offered it.
    let skill_open = skill_save::skill_save_tools_open(state, bot, acting, chat, run);
    let template_open = bot_template::bot_template_tools_open(state, bot, acting, chat, run);
    let containers_open =
        self_containers::self_containers_tools_open(state, bot, acting, chat, run);
    attach_authoring_groups(&mut offered, skill_open, template_open, containers_open);
    let channel_plain_text = match run {
        Some(run) => store.channel_run_origin(run).await.ok().flatten().is_some(),
        None => false,
    };
    if channel_plain_text {
        retain_channel_plain_text_tools(&mut offered.tools);
    }
    offered
}

/// Adds the on-demand authoring groups one Run may load.
///
/// The caller decides each group's gate. The loader schema is added when the
/// catalog needs a loader and no other group already offered it, so a Run can
/// never see a group line without `load_tools` to load it.
fn attach_authoring_groups(
    offered: &mut OfferedTools,
    skill_open: bool,
    template_open: bool,
    containers_open: bool,
) {
    if skill_open {
        offered.mcp = offered.mcp.clone().with_skill_group();
    }
    if template_open {
        offered.mcp = offered.mcp.clone().with_template_group();
    }
    if containers_open {
        offered.mcp = offered.mcp.clone().with_containers_group();
    }
    if offered.mcp.needs_loader()
        && !offered
            .tools
            .iter()
            .any(|tool| tool.name == neha_loop::tools::LOAD_TOOLS)
    {
        offered.tools.push(neha_loop::tools::load_tools_spec());
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;

    use neha_bot::run::journal::McpCatalog;
    use neha_loop::tools::LoadToolsCall;
    use serde_json::json;

    use super::{
        OfferedTools, attach_authoring_groups, offer_subagent_tools, task_status_visible_for_run,
        worker_computer_availability,
    };
    use crate::workers::{WorkerConfig, WorkerPhase, WorkerRuntime};
    use neha_bot::run::HostedComputerAvailability;

    /// The Worker runtime one availability test inspects: nothing starts, so
    /// only the state the test writes is ever read.
    fn worker() -> std::sync::Arc<WorkerRuntime> {
        WorkerRuntime::new(WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap()
    }

    #[test]
    fn hosted_computer_availability_follows_the_live_worker_phase() {
        let worker = worker();
        let computer = Id::new();
        // A Computer nothing has started is Available: no queue, no refusal.
        assert_eq!(
            worker_computer_availability(&worker, computer),
            HostedComputerAvailability::Available
        );

        // A Worker waiting in the Supervisor queue tells the Bot to keep
        // talking without Computer tools.
        worker.set_phase(computer, WorkerPhase::Queued);
        assert_eq!(
            worker_computer_availability(&worker, computer),
            HostedComputerAvailability::Queued
        );

        // Once it is up, the guidance disappears with the queue wait.
        worker.set_phase(computer, WorkerPhase::Awake);
        assert_eq!(
            worker_computer_availability(&worker, computer),
            HostedComputerAvailability::Available
        );

        // A refused queue start is a warning that Computer tools will fail,
        // and it outranks an Idle phase while it is recent.
        worker.set_queue_rejected_for_test(computer, neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL);
        assert_eq!(
            worker_computer_availability(&worker, computer),
            HostedComputerAvailability::Busy
        );

        // Once the refusal ages past QUEUE_REJECTED_PROMPT_TTL, the prompt
        // returns to Available instead of warning forever.
        worker.set_queue_rejected_at_for_test(
            computer,
            neha::computer::HOSTED_COMPUTER_BUSY_REFUSAL,
            std::time::Instant::now()
                .checked_sub(
                    crate::workers::QUEUE_REJECTED_PROMPT_TTL + std::time::Duration::from_secs(1),
                )
                .unwrap_or_else(std::time::Instant::now),
        );
        assert_eq!(
            worker_computer_availability(&worker, computer),
            HostedComputerAvailability::Available
        );

        // While the Worker is queued, the queue wait is the state that
        // describes the Computer, not the earlier refusal.
        worker.set_phase(computer, WorkerPhase::Queued);
        assert_eq!(
            worker_computer_availability(&worker, computer),
            HostedComputerAvailability::Queued
        );

        // Another Computer keeps its own answer.
        assert_eq!(
            worker_computer_availability(&worker, Id::new()),
            HostedComputerAvailability::Available
        );
    }

    /// The tools a full offer starts with: every built-in the loop declares.
    fn offered() -> OfferedTools {
        OfferedTools {
            tools: neha_loop::tools::specs(),
            skills: String::new(),
            mcp: McpCatalog::default(),
            unavailable_mcps: Vec::new(),
            screens: neha_bot::run::ScreenOffer::NONE,
            interactive_widgets: true,
        }
    }

    fn names(offered: &OfferedTools) -> Vec<&str> {
        offered
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect()
    }

    #[test]
    fn a_subagent_is_offered_the_process_tools() {
        // A Subagent that drives a coding agent or a dev server needs the
        // whole session family, not only `shell`.
        for name in neha_loop::tools::PROCESS_NAMES {
            let mut tools = offered();
            offer_subagent_tools(
                &mut tools,
                Some(Id::new()),
                neha::record::RunOrigin::Subagent,
            );
            assert!(
                names(&tools).contains(name),
                "{name} is offered to a Subagent"
            );
        }
        let mut parent = offered();
        offer_subagent_tools(&mut parent, None, neha::record::RunOrigin::User);
        assert!(
            names(&parent).contains(&neha_loop::tools::PRESENT_CARD),
            "a non-Subagent Run receives present_card"
        );
        assert!(
            names(&parent).contains(&neha_loop::tools::PRESENT_WIDGET),
            "a non-Subagent Run receives present_widget"
        );
        assert!(
            names(&parent).contains(&neha_loop::tools::PRESENT_TASK_STATUS),
            "a non-Subagent Run starts with present_task_status before visibility filtering"
        );
        assert!(
            parent.interactive_widgets,
            "a non-Subagent Run preserves interactive_widgets capability"
        );
        let mut child = offered();
        offer_subagent_tools(
            &mut child,
            Some(Id::new()),
            neha::record::RunOrigin::Subagent,
        );
        assert!(
            !names(&child).contains(&neha_loop::tools::PRESENT_CARD),
            "a Subagent never receives present_card"
        );
        assert!(
            !names(&child).contains(&neha_loop::tools::PRESENT_WIDGET),
            "a Subagent never receives present_widget"
        );
        assert!(
            !names(&child).contains(&neha_loop::tools::PRESENT_TASK_STATUS),
            "a Subagent never receives present_task_status"
        );
        assert!(
            !child.interactive_widgets,
            "a Subagent clears interactive_widgets capability"
        );
    }

    #[tokio::test]
    async fn present_task_status_is_offered_only_when_the_run_can_see_tasks() {
        use crate::commands::fixtures::TestSpace;
        use neha::record::{EventDraft, EventKind};
        use neha_record::state::StateAccess as _;

        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let primary = Id::new();
        let dedicated = Id::new();
        let outsider = Id::new();
        let primary_chat = Id::new();
        let dedicated_chat = Id::new();
        let outsider_chat = Id::new();
        let group = Id::new();
        let by = neha::record::Author::User(owner);
        let mut drafts = vec![EventDraft::new(
            EventKind::UserJoined,
            by,
            json!({"display_name": "Ada", "is_admin": true}),
        )];
        for (bot, name, chat) in [
            (primary, "Neha", primary_chat),
            (dedicated, "Helper", dedicated_chat),
            (outsider, "Private", outsider_chat),
        ] {
            let bot_computer = Id::new();
            drafts.push(EventDraft::new(
                EventKind::ComputerCreated,
                by,
                json!({"computer": bot_computer, "owner": owner, "kind": "hosted",
                       "workspace": "/tmp/workspace"}),
            ));
            drafts.push(EventDraft::new(
                EventKind::BotCreated,
                by,
                json!({"bot": bot, "owner": owner, "name": name, "computer": bot_computer,
                       "chat": chat}),
            ));
        }
        drafts.push(EventDraft::new(
            EventKind::GroupCreated,
            by,
            json!({"group": group, "owner": owner, "name": "Launch"}),
        ));
        drafts.push(EventDraft::new(
            EventKind::GroupGrantSet,
            by,
            json!({"group": group, "principal": {"kind": "bot", "id": dedicated}, "role": "post"}),
        ));
        let _ = computer;
        space
            .record(Id::new(), "task-status-visibility", drafts, json!({}))
            .await;
        {
            let mut state = space.plane.state.write().unwrap();
            state.primary_bots.insert(owner, primary);
        }
        let state = space.plane.state.read().unwrap();
        assert!(task_status_visible_for_run(
            &state,
            primary,
            owner,
            Some(primary_chat)
        ));
        assert!(task_status_visible_for_run(
            &state,
            dedicated,
            owner,
            Some(dedicated_chat)
        ));
        assert!(!task_status_visible_for_run(
            &state,
            outsider,
            owner,
            Some(outsider_chat)
        ));
        assert!(task_status_visible_for_run(
            &state,
            outsider,
            owner,
            Some(group)
        ));
        let _ = state.is_threaded_container(group);
    }

    async fn offer_for_run(
        space: &crate::commands::fixtures::TestSpace,
        bot: Id,
        acting: Id,
        chat: Id,
        run: Id,
        interactive_widgets: bool,
    ) -> OfferedTools {
        super::offered_tools_with(
            &space.plane.state,
            space.plane.store.backend(),
            crate::config::SecurityPolicy::default(),
            &space.plane.oauth,
            &space.plane.config.mcp.oauth_clients,
            Some(&space.plane.mcp_tools),
            &space.plane.secrets,
            bot,
            acting,
            false,
            space.plane.solo_local(),
            neha_bot::run::ScreenOffer::NONE,
            Some(chat),
            Some(run),
            None,
            None,
            0,
            interactive_widgets,
            false,
        )
        .await
    }

    fn tool_names(offered: &OfferedTools) -> Vec<String> {
        offered.tools.iter().map(|tool| tool.name.clone()).collect()
    }

    #[tokio::test]
    async fn plain_text_channel_removes_present_tools_from_the_offer() {
        use crate::commands::fixtures::TestSpace;
        use neha::record::{EventDraft, EventKind};

        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let ordinary_computer = Id::new();
        let bot = Id::new();
        let ordinary = Id::new();
        let chat = Id::new();
        let ordinary_chat = Id::new();
        let regular_run = Id::new();
        let plaintext_run = Id::new();
        let ordinary_run = Id::new();
        let by = neha::record::Author::User(owner);
        let drafts = vec![
            EventDraft::new(
                EventKind::UserJoined,
                by,
                json!({"display_name": "Ada", "is_admin": true}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                by,
                json!({"computer": computer, "owner": owner, "kind": "hosted",
                       "workspace": "/tmp/workspace"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                by,
                json!({"bot": bot, "owner": owner, "name": "Scout", "computer": computer,
                       "chat": chat}),
            ),
            EventDraft::new(
                EventKind::ComputerCreated,
                by,
                json!({"computer": ordinary_computer, "owner": owner, "kind": "hosted",
                       "workspace": "/tmp/ordinary-workspace"}),
            ),
            EventDraft::new(
                EventKind::BotCreated,
                by,
                json!({"bot": ordinary, "owner": owner, "name": "Helper",
                       "computer": ordinary_computer, "chat": ordinary_chat}),
            ),
            EventDraft::new(
                EventKind::ChatCreated,
                by,
                json!({"chat": ordinary_chat, "owner": owner, "bot": ordinary}),
            ),
            EventDraft::new(
                EventKind::GroupCreated,
                by,
                json!({"group": chat, "owner": owner, "name": "Launch"}),
            ),
            EventDraft::new(
                EventKind::GroupMemberAdded,
                by,
                json!({"group": chat, "member": {"kind": "bot", "id": bot},
                       "added_by": owner}),
            ),
            EventDraft::new(
                EventKind::RunStarted,
                neha::record::Author::Bot(bot),
                json!({"run": regular_run, "chat": chat, "bot": bot,
                       "command": Id::new(), "message": Id::new()}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                neha::record::Author::Bot(bot),
                json!({"run": plaintext_run, "chat": chat, "bot": bot,
                       "command": Id::new(), "message": Id::new()}),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunStarted,
                neha::record::Author::Bot(ordinary),
                json!({"run": ordinary_run, "chat": ordinary_chat, "bot": ordinary,
                       "command": Id::new(), "message": Id::new()}),
            )
            .acting(owner),
        ];
        let _ = space
            .record(Id::new(), "plaintext-offer", drafts, json!({}))
            .await;
        {
            let mut state = space.plane.state.write().unwrap();
            state.primary_bots.insert(owner, bot);
            for run in [regular_run, plaintext_run, ordinary_run] {
                state.runs.get_mut(&run).unwrap().origin_attended = true;
                state.attended_runs.insert(run);
            }
        }
        space
            .plane
            .store
            .channels()
            .record_channel_run_origin(plaintext_run, Id::new())
            .await
            .unwrap();
        space
            .plane
            .store
            .channels()
            .record_channel_run_origin(ordinary_run, Id::new())
            .await
            .unwrap();

        let regular = offer_for_run(&space, bot, owner, chat, regular_run, true).await;
        let regular_names = tool_names(&regular);
        for name in [
            neha_loop::tools::PRESENT_CARD,
            neha_loop::tools::PRESENT_TASK_STATUS,
            neha_loop::tools::PRESENT_WIDGET,
        ] {
            assert!(
                regular_names.contains(&name.to_owned()),
                "non-plaintext Group Run keeps {name}: {regular_names:?}"
            );
        }

        let plaintext = offer_for_run(&space, bot, owner, chat, plaintext_run, true).await;
        let plaintext_names = tool_names(&plaintext);
        for name in [
            neha_loop::tools::PRESENT_CARD,
            neha_loop::tools::PRESENT_TASK_STATUS,
            neha_loop::tools::PRESENT_WIDGET,
        ] {
            assert!(
                !plaintext_names.contains(&name.to_owned()),
                "plaintext Group Run drops {name}: {plaintext_names:?}"
            );
        }

        // A plain-text 1:1 Run with no readable Group drops the present tools
        // and the cross-container read tools too.
        let ordinary_offer =
            offer_for_run(&space, ordinary, owner, ordinary_chat, ordinary_run, true).await;
        let ordinary_names = tool_names(&ordinary_offer);
        for name in [
            neha_loop::tools::PRESENT_CARD,
            neha_loop::tools::PRESENT_TASK_STATUS,
            neha_loop::tools::PRESENT_WIDGET,
            neha_loop::tools::GROUP_READ,
            neha_loop::tools::GROUP_SEARCH,
            neha_loop::tools::CANVAS_READ,
            neha_loop::tools::TASK_LIST,
            neha_loop::tools::LIST_MY_GROUPS,
        ] {
            assert!(
                !ordinary_names.contains(&name.to_owned()),
                "plaintext 1:1 Run with no readable Group drops {name}: {ordinary_names:?}"
            );
        }
    }

    #[tokio::test]
    async fn one_to_one_without_readable_containers_drops_cross_container_read_tools() {
        use crate::commands::fixtures::TestSpace;
        use neha::record::{EventDraft, EventKind};

        let space = TestSpace::open().await;
        let owner = Id::new();
        let primary = Id::new();
        let ordinary = Id::new();
        let primary_chat = Id::new();
        let ordinary_chat = Id::new();
        let primary_run = Id::new();
        let ordinary_run = Id::new();
        let by = neha::record::Author::User(owner);
        let mut drafts = vec![EventDraft::new(
            EventKind::UserJoined,
            by,
            json!({"display_name": "Ada", "is_admin": true}),
        )];
        for (bot, name, chat) in [
            (primary, "Neha", primary_chat),
            (ordinary, "Scout", ordinary_chat),
        ] {
            let computer = Id::new();
            drafts.push(EventDraft::new(
                EventKind::ComputerCreated,
                by,
                json!({"computer": computer, "owner": owner, "kind": "hosted",
                       "workspace": "/tmp/workspace"}),
            ));
            drafts.push(EventDraft::new(
                EventKind::BotCreated,
                by,
                json!({"bot": bot, "owner": owner, "name": name, "computer": computer,
                       "chat": chat}),
            ));
            drafts.push(EventDraft::new(
                EventKind::ChatCreated,
                by,
                json!({"chat": chat, "owner": owner, "bot": bot}),
            ));
        }
        for (run, bot, chat) in [
            (primary_run, primary, primary_chat),
            (ordinary_run, ordinary, ordinary_chat),
        ] {
            drafts.push(
                EventDraft::new(
                    EventKind::RunStarted,
                    neha::record::Author::Bot(bot),
                    json!({"run": run, "chat": chat, "bot": bot,
                           "command": Id::new(), "message": Id::new()}),
                )
                .acting(owner),
            );
        }
        let _ = space
            .record(Id::new(), "empty-group-offer", drafts, json!({}))
            .await;
        {
            let mut state = space.plane.state.write().unwrap();
            state.primary_bots.insert(owner, primary);
            for run in [primary_run, ordinary_run] {
                state.runs.get_mut(&run).unwrap().origin_attended = true;
                state.attended_runs.insert(run);
            }
        }

        let cross_tools = [
            neha_loop::tools::GROUP_READ,
            neha_loop::tools::GROUP_SEARCH,
            neha_loop::tools::CANVAS_READ,
            neha_loop::tools::TASK_LIST,
            neha_loop::tools::LIST_MY_GROUPS,
        ];
        for (label, bot, chat, run) in [
            ("ordinary", ordinary, ordinary_chat, ordinary_run),
            ("primary", primary, primary_chat, primary_run),
        ] {
            let offered = offer_for_run(&space, bot, owner, chat, run, false).await;
            let names = tool_names(&offered);
            for tool in cross_tools {
                assert!(
                    !names.contains(&tool.to_owned()),
                    "{label} 1:1 with no readable containers drops {tool}: {names:?}"
                );
            }
            if label == "ordinary" {
                assert!(
                    !names.contains(&neha_loop::tools::PRESENT_TASK_STATUS.to_owned()),
                    "ordinary 1:1 Bot with no readable container drops present_task_status: {names:?}"
                );
            } else {
                assert!(
                    names.contains(&neha_loop::tools::PRESENT_TASK_STATUS.to_owned()),
                    "Primary Bot keeps present_task_status: {names:?}"
                );
            }
        }

        let group = Id::new();
        let mut drafts = vec![EventDraft::new(
            EventKind::GroupCreated,
            by,
            json!({"group": group, "owner": owner, "name": "Launch"}),
        )];
        for bot in [primary, ordinary] {
            drafts.push(EventDraft::new(
                EventKind::GroupGrantSet,
                by,
                json!({"group": group, "principal": {"kind": "bot", "id": bot},
                       "role": "post"}),
            ));
        }
        let _ = space
            .record(Id::new(), "readable-group", drafts, json!({}))
            .await;

        for (label, bot, chat, run) in [
            ("ordinary", ordinary, ordinary_chat, ordinary_run),
            ("primary", primary, primary_chat, primary_run),
        ] {
            let offered = offer_for_run(&space, bot, owner, chat, run, false).await;
            let names = tool_names(&offered);
            for tool in [
                neha_loop::tools::GROUP_READ,
                neha_loop::tools::GROUP_SEARCH,
                neha_loop::tools::CANVAS_READ,
                neha_loop::tools::TASK_LIST,
            ] {
                assert!(
                    names.contains(&tool.to_owned()),
                    "{label} 1:1 with a readable Group restores {tool}: {names:?}"
                );
            }
            if label == "ordinary" {
                assert!(
                    names.contains(&neha_loop::tools::LIST_MY_GROUPS.to_owned()),
                    "ordinary 1:1 Bot restores list_my_groups: {names:?}"
                );
            } else {
                assert!(
                    !names.contains(&neha_loop::tools::LIST_MY_GROUPS.to_owned()),
                    "Primary Bot keeps list_my_groups out: {names:?}"
                );
            }
        }
    }

    #[test]
    fn a_granted_run_offers_and_restores_the_document_tools_with_the_computer_argument() {
        use crate::commands::fixtures::{bot_view, private_chat, run_view};
        use neha::record::{RecordedCall, RunReply};
        use neha_record::entities::recorded_computer;
        use neha_record::state::{SharedState, State, StateCollections as _};
        use serde_json::json;

        use super::offer_multi_computer_tools;

        fn computer_argument(spec: &neha_loop::ToolSpec) -> Option<&serde_json::Value> {
            spec.parameters.get("properties")?.get("computer")
        }

        /// A Run on its owner's private Chat that recorded one `load_tools`
        /// answer for the document group, with `granted` extra Computers.
        fn run_with_loaded_documents(granted: bool) -> (SharedState, Id, Id) {
            let run = Id::new();
            let bot = bot_view();
            let mut view = run_view(None);
            view.id = run;
            view.bot = bot.id;
            view.chat = bot.chat;
            view.acting = bot.owner;
            view.computer = Some(bot.computer);
            view.origin_attended = true;
            let mut state = State::default();
            let home = recorded_computer(
                bot.computer,
                bot.owner,
                "hosted".to_owned(),
                "/home/ada".to_owned(),
                "Home".to_owned(),
                neha::record::ComputerSharing::Exclusive,
                false,
                None,
                None,
                None,
            )
            .expect("a Home Computer view");
            state.computers.insert(bot.computer, home);
            state.computer_order.push(bot.computer);
            state.bots.insert(bot.id, bot.clone());
            state.runs.insert(run, view);
            state.attended_runs.insert(run);
            state.chats.insert(bot.chat, private_chat(&bot));
            if granted {
                for name in ["Laptop", "Studio"] {
                    let computer = Id::new();
                    let view = recorded_computer(
                        computer,
                        bot.owner,
                        "local".to_owned(),
                        "/home/ada".to_owned(),
                        name.to_owned(),
                        neha::record::ComputerSharing::Shared,
                        false,
                        None,
                        None,
                        None,
                    )
                    .expect("a granted Local Computer view");
                    state.computers.insert(computer, view);
                    state.computer_order.push(computer);
                    state.insert_computer_grant((computer, bot.id));
                }
            }
            state.replies.insert(
                run,
                vec![RunReply {
                    run,
                    step: 1,
                    consumed_steers: Vec::new(),
                    content: None,
                    calls: vec![RecordedCall {
                        call: "load-0".to_owned(),
                        tool: neha_loop::tools::LOAD_TOOLS.to_owned(),
                        server: None,
                        model_name: None,
                        arguments: json!({}),
                        refused: None,
                    }],
                    usage: None,
                    decision: None,
                    consumed_deliveries: Vec::new(),
                    web_activities: Vec::new(),
                }],
            );
            state.memory_answers.insert(
                (run, 1, "load-0".to_owned()),
                json!({ "loaded": neha_loop::tools::DOCUMENT_NAMES }).to_string(),
            );
            (SharedState::from_state(state), run, bot.id)
        }

        fn offered_documents() -> OfferedTools {
            let mut offered = offered();
            offered.mcp = McpCatalog::default().with_document_group();
            offered
        }

        // A Run with a granted Computer takes the argument on its direct file
        // tools, on the loaded document tools, and on the same tools a resumed
        // Run restores from its recorded answer.
        let (state, run, bot) = run_with_loaded_documents(true);
        let mut offered = offered_documents();
        offer_multi_computer_tools(&mut offered, &state, run, bot);
        assert!(names(&offered).contains(&neha_loop::tools::LIST_COMPUTERS));
        let read_file = offered
            .tools
            .iter()
            .find(|tool| tool.name == neha_loop::tools::READ_FILE)
            .expect("read_file is a direct tool");
        assert!(computer_argument(read_file).is_some());
        for name in neha_loop::tools::DOCUMENT_NAMES {
            assert!(
                computer_argument(&offered.mcp.spec(name).expect("the document group")).is_some(),
                "the catalog's {name} schema takes `computer`"
            );
        }
        neha_bot::run::restore_loaded_tools(&state, run, &offered.mcp, &mut offered.tools);
        for name in neha_loop::tools::DOCUMENT_NAMES {
            let restored = offered
                .tools
                .iter()
                .find(|tool| tool.name == name)
                .unwrap_or_else(|| panic!("{name} is restored from the recorded answer"));
            let argument = computer_argument(restored)
                .unwrap_or_else(|| panic!("a restored {name} schema takes `computer`"));
            assert_eq!(argument["type"], "string", "{argument}");
        }

        // A Run with no grant keeps the single-Computer schemas it always had.
        let (state, run, bot) = run_with_loaded_documents(false);
        let mut offered = offered_documents();
        offer_multi_computer_tools(&mut offered, &state, run, bot);
        assert!(!names(&offered).contains(&neha_loop::tools::LIST_COMPUTERS));
        assert!(
            computer_argument(&offered.mcp.spec(neha_loop::tools::DOCUMENT_RENDER).unwrap())
                .is_none()
        );
        neha_bot::run::restore_loaded_tools(&state, run, &offered.mcp, &mut offered.tools);
        for name in neha_loop::tools::DOCUMENT_NAMES {
            let restored = offered
                .tools
                .iter()
                .find(|tool| tool.name == name)
                .unwrap_or_else(|| panic!("{name} is restored from the recorded answer"));
            assert!(
                computer_argument(restored).is_none(),
                "a single-Computer Run never sees `computer`: {}",
                restored.parameters
            );
        }
    }

    #[test]
    fn a_clean_schedule_automation_offers_the_multi_computer_tools_but_a_watcher_does_not() {
        use crate::commands::fixtures::{bot_view, private_chat, run_view};
        use neha_record::entities::recorded_computer;
        use neha_record::state::{SharedState, State, StateCollections as _};
        use serde_json::json;

        use super::offer_multi_computer_tools;

        fn computer_argument(spec: &neha_loop::ToolSpec) -> Option<&serde_json::Value> {
            spec.parameters.get("properties")?.get("computer")
        }

        fn build(trigger: serde_json::Value) -> (SharedState, Id, Id) {
            let bot = bot_view();
            let home = recorded_computer(
                bot.computer,
                bot.owner,
                "hosted".to_owned(),
                "/tmp/workspace".to_owned(),
                "Space Computer".to_owned(),
                neha::record::ComputerSharing::Shared,
                false,
                None,
                None,
                None,
            )
            .expect("the Hosted Home Computer");
            let pluto = recorded_computer(
                Id::new(),
                bot.owner,
                "local".to_owned(),
                "/data".to_owned(),
                "pluto".to_owned(),
                neha::record::ComputerSharing::Shared,
                false,
                None,
                None,
                None,
            )
            .expect("the granted Local Computer");
            let pluto_id = pluto.id;
            let mut state = State::default();
            state.computers.insert(home.id, home);
            state.computer_order.push(bot.computer);
            state.computers.insert(pluto_id, pluto);
            state.computer_order.push(pluto_id);
            state.insert_computer_grant((pluto_id, bot.id));
            state.bots.insert(bot.id, bot.clone());
            state.chats.insert(bot.chat, private_chat(&bot));
            let work = Id::new();
            let mut automation: neha_record::state::AutomationView =
                serde_json::from_value(json!({
                    "work": work,
                    "bot": bot.id,
                    "conversation": bot.chat,
                    "creator": bot.owner,
                    "name": "pluto disk check",
                    "trigger": trigger,
                    "prompt": "Check pluto's disks.",
                    "time_zone": "UTC",
                    "paused": false,
                    "done": false,
                    "next_due": null,
                    "failures": 0,
                    "seq": "1",
                }))
                .expect("the Automation view");
            automation.prompt_author = Some(bot.owner);
            state.automation.insert(work, automation);
            let run = Id::new();
            let mut view = run_view(None);
            view.id = run;
            view.bot = bot.id;
            view.chat = bot.chat;
            view.acting = bot.owner;
            view.origin = neha::record::RunOrigin::Automation;
            view.automation = Some(work);
            view.automation_scheduled_at = Some(neha::time::Timestamp::UNIX_EPOCH);
            view.quiet = false;
            view.computer = Some(bot.computer);
            state.runs.insert(run, view);
            (SharedState::from_state(state), run, bot.id)
        }

        let (state, run, bot) = build(json!({"kind": "schedule", "every_seconds": 3600}));
        let mut clean = offered();
        offer_multi_computer_tools(&mut clean, &state, run, bot);
        assert!(names(&clean).contains(&neha_loop::tools::LIST_COMPUTERS));
        assert!(names(&clean).contains(&neha_loop::tools::TRANSFER_FILE));
        let shell = clean
            .tools
            .iter()
            .find(|tool| tool.name == neha_loop::tools::SHELL)
            .expect("the shell tool");
        assert!(
            computer_argument(shell).is_some(),
            "the clean Schedule Automation's shell accepts `computer`"
        );

        let (state, run, bot) =
            build(json!({"kind": "watch", "command": "df -h", "every_seconds": 300}));
        let mut watcher = offered();
        offer_multi_computer_tools(&mut watcher, &state, run, bot);
        assert!(!names(&watcher).contains(&neha_loop::tools::LIST_COMPUTERS));
        let shell = watcher
            .tools
            .iter()
            .find(|tool| tool.name == neha_loop::tools::SHELL)
            .expect("the shell tool");
        assert!(
            computer_argument(shell).is_none(),
            "a Watcher never receives the multi-Computer tool surface"
        );
    }

    #[test]
    fn a_subagent_reads_the_canvas_but_is_never_offered_the_edit() {
        let mut tools = offered();
        offer_subagent_tools(
            &mut tools,
            Some(Id::new()),
            neha::record::RunOrigin::Subagent,
        );

        let names = names(&tools);
        assert!(
            names.contains(&neha_loop::tools::CANVAS_READ),
            "a Subagent reads the Canvas"
        );
        assert!(
            !names.contains(&neha_loop::tools::CANVAS_EDIT),
            "a Subagent never edits the Canvas"
        );
        assert!(names.contains(&neha_loop::tools::GROUP_READ));
        assert!(names.contains(&neha_loop::tools::GROUP_SEARCH));
        assert!(
            names.contains(&neha_loop::tools::LIBRARY_SEARCH),
            "a Subagent searches the Library"
        );
    }

    #[test]
    fn a_subagent_keeps_the_mcp_loader_and_the_bots_static_tools() {
        // An on-demand offer holds the loader instead of the server schemas.
        // A schema some parent Run loaded never reaches this offer: a load
        // appends to that Run's request alone, and `restore_loaded_tools`
        // reads one Run's recorded answers (`bot::run::execute` tests cover
        // that isolation).
        let mut tools = offered();
        tools.tools.push(neha_loop::tools::load_tools_spec());
        // A direct catalog's schema is part of the Bot's static offer, so a
        // Subagent keeps it like every other work tool.
        tools.tools.push(neha_loop::ToolSpec {
            name: "mcp__docs__search".to_owned(),
            description: "Search the docs.".to_owned(),
            parameters: serde_json::json!({"type": "object"}),
        });
        offer_subagent_tools(
            &mut tools,
            Some(Id::new()),
            neha::record::RunOrigin::Subagent,
        );

        let names = names(&tools);
        assert!(
            names.contains(&neha_loop::tools::LOAD_TOOLS),
            "a Subagent loads its own server schemas: {names:?}"
        );
        assert!(
            names.contains(&"mcp__docs__search"),
            "a Subagent keeps the Bot's static schema: {names:?}"
        );
    }

    #[test]
    fn a_subagent_never_reaches_the_neha_group() {
        let mut tools = offered();
        tools.mcp = McpCatalog::default().with_neha_group();
        tools.tools.push(neha_loop::tools::load_tools_spec());
        offer_subagent_tools(
            &mut tools,
            Some(Id::new()),
            neha::record::RunOrigin::Subagent,
        );

        assert!(
            !tools.mcp.has_builtin(),
            "the Subagent's catalog carries no neha group"
        );
        assert!(
            tools.mcp.resolve(neha_loop::tools::SPACE_INFO).is_none(),
            "a space_* name is not found for a Subagent"
        );
        assert!(
            names(&tools).contains(&neha_loop::tools::LOAD_TOOLS),
            "a Subagent keeps the loader it was offered"
        );
    }

    #[test]
    fn a_subagent_never_reaches_the_automation_group() {
        let mut tools = offered();
        tools.mcp = McpCatalog::default().with_automation_group();
        tools.tools.push(neha_loop::tools::load_tools_spec());
        // A legacy recorded Automation call may already have added its schema
        // to the offer; the Subagent lane still strips it.
        tools.tools.extend(neha_loop::tools::automation_specs());
        offer_subagent_tools(
            &mut tools,
            Some(Id::new()),
            neha::record::RunOrigin::Subagent,
        );

        assert!(
            !tools.mcp.has_builtin(),
            "the Subagent's catalog carries no built-in group"
        );
        assert!(!tools.mcp.has_automation_group());
        for name in neha_loop::tools::AUTOMATION_NAMES {
            assert!(
                tools.mcp.resolve(name).is_none(),
                "a Subagent cannot load {name}"
            );
            assert!(
                !names(&tools).contains(&name),
                "a Subagent is never offered {name}: {:?}",
                names(&tools)
            );
        }
        assert!(
            names(&tools).contains(&neha_loop::tools::LOAD_TOOLS),
            "a Subagent keeps the loader it was offered"
        );

        // A parent Run keeps the group it loaded.
        let mut parent = offered();
        parent.mcp = McpCatalog::default().with_automation_group();
        offer_subagent_tools(&mut parent, None, neha::record::RunOrigin::User);
        assert!(parent.mcp.has_automation_group());
        assert!(
            parent
                .mcp
                .resolve(neha_loop::tools::AUTOMATION_CREATE)
                .is_some(),
            "a main Run keeps the Automation group"
        );
    }

    #[test]
    fn a_subagent_keeps_the_document_group() {
        // The `office` Skill delivers through Subagents too, so the document
        // tools are work tools a Subagent keeps loading, unlike the `neha`
        // and `automation` groups its lane strips.
        let mut tools = offered();
        tools.mcp = McpCatalog::default()
            .with_automation_group()
            .with_document_group();
        tools.tools.push(neha_loop::tools::load_tools_spec());
        // A schema the Bot's office work already loaded stays like every
        // other work tool the offer names.
        tools.tools.extend(neha_loop::tools::document_specs());
        offer_subagent_tools(
            &mut tools,
            Some(Id::new()),
            neha::record::RunOrigin::Subagent,
        );

        assert!(
            !tools.mcp.has_automation_group(),
            "the Subagent lane still strips the Automation group"
        );
        assert!(tools.mcp.has_document_group(), "the document group stays");
        for name in neha_loop::tools::DOCUMENT_NAMES {
            assert!(tools.mcp.resolve(name).is_some(), "a Subagent loads {name}");
            assert!(
                names(&tools).contains(&name),
                "a Subagent keeps the {} schema it was offered: {:?}",
                name,
                names(&tools)
            );
        }
        assert!(
            names(&tools).contains(&neha_loop::tools::LOAD_TOOLS),
            "a Subagent keeps the loader it was offered"
        );
    }

    #[test]
    fn a_board_task_run_is_offered_the_subagent_tools() {
        // A Board Task defers settlement until its Subagents deliver, so the
        // origin no longer decides whether the parent may spawn them.
        let mut tools = offered();
        tools.tools.retain(|tool| {
            !neha_loop::tools::subagent_specs()
                .iter()
                .any(|spec| spec.name == tool.name)
        });
        offer_subagent_tools(&mut tools, None, neha::record::RunOrigin::BoardTask);

        let names = names(&tools);
        for spec in neha_loop::tools::subagent_specs() {
            assert!(
                names.contains(&spec.name.as_str()),
                "a Board Task Run is offered {}: {names:?}",
                spec.name
            );
        }
    }

    #[test]
    fn a_process_event_wake_is_never_offered_subagent_tools() {
        let mut tools = offered();
        offer_subagent_tools(&mut tools, None, neha::record::RunOrigin::ProcessEvent);

        let names = names(&tools);
        for spec in neha_loop::tools::subagent_specs() {
            assert!(
                !names.contains(&spec.name.as_str()),
                "a ProcessEvent wake must not be offered {}: {names:?}",
                spec.name
            );
        }
    }

    #[test]
    fn the_resident_offer_never_carries_skill_save_or_bot_template_tools() {
        let tools = offered();
        for name in [
            neha_loop::tools::SKILL_SAVE,
            neha_loop::tools::BOT_TEMPLATE_INSPECT,
            neha_loop::tools::BOT_TEMPLATE_STAGE,
        ] {
            assert!(
                !names(&tools).contains(&name),
                "{name} is loaded on demand, never in the resident offer"
            );
            assert!(
                tools.mcp.resolve(name).is_none(),
                "the default catalog holds no authoring group"
            );
        }
        assert!(
            !neha_loop::tools::specs().iter().any(|spec| matches!(
                spec.name.as_str(),
                "skill_save" | "bot_template_inspect" | "bot_template_stage"
            )),
            "no authoring tool enters the default vocabulary"
        );
    }

    #[test]
    fn an_owner_chat_mounts_the_skill_and_template_groups_and_loads_them_in_one_call() {
        let mut tools = offered();
        attach_authoring_groups(&mut tools, true, true, true);

        assert!(tools.mcp.has_skill_group());
        assert!(tools.mcp.has_template_group());
        assert!(tools.mcp.has_containers_group());
        assert!(
            names(&tools).contains(&neha_loop::tools::LOAD_TOOLS),
            "a group never mounts without the loader"
        );
        for name in [
            neha_loop::tools::SKILL_SAVE,
            neha_loop::tools::BOT_TEMPLATE_INSPECT,
            neha_loop::tools::BOT_TEMPLATE_STAGE,
            neha_loop::tools::CREATE_BOARD,
            neha_loop::tools::CREATE_GROUP,
        ] {
            assert!(
                !names(&tools).contains(&name),
                "{name} stays on demand even when its group is offered"
            );
        }
        // The exact tool names load their schemas in one call, without a
        // preliminary search.
        let loaded = tools.mcp.load(&LoadToolsCall {
            tools: vec![
                neha_loop::tools::SKILL_SAVE.to_owned(),
                neha_loop::tools::BOT_TEMPLATE_INSPECT.to_owned(),
                neha_loop::tools::BOT_TEMPLATE_STAGE.to_owned(),
                neha_loop::tools::CREATE_BOARD.to_owned(),
                neha_loop::tools::CREATE_GROUP.to_owned(),
                neha_loop::tools::PRESENT_ACTION.to_owned(),
            ],
            ..Default::default()
        });
        let answer: serde_json::Value = serde_json::from_str(&loaded.text).unwrap();
        assert_eq!(
            answer["loaded"],
            json!([
                neha_loop::tools::SKILL_SAVE,
                neha_loop::tools::BOT_TEMPLATE_INSPECT,
                neha_loop::tools::BOT_TEMPLATE_STAGE,
                neha_loop::tools::CREATE_BOARD,
                neha_loop::tools::CREATE_GROUP,
                neha_loop::tools::PRESENT_ACTION
            ])
        );
        assert_eq!(loaded.specs.len(), 6);
    }

    #[test]
    fn a_closed_scene_mounts_no_authoring_group_and_an_on_demand_group_adds_the_loader() {
        // A scene the gates refuse mounts neither group, so it pays no
        // authoring line and no loader.
        let mut closed = offered();
        attach_authoring_groups(&mut closed, false, false, false);
        assert!(!closed.mcp.has_builtin());
        assert!(
            !names(&closed).contains(&neha_loop::tools::LOAD_TOOLS),
            "an offer with nothing on demand has no loader"
        );

        // A skill group that is the only on-demand group still brings the
        // loader, so the Model can load `skill_save`.
        let mut skill_only = offered();
        attach_authoring_groups(&mut skill_only, true, false, false);
        assert!(skill_only.mcp.has_skill_group());
        assert!(!skill_only.mcp.has_template_group());
        assert!(!skill_only.mcp.has_containers_group());
        assert!(names(&skill_only).contains(&neha_loop::tools::LOAD_TOOLS));

        // A loader another group already offered is not duplicated.
        let mut with_loader = offered();
        with_loader.tools.push(neha_loop::tools::load_tools_spec());
        attach_authoring_groups(&mut with_loader, true, true, true);
        let loader_count = names(&with_loader)
            .into_iter()
            .filter(|name| *name == neha_loop::tools::LOAD_TOOLS)
            .count();
        assert_eq!(loader_count, 1);
    }

    #[test]
    fn a_subagent_never_reaches_the_skill_or_template_group() {
        let mut tools = offered();
        tools.mcp = McpCatalog::default()
            .with_automation_group()
            .with_skill_group()
            .with_template_group()
            .with_containers_group();
        tools.tools.push(neha_loop::tools::load_tools_spec());
        offer_subagent_tools(
            &mut tools,
            Some(Id::new()),
            neha::record::RunOrigin::Subagent,
        );

        assert!(!tools.mcp.has_skill_group());
        assert!(!tools.mcp.has_containers_group());
        assert!(!tools.mcp.has_template_group());
        assert!(!tools.mcp.has_automation_group());
        for name in [
            neha_loop::tools::SKILL_SAVE,
            neha_loop::tools::BOT_TEMPLATE_INSPECT,
            neha_loop::tools::BOT_TEMPLATE_STAGE,
        ] {
            assert!(
                tools.mcp.resolve(name).is_none(),
                "a Subagent cannot load {name}"
            );
            assert!(
                !names(&tools).contains(&name),
                "a Subagent is never offered {name}: {:?}",
                names(&tools)
            );
        }
        assert!(
            names(&tools).contains(&neha_loop::tools::LOAD_TOOLS),
            "a Subagent keeps the loader it was offered"
        );

        // A parent Run in its owner Chat keeps the groups it loaded.
        let mut parent = offered();
        parent.mcp = McpCatalog::default()
            .with_skill_group()
            .with_template_group();
        offer_subagent_tools(&mut parent, None, neha::record::RunOrigin::User);
        assert!(parent.mcp.has_skill_group());
        assert!(parent.mcp.has_template_group());
        assert!(parent.mcp.resolve(neha_loop::tools::SKILL_SAVE).is_some());
        assert!(
            parent
                .mcp
                .resolve(neha_loop::tools::BOT_TEMPLATE_STAGE)
                .is_some()
        );
    }
}
