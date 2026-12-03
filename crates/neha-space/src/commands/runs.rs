//! Run admission, command handling, and Computer tool execution.
//!
//! This module owns the command handlers, recovery entry points, and the
//! command-side MCP and Computer adapters. Model execution, prompt projection,
//! and completion writes live in [`crate::runs::runtime`].

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{
    STANDARD as BASE64_STANDARD, STANDARD_NO_PAD as BASE64_STANDARD_NO_PAD,
    URL_SAFE as BASE64_URL_SAFE, URL_SAFE_NO_PAD as BASE64_URL_SAFE_NO_PAD,
};

use neha::id::Id;
#[cfg(test)]
use neha::record::ActionStatus as RecordedActionStatus;
use neha::record::{
    APP_CARD_KIND, Author, CardData, Event, EventDraft, EventKind, FileAdded, MAX_FILE_NAME_BYTES,
    McpTransport,
};
use neha_computer::{
    Action, ActionResult, ActionStatus, ComputerRuntime, LocalRuntime, Picture, ToolOutput,
};
use neha_loop::{
    LoopError, RecordedCall as LoopCall, Recorder, Resume, RunOutcome, SpaceCall, Yield,
};
use serde_json::{Value, json};

use crate::blobs::Blobs;
use crate::computer_link::ComputerLinks;
use crate::conversation::drafts::{MessageDraft, file_added};
use crate::diagnostics::scrub_error;
use crate::expiry::Expiry;
use crate::home::Home;
use crate::identity::Account;
#[cfg(test)]
pub(super) use crate::memory::{MemoryWrite, plan_memory};
use crate::model::ModelClient;
use crate::remote::{RemoteRuntime, TIMEOUT_GRACE};
pub(super) use crate::runs::RunLog;
#[cfg(test)]
use crate::runs::record_recovered_action as record_recovered_action_with;
#[cfg(any(test, feature = "test-support"))]
pub(super) use crate::runs::verify_recovered_action;
use crate::runs::{
    ActionScrubber, Compactor, ContinuePlan, Finished, McpCatalog, OfferedTools, PendingRun,
    PromptParts, RecordedToolNames, RecoveryInput, RecoveryPlan, RunActionRuntime, RunExecution,
    RunMcpCapabilities, RunQueue, RunRecorder, RunRecoveryPlanner, bot_environment, build_history,
    compact_history, discover_tools, exceeded_budget, execute_run, fail_resume, fail_run,
    finish_recovered_final, known_usage, plan_recovery, plan_resume, replay_pictures,
    resume_pending, run_is_active, screens_offered,
};
#[cfg(test)]
pub(super) use crate::runs::{
    MAX_MCP_DESCRIPTION_BYTES, MAX_MCP_SCHEMA_BYTES, MemoryPrompt, compaction_span,
    declaration_carries, history_messages, mcp_declaration_fits, memory_prompt, model_message,
    recorded_pictures, screens_offered_in, system_prompt, unrecoverable_action_reply,
};
pub(super) use crate::runs::{
    RunRuntime, finish_completion, history_messages_for_run, load_resume_continuation, run_access,
};
use crate::secrets::Secrets;
use crate::server::ApiError;
use crate::state::{RunStatus, State};
use crate::store::Store;
use crate::vault::open_stored_vault_value;
#[cfg(test)]
pub(super) use crate::vault::{
    UnreadableSecret, VaultRead, read_selected_vault_value, read_selected_vault_value_bounded,
};
pub(super) use crate::vault::{VaultSelection, VaultValueRef, secret_environment};

use super::mcp::{STDIO_CALL_TIMEOUT, StdioDeadline, selected_mcp_credential, stdio_spec};
#[cfg(any(test, feature = "test-support"))]
use super::pause_after_screen_check;
use super::{
    CommandContext, MCP_CREDENTIAL_REFUSAL, MCP_VAULT_REFUSAL, Outcome, VAULT_WITHHELD_FAILURE,
    VAULT_WITHHELD_SUCCESS, append, existing, existing_outcome, json_error, provider_protocol,
    read, store_error,
};
#[cfg(test)]
pub(super) use crate::approvals::{
    ScriptCall, grant_folder, persistable_grant, resolve_action_path, rule_matches_at,
};
#[cfg(test)]
pub(super) use crate::approvals::{
    ambiguous_path, ambiguous_path_at, lasting_rule_path, lasting_rule_path_at, lasting_scope,
    path_covers, path_matches, path_matches_at, path_parent, rule_matches, under_root,
};

/// Whether the account may stop the Run.
///
/// The User the Run acts for always may: stopping ends work rather than
/// widening access, so taking the Bot away must not leave their Run acting
/// with nobody able to stop it. The Bot's owner may stop it once the new
/// access no longer lets that User use the Bot; while the User may use it, its
/// Run is theirs to stop, as the Chat contract says.
pub(super) fn may_stop_run(
    state: &crate::state::State,
    run: &crate::state::RunView,
    account: Id,
) -> Result<(), ApiError> {
    let refused = || ApiError::not_found("no such run");
    if run.acting == account {
        return Ok(());
    }
    let bot = state.bots.get(&run.bot).ok_or_else(refused)?;
    if bot.owner == account && !bot.access.allows(bot.owner, run.acting) {
        return Ok(());
    }
    Err(refused())
}

/// Stops a Run the caller acts for.
///
/// The record keeps the run and ends it at `cancelled`, which settles the
/// command that started it and wakes the Bot's pump for the queue behind it.
/// The run's own loop holds the same gate, so it sees the end at its next
/// step, action, or append and writes nothing after it.
pub(super) async fn run_stop(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    run: Id,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let target = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let target = state
            .runs
            .get(&run)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such run"))?;
        may_stop_run(&state, &target, account.id)?;
        target
    };
    // The status read and the end it writes are one step under the Bot's gate:
    // a second stop sees the first end, and the run's own writer cannot land
    // an event after it.
    let _gate = context.runs.gate(target.bot).await;
    let status = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        may_stop_run(&state, &target, account.id)?;
        state
            .runs
            .get(&run)
            .map(|view| view.status)
            .ok_or_else(|| ApiError::not_found("no such run"))?
    };
    let result = json!({"run": run, "status": RunStatus::Cancelled});
    match status {
        // A retried or repeated stop answers the same way: the run is stopped.
        RunStatus::Cancelled => {
            context
                .store
                .record_command_result(command_id, fingerprint, result.clone())
                .await
                .map_err(store_error)?;
            Ok(Outcome {
                committed: None,
                result,
                queued: vec![target.bot],
                events: Vec::new(),
            })
        }
        // A run that answered or failed ended on its own; a stop changes
        // nothing about it and says so.
        RunStatus::Succeeded | RunStatus::Failed => Err(ApiError::invalid_argument(
            "the run already finished; there is nothing to stop",
        )),
        // A Run that waits in the queue has not started, so it has no work to
        // stop: it starts or joins the queue when its turn comes.
        RunStatus::Queued => Err(ApiError::invalid_argument(
            "the run is queued; it has not started",
        )),
        RunStatus::Running | RunStatus::Waiting => {
            let (drafts, confirmation) = stop_end_events(context, &target)?;
            let appended = append(
                context.store,
                context.state,
                command_id,
                fingerprint,
                drafts,
                Some(result.clone()),
                crate::commands::maybe_settle_legacy_command(
                    target.settles_command,
                    target.command,
                    confirmation,
                ),
            )
            .await?;
            Ok(Outcome {
                committed: appended.events.last().map(|event| event.seq),
                result,
                queued: vec![target.bot],
                events: appended.events,
            })
        }
    }
}

/// The events that end a Run the acting User stops, and the result confirming
/// the command that started it.
///
/// Every action the Run started and never finished gets an `ActionFinished`
/// first, with status `unknown`: a stop can land while an action runs, and
/// the record must not leave a started action without a recorded end. The
/// cancelled `RunFinished` follows them.
///
/// The caller holds the Bot's gate from this read through the append that
/// records these drafts, so the Run's own loop cannot write between them.
pub(crate) fn stop_end_events(
    context: &CommandContext<'_>,
    run: &crate::state::RunView,
) -> Result<(Vec<EventDraft>, Value), ApiError> {
    let usage = known_usage(context.state, run.id);
    let mut drafts = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .get(&run.id)
            .map(|view| {
                view.actions
                    .iter()
                    .filter(|action| !action.finished)
                    .map(|action| {
                        EventDraft::new(
                            EventKind::ActionFinished,
                            Author::Bot(run.bot),
                            json!({
                                "run": run.id,
                                "step": action.step,
                                "action": action.id,
                                "tool": action.tool,
                                "status": neha::record::ActionStatus::Unknown,
                                "output": "",
                                "truncated": false,
                                "omitted_bytes": 0,
                                "error": null,
                            }),
                        )
                        .acting(run.acting)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    drafts.push(
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(run.bot),
            json!({
                "run": run.id,
                "status": RunStatus::Cancelled,
                "reply": null,
                "usage": usage,
                "error": null,
            }),
        )
        .acting(run.acting),
    );
    // A historical command that still settles with its run settles with the
    // stopped outcome, so a client that waits for it reads how the run ended.
    let confirmation = json!({
        "run": run.id,
        "message": run.message,
        "status": RunStatus::Cancelled,
        "reply": null,
        "text": null,
        "usage": usage,
    });

    Ok((drafts, confirmation))
}

const RUN_ACTION_ARGUMENT_BYTES: usize = 16 * 1024;
const RUN_SHOW_BYTES: usize = 700 * 1024;

fn bounded_run(run: &crate::state::RunView) -> Result<Value, ApiError> {
    let mut value = serde_json::to_value(run).map_err(json_error)?;
    if let Some(actions) = value.get_mut("actions").and_then(Value::as_array_mut) {
        for action in actions.iter_mut() {
            let Some(arguments) = action.get("arguments").cloned() else {
                continue;
            };
            let encoded = serde_json::to_string(&arguments).map_err(json_error)?;
            if encoded.len() > RUN_ACTION_ARGUMENT_BYTES {
                action["arguments"] = json!({"truncated": true, "bytes": encoded.len()});
            }
        }
    }
    if serde_json::to_vec(&value).map_err(json_error)?.len() <= RUN_SHOW_BYTES {
        return Ok(value);
    }

    // A very large run still shows its steps and a summary of its actions.
    let actions = value["actions"].as_array().cloned().unwrap_or_default();
    let compact: Vec<Value> = actions
        .iter()
        .map(|action| {
            json!({
                "id": action["id"],
                "step": action["step"],
                "tool": action["tool"],
                "status": action["status"],
                "error": action["error"],
                "image": action["image"],
                "truncated": true,
                "output": action["output"].as_str().map(|text| {
                    text.chars().take(512).collect::<String>()
                }),
            })
        })
        .collect();
    value["actions"] = Value::Array(compact);
    value["truncated"] = json!(true);
    if serde_json::to_vec(&value).map_err(json_error)?.len() <= RUN_SHOW_BYTES {
        return Ok(value);
    }

    // Keep the serialized projection as the authority for the field set. Only
    // oversized arrays are removed; scalar fields such as `usage_seq`, `quiet`,
    // and `origin` cannot disappear from this fallback.
    value["actions"] = json!([]);
    if serde_json::to_vec(&value).map_err(json_error)?.len() <= RUN_SHOW_BYTES {
        return Ok(value);
    }
    value["steps"] = json!([]);
    if serde_json::to_vec(&value).map_err(json_error)?.len() <= RUN_SHOW_BYTES {
        return Ok(value);
    }
    value["plan"] = json!([]);
    Ok(value)
}

/// Reads one Run the account acts for, with its queue position when queued.
pub(super) fn run_show(
    context: &CommandContext<'_>,
    account: &Account,
    run: Id,
) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        let run = state
            .runs
            .get(&run)
            .filter(|run| run.acting == account.id)
            .ok_or_else(|| ApiError::not_found("no such run"))?;
        let mut value = bounded_run(run)?;
        if run.status == RunStatus::Queued {
            let ahead = state
                .active_runs(run.bot)
                .into_iter()
                .filter(|other| other.seq < run.seq)
                .count();
            value["position"] = json!(ahead + 1);
        }
        Ok(value)
    })
}

