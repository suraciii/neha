//! Run admission, status, stop, completion, and resume orchestration.
//!
//! This module owns the command surface, queue lifecycle entry points, and
//! terminal event writes, and recovery planning. The parent module retains
//! the Model execution loop.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use neha::id::Id;
use neha::record::{ActionStatus as RecordedActionStatus, Author, Event, EventDraft, EventKind};
use neha::seq::Seq;
use neha::surface::ThinkingLevel;
use neha::vault::{VaultKind, secret_variable};
use neha_computer::{Action, Picture};
use neha_loop::model::Message as LoopMessage;
use neha_loop::{RecordedCall as LoopCall, Resume, RunOutcome, Yield, call_id};
use serde_json::{Value, json};

use crate::blobs::Blobs;
use crate::computer_link::ComputerLinks;
use crate::diagnostics::scrub_error;
use crate::home::Home;
use crate::identity::Account;
use crate::model::ModelClient;
use crate::runs::RunQueue;
use crate::secrets::Secrets;
use crate::server::ApiError;
use crate::state::{BotView, ModelView, ProviderView, RunStatus, State, VaultRequestView};
use crate::store::{AppendRequest, Store, StoredVaultValue};

#[cfg(any(test, feature = "test-support"))]
use super::pause_wait_before_record;
use super::{
    CommandContext, Compactor, McpCatalog, OfferedTools, Outcome, PromptParts, RunLog, Scrubbed,
    append, apply, build_history, call_matches_action, compaction_span, existing, existing_outcome,
    finish_run_with, history_messages_for_run, is_memory_call, is_plan_call, is_vault_call,
    json_error, offered_tools, open_stored_vault_value, preflight_bot, read, recorded_model_name,
    refresh_vault_value, replayed_memory_answer, replayed_plan_answer, replayed_vault_answer,
    screens_offered, store_error, system_prompt_with_skills,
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
                target
                    .settles_command
                    .then_some((target.command, confirmation)),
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
pub(super) fn stop_end_events(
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
    // The command that started the run settles with the stopped outcome, so a
    // client that waits for it reads how the run ended.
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

    let steps = value["steps"].clone();
    Ok(json!({
        "id": run.id,
        "chat": run.chat,
        "bot": run.bot,
        "acting": run.acting,
        "command": run.command,
        "message": run.message,
        "seq": run.seq,
        "status": run.status,
        "reply": run.reply,
        "usage": run.usage,
        "error": run.error,
        "approval": run.approval,
        "steps": steps,
        "actions": [],
        "plan": run.plan,
        "truncated": true,
    }))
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

/// A run the queue is about to work.
pub struct PendingRun {
    /// The run.
    pub run: Id,
    /// The Conversation.
    pub chat: crate::state::ConversationView,
    /// The Bot.
    pub bot: BotView,
    /// The Computer the run works on; a start snapshots the Bot's Computer,
    /// and a resume keeps the one the run started on.
    pub computer: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// The Message that started the run.
    pub message: Id,
    /// The command to confirm when the run finishes.
    pub command: Id,
    /// Whether this Run settles the command that queued it.
    pub settles_command: bool,
    /// Whether an empty final reply is a silent success.
    pub allow_silent: bool,
    /// The directory this run works in, when it named one.
    pub cwd: Option<String>,
    /// The access the run's actions carry, fixed when it starts.
    pub access: crate::state::AccessView,
    /// A folder allowed for the next action after a one-time grant.
    pub once_grant: Option<String>,
    /// The Model to call.
    pub model: ModelView,
    /// The Provider that offers the Model.
    pub provider: ProviderView,
    /// The Provider's API key.
    pub api_key: String,
    /// The thinking level this run uses, when its Model can think.
    pub thinking: Option<ThinkingLevel>,
    /// How a run this Space start recovered from the record continues.
    pub recovery: Option<RecoveryPlan>,
}

/// How one interrupted run continues from the record.
pub enum RecoveryPlan {
    /// The record already holds the run's final answer; finish it without a
    /// Model call.
    Final {
        /// The text the Bot answered.
        text: String,
        /// Whether the answer was a final answer.
        succeeded: bool,
        /// The usage the completed steps reported, including the final reply.
        usage: neha::usage::Usage,
        /// The step to record before finishing, when the final reply was
        /// recorded but its step was not.
        record_step: Option<u32>,
        /// The usage the final reply reported.
        reply_usage: neha::usage::Usage,
    },
    /// The run continues from the first step it did not finish.
    Continue(Box<ContinuePlan>),
}

/// The record a continuation replays.
pub struct ContinuePlan {
    /// The step the run continues with.
    pub next_step: u32,
    /// The Messages the completed steps replay.
    pub history: Vec<neha_loop::Message>,
    /// The reply of the step in flight, when the record kept one.
    pub resume: Option<Resume>,
    /// The usage of the completed steps.
    pub base_usage: neha::usage::Usage,
    /// An action that started and never returned, when its effect can be
    /// verified before the run continues.
    pub unknown: Option<crate::state::ActionView>,
}

/// Records that the Bot starts a queued run and streams the event.
pub async fn start_run(
    store: &Store,
    state: &Mutex<State>,
    events: &tokio::sync::broadcast::Sender<Event>,
    pending: &PendingRun,
    runs: &RunQueue,
) -> Result<bool, ApiError> {
    // The start is recorded under the Bot's gate, so it cannot land after the
    // stop that ended the run it selected.
    let _gate = runs.gate(pending.bot.id).await;
    let queued = {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .get(&pending.run)
            .is_some_and(|run| run.status == RunStatus::Queued)
    };
    if !queued {
        return Ok(false);
    }
    let drafts = vec![
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(pending.bot.id),
            json!({
                "run": pending.run,
                "chat": pending.chat.id(),
                "bot": pending.bot.id,
                "message": pending.message,
                "command": pending.command,
            }),
        )
        .acting(pending.acting),
        // The access is recorded with the start, so every action this run
        // takes carries the same permission whatever the owner changes after.
        EventDraft::new(
            EventKind::RunAccess,
            Author::Bot(pending.bot.id),
            json!({
                "run": pending.run,
                "full_access": pending.access.full_access,
                "grants": pending.access.grants,
                "cwd_writable": pending.access.cwd_writable,
            }),
        )
        .acting(pending.acting),
    ];
    let appended = append(
        store,
        state,
        Id::new(),
        format!("run.start:{}", pending.run),
        drafts,
        None,
        None,
    )
    .await?;
    for event in appended.events {
        let _ = events.send(event);
    }

    Ok(true)
}

/// Rebuilds the work of a run that was still waiting when the Space stopped.
///
/// The Chat, the Provider, or its key may be gone; the caller records the run
/// as failed then, so a restored queue never keeps a run that cannot start.
pub async fn resume_pending(
    state: &Mutex<State>,
    secrets: &Secrets,
    run: &crate::state::RunView,
) -> Result<PendingRun, ApiError> {
    let (bot, model, provider, api_key, thinking, chat) = {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        if let Some(chat) = state.chats.get(&run.chat) {
            let bot = state
                .bots
                .get(&chat.bot)
                .cloned()
                .ok_or_else(|| ApiError::internal("the Chat has no Bot"))?;
            let (bot, model, provider, api_key, thinking) = preflight_bot(&state, secrets, bot)?;
            (
                bot,
                model,
                provider,
                api_key,
                thinking,
                crate::state::ConversationView::Chat(chat.clone()),
            )
        } else {
            if !state.can_act_in_conversation(run.chat, run.bot, run.acting) {
                return Err(ApiError::not_found("no such Conversation"));
            }
            let bot = state
                .bots
                .get(&run.bot)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such Bot"))?;
            let (bot, model, provider, api_key, thinking) = preflight_bot(&state, secrets, bot)?;
            let group = state
                .groups
                .get(&run.chat)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such Group"))?;
            (
                bot,
                model,
                provider,
                api_key,
                thinking,
                crate::state::ConversationView::Group(group),
            )
        }
    };

    let computer = run.computer.unwrap_or(bot.computer);
    let access = resumed_access(run, &bot)?;

    Ok(PendingRun {
        run: run.id,
        chat,
        bot,
        computer,
        acting: run.acting,
        message: run.message,
        command: run.command,
        settles_command: run.settles_command,
        allow_silent: run.allow_silent,
        cwd: run.cwd.clone(),
        access,
        once_grant: run.once_grant.clone(),
        model,
        provider,
        api_key,
        thinking,
        recovery: None,
    })
}

/// Records a queued run that cannot start as failed, confirming its command.
///
/// The Bot answers in the Chat and the run ends, so a restart never leaves the
/// waiting run and its command hanging.
pub async fn fail_queued_run(
    store: &Store,
    state: &Mutex<State>,
    events: &tokio::sync::broadcast::Sender<Event>,
    run: &crate::state::RunView,
    reason: &str,
    runs: &RunQueue,
) -> Result<(), ApiError> {
    // A stop already recorded the end: the failure writes nothing.
    let _gate = runs.gate(run.bot).await;
    if !run_is_active(state, run.id)? {
        return Ok(());
    }
    let reply = Id::new();
    let text = format!("I could not start my run: {reason}");
    let usage = neha::usage::Usage::default();
    let drafts = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(run.bot),
            json!({"message": reply, "chat": run.chat, "text": text, "run": run.id}),
        )
        .acting(run.acting),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(run.bot),
            json!({
                "run": run.id,
                "status": RunStatus::Failed,
                "reply": reply,
                "usage": usage,
                "error": reason,
            }),
        )
        .acting(run.acting),
    ];
    let result = json!({
        "run": run.id,
        "message": run.message,
        "status": RunStatus::Failed,
        "reply": reply,
        "text": text,
        "usage": usage,
    });
    let appended = append(
        store,
        state,
        Id::new(),
        format!("run.fail:{}", run.id),
        drafts,
        None,
        run.settles_command.then_some((run.command, result)),
    )
    .await?;
    for event in appended.events {
        let _ = events.send(event);
    }

    Ok(())
}

