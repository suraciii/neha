//! The queue-side lifecycle of a Run.
//!
//! This module owns the work a queued or restored run needs before its Model
//! loop starts, and the terminal writes for a run that cannot start or continue.
//! The Model execution loops stay with the command-run implementation until
//! their wider dependencies can move together.

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind};
use neha::surface::ThinkingLevel;
use neha_loop::Resume;
use serde_json::json;

use crate::automation::AutomationControl;
use crate::commit::{append, append_request};
use crate::config::LimitsConfig;
use crate::conversation::drafts::MessageDraft;
use crate::expiry::Expiry;
use crate::runs::RunQueue;
use crate::secrets::Secrets;
use crate::server::ApiError;
use crate::server::FanoutRouter;
use crate::state::{BotView, ModelView, ProviderView, RunStatus, RunView};
use crate::store::{AppendRequest, ProjectedStore};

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
    /// The Subagent this Run works for, when it is one.
    pub subagent: Option<Id>,
    /// The delegated request a Subagent Run reads instead of the Chat history.
    pub input: Option<String>,
    /// The command to confirm when the run finishes.
    pub command: Id,
    /// Whether this Run settles the command that queued it.
    pub settles_command: bool,
    /// Whether an empty final reply is a silent success.
    pub allow_silent: bool,
    /// The run's source.
    pub origin: neha::record::RunOrigin,
    /// The Automation that owns this run.
    pub automation: Option<Id>,
    /// Whether this is a quiet Watcher check.
    pub quiet: bool,
    /// The exact Watcher command captured when this quiet check was queued.
    pub automation_command: Option<String>,
    /// The Watcher interval captured with that command.
    pub automation_interval: Option<u64>,
    /// The configuration generation that dispatched this check.
    pub automation_generation: Option<u64>,
    /// The original Automation occurrence.
    pub automation_scheduled_at: Option<neha::time::Timestamp>,
    /// Whether Run now requested this run.
    pub automation_manual: bool,
    /// The persisted Automation instruction.
    pub automation_instruction: Option<String>,
    /// The creating session's IANA time zone.
    pub session_time_zone: Option<String>,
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

/// Returns the injected-clock deadline recorded when a Run starts.
#[cfg(test)]
fn run_deadline(
    pending: &PendingRun,
    expiry: &Expiry,
    limits: &LimitsConfig,
) -> Option<neha::time::Timestamp> {
    run_deadline_at(pending, expiry.clock().now(), limits)
}

fn run_deadline_at(
    pending: &PendingRun,
    now: neha::time::Timestamp,
    limits: &LimitsConfig,
) -> Option<neha::time::Timestamp> {
    let limit = match pending.origin {
        neha::record::RunOrigin::Automation => {
            limits.automation_wall_clock.min(limits.run_wall_clock)
        }
        neha::record::RunOrigin::Subagent => limits.subagent_wall_clock.min(limits.run_wall_clock),
        neha::record::RunOrigin::User
        | neha::record::RunOrigin::BoardTask
        | neha::record::RunOrigin::SubagentDelivery => limits.run_wall_clock,
    };
    let micros = i64::try_from(limit.as_micros()).ok()?;
    neha::time::Timestamp::from_microseconds(now.as_microseconds().checked_add(micros)?)
}

/// Records that the Bot starts a queued run and streams the event.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_run(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    _events: &tokio::sync::broadcast::Sender<Event>,
    _fanout: &FanoutRouter,
    pending: &PendingRun,
    runs: &RunQueue,
    expiry: &Expiry,
    automation: &AutomationControl,
) -> Result<bool, ApiError> {
    // The start is recorded under the Bot's gate, so it cannot land after the
    // stop that ended the run it selected.
    let _gate = runs.gate(pending.bot.id).await;
    let queued = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        state
            .runs
            .get(&pending.run)
            .is_some_and(|run| run.status == RunStatus::Queued)
    };
    if !queued {
        return Ok(false);
    }
    // The Run becomes the Bot's executing Run under the same gate that sees
    // it start, so a send either queues behind the still-queued Run or steers
    // this one, never both.
    runs.set_active_run(pending.bot.id, pending.run, pending.subagent);
    let now = expiry.clock().now();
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
                "subagent": pending.subagent,
                "budget_deadline": run_deadline_at(pending, now, &automation.limits),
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
    let command = Id::new();
    match append_request(
        store,
        state,
        AppendRequest::new(command, format!("run.start:{}", pending.run), drafts).with_at(now),
    )
    .await
    {
        Ok(_) => {}
        Err(error) => {
            runs.clear_active_run(pending.bot.id, pending.run, pending.subagent);
            return Err(error);
        }
    };
    Ok(true)
}