/// Runs one quiet Watcher check without calling the Model.
///
/// It still uses the ordinary Action approval gate and runtime redaction. The
/// only record effects are one Action (plus its possible Approval) and the run's
/// terminal event: no Message, Conversation activity, or push.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn finish_quiet_run(
    store: &Store,
    state: &Mutex<State>,
    home: &Home,
    blobs: &Blobs,
    instructions_only: bool,
    secrets: &Secrets,
    model: &ModelClient,
    events: &tokio::sync::broadcast::Sender<Event>,
    tool_timeout: Duration,
    links: &ComputerLinks,
    screens: &crate::screens::Screens,
    approvals: &tokio::sync::Mutex<()>,
    pending: PendingRun,
    runs: &RunQueue,
    expiry: &Expiry,
    standing: &crate::standing::StandingControl,
) -> Result<Finished, ApiError> {
    if !pending.quiet {
        return Err(ApiError::internal("a quiet finish needs a quiet run"));
    }
    let command = pending
        .standing_command
        .clone()
        .ok_or_else(|| ApiError::internal("the quiet check has no recorded command"))?;
    let system_env = bot_environment(state, &pending, links.hosted_workers(), links)?;
    let kind = state.lock().ok().and_then(|state| {
        state
            .computers
            .get(&pending.computer)
            .map(|view| view.kind.clone())
    });
    let inner = match (kind.as_deref(), links.hosted_workers()) {
        (Some("local"), _) | (Some("hosted"), true) => {
            let Some(link) = links.link(pending.computer) else {
                return finish_quiet_terminal(
                    store,
                    state,
                    &pending,
                    runs,
                    false,
                    "the Computer is offline",
                )
                .await;
            };
            RunRuntime::Remote(
                RemoteRuntime::new(
                    link,
                    pending.bot.id,
                    links.ids(),
                    tool_timeout.saturating_add(TIMEOUT_GRACE),
                )
                .with_access(run_access(&pending.access, pending.cwd.as_deref()))
                .with_env(system_env.clone()),
            )
        }
        _ => {
            let workspace = home.workspace_dir(pending.computer);
            let bot_dir = home.bot_workspace_dir(pending.computer, pending.bot.id);
            std::fs::create_dir_all(&bot_dir)
                .map_err(|error| ApiError::internal(error.to_string()))?;
            let runtime =
                LocalRuntime::hosted_with_hidden(&workspace, vec![home.root().to_path_buf()])
                    .and_then(|runtime| runtime.with_working_dir(&bot_dir.to_string_lossy()))
                    .map_err(|error| ApiError::internal(error.to_string()))?;
            RunRuntime::Managed(
                runtime
                    .with_timeout(tool_timeout)
                    .with_env(system_env.clone()),
            )
        }
    };
    let log = RunLog {
        store,
        state,
        events,
        runs,
        links,
        blobs,
        approvals,
        expiry: expiry.clone(),
        standing,
        bot: pending.bot.id,
        acting: pending.acting,
        run: pending.run,
        chat: pending.chat.id(),
        cwd: pending.cwd.clone(),
        access: pending.access.clone(),
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        attempted: std::sync::Arc::new(AtomicBool::new(false)),
        parts: PromptParts {
            bot_name: pending.bot.name.clone(),
            bot: pending.bot.id,
            chat: pending.chat.id(),
            run: pending.run,
            acting: pending.acting,
            skills: String::new(),
        },
    };
    let runtime = RedactingRuntime {
        inner,
        secret: system_env
            .iter()
            .find(|(key, _)| key == "NEHA_BOT_TOKEN")
            .map(|(_, value)| value.clone()),
        system_env,
        computer: pending.computer,
        state,
        store,
        home,
        blobs,
        bot: pending.bot.id,
        run: pending.run,
        instructions_only,
        acting: pending.acting,
        secrets: Some(secrets),
        log: Some(log.clone()),
        mcp: McpCatalog::default(),
        screens,
        standing_aside: Mutex::new(None),
    };
    let mut recorder = RunRecorder {
        log: log.clone(),
        calls: HashMap::new(),
        mcp: McpCatalog::default(),
        identities: HashMap::new(),
        pending_takeover: None,
        recorded_takeover_wait: false,
        compactor: Compactor::new(model, &pending, provider_protocol(&pending.provider)?),
    };
    let arguments = json!({"command": command});
    let parsed = neha_loop::tools::action(neha_loop::tools::SHELL, &arguments.to_string())
        .map_err(ApiError::internal)?;
    let call = LoopCall {
        call: "standing-check".to_owned(),
        tool: neha_loop::tools::SHELL.to_owned(),
        server: None,
        tool_name: None,
        arguments,
        refused: None,
    };
    // A quiet check has no Model reply, but the ordinary approval gate still
    // needs the call's position in its step.
    recorder.calls.insert(1, vec![call.clone()]);
    let (approval, existing_action) = {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        (
            state.latest_approval(pending.run).cloned(),
            state
                .runs
                .get(&pending.run)
                .and_then(|run| run.actions.first().cloned()),
        )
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
    // A finished Action is already billed and recorded. Recovery settles that
    // work before considering whether another Action may start.
    let exceeded = {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        state.runs.get(&pending.run).and_then(|run| {
            exceeded_budget(
                run.origin,
                run.actions.len(),
                run.budget_deadline,
                run.started_at,
                standing.limits,
                expiry.clock().now(),
            )
        })
    };
    if let Some(exceeded) = exceeded {
        return finish_quiet_terminal(store, state, &pending, runs, false, &exceeded.message())
            .await;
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
            || approval.arguments != call.arguments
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
        recorder
            .authorized_action(action, &call)
            .await
            .map_err(quiet_error)?
    } else {
        recorder
            .approve(1, &call, action, &[], false)
            .await
            .map_err(quiet_error)?
    };
    let mut refused = None;
    match authorization {
        neha_loop::Authorization::Wait(_) => return Ok(Finished::Waiting),
        neha_loop::Authorization::Refuse(reason) => refused = Some(reason),
        neha_loop::Authorization::Allow(_) => {}
    }
    if let Some(budget) = log.budget_exceeded() {
        return finish_quiet_terminal(store, state, &pending, runs, false, &budget.message()).await;
    }
    recorder
        .action_started(
            1,
            action,
            call.tool.clone(),
            call.arguments.clone(),
            &neha_loop::Dispatched::default(),
            &[],
        )
        .await
        .map_err(quiet_error)?;
    let result = match refused {
        Some(reason) => neha_computer::ActionResult::failed(reason),
        None => match parsed {
            neha_computer::Action::Shell { command } => {
                runtime
                    .execute(neha_computer::Action::Shell { command })
                    .await
            }
            _ => neha_computer::ActionResult::failed(
                "the Watcher did not name a shell command".to_owned(),
            ),
        },
    };
    let succeeded = result.output.shell.is_some();
    let error = result.error.clone();
    recorder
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
        .map_err(quiet_error)?;
    recorder
        .step(1, neha::usage::Usage::default(), 1, Vec::new())
        .await
        .map_err(quiet_error)?;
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
    Id::from_deterministic(0, &[b"standing-check-action", run.as_uuid().as_bytes()])
}

fn quiet_error(error: LoopError) -> ApiError {
    ApiError::internal(error.to_string())
}

async fn finish_quiet_terminal(
    store: &Store,
    state: &Mutex<State>,
    pending: &PendingRun,
    runs: &RunQueue,
    succeeded: bool,
    error: &str,
) -> Result<Finished, ApiError> {
    let _gate = runs.gate(pending.bot.id).await;
    if !run_is_active(state, pending.run)? {
        return Ok(Finished::Cancelled);
    }
    let draft = EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(pending.bot.id),
        json!({
            "run": pending.run,
            "status": if succeeded { RunStatus::Succeeded } else { RunStatus::Failed },
            "reply": null,
            "usage": neha::usage::Usage::default(),
            "error": if succeeded { None } else { Some(error) },
        }),
    )
    .acting(pending.acting);
    let appended = append(
        store,
        state,
        Id::new(),
        format!("quiet.finish:{}", pending.run),
        vec![draft],
        None,
        None,
    )
    .await?;
    Ok(Finished::Completed(appended.events))
}

