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

use crate::bot::automation::StandingControl;
use crate::bot::expiry::Expiry;
use crate::bot::run::RunQueue;
use crate::commit::{append, append_request};
use crate::config::LimitsConfig;
use crate::conversation::drafts::MessageDraft;
use crate::secrets::Secrets;
use crate::server::ApiError;
use crate::server::FanoutRouter;
use crate::state::{BotView, ModelView, ProviderView, RunStatus, RunView, State};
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
    /// The Standing Work that owns this run.
    pub standing_work: Option<Id>,
    /// Whether this is a quiet Watcher check.
    pub quiet: bool,
    /// The exact Watcher command captured when this quiet check was queued.
    pub standing_command: Option<String>,
    /// The Watcher interval captured with that command.
    pub standing_interval: Option<u64>,
    /// The configuration generation that dispatched this check.
    pub standing_generation: Option<u64>,
    /// The original Standing Work occurrence.
    pub standing_scheduled_at: Option<neha::time::Timestamp>,
    /// Whether Run now requested this run.
    pub standing_manual: bool,
    /// The persisted Standing Work instruction.
    pub standing_instruction: Option<String>,
    /// The creating session's IANA time zone.
    pub session_time_zone: Option<String>,
    /// The directory this run works in, when it named one.
    pub cwd: Option<String>,
    /// The access the run's actions carry, fixed when it starts.
    pub access: crate::state::AccessView,
    /// A folder allowed for the next action after a one-time grant.
    pub once_grant: Option<String>,
    /// A read-only folder allowed for the next action after a one-time read.
    pub once_read_grant: Option<String>,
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
    /// The record cursor of every Chat-history entry in `history`.
    pub(crate) history_cursors: Vec<crate::bot::run::HistoryCursor>,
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
        neha::record::RunOrigin::StandingWork => {
            limits.standing_work_wall_clock.min(limits.run_wall_clock)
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
    standing: &StandingControl,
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
                "budget_deadline": run_deadline_at(pending, now, &standing.limits),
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
                "read_grants": pending.access.read_grants,
                "cwd_writable": pending.access.cwd_writable,
                "computers": pending.access.computers,
            }),
        )
        .acting(pending.acting),
    ];
    let command = Id::new();
    match append_request(
        store,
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

/// Rebuilds a queued or resumed Run with full Personal/Space/Deployment Model
/// resolution and pre-flight quota enforcement.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn resume_pending_with_billing(
    store: Option<&crate::store::Store>,
    state: crate::state::StateRef<'_>,
    secrets: &Secrets,
    deployment: Option<(Id, &std::sync::Arc<dyn crate::server::DelegatedModels>)>,
    reservations: Option<&std::sync::Arc<crate::billing::QuotaReservations>>,
    compute: Option<&std::sync::Arc<crate::compute_meter::ComputeMeter>>,
    now: neha::time::Timestamp,
    run: &RunView,
) -> Result<PendingRun, ApiError> {
    let (bot, chat, is_group, bot_in_group, default_thinking) = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let default_thinking = state.default_thinking;
        if let Some(chat) = state.chats.get(&run.chat) {
            let bot = state
                .bots
                .get(&chat.bot)
                .cloned()
                .ok_or_else(|| ApiError::internal("the Chat has no Bot"))?;
            let bot_in_group = state.bot_in_any_group(bot.id);
            (
                bot,
                crate::state::ConversationView::Chat(chat.clone()),
                false,
                bot_in_group,
                default_thinking,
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
            let group = state
                .groups
                .get(&run.chat)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such Group"))?;
            let bot_in_group = state.bot_in_any_group(bot.id);
            (
                bot,
                crate::state::ConversationView::Group(group),
                true,
                bot_in_group,
                default_thinking,
            )
        }
    };

    let (model, provider, api_key, thinking) = resolve_run_model(
        store,
        state,
        secrets,
        deployment,
        &bot,
        run.acting,
        is_group,
        bot_in_group,
        default_thinking,
    )
    .await?;

    // Quiet Watcher shell checks make no Model call; non-quiet Runs must pass
    // Member monthly quota, unpriced-Model, and Space Deployment credit checks
    // before starting.
    if !run.quiet
        && let Some(store) = store
    {
        let (space_id, delegated) = match deployment {
            Some((space_id, delegated)) => (Some(space_id), Some(delegated)),
            None => (None, None),
        };
        if let Err(refusal) =
            crate::billing::check_quota_allowed(crate::billing::QuotaCheckContext {
                store,
                delegated_models: delegated,
                space_id,
                reservations,
                scope: provider.scope,
                model_name: &model.name,
                model_priced: model.pricing.is_some(),
                acting_user: run.acting,
                now,
            })
            .await
        {
            return Err(ApiError::invalid_argument(quota_refusal_text(
                refusal, is_group,
            )));
        }
    }

    let computer = run.computer.unwrap_or(bot.computer);
    // Hosted Compute is checked after the Model quota and before the Run may
    // start. A Worker the Operator paused or an exhausted credit pays for
    // nothing, so the Run ends here with the refusal instead of queueing for a
    // start the manager will refuse too. A missing meter means this Space runs
    // no Workers, so no Hosted Computer here is worker-backed.
    if let Some(compute) = compute {
        let owner = state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .computers
            .get(&computer)
            .filter(|view| view.kind == "hosted")
            .map(|view| view.owner);
        if let Some(owner) = owner
            && let Err(refusal) = compute.check_allowed(owner, run.acting).await
        {
            return Err(ApiError::invalid_argument(compute_refusal_text(
                refusal, is_group,
            )));
        }
    }
    let access = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        resumed_access_with(&state, run, &bot)?
    };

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
        standing_work: run.standing_work,
        quiet: run.quiet,
        standing_command: run.standing_command.clone(),
        standing_interval: run.standing_interval,
        standing_generation: run.standing_generation,
        standing_scheduled_at: run.standing_scheduled_at,
        standing_manual: run.standing_manual,
        standing_instruction: run.standing_instruction.clone(),
        session_time_zone: run.session_time_zone.clone(),
        cwd: run.cwd.clone(),
        access,
        once_grant: run.once_grant.clone(),
        once_read_grant: run.once_read_grant.clone(),
        model,
        provider,
        api_key,
        thinking,
        recovery: None,
    })
}

