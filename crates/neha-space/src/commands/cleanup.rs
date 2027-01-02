//! Release execution resources and stop background work after a command commits.

use crate::error::ApiError;
use neha::id::Id;
use neha::record::{Event, EventDraft, EventKind};
use neha_bot::process_events::Cleanup;

use super::{CommandContext, Core, store_error};

/// Signals the end to every execution one stop batch finished, and lets any
/// first-use claim those Runs owned move on.
///
/// The record already holds each end, so the Model request or Action an
/// execution waits on stops instead of holding its lane until the work ends
/// on its own. Besides the Run the User named, a stop ends its live
/// descendants and every claim participant the Board reactor finishes in the
/// same batch, so every `RunFinished` the batch wrote is read.
pub(crate) fn release_ended_executions(
    runs: &neha_bot::run::RunQueue,
    screens: &crate::screens::Screens,
    events: &[Event],
) {
    release_ended_runs(runs, events);
    release_ended_screen_leases(screens, events);
}

/// Releases Run-level screen leases for every `RunFinished` event written in a
/// committed batch.
fn release_ended_screen_leases(screens: &crate::screens::Screens, events: &[Event]) {
    for ended in ended_runs(events) {
        screens.release_run_lease(ended);
    }
}

/// Cancels and releases first-use claims for every `RunFinished` event written
/// in a committed batch directly against a [`neha_bot::run::RunQueue`].
pub(crate) fn release_ended_runs(runs: &neha_bot::run::RunQueue, events: &[Event]) {
    for ended in ended_runs(events) {
        runs.cancel_run(ended);
        runs.note_subagent_settled(ended);
        runs.release_first_use_for_run(ended);
        neha_mcp::forget_session_scope(ended);
    }
}

fn ended_runs(events: &[Event]) -> impl Iterator<Item = Id> + '_ {
    events
        .iter()
        .filter(|event| event.kind == EventKind::RunFinished)
        .filter_map(|event| serde_json::from_value::<Id>(event.data["run"].clone()).ok())
}

pub(super) fn background_cleanup<'a>(context: &'a CommandContext<'_>) -> Cleanup<'a> {
    Cleanup::from_parts(
        context.store().backend(),
        context.secrets(),
        context.links(),
        std::sync::Arc::clone(context.processes()),
    )
    .with_settler(context)
}

/// Ends the background processes a Conversation keeps on Granted Computers.
///
/// A Computer Grant applies only inside the owner's solo container. When a
/// Group or Board gains a second human member or Everyone access, processes
/// that outlived their Run on a granted machine must end at that transition;
/// processes on a Bot's own Home Computer keep running.
pub(crate) async fn stop_granted_computer_background_processes(
    core: &super::Core<'_>,
    cleanup: &Cleanup<'_>,
    conversation: Id,
) {
    let Ok(rows) = core.store.processes().background_processes_all().await else {
        return;
    };
    let rows: Vec<_> = {
        let Ok(state) = core.state.read() else {
            return;
        };
        rows.into_iter()
            .filter(|row| {
                row.chat_id == conversation
                    && state
                        .bots
                        .get(&row.bot_id)
                        .is_some_and(|bot| bot.computer != row.computer_id)
                    && state.has_computer_grant(row.computer_id, row.bot_id)
            })
            .collect()
    };
    cleanup.cascade(rows).await;
}

impl neha_bot::process_events::BoardTaskSettler for CommandContext<'_> {
    fn settle_thread_tasks<'a>(
        &'a self,
        chat: Id,
        thread: Id,
    ) -> futures_util::future::BoxFuture<'a, Result<(), String>> {
        if let Some(deps) = self.run_wake() {
            let deps = std::sync::Arc::clone(deps);
            return Box::pin(async move {
                let completed = crate::board::settle_thread_tasks(&deps.plane.store, chat, thread)
                    .await
                    .map_err(|error| error.to_string())?;
                if completed {
                    tokio::spawn(crate::commands::command_root(async move {
                        if deps.plane.is_closed() {
                            return;
                        }
                        if let Ok(bots) = deps.plane.host.schedule_container(chat).await {
                            for bot in bots {
                                deps.plane.runs.enqueue_deps(&deps, bot);
                            }
                        }
                    }));
                }
                Ok(())
            });
        }
        neha_bot::ports::BotHost::settle_thread_tasks(self.bot_host(), chat, thread)
    }
}

/// The events that end a Run the acting User stops.
///
/// Every action the Run started and never finished gets an `ActionFinished`
/// first, with status `unknown`: a stop can land while an action runs, and
/// the record must not leave a started action without a recorded end. The
/// cancelled `RunFinished` follows them.
///
/// The caller holds the Bot's gate from this read through the append that
/// records these drafts, so the Run's own loop cannot write between them.
pub(crate) async fn stop_end_events(
    context: &Core<'_>,
    run: &neha_record::state::RunView,
) -> Result<Vec<EventDraft>, ApiError> {
    stop_end_events_with_cause(context, run, None).await
}

/// The same stopped-end drafts, naming why the Run was stopped when a User
/// stopped it. Only the User's own Stop passes `Some(UserStop)`; every
/// cascade or deletion passes `None`.
pub(crate) async fn stop_end_events_with_cause(
    context: &Core<'_>,
    run: &neha_record::state::RunView,
    stop_cause: Option<neha::record::RunStopCause>,
) -> Result<Vec<EventDraft>, ApiError> {
    let pending_approval = neha_bot::run::drafts::load_pending_approvals_for_runs(
        &context.store.reader(),
        context.state,
        &[run.id],
    )
    .await
    .map_err(store_error)?
    .remove(&run.id);
    // Resolve the taint from the record before building the end so a stop
    // after a restart keeps an inherited prior-trace taint instead of writing
    // a clean flag from an unresolved Hot scan.
    let taint = neha_bot::run::auto_review::run_taint(context.store, context.state, run.id).await;
    let drafts = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        neha_bot::run::drafts::stop_run_drafts_with_cause_and_taint(
            &state,
            run,
            pending_approval.as_ref(),
            stop_cause,
            taint,
        )
    };

    Ok(drafts)
}