async fn finish_quiet_cancelled(
    store: &Store,
    state: &Mutex<State>,
    pending: &PendingRun,
    runs: &RunQueue,
    error: &str,
) -> Result<Finished, ApiError> {
    let _gate = runs.gate(pending.bot.id).await;
    if !run_is_active(state, pending.run)? {
        return Ok(Finished::Cancelled);
    }
    let draft = EventDraft::new(
        EventKind::RunFinished,
        Author::Bot(pending.bot.id),
        json!({
            "run": pending.run,
            "status": RunStatus::Cancelled,
            "reply": null,
            "usage": neha::usage::Usage::default(),
            "error": error,
        }),
    )
    .acting(pending.acting);
    let appended = append(
        store,
        state,
        Id::new(),
        format!("quiet.cancel:{}", pending.run),
        vec![draft],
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
#[allow(clippy::too_many_arguments)]
pub(crate) async fn finish_run(
    store: &Store,
    state: &Mutex<State>,
    home: &Home,
    blobs: &Blobs,
    instructions_only: bool,
    secrets: &Secrets,
    model: &ModelClient,
    events: &tokio::sync::broadcast::Sender<Event>,
    tool_timeout: Duration,
    links: &ComputerLinks,
    screens: &crate::screens::Screens,
    approvals: &tokio::sync::Mutex<()>,
    pending: PendingRun,
    runs: &RunQueue,
    expiry: &Expiry,
    standing: &crate::standing::StandingControl,
) -> Result<Finished, ApiError> {
    let history = build_history(state, &pending)?;
    // The tools and skills one run offers are read once: the estimate reads
    // the prompt they shape, and the run itself uses the same offer.
    let offered = offered_tools(
        state,
        home,
        secrets,
        pending.bot.id,
        pending.acting,
        instructions_only,
        screens_offered(state, &pending.model, pending.computer, links),
    )
    .await;
    let attempted = std::sync::Arc::new(AtomicBool::new(false));
    let log = RunLog {
        store,
        state,
        events,
        runs,
        links,
        blobs,
        approvals,
        expiry: expiry.clone(),
        standing,
        bot: pending.bot.id,
        acting: pending.acting,
        run: pending.run,
        chat: pending.chat.id(),
        cwd: pending.cwd.clone(),
        access: pending.access.clone(),
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        attempted: std::sync::Arc::clone(&attempted),
        parts: PromptParts {
            bot_name: pending.bot.name.clone(),
            bot: pending.bot.id,
            chat: pending.chat.id(),
            run: pending.run,
            acting: pending.acting,
            skills: offered.skills.clone(),
        },
    };
    let budget = || match log.budget_exceeded() {
        Some(budget) => Err(budget.message()),
        None => Ok(()),
    };
    let compactor = Compactor::new(model, &pending, provider_protocol(&pending.provider)?)
        .with_budget_guard(&budget);
    let history = compact_history(state, &log, &compactor, &pending, &offered, history).await;
    finish_run_with(
        store,
        state,
        home,
        blobs,
        instructions_only,
        secrets,
        model,
        events,
        tool_timeout,
        links,
        screens,
        approvals,
        pending,
        history,
        None,
        None,
        neha::usage::Usage::default(),
        None,
        attempted,
        offered,
        runs,
        expiry,
        standing,
    )
    .await
}

/// Continues a run whose waited-for action the acting User allowed.
///
/// The reply, the call identifiers, and the completed actions come from the
/// record, so the Model continues where it stopped and no recorded action runs
/// again. A structure the record cannot resume fails the run instead of
/// guessing: only the action the User allowed has no result yet.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn resume_run(
    store: &Store,
    state: &Mutex<State>,
    home: &Home,
    blobs: &Blobs,
    instructions_only: bool,
    model: &ModelClient,
    secrets: &Secrets,
    events: &tokio::sync::broadcast::Sender<Event>,
    tool_timeout: Duration,
    links: &ComputerLinks,
    screens: &crate::screens::Screens,
    approvals: &tokio::sync::Mutex<()>,
    provider_commit: &tokio::sync::Mutex<()>,
    run: &crate::state::RunView,
    runs: &RunQueue,
    expiry: &Expiry,
    standing: &crate::standing::StandingControl,
) -> Result<Finished, ApiError> {
    if run.quiet {
        let pending = resume_pending(state, secrets, run).await?;
        return finish_quiet_run(
            store,
            state,
            home,
            blobs,
            instructions_only,
            secrets,
            model,
            events,
            tool_timeout,
            links,
            screens,
            approvals,
            pending,
            runs,
            expiry,
            standing,
        )
        .await;
    }
    let (resumable, recovering) = {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        (state.is_resumable(run), state.is_recovering(run))
    };
    if resumable {
        // The run's Model is resolved once, before its tools are chosen: the
        // offer and the adapter must name the same Model.
        let pending = {
            let _commit = provider_commit.lock().await;
            resume_pending(state, secrets, run).await
        };
        let pending = match pending {
            Ok(pending) => pending,
            Err(error) => {
                let events = fail_run(
                    store,
                    state,
                    events,
                    run,
                    &format!("I could not continue my run: {error}"),
                    &error.to_string(),
                    runs,
                )
                .await?;
                return Ok(Finished::Completed(events));
            }
        };
        let screens_for_run = screens_offered(state, &pending.model, pending.computer, links);
        let offered = offered_tools(
            state,
            home,
            secrets,
            run.bot,
            run.acting,
            instructions_only,
            screens_for_run,
        )
        .await;
        // The run's Model is resolved once, before its tools are chosen: the
        // same Model the adapter names decides whether a replayed picture may
        // reach it.
        let pictures = replay_pictures(blobs, run, pending.model.reads_images).await;
        let (history, resume, base_usage) =
            match prepare_resume(state, run, &offered.mcp, &pictures) {
                Ok(plan) => plan,
                Err(error) => {
                    eprintln!("neha: cannot resume run {}: {error}", run.id);
                    let events = fail_resume(store, state, events, run, runs).await?;
                    return Ok(Finished::Completed(events));
                }
            };
        let mut resume = Some(resume);
        load_resume_continuation(store, run.id, &mut resume).await?;
        let Some(resume) = resume else {
            return Err(ApiError::internal("the resumed step is missing"));
        };
        return finish_run_with(
            store,
            state,
            home,
            blobs,
            instructions_only,
            secrets,
            model,
            events,
            tool_timeout,
            links,
            screens,
            approvals,
            pending,
            history,
            None,
            Some(resume),
            base_usage,
            None,
            std::sync::Arc::new(AtomicBool::new(false)),
            offered,
            runs,
            expiry,
            standing,
        )
        .await;
    }
    if !recovering {
        tracing::warn!(
            target: "neha::runs",
            event = "run.resume.failed",
            run_id = %run.id,
            reason = "not_resumable",
            "run is not resumable"
        );
        let events = fail_resume(store, state, events, run, runs).await?;
        return Ok(Finished::Completed(events));
    }
    // A run whose final answer the record already holds finishes without a
    // Model, so a missing Model is only an error for a run that continues.
    let pending = {
        let _commit = provider_commit.lock().await;
        resume_pending(state, secrets, run).await
    };
    let screens_for_run = pending
        .as_ref()
        .is_ok_and(|pending| screens_offered(state, &pending.model, pending.computer, links));
    let recovered_offered = offered_tools(
        state,
        home,
        secrets,
        run.bot,
        run.acting,
        instructions_only,
        screens_for_run,
    )
    .await;
    let reads_images = pending
        .as_ref()
        .is_ok_and(|pending| pending.model.reads_images);
    let pictures = replay_pictures(blobs, run, reads_images).await;
    let mut recovery = match prepare_recovery(state, run, &recovered_offered.mcp, &pictures) {
        Ok(plan) => plan,
        Err(error) => {
            tracing::warn!(
                target: "neha::runs",
                event = "run.recover.failed",
                run_id = %run.id,
                error_message = scrub_error(&error.to_string()).as_str(),
                "cannot recover run"
            );
            let events = fail_run(
                store,
                state,
                events,
                run,
                &format!("I could not continue after the interruption: {error}"),
                &error,
                runs,
            )
            .await?;
            return Ok(Finished::Completed(events));
        }
    };
    loop {
        match recovery {
            RecoveryPlan::Final {
                text,
                succeeded,
                usage,
                record_step,
                reply_usage,
            } => {
                #[cfg(any(test, feature = "test-support"))]
                crate::runs::pause_recovered_final(run.bot).await;
                match finish_recovered_final(
                    store,
                    state,
                    events,
                    run,
                    text,
                    succeeded,
                    usage,
                    record_step,
                    reply_usage,
                    runs,
                )
                .await?
                {
                    Finished::SteersPending => {
                        // A steer landed after the plan was made. Replan from the
                        // record under the new state: the answer is a completed
                        // step now, and the Run continues to read the Message.
                        let current = state
                            .lock()
                            .map_err(|_| ApiError::internal("state lock"))?
                            .runs
                            .get(&run.id)
                            .cloned()
                            .ok_or_else(|| ApiError::internal("the run is gone"))?;
                        let pictures = replay_pictures(blobs, &current, reads_images).await;
                        recovery = match prepare_recovery(
                            state,
                            &current,
                            &recovered_offered.mcp,
                            &pictures,
                        ) {
                            Ok(RecoveryPlan::Continue(plan)) => RecoveryPlan::Continue(plan),
                            Ok(_) => {
                                return Err(ApiError::internal(
                                    "a steered recovered run was planned as final",
                                ));
                            }
                            Err(error) => {
                                let events = fail_run(
                                    store,
                                    state,
                                    events,
                                    &current,
                                    &format!(
                                        "I could not continue after the interruption: {error}"
                                    ),
                                    &error,
                                    runs,
                                )
                                .await?;
                                return Ok(Finished::Completed(events));
                            }
                        };
                        continue;
                    }
                    finished => return Ok(finished),
                }
            }
            RecoveryPlan::Continue(plan) => {
                let ContinuePlan {
                    next_step,
                    history,
                    mut resume,
                    base_usage,
                    unknown,
                } = *plan;
                let mut continuation = None;
                if let Some(waiting) = resume.as_mut() {
                    if let Some(state) = store
                        .continuation(run.id, waiting.step)
                        .await
                        .map_err(store_error)?
                    {
                        waiting.continuation = Some(state);
                    }
                } else if unknown.is_none()
                    && next_step > 1
                    && let Some(state) = store
                        .continuation(run.id, next_step - 1)
                        .await
                        .map_err(store_error)?
                {
                    continuation = Some(state);
                }
                let pending = match pending {
                    Ok(pending) => pending,
                    Err(error) => {
                        let events = fail_run(
                            store,
                            state,
                            events,
                            run,
                            &format!("I could not continue my run: {error}"),
                            &error.to_string(),
                            runs,
                        )
                        .await?;
                        return Ok(Finished::Completed(events));
                    }
                };
                return finish_run_with(
                    store,
                    state,
                    home,
                    blobs,
                    instructions_only,
                    secrets,
                    model,
                    events,
                    tool_timeout,
                    links,
                    screens,
                    approvals,
                    pending,
                    history,
                    continuation,
                    resume,
                    base_usage,
                    Some((next_step, unknown)),
                    std::sync::Arc::new(AtomicBool::new(false)),
                    // The plan named every call with this catalog; the resumed
                    // loop uses the same one instead of discovering again.
                    recovered_offered,
                    runs,
                    expiry,
                    standing,
                )
                .await;
            }
        }
    }
}

/// Builds the read-only inputs one recovery planner reads.
///
/// The caller holds the State lock while projecting history and planning, so
/// the history, replies, and actions all describe the same snapshot.
fn recovery_input<'a>(
    state: &State,
    run: &crate::state::RunView,
    mcp: &'a dyn RecordedToolNames,
) -> RecoveryInput<'a> {
    RecoveryInput {
        history: history_messages_for_run(
            state,
            run.chat,
            run.bot,
            run.acting,
            run.started.unwrap_or(run.seq),
            Some(run.message),
        ),
        mcp,
    }
}

