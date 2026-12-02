//! Run admission, status, and stop commands.
//!
//! This module owns the command surface and the queue lifecycle entry points.
//! The Model execution and recovery pipeline stay in the parent module for
//! later staged extraction.

use std::sync::Mutex;

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind};
use neha::surface::ThinkingLevel;
use neha_loop::Resume;
use serde_json::{Value, json};

use crate::identity::Account;
use crate::runs::RunQueue;
use crate::secrets::Secrets;
use crate::server::ApiError;
use crate::state::{BotView, ModelView, ProviderView, RunStatus, State};
use crate::store::Store;

use super::{
    CommandContext, Outcome, append, existing, existing_outcome, json_error, known_usage,
    preflight_bot, read, resumed_access, run_is_active, store_error,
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