/// Returns the text a Compute refusal may show in a Run's Conversation.
///
/// A Group reply and its record are read by every member, so the Computer
/// owner's exact monthly amounts stay out of them even when the owner is the
/// one acting. A private Chat may name them to the User who may act on them.
pub(crate) fn compute_refusal_text(
    refusal: crate::billing::ComputeRefusal,
    in_group: bool,
) -> String {
    let refusal = if in_group {
        refusal.privacy_safe()
    } else {
        refusal
    };
    refusal.message()
}

/// Returns the text a Model quota refusal may show in a Run's Conversation.
///
/// A Group reply and its record are read by every member, so a Member's exact
/// monthly amounts stay out of them even when that Member is the one acting.
pub(crate) fn quota_refusal_text(refusal: crate::billing::QuotaRefusal, in_group: bool) -> String {
    let refusal = if in_group {
        refusal.privacy_safe()
    } else {
        refusal
    };
    refusal.message()
}

/// Maps a Personal Model refusal to the Run-start answer.
fn personal_refusal(refusal: crate::model::personal::Refusal) -> ApiError {
    use crate::model::personal::Refusal;
    match refusal {
        Refusal::Disabled => ApiError::invalid_argument(
            "Personal Providers are disabled in this Space; switch this Bot to a Space or Deployment Model",
        ),
        Refusal::NotOwner => ApiError::invalid_argument(
            "this Bot uses a Personal Model that is only usable by its owner",
        ),
        Refusal::NotPrivate => ApiError::invalid_argument(
            "a Personal Model can only run on a private Bot outside Groups; switch this Bot to a Space or Deployment Model",
        ),
    }
}

