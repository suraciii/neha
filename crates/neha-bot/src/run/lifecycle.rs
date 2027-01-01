//! The queue-side lifecycle of a Run.
//!
//! This module owns the work a queued or restored run needs before its Model
//! loop starts, and the terminal writes for a run that cannot start or continue.
//! The Model execution loops stay with the command-run implementation until
//! their wider dependencies can move together.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, Event, EventDraft, EventKind};
use neha::surface::ThinkingLevel;
use neha_loop::Resume;
use serde_json::json;

use crate::automation::AutomationControl;
use crate::error::BotError;
use crate::expiry::Expiry;
use crate::ports::{BotHost, BotModelPort, BotQuotaPort, RunWebSearchPlan};
use crate::run::{ActiveRunGuard, RunQueue, budget_limits, resolve_subagent_automation_derived};
use neha::config::LimitsConfig;
use neha_record::conversation::drafts::MessageDraft;
use neha_record::state::{BotView, ModelView, ProviderView, RunStatus, RunView, State};
use neha_record::store::{AppendRequest, ProjectedStore};

/// A run the queue is about to work.
pub struct PendingRun {
    /// The run.
    pub run: Id,
    /// The Conversation.
    pub chat: neha_record::state::ConversationView,
    /// The Thread within a Group or Board, or `None` for a 1:1 Chat.
    pub thread_id: Option<Id>,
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
    /// The UI locale the User reads, when the send that queued the Run named
    /// one.
    pub locale: Option<String>,
    /// The command to confirm when the run finishes.
    pub command: Id,
    /// Whether an empty final reply is a silent success.
    pub allow_silent: bool,
    /// The run's source.
    pub origin: neha::record::RunOrigin,
    /// Whether this Run originated from an attended User or Board Task action.
    pub origin_attended: bool,
    /// Whether this is a quiet Watcher check.
    pub quiet: bool,
    /// The exact Watcher command captured when this quiet check was queued.
    pub automation_command: Option<String>,
    /// The directory this run works in, when the User named one for it or a
    /// historical record pinned one.
    ///
    /// Without one the Run works in its Bot's folder inside the Computer's
    /// Workspace.
    pub cwd: Option<String>,
    /// Whether a historical record pinned `cwd` from configuration rather than
    /// from the Message that started the Run. New Runs never set it.
    pub cwd_configured: bool,
    /// The access the run's actions carry, fixed when it starts.
    pub access: neha_record::state::AccessView,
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
    /// The web tools this Run was planned to receive.
    pub web_search: RunWebSearchPlan,
    /// Origins accepted as this Space's own Thread deep links in trigger notes.
    pub allowed_origins: Vec<String>,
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
    pub history_cursors: Vec<crate::run::HistoryCursor>,
    /// The reply of the step in flight, when the record kept one.
    pub resume: Option<Resume>,
    /// The usage of the completed steps.
    pub base_usage: neha::usage::Usage,
    /// An action that started and never returned, when its effect can be
    /// verified before the run continues.
    pub unknown: Option<neha_record::state::ActionView>,
}

/// Returns the injected-clock deadline recorded when a Run starts.
#[cfg(test)]
fn run_deadline(
    pending: &PendingRun,
    automation_derived: bool,
    expiry: &Expiry,
    limits: &LimitsConfig,
) -> Option<neha::time::Timestamp> {
    run_deadline_at(pending, automation_derived, expiry.clock().now(), limits)
}

fn run_deadline_at(
    pending: &PendingRun,
    automation_derived: bool,
    now: neha::time::Timestamp,
    limits: &LimitsConfig,
) -> Option<neha::time::Timestamp> {
    let (_, limit) = budget_limits(pending.origin, automation_derived, *limits);
    let micros = i64::try_from(limit.as_micros()).ok()?;
    neha::time::Timestamp::from_microseconds(now.as_microseconds().checked_add(micros)?)
}

/// Outcome of trying to start a queued Run under the Bot's gate.
pub enum StartRunOutcome<'a> {
    /// The Run transitioned to `Running` and now holds its lane's active marker.
    Started(ActiveRunGuard<'a>),
    /// The Run was already stopped or moved out of `Queued` before starting.
    NotQueued,
    /// The Bot already executes `max_concurrent_runs_per_bot` Main-lane Runs;
    /// keep this Run queued until another Main-lane Run frees a slot.
    AtLimit,
}