/// What a finished entry point left for the pump.
pub enum Finished {
    /// The run wrote events; the pump streams them.
    Completed(Vec<Event>),
    /// The run waits for an approval and wrote no final event.
    Waiting,
    /// The acting User stopped the run, and the stop command already recorded
    /// its end and settled the run's command.
    Cancelled,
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
pub async fn finish_run(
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
) -> Result<Finished, ApiError> {
    let history = build_history(state, &pending)?;
    let compactor = Compactor::new(model, &pending)?;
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
        blobs,
        approvals,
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
    )
    .await
}

/// Compacts a Chat's history before a run when the projection reaches the
/// Model's threshold.
///
/// The silent turn writes what the Bot has not written down, the summary
/// replaces the oldest span, and the request reads the summary and the text
/// after the cut. A conversation with no span to cut, or one whose summary
/// failed, keeps its whole history: the run goes on either way.
async fn compact_history(
    state: &Mutex<State>,
    log: &RunLog<'_>,
    compactor: &Compactor<'_>,
    pending: &PendingRun,
    offered: &OfferedTools,
    history: Vec<LoopMessage>,
) -> Vec<LoopMessage> {
    if pending.model.context_limit == 0 {
        return history;
    }
    let Some(threshold) =
        neha_loop::context_threshold(pending.model.context_limit, pending.model.max_output)
    else {
        return history;
    };
    let mut projection = Vec::with_capacity(history.len() + 1);
    projection.push(LoopMessage::system(system_prompt_with_skills(
        state,
        pending,
        &offered.skills,
    )));
    projection.extend(history.iter().cloned());
    if neha_loop::estimate_tokens(&projection, &offered.tools) < threshold {
        return history;
    }
    let cutoff = {
        let Ok(state) = state.lock() else {
            return history;
        };
        state
            .runs
            .get(&pending.run)
            .and_then(|run| run.started)
            .unwrap_or(Seq::ZERO)
    };
    let plan = {
        let Ok(state) = state.lock() else {
            return history;
        };
        compaction_span(&state, pending.chat.id(), pending.bot.id, cutoff)
    };
    let Some(plan) = plan else {
        return history;
    };
    // This run attempts one compaction. A summary that fails after a flush
    // that wrote notes leaves the notes in the record and the run with its
    // original history: the loop does not flush the same cut again.
    log.attempted.store(true, Ordering::SeqCst);
    // The silent turn writes notes first, so the summary can count on them.
    log.write_notes(compactor, &history).await;
    let Some(summary) = compactor.summarize(&plan.span).await else {
        return history;
    };
    if let Err(error) = log.record_compaction(plan.up_to_seq, summary).await {
        tracing::warn!(
            target: "neha::store",
            event = "store.fail",
            operation = "record_compaction",
            error_message = scrub_error(&error.to_string()).as_str(),
            "cannot record a compaction"
        );
        return history;
    }
    let Ok(state) = state.lock() else {
        return history;
    };

    history_messages_for_run(
        &state,
        pending.chat.id(),
        pending.bot.id,
        pending.acting,
        cutoff,
        Some(pending.message),
    )
}

pub(super) fn allows_silent(state: &State, run: &crate::state::RunView) -> bool {
    run.allow_silent || state.run_may_finish_silently(run.id)
}

/// Finishes a recovered run whose final answer is already in the record.
///
/// It needs no Computer and no Provider: the Message and the run's end are
/// pure record writes, so an offline machine or a missing key cannot lose an
/// answer the Model already gave.
#[allow(clippy::too_many_arguments)]
async fn finish_recovered_final(
    store: &Store,
    state: &Mutex<State>,
    events: &tokio::sync::broadcast::Sender<Event>,
    run: &crate::state::RunView,
    text: String,
    succeeded: bool,
    usage: neha::usage::Usage,
    record_step: Option<u32>,
    reply_usage: neha::usage::Usage,
) -> Result<Finished, ApiError> {
    if let Some(step) = record_step {
        record_recovered_step(
            store,
            state,
            events,
            run.bot,
            run.acting,
            run.id,
            step,
            reply_usage,
        )
        .await?;
    }
    let silent = succeeded && {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        text.trim().is_empty() && allows_silent(&state, run)
    };
    let message = Id::new();
    let mut drafts = Vec::new();
    if !silent {
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(run.bot),
                json!({"message": message, "chat": run.chat, "text": text, "run": run.id}),
            )
            .acting(run.acting),
        );
    }
    drafts.push(
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(run.bot),
            json!({
                "run": run.id,
                "status": if succeeded {
                    crate::state::RunStatus::Succeeded
                } else {
                    crate::state::RunStatus::Failed
                },
                "reply": if silent { None } else { Some(message) },
                "usage": usage,
                "error": if succeeded { serde_json::Value::Null } else {
                    serde_json::json!("the Model returned an empty reply")
                },
            }),
        )
        .acting(run.acting),
    );
    let confirmation = serde_json::json!({
        "run": run.id,
        "message": run.message,
        "status": if succeeded { "succeeded" } else { "failed" },
        "reply": if silent { None } else { Some(message) },
        "text": text,
        "usage": usage,
    });
    let mut request = AppendRequest::new(Id::new(), format!("recover-final:{}", run.id), drafts);
    if run.settles_command {
        request = request.with_confirmation(run.command, confirmation);
    }
    let appended = store.append(request).await.map_err(store_error)?;
    if !appended.existing {
        apply(state, &appended.events)?;
    }
    for event in appended.events {
        let _ = events.send(event);
    }
    Ok(Finished::Completed(Vec::new()))
}