/// Rebuilds the Messages and the [`Resume`] one waiting run continues from.
pub(super) fn prepare_resume(
    state: &Mutex<State>,
    run: &crate::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<(Vec<neha_loop::Message>, Resume, neha::usage::Usage), ApiError> {
    let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
    let input = recovery_input(&state, run, mcp);
    plan_resume(&state, run, input, pictures)
}

/// Plans how one run this Space start found interrupted continues.
pub(crate) fn prepare_recovery(
    state: &Mutex<State>,
    run: &crate::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    let state = state.lock().map_err(|_| "the state is locked".to_owned())?;
    let input = recovery_input(&state, run, mcp);
    plan_recovery(&state, run, input, pictures)
}

/// Returns one text with the MCP credential and the run's Vault values
/// removed, in one pass.
pub(super) fn scrubbed_credential_text(
    text: &str,
    credential: &str,
    scrubbed: Scrubbed<'_>,
) -> String {
    scrubbed.text_with(text, (!credential.is_empty()).then_some(credential))
}

/// Replaces one run's token and Vault values in a Computer action's result.
///
/// It uses the same [`Scrubbed::text`] rule every recorded path uses, so a
/// test that wraps a runtime without a Space holds the run's own
/// implementation.
pub(super) fn redacted_result(
    mut result: neha_computer::ActionResult,
    scrubbed: Scrubbed<'_>,
) -> neha_computer::ActionResult {
    result.output.text = scrubbed.text(&result.output.text);
    if let Some(error) = &mut result.error {
        *error = scrubbed.text(error);
    }
    let complete_shell = result
        .output
        .shell
        .as_ref()
        .is_some_and(|shell| shell.stdout_complete);
    if !complete_shell {
        result.output.shell = None;
    } else if let Some(shell) = result.output.shell.as_mut() {
        // Fingerprint the redacted stdout, never the secret-bearing bytes
        // or their digest. Redaction is deterministic, so unchanged output
        // keeps a stable fingerprint without recording a secret hash.
        let redacted = scrubbed.text(&shell.stdout);
        shell.stdout_sha256 = crate::blobs::digest(redacted.as_bytes());
        let display = neha_computer::output::truncate(redacted);
        shell.stdout_truncated = display.truncated;
        shell.stdout = display.text;
    }

    result
}

/// Replaces one action's result with a value-free one of the same status.
///
/// Used when the action may have printed a Vault value the Space can no longer
/// name: scrubbing cannot remove bytes it cannot find, so the output and the
/// error are withheld instead. The status is kept, so the loop still knows
/// whether the action succeeded; only the text changes.
pub(super) fn withheld_vault_result(
    result: neha_computer::ActionResult,
) -> neha_computer::ActionResult {
    match result.status {
        ActionStatus::Succeeded => {
            ActionResult::succeeded(ToolOutput::full(VAULT_WITHHELD_SUCCESS))
        }
        status => ActionResult {
            status,
            output: ToolOutput::full(VAULT_WITHHELD_FAILURE),
            error: Some(VAULT_WITHHELD_FAILURE.to_owned()),
        },
    }
}

/// The extension a File of one image media type takes.
pub(super) fn media_extension(media_type: &str) -> &'static str {
    match media_type {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        _ => "bin",
    }
}

/// Serializes one JSON value with every decoded string redacted.
///
/// The strings are redacted before they are serialized: a credential or a
/// Vault value that JSON escapes would not match once quoted, and the Model
/// reads the serialized block.
pub(super) fn serialized_redacted(
    value: &Value,
    credential: &str,
    scrubbed: Scrubbed<'_>,
) -> String {
    serde_json::to_string(&scrubbed_credential_json(
        value.clone(),
        credential,
        scrubbed,
    ))
    .unwrap_or_default()
}

/// Returns a decoded JSON value with its strings redacted of the MCP credential
/// and the run's Vault values.
///
/// A Card never holds either, whatever a server put into the tool's answer: a
/// string is replaced, and so is an object's key. The replacement runs over the
/// decoded text, so a value JSON would escape is still found. A scalar that is
/// not a string is redacted by its textual form: a server can echo a numeric
/// secret (a PIN) as a number instead.
fn scrubbed_credential_json(value: Value, credential: &str, scrubbed: Scrubbed<'_>) -> Value {
    match value {
        Value::String(text) => Value::String(scrubbed_credential_text(&text, credential, scrubbed)),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| scrubbed_credential_json(item, credential, scrubbed))
                .collect(),
        ),
        Value::Object(entries) => Value::Object(
            entries
                .into_iter()
                .map(|(key, value)| {
                    (
                        scrubbed_credential_text(&key, credential, scrubbed),
                        scrubbed_credential_json(value, credential, scrubbed),
                    )
                })
                .collect(),
        ),
        Value::Number(number) => scrubbed_scalar(
            number.to_string(),
            Value::Number(number),
            credential,
            scrubbed,
        ),
        Value::Bool(flag) => {
            scrubbed_scalar(flag.to_string(), Value::Bool(flag), credential, scrubbed)
        }
        Value::Null => scrubbed_scalar("null".to_owned(), Value::Null, credential, scrubbed),
    }
}

/// Redacts one JSON scalar by its textual form.
///
/// A scalar keeps its type when its text carries no secret; otherwise it
/// becomes the marker string, so every reader of the Card sees the refusal the
/// same way.
fn scrubbed_scalar(text: String, value: Value, credential: &str, scrubbed: Scrubbed<'_>) -> Value {
    if scrubbed_credential_text(&text, credential, scrubbed) == text {
        value
    } else {
        Value::String("[redacted]".to_owned())
    }
}

/// Builds the app Card one accepted answer shows.
///
/// Every string the record keeps goes through the run's scrubber: the tool's
/// arguments, the answer's raw result, and the policy. The credential is
/// removed as it always was.
pub(super) fn scrubbed_app_card(
    arguments: &Value,
    raw: &Value,
    credential: &str,
    csp: &str,
    scrubbed: Scrubbed<'_>,
) -> CardData {
    let input = scrubbed_credential_json(arguments.clone(), credential, scrubbed);
    let result = scrubbed_credential_json(raw.clone(), credential, scrubbed);
    CardData {
        kind: APP_CARD_KIND.to_owned(),
        file: Some(Id::new()),
        input: matches!(input, Value::Object(_) | Value::Array(_) | Value::Null).then_some(input),
        result: Some(result),
        csp: Some(scrubbed_credential_text(csp, credential, scrubbed)),
        question: None,
    }
}

/// Whether one MCP content block hides an attached Vault value in bytes the
/// record would keep even after its strings are redacted.
///
/// A text block is redacted as text. An image's bytes, an audio payload, and a
/// resource's blob are opaque: the decoded bytes are searched for the plain
/// value and for the encoded forms an answer may carry.
pub(super) fn content_carries_vault(content: &crate::mcp::McpContent, values: &[String]) -> bool {
    let forms = distinct_forms(values);
    match content {
        crate::mcp::McpContent::Image { media_type, data } => {
            text_carries_forms(media_type, &forms) || bytes_carry_forms(data, &forms)
        }
        crate::mcp::McpContent::Audio { data, .. } => base64_carries_forms(data, &forms),
        crate::mcp::McpContent::Resource {
            blob: Some(blob), ..
        } => base64_carries_forms(blob, &forms),
        crate::mcp::McpContent::Text(_)
        | crate::mcp::McpContent::Resource { blob: None, .. }
        | crate::mcp::McpContent::Other(_) => false,
    }
}

/// Whether decoded bytes spell any of the forms somewhere in them.
fn bytes_carry_forms(bytes: &[u8], forms: &[String]) -> bool {
    forms.iter().any(|form| {
        !form.is_empty()
            && bytes
                .windows(form.len())
                .any(|window| window == form.as_bytes())
    })
}

/// Whether one base64 payload decodes to bytes that spell any of the forms.
///
/// The MCP wire carries standard base64, so a payload is read exactly as the
/// client reads one; a string that is not base64 hides nothing recoverable.
fn base64_carries_forms(payload: &str, forms: &[String]) -> bool {
    forms
        .iter()
        .any(|form| crate::mcp::base64_carries_credential(payload, form))
}

/// Whether a plain string spells any of the forms.
pub(super) fn text_carries_forms(text: &str, forms: &[String]) -> bool {
    forms
        .iter()
        .any(|form| !form.is_empty() && text.contains(form))
}

/// Whether a value a Card carries still holds the credential.
///
/// [`scrubbed_credential_json`] replaces the literal token in every string, so
/// the only form a server can leave is an encoded one: a string that is
/// standard base64 is decoded exactly as the MCP client decodes a payload, and
/// its bytes are searched for the credential. Ordinary text that is not base64
/// carries nothing this can recover.
pub(super) fn carries_credential(value: &Value, credential: &str) -> bool {
    match value {
        Value::String(text) => crate::mcp::base64_carries_credential(text, credential),
        Value::Array(items) => items
            .iter()
            .any(|item| carries_credential(item, credential)),
        Value::Object(entries) => entries.iter().any(|(key, entry)| {
            crate::mcp::base64_carries_credential(key, credential)
                || carries_credential(entry, credential)
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

/// The name the File that holds one app's HTML takes.
pub(super) fn app_file_name(tool: &str) -> String {
    const SUFFIX: &str = "-app.html";
    let limit = MAX_FILE_NAME_BYTES.saturating_sub(SUFFIX.len());
    let mut name = String::new();
    for character in tool.chars() {
        let character = if character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
        {
            character
        } else {
            '_'
        };
        if name.len() + character.len_utf8() > limit {
            break;
        }
        name.push(character);
    }
    if name.is_empty() {
        name.push_str("app");
    }

    format!("{name}{SUFFIX}")
}

/// Wraps a run's runtime so the run token never reaches the Model or the
/// record, even when a shell command prints its environment.
///
/// It also serves the tool calls the Space answers itself: a skill's body
/// comes from the record, and a skill's script goes to the Computer as one
/// delivered action.
pub(super) struct RedactingRuntime<'a> {
    pub(super) inner: RunRuntime,
    pub(super) secret: Option<String>,
    /// The Space's own variables every action starts with. The Vault's are
    /// resolved for each action, so an entry removed while the run works drops
    /// out at the next one.
    pub(super) system_env: Vec<(String, String)>,
    /// The Computer the run works on: its actions run there, and a User may
    /// hold its screen.
    pub(super) computer: Id,
    pub(super) state: &'a Mutex<State>,
    /// The record and its current Vault values.
    pub(super) store: &'a Store,
    /// The Space's home, where a package's directory and data live.
    pub(super) home: &'a Home,
    pub(super) blobs: &'a Blobs,
    pub(super) bot: Id,
    pub(super) run: Id,
    /// Whether this Space treats skills as instructions only.
    pub(super) instructions_only: bool,
    /// The User the Bot acts for.
    pub(super) acting: Id,
    /// The Vault, where an MCP server's credential lives.
    pub(super) secrets: Option<&'a Secrets>,
    /// Where this run records the Files an MCP answer carries.
    pub(super) log: Option<RunLog<'a>>,
    /// The MCP tools this run offers, by the name the Model sees.
    pub(super) mcp: McpCatalog,
    /// The screens the Space relays, so a run stands aside while a User holds
    /// its screen.
    pub(super) screens: &'a crate::screens::Screens,
    /// Why a served call wants the run to wait, once.
    pub(super) standing_aside: Mutex<Option<Yield>>,
}

/// The client one accepted MCP answer's app is read from.
///
/// The app is read from the same client that made the call, whatever transport
/// answered, so both transports stage a Card through one path and a stdio
/// client is still alive when its app is read. A stdio client carries the one
/// deadline its action started with, so the read cannot buy a second budget.
pub(super) enum McpCallClient {
    /// A server the Space reached over Streamable HTTP.
    Http(crate::mcp::McpClient),
    /// A server the Space launched as a subprocess, with the deadline its call
    /// and its app read share.
    Stdio {
        client: crate::stdio::StdioClient,
        deadline: StdioDeadline,
    },
}

impl McpCallClient {
    /// Reads one resource from the server that answered the call.
    pub(super) async fn read_resource(
        &mut self,
        uri: &str,
    ) -> Result<crate::mcp::McpResource, String> {
        match self {
            Self::Http(client) => client
                .read_resource(uri)
                .await
                .map_err(|error| error.to_string()),
            // One action gets one budget: the read runs under the deadline the
            // call already used, so a server cannot spend a second 30 seconds.
            Self::Stdio { client, deadline } => {
                match (*deadline).run(client.read_resource(uri)).await {
                    Ok(result) => result.map_err(|error| error.to_string()),
                    Err(_) => Err("the MCP server did not read its app in time".to_owned()),
                }
            }
        }
    }
}

/// The secrets one run's recorded results must not carry.
#[derive(Clone, Copy)]
pub(super) struct Scrubbed<'a> {
    /// The run's short-lived token: replaced wherever it appears, as before.
    pub(super) token: Option<&'a str>,
    /// The Vault values the run's actions carry: replaced in their plain and
    /// encoded forms.
    pub(super) values: &'a [String],
}

impl Scrubbed<'_> {
    /// Returns the text with every secret removed, in one pass over the text as
    /// it was: a replacement cannot feed a later match, so a short value
    /// spelled inside the marker never grows the answer.
    pub(super) fn text(&self, text: &str) -> String {
        self.text_with(text, None)
    }

    /// Returns the text with every secret removed, plus one extra plain secret
    /// the caller names: the MCP server's credential, when the answer carries
    /// one. The credential is replaced plainly only, as it always was.
    pub(super) fn text_with(&self, text: &str, extra: Option<&str>) -> String {
        let mut spans = redaction_spans(text, self.values);
        for secret in [self.token, extra]
            .into_iter()
            .flatten()
            .filter(|secret| !secret.is_empty())
        {
            spans = merge_span_lists(&spans, &form_spans(text, secret));
        }

        replace_spans(text, spans)
    }
}

/// The byte spans of every secret form of every Vault value in one text.
///
/// The selection's forms are deduplicated first, so the same value attached to
/// many entries is searched once, and each match is merged into the result as
/// it is found. Working memory is the merged list, whose length is bounded by
/// the text's own length, not by the number of entries.
///
/// The spans are found in the text as it was, then merged, so a value that
/// contains another value, a value listed twice, or a value spelled inside the
/// marker cannot make the result grow or leave a fragment behind. A longer
/// match absorbs a shorter one it contains, so a padded base64 form is
/// replaced whole and never exposes the rest of a longer value.
pub(super) fn redaction_spans(text: &str, values: &[String]) -> Vec<(usize, usize)> {
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for form in distinct_forms(values) {
        // One form's matches are ordered, so they merge in one linear pass;
        // the two ordered lists then merge in one linear sweep. Nothing is
        // inserted in the middle, so interleaved forms stay linear.
        merged = merge_span_lists(&merged, &form_spans(text, &form));
    }

    merged
}

/// One form's matches in one text, merged into ordered, disjoint intervals.
///
/// The matches arrive in order, so a match can only extend or follow the last
/// interval: merging them is linear in the text, not quadratic in the matches.
fn form_spans(text: &str, form: &str) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    each_span(text, form, |start, end| {
        push_span(&mut spans, start, end);
    });

    spans
}