/// Records that the Bot starts a queued run and streams the event.
#[allow(clippy::too_many_arguments)]
pub async fn start_run<'a>(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    _events: &tokio::sync::broadcast::Sender<Arc<Event>>,
    pending: &PendingRun,
    runs: &'a RunQueue,
    host: &dyn BotHost,
    expiry: &Expiry,
    automation: &AutomationControl,
) -> Result<StartRunOutcome<'a>, BotError> {
    // The start is recorded under the Bot's gate, so it cannot land after the
    // stop that ended the run it selected.
    let _gate = runs.gate(pending.bot.id).await;
    let (queued, thread_busy, max_main) = {
        let state = state.read().map_err(|_| BotError::internal("state lock"))?;
        let queued = state
            .runs
            .get(&pending.run)
            .is_some_and(|run| run.status == RunStatus::Queued);
        let thread_busy = pending.subagent.is_none()
            && runs
                .active_run_for_thread(&state, pending.bot.id, pending.chat.id(), pending.thread_id)
                .is_some_and(|active| active != pending.run);
        let max_main = automation
            .effective_limits(&state)
            .max_concurrent_runs_per_bot as usize;
        (queued, thread_busy, max_main)
    };
    if !queued {
        return Ok(StartRunOutcome::NotQueued);
    }
    if thread_busy
        || (pending.subagent.is_none()
            && runs.executing_main_count(pending.bot.id, Some(pending.run)) >= max_main)
    {
        return Ok(StartRunOutcome::AtLimit);
    }
    let automation_derived = resolve_subagent_automation_derived(store, state, pending.run).await;
    // Commit a background summary staged while the lane was busy before this
    // Main-lane Run writes RunStarted, so its history snapshot already sees
    // the compaction boundary (`compaction.seq < run.started`). A starting
    // Subagent Run never flushes its parent Main lane.
    if pending.subagent.is_none() {
        runs.flush_pending_background_compaction(
            store,
            state,
            host,
            pending.bot.id,
            pending.chat.id(),
            pending.thread_id,
        )
        .await;
    }
    // The Run becomes this Conversation lane's executing Run under the same
    // gate that sees it start, so a send either queues behind the still-queued
    // Run or steers this one, never both.
    let mut active_run = runs.set_active_run_guarded(
        pending.bot.id,
        pending.chat.id(),
        pending.thread_id,
        pending.run,
        pending.subagent,
    );
    let now = expiry.clock().now();
    // Only a directory the User named carries a RunContext; the send that
    // queued the Run records it. A new Run never pins configuration, so a
    // later change to the Workspace or a Bot move never moves a started Run.
    let mut drafts = Vec::with_capacity(3);
    drafts.push(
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
                "budget_deadline": run_deadline_at(
                    pending,
                    automation_derived,
                    now,
                    &automation.limits,
                ),
            }),
        )
        .acting(pending.acting),
    );
    drafts.push(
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
    );
    let command = Id::new();
    match BotError::append_request(
        store,
        AppendRequest::new(command, format!("run.start:{}", pending.run), drafts).with_at(now),
    )
    .await
    {
        Ok(_) => {}
        // Returning drops the guard, which clears the marker this start set.
        Err(error) => return Err(error),
    };
    active_run.arm_subagent_settle();
    Ok(StartRunOutcome::Started(active_run))
}

/// Rebuilds a queued or resumed Run with full Personal/Space/Deployment Model
/// resolution and pre-flight quota enforcement.
#[allow(clippy::too_many_arguments)]
pub async fn resume_pending_with_billing(
    store: Option<&dyn neha_record::store::RecordBackend>,
    state: neha_record::state::StateRef<'_>,
    model: &dyn BotModelPort,
    quota: &dyn BotQuotaPort,
    now: neha::time::Timestamp,
    run: &RunView,
) -> Result<PendingRun, BotError> {
    let (bot, chat, default_thinking) = {
        use neha_record::state::{ContainerKind, ConversationView, StateAccess};
        let state = state.read().map_err(|_| BotError::internal("state lock"))?;
        // A queued Thread can lose its Grant before the Bot gets its turn.
        let (bot_id, view) = match state.container_kind(run.chat) {
            Some(ContainerKind::Chat) => {
                let chat = &state.chats[&run.chat];
                (chat.bot, ConversationView::Chat(chat.clone()))
            }
            Some(ContainerKind::Group | ContainerKind::Board)
                if !state.can_act_in_conversation(run.chat, run.bot, run.acting) =>
            {
                return Err(BotError::not_found("no such Conversation"));
            }
            Some(ContainerKind::Group) => (
                run.bot,
                ConversationView::Group(state.groups[&run.chat].clone()),
            ),
            Some(ContainerKind::Board) => (
                run.bot,
                ConversationView::Board(state.boards[&run.chat].clone()),
            ),
            None => return Err(BotError::not_found("no such Conversation")),
        };
        let bot = state
            .bots
            .get(&bot_id)
            .cloned()
            .ok_or_else(|| BotError::not_found("no such Bot"))?;
        (bot, view, state.default_thinking)
    };
    let is_group = chat.is_threaded();

    let resolved = model
        .resolve_run_model(store, state, &bot, run.chat, run.acting, default_thinking)
        .await?;
    let (model, provider, api_key, thinking, web_search) = (
        resolved.model,
        resolved.provider,
        resolved.api_key,
        resolved.thinking,
        resolved.web_search,
    );

    // Quiet Watcher shell checks make no Model call; non-quiet Runs must pass
    // Member monthly quota, unpriced-Model, and Space Deployment credit checks
    // before starting.
    if !run.quiet
        && let Some(store) = store
    {
        quota
            .check_run_quota(
                store,
                provider.scope,
                &model.name,
                model.pricing.is_some(),
                model
                    .pricing
                    .as_ref()
                    .is_some_and(neha::usage::ModelPricing::is_free),
                run.acting,
                now,
                is_group,
            )
            .await?;
    }

    let computer = run.computer.unwrap_or(bot.computer);
    // Hosted Compute is not checked here. A Run starts its Model turn even
    // when the Worker is paused or the credit is spent; the first Computer
    // tool asks the same authority through the lazy bind and answers with the
    // privacy-safe refusal. A pure chat never spends Hosted Compute.
    let (access, cwd, cwd_configured) = {
        let state = state.read().map_err(|_| BotError::internal("state lock"))?;
        let access = resumed_access_with(&state, run, &bot)?;
        let (cwd, cwd_configured) = resolve_run_cwd(run);
        (access, cwd, cwd_configured)
    };

    Ok(PendingRun {
        run: run.id,
        chat,
        thread_id: run.thread_id,
        bot,
        computer,
        acting: run.acting,
        message: run.message,
        subagent: run.subagent,
        input: run.input.clone(),
        locale: run.locale.clone(),
        command: run.command,
        allow_silent: run.allow_silent,
        origin: run.origin,
        origin_attended: run.origin_attended,
        quiet: run.quiet,
        automation_command: run.automation_command.clone(),
        cwd,
        cwd_configured,
        access,
        once_grant: run.once_grant.clone(),
        once_read_grant: run.once_read_grant.clone(),
        model,
        provider,
        api_key,
        thinking,
        web_search,
        allowed_origins: Vec::new(),
    })
}