#[allow(clippy::too_many_arguments)]
async fn resolve_run_model(
    store: Option<&crate::store::Store>,
    state: crate::state::StateRef<'_>,
    secrets: &Secrets,
    deployment: Option<(Id, &std::sync::Arc<dyn crate::server::DelegatedModels>)>,
    bot: &BotView,
    acting: Id,
    is_group: bool,
    bot_in_group: bool,
    default_thinking: Option<ThinkingLevel>,
) -> Result<(ModelView, ProviderView, String, Option<ThinkingLevel>), ApiError> {
    let local_lookup = |selected: Id| -> Result<Option<(ModelView, ProviderView)>, ApiError> {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        let Some(model) = state.models.get(&selected).cloned() else {
            return Ok(None);
        };
        let provider = state
            .providers
            .get(&model.provider)
            .cloned()
            .ok_or_else(|| {
                ApiError::invalid_argument("the Bot's Model has no Provider; choose another Model")
            })?;
        crate::model::personal::admit(&state, bot, acting, is_group, bot_in_group)
            .map_err(personal_refusal)?;
        Ok(Some((model, provider)))
    };

    let (model, provider, api_key) = if let Some(selected) = bot.model {
        if let Some((model, provider)) = local_lookup(selected)? {
            let api_key = secrets.provider_key(provider.id).await.map_err(|_| {
                ApiError::invalid_argument(
                    "the Provider key is missing; connect the Provider again",
                )
            })?;
            (model, provider, api_key)
        } else if let Some((space_id, delegated)) = deployment {
            let runtime = delegated
                .resolve_runtime(space_id, selected)
                .await
                .map_err(|_| {
                    ApiError::unavailable(
                        "the Deployment's hosted Model service is temporarily unavailable; try again later",
                    )
                })?
                .ok_or_else(|| missing_bot_model_error(bot))?;
            (runtime.model, runtime.provider, runtime.api_key)
        } else {
            return Err(missing_bot_model_error(bot));
        }
    } else {
        // Inherit the Space's effective default Model:
        // 1. Explicit Space Deployment default (if configured & still published)
        // 2. Space Provider default Model
        // 3. Operator's recommended Deployment default Model
        let policy = match store {
            Some(store) => store.quota_policy().await.unwrap_or_default(),
            None => crate::billing::StoredQuotaPolicy::default(),
        };
        let mut resolved_dep = None;
        if let Some(dep_default) = policy.default_deployment_model
            && let Some((space_id, delegated)) = deployment
            && let Ok(Some(runtime)) = delegated.resolve_runtime(space_id, dep_default).await
        {
            resolved_dep = Some((runtime.model, runtime.provider, runtime.api_key));
        }
        if let Some(dep) = resolved_dep {
            dep
        } else {
            let space_default = {
                let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
                state
                    .default_model()
                    .filter(|model| {
                        model
                            .overrides
                            .as_ref()
                            .and_then(|overrides| overrides.enabled)
                            != Some(false)
                            && state
                                .providers
                                .get(&model.provider)
                                .is_none_or(|provider| provider.enabled != Some(false))
                    })
                    .cloned()
                    .map(|model| {
                        let provider = state.providers.get(&model.provider).cloned();
                        (model, provider)
                    })
            };
            if let Some((model, provider)) = space_default {
                let provider = provider.ok_or_else(|| {
                    ApiError::invalid_argument(
                        "the Space's default Model has no Provider; ask an Admin to connect a Provider",
                    )
                })?;
                let api_key = secrets.provider_key(provider.id).await.map_err(|_| {
                    ApiError::invalid_argument(
                        "the Provider key is missing; connect the Provider again",
                    )
                })?;
                (model, provider, api_key)
            } else if let Some((space_id, delegated)) = deployment {
                let catalog = delegated.catalog(space_id).await.ok();
                let dep_id = catalog
                    .filter(|c| c.funded || c.ever_funded)
                    .and_then(|c| c.default_model_id);
                let runtime = match dep_id {
                    Some(id) => delegated.resolve_runtime(space_id, id).await.ok().flatten(),
                    None => None,
                }
                .ok_or_else(|| {
                    ApiError::invalid_argument(
                        "the Space has no default Model; ask an Admin to connect a Provider",
                    )
                })?;
                (runtime.model, runtime.provider, runtime.api_key)
            } else {
                return Err(ApiError::invalid_argument(
                    "the Space has no default Model; ask an Admin to connect a Provider",
                ));
            }
        }
    };

    if provider.enabled == Some(false) {
        return Err(ApiError::invalid_argument(
            "the Bot's Provider is disabled; enable it or choose another Model",
        ));
    }
    if model
        .overrides
        .as_ref()
        .and_then(|overrides| overrides.enabled)
        == Some(false)
    {
        return Err(ApiError::invalid_argument(
            "the Bot's Model is disabled; choose another Model",
        ));
    }
    if !model.tools {
        return Err(ApiError::invalid_argument(
            "the Bot's Model cannot call tools",
        ));
    }
    let thinking = match bot.thinking {
        Some(level) => {
            crate::commands::check_thinking_capability(&model, level)?;
            Some(level)
        }
        None if model.thinks => {
            crate::commands::selected_default_thinking(&model, default_thinking)
        }
        None => None,
    };
    Ok((model, provider, api_key, thinking))
}

