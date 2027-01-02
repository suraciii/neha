#[cfg(any(test, feature = "test-support"))]
use std::sync::atomic::Ordering;
use std::time::Duration;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, RunOrigin, RunQueued};
use tokio::task::JoinHandle;

use crate::error::BotError;
use crate::ports::{BotDeliveryDecision, BotHost};
use neha_record::state::{RunStatus, RunView};
use neha_record::store::AppendRequest;
use neha_record::store::read::{DeliveryContext, DeliveryContextQuery, PendingDeliveryQuery};

use super::*;

pub(super) struct DeliveryCoordinator {
    /// Whether another reconciliation wake arrived while the current worker
    /// was running.
    pub(super) rerun: bool,
    pub(super) worker: Option<JoinHandle<()>>,
}

impl RunQueue {
    /// Runs Subagent delivery reconciliation through one serialized per-Bot
    /// coordinator so concurrent Main pumps of the same Bot never reconcile
    /// deliveries twice or stall delivery.
    pub fn reconcile_deliveries_for_bot(&self, deps: &RunDeps, bot: Id) {
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        if !deps
            .plane
            .state
            .read()
            .is_ok_and(|state| Self::bot_has_live_state(&state, bot))
        {
            return;
        }
        let mut deliveries = self.deliveries.lock().expect("delivery coordinator lock");
        if *self.stop.borrow() || deps.is_closed() || self.draining() {
            return;
        }
        let entry = deliveries
            .entry(bot)
            .or_insert_with(|| DeliveryCoordinator {
                rerun: false,
                worker: None,
            });
        if entry
            .worker
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            entry.rerun = true;
            return;
        }
        entry.rerun = false;
        let deps = deps.clone();
        entry.worker = Some(tokio::spawn(async move {
            neha_record::locks::pump_root(async move {
                loop {
                    if *deps.plane.runs.stop.borrow()
                        || deps.is_closed()
                        || deps.plane.runs.draining()
                    {
                        break;
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    deps.plane
                        .runs
                        .reconcile_passes
                        .fetch_add(1, Ordering::SeqCst);
                    if let Err(error) = reconcile_deliveries(&deps, bot).await {
                        tracing::warn!(
                            target: "neha::runs",
                            event = "subagent.deliveries.reconcile",
                            bot_id = %bot,
                            error = %error,
                            "a finished Subagent could not be reconciled"
                        );
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    deps.plane
                        .runs
                        .reconcile_finished
                        .fetch_add(1, Ordering::SeqCst);

                    let should_rerun = {
                        let Ok(mut deliveries) = deps.plane.runs.deliveries.lock() else {
                            break;
                        };
                        if let Some(coord) = deliveries.get_mut(&bot)
                            && coord.rerun
                            && !*deps.plane.runs.stop.borrow()
                            && !deps.is_closed()
                            && !deps.plane.runs.draining()
                        {
                            coord.rerun = false;
                            true
                        } else {
                            deliveries.remove(&bot);
                            false
                        }
                    };
                    if !should_rerun {
                        break;
                    }
                }
            })
            .await;
        }));
    }
}

/// Decides once whether one ending Run must leave its active claim open for
/// pending child work.
///
/// A Subagent Run itself never defers a claim. For a main Run, the host
/// decides under the Bot's gate whether any active child or undelivered child
/// result belonging to that Run's claim remains pending.
pub async fn subagents_pending(
    state: neha_record::state::StateRef<'_>,
    host: &dyn BotHost,
    run: Id,
) -> Result<bool, BotError> {
    {
        let state = state.read().map_err(|_| BotError::internal("state lock"))?;
        let Some(view) = state.runs.get(&run) else {
            return Ok(false);
        };
        if view.subagent.is_some() {
            return Ok(false);
        }
    }
    host.has_pending_claim_work(run).await
}

/// Queues one delivery Run for a finished Subagent.
///
/// A main Run already working the same Conversation reads the finished
/// Subagent at its next step, so no second Run is queued. Otherwise one
/// `SubagentDelivery` Run wakes the parent once, and the next finished
/// Subagent joins it instead of starting another.
///
/// The pump calls this on every main-lane pass; a crash between a child's end
/// and its delivery append is healed by the next start's wake.
pub(super) async fn reconcile_deliveries(deps: &RunDeps, bot: Id) -> Result<(), BotError> {
    let candidates = load_waking_delivery_candidates(deps, bot).await?;
    for child in waking_deliveries(candidates) {
        enqueue_delivery_inner(deps, bot, &child, false).await?;
    }
    Ok(())
}

/// Loads all terminal, undelivered, non-cancelled Subagent Runs of `bot`
/// whose container and Bot are still alive.
pub(super) async fn load_waking_delivery_candidates(
    deps: &RunDeps,
    bot: Id,
) -> Result<Vec<(RunView, Option<Id>)>, BotError> {
    let children = deps
        .plane
        .store
        .reader()
        .pending_deliveries(PendingDeliveryQuery {
            bot,
            chat: None,
            acting: None,
            cancelled: false,
        })
        .await
        .map_err(BotError::from_store_error)?;
    let mut candidates = Vec::new();
    for child in children {
        // Prefer Hot if resident; terminal Subagent Runs leave Hot on eviction
        // and keep their projected row while their Bot and Conversation exist.
        let (child, thread) = {
            let state = deps
                .plane
                .state
                .read()
                .map_err(|_| BotError::internal("state lock"))?;
            let child = match state.runs.get(&child.id) {
                Some(hot) => hot.clone(),
                None => {
                    // Historical deliveries require their original container to survive.
                    if !state.bots.contains_key(&child.bot)
                        || neha_record::state::StateAccess::container_kind(&*state, child.chat)
                            .is_none()
                    {
                        continue;
                    }
                    child
                }
            };
            if child.bot != bot
                || child.subagent.is_none()
                || child.delivered
                || !child.status.is_terminal()
            {
                continue;
            }
            if child.status == RunStatus::Cancelled {
                continue;
            }
            let thread = state.run_thread_id(&child);
            (child, thread)
        };
        candidates.push((child, thread));
    }
    Ok(candidates)
}

/// Returns whether `child`'s `(bot, chat, acting, thread)` scope should pause
/// briefly before queuing a parent wake: `true` only when no parent/delivery
/// Run is already active in that scope and a sibling Subagent is actively
/// `Running` or `Queued` (excluding `Waiting` siblings blocked on humans).
pub(super) fn should_wait_for_delivery_batch(deps: &RunDeps, bot: Id, child: &RunView) -> bool {
    let Ok(state) = deps.plane.state.read() else {
        return false;
    };
    state_should_wait_for_delivery_batch(&state, bot, child)
}

pub(super) fn state_should_wait_for_delivery_batch(
    state: &neha_record::state::State,
    bot: Id,
    child: &RunView,
) -> bool {
    let thread = state.run_thread_id(child);
    let mut has_active_sibling = false;
    for other in state.runs.values() {
        if other.id == child.id
            || other.bot != bot
            || other.chat != child.chat
            || other.acting != child.acting
            || state.run_thread_id(other) != thread
        {
            continue;
        }
        if other.subagent.is_none() && other.status.is_active() {
            // A parent or delivery Run is already active/queued in this scope
            // and will read this finished child without needing a new wake.
            return false;
        }
        if other.subagent.is_some()
            && matches!(other.status, RunStatus::Running | RunStatus::Queued)
        {
            has_active_sibling = true;
        }
    }
    has_active_sibling
}

/// Waits up to `window` for active sibling Subagents in `child`'s Thread to
/// finish so their results batch into one parent wake, returning early as soon
/// as no active sibling remains (or a sibling pauses on human input, or a
/// parent/delivery Run starts) and returning `false` immediately on stop/drain.
pub(super) async fn wait_for_delivery_batch(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
    window: Duration,
) -> bool {
    let mut stop = deps.plane.runs.stop.subscribe();
    let mut drain = deps.plane.runs.drain.subscribe();
    if *stop.borrow() || *drain.borrow() || deps.is_closed() {
        return false;
    }
    let mut events = deps.plane.events.subscribe();
    if !should_wait_for_delivery_batch(deps, bot, child) {
        return true;
    }
    let mut deadline = deps.plane.clock().sleep(window);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => {
                if *stop.borrow() {
                    return false;
                }
            }
            _ = drain.changed() => {
                if *drain.borrow() {
                    return false;
                }
            }
            _ = &mut deadline => return true,
            event = events.recv() => {
                match event {
                    Ok(event)
                        if matches!(
                            event.kind,
                            EventKind::RunFinished
                                | EventKind::RunWaiting
                                | EventKind::ApprovalRequested
                                | EventKind::QuestionRequested
                                | EventKind::VaultRequested
                                | EventKind::RunQueued
                                | EventKind::RunStarted
                        ) =>
                    {
                        if !should_wait_for_delivery_batch(deps, bot, child) {
                            return true;
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if !should_wait_for_delivery_batch(deps, bot, child) {
                            return true;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return true,
                }
            }
        }
    }
}

/// Returns the children that can wake a delivery.
///
/// A stopped child carries no result. The queue asks the claim about each
/// remaining child instead of letting the first child of a scope stand for the
/// whole scope: a stale result of an earlier claim must not suppress the result
/// of the claim that lives now.
pub(super) fn waking_deliveries(
    children: impl IntoIterator<Item = (RunView, Option<Id>)>,
) -> Vec<RunView> {
    children
        .into_iter()
        .filter(|(child, _)| {
            !child.delivered && child.status.is_terminal() && child.status != RunStatus::Cancelled
        })
        .map(|(child, _)| child)
        .collect()
}

pub(super) async fn load_delivery_child_raw(
    deps: &RunDeps,
    run_id: Id,
) -> Result<Option<(RunView, bool)>, BotError> {
    if let Some(hot) = deps
        .plane
        .state
        .read()
        .map_err(|_| BotError::internal("state lock"))?
        .runs
        .get(&run_id)
        .cloned()
    {
        return Ok(Some((hot, true)));
    }
    Ok(deps
        .plane
        .store
        .reader()
        .run_by_id(run_id)
        .await
        .map_err(BotError::from_store_error)?
        .map(|cold| (cold, false)))
}

pub(super) async fn load_delivery_child(
    deps: &RunDeps,
    run_id: Id,
) -> Result<Option<(RunView, bool)>, BotError> {
    let Some((run, from_hot)) = load_delivery_child_raw(deps, run_id).await? else {
        return Ok(None);
    };
    let state = deps
        .plane
        .state
        .read()
        .map_err(|_| BotError::internal("state lock"))?;
    // A delivery targets only a live, unarchived Container whose Bot still exists.
    if !state.bots.contains_key(&run.bot)
        || neha_record::state::StateAccess::container_kind(&*state, run.chat).is_none()
        || neha_record::state::StateAccess::container_archived(&*state, run.chat)
    {
        return Ok(None);
    }
    Ok(Some((run, from_hot)))
}

/// Enqueues a delivery Run for one finished Subagent through the real
/// production delivery path.
#[cfg(any(test, feature = "test-support"))]
pub async fn enqueue_delivery_for_test(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
) -> Result<(), BotError> {
    enqueue_delivery(deps, bot, child).await
}

pub(super) async fn read_queued_origin_automation(
    deps: &RunDeps,
    run_id: Id,
    queued_seq: neha::seq::Seq,
) -> Result<Option<Id>, BotError> {
    deps.plane
        .store
        .reader()
        .run_origin_automation(run_id, queued_seq)
        .await
        .map_err(BotError::from_store_error)
}

pub(super) async fn resolve_delivery_origin_automation(
    deps: &RunDeps,
    carried: Option<Id>,
    current: &RunView,
    current_from_hot: bool,
    parent_run: Option<(&RunView, bool)>,
) -> Result<Option<Id>, BotError> {
    let mut work = carried.or(current.origin_automation);
    if work.is_none() && !current_from_hot {
        work = read_queued_origin_automation(deps, current.id, current.seq).await?;
    }
    if work.is_none()
        && let Some((parent_run, parent_from_hot)) = parent_run
    {
        work = parent_run.origin_automation.or_else(|| {
            (parent_run.origin == RunOrigin::Automation && !parent_run.quiet)
                .then_some(parent_run.automation)
                .flatten()
        });
        if work.is_none()
            && !parent_from_hot
            && matches!(
                parent_run.origin,
                RunOrigin::Subagent | RunOrigin::SubagentDelivery
            )
        {
            work = read_queued_origin_automation(deps, parent_run.id, parent_run.seq).await?;
        }
    }
    Ok(work.filter(|work| {
        deps.plane.state.read().ok().is_some_and(|state| {
            state.automation.get(work).is_some_and(|view| {
                matches!(view.trigger, neha::record::AutomationTrigger::Schedule(_))
                    && view.bot == current.bot
                    && view.conversation == current.chat
            })
        })
    }))
}

pub(super) async fn enqueue_delivery(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
) -> Result<(), BotError> {
    enqueue_delivery_inner(deps, bot, child, true).await
}

pub(super) async fn enqueue_delivery_inner(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
    allow_batch_wait: bool,
) -> Result<(), BotError> {
    let carried_origin_automation = child.origin_automation;
    let carried_session_time_zone = child.session_time_zone.clone();
    // The pump selected this Run before it worked it, so its local view still
    // says what it said then. The record holds how it ended.
    let Some((child, _)) = load_delivery_child_raw(deps, child.id).await? else {
        return Ok(());
    };
    let carried_origin_automation = carried_origin_automation.or(child.origin_automation);
    let child = &child;
    if child.subagent.is_none() || !child.status.is_terminal() {
        return Ok(());
    }
    // A child end frees a concurrency slot even when no delivery Run is
    // created (parent working, cancelled child, archived/deleted container, or
    // exhausted budget). Wake the lanes waiting on that slot before any early
    // return below.
    deps.plane
        .runs
        .wake_queued_subagents(deps, bot, child.subagent);
    // When parallel sibling Subagents are actively running or queued in the
    // same Thread (and no parent/delivery Run is already active), pause
    // briefly before acquiring the Bot gate so siblings finishing within the
    // window coalesce into one parent delivery wake. Reconciliation sweeps
    // pass `allow_batch_wait = false` so they never head-of-line block.
    let batch_window = deps.plane.runs.delivery_batch_window();
    if allow_batch_wait
        && child.status != RunStatus::Cancelled
        && !batch_window.is_zero()
        && should_wait_for_delivery_batch(deps, bot, child)
        && !wait_for_delivery_batch(deps, bot, child, batch_window).await
    {
        return Ok(());
    }
    let _admit = deps.plane.runs.admit(bot).await;
    let _gate = deps.plane.runs.gate(bot).await;
    let Some((current, current_from_hot)) = load_delivery_child(deps, child.id).await? else {
        return Ok(());
    };
    // The host owns the decision for an exclusive lane on the Thread; an
    // ordinary Chat or Group Thread keeps the queue's own rule. The decision
    // is asked under the Bot's gate, so the record it reads cannot move before
    // the write below.
    let parent = match deps.plane.host.delivery_decision(bot, &current).await? {
        BotDeliveryDecision::Wait => return Ok(()),
        BotDeliveryDecision::Settled { chat } => {
            drop(_gate);
            drop(_admit);
            schedule_after_settlement(deps, bot, chat).await;
            return Ok(());
        }
        BotDeliveryDecision::Continue { parent } => Some(parent),
        BotDeliveryDecision::Ordinary { excluded_runs } => {
            let context = delivery_context(deps, bot, &current, true).await?;
            let needs = {
                let state = deps
                    .plane
                    .state
                    .read()
                    .map_err(|_| BotError::internal("state lock"))?;
                delivery_needed(&state, bot, &current, &context.active_runs, &excluded_runs)
            };
            if !needs {
                // A Run that already reads the Thread consumes it; a stopped
                // child carries no result.
                return Ok(());
            }
            // A Chat or Group Thread delivers automatically only so many
            // times between two User Messages.
            if delivery_budget_exhausted(&context, deps) {
                let (thread, deliverable) = {
                    let state = deps
                        .plane
                        .state
                        .read()
                        .map_err(|_| BotError::internal("state lock"))?;
                    let thread = neha_record::state::StateAccess::is_threaded_container(
                        &*state,
                        current.chat,
                    )
                    .then(|| state.run_thread(&current));
                    let deliverable = current.status.is_terminal()
                        && current.status != RunStatus::Cancelled
                        && !current.delivered
                        && delivery_needed(
                            &state,
                            bot,
                            &current,
                            &context.active_runs,
                            &excluded_runs,
                        );
                    (thread, deliverable)
                };
                tracing::warn!(
                    target: "neha::runs",
                    event = "subagent.delivery.budget_exhausted",
                    bot = %bot,
                    chat = %current.chat,
                    thread = ?thread,
                    child_run = %current.id,
                    "the automatic follow-up budget is exhausted; the finished result stays undelivered"
                );
                if let Some(thread) = thread
                    && deliverable
                    && let Err(error) =
                        record_delivery_budget_notice(deps, bot, &current, thread).await
                {
                    tracing::warn!(
                        target: "neha::runs",
                        event = "subagent.delivery.budget_notice.fail",
                        bot = %bot,
                        chat = %current.chat,
                        thread = %thread,
                        child_run = %current.id,
                        %error,
                        "could not record the delivery budget notice"
                    );
                }
                return Ok(());
            }
            None
        }
    };
    let origin_parent_run = match current.subagent_parent {
        Some(origin_parent) => load_delivery_child_raw(deps, origin_parent).await?,
        None => None,
    };
    // A background process wake must never spawn a Subagent, and any legacy
    // in-flight Subagent started by one before upgrade must never wake an
    // ordinary delivery anchored on the conversation's User message.
    if parent.is_none()
        && origin_parent_run
            .as_ref()
            .is_some_and(|(origin_parent, _)| origin_parent.origin == RunOrigin::ProcessEvent)
    {
        return Ok(());
    }
    let run = Id::new();
    // A delivery answers for the Run that spawned the finished Subagent, so
    // it keeps the locale that Run read; the child inherited the same one.
    let locale = origin_parent_run
        .as_ref()
        .and_then(|(parent, _)| parent.locale.clone())
        .or_else(|| current.locale.clone());
    // The delivery answers for the Run that spawned the finished Subagent, so
    // it keeps that Run's session time zone (or the finished child's, which
    // inherited it) so history time notes do not flip to UTC.
    let session_time_zone = origin_parent_run
        .as_ref()
        .and_then(|(parent, _)| parent.session_time_zone.clone())
        .or_else(|| current.session_time_zone.clone())
        .or_else(|| carried_session_time_zone.clone());
    // An ordinary delivery inherits the Schedule its finished child came
    // from across single or chained Subagent hops, even after both the child
    // and its parent left Hot state.
    let origin_automation = if parent.is_some() {
        None
    } else {
        resolve_delivery_origin_automation(
            deps,
            carried_origin_automation,
            &current,
            current_from_hot,
            origin_parent_run
                .as_ref()
                .map(|(parent, from_hot)| (parent, *from_hot)),
        )
        .await?
    };
    let data = RunQueued {
        run,
        chat: current.chat,
        bot,
        command: run,
        message: current.message,
        settles_command: false,
        allow_silent: true,
        origin: RunOrigin::SubagentDelivery,
        automation: None,
        origin_automation,
        quiet: false,
        automation_command: None,
        automation_interval: None,
        automation_generation: None,
        automation_scheduled_at: None,
        automation_manual: false,
        automation_instruction: None,
        session_time_zone,
        locale,
        subagent: None,
        subagent_title: None,
        // A Board Task's delivery continues the binding Run it was queued for:
        // the record's claim chain follows this link. An ordinary delivery
        // continues nothing, so its field stays empty.
        subagent_parent: parent,
        input: None,
        external_taint: None,
    };
    let data = serde_json::to_value(data).map_err(|error| BotError::internal(error.to_string()))?;
    let draft =
        EventDraft::new(EventKind::RunQueued, Author::Bot(bot), data).acting(current.acting);
    // The commit reactor binds the Task to this Run in the same transaction,
    // so the Task and the Run that settles it never disagree.
    deps.plane
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("subagent.delivery:{run}"),
            vec![draft],
        ))
        .await
        .map_err(|error| BotError::internal(error.to_string()))?;
    deps.plane
        .runs
        .wake_main(deps, bot, current.chat, current.thread_id);
    deps.plane.runs.wake_queued_subagents(deps, bot, None);
    Ok(())
}