/// Continues a run whose waited-for action the acting User allowed.
///
/// The reply, the call identifiers, and the completed actions come from the
/// record, so the Model continues where it stopped and no recorded action runs
/// again. A structure the record cannot resume fails the run instead of
/// guessing: only the action the User allowed has no result yet.
#[allow(clippy::too_many_arguments)]
pub async fn resume_run(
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
    run: &crate::state::RunView,
    runs: &RunQueue,
) -> Result<Finished, ApiError> {
    let (resumable, recovering) = {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        (state.is_resumable(run), state.is_recovering(run))
    };
    if resumable {
        // The run's Model is resolved once, before its tools are chosen: the
        // offer and the adapter must name the same Model.
        let pending = match resume_pending(state, secrets, run).await {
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
    let pending = resume_pending(state, secrets, run).await;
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
    let recovery = match prepare_recovery(state, run, &recovered_offered.mcp, &pictures) {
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
    match recovery {
        RecoveryPlan::Final {
            text,
            succeeded,
            usage,
            record_step,
            reply_usage,
        } => {
            finish_recovered_final(
                store,
                state,
                events,
                run,
                text,
                succeeded,
                usage,
                record_step,
                reply_usage,
            )
            .await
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
                continuation,
                resume,
                base_usage,
                Some((next_step, unknown)),
                std::sync::Arc::new(AtomicBool::new(false)),
                // The plan named every call with this catalog; the resumed
                // loop uses the same one instead of discovering again.
                recovered_offered,
                runs,
            )
            .await
        }
    }
}

/// Appends one completed step's assistant Message and tool results to a replay.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_replay(
    state: &State,
    run: Id,
    history: &mut Vec<neha_loop::Message>,
    step: u32,
    reply: &neha::record::RunReply,
    actions: &[&crate::state::ActionView],
    skipped: &[neha::record::SkippedCall],
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<(), String> {
    history.push(neha_loop::Message::assistant_with_calls(
        reply.content.clone(),
        reply
            .calls
            .iter()
            .map(|call| neha_loop::ToolCall {
                id: call.call.clone(),
                name: recorded_model_name(mcp, call),
                arguments: call.arguments.to_string(),
            })
            .collect(),
    ));
    append_results(
        state,
        run,
        history,
        step,
        &reply.calls,
        actions,
        skipped,
        mcp,
        pictures,
    )
}

/// Appends the results of a step's calls the resumed step replays.
///
/// The calls are the prefix the resumed step does not run again: a Computer
/// action's result is the one the record gives back, and a memory, plan, or
/// Vault call's answer is the one it recorded.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_results(
    state: &State,
    run: Id,
    history: &mut Vec<neha_loop::Message>,
    step: u32,
    calls: &[neha::record::RecordedCall],
    actions: &[&crate::state::ActionView],
    skipped: &[neha::record::SkippedCall],
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<(), String> {
    let mut actions = actions.iter();
    let mut skipped: Vec<&neha::record::SkippedCall> = skipped.iter().collect();
    for (index, call) in calls.iter().enumerate() {
        let position = u32::try_from(index).unwrap_or(u32::MAX);
        // A call the resumed step recorded as skipped never ran: the Model
        // read the skip text, and the step's action list does not name it.
        // The skip answers the call at its position, so duplicate call
        // identifiers cannot pair one skip with another call.
        if let Some(at) = skipped
            .iter()
            .position(|skip| skip.answers(position, &call.call))
        {
            let skip = skipped.remove(at);
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                skip.text.clone(),
            ));
            continue;
        }
        if is_memory_call(call) {
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                replayed_memory_answer(state, run, step, call),
            ));
            continue;
        }
        if is_plan_call(call) {
            // A plan call from before the tool existed ran as an unknown
            // Computer action: the record keeps its refusal and the failed
            // action the loop started. Consume that action so the results the
            // step recorded still line up; the answer stays the failure.
            let historical = call.refused.is_some()
                && actions.as_slice().first().is_some_and(|action| {
                    call_matches_action(action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
            if historical {
                let action = actions.next().expect("the matching action is next");
                history.push(neha_loop::Message::tool_result(
                    call_id(&call.call, step, index),
                    action_result_text(action),
                ));
                continue;
            }
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                replayed_plan_answer(state, run, step, call)?,
            ));
            continue;
        }
        // A Vault call that finished has its recorded answer; a call without
        // one is the call the resumed step continues at.
        if is_vault_call(call) {
            // A refusal recorded before the Vault tool existed ran as an
            // unknown Computer action: the record keeps the refusal and the
            // failed Action the loop started. Consume that action so the
            // results the step recorded still line up; the answer is its
            // failure.
            let historical = call.refused.is_some()
                && actions.as_slice().first().is_some_and(|action| {
                    call_matches_action(action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
            if historical {
                let action = actions.next().expect("the matching action is next");
                history.push(neha_loop::Message::tool_result(
                    call_id(&call.call, step, index),
                    action_result_text(action),
                ));
                continue;
            }
            history.push(neha_loop::Message::tool_result(
                call_id(&call.call, step, index),
                replayed_vault_answer(state, run, step, call),
            ));
            continue;
        }
        let Some(action) = actions.next() else {
            return Err(format!("step {step} lost the result of a call"));
        };
        if !call_matches_action(action, call, mcp) {
            return Err(format!("step {step}'s calls do not match its results"));
        }
        // A picture the action made travels with its result, as it did when
        // the Model first read the live result. The map holds only pictures
        // verified against the digest the record names, and it is empty when
        // the run's Model cannot read images, so the text travels alone then.
        let picture = action
            .image
            .as_deref()
            .and_then(|digest| pictures.get(digest))
            .cloned();
        history.push(neha_loop::Message::tool_result_with_picture(
            call_id(&call.call, step, index),
            action_result_text(action),
            picture,
        ));
    }
    if actions.next().is_some() {
        return Err(format!("step {step} has more results than calls"));
    }
    if let Some(skip) = skipped.first() {
        return Err(format!(
            "step {step} skipped a call it did not request: {}",
            skip.call
        ));
    }
    Ok(())
}

/// The text the Model reads for one finished action.
///
/// The same rule the loop uses when it records a result: a successful action
/// yields its output, and a failed one yields its reason with any extra output
/// after it.
fn action_result_text(action: &crate::state::ActionView) -> String {
    match action.status {
        RecordedActionStatus::Succeeded => action.output.clone(),
        RecordedActionStatus::Failed
        | RecordedActionStatus::TimedOut
        | RecordedActionStatus::Unknown => {
            let reason = action
                .error
                .clone()
                .unwrap_or_else(|| "the action failed".to_owned());
            if action.output.trim() == reason.trim() {
                reason
            } else {
                format!("{reason}\n{}", action.output)
            }
        }
    }
}

/// Records a waiting run as failed because the user denied its action.
pub async fn fail_denied_run(
    store: &Store,
    state: &Mutex<State>,
    events: &tokio::sync::broadcast::Sender<Event>,
    run: &crate::state::RunView,
    runs: &RunQueue,
) -> Result<Vec<Event>, ApiError> {
    fail_run(
        store,
        state,
        events,
        run,
        "You denied the action, so I stopped.",
        "You denied the action, so I stopped.",
        runs,
    )
    .await
}

/// Records a waiting run as failed because it could not be resumed.
async fn fail_resume(
    store: &Store,
    state: &Mutex<State>,
    events: &tokio::sync::broadcast::Sender<Event>,
    run: &crate::state::RunView,
    runs: &RunQueue,
) -> Result<Vec<Event>, ApiError> {
    fail_run(
        store,
        state,
        events,
        run,
        "I could not continue after the approval.",
        "the approval could not be resumed",
        runs,
    )
    .await
}

/// Writes a Bot Message and a failed [`EventKind::RunFinished`] for one run.
async fn fail_run(
    store: &Store,
    state: &Mutex<State>,
    events: &tokio::sync::broadcast::Sender<Event>,
    run: &crate::state::RunView,
    text: &str,
    error: &str,
    runs: &RunQueue,
) -> Result<Vec<Event>, ApiError> {
    let _gate = runs.gate(run.bot).await;
    // A stop recorded the end while this failure was on its way: the run has
    // nothing left to write and the record already says how it ended.
    if !run_is_active(state, run.id)? {
        return Ok(Vec::new());
    }
    let reply = Id::new();
    let usage = known_usage(state, run.id);
    let result = json!({
        "run": run.id,
        "message": run.message,
        "status": RunStatus::Failed,
        "reply": reply,
        "text": text,
        "usage": usage,
        "error": error,
    });
    let drafts = vec![
        EventDraft::new(
            EventKind::MessageAdded,
            Author::Bot(run.bot),
            json!({"message": reply, "chat": run.chat, "text": text, "run": run.id}),
        )
        .acting(run.acting),
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(run.bot),
            json!({
                "run": run.id,
                "status": RunStatus::Failed,
                "reply": reply,
                "usage": usage,
                "error": error,
            }),
        )
        .acting(run.acting),
    ];
    let appended = append(
        store,
        state,
        Id::new(),
        format!("run.fail:{}", run.id),
        drafts,
        None,
        run.settles_command.then_some((run.command, result)),
    )
    .await?;
    for event in &appended.events {
        let _ = events.send(event.clone());
    }

    Ok(appended.events)
}

/// Writes the wait one standing-aside run records.
///
/// The event is the record's bookmark for the resume: it names the run and
/// why it waited, and a takeover request carries the sentence a User reads.
/// No action is recorded for the one the run stood before.
pub(super) async fn record_standing_aside(
    store: &Store,
    state: &Mutex<State>,
    events: &tokio::sync::broadcast::Sender<Event>,
    pending: &PendingRun,
    reason: &Yield,
    skipped: &[neha::record::SkippedCall],
) -> Result<(), ApiError> {
    let (wait_reason, text) = match reason {
        Yield::Control => (neha::record::RunWaitReason::Control, Value::Null),
        Yield::Takeover { reason } => {
            (neha::record::RunWaitReason::Takeover, json!(reason.clone()))
        }
    };
    // A test pauses here: the move of a Bot whose screen a User holds must
    // not strand the wait it records after that move read the screen.
    #[cfg(any(test, feature = "test-support"))]
    pause_wait_before_record(pending.bot.id).await;
    let mut data = json!({
        "run": pending.run,
        "reason": wait_reason,
        "text": text,
    });
    // The wait parks the reply the run stood aside in: the resume rechecks the
    // screen against the observation the Model decided from.
    data["decision"] = json!(
        state
            .lock()
            .ok()
            .and_then(|state| state.run_decision(pending.run))
    );
    // The calls the step skipped before it stood aside resume at their
    // positions, so they are recorded with the wait.
    if !skipped.is_empty() {
        data["skipped"] = json!(skipped);
    }
    let draft = EventDraft::new(EventKind::RunWaiting, Author::Bot(pending.bot.id), data)
        .acting(pending.acting);
    let appended = store
        .append(AppendRequest::new(
            Id::new(),
            format!("run.wait:{}", pending.run),
            vec![draft],
        ))
        .await
        .map_err(store_error)?;
    if !appended.existing {
        apply(state, &appended.events)?;
    }
    for event in &appended.events {
        let _ = events.send(event.clone());
    }

    Ok(())
}

/// Writes the final events of a run that answered or failed.
pub(super) async fn finish_completion(
    store: &Store,
    state: &Mutex<State>,
    pending: PendingRun,
    outcome: RunOutcome,
    runs: &RunQueue,
) -> Result<Finished, ApiError> {
    let (text, usage, succeeded) = match outcome {
        RunOutcome::Reply {
            text,
            usage,
            succeeded,
        } => (text, usage, succeeded),
        RunOutcome::Waiting { .. } => return Ok(Finished::Waiting),
        RunOutcome::StandingAside { .. } => return Ok(Finished::Waiting),
        RunOutcome::Cancelled => return Ok(Finished::Cancelled),
    };
    // The end is recorded under the Bot's gate: a stop that recorded its end
    // first leaves this run nothing to write.
    let _gate = runs.gate(pending.bot.id).await;
    if !run_is_active(state, pending.run)? {
        return Ok(Finished::Cancelled);
    }
    let silent = succeeded && text.trim().is_empty() && {
        let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
        pending.allow_silent || state.run_may_finish_silently(pending.run)
    };
    let (drafts, result) = completion_drafts(&pending, text, usage, succeeded, silent);
    let completion = append(
        store,
        state,
        Id::new(),
        format!("run.finish:{}", pending.run),
        drafts,
        None,
        pending.settles_command.then_some((pending.command, result)),
    )
    .await?;

    Ok(Finished::Completed(completion.events))
}

/// Whether a run still holds its Bot, so its events may still be written.
///
/// A run whose end is recorded is finished or stopped: a late reply, failure,
/// or end must not be written after that event.
fn run_is_active(state: &Mutex<State>, run: Id) -> Result<bool, ApiError> {
    let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;

    Ok(state.runs.get(&run).is_some_and(|run| {
        matches!(
            run.status,
            RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
        )
    }))
}

pub(crate) fn known_usage(state: &Mutex<State>, run: Id) -> neha::usage::Usage {
    let Ok(state) = state.lock() else {
        return neha::usage::Usage::default();
    };
    let Some(run) = state.runs.get(&run) else {
        return neha::usage::Usage::default();
    };

    let completed: std::collections::HashSet<u32> = run
        .steps
        .iter()
        .filter(|step| step.usage.is_some())
        .map(|step| step.index)
        .collect();
    let mut total = run
        .steps
        .iter()
        .filter_map(|step| step.usage)
        .fold(neha::usage::Usage::default(), |total, usage| total + usage);
    // A reply whose step never completed (the run waited, or failed before
    // recording the step) still spent the Model's usage.
    for reply in state.run_replies(run.id) {
        if completed.contains(&reply.step) {
            continue;
        }
        if let Some(usage) = reply.usage {
            total += usage;
        }
    }

    total
}

fn completion_drafts(
    pending: &PendingRun,
    text: String,
    usage: neha::usage::Usage,
    succeeded: bool,
    silent: bool,
) -> (Vec<EventDraft>, Value) {
    let reply_id = Id::new();
    let status = if succeeded {
        RunStatus::Succeeded
    } else {
        RunStatus::Failed
    };
    let mut drafts = Vec::new();
    if !silent {
        drafts.push(
            EventDraft::new(
                EventKind::MessageAdded,
                Author::Bot(pending.bot.id),
                json!({"message": reply_id, "chat": pending.chat.id(), "text": text, "run": pending.run}),
            )
            .acting(pending.acting),
        );
    }
    drafts.push(
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(pending.bot.id),
            json!({
                "run": pending.run,
                "status": status,
                "reply": if silent { None } else { Some(reply_id) },
                "usage": usage,
                "error": if succeeded { None } else { Some(text.clone()) },
            }),
        )
        .acting(pending.acting),
    );
    let result = json!({
        "run": pending.run,
        "message": pending.message,
        "status": status,
        "reply": if silent { None } else { Some(reply_id) },
        "silent": silent,
        "text": text,
        "usage": usage,
    });

    (drafts, result)
}