fn missing_bot_model_error(bot: &BotView) -> ApiError {
    let message = match bot.model_name.as_deref() {
        Some(name) => {
            format!("the Bot's Model \"{name}\" is no longer available; choose another Model")
        }
        None => "the Bot's Model is no longer available; choose another Model".to_owned(),
    };
    ApiError::invalid_argument(message)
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
    let finished = crate::bot::run::finish_run(
        run.bot,
        run.acting,
        run.id,
        RunStatus::Failed,
        reply,
        usage,
        Some(reason.to_owned()),
    )
    .acting(run.acting);
    let automation = state.read().ok().and_then(|state| state.automation_of(run));
    let mut drafts = Vec::new();
    if let (Some(reply), Some(text)) = (&reply, &text) {
        drafts.push(
            MessageDraft::bot_reply(run.bot, run.acting, run.chat, *reply, text.clone(), run.id)
                .automation(automation)
                .into_draft(),
        );
    }
    drafts.extend(
        crate::commands::task_drafts_on_run_finished(
            store,
            state,
            crate::commands::BoardRun {
                bot: run.bot,
                run: run.id,
                acting: run.acting,
            },
            RunStatus::Failed,
            crate::commands::TaskTransition::Include,
        )
        .await?,
    );
    drafts.push(finished);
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
/// The store publishes the returned events when the append commits.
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
        let mut drafts = Vec::new();
        drafts.extend(
            crate::commands::task_drafts_on_run_finished(
                store,
                state,
                crate::commands::BoardRun {
                    bot: run.bot,
                    run: run.id,
                    acting: run.acting,
                },
                RunStatus::Failed,
                crate::commands::TaskTransition::Include,
            )
            .await?,
        );
        drafts.push(crate::bot::run::finish_run(
            run.bot,
            run.acting,
            run.id,
            RunStatus::Failed,
            None,
            neha::usage::Usage::default(),
            Some(error.to_owned()),
        ));
        let appended = append(
            store,
            Id::new(),
            format!("quiet.denied:{}", run.id),
            drafts,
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
/// The store publishes the returned events when the append commits.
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
/// The store publishes the returned events when the append commits.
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
    let automation = state.read().ok().and_then(|state| state.automation_of(run));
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
            .automation(automation)
            .into_draft(),
        );
    }
    drafts.extend(
        crate::commands::task_drafts_on_run_finished(
            store,
            state,
            crate::commands::BoardRun {
                bot: run.bot,
                run: run.id,
                acting: run.acting,
            },
            RunStatus::Failed,
            crate::commands::TaskTransition::Include,
        )
        .await?,
    );
    drafts.push(crate::bot::run::finish_run(
        run.bot,
        run.acting,
        run.id,
        RunStatus::Failed,
        reply,
        usage,
        Some(error.to_owned()),
    ));
    let appended = append(
        store,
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

    Ok(state
        .runs
        .get(&run)
        .is_some_and(|run| run.status.is_active()))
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
            read_grants: Vec::new(),
            cwd_writable: false,
            computers: Vec::new(),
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
            read_grants: bot.read_grants.clone(),
            cwd_writable: run.cwd_writable,
            computers: Vec::new(),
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

/// Returns the access a Run starts with, including every Computer it may use.
///
/// A run that has not started snapshots the Bot's current access on its Home
/// Computer and on each Computer Grant that holds now. The start records that
/// snapshot, so a later change applies to the next run.
pub(crate) fn resumed_access_with(
    state: &State,
    run: &RunView,
    bot: &BotView,
) -> Result<crate::state::AccessView, ApiError> {
    let mut access = resumed_access(run, bot)?;
    if run.started.is_some() {
        // A started Run keeps what it pinned; a record written before the
        // list existed reads the top-level fields for its one Computer.
        return Ok(access);
    }
    let home = run.computer.unwrap_or(bot.computer);
    let mut computers = Vec::new();
    // Only an attended private Run gets the granted Computers. A Group, a
    // Board Task, an Automation, or a Subagent never carries them, so its
    // pinned access stays exactly the Home Computer's.
    let granted = if run.acting == bot.owner
        && run.origin == neha::record::RunOrigin::User
        && !state.groups.contains_key(&run.chat)
    {
        state.granted_computers(bot.id)
    } else {
        Vec::new()
    };
    for computer in std::iter::once(home).chain(granted) {
        let entry = bot
            .computer_access
            .get(&computer)
            .cloned()
            .unwrap_or_default();
        if computer == home {
            access.full_access = entry.full_access;
            access.grants = entry.grants.clone();
            access.read_grants = entry.read_grants.clone();
        }
        computers.push(neha::record::RunComputerAccess {
            computer,
            full_access: entry.full_access,
            grants: entry.grants,
            read_grants: entry.read_grants,
            cwd_writable: computer == home && run.cwd_writable,
        });
    }
    access.computers = computers;
    Ok(access)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use neha::id::Id;
    use neha::record::RunOrigin;

    use super::*;
    use crate::clock::{Clock, ManualClock};
    use crate::config::LimitsConfig;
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
                read_grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),

                instructions: None,
                computer_access: Default::default(),
                granted_computers: Vec::new(),
            },
            computer,
            acting: user,
            message: Id::new(),
            command: Id::new(),
            settles_command: true,
            allow_silent: false,
            origin,
            standing_work: None,
            quiet: false,
            standing_command: None,
            standing_interval: None,
            standing_generation: None,
            standing_scheduled_at: None,
            standing_manual: false,
            standing_instruction: None,
            session_time_zone: None,
            cwd: None,
            access: AccessView {
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                cwd_writable: false,
                computers: Vec::new(),
            },
            once_grant: None,
            once_read_grant: None,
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
                pricing: None,
                scope: neha::usage::ProviderScope::Space,
                is_default: true,
            },
            provider: ProviderView {
                id: Id::new(),
                protocol: "openai_chat_completions".to_owned(),
                base_url: "http://127.0.0.1".to_owned(),
                vendor: None,
                metadata_vendor: None,
                discovery_mode: None,
                owner: None,
                scope: neha::usage::ProviderScope::Space,
                name: None,
                enabled: None,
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
        for (run_limit, standing_limit) in [(2 * 60 * 60, 60 * 60), (60 * 60, 2 * 60 * 60)] {
            let limits = LimitsConfig {
                run_wall_clock: Duration::from_secs(run_limit),
                standing_work_wall_clock: Duration::from_secs(standing_limit),
                ..LimitsConfig::default()
            };
            let ordinary = run_deadline(&pending(RunOrigin::User), &expiry, &limits).unwrap();
            let standing =
                run_deadline(&pending(RunOrigin::StandingWork), &expiry, &limits).unwrap();

            assert_eq!(
                ordinary.as_microseconds() - started.as_microseconds(),
                i64::try_from(run_limit * 1_000_000).unwrap()
            );
            assert_eq!(
                standing.as_microseconds() - started.as_microseconds(),
                i64::try_from(run_limit.min(standing_limit) * 1_000_000).unwrap()
            );
        }
    }

    /// Builds one Space Provider and its single Model for preflight checks.
    fn provider_and_model(enabled: bool) -> (Id, Id, ProviderView, ModelView) {
        let provider = Id::new();
        let model = Id::new();
        let provider_view: ProviderView = serde_json::from_value(json!({
            "id": provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9/v1",
            "enabled": enabled,
        }))
        .unwrap();
        let model_view: ModelView = serde_json::from_value(json!({
            "id": model,
            "provider": provider,
            "name": "atlas",
            "context_limit": 128_000,
            "max_output": 8_192,
            "reads_images": false,
            "thinks": false,
            "tools": true,
            "is_default": true,
        }))
        .unwrap();
        (provider, model, provider_view, model_view)
    }

    fn bot_on_model(owner: Id, model: Id) -> BotView {
        serde_json::from_value(json!({
            "id": Id::new(),
            "owner": owner,
            "name": "Scout",
            "computer": Id::new(),
            "chat": Id::new(),
            "model": model,
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_disabled_provider_or_model_is_refused_before_the_run_starts() {
        use neha::surface::ModelOverrides;

        let directory = tempfile::tempdir().unwrap();
        let home = crate::home::Home::open(directory.path()).unwrap();
        let secrets = Secrets::for_test(&home).await.unwrap();
        let owner = Id::new();
        let (provider, model, provider_view, model_view) = provider_and_model(true);
        secrets
            .store_provider_key(provider, "sk-test")
            .await
            .unwrap();
        let mut state = crate::state::State::default();
        state.providers.insert(provider, provider_view);
        state.models.insert(model, model_view);
        let state = crate::state::SharedState::from_state(state);
        let bot = bot_on_model(owner, model);

        // The fixture resolves while both are enabled.
        let (resolved, resolved_provider, key, _) = resolve_run_model(
            None, &state, &secrets, None, &bot, owner, false, false, None,
        )
        .await
        .unwrap();
        assert_eq!(resolved.id, model);
        assert_eq!(resolved_provider.id, provider);
        assert_eq!(key, "sk-test");

        state
            .write()
            .unwrap()
            .providers
            .get_mut(&provider)
            .unwrap()
            .enabled = Some(false);
        let error = resolve_run_model(
            None, &state, &secrets, None, &bot, owner, false, false, None,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(
            error.message().contains("Provider is disabled"),
            "the refusal names the disabled Provider: {error}"
        );

        // Re-enable the Provider and disable the Model instead.
        {
            let mut state = state.write().unwrap();
            state.providers.get_mut(&provider).unwrap().enabled = None;
            state.models.get_mut(&model).unwrap().overrides = Some(ModelOverrides {
                enabled: Some(false),
                ..ModelOverrides::default()
            });
        }
        let error = resolve_run_model(
            None, &state, &secrets, None, &bot, owner, false, false, None,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(
            error.message().contains("Model is disabled"),
            "the refusal names the disabled Model: {error}"
        );
    }

    #[test]
    fn a_group_never_learns_the_computer_owners_monthly_amounts() {
        let refusal = crate::billing::ComputeRefusal::OwnerLimitExceeded {
            spent_micro_usd: 12_340_000,
            limit_micro_usd: 20_000_000,
            resets_at: neha::time::Timestamp::UNIX_EPOCH,
            for_owner: true,
        };

        let private = super::compute_refusal_text(refusal.clone(), false);
        assert!(
            private.contains("$12.34") && private.contains("$20.00"),
            "a private Chat tells the owner what they spent: {private}"
        );
        let group = super::compute_refusal_text(refusal, true);
        assert!(
            !group.contains('$'),
            "a Group reply must never carry the owner's amounts: {group}"
        );
        assert!(
            group.contains("monthly Space spending limit"),
            "the refusal still says which limit it hit: {group}"
        );
    }

    #[test]
    fn a_group_never_learns_the_acting_members_monthly_model_amounts() {
        let refusal = crate::billing::QuotaRefusal::MemberLimitExceeded {
            spent_micro_usd: 12_340_000,
            limit_micro_usd: 20_000_000,
            resets_at: neha::time::Timestamp::UNIX_EPOCH,
            for_owner: true,
        };

        let private = super::quota_refusal_text(refusal.clone(), false);
        assert!(
            private.contains("$12.34") && private.contains("$20.00"),
            "a private Chat tells the Member what they spent: {private}"
        );
        let group = super::quota_refusal_text(refusal, true);
        assert!(
            !group.contains('$') && !group.contains("12.34") && !group.contains("20.00"),
            "a Group reply must never carry the Member's amounts: {group}"
        );
        assert!(
            group.contains("monthly Space Model spending limit"),
            "the refusal still says which limit it hit: {group}"
        );
    }
}