/// Rebuilds the work of a run that was still waiting when the Space stopped.
///
/// The Chat, the Provider, or its key may be gone; the caller records the run
/// as failed then, so a restored queue never keeps a run that cannot start.
pub async fn resume_pending(
    state: crate::state::StateRef<'_>,
    secrets: &Secrets,
    run: &RunView,
) -> Result<PendingRun, ApiError> {
    let (bot, model, provider, thinking, chat) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        if let Some(chat) = state.chats.get(&run.chat) {
            let bot = state
                .bots
                .get(&chat.bot)
                .cloned()
                .ok_or_else(|| ApiError::internal("the Chat has no Bot"))?;
            let (bot, model, provider, thinking) = crate::commands::preflight_bot(&state, bot)?;
            (
                bot,
                model,
                provider,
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
            let (bot, model, provider, thinking) = crate::commands::preflight_bot(&state, bot)?;
            let group = state
                .groups
                .get(&run.chat)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such Group"))?;
            (
                bot,
                model,
                provider,
                thinking,
                crate::state::ConversationView::Group(group),
            )
        }
    };
    let api_key = secrets.provider_key(provider.id).await.map_err(|_| {
        ApiError::invalid_argument("the Provider key is missing; connect the Provider again")
    })?;

    let computer = run.computer.unwrap_or(bot.computer);
    let access = resumed_access(run, &bot)?;

    Ok(PendingRun {
        run: run.id,
        chat,
        bot,
        computer,
        acting: run.acting,
        message: run.message,
        subagent: run.subagent,
        input: run.input.clone(),
        command: run.command,
        settles_command: run.settles_command,
        allow_silent: run.allow_silent,
        origin: run.origin,
        automation: run.automation,
        quiet: run.quiet,
        automation_command: run.automation_command.clone(),
        automation_interval: run.automation_interval,
        automation_generation: run.automation_generation,
        automation_scheduled_at: run.automation_scheduled_at,
        automation_manual: run.automation_manual,
        automation_instruction: run.automation_instruction.clone(),
        session_time_zone: run.session_time_zone.clone(),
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
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    _events: &tokio::sync::broadcast::Sender<Event>,
    _fanout: &FanoutRouter,
    run: &RunView,
    reason: &str,
    runs: &RunQueue,
) -> Result<(), ApiError> {
    // A stop already recorded the end: the failure writes nothing.
    let _gate = runs.gate(run.bot).await;
    if !run_is_active(state, run.id)? {
        return Ok(());
    }
    let usage = neha::usage::Usage::default();
    // A quiet Watcher check and a Subagent post nothing: their failure is the
    // Run's end and data for the parent, not a User-facing Message.
    let (reply, text) = if run.quiet || run.subagent.is_some() {
        (None, None)
    } else {
        let reply = Id::new();
        let text = format!("I could not start my run: {reason}");
        (Some(reply), Some(text))
    };
    let finished = EventDraft::new(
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
    .acting(run.acting);
    let mut drafts = match (&reply, &text) {
        (Some(reply), Some(text)) => vec![
            MessageDraft::bot_reply(run.bot, run.acting, run.chat, *reply, text.clone(), run.id)
                .into_draft(),
            finished,
        ],
        _ => vec![finished],
    };
    if let Some(task) =
        crate::commands::task_transition_for_run(state, run, neha::record::TaskState::Failed)
    {
        drafts.insert(1, task);
    }
    let result = json!({
        "run": run.id,
        "message": run.message,
        "status": RunStatus::Failed,
        "reply": reply,
        "text": text,
        "usage": usage,
    });
    append(
        store,
        state,
        Id::new(),
        format!("run.fail:{}", run.id),
        drafts,
        None,
        crate::commands::maybe_settle_legacy_command(run.settles_command, run.command, result),
    )
    .await?;
    Ok(())
}

/// Records a waiting run as failed because the user denied its action.
///
/// The caller publishes the returned events exactly once.
pub async fn fail_denied_run(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: &RunView,
    runs: &RunQueue,
) -> Result<Vec<Event>, ApiError> {
    if run.quiet || run.subagent.is_some() {
        let error = if run.subagent.is_some() {
            "You denied the action, so I stopped."
        } else {
            "You denied the Watcher action, so the check stopped."
        };
        let _gate = runs.gate(run.bot).await;
        if !run_is_active(state, run.id)? {
            return Ok(Vec::new());
        }
        let draft = EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(run.bot),
            json!({
                "run": run.id,
                "status": RunStatus::Failed,
                "reply": null,
                "usage": neha::usage::Usage::default(),
                "error": error,
            }),
        )
        .acting(run.acting);
        let appended = append(
            store,
            state,
            Id::new(),
            format!("quiet.denied:{}", run.id),
            vec![draft],
            None,
            None,
        )
        .await?;
        return Ok(appended.events);
    }
    fail_run(
        store,
        state,
        run,
        "You denied the action, so I stopped.",
        "You denied the action, so I stopped.",
        runs,
    )
    .await
}

/// Records a waiting run as failed because it could not be resumed.
///
/// The caller publishes the returned events exactly once.
pub(crate) async fn fail_resume(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: &RunView,
    runs: &RunQueue,
) -> Result<Vec<Event>, ApiError> {
    fail_run(
        store,
        state,
        run,
        "I could not continue after the approval.",
        "the approval could not be resumed",
        runs,
    )
    .await
}

/// Writes a Bot Message and a failed [`EventKind::RunFinished`] for one run.
///
/// The caller publishes the returned events exactly once.
pub(crate) async fn fail_run(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: &RunView,
    text: &str,
    error: &str,
    runs: &RunQueue,
) -> Result<Vec<Event>, ApiError> {
    let _gate = runs.gate(run.bot).await;
    fail_run_locked(store, state, run, text, error).await
}

/// Writes a failed Run while the caller holds the Bot gate.
///
/// The stale-run sweep uses this to recheck the pump and the record under the
/// same gate that starts a Run, so it cannot fail a Run that just became live.
pub(crate) async fn fail_run_locked(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: &RunView,
    text: &str,
    error: &str,
) -> Result<Vec<Event>, ApiError> {
    // A stop recorded the end while this failure was on its way: the run has
    // nothing left to write and the record already says how it ended.
    if !run_is_active(state, run.id)? {
        return Ok(Vec::new());
    }
    let (reply, text) = if run.quiet || run.subagent.is_some() {
        (None, None)
    } else {
        (Some(Id::new()), Some(text.to_owned()))
    };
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
    let mut drafts = Vec::new();
    if let Some(reply) = reply {
        drafts.push(
            MessageDraft::bot_reply(
                run.bot,
                run.acting,
                run.chat,
                reply,
                text.clone().expect("a non-quiet failure has text"),
                run.id,
            )
            .into_draft(),
        );
    }
    drafts.push(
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
    );
    let appended = append(
        store,
        state,
        Id::new(),
        format!("run.fail:{}", run.id),
        drafts,
        None,
        crate::commands::maybe_settle_legacy_command(run.settles_command, run.command, result),
    )
    .await?;
    Ok(appended.events)
}

/// Whether a run still holds its Bot, so its events may still be written.
///
/// A run whose end is recorded is finished or stopped: a late reply, failure,
/// or end must not be written after that event.
pub(crate) fn run_is_active(state: crate::state::StateRef<'_>, run: Id) -> Result<bool, ApiError> {
    let state = state.read().map_err(|_| ApiError::internal("state lock"))?;

    Ok(state.runs.get(&run).is_some_and(|run| {
        matches!(
            run.status,
            RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
        )
    }))
}

pub(crate) fn known_usage(state: crate::state::StateRef<'_>, run: Id) -> neha::usage::Usage {
    let Ok(state) = state.read() else {
        return neha::usage::Usage::default();
    };
    state.run_usage(run)
}

/// The access one started run's actions carry, fixed when the run started.
///
/// A record written before the access event existed has none pinned. It
/// continues with the conservative granted access: no full access, no grants,
/// and no writable directory, so an old record cannot widen what its run
/// reaches.
pub(crate) fn pinned_access(run: &RunView) -> crate::state::AccessView {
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
pub(crate) fn resumed_access(
    run: &RunView,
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use neha::id::Id;
    use neha::record::RunOrigin;

    use super::*;
    use crate::config::LimitsConfig;
    use crate::expiry::{Clock, ManualClock};
    use crate::state::{AccessView, ChatView, ConversationView};

    fn pending(origin: RunOrigin) -> PendingRun {
        let bot = Id::new();
        let chat = Id::new();
        let computer = Id::new();
        let user = Id::new();
        PendingRun {
            subagent: None,
            input: None,
            run: Id::new(),
            chat: ConversationView::Chat(ChatView {
                id: chat,
                owner: user,
                bot,
                status: crate::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
            }),
            bot: BotView {
                id: bot,
                owner: user,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer,
                chat,
                created: neha::time::Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),

                instructions: None,
            },
            computer,
            acting: user,
            message: Id::new(),
            command: Id::new(),
            settles_command: true,
            allow_silent: false,
            origin,
            automation: None,
            quiet: false,
            automation_command: None,
            automation_interval: None,
            automation_generation: None,
            automation_scheduled_at: None,
            automation_manual: false,
            automation_instruction: None,
            session_time_zone: None,
            cwd: None,
            access: AccessView {
                full_access: false,
                grants: Vec::new(),
                cwd_writable: false,
            },
            once_grant: None,
            model: ModelView {
                id: Id::new(),
                provider: Id::new(),
                name: "test".to_owned(),
                context_limit: 128_000,
                max_output: 8_192,
                reads_images: false,
                thinks: false,
                tools: true,
                thinking: None,
                thinking_levels: Vec::new(),
                source: None,
                overrides: None,
                display_name: None,
                status: None,
                release_date: None,
                metadata_unavailable: None,
                field_sources: None,
                is_default: true,
            },
            provider: ProviderView {
                id: Id::new(),
                protocol: "openai_chat_completions".to_owned(),
                base_url: "http://127.0.0.1".to_owned(),
                vendor: None,
                metadata_vendor: None,
                discovery_mode: None,
            },
            api_key: String::new(),
            thinking: None,
            recovery: None,
        }
    }

    #[test]
    fn run_deadline_uses_the_limit_for_each_origin() {
        let clock = Arc::new(ManualClock::default());
        let expiry = Expiry::with_clock(clock.clone(), Duration::from_secs(30 * 60));
        let started = clock.now();
        for (run_limit, automation_limit) in [(2 * 60 * 60, 60 * 60), (60 * 60, 2 * 60 * 60)] {
            let limits = LimitsConfig {
                run_wall_clock: Duration::from_secs(run_limit),
                automation_wall_clock: Duration::from_secs(automation_limit),
                ..LimitsConfig::default()
            };
            let ordinary = run_deadline(&pending(RunOrigin::User), &expiry, &limits).unwrap();
            let automation =
                run_deadline(&pending(RunOrigin::Automation), &expiry, &limits).unwrap();

            assert_eq!(
                ordinary.as_microseconds() - started.as_microseconds(),
                i64::try_from(run_limit * 1_000_000).unwrap()
            );
            assert_eq!(
                automation.as_microseconds() - started.as_microseconds(),
                i64::try_from(run_limit.min(automation_limit) * 1_000_000).unwrap()
            );
        }
    }
}