/// The current value projection for an entry this delivery may use.
///
/// `None` means the entry is gone or this Bot may no longer use it.
fn current_vault_value(
    state: &Mutex<State>,
    owner: Id,
    bot: Id,
    entry: Id,
) -> Result<Option<VaultValueRef>, ()> {
    let state = state.lock().map_err(|_| ())?;
    Ok(state
        .usable_vault_entries(owner, bot)
        .into_iter()
        .find(|view| view.entry == entry)
        .map(|view| VaultValueRef {
            entry: view.entry,
            owner: view.owner,
            sealed: view.sealed,
            strict: None,
        }))
}

/// Opens the value the record names for one entry, retrying a changed projection.
///
/// The initial rows come from the selection's batch query. Every open result is
/// classified against a projection read after it: a removed entry or revoked Bot
/// is unavailable, a stable missing or corrupt row is unreadable, and a healthy
/// replacement re-reads only this entry before the bounded retry expires.
pub(super) async fn read_selected_vault_value(
    store: &Store,
    state: &Mutex<State>,
    secrets: &Secrets,
    owner: Id,
    bot: Id,
    selected: VaultValueRef,
    values: &mut HashMap<Id, StoredVaultValue>,
) -> Result<VaultRead, String> {
    read_selected_vault_value_bounded(
        store,
        state,
        secrets,
        owner,
        bot,
        selected,
        values,
        VAULT_DELIVERY_ATTEMPTS,
    )
    .await
}

/// The bounded form of [`read_selected_vault_value`], with the retry count the
/// caller allows. Tests use one attempt to pin what a final replacement leaves
/// behind.
#[allow(clippy::too_many_arguments)]
pub(super) async fn read_selected_vault_value_bounded(
    store: &Store,
    state: &Mutex<State>,
    secrets: &Secrets,
    owner: Id,
    bot: Id,
    mut selected: VaultValueRef,
    values: &mut HashMap<Id, StoredVaultValue>,
    attempts: usize,
) -> Result<VaultRead, String> {
    // The last generation an attempt actually tried, not the one the
    // projection names after a final replacement: the old value is what the
    // Computer may already hold, and the caller must be able to keep failing
    // closed on it.
    let mut attempted = selected.sealed;
    for _ in 0..attempts {
        attempted = selected.sealed;
        let opened = open_stored_vault_value(
            secrets,
            selected.entry,
            selected.owner,
            selected.sealed,
            values,
        );
        let Some(current) = current_vault_value(state, owner, bot, selected.entry)
            .map_err(|_| "the Space state is locked".to_owned())?
        else {
            return Ok(VaultRead::Unavailable);
        };
        if current.owner != selected.owner || current.sealed != selected.sealed {
            selected = current;
            refresh_vault_value(store, selected.entry, values)
                .await
                .map_err(|error| format!("cannot read the Vault entry: {error}"))?;
            continue;
        }

        return Ok(match opened {
            Ok(value) => VaultRead::Value(value),
            Err(_) => VaultRead::Unreadable(attempted),
        });
    }

    Ok(VaultRead::Unreadable(attempted))
}