/// Reads the Runs and cursors one ordinary delivery decides with from the
/// projection.
///
/// The caller holds the Bot's gate and re-reads the child from Hot before it
/// asks, and the anchor Message's current row decides the Thread, so a Run
/// queued before its Message existed still follows the Thread that Message
/// joined later.
pub(super) async fn delivery_context(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
    include_budget: bool,
) -> Result<DeliveryContext, BotError> {
    let thread = {
        let state = deps
            .plane
            .state
            .read()
            .map_err(|_| BotError::internal("state lock"))?;
        state.run_thread_id(child)
    };
    deps.plane
        .store
        .reader()
        .delivery_context(DeliveryContextQuery {
            bot,
            chat: child.chat,
            acting: child.acting,
            thread,
            since: None,
            include_budget,
            // A Chat or Group delivery spends the Thread's budget; the claim
            // filter belongs to the Board Task caller.
            claim_deliveries_only: false,
        })
        .await
        .map_err(BotError::from_store_error)
}

/// Whether this Conversation has used its automatic wake-ups since the last
/// User Message.
///
/// The budget counts the delivery Runs recorded after the Thread's latest
/// human cursor. The cursor log keeps a repeated Message ID's earlier writes,
/// so a later rewrite cannot hide the User Message the budget resets on.
pub(super) fn delivery_budget_exhausted(context: &DeliveryContext, deps: &RunDeps) -> bool {
    context.deliveries_since_user >= u64::from(deps.plane.automation.limits.max_subagent_deliveries)
}