/// Merges two ordered, disjoint span lists into one in a single sweep.
fn merge_span_lists(first: &[(usize, usize)], second: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut merged = Vec::with_capacity(first.len() + second.len());
    let mut left = first.iter().copied().peekable();
    let mut right = second.iter().copied().peekable();
    loop {
        let next = match (left.peek(), right.peek()) {
            (Some(left_span), Some(right_span)) if left_span.0 <= right_span.0 => left.next(),
            (Some(_), Some(_)) => right.next(),
            (Some(_), None) => left.next(),
            (None, Some(_)) => right.next(),
            (None, None) => break,
        };
        let (start, end) = next.expect("the merge names one of its sides");
        push_span(&mut merged, start, end);
    }

    merged
}

/// The distinct spellings one selection of Vault values may appear in.
pub(super) fn distinct_forms(values: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut forms = Vec::new();
    for value in values {
        for form in value_forms(value) {
            if seen.insert(form.clone()) {
                forms.push(form);
            }
        }
    }

    forms
}

/// Calls `found` for every occurrence of one form in one text, overlapping
/// ones included.
///
/// A form that overlaps its own match must not leave the rest of the secret
/// spelled behind the marker. The search advances one character at a time, so
/// a form starting inside a multi-byte character is never split.
fn each_span(text: &str, form: &str, mut found: impl FnMut(usize, usize)) {
    if form.is_empty() {
        return;
    }
    let mut search = 0;
    while let Some(offset) = text[search..].find(form) {
        let start = search + offset;
        found(start, start + form.len());
        let step = text[start..].chars().next().map_or(1, char::len_utf8);
        search = start + step;
    }
}

/// Appends one span to an ordered, disjoint list, merging it with the last
/// interval when it overlaps, touches, or starts at the same byte.
///
/// The caller passes spans in order, so one comparison with the tail is
/// enough; nothing is inserted in the middle.
fn push_span(spans: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    match spans.last_mut() {
        Some(last) if start <= last.1 => last.1 = last.1.max(end),
        _ => spans.push((start, end)),
    }
}

/// Builds one text with every span replaced by the marker.
fn replace_spans(text: &str, spans: Vec<(usize, usize)>) -> String {
    if spans.is_empty() {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end) in spans {
        output.push_str(&text[cursor..start]);
        output.push_str("[redacted]");
        cursor = end;
    }
    output.push_str(&text[cursor..]);

    output
}

/// The spellings one Vault value may appear in.
///
/// The plain value is always searched. A value long enough to be worth
/// encoding is also searched in the base64 forms (standard and URL-safe,
/// padded and unpadded) and in its percent-encoded form, because an action's
/// output may print bytes a shell or an HTTP request encoded. A short value's
/// encodings are common text, so they are left alone.
fn value_forms(value: &str) -> Vec<String> {
    if value.is_empty() {
        return Vec::new();
    }
    let mut forms = vec![value.to_owned()];
    if value.len() >= neha::vault::MIN_SCRUB_BYTES {
        forms.extend(encoded_forms(value));
    }
    forms.sort_unstable();
    forms.dedup();

    forms
}

/// Returns the encoded forms one Vault value can appear as, without its plain
/// form. The forms are deduplicated: one value can spell the same encoding
/// twice (the two base64 alphabets agree, or padding is absent anyway).
fn encoded_forms(value: &str) -> Vec<String> {
    let mut forms = vec![
        BASE64_STANDARD.encode(value),
        BASE64_STANDARD_NO_PAD.encode(value),
        BASE64_URL_SAFE.encode(value),
        BASE64_URL_SAFE_NO_PAD.encode(value),
        percent_encoded(value),
    ];
    forms.sort_unstable();
    forms.dedup();

    forms
}