/// Reads the Vault entries one Bot may use for one User into its actions' env.
///
/// Only entries of kind `secret` have an exit in this build: each arrives under
/// the variable its name derives. The selected rows are queried in one batch.
/// A value the Space cannot read is left out of this delivery: the other entries
/// still arrive, and the action runs. The unreadable entries are named so a
/// strict caller can refuse value-free; no value or failure text is returned. An
/// entry the User removed or a Bot may no longer use is unavailable, not
/// unreadable.
pub(super) async fn secret_environment(
    store: &Store,
    state: &Mutex<State>,
    secrets: &Secrets,
    owner: Id,
    bot: Id,
) -> Result<(Vec<SecretEnv>, Vec<UnreadableSecret>), String> {
    let entries = vault_secret_entries(state, owner, bot)?;
    let ids: Vec<Id> = entries.iter().map(|(selected, _)| selected.entry).collect();
    let mut values = store
        .vault_values_for(&ids)
        .await
        .map_err(|error| format!("cannot read the Vault entries: {error}"))?;
    let mut environment = Vec::with_capacity(entries.len());
    let mut unreadable = Vec::new();
    for (selected, name) in entries {
        // A name the Vault accepted derives a variable: the name's alphabet
        // and the reserved-name rule were checked before the entry was saved.
        let variable = secret_variable(&name)
            .map_err(|error| format!("the Vault entry \"{name}\" cannot be delivered: {error}"))?;
        match read_selected_vault_value(store, state, secrets, owner, bot, selected, &mut values)
            .await?
        {
            VaultRead::Value(value) => environment.push(SecretEnv {
                entry: selected.entry,
                variable,
                value,
            }),
            VaultRead::Unreadable(sealed) => {
                tracing::warn!(
                    target: "neha::vault",
                    event = "vault.fail",
                    entry = %selected.entry,
                    name = %name,
                    "cannot read a Vault entry; leaving it out of the delivery"
                );
                unreadable.push(UnreadableSecret {
                    entry: selected.entry,
                    name,
                    sealed,
                });
            }
            VaultRead::Unavailable => {}
        }
    }

    Ok((environment, unreadable))
}

/// The Vault entries one Bot may use for one User, with their current projection.
///
/// Only entries of kind `secret` have an exit in this build. The list is read
/// from the record now, so an entry the User removed while the run works is
/// already gone.
fn vault_secret_entries(
    state: &Mutex<State>,
    owner: Id,
    bot: Id,
) -> Result<Vec<(VaultValueRef, String)>, String> {
    let state = state
        .lock()
        .map_err(|_| "the Space state is locked".to_owned())?;

    Ok(state
        .usable_vault_entries(owner, bot)
        .into_iter()
        .filter(|entry| entry.kind == VaultKind::Secret)
        .map(|entry| {
            (
                VaultValueRef {
                    entry: entry.entry,
                    owner: entry.owner,
                    sealed: entry.sealed,
                    strict: None,
                },
                entry.name.clone(),
            )
        })
        .collect())
}

/// Returns the environment a run's shell uses to reach its Space.
///
/// The token is issued per run and lives only in this process; the environment
/// reaches only the shell action, never a Model request or the record.
pub(super) fn bot_environment(
    state: &Mutex<State>,
    pending: &PendingRun,
    workers: bool,
    links: &ComputerLinks,
) -> Result<Vec<(String, String)>, ApiError> {
    let mut state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
    let Some(url) = state.url.clone() else {
        return Ok(Vec::new());
    };
    let token = state.issue_bot_token(crate::state::BotToken {
        bot: pending.bot.id,
        chat: pending.chat.id(),
        run: pending.run,
        acting: pending.acting,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60 * 60),
    });
    // A worker-backed Hosted Computer reaches the Space on the deployment's
    // private network, where the public origin is not what the listener
    // names. The deployment gives both an internal origin and the public Host
    // the guard expects. A Local Computer on the same Space keeps the origin
    // its daemon can reach.
    let kind = state
        .computers
        .get(&pending.computer)
        .map(|computer| computer.kind.clone());
    let worker_hosted = workers && kind.as_deref() == Some("hosted");
    let url = if worker_hosted {
        std::env::var("NEHA_BOT_SPACE_URL").unwrap_or(url)
    } else if kind.as_deref() == Some("local") {
        // A Local Computer may be on another machine: its daemon reports the
        // origin it reaches, and a shell command must use that origin rather
        // than the Space's own listening address. A process-local Hosted
        // Computer runs inside the Space and never reports an origin.
        links.origin(pending.computer).unwrap_or(url)
    } else {
        url
    };
    let mut environment = vec![
        ("NEHA_BOT_TOKEN".to_owned(), token),
        ("NEHA_SPACE_URL".to_owned(), url),
        ("NEHA_CHAT".to_owned(), pending.chat.id().to_string()),
    ];
    if worker_hosted
        && let Ok(host) = std::env::var("NEHA_BOT_HOST")
        && !host.trim().is_empty()
    {
        environment.push(("NEHA_BOT_HOST".to_owned(), host));
    }

    Ok(environment)
}

/// The access one started run's actions carry, fixed when the run started.
///
/// A record written before the access event existed has none pinned. It
/// continues with the conservative granted access: no full access, no grants,
/// and no writable directory, so an old record cannot widen what its run
/// reaches.
pub(super) fn pinned_access(run: &crate::state::RunView) -> crate::state::AccessView {
    run.access
        .clone()
        .unwrap_or_else(|| crate::state::AccessView {
            full_access: false,
            grants: Vec::new(),
            cwd_writable: false,
        })
}

/// Returns the access a restored run continues with, or why it cannot.
///
/// A run that has not started takes the Bot's current access, because its
/// start records that snapshot. A started run keeps the access it pinned. A
/// record written before the directory marker existed cannot tell whether its
/// directory was a write root the User named for that run, and the daemon has
/// no way to treat a working directory as read-only: such a run fails with a
/// message that asks the User to send it again instead of restoring a write
/// root the old record never authorized.
pub(super) fn resumed_access(
    run: &crate::state::RunView,
    bot: &BotView,
) -> Result<crate::state::AccessView, ApiError> {
    let access = if run.started.is_none() {
        crate::state::AccessView {
            full_access: bot.full_access,
            grants: bot.grants.clone(),
            cwd_writable: run.cwd_writable,
        }
    } else {
        pinned_access(run)
    };
    if run.cwd.is_some() && !access.cwd_writable {
        return Err(ApiError::conflict(
            "this run was recorded before Neha marked its directory writable; send the message again",
        ));
    }

    Ok(access)
}

/// The write access one run's actions carry to its Computer.
///
/// The access is the one the run pinned when it started, so a change to the
/// Bot's access afterwards applies to the next run. The run's working
/// directory is a write root for that run alone: the owner named it for this
/// work, so the Bot writes there without a grant and without an approval
/// card, and it grants nothing to a later run. Full access adds no directory:
/// the Computer ignores the roots a full-access frame carries.
pub(super) fn run_access(
    access: &crate::state::AccessView,
    cwd: Option<&str>,
) -> neha_computer::channel::AccessFrame {
    let mut write_roots = access.grants.clone();
    if !access.full_access
        && access.cwd_writable
        && let Some(cwd) = cwd
    {
        write_roots.push(cwd.to_owned());
    }

    neha_computer::channel::AccessFrame {
        full_access: access.full_access,
        write_roots,
    }
}

/// Records the step a recovered final reply belongs to, when the Space
/// stopped between the reply and its step.
#[allow(clippy::too_many_arguments)]
pub(super) async fn record_recovered_step(
    store: &Store,
    state: &Mutex<State>,
    events: &tokio::sync::broadcast::Sender<Event>,
    bot: Id,
    acting: Id,
    run: Id,
    step: u32,
    usage: neha::usage::Usage,
) -> Result<(), ApiError> {
    let already = state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?
        .runs
        .get(&run)
        .is_some_and(|view| view.steps.iter().any(|step_view| step_view.index == step));
    if already {
        return Ok(());
    }
    let drafts = vec![
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": step,
                "usage": usage,
                "tool_calls": 0,
            }),
        )
        .acting(acting),
    ];
    let appended = store
        .append(AppendRequest::new(
            Id::new(),
            format!("recover-step:{run}:{step}"),
            drafts,
        ))
        .await
        .map_err(store_error)?;
    if !appended.existing {
        apply(state, &appended.events)?;
    }
    for event in appended.events {
        let _ = events.send(event);
    }
    Ok(())
}

/// Whether one never-returned action can be checked from a file.
///
/// Only a Computer write has an effect the Space can check from outside; a
/// server's tool or a skill's script has no file the Space may trust.
pub(super) fn a_write_can_be_verified(action: &crate::state::ActionView) -> bool {
    action.tool == neha_loop::tools::WRITE_FILE && action.server.is_none() && action.skill.is_none()
}