/// The plain Bot note one Thread receives when a finished result cannot be
/// delivered because the automatic follow-up budget is spent.
const DELIVERY_BUDGET_NOTICE: &str = "A result is waiting to be read, but this thread reached its automatic follow-up limit. Send a message to continue.";

/// Records one idempotent Bot note in `thread` for a budget-exhausted child.
///
/// The deterministic command and Message ids make repeated reconciliation
/// passes converge on one note instead of posting again.
async fn record_delivery_budget_notice(
    deps: &RunDeps,
    bot: Id,
    child: &RunView,
    thread: Id,
) -> Result<(), BotError> {
    let message = Id::from_deterministic(
        0,
        &[b"delivery-budget-notice", child.id.as_uuid().as_bytes()],
    );
    let command = Id::from_deterministic(
        0,
        &[
            b"delivery-budget-notice-command",
            child.id.as_uuid().as_bytes(),
        ],
    );
    let data = serde_json::json!({
        "message": message,
        "chat": child.chat,
        "text": DELIVERY_BUDGET_NOTICE,
        "reply_to": thread,
    });
    let draft =
        EventDraft::new(EventKind::MessageAdded, Author::Bot(bot), data).acting(child.acting);
    deps.plane
        .store
        .append(AppendRequest::new(
            command,
            format!("subagent.delivery.budget_notice:{}", child.id),
            vec![draft],
        ))
        .await
        .map_err(|error| BotError::internal(error.to_string()))?;
    Ok(())
}