/// Returns the text a Model quota refusal may show in a Run's Conversation.
///
/// A Group reply and its record are read by every member, so a Member's exact
/// monthly amounts stay out of them even when that Member is the one acting.
pub fn quota_refusal_text(refusal: neha_record::billing::QuotaRefusal, in_group: bool) -> String {
    let refusal = if in_group {
        refusal.privacy_safe()
    } else {
        refusal
    };
    refusal.message()
}

/// Records a queued run that cannot start as failed, confirming its command.
///
/// The Bot answers in the Chat and the run ends, so a restart never leaves the
/// waiting run and its command hanging.
pub async fn fail_queued_run(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    _events: &tokio::sync::broadcast::Sender<Arc<Event>>,
    run: &RunView,
    reason: &str,
    runs: &RunQueue,
) -> Result<(), BotError> {
    // A stop already recorded the end: the failure writes nothing.
    let _gate = runs.gate(run.bot).await;
    if !run_is_active(state, run.id)? {
        return Ok(());
    }
    let usage = neha::usage::Usage::default();
    // The external level is recorded explicitly; a cold or missing answer
    // fails closed to external.
    let external_taint = state
        .read()
        .ok()
        .and_then(|state| crate::run::auto_review::known_run_external_tainted(&state, run))
        .unwrap_or(true);
    // A quiet Watcher check and a Subagent post nothing: their failure is the
    // Run's end and data for the parent, not a User-facing Message.
    let (reply, text) = if run.quiet || run.subagent.is_some() {
        (None, None)
    } else {
        let reply = Id::new();
        let text = format!("I could not start my run: {reason}");
        (Some(reply), Some(text))
    };
    let finished = crate::run::finish_run(
        run.bot,
        run.acting,
        run.id,
        RunStatus::Failed,
        reply,
        usage,
        Some(reason.to_owned()),
        run.tainted,
        Some(external_taint),
        false,
    )
    .acting(run.acting);
    let automation = state.read().ok().and_then(|state| state.automation_of(run));
    let pending_approval =
        crate::run::drafts::load_pending_approvals_for_runs(&store.reader(), state, &[run.id])
            .await
            .map_err(BotError::from_store_error)?
            .remove(&run.id);
    let mut drafts = Vec::new();
    if let Some(expired) = state.read().ok().and_then(|state| {
        crate::run::drafts::close_pending_approval_draft_with(
            &state,
            run.id,
            pending_approval.as_ref(),
        )
    }) {
        drafts.push(expired);
    }
    if let Some(expired) = state
        .read()
        .ok()
        .and_then(|state| crate::run::drafts::close_pending_question_draft(&state, run.id))
    {
        drafts.push(expired);
    }
    if let (Some(reply), Some(text)) = (&reply, &text) {
        drafts.push(
            MessageDraft::bot_reply(run.bot, run.acting, run.chat, *reply, text.clone(), run.id)
                .automation(automation)
                .into_draft(),
        );
    }
    // The Run that cannot start is still the Task's binding, so its failure
    drafts.push(finished);
    BotError::append(
        store,
        Id::new(),
        format!("run.fail:{}", run.id),
        drafts,
        None,
    )
    .await?;
    Ok(())
}