/// Returns the percent-encoded form a URL would carry one value in.
pub(super) fn percent_encoded(value: &str) -> String {
    let unchanged =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
    if value.bytes().all(unchanged) {
        // A value URL encoding leaves untouched is already its plain form.
        return value.to_owned();
    }
    let mut encoded = String::with_capacity(value.len() * 3);
    for byte in value.bytes() {
        if unchanged(byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }

    encoded
}

impl RedactingRuntime<'_> {
    /// Returns this run's redaction rule for one action's Vault values.
    pub(super) fn scrubbed<'b>(&'b self, values: &'b [String]) -> Scrubbed<'b> {
        Scrubbed {
            token: self.secret.as_deref(),
            values,
        }
    }

    /// Resolves the Vault entries one action receives now.
    ///
    /// It reads the record and the sealed store each time, on purpose: the
    /// Vault is the User's, and the User may remove an entry while the Bot
    /// works. A value the Space cannot read is left out of the environment:
    /// the action still runs with the other entries. A strict caller (an MCP
    /// call, a recovered output) checks `unreadable` and refuses value-free
    /// instead of acting on a partial selection.
    pub(super) async fn vault_selection(&self) -> Result<VaultSelection, String> {
        let Some(secrets) = self.secrets else {
            return Ok(VaultSelection {
                environment: self.system_env.clone(),
                ..VaultSelection::default()
            });
        };
        let (environment, unreadable) =
            secret_environment(self.store, self.state, secrets, self.acting, self.bot).await?;
        let mut selection = VaultSelection {
            environment: self.system_env.clone(),
            entries: Vec::with_capacity(environment.len()),
            values: Vec::with_capacity(environment.len()),
            unreadable,
        };
        for secret in environment {
            selection
                .environment
                .push((secret.variable, secret.value.clone()));
            selection.entries.push(secret.entry);
            selection.values.push(secret.value);
        }

        Ok(selection)
    }

    /// Returns a failed action with the run's secrets removed from the text.
    ///
    /// An MCP server's own error is server-supplied text: it can echo a Vault
    /// value an earlier action gave the server, so it passes through the same
    /// scrubber as an answer before it reaches the record and the Model.
    pub(super) fn refused(&self, scrubbed: Scrubbed<'_>, detail: String) -> ActionResult {
        ActionResult::failed(scrubbed.text(&detail))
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
    pub(super) async fn finalize_result(
        &self,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
    ) -> neha_computer::ActionResult {
        let Some(secrets) = self.secrets else {
            // A runtime without the Vault has no historical values to open.
            return redacted_result(result, self.scrubbed(&selection.values));
        };
        let previous = {
            let Ok(state) = self.state.lock() else {
                // A projection that cannot be read cannot vouch for this
                // Computer's history: withholding is the safe answer.
                return withheld_vault_result(result);
            };
            self.previously_exposed(&state, selection)
        };
        let Some(historical) = self.historical_values(secrets, previous).await else {
            return withheld_vault_result(result);
        };
        let mut values = selection.values.clone();
        values.extend(historical);
        // One value carried by several entries is searched once.
        values.sort_unstable();
        values.dedup();

        redacted_result(result, self.scrubbed(&values))
    }

    /// The entries of this run's User this Computer was exposed to before, with
    /// the generation the record names now.
    ///
    /// An entry the record no longer holds, or one another User owns, is not
    /// this run's secret to open: it is skipped, so its bytes never enter this
    /// run's memory. An entry this action is delivering now is skipped too: the
    /// scrubber already has its value from the selection. The caller holds the
    /// state lock.
    pub(super) fn previously_exposed(
        &self,
        state: &State,
        selection: &VaultSelection,
    ) -> Vec<VaultValueRef> {
        state
            .vault_uses_on(self.computer)
            .into_iter()
            .filter(|entry| !selection.entries.contains(entry))
            .filter_map(|entry| {
                let view = state.vault_entry(entry)?;
                let strict = selection
                    .unreadable
                    .iter()
                    .find(|secret| {
                        secret.entry == entry && state.vault_use_seen(secret.entry, self.computer)
                    })
                    .map(|secret| secret.sealed);
                (view.owner == self.acting).then_some(VaultValueRef {
                    entry,
                    owner: view.owner,
                    sealed: view.sealed,
                    strict,
                })
            })
            .collect()
    }

    /// Opens the historical values this Computer may still hold.
    ///
    /// `None` means the output must be withheld: a batch query failed, or a
    /// still-owned historical entry no longer opens or changed generation.
    /// Entries deleted or owned by another User are skipped.
    pub(super) async fn historical_values(
        &self,
        secrets: &Secrets,
        mut previous: Vec<VaultValueRef>,
    ) -> Option<Vec<String>> {
        if previous.is_empty() {
            return Some(Vec::new());
        }
        let ids: Vec<Id> = previous.iter().map(|value| value.entry).collect();
        let rows = self.store.vault_values_for(&ids).await.ok()?;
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
                let Ok(state) = self.state.lock() else {
                    return None;
                };
                state
                    .vault_entry(selected.entry)
                    .filter(|view| view.owner == self.acting)
                    .map(|view| VaultValueRef {
                        entry: view.entry,
                        owner: view.owner,
                        sealed: view.sealed,
                        strict: None,
                    })
            };
            let Some(current) = current else {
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
            values.push(opened.ok()?);
        }

        Some(values)
    }

    /// The values a recovered action's output is scrubbed with.
    ///
    /// A recovered action's output can repeat a Vault value an earlier action
    /// received, so the selection must be readable before the output enters
    /// the record. When it cannot be read the action records a value-free
    /// failure instead of the unscrubbed output.
    pub(super) async fn recovered_action_values(&self) -> Result<Vec<String>, String> {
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
    pub(super) async fn audit_vault_use(&self, entries: &[Id]) -> Result<(), LoopError> {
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
                    json!({"entry": entry, "bot": self.bot, "computer": self.computer}),
                )
            })
            .collect();

        log.append(drafts).await
    }

    /// Returns what the Model sees when it loads a skill.
    pub(super) fn skill_body(&self, name: &str) -> Result<String, String> {
        let state = self
            .state
            .lock()
            .map_err(|_| "the Space state is locked".to_owned())?;
        let skill = state
            .skill_named(self.bot, name)
            .ok_or_else(|| format!("the Bot has no skill named {name:?}"))?;
        Ok(format!(
            "# {}\n\n{}\n\n{}",
            skill.name, skill.description, skill.body
        ))
    }

    /// Calls one tool an MCP server gives the Bot.
    ///
    /// The record already names the server and the tool's original name, so a
    /// server's tool list changing under the run cannot redirect the call.
    /// Text enters the answer as text, an image as a File, and anything else
    /// as JSON text.
    pub(super) async fn mcp_call(
        &self,
        action: Id,
        model_name: &str,
        arguments: &Value,
    ) -> ActionResult {
        let selection = match self.vault_selection().await {
            Ok(selection) => selection,
            Err(error) => return ActionResult::failed(error),
        };
        // A server's answer and its errors can echo any Vault value the run's
        // entries hold, so a partial scrubber would be worse than no call: the
        // unreadable selection refuses before the server is contacted.
        if let Some(unreadable) = selection.unreadable.first() {
            tracing::warn!(
                target: "neha::vault",
                event = "vault.fail",
                entry = %unreadable.entry,
                name = %unreadable.name,
                "an unreadable Vault entry stops an MCP call"
            );
            return ActionResult::failed(format!(
                "I could not read the Vault entry \"{}\".",
                unreadable.name
            ));
        }
        let scrubbed = self.scrubbed(&selection.values);
        let (identity, chat, server) = {
            let state = match self.state.lock() {
                Ok(state) => state,
                Err(_) => return ActionResult::failed("the Space state is locked"),
            };
            let Some(run) = state.runs.get(&self.run) else {
                return ActionResult::failed("the run is gone");
            };
            let Some(view) = run.actions.iter().find(|view| view.id == action) else {
                return ActionResult::failed("the action is gone");
            };
            let (Some(server), Some(tool)) = (view.server, Some(view.tool.clone())) else {
                return ActionResult::failed("the action recorded no server's tool to call");
            };
            let Some(server) = state.mcp(server) else {
                return ActionResult::failed("the MCP server is no longer connected");
            };
            if !state
                .mcps_of(self.bot, self.acting)
                .iter()
                .any(|enabled| enabled.server == server.server)
            {
                return ActionResult::failed("the MCP server is no longer enabled for this Bot");
            }
            // A card names the server and the tool it was made for; a call
            // answered for another one would run code the User never saw.
            let answered = state
                .approvals
                .iter()
                .find(|approval| approval.run == self.run && approval.action == action);
            if let Some(answered) = answered
                && (answered.server != Some(server.server) || answered.tool != tool)
            {
                return ActionResult::failed(
                    "the server changed before the tool ran, so the answer does not cover it",
                );
            }
            (tool, run.chat, server.clone())
        };
        let Some(secrets) = self.secrets else {
            return ActionResult::failed("this runtime cannot read an MCP credential");
        };
        // Each transport starts and uses its client in its own way; the answer
        // both return is recorded by one path below, so a Card is staged the
        // same way whichever server answered.
        let (answer, credential, mut client) = match server.transport() {
            McpTransport::StreamableHttp => {
                // Only a successfully read `None` means no credential: a Vault
                // read that fails is not an absent one, so no request runs with
                // another account's or with none claimed as absent.
                let credential = match selected_mcp_credential(secrets, server.server, self.acting)
                {
                    Ok(credential) => credential,
                    Err(_) => {
                        return ActionResult::failed(
                            "the MCP server's credential cannot be read, so nothing was sent",
                        );
                    }
                };
                let Some(credential) = credential else {
                    return ActionResult::failed(format!(
                        "the MCP server {:?} is not connected",
                        server.name
                    ));
                };
                let Some(url) = server.url.as_deref() else {
                    return ActionResult::failed("the MCP server is not connected");
                };
                let Ok(client) = crate::mcp::McpClient::new(url, Some(&credential)) else {
                    return ActionResult::failed("the MCP server's address is not usable");
                };
                let mut client = client.with_headers(&server.headers);
                if let Err(error) = client.open().await {
                    return self.refused(
                        scrubbed,
                        format!("the MCP server {:?} did not answer: {error}", server.name),
                    );
                }
                let answer = match client.call(&identity, arguments).await {
                    Ok(answer) => answer,
                    Err(crate::mcp::McpError::NotConnected { .. }) => {
                        return ActionResult::failed(format!(
                            "the MCP server {:?} is not connected",
                            server.name
                        ));
                    }
                    Err(error) => {
                        return self.refused(
                            scrubbed,
                            format!(
                                "the MCP server {:?} did not answer {model_name:?}: {error}",
                                server.name
                            ),
                        );
                    }
                };
                (answer, Some(credential), McpCallClient::Http(client))
            }
            McpTransport::Stdio => {
                // A stdio server may need a credential or may not: the process
                // decides. A Vault credential is passed as the token when one
                // exists, and the launch happens either way.
                let spec = match stdio_spec(
                    self.state,
                    self.home,
                    secrets,
                    self.bot,
                    self.acting,
                    &server,
                ) {
                    Ok(spec) => spec,
                    Err(reason) => {
                        return self.refused(
                            scrubbed,
                            format!(
                                "the MCP server {:?} cannot be launched: {reason}",
                                server.name
                            ),
                        );
                    }
                };
                let credential = spec.credential.clone();
                // One action, one budget: the deadline is computed here, before
                // the start, and the app read later in the same action runs
                // under what is left of it. A timeout drops the client, which
                // kills the child.
                let deadline = StdioDeadline::after(STDIO_CALL_TIMEOUT);
                let call = deadline
                    .run(async {
                        let mut client = crate::stdio::StdioClient::start(spec)
                            .await
                            .map_err(|error| error.to_string())?;
                        client.open().await.map_err(|error| error.to_string())?;
                        let answer = client
                            .call(&identity, arguments.clone())
                            .await
                            .map_err(|error| error.to_string())?;

                        Ok::<_, String>((client, answer))
                    })
                    .await;
                match call {
                    Ok(Ok((client, answer))) => (
                        answer,
                        credential,
                        McpCallClient::Stdio { client, deadline },
                    ),
                    Ok(Err(error)) => {
                        return self.refused(
                            scrubbed,
                            format!(
                                "the MCP server {:?} did not answer {model_name:?}: {error}",
                                server.name
                            ),
                        );
                    }
                    Err(_) => {
                        return ActionResult::failed(format!(
                            "the MCP server {:?} did not answer {model_name:?}: the MCP server \
                             did not answer in time",
                            server.name
                        ));
                    }
                }
            }
        };
        self.record_mcp_answer(
            action,
            model_name,
            arguments,
            &answer,
            chat,
            credential.as_deref(),
            scrubbed,
            &mut client,
        )
        .await
    }

    /// Records one accepted MCP answer into the action's result and stages its
    /// app, whatever transport answered.
    ///
    /// Every check that can refuse the answer runs before anything is staged:
    /// the record must never hold a Card for a result the Space refused. Text
    /// enters as text, an image as a File, and a resource as the JSON block the
    /// server sent. A credential, when the call found one, never enters either.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn record_mcp_answer(
        &self,
        action: Id,
        model_name: &str,
        arguments: &Value,
        answer: &crate::mcp::McpAnswer,
        chat: Id,
        credential: Option<&str>,
        scrubbed: Scrubbed<'_>,
        client: &mut McpCallClient,
    ) -> ActionResult {
        let credential = credential.unwrap_or_default();
        // Every check that can refuse the answer runs before anything is
        // staged: the record must never hold a Card for a result the Space
        // refused. Text enters as text, an image as a File, and an audio block
        // or a resource as the JSON block the server sent.
        let mut parts = Vec::new();
        let mut files = Vec::new();
        for (index, content) in answer.content.iter().enumerate() {
            // A block is searched before it is rendered: an image's payload, an
            // audio block's payload, and a resource's blob arrive as base64, so
            // a credential they hide would enter the record under an encoding
            // the literal redaction cannot see.
            if content.carries_credential(credential) {
                return ActionResult::failed(MCP_CREDENTIAL_REFUSAL);
            }
            if content_carries_vault(content, scrubbed.values) {
                return ActionResult::failed(MCP_VAULT_REFUSAL);
            }
            match content {
                crate::mcp::McpContent::Text(text) => {
                    parts.push(scrubbed_credential_text(text, credential, scrubbed));
                }
                crate::mcp::McpContent::Image { media_type, data } => {
                    if data.len() as u64 > neha::file::MAX_FILE_BYTES {
                        parts.push(format!("[an image of {} bytes was too large]", data.len()));
                        continue;
                    }
                    let name = format!("mcp-image-{}.{}", index + 1, media_extension(media_type));
                    let sha256 = match self.blobs.put(data).await {
                        Ok(sha256) => sha256,
                        Err(error) => {
                            return ActionResult::failed(format!(
                                "cannot store an image from the MCP server: {error}"
                            ));
                        }
                    };
                    let file = Id::new();
                    let Some(log) = &self.log else {
                        return ActionResult::failed("this runtime cannot record an MCP image");
                    };
                    files.push(file_added(
                        Author::Bot(log.bot),
                        Some(log.acting),
                        &FileAdded {
                            file,
                            chat,
                            name: name.clone(),
                            media_type: media_type.clone(),
                            size: data.len() as u64,
                            sha256,
                        },
                    ));
                    parts.push(format!("[image {name}]"));
                }
                crate::mcp::McpContent::Audio { raw, .. } => {
                    // An audio block enters the answer as the whole block the
                    // server sent, redacted, not as a rebuilt one: annotations,
                    // `_meta`, and every field a future version adds survive,
                    // and the payload the credential check searched once
                    // decoded is the payload the Model reads.
                    parts.push(serialized_redacted(raw, credential, scrubbed));
                }
                crate::mcp::McpContent::Resource { raw, .. } => {
                    // An embedded resource enters the answer as the whole
                    // block the server sent, redacted, so the Model reads its
                    // annotations, its `_meta`, and every field a future
                    // version adds. Its text payload is a plain string, so the
                    // redaction reaches it; a binary payload's decoded bytes
                    // were searched above.
                    parts.push(serialized_redacted(raw, credential, scrubbed));
                }
                crate::mcp::McpContent::Other(value) => {
                    parts.push(serialized_redacted(value, credential, scrubbed));
                }
            }
        }
        if !files.is_empty() {
            let Some(log) = &self.log else {
                return ActionResult::failed("this runtime cannot record the MCP server's answer");
            };
            if let Err(error) = log.append(files).await {
                return ActionResult::failed(format!(
                    "cannot record the MCP server's answer: {error}"
                ));
            }
        }
        // Every part was scrubbed once where it entered the answer; the join
        // and the assembled result must not scrub again, or a short value
        // spelled inside the marker would nest markers in the record and in
        // the Model's next request.
        let text = parts.join("\n");
        let mut result = if answer.is_error {
            ActionResult::failed(text)
        } else {
            ActionResult::succeeded(ToolOutput::full(text))
        };
        // The result is accepted and final. Only now may the app be read and
        // its Card staged: the record never sees a Card for a result the Space
        // did not accept, and an app that cannot be presented never fails the
        // call.
        let report = self
            .stage_app_card(
                action, model_name, arguments, answer, chat, credential, scrubbed, client,
            )
            .await;
        if let Some(report) = report
            && result.error.is_none()
        {
            // A presentation failure is not the Model's business: it rides the
            // action's non-model field, which the run activity shows. The
            // report is redacted too: it enters the record like every answer.
            let report = scrubbed_credential_text(&report, credential, scrubbed);
            result.error = Some(report);
        }

        result
    }

    /// Stores the app that renders one tool's answer and stages its Card.
    ///
    /// Called only once the tool's result is accepted. The HTML is stored
    /// before the record names it, and the File and the Message wait for the
    /// action's result so one append records them all. A failure never fails
    /// the call: the line this returns says what the app could not do, and the
    /// caller reports it outside the Model's text.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn stage_app_card(
        &self,
        action: Id,
        model_name: &str,
        arguments: &Value,
        answer: &crate::mcp::McpAnswer,
        chat: Id,
        credential: &str,
        scrubbed: Scrubbed<'_>,
        client: &mut McpCallClient,
    ) -> Option<String> {
        let declared = self.mcp.get(model_name)?;
        let uri = declared.ui_resource.clone()?;
        let log = self.log.as_ref()?;
        let resource = match client.read_resource(&uri).await {
            Ok(resource) => resource,
            Err(error) => {
                return Some(format!("the MCP server's app could not be read: {error}"));
            }
        };
        let is_app = resource.mime_type.as_deref().is_some_and(|mime_type| {
            mime_type
                .trim()
                .eq_ignore_ascii_case(crate::mcp::APP_MIME_TYPE)
        });
        if !is_app {
            return Some("the MCP server's app is not an MCP App".to_owned());
        }
        // The policy is composed from the credential the call uses, so a
        // declared origin that names it never enters the record. A stdio call
        // may have no credential at all.
        let csp = resource.content_security_policy((!credential.is_empty()).then_some(credential));
        if !credential.is_empty() && csp.contains(credential) {
            // A policy the fixed directives happen to spell the credential
            // with would store it in the record: no Card is better than one
            // that does.
            return Some(
                "the MCP server's app cannot keep its credential out of a Card".to_owned(),
            );
        }
        let Ok(html) = String::from_utf8(resource.data) else {
            return Some("the MCP server's app is not text".to_owned());
        };
        // The HTML goes through the same redaction as every other answer, so
        // a credential or a Vault value a server printed into it never enters
        // the record. The redaction can grow the bytes, so the File bound is
        // checked on the redacted text: an app that outgrows a File records no
        // Card at all.
        let html = scrubbed_credential_text(&html, credential, scrubbed);
        if html.len() as u64 > neha::file::MAX_FILE_BYTES {
            return Some("the MCP server's app is too large".to_owned());
        }
        // The policy, the File name, and every field of the Card are strings
        // the record keeps: the run's scrubber reaches all of them.
        let card = scrubbed_app_card(arguments, &answer.raw, credential, &csp, scrubbed);
        if card.validate().is_err() {
            return Some("the MCP server's app does not fit a Card".to_owned());
        }
        // The Card is the record: a credential the server hid behind base64 in
        // the arguments or the raw result would be recoverable there, even
        // though every literal occurrence was replaced. No Card is better than
        // one that keeps it.
        if card
            .input
            .as_ref()
            .is_some_and(|input| carries_credential(input, credential))
            || card
                .result
                .as_ref()
                .is_some_and(|result| carries_credential(result, credential))
        {
            return Some(
                "the MCP server's app cannot keep its credential out of a Card".to_owned(),
            );
        }
        let sha256 = match self.blobs.put(html.as_bytes()).await {
            Ok(sha256) => sha256,
            Err(error) => {
                return Some(format!("the MCP server's app cannot be stored: {error}"));
            }
        };
        let file = card
            .file
            .expect("an app Card names the File it was checked for");
        let message = Id::new();
        log.stage_card(
            action,
            vec![
                file_added(
                    Author::Bot(log.bot),
                    Some(log.acting),
                    &FileAdded {
                        file,
                        chat,
                        name: app_file_name(&scrubbed_credential_text(
                            &declared.tool,
                            credential,
                            scrubbed,
                        )),
                        media_type: crate::mcp::APP_MIME_TYPE.to_owned(),
                        size: html.len() as u64,
                        sha256,
                    },
                ),
                MessageDraft::bot_action_card(
                    log.bot,
                    log.acting,
                    chat,
                    message,
                    scrubbed_credential_text("", credential, scrubbed),
                    card,
                )
                .into_draft(),
            ],
        );
        None
    }

    /// Returns the script identity the action recorded when it started.
    ///
    /// The loop resolved it before the action started, so a name that changed
    /// since cannot make the action run another script.
    pub(super) fn dispatched_script(
        &self,
        action: Id,
    ) -> Result<neha_loop::ScriptIdentity, String> {
        let state = self
            .state
            .lock()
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
    pub(super) fn script_still_answers(
        &self,
        action: Id,
        identity: &neha_loop::ScriptIdentity,
        call_skill: &str,
        call_script: &str,
    ) -> Result<(), String> {
        let state = self
            .state
            .lock()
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
            .lock()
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
    pub(super) async fn screen_input_is_refused(&self, expected: Option<u64>) -> bool {
        let _ordering = self.screens.lock_control(self.computer, self.bot).await;
        let Ok(state) = self.state.lock() else {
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
        if let Ok(mut state) = self.state.lock() {
            state.require_observation(self.run);
        }
    }
}

impl neha_computer::ComputerRuntime for RedactingRuntime<'_> {
    #[allow(clippy::manual_async_fn)]
    fn execute(
        &self,
        action: neha_computer::Action,
    ) -> impl std::future::Future<Output = neha_computer::ActionResult> + Send {
        async move {
            // The last word on a screen input belongs to the screen's guard: a
            // handoff that landed after the loop's generation check means the
            // action must not run, so it fails here instead of reaching the
            // Computer with an old decision. The refusal leaves the run owing a
            // fresh screenshot: asking the Model again is not a look at the
            // screen. An action that never runs records no Vault use.
            let screen_generation = self.screen_input_generation(&action);
            let screen_input = matches!(
                &action,
                neha_computer::Action::Screen { command } if command.is_input()
            );
            if screen_input && self.screen_input_is_refused(screen_generation).await {
                self.require_observation();
                return neha_computer::ActionResult::failed(
                    neha_computer::SCREEN_CHANGED_WHILE_READY,
                );
            }
            // One selection decides the environment, the audit, and the
            // scrubber of this action: the Vault may have changed since the
            // one before it.
            let selection = match self.vault_selection().await {
                Ok(selection) => selection,
                Err(error) => return neha_computer::ActionResult::failed(error),
            };
            self.inner.set_env(selection.environment.clone());
            // A refused call never reaches here, so the audit marks only the
            // actions that actually run.
            if let Err(error) = self.audit_vault_use(&selection.entries).await {
                return neha_computer::ActionResult::failed(format!(
                    "the Vault's use could not be recorded: {error}"
                ));
            }
            let result = self.inner.execute_screen(action, screen_generation).await;

            self.finalize_result(result, &selection).await
        }
    }

    #[allow(clippy::manual_async_fn)]
    fn read_bytes(
        &self,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, neha_computer::ByteError>> + Send {
        let path = path.to_owned();
        async move { self.inner.read_bytes(&path).await }
    }

    #[allow(clippy::manual_async_fn)]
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
    fn may_finish_silently(&self) -> bool {
        self.state
            .lock()
            .is_ok_and(|state| state.run_may_finish_silently(self.run))
    }

    #[allow(clippy::manual_async_fn)]
    fn serve(
        &self,
        action: Id,
        call: SpaceCall,
    ) -> impl std::future::Future<Output = Result<ActionResult, LoopError>> + Send {
        async move {
            match call {
                SpaceCall::Skill { name } => Ok(match self.skill_body(&name) {
                    Ok(body) => ActionResult::succeeded(ToolOutput::full(body)),
                    Err(error) => ActionResult::failed(error),
                }),
                SpaceCall::Mcp { name, arguments } => {
                    Ok(self.mcp_call(action, &name, &arguments).await)
                }
                SpaceCall::StandingWork(call) => {
                    let Some(log) = self.log.as_ref() else {
                        return Ok(ActionResult::failed(
                            "the Standing Work run is gone".to_owned(),
                        ));
                    };
                    match super::standing::tool(log, action, call).await {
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
                    self.inner.set_env(selection.environment.clone());
                    if let Err(error) = self.audit_vault_use(&selection.entries).await {
                        return Ok(ActionResult::failed(format!(
                            "the Vault's use could not be recorded: {error}"
                        )));
                    }
                    let result = self
                        .inner
                        .execute(Action::RunScript {
                            name: identity.name,
                            content,
                            arguments,
                        })
                        .await;

                    Ok(self.finalize_result(result, &selection).await)
                }
            }
        }
    }

    fn take_picture(&self) -> Option<neha_computer::Picture> {
        self.inner.take_picture()
    }

    // The loop asks before a Model request: the reply it produces is bound to
    // the picture the run holds now, so a screenshot inside that reply cannot
    // count as the look the Model decided from.
    fn begin_decision(&self) {
        if let Ok(mut state) = self.state.lock() {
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
        screen_input: bool,
    ) -> impl std::future::Future<Output = Option<Yield>> + Send {
        let controlled = self.screens.controlled(self.computer, self.bot);
        let stale = !controlled
            && screen_input
            && self
                .state
                .lock()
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

#[allow(clippy::too_many_arguments)]
async fn finish_run_with(
    store: &Store,
    state: &Mutex<State>,
    home: &Home,
    blobs: &Blobs,
    instructions_only: bool,
    secrets: &Secrets,
    model: &ModelClient,
    events: &tokio::sync::broadcast::Sender<Event>,
    tool_timeout: Duration,
    links: &ComputerLinks,
    screens: &crate::screens::Screens,
    approvals: &tokio::sync::Mutex<()>,
    pending: PendingRun,
    history: Vec<neha_loop::Message>,
    continuation: Option<neha_loop::Continuation>,
    resume: Option<Resume>,
    base_usage: neha::usage::Usage,
    recovery: Option<(u32, Option<crate::state::ActionView>)>,
    attempted: std::sync::Arc<AtomicBool>,
    offered: OfferedTools,
    runs: &RunQueue,
    expiry: &Expiry,
    standing: &crate::standing::StandingControl,
) -> Result<Finished, ApiError> {
    let computer = pending.computer;
    // A Vault entry that cannot be read no longer stops the run: each
    // action resolves its own entries, delivers the readable ones, and leaves
    // an unreadable one out.
    let system_env = bot_environment(state, &pending, links.hosted_workers(), links)?;
    let secret = system_env
        .iter()
        .find(|(key, _)| key == "NEHA_BOT_TOKEN")
        .map(|(_, value)| value.clone());
    // The Computer's kind picks the runtime: a hosted Computer runs inside
    // the Space, a local one across its channel. The queue never starts a run
    // whose local Computer is offline; starting one here anyway fails it the
    // way a User would see a Computer that went away.
    let kind = state
        .lock()
        .ok()
        .and_then(|state| state.computers.get(&computer).map(|view| view.kind.clone()));
    let runtime = match (kind.as_deref(), links.hosted_workers()) {
        (Some("local"), _) | (Some("hosted"), true) => {
            if kind.as_deref() == Some("hosted") && pending.cwd.is_some() {
                let outcome = RunOutcome::Reply {
                    text: "I could not start my Computer: a Hosted Computer works only in its Workspace."
                        .to_owned(),
                    usage: neha::usage::Usage::default(),
                    succeeded: false,
                };
                return finish_completion(store, state, &pending, outcome, runs).await;
            }
            let Some(link) = links.link(computer) else {
                let outcome = RunOutcome::Reply {
                    text: "I could not start my Computer: it is offline.".to_owned(),
                    usage: neha::usage::Usage::default(),
                    succeeded: false,
                };
                return finish_completion(store, state, &pending, outcome, runs).await;
            };
            RunRuntime::Remote({
                let mut runtime = RemoteRuntime::new(
                    link,
                    pending.bot.id,
                    links.ids(),
                    tool_timeout.saturating_add(TIMEOUT_GRACE),
                )
                .with_access(run_access(&pending.access, pending.cwd.as_deref()));
                if let Some(cwd) = &pending.cwd {
                    runtime = runtime.with_working_dir(cwd);
                }
                if let Some(folder) = &pending.once_grant {
                    runtime = runtime.with_once_grant(folder);
                }
                runtime.with_env(system_env.clone())
            })
        }
        _ => {
            if pending.cwd.is_some() {
                let outcome = RunOutcome::Reply {
                    text: "I could not start my Computer: a Hosted Computer works only in its Workspace."
                        .to_owned(),
                    usage: neha::usage::Usage::default(),
                    succeeded: false,
                };
                return finish_completion(store, state, &pending, outcome, runs).await;
            }
            // The sandbox sees the whole Computer Workspace at /workspace,
            // so Bots on the same Computer share its files. The run starts in
            // its own Bot's directory inside that tree.
            let workspace = home.workspace_dir(computer);
            let bot_dir = home.bot_workspace_dir(computer, pending.bot.id);
            let bot_path = bot_dir.to_string_lossy().into_owned();
            let prepared = std::fs::create_dir_all(&bot_dir)
                .map_err(|error| error.to_string())
                .and_then(|()| {
                    LocalRuntime::hosted_with_hidden(&workspace, vec![home.root().to_path_buf()])
                        .and_then(|runtime| runtime.with_working_dir(&bot_path))
                        .map_err(|error| error.to_string())
                });
            match prepared {
                Ok(runtime) => RunRuntime::Managed(
                    runtime
                        .with_timeout(tool_timeout)
                        .with_env(system_env.clone()),
                ),
                Err(error) => {
                    let outcome = RunOutcome::Reply {
                        text: format!("I could not start my Computer: {error}"),
                        usage: neha::usage::Usage::default(),
                        succeeded: false,
                    };
                    return finish_completion(store, state, &pending, outcome, runs).await;
                }
            }
        }
    };
    let log = RunLog {
        store,
        state,
        events,
        runs,
        links,
        blobs,
        approvals,
        expiry: expiry.clone(),
        standing,
        bot: pending.bot.id,
        acting: pending.acting,
        run: pending.run,
        chat: pending.chat.id(),
        cwd: pending.cwd.clone(),
        access: pending.access.clone(),
        cards: std::sync::Arc::new(Mutex::new(HashMap::new())),
        attempted,
        parts: PromptParts {
            bot_name: pending.bot.name.clone(),
            bot: pending.bot.id,
            chat: pending.chat.id(),
            run: pending.run,
            acting: pending.acting,
            skills: offered.skills.clone(),
        },
    };
    let runtime = RedactingRuntime {
        inner: runtime,
        secret,
        system_env,
        computer,
        state,
        store,
        home,
        blobs,
        bot: pending.bot.id,
        run: pending.run,
        instructions_only,
        acting: pending.acting,
        secrets: Some(secrets),
        log: Some(log.clone()),
        mcp: offered.mcp.clone(),
        screens,
        standing_aside: Mutex::new(None),
    };
    execute_run(RunExecution {
        store,
        state,
        model,
        events,
        blobs,
        pending,
        history,
        continuation,
        resume,
        base_usage,
        recovery,
        offered,
        runs,
        log,
        runtime,
        planner: &CommandRecovery,
        provider_protocol,
    })
    .await
}

/// Builds the tools one run offers through the command surface's MCP capabilities.
pub(super) async fn offered_tools(
    state: &Mutex<State>,
    home: &Home,
    secrets: &Secrets,
    bot: Id,
    acting: Id,
    instructions_only: bool,
    screens: bool,
) -> OfferedTools {
    discover_tools(
        state,
        home,
        secrets,
        bot,
        acting,
        instructions_only,
        screens,
        &CommandMcp,
    )
    .await
}

/// Records a recovered action with the command-side runtime's scrubber.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(super) async fn record_recovered_action(
    store: &Store,
    state: &Mutex<State>,
    events: &tokio::sync::broadcast::Sender<Event>,
    pending: &PendingRun,
    action: &crate::state::ActionView,
    output: String,
    error: Option<String>,
    status: RecordedActionStatus,
    scrubbed: Scrubbed<'_>,
) -> Result<(), ApiError> {
    record_recovered_action_with(
        store, state, events, pending, action, output, error, status, scrubbed,
    )
    .await
}

struct CommandMcp;

impl RunMcpCapabilities for CommandMcp {
    fn selected_mcp_credential(
        &self,
        secrets: &Secrets,
        server: Id,
        acting: Id,
    ) -> Result<Option<String>, &'static str> {
        selected_mcp_credential(secrets, server, acting)
    }

    fn stdio_spec(
        &self,
        state: &Mutex<State>,
        home: &Home,
        secrets: &Secrets,
        bot: Id,
        acting: Id,
        server: &crate::state::McpServerView,
    ) -> Result<crate::stdio::StdioSpec, String> {
        stdio_spec(state, home, secrets, bot, acting, server)
    }
}

struct CommandRecovery;

impl RunRecoveryPlanner for CommandRecovery {
    fn prepare_recovery(
        &self,
        state: &Mutex<State>,
        run: &crate::state::RunView,
        mcp: &McpCatalog,
        pictures: &HashMap<String, neha_computer::Picture>,
    ) -> Result<RecoveryPlan, String> {
        prepare_recovery(state, run, mcp, pictures)
    }
}

impl RunActionRuntime for RedactingRuntime<'_> {
    fn recovered_action_values(
        &self,
    ) -> impl std::future::Future<Output = Result<Vec<String>, String>> + Send {
        RedactingRuntime::recovered_action_values(self)
    }

    fn scrubbed<'a>(&'a self, values: &'a [String]) -> impl ActionScrubber + Send + 'a {
        CommandScrubbed {
            runtime: self,
            values,
        }
    }
}

struct CommandScrubbed<'a> {
    runtime: &'a RedactingRuntime<'a>,
    values: &'a [String],
}

impl ActionScrubber for CommandScrubbed<'_> {
    fn text(&self, text: &str) -> String {
        RedactingRuntime::scrubbed(self.runtime, self.values).text(text)
    }
}

#[cfg(test)]
impl ActionScrubber for Scrubbed<'_> {
    fn text(&self, text: &str) -> String {
        Scrubbed::text(self, text)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use neha::record::RunOrigin;
    use neha::seq::Seq;
    use serde_json::json;

    use super::*;
    use crate::state::{ActionView, RunView, StepView};

    #[test]
    fn a_truncated_run_keeps_the_projection_fields_and_usage_seq() {
        let mut run = super::super::fixtures::run_view(None);
        run.origin = RunOrigin::StandingWork;
        run.quiet = true;
        run.usage = Some(neha::usage::Usage {
            uncached_input: 30,
            cache_read: 4,
            cache_write: 5,
            output: 6,
            reasoning: 7,
        });
        run.usage_seq = Seq::from_i64(42).unwrap();
        run.actions.push(ActionView {
            id: Id::new(),
            step: 1,
            tool: "shell".to_owned(),
            arguments: json!({"command": "true"}),
            server: None,
            skill: None,
            script: None,
            script_sha256: None,
            finished: true,
            status: neha::record::ActionStatus::Succeeded,
            output: "x".repeat(RUN_SHOW_BYTES + 1),
            shell: None,
            truncated: false,
            omitted_bytes: 0,
            error: None,
            image: None,
        });
        run.steps = (0..20_000)
            .map(|index| StepView {
                index: u32::try_from(index).unwrap(),
                usage: Some(neha::usage::Usage {
                    uncached_input: 1,
                    ..neha::usage::Usage::default()
                }),
                tool_calls: 0,
                skipped: Vec::new(),
            })
            .collect();

        let projected = serde_json::to_value(&run).unwrap();
        let value = bounded_run(&run).unwrap();
        assert_eq!(value["truncated"], true);
        assert_eq!(value["actions"], json!([]));
        assert_eq!(value["steps"], json!([]));
        assert_eq!(value["usage_seq"], json!(run.usage_seq));
        assert_eq!(value["usage"], json!(run.usage));
        assert_eq!(value["quiet"], true);
        assert_eq!(value["origin"], "standing_work");
        assert!(
            serde_json::to_vec(&value).unwrap().len() <= RUN_SHOW_BYTES,
            "the fallback stays inside the command-frame budget"
        );

        let projected_keys: BTreeSet<_> = projected.as_object().unwrap().keys().collect();
        let value_keys: BTreeSet<_> = value.as_object().unwrap().keys().collect();
        assert!(
            projected_keys.is_subset(&value_keys),
            "the fallback must keep every projected wire field"
        );
        let decoded: RunView = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.usage_seq, run.usage_seq);
        assert_eq!(decoded.usage, run.usage);
        assert_eq!(decoded.quiet, run.quiet);
        assert_eq!(decoded.origin, run.origin);
    }
}