/// Reconciles suppressed Subagent deliveries, wakes other queued Main lanes
/// waiting on the Bot's concurrency cap, and offers Ready Board Tasks once a
/// Main Run settles, waits, fails before starting, or is skipped.
pub(super) async fn settle_main_lane(deps: &RunDeps, bot: Id, chat: Id, thread: Option<Id>) {
    deps.plane.runs.reconcile_deliveries_for_bot(deps, bot);
    deps.plane
        .runs
        .wake_queued_mains(deps, bot, Some((chat, thread)));
    schedule_after_settlement(deps, bot, chat).await;
}

/// Claims the ready Tasks one settlement unlocks, once its gate is released.
///
/// A threaded container may have Tasks whose dependency just completed and can
/// now be claimed by any eligible Bot. The settling Bot itself may also still
/// have free concurrency slots for other containers (or may have just finished
/// a Chat Run), so we always offer it the Ready Tasks it may claim across open
/// containers; `schedule_for_bot` returns early when the Bot is at its limit.
pub(super) async fn schedule_after_settlement(deps: &RunDeps, bot: Id, chat: Id) {
    // Tasks share the Thread index across Groups and standalone Boards.
    let threaded =
        deps.plane.state.read().is_ok_and(|state| {
            neha_record::state::StateAccess::is_threaded_container(&*state, chat)
        });
    if threaded {
        match deps.plane.host.schedule_container(chat).await {
            Ok(queued) => {
                for queued_bot in queued {
                    deps.plane.runs.enqueue_deps(deps, queued_bot);
                }
            }
            Err(error) => tracing::warn!(
                target: "neha::runs",
                event = "board.schedule.fail",
                chat_id = %chat,
                error = %error,
                "the Board scheduler could not claim a ready Task"
            ),
        }
    }
    // `schedule_for_bot` returns early when `bot` is already at
    // `max_concurrent_runs_per_bot`, so always offer remaining slots across
    // other containers even if `chat` claimed one Task for `bot`.
    schedule_for_idle_bot(deps, bot).await;
}