/// Records a waiting run as failed because the user denied its action.
///
/// The store publishes the returned events when the append commits.
pub async fn fail_denied_run(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &RunView,
    runs: &RunQueue,
) -> Result<Vec<Event>, BotError> {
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
        let external_taint = state
            .read()
            .ok()
            .and_then(|state| crate::run::auto_review::known_run_external_tainted(&state, run))
            .unwrap_or(true);
        let drafts = vec![crate::run::finish_run(
            run.bot,
            run.acting,
            run.id,
            RunStatus::Failed,
            None,
            neha::usage::Usage::default(),
            Some(error.to_owned()),
            run.tainted,
            Some(external_taint),
            false,
        )];
        let appended = BotError::append(
            store,
            Id::new(),
            format!("quiet.denied:{}", run.id),
            drafts,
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
pub async fn fail_resume(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &RunView,
    runs: &RunQueue,
) -> Result<Vec<Event>, BotError> {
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
pub async fn fail_run(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &RunView,
    text: &str,
    error: &str,
    runs: &RunQueue,
) -> Result<Vec<Event>, BotError> {
    let _gate = runs.gate(run.bot).await;
    fail_run_locked(store, state, run, text, error).await
}

/// Writes a Bot Message and a failed [`EventKind::RunFinished`] naming the
/// stable failure class one Run ended with.
///
/// The store publishes the returned events when the append commits.
pub async fn fail_run_with_code(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &RunView,
    text: &str,
    error: &str,
    error_code: Option<neha::model::RunFailureCode>,
    runs: &RunQueue,
) -> Result<Vec<Event>, BotError> {
    let _gate = runs.gate(run.bot).await;
    fail_run_locked_with_code(store, state, run, text, error, error_code).await
}

/// Records a Run that failed inside its own execution as failed.
///
/// The queue calls this when an executor returned an error instead of an
/// outcome: without an end the Run would stay `Running` until the stale sweep.
/// The Bot's gate is taken before the re-check, so a stop that recorded the
/// end first wins and this writes nothing; otherwise the Run ends as
/// `Failed`, its pending approval and Question expire and every Action it left
/// open records an unknown end in the same batch, and the queue can move on
/// to the work behind it.
pub async fn fail_run_after_error(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &RunView,
    text: &str,
    error: &str,
    runs: &RunQueue,
) -> Result<(), BotError> {
    let _gate = runs.gate(run.bot).await;
    fail_run_locked(store, state, run, text, error)
        .await
        .map(|_| ())
}

/// Writes a failed Run while the caller holds the Bot gate.
///
/// The stale-run sweep uses this to recheck the pump and the record under the
/// same gate that starts a Run, so it cannot fail a Run that just became live.
/// The end persists the taint Hot state reaches and closes the Actions the
/// Run left open with an unknown outcome, the same way a stop ends them.
pub async fn fail_run_locked(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &RunView,
    text: &str,
    error: &str,
) -> Result<Vec<Event>, BotError> {
    fail_run_locked_with_code(store, state, run, text, error, None).await
}

/// Writes a failed Run while the caller holds the Bot gate, naming its stable
/// failure class when the caller knows one.
async fn fail_run_locked_with_code(
    store: &ProjectedStore,
    state: neha_record::state::StateRef<'_>,
    run: &RunView,
    text: &str,
    error: &str,
    error_code: Option<neha::model::RunFailureCode>,
) -> Result<Vec<Event>, BotError> {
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
    let pending_approval =
        crate::run::drafts::load_pending_approvals_for_runs(&store.reader(), state, &[run.id])
            .await
            .map_err(BotError::from_store_error)?
            .remove(&run.id);
    let mut drafts = Vec::new();
    if let Some(expired) = state.read().ok().and_then(|state| {
        crate::run::drafts::close_pending_approval_draft_with(
            &state,
            run.id,
            pending_approval.as_ref(),
        )
    }) {
        drafts.push(expired);
    }
    if let Some(expired) = state
        .read()
        .ok()
        .and_then(|state| crate::run::drafts::close_pending_question_draft(&state, run.id))
    {
        drafts.push(expired);
    }
    // Hot state is the authority for how the Run stands at its end. The
    // caller's view may predate an Action that finished since, and an active
    // Run's own taint is still unknown: its finished Actions decide it here.
    // Evidence Hot cannot decide stays unknown, so a reader fails closed.
    // Every Action the Run left open gets its `unknown` end, as a stop gives
    // it, so the record keeps no started Action without a recorded end.
    let (unfinished, tainted, external_taint) = state
        .read()
        .map(|state| {
            let live = state.runs.get(&run.id).unwrap_or(run);
            (
                crate::run::drafts::unfinished_action_drafts(&state, live),
                crate::run::auto_review::known_run_tainted(&state, live),
                crate::run::auto_review::known_run_external_tainted(&state, live),
            )
        })
        .unwrap_or((Vec::new(), run.tainted, None));
    drafts.extend(unfinished);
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
    // A failed Board Task Run leaves no child lane running: the Task fails in
    // the same transaction, and a Subagent that kept working would be an
    drafts.push(crate::run::finish_run_with_code(
        run.bot,
        run.acting,
        run.id,
        RunStatus::Failed,
        reply,
        usage,
        Some(error.to_owned()),
        error_code,
        tainted,
        Some(external_taint.unwrap_or(true)),
        false,
    ));
    let appended = BotError::append(
        store,
        Id::new(),
        format!("run.fail:{}", run.id),
        drafts,
        None,
    )
    .await?;
    Ok(appended.events)
}

/// Whether a run still holds its Bot, so its events may still be written.
///
/// A run whose end is recorded is finished or stopped: a late reply, failure,
/// or end must not be written after that event.
pub fn run_is_active(state: neha_record::state::StateRef<'_>, run: Id) -> Result<bool, BotError> {
    let state = state.read().map_err(|_| BotError::internal("state lock"))?;

    Ok(state
        .runs
        .get(&run)
        .is_some_and(|run| run.status.is_active()))
}

pub fn known_usage(state: neha_record::state::StateRef<'_>, run: Id) -> neha::usage::Usage {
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
pub fn pinned_access(run: &RunView) -> neha_record::state::AccessView {
    run.access
        .clone()
        .unwrap_or_else(|| neha_record::state::AccessView {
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
/// configured directory is pinned with its source and is not a write root, so
/// it resumes without `cwd_writable`. A record written before the directory
/// marker existed cannot tell whether its directory was a write root the User
/// named for that run, and the daemon has no way to treat a working directory
/// as read-only: such a run fails with a message that asks the User to send it
/// again instead of restoring a write root the old record never authorized.
pub fn resumed_access(
    run: &RunView,
    bot: &BotView,
) -> Result<neha_record::state::AccessView, BotError> {
    let access = if run.started.is_none() {
        neha_record::state::AccessView {
            full_access: bot.full_access,
            grants: bot.grants.clone(),
            read_grants: bot.read_grants.clone(),
            cwd_writable: run.cwd_writable,
            computers: Vec::new(),
        }
    } else {
        pinned_access(run)
    };
    if run.cwd.is_some() && !run.cwd_configured && !access.cwd_writable {
        return Err(BotError::conflict(
            "this run was recorded before Neha marked its directory writable; send the message again",
        ));
    }

    Ok(access)
}

/// Returns the directory a Run works in and whether a historical record pinned
/// it from configuration.
///
/// Only a recorded context counts: an explicit directory the User named for
/// this Run, or a folder a historical record pinned at the start. Without one
/// the Run works in its Bot's folder inside the Computer's Workspace, which the
/// Computer derives at action time; a started Run without a recorded directory
/// therefore stays on its Bot's own folder.
pub fn resolve_run_cwd(run: &RunView) -> (Option<String>, bool) {
    (run.cwd.clone(), run.cwd_configured)
}

/// Returns the access a Run starts with, including every Computer it may use.
///
/// A run that has not started snapshots the Bot's current access on its Home
/// Computer and on each Computer Grant that holds now. The start records that
/// snapshot, so a later change applies to the next run.
pub fn resumed_access_with(
    state: &State,
    run: &RunView,
    bot: &BotView,
) -> Result<neha_record::state::AccessView, BotError> {
    let mut access = resumed_access(run, bot)?;
    if run.started.is_some() {
        // A started Run keeps what it pinned; a record written before the
        // list existed reads the top-level fields for its one Computer.
        return Ok(access);
    }
    let home = run.computer.unwrap_or(bot.computer);
    let mut computers = Vec::new();
    // Only Runs eligible for granted Computers pin them; other Runs stay
    // pinned strictly to their Home Computer.
    let granted = crate::computer_access::eligible_granted_computers(state, run, bot);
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
    use neha::config::LimitsConfig;
    use neha_record::clock::Clock;
    use neha_record::state::{AccessView, ChatView, ConversationView};

    /// A fixed test clock whose sleeps resolve at once.
    struct FixedClock(neha::time::Timestamp);

    impl Clock for FixedClock {
        fn now(&self) -> neha::time::Timestamp {
            self.0
        }

        fn monotonic_now(&self) -> std::time::Instant {
            std::time::Instant::now()
        }

        fn sleep_until(
            &self,
            _at: neha::time::Timestamp,
        ) -> futures_util::future::BoxFuture<'static, ()> {
            Box::pin(async {})
        }

        fn sleep_until_monotonic(
            &self,
            _at: std::time::Instant,
        ) -> futures_util::future::BoxFuture<'static, ()> {
            Box::pin(async {})
        }
    }

    fn run_view() -> RunView {
        serde_json::from_value(json!({
            "id": Id::new(),
            "chat": Id::new(),
            "bot": Id::new(),
            "acting": Id::new(),
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": "running",
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap()
    }

    fn pending(origin: RunOrigin) -> PendingRun {
        let bot = Id::new();
        let chat = Id::new();
        let computer = Id::new();
        let user = Id::new();
        PendingRun {
            subagent: None,
            input: None,
            locale: None,
            run: Id::new(),
            chat: ConversationView::Chat(ChatView {
                id: chat,
                owner: user,
                bot,
                status: neha_record::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
                last_message_preview: None,
            }),
            thread_id: None,
            bot: BotView {
                working_dir: None,
                description: None,
                id: bot,
                owner: user,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer,
                chat,
                starter_prompts: Vec::new(),
                created: neha::time::Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                owner_memory_count: None,
                uses_personal_model: None,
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
            allow_silent: false,
            origin,
            origin_attended: matches!(origin, RunOrigin::User | RunOrigin::BoardTask),
            quiet: false,
            automation_command: None,
            cwd: None,
            cwd_configured: false,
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
                speech: None,
                metadata_unavailable: None,
                field_sources: None,
                pricing: None,
                scope: neha::usage::ProviderScope::Space,
                is_default: true,
                realtime: None,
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
            web_search: Default::default(),
            allowed_origins: Vec::new(),
        }
    }

    #[test]
    fn run_deadline_uses_the_limit_for_each_origin() {
        let started = neha::time::Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
        let clock: Arc<dyn Clock> = Arc::new(FixedClock(started));
        let expiry = Expiry::with_clock(clock, Duration::from_secs(30 * 60));
        for (run_limit, automation_limit, subagent_limit) in [
            (2 * 60 * 60, 60 * 60, 30 * 60),
            (60 * 60, 2 * 60 * 60, 30 * 60),
            (24 * 60 * 60, 60 * 60, 24 * 60 * 60),
        ] {
            let limits = LimitsConfig {
                run_wall_clock: Duration::from_secs(run_limit),
                automation_wall_clock: Duration::from_secs(automation_limit),
                subagent_wall_clock: Duration::from_secs(subagent_limit),
                ..LimitsConfig::default()
            };
            let ordinary =
                run_deadline(&pending(RunOrigin::User), false, &expiry, &limits).unwrap();
            let standing =
                run_deadline(&pending(RunOrigin::Automation), false, &expiry, &limits).unwrap();
            let subagent =
                run_deadline(&pending(RunOrigin::Subagent), false, &expiry, &limits).unwrap();
            let automation_subagent =
                run_deadline(&pending(RunOrigin::Subagent), true, &expiry, &limits).unwrap();

            assert_eq!(
                ordinary.as_microseconds() - started.as_microseconds(),
                i64::try_from(run_limit * 1_000_000).unwrap()
            );
            assert_eq!(
                standing.as_microseconds() - started.as_microseconds(),
                i64::try_from(run_limit.min(automation_limit) * 1_000_000).unwrap()
            );
            assert_eq!(
                subagent.as_microseconds() - started.as_microseconds(),
                i64::try_from(run_limit.min(subagent_limit) * 1_000_000).unwrap()
            );
            assert_eq!(
                automation_subagent.as_microseconds() - started.as_microseconds(),
                i64::try_from(run_limit.min(subagent_limit).min(automation_limit) * 1_000_000)
                    .unwrap()
            );
        }
    }

    #[test]
    fn default_subagent_deadline_is_one_day_and_automation_derived_is_one_hour() {
        let started = neha::time::Timestamp::from_microseconds(1_764_112_704_123_456).unwrap();
        let clock: Arc<dyn Clock> = Arc::new(FixedClock(started));
        let expiry = Expiry::with_clock(clock, Duration::from_secs(30 * 60));
        let limits = LimitsConfig::default();
        let ordinary = run_deadline(&pending(RunOrigin::Subagent), false, &expiry, &limits)
            .expect("the Subagent deadline");
        let automation = run_deadline(&pending(RunOrigin::Subagent), true, &expiry, &limits)
            .expect("the automation-derived Subagent deadline");
        assert_eq!(
            ordinary.as_microseconds() - started.as_microseconds(),
            24 * 60 * 60 * 1_000_000
        );
        assert_eq!(
            automation.as_microseconds() - started.as_microseconds(),
            60 * 60 * 1_000_000
        );
    }

    #[test]
    fn a_group_never_learns_the_acting_members_monthly_model_amounts() {
        let refusal = neha_record::billing::QuotaRefusal::MemberLimitExceeded {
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

    #[test]
    fn a_run_cwd_comes_only_from_a_recorded_context() {
        let mut run = run_view();
        run.started = None;
        run.status = neha_record::state::RunStatus::Queued;
        // A new Run works in its Bot's folder inside the Workspace: neither the
        // Bot nor the Computer resolves a directory for it.
        assert_eq!(resolve_run_cwd(&run), (None, false));
        // The explicit directory the User named for the Run wins.
        run.cwd = Some("/home/ada/named".to_owned());
        assert_eq!(
            resolve_run_cwd(&run),
            (Some("/home/ada/named".to_owned()), false)
        );
        // A historical record pinned a configured directory at the start, so a
        // resumed Run keeps it and resumes without `cwd_writable`.
        run.cwd = Some("/home/ada/recorded".to_owned());
        run.cwd_configured = true;
        assert_eq!(
            resolve_run_cwd(&run),
            (Some("/home/ada/recorded".to_owned()), true)
        );
    }

    /// A Run pins only the directory the User named for it. Changing the
    /// Computer's Workspace or moving the Bot never moves a started Run, and a
    /// Run without a named directory stays on its Bot's folder.
    #[test]
    fn a_started_run_keeps_its_recorded_directory_after_a_workspace_change_or_bot_move() {
        use neha::record::{Author, Event, EventKind, KIND_VERSION};
        use neha::seq::Seq;
        use neha::time::Timestamp;
        use serde_json::json;

        use neha_record::state::{RunStatus, State};

        fn event(
            kind: EventKind,
            author: Author,
            acting: Option<Id>,
            data: serde_json::Value,
            seq: i64,
        ) -> Event {
            Event {
                seq: Seq::from_i64(seq).unwrap(),
                kind,
                version: KIND_VERSION,
                at: Timestamp::UNIX_EPOCH,
                author,
                acting,
                command: Some(Id::new()),
                data,
            }
        }

        fn apply(
            state: &mut State,
            owner: Id,
            kind: EventKind,
            author: Author,
            data: serde_json::Value,
            seq: i64,
        ) {
            let acting = matches!(author, Author::Bot(_)).then_some(owner);
            let event = event(kind, author, acting, data, seq);
            state.apply(&event).unwrap();
        }

        let owner = Id::new();
        let laptop = Id::new();
        let other = Id::new();
        let bot_id = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let next = Id::new();
        let mut state = State::default();
        let user = Author::User(owner);
        let bot = Author::Bot(bot_id);

        apply(
            &mut state,
            owner,
            EventKind::UserJoined,
            user,
            json!({"display_name": "Ada", "is_admin": true}),
            0,
        );
        apply(
            &mut state,
            owner,
            EventKind::ComputerCreated,
            user,
            json!({
                "computer": laptop,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/laptop",
                "name": "Laptop",
                "sharing": "shared",
            }),
            1,
        );
        apply(
            &mut state,
            owner,
            EventKind::ComputerCreated,
            user,
            json!({
                "computer": other,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/other",
                "name": "Other",
                "sharing": "shared",
            }),
            2,
        );
        apply(
            &mut state,
            owner,
            EventKind::BotCreated,
            user,
            json!({
                "bot": bot_id,
                "owner": owner,
                "name": "Scout",
                "computer": laptop,
                "chat": Id::new(),
                "workspace_dir": "Scout",
                // A retired field in a historical record decodes and is ignored.
                "working_dir": "/home/ada/project",
            }),
            3,
        );
        apply(
            &mut state,
            owner,
            EventKind::ChatCreated,
            user,
            json!({"chat": chat, "owner": owner, "bot": bot_id}),
            4,
        );
        let queued = |run: Id| {
            json!({
                "run": run,
                "chat": chat,
                "bot": bot_id,
                "command": Id::new(),
                "message": Id::new(),
            })
        };
        apply(&mut state, owner, EventKind::RunQueued, bot, queued(run), 5);
        apply(
            &mut state,
            owner,
            EventKind::RunQueued,
            bot,
            queued(next),
            6,
        );

        // A Workspace change or a Bot move while queued resolves no directory
        // for the queued Run: its Bot folder follows the Bot to the new machine.
        apply(
            &mut state,
            owner,
            EventKind::ComputerUpdated,
            user,
            json!({
                "computer": laptop,
                "sharing": "shared",
                "workspace": "/tmp/laptop-moved",
            }),
            7,
        );
        apply(
            &mut state,
            owner,
            EventKind::BotMoved,
            user,
            json!({"bot": bot_id, "from": laptop, "to": other}),
            8,
        );
        let run_view = state.runs[&run].clone();
        assert_eq!(resolve_run_cwd(&run_view), (None, false));

        // Start the Run with the directory the User named for it.
        apply(
            &mut state,
            owner,
            EventKind::RunContext,
            bot,
            json!({
                "run": run,
                "working_dir": "/home/ada/named",
                "writable": true,
            }),
            9,
        );
        let (command, message) = (state.runs[&run].command, state.runs[&run].message);
        apply(
            &mut state,
            owner,
            EventKind::RunStarted,
            bot,
            json!({
                "run": run,
                "chat": chat,
                "bot": bot_id,
                "command": command,
                "message": message,
            }),
            10,
        );
        let started = state.runs[&run].clone();
        assert_eq!(started.status, RunStatus::Running);
        assert_eq!(started.cwd.as_deref(), Some("/home/ada/named"));
        assert!(!started.cwd_configured);
        assert_eq!(started.computer, Some(other));

        // A later Workspace change and another Bot move do not move the started
        // Run's recorded directory or Computer.
        apply(
            &mut state,
            owner,
            EventKind::ComputerUpdated,
            user,
            json!({
                "computer": laptop,
                "sharing": "shared",
                "workspace": "/tmp/laptop-later",
            }),
            11,
        );
        apply(
            &mut state,
            owner,
            EventKind::BotMoved,
            user,
            json!({"bot": bot_id, "from": other, "to": laptop}),
            12,
        );
        let started = state.runs[&run].clone();
        assert_eq!(started.cwd.as_deref(), Some("/home/ada/named"));
        assert!(!started.cwd_configured);
        assert_eq!(started.computer, Some(other));
        assert_eq!(
            resolve_run_cwd(&started),
            (Some("/home/ada/named".to_owned()), false)
        );

        // A Run queued after the moves resolves nothing from the new machine's
        // Workspace either.
        let next_view = state.runs[&next].clone();
        assert_eq!(resolve_run_cwd(&next_view), (None, false));
        let bot_view = state.bots[&bot_id].clone();
        assert_eq!(bot_view.working_dir.as_deref(), Some("Scout"));
    }

    #[test]
    fn resumed_access_grants_only_owner_watched_runs_in_solo_owner_containers() {
        use neha::record::{Author, Event, EventKind, KIND_VERSION};
        use neha::seq::Seq;
        use neha::time::Timestamp;

        use neha_record::state::{ReplayState, State};

        fn apply(
            state: &mut ReplayState,
            kind: EventKind,
            author: Author,
            acting: Option<Id>,
            data: serde_json::Value,
            seq: i64,
        ) {
            state
                .apply(&Event {
                    seq: Seq::from_i64(seq).unwrap(),
                    kind,
                    version: KIND_VERSION,
                    at: Timestamp::UNIX_EPOCH,
                    author,
                    acting,
                    command: Some(Id::new()),
                    data,
                })
                .unwrap();
        }

        let (owner, other, home, laptop, bot_id, chat, board, group) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        let user = Author::User(owner);
        let mut state = ReplayState::default();
        apply(
            &mut state,
            EventKind::UserJoined,
            user,
            None,
            json!({"display_name": "Ada", "is_admin": true}),
            0,
        );
        apply(
            &mut state,
            EventKind::UserJoined,
            Author::User(other),
            None,
            json!({"display_name": "Bo", "is_admin": false}),
            1,
        );
        for (computer, name, seq) in [(home, "Home", 2), (laptop, "Laptop", 3)] {
            apply(
                &mut state,
                EventKind::ComputerCreated,
                user,
                None,
                json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "local",
                    "workspace": format!("/tmp/{name}"),
                    "name": name,
                    "sharing": "shared",
                }),
                seq,
            );
        }
        apply(
            &mut state,
            EventKind::BotCreated,
            user,
            None,
            json!({
                "bot": bot_id,
                "owner": owner,
                "name": "Scout",
                "computer": home,
                "chat": chat,
            }),
            4,
        );
        apply(
            &mut state,
            EventKind::ChatCreated,
            user,
            None,
            json!({"chat": chat, "owner": owner, "bot": bot_id}),
            5,
        );
        apply(
            &mut state,
            EventKind::ComputerGrantAdded,
            user,
            None,
            json!({"computer": laptop, "bot": bot_id}),
            6,
        );
        apply(
            &mut state,
            EventKind::BoardCreated,
            user,
            None,
            json!({
                "board": board,
                "owner": owner,
                "name": "Ops",
                "standalone": true,
                "claimants": [],
                "tags": [],
            }),
            7,
        );
        apply(
            &mut state,
            EventKind::BoardGrantSet,
            user,
            None,
            json!({
                "board": board,
                "principal": {"kind": "bot", "id": bot_id},
                "role": "post",
            }),
            8,
        );
        apply(
            &mut state,
            EventKind::GroupCreated,
            user,
            None,
            json!({"group": group, "owner": owner, "name": "Solo"}),
            9,
        );
        let bot_view = state.bots[&bot_id].clone();
        let make_run =
            |state: &mut State, chat: Id, acting: Id, origin: RunOrigin, watched: bool| {
                let mut view = run_view();
                view.bot = bot_id;
                view.acting = acting;
                view.chat = chat;
                view.origin = origin;
                view.origin_attended = watched;
                view.computer = Some(home);
                view.started = None;
                if watched && matches!(origin, RunOrigin::User | RunOrigin::BoardTask) {
                    state.attended_runs.insert(view.id);
                }
                view
            };
        let granted = |state: &State, run: &RunView| -> Vec<Id> {
            resumed_access_with(state, run, &bot_view)
                .unwrap()
                .computers
                .into_iter()
                .map(|entry| entry.computer)
                .collect()
        };

        for origin in [
            RunOrigin::User,
            RunOrigin::BoardTask,
            RunOrigin::SubagentDelivery,
            RunOrigin::ProcessEvent,
        ] {
            let chat_run = make_run(&mut state, chat, owner, origin, true);
            assert_eq!(
                granted(&state, &chat_run),
                vec![home, laptop],
                "watched {origin:?} in the owner's own Chat carries the grant"
            );
            let board_run = make_run(&mut state, board, owner, origin, true);
            assert_eq!(
                granted(&state, &board_run),
                vec![home, laptop],
                "watched {origin:?} in a solo Board carries the grant"
            );
        }
        // Unattended User (Bot handoff), SubagentDelivery, and ProcessEvent
        // runs never carry a Computer Grant.
        for origin in [
            RunOrigin::User,
            RunOrigin::SubagentDelivery,
            RunOrigin::ProcessEvent,
        ] {
            let unattended = make_run(&mut state, chat, owner, origin, false);
            assert_eq!(
                granted(&state, &unattended),
                vec![home],
                "unattended {origin:?} carries no Computer Grant"
            );
        }
        let solo_group_run = make_run(&mut state, group, owner, RunOrigin::User, true);
        assert_eq!(
            granted(&state, &solo_group_run),
            vec![home, laptop],
            "a solo Group carries the owner's grant"
        );
        for origin in [RunOrigin::Automation, RunOrigin::Subagent] {
            let unattended = make_run(&mut state, chat, owner, origin, false);
            assert_eq!(
                granted(&state, &unattended),
                vec![home],
                "{origin:?} never carries a Computer Grant"
            );
        }
        let other_user_run = make_run(&mut state, chat, other, RunOrigin::User, true);
        assert_eq!(
            granted(&state, &other_user_run),
            vec![home],
            "another acting User never carries the owner's grant"
        );

        // Adding a second human to the solo Board or Group removes the grant.
        apply(
            &mut state,
            EventKind::BoardGrantSet,
            user,
            None,
            json!({
                "board": board,
                "principal": {"kind": "user", "id": other},
                "role": "post",
            }),
            10,
        );
        apply(
            &mut state,
            EventKind::GroupGrantSet,
            user,
            None,
            json!({
                "group": group,
                "principal": {"kind": "user", "id": other},
                "role": "post",
            }),
            11,
        );
        for origin in [
            RunOrigin::User,
            RunOrigin::BoardTask,
            RunOrigin::SubagentDelivery,
            RunOrigin::ProcessEvent,
        ] {
            let shared_board_run = make_run(&mut state, board, owner, origin, true);
            assert_eq!(
                granted(&state, &shared_board_run),
                vec![home],
                "{origin:?} in a shared Board carries no grant"
            );
            let shared_group_run = make_run(&mut state, group, owner, origin, true);
            assert_eq!(
                granted(&state, &shared_group_run),
                vec![home],
                "{origin:?} in a shared Group carries no grant"
            );
        }
    }
}