/// Verifies one action that started before the Space stopped.
///
/// Only a write has an effect the Space can check from outside: the file must
/// hold exactly the content the action was asked to write. A missing or
/// different file is unknown, not a failure, because the action may have
/// written and something else changed it later. The Computer's own read error
/// is remote, untrusted text: it may echo a Vault value the Computer already
/// holds, so a failed read reports a fixed value-free answer instead of it.
pub(super) async fn verify_recovered_action<R: neha_computer::ComputerRuntime>(
    runtime: &R,
    action: &crate::state::ActionView,
) -> Result<(String, Option<String>), String> {
    let arguments = action.arguments.to_string();
    let parsed = neha_loop::tools::action(&action.tool, &arguments)
        .map_err(|error| format!("its recorded arguments cannot be read: {error}"))?;
    let Action::WriteFile { path, content } = parsed else {
        return Err(format!("a {} action has no verifiable effect", action.tool));
    };
    match runtime.read_bytes(&path).await {
        Ok(bytes) if bytes == content.as_bytes() => Ok((
            format!("the file {path} holds the content the action was asked to write"),
            None,
        )),
        Ok(_) => Err(format!(
            "the file {path} does not hold the content the action was asked to write"
        )),
        // The Computer's answer text is not the record's to trust: it is never
        // echoed to the Model or recorded.
        Err(_) => Err("the file cannot be read".to_owned()),
    }
}

/// The reply one interrupted action that cannot be verified fails its run with.
///
/// The detail is a fixed sentence or a static local message; it never carries
/// the Computer's own error text.
pub(super) fn unrecoverable_action_reply(detail: &str) -> String {
    format!(
        "I stopped while an action was running. Its result is unknown: {detail}. I did not run it again."
    )
}

/// Records the verified result of one action that started before a stop.
#[allow(clippy::too_many_arguments)]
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
    let drafts = vec![
        EventDraft::new(
            EventKind::ActionFinished,
            Author::Bot(pending.bot.id),
            json!({
                "run": pending.run,
                "step": action.step,
                "action": action.id,
                "tool": action.tool,
                "status": status,
                "output": scrubbed.text(&output),
                "truncated": false,
                "omitted_bytes": 0,
                "error": error.map(|error| scrubbed.text(&error)),
            }),
        )
        .acting(pending.acting),
    ];
    let appended = store
        .append(AppendRequest::new(
            Id::new(),
            format!("recover-action:{}", action.id),
            drafts,
        ))
        .await
        .map_err(store_error)?;
    if !appended.existing {
        apply(state, &appended.events)?;
    }
    for event in appended.events {
        let _ = events.send(event);
    }
    Ok(())
}

/// Loads the provider-native state a resumed step needs.
pub(super) async fn load_resume_continuation(
    store: &Store,
    run: Id,
    resume: &mut Option<Resume>,
) -> Result<(), ApiError> {
    let Some(waiting) = resume.as_mut() else {
        return Ok(());
    };
    waiting.continuation = store
        .continuation(run, waiting.step)
        .await
        .map_err(store_error)?;

    Ok(())
}

/// The pictures a record's actions name, loaded and verified for a replay.
///
/// An action's picture is a Blob named by its digest, so a replay loads the
/// bytes the record points at and checks what it found: bytes that no longer
/// hash to the recorded SHA-256, or that are not a JPEG this build reads, are
/// skipped. The action's result still replays as its text, as the live path
/// drops a picture it cannot use rather than lose the action.
pub(super) async fn recorded_pictures(
    blobs: &Blobs,
    run: &crate::state::RunView,
) -> HashMap<String, Picture> {
    let mut pictures = HashMap::new();
    for digest in run
        .actions
        .iter()
        .filter_map(|action| action.image.as_deref())
    {
        if pictures.contains_key(digest) {
            continue;
        }
        if let Ok(bytes) = blobs.get(digest).await
            && let Some(picture) = recorded_picture(digest, bytes)
        {
            pictures.insert(digest.to_owned(), picture);
        }
    }

    pictures
}

/// Returns the picture one record entry names, when the stored bytes are the
/// ones it names and are a JPEG this build reads.
///
/// A record entry is a digest, never the bytes: a Blob store that answered with
/// different bytes, or with bytes that no longer decode, must not reach the
/// Model as a picture. The action's result is still replayed without it.
fn recorded_picture(digest: &str, bytes: Vec<u8>) -> Option<Picture> {
    if crate::blobs::digest(&bytes) != digest {
        return None;
    }

    Picture::from_jpeg(bytes)
}

/// Loads the pictures a replay may forward to a run's Model.
///
/// A Model that cannot read images is sent no pixels: the Blob stays in the
/// record and the action's text is what the Model reads. The run's Model is
/// the same one its adapter names, so the history cannot carry an image the
/// Model would refuse.
pub(super) async fn replay_pictures(
    blobs: &Blobs,
    run: &crate::state::RunView,
    reads_images: bool,
) -> HashMap<String, Picture> {
    if !reads_images {
        return HashMap::new();
    }

    recorded_pictures(blobs, run).await
}