/// Offers one Bot whose Main lane went idle the Ready Tasks it may claim.
pub(super) async fn schedule_for_idle_bot(deps: &RunDeps, bot: Id) {
    match deps.plane.host.schedule_for_bot(bot).await {
        Ok(queued) => {
            for bot in queued {
                deps.plane.runs.enqueue_deps(deps, bot);
            }
        }
        Err(error) => tracing::warn!(
            target: "neha::runs",
            event = "board.schedule.fail",
            bot_id = %bot,
            error = %error,
            "the Board scheduler could not offer an idle Bot its ready Tasks"
        ),
    }
}

/// Whether a delivery Run should wake the parent for this finished Subagent.
///
/// The projection narrows `active_runs` to `(bot, chat, thread, acting)` active
/// main Runs; Hot stays the authority for each candidate's live status, origin,
/// and anchor Message Thread. Any Run ID in `excluded_runs` belongs to an
/// exclusive lane on the same Thread (such as a live claim chain) and must not
/// suppress an ordinary Subagent's delivery.
pub(super) fn delivery_needed(
    state: &neha_record::state::State,
    bot: Id,
    child: &RunView,
    active_runs: &[Id],
    excluded_runs: &[Id],
) -> bool {
    if child.delivered {
        return false;
    }
    // A stopped Subagent carries no result worth waking its parent for.
    if child.status == RunStatus::Cancelled {
        return false;
    }
    let thread = state.run_thread_id(child);
    let may_read = |run: &neha_record::state::RunView| -> bool {
        run.subagent.is_none() && !excluded_runs.contains(&run.id)
    };
    let working = active_runs.iter().any(|id| {
        state.runs.get(id).is_some_and(|run| {
            run.bot == bot
                && run.chat == child.chat
                && run.acting == child.acting
                && run.status == RunStatus::Running
                && state.run_thread_id(run) == thread
                && may_read(run)
        })
    });
    let queued = active_runs.iter().any(|id| {
        state.runs.get(id).is_some_and(|run| {
            run.origin == RunOrigin::SubagentDelivery
                && run.bot == bot
                && run.chat == child.chat
                && run.acting == child.acting
                && run.status.is_active()
                && run.status != RunStatus::Waiting
                && state.run_thread_id(run) == thread
                && may_read(run)
        })
    });
    // A User Run already queued behind the parent reads the finished child
    // when it starts; a separate delivery Run would only duplicate it. Runs
    // listed in `excluded_runs` belong to a separate lane and never suppress
    // an ordinary result.
    let user_queued = active_runs.iter().any(|id| {
        state.runs.get(id).is_some_and(|run| {
            run.origin == RunOrigin::User
                && run.bot == bot
                && run.chat == child.chat
                && run.acting == child.acting
                && run.status == RunStatus::Queued
                && state.run_thread_id(run) == thread
                && may_read(run)
        })
    });
    !working && !queued && !user_queued
}

/// Resumes the runs whose wait for control ended because their screen was
/// already free, and wakes the Bot when the record holds its resume.
///
/// The run may wait again on a later action. A screen that was given back
/// while the wait was recorded resumes the run instead of stranding it. The
/// screen control owns the settlement; the pump only wakes what it settled.
pub(super) async fn resume_if_free(deps: &RunDeps, run: Id) {
    for bot in deps.plane.host.resume_if_free(run).await {
        deps.plane.runs.enqueue_deps(deps, bot);
    }
}
