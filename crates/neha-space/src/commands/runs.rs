//! Run admission, status, stop, completion, and resume orchestration.
//!
//! This module owns the command surface, queue lifecycle entry points, and
//! terminal event writes. The parent module retains the Model execution loop
//! and the recovery-plan construction used before a resumed run starts.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use neha::id::Id;
use neha::record::{ActionStatus as RecordedActionStatus, Author, Event, EventDraft, EventKind};
use neha::seq::Seq;
use neha::surface::ThinkingLevel;
use neha_computer::Picture;
use neha_loop::model::Message as LoopMessage;
use neha_loop::{Resume, RunOutcome, Yield, call_id};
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
use crate::state::{BotView, ModelView, ProviderView, RunStatus, State};
use crate::store::{AppendRequest, Store};

#[cfg(any(test, feature = "test-support"))]
use super::pause_wait_before_record;
use super::{
    CommandContext, Compactor, McpCatalog, OfferedTools, Outcome, PromptParts, RunLog, append,
    apply, build_history, call_matches_action, compaction_span, existing, existing_outcome,
    finish_run_with, history_messages_for_run, is_memory_call, is_plan_call, is_vault_call,
    json_error, load_resume_continuation, offered_tools, preflight_bot, prepare_recovery,
    prepare_resume, read, record_recovered_step, recorded_model_name, replay_pictures,
    replayed_memory_answer, replayed_plan_answer, replayed_vault_answer, resumed_access,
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