/// Rebuilds the Messages and the [`Resume`] one waiting run continues from.
///
/// Walks the record's replies in step order: every completed step becomes the
/// assistant Message with its calls and one tool result per recorded action,
/// and the waiting step becomes a `Resume` whose calls before `from` already
/// have their results. A step whose actions do not line up with its calls, or
/// an action that started and never finished, cannot be resumed.
pub(super) fn prepare_resume(
    state: &Mutex<State>,
    run: &crate::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<(Vec<neha_loop::Message>, Resume, neha::usage::Usage), ApiError> {
    let state = state.lock().map_err(|_| ApiError::internal("state lock"))?;
    if run
        .actions
        .iter()
        .any(|action| action.status == RecordedActionStatus::Unknown)
    {
        return Err(ApiError::internal(
            "an action started and never returned; it cannot run again",
        ));
    }
    // A run that waits for a credential request continues from that request,
    // not from an approval: the request names the step and the call the saved
    // entry answers.
    if let Some(request) = state.saved_vault_request(run.id) {
        return prepare_vault_resume(&state, run, request, mcp, pictures);
    }
    let approval = state
        .approvals
        .iter()
        .filter(|view| view.run == run.id && view.decided == Some(true))
        .max_by_key(|view| view.seq)
        .ok_or_else(|| ApiError::internal("the run has no allowed approval"))?;
    let replies = state.run_replies(run.id);
    let reply = replies
        .iter()
        .find(|reply| reply.step == approval.step)
        .ok_or_else(|| ApiError::internal("the waiting step has no recorded reply"))?;
    // The position is the record's own ordinal, never a call identifier the
    // Model chose: duplicate identifiers must not let a finished call run
    // again under another call's approval.
    let from = usize::try_from(approval.index)
        .map_err(|_| ApiError::internal("the approval index is out of range"))?;
    if from >= reply.calls.len() {
        return Err(ApiError::internal("the approval index is out of range"));
    }

    let mut messages = history_messages_for_run(
        &state,
        run.chat,
        run.bot,
        run.acting,
        run.started.unwrap_or(run.seq),
        Some(run.message),
    );
    let mut base_usage = neha::usage::Usage::default();
    for recorded in replies.iter().filter(|reply| reply.step < approval.step) {
        let completed = run
            .steps
            .iter()
            .find(|step| step.index == recorded.step)
            .ok_or_else(|| ApiError::internal("a reply has no completed step"))?;
        if completed.tool_calls as usize != recorded.calls.len() {
            return Err(ApiError::internal("a step's calls do not match its result"));
        }
        let actions: Vec<&crate::state::ActionView> = run
            .actions
            .iter()
            .filter(|action| action.step == recorded.step)
            .collect();
        append_replay(
            &state,
            run.id,
            &mut messages,
            recorded.step,
            recorded,
            &actions,
            &completed.skipped,
            mcp,
            pictures,
        )
        .map_err(ApiError::internal)?;
        base_usage += recorded.usage.unwrap_or_default();
    }
    let step_actions: Vec<&crate::state::ActionView> = run
        .actions
        .iter()
        .filter(|action| action.step == approval.step)
        .collect();
    // The calls the card's step skipped before it waited are a prefix of the
    // replayed results, recorded with the card.
    let skipped = state.wait_skips.get(&run.id).cloned().unwrap_or_default();
    // Exactly the Computer actions before the approved one have results, each
    // at its own position and with the same tool and arguments. A memory call
    // before the approved one leaves no action; the resumed step runs it
    // again.
    append_results(
        &state,
        run.id,
        &mut messages,
        approval.step,
        &reply.calls[..from],
        &step_actions,
        &skipped,
        mcp,
        pictures,
    )
    .map_err(ApiError::internal)?;
    let approved = &reply.calls[from];
    if approved.tool != approval.tool
        || approved.server != approval.server
        || approved.arguments != approval.arguments
    {
        return Err(ApiError::internal(
            "the approval does not name its position's call",
        ));
    }
    let resume = Resume {
        step: approval.step,
        content: reply.content.clone(),
        calls: reply
            .calls
            .iter()
            .map(|call| LoopCall {
                call: call.call.clone(),
                tool: recorded_model_name(mcp, call),
                server: call.server,
                tool_name: call.server.map(|_| call.tool.clone()),
                arguments: call.arguments.clone(),
                refused: call.refused.clone(),
            })
            .collect(),
        from,
        approved_action: Some(approval.action),
        usage: reply.usage.unwrap_or_default(),
        recovered: false,
        handoff: approval.handoff,
        skipped,
        observation_recorded: state.observed_after_handoff(run.id),
        continuation: None,
    };

    Ok((messages, resume, base_usage))
}

/// Rebuilds the Messages and the [`Resume`] a credential request continues.
///
/// The request names the step and the call it answers, so the resume starts
/// exactly there: the calls before it replay from the record, the Vault call
/// itself asks the recorder for the saved entry's answer, and the step then
/// continues with the calls after it.
fn prepare_vault_resume(
    state: &State,
    run: &crate::state::RunView,
    request: &VaultRequestView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<(Vec<neha_loop::Message>, Resume, neha::usage::Usage), ApiError> {
    let replies = state.run_replies(run.id);
    let reply = replies
        .iter()
        .find(|reply| reply.step == request.step)
        .ok_or_else(|| ApiError::internal("the credential request's step has no recorded reply"))?;
    // The position is the record's own ordinal, never a call identifier the
    // Model chose: duplicate identifiers must not let a finished call run
    // again under another call's card.
    let from = usize::try_from(request.index)
        .map_err(|_| ApiError::internal("the credential request index is out of range"))?;
    let Some(call) = reply.calls.get(from) else {
        return Err(ApiError::internal(
            "the credential request index is out of range",
        ));
    };
    if call.tool != neha_loop::tools::REQUEST_CREDENTIAL
        || call.call != request.call
        || call.server.is_some()
    {
        return Err(ApiError::internal(
            "the credential request does not name its position's call",
        ));
    }

    let mut messages = history_messages_for_run(
        state,
        run.chat,
        run.bot,
        run.acting,
        run.started.unwrap_or(run.seq),
        Some(run.message),
    );
    let mut base_usage = neha::usage::Usage::default();
    for recorded in replies.iter().filter(|reply| reply.step < request.step) {
        let completed = run
            .steps
            .iter()
            .find(|step| step.index == recorded.step)
            .ok_or_else(|| ApiError::internal("a reply has no completed step"))?;
        if completed.tool_calls as usize != recorded.calls.len() {
            return Err(ApiError::internal("a step's calls do not match its result"));
        }
        let actions: Vec<&crate::state::ActionView> = run
            .actions
            .iter()
            .filter(|action| action.step == recorded.step)
            .collect();
        append_replay(
            state,
            run.id,
            &mut messages,
            recorded.step,
            recorded,
            &actions,
            &[],
            mcp,
            pictures,
        )
        .map_err(ApiError::internal)?;
        base_usage += recorded.usage.unwrap_or_default();
    }
    // The calls before the request replay from the record: a Computer result
    // is the one the record gives back and a record operation's answer is the
    // one it kept. The request's own call runs in the resumed step and the
    // recorder answers it with the saved entry.
    let step_actions: Vec<&crate::state::ActionView> = run
        .actions
        .iter()
        .filter(|action| action.step == request.step)
        .collect();
    append_results(
        state,
        run.id,
        &mut messages,
        request.step,
        &reply.calls[..from],
        &step_actions,
        &[],
        mcp,
        pictures,
    )
    .map_err(ApiError::internal)?;
    let resume = Resume {
        step: request.step,
        content: reply.content.clone(),
        calls: reply
            .calls
            .iter()
            .map(|call| LoopCall {
                call: call.call.clone(),
                tool: recorded_model_name(mcp, call),
                server: call.server,
                tool_name: call.server.map(|_| call.tool.clone()),
                arguments: call.arguments.clone(),
                refused: call.refused.clone(),
            })
            .collect(),
        from,
        approved_action: None,
        usage: reply.usage.unwrap_or_default(),
        recovered: false,
        handoff: false,
        skipped: Vec::new(),
        observation_recorded: false,
        continuation: None,
    };

    Ok((messages, resume, base_usage))
}

/// Plans how one run this Space start found interrupted continues.
///
/// The record is replayed rather than guessed: a completed step becomes the
/// assistant Message with its calls and one tool result per action; the step in
/// flight becomes a `Resume` whose finished calls already have their results.
/// An action that started and never returned is *not* run again: a write can
/// be verified from its file, and anything else is refused as unresumable.
pub(crate) fn prepare_recovery(
    state: &Mutex<State>,
    run: &crate::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    let state = state.lock().map_err(|_| "the state is locked".to_owned())?;
    // A step is recorded only when it completed, one at a time from one.
    for (position, step) in run.steps.iter().enumerate() {
        if step.index != position as u32 + 1 {
            return Err("its step numbers are not in order".to_owned());
        }
    }
    let next_step = run.steps.last().map_or(1, |step| step.index + 1);
    if run
        .actions
        .iter()
        .any(|action| action.step == 0 || action.step > next_step)
    {
        return Err("its actions name a step the record does not hold".to_owned());
    }
    // The calls the step in flight skipped before its wait resume at their
    // positions, recorded with the wait.
    let skipped = state.wait_skips.get(&run.id).cloned().unwrap_or_default();

    let mut history = history_messages_for_run(
        &state,
        run.chat,
        run.bot,
        run.acting,
        run.started.unwrap_or(run.seq),
        Some(run.message),
    );
    let replies = state.run_replies(run.id);
    let mut base_usage = neha::usage::Usage::default();
    for step in run.steps.iter().filter(|step| step.index < next_step) {
        let reply = replies
            .iter()
            .find(|reply| reply.step == step.index)
            .ok_or_else(|| format!("step {} has no recorded reply", step.index))?;
        if reply.calls.len() as u32 != step.tool_calls {
            return Err(format!(
                "step {} does not hold every call it requested",
                step.index
            ));
        }
        let actions: Vec<&crate::state::ActionView> = run
            .actions
            .iter()
            .filter(|action| action.step == step.index)
            .collect();
        append_replay(
            &state,
            run.id,
            &mut history,
            step.index,
            reply,
            &actions,
            &step.skipped,
            mcp,
            pictures,
        )?;
        base_usage += reply.usage.unwrap_or_default();
    }

    // A recorded final step is the answer: the Space stopped before recording
    // the run's end, not before the Model called again.
    if let Some(last) = run.steps.last()
        && last.tool_calls == 0
    {
        let reply = replies
            .iter()
            .find(|reply| reply.step == last.index)
            .ok_or_else(|| format!("step {} has no recorded reply", last.index))?;
        if reply.calls.is_empty() && !run.actions.iter().any(|action| action.step == last.index) {
            let content = reply.content.clone().unwrap_or_default();
            let silent = content.trim().is_empty() && allows_silent(&state, run);
            return Ok(if content.trim().is_empty() && !silent {
                RecoveryPlan::Final {
                    text: "The Model returned an empty reply.".to_owned(),
                    succeeded: false,
                    usage: base_usage,
                    record_step: None,
                    reply_usage: neha::usage::Usage::default(),
                }
            } else {
                RecoveryPlan::Final {
                    text: content,
                    succeeded: true,
                    usage: base_usage,
                    record_step: None,
                    reply_usage: neha::usage::Usage::default(),
                }
            });
        }
    }
    let Some(reply) = replies.iter().find(|reply| reply.step == next_step) else {
        if run.actions.iter().any(|action| action.step == next_step) {
            return Err(format!(
                "step {} has actions but no recorded reply",
                next_step
            ));
        }
        return Ok(RecoveryPlan::Continue(Box::new(ContinuePlan {
            next_step,
            history,
            resume: None,
            base_usage,
            unknown: None,
        })));
    };

    if reply.calls.is_empty() {
        // The Model's final answer was recorded; the Space stopped before the
        // run's own end.
        let actions: Vec<&crate::state::ActionView> = run
            .actions
            .iter()
            .filter(|action| action.step == next_step)
            .collect();
        if !actions.is_empty() {
            return Err(format!(
                "step {} has a final answer but also actions",
                next_step
            ));
        }
        let usage = base_usage + reply.usage.unwrap_or_default();
        let content = reply.content.clone().unwrap_or_default();
        let silent = content.trim().is_empty() && allows_silent(&state, run);
        return Ok(if content.trim().is_empty() && !silent {
            RecoveryPlan::Final {
                text: "The Model returned an empty reply.".to_owned(),
                succeeded: false,
                usage,
                record_step: Some(next_step),
                reply_usage: reply.usage.unwrap_or_default(),
            }
        } else {
            RecoveryPlan::Final {
                text: content,
                succeeded: true,
                usage,
                record_step: Some(next_step),
                reply_usage: reply.usage.unwrap_or_default(),
            }
        });
    }

    let actions: Vec<&crate::state::ActionView> = run
        .actions
        .iter()
        .filter(|action| action.step == next_step)
        .collect();
    // The step continues at the first call without evidence that it finished.
    // A Computer call has its action's result; a record call has its recorded
    // answer or plan. Calls before that point replay from the record, and the
    // call at it runs for real, so a write that never happened happens once
    // and a write that happened is not repeated.
    let mut action_iter = actions.iter();
    let mut from = 0;
    for (index, call) in reply.calls.iter().enumerate() {
        let position = u32::try_from(index).unwrap_or(u32::MAX);
        // A call the step recorded as skipped never ran and has no action: it
        // is a replayed result. The position is the reply's own ordinal, so
        // two Model-supplied calls that share an identifier stay
        // distinguishable.
        if skipped
            .iter()
            .any(|skip| skip.answers(position, &call.call))
        {
            from = index + 1;
            continue;
        }
        if is_memory_call(call) {
            if state.memory_answer(run.id, next_step, &call.call).is_none() {
                from = index;
                break;
            }
            from = index + 1;
            continue;
        }
        // A refused plan call never wrote a plan, and its refusal is the
        // result the reply keeps; a successful one has the list it wrote.
        if is_plan_call(call) {
            if call.refused.is_some() {
                // A refusal recorded before the tool existed kept the failed
                // Action it ran as. Consume that action when the record holds
                // it, so the step's calls still line up with its results.
                let historical = action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
                if historical {
                    action_iter.next();
                }
                from = index + 1;
                continue;
            }
            if state.plan_write(run.id, next_step, &call.call).is_some() {
                from = index + 1;
                continue;
            }
            from = index;
            break;
        }
        // A Vault call has its recorded answer when it finished; a request the
        // User has not saved yet leaves the step at it. A save resumes the run
        // through the request's own path, so only an answered call is evidence
        // here.
        if is_vault_call(call) {
            if call.refused.is_some() {
                // A refusal recorded before the Vault tool existed kept the
                // failed Action it ran as. Consume that action when the record
                // holds it, so the step's calls still line up with its results.
                let historical = action_iter.as_slice().first().is_some_and(|action| {
                    call_matches_action(action, call, mcp)
                        && action.finished
                        && action.status == RecordedActionStatus::Failed
                });
                if historical {
                    action_iter.next();
                }
                from = index + 1;
                continue;
            }
            if state.vault_answer(run.id, next_step, &call.call).is_some() {
                from = index + 1;
                continue;
            }
            from = index;
            break;
        }
        let Some(action) = action_iter.next() else {
            from = index;
            break;
        };
        if !call_matches_action(action, call, mcp) {
            return Err(format!(
                "step {next_step}'s actions do not line up with its calls"
            ));
        }
        if call.refused.is_some()
            && !(action.finished && action.status == RecordedActionStatus::Failed)
        {
            // A refused call never runs, but the loop records its refusal as a
            // failed result so the Model can read it; a replay keeps that
            // result. A bare started refused action is not a safe replay.
            return Err(format!(
                "step {next_step}'s refused call has no recorded failure"
            ));
        }
        from = index + 1;
    }
    if action_iter.next().is_some() {
        return Err(format!(
            "step {next_step} has actions after a call without a recorded result"
        ));
    }
    if let Some(position) = actions
        .iter()
        .position(|action| action.status == RecordedActionStatus::Unknown)
    {
        // Actions run in order, so nothing after an unfinished action may have
        // started. Only a write can be checked from its effect.
        if position + 1 != actions.len() {
            return Err(format!(
                "step {next_step} has actions after one that never returned"
            ));
        }
        if actions[position].finished {
            // The Computer answered and its result was unknown (for example a
            // lost channel). That is a terminal answer, not something to
            // verify from the machine now.
            return Err(format!(
                "step {next_step}'s {} action returned an unknown result",
                actions[position].tool
            ));
        }
        // Only a Computer write is checked from a file. A server's tool is
        // recorded under the name `write_file` too when the server gives such
        // a tool; it must never be verified against the Computer's disk.
        if !a_write_can_be_verified(actions[position]) {
            return Err(format!(
                "step {next_step}'s {} action never returned and cannot be verified",
                actions[position].tool
            ));
        }
        return Ok(RecoveryPlan::Continue(Box::new(ContinuePlan {
            next_step,
            history,
            resume: None,
            base_usage,
            unknown: Some(actions[position].clone()),
        })));
    }
    // The loop inserts the assistant Message itself when it rebuilds a
    // resumed step; the history ends with the results the calls before `from`
    // gave back: a Computer result or a recorded memory answer.
    append_results(
        &state,
        run.id,
        &mut history,
        next_step,
        &reply.calls[..from],
        &actions,
        &skipped,
        mcp,
        pictures,
    )?;
    let calls: Vec<LoopCall> = reply
        .calls
        .iter()
        .map(|call| LoopCall {
            call: call.call.clone(),
            tool: recorded_model_name(mcp, call),
            server: call.server,
            tool_name: call.server.map(|_| call.tool.clone()),
            arguments: call.arguments.clone(),
            refused: call.refused.clone(),
        })
        .collect();
    // A run that resumes after a User held its screen does not run the calls
    // the reply made before the handoff: the screen changed under them. A
    // reply recorded after the handoff is the Model's post-handoff decision,
    // and the observation guard decides what it may run.
    let handoff = state.is_pre_handoff_reply(run.id, next_step);
    let resume = Resume {
        step: next_step,
        content: reply.content.clone(),
        calls,
        from,
        approved_action: None,
        usage: reply.usage.unwrap_or_default(),
        recovered: from == reply.calls.len(),
        handoff,
        skipped,
        observation_recorded: state.observed_after_handoff(run.id),
        continuation: None,
    };
    Ok(RecoveryPlan::Continue(Box::new(ContinuePlan {
        next_step,
        history,
        resume: Some(resume),
        base_usage,
        unknown: None,
    })))
}

/// One Vault entry a run's actions receive through their environment.
///
/// The value is unsealed only here: it enters the action's env and is scrubbed
/// from everything the run records. It never enters the record itself.
pub(super) struct SecretEnv {
    /// The entry's identifier, for the audit.
    pub(super) entry: Id,
    /// The variable the value arrives under.
    pub(super) variable: String,
    /// The unsealed value.
    pub(super) value: String,
}

/// One Vault entry a delivery could not read.
///
/// It names the entry, never its bytes and never the failure text: a strict
/// caller fails value-free, and a degraded caller leaves the entry out.
pub(super) struct UnreadableSecret {
    /// The entry's identifier.
    pub(super) entry: Id,
    /// The entry's name, for a value-free refusal.
    pub(super) name: String,
    /// The generation the action's selection named for the entry.
    pub(super) sealed: Option<Id>,
}

/// What one delivery found for one Vault entry.
///
/// The class is decided from one post-open snapshot: after every open attempt
/// the projection is read once more, so a replacement that commits between the
/// selection and the open can never make an entry come out neither as a value
/// nor as unreadable.
pub(super) enum VaultRead {
    /// The value the record names.
    Value(String),
    /// The entry is gone, or this Bot may no longer use it: there is nothing to
    /// deliver and nothing the Space could not read.
    Unavailable,
    /// The record names the entry, but its value cannot be read. Ordinary
    /// delivery leaves it out; a strict caller refuses value-free. It carries
    /// the generation the post-open snapshot named, so a later replacement
    /// cannot hide which value was unreadable.
    Unreadable(Option<Id>),
}

/// How many times a Vault read re-selects an entry while a replacement rotates it.
///
/// Delivery and the listing both read a generation outside the state lock and
/// check it again after; the bound keeps a stream of replacements from spinning
/// a read, and a healthy rotation needs one retry.
pub(crate) const VAULT_DELIVERY_ATTEMPTS: usize = 3;

/// The projected identity and generation of one Vault value.
#[derive(Clone, Copy)]
pub(super) struct VaultValueRef {
    pub(super) entry: Id,
    pub(super) owner: Id,
    pub(super) sealed: Option<Id>,
    /// When set, the generation the record must still name: a historical value
    /// that was unreadable in this action's selection may not be replaced by a
    /// different value and then scrubbed as if it were the old one.
    pub(super) strict: Option<Option<Id>>,
}
