//! Resuming and recovering a Run after a wait or an interruption.
//!
//! The record holds everything a Run needs to continue: the reply, the call
//! identifiers, and the actions that finished. Planning is a pure read of the
//! record ([`prepare_resume`] and [`prepare_recovery`]); the execution itself
//! is [`super::execution`]'s.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use neha::id::Id;
#[cfg(test)]
use neha::record::ActionStatus as RecordedActionStatus;
use neha::record::Event;
use neha_computer::Picture;
use neha_loop::Resume;

use crate::blobs::Blobs;
use crate::commands::plane::CommandPlane;
use crate::commands::store_error;
use crate::computer_link::ComputerLinks;
use crate::error::ApiError;
use crate::local::LocalPluginRoot;
use crate::secrets::Secrets;
use crate::state::State;
use crate::state::waits::ResumeKind;
use crate::store::ProjectedStore;
#[cfg(test)]
use crate::store::read::HistoryRequest;
use crate::store::read::HistorySnapshot;
use neha::diagnostics::scrub_error;
#[cfg(test)]
use neha_bot::run::PendingRun;
use neha_bot::run::RunDeps;
#[cfg(test)]
use neha_bot::run::record_recovered_action as record_recovered_action_with;
use neha_bot::run::{
    ContinuePlan, Finished, McpCatalog, RecoveryInput, RecoveryPlan, RunQueue, fail_resume,
    fail_run, finish_recovered_final, history_messages_from_snapshot, load_history_snapshot,
    load_resume_continuation, prepare_recovery_snapshot, replay_pictures, restore_loaded_tools,
    resume_pending_with_billing, screens_offered, subagent_history_from_snapshot,
};
#[cfg(test)]
use neha_bot::run::{plan_recovery, plan_resume};

use super::execution::{FinishInput, finish_quiet_run, finish_run_with, offered_tools};
#[cfg(test)]
use neha_bot::run::redaction::Scrubbed;

/// Continues a run ready to resume after a settled wait (Approval, Question,
/// Credential request, or screen control) or crash recovery.
///
/// The reply, the call identifiers, and the completed actions come from the
/// record, so the Model continues where it stopped and no recorded action runs
/// again. A structure the record cannot resume fails the run instead of
/// guessing.
pub(crate) async fn resume_run(
    plane: &CommandPlane,
    deps: &RunDeps,
    run: &crate::state::RunView,
    recovered_at_takeover: bool,
) -> Result<Finished, ApiError> {
    let store: &ProjectedStore = plane.store.as_ref();
    let state: crate::state::StateRef<'_> = &plane.state;
    let blobs: &Blobs = &plane.blobs;
    let blobs_port: &dyn neha_bot::ports::BotBlobPort = deps.plane.blobs.as_ref();
    let picture_computer: &dyn neha_bot::ports::BotComputerPort = deps.plane.computer.as_ref();
    let local_plugins: Option<&LocalPluginRoot> = plane.local_plugins.as_ref();
    let instructions_only: bool = plane.config.skills.instructions_only;
    let secrets: &Secrets = &plane.secrets;
    let _events: &tokio::sync::broadcast::Sender<Event> = &plane.events;
    let links: &ComputerLinks = &plane.links;
    let locks: &crate::commands::Locks = &plane.locks;
    let runs: &RunQueue = &plane.runs;
    let solo_local = plane.solo_local();
    if !plane.delegated_member_active(run.acting).await? {
        return Err(ApiError::forbidden(
            "the acting User is no longer a Member of this Space",
        ));
    }
    let owner = state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .bots
        .get(&run.bot)
        .map(|bot| bot.owner);
    if let Some(owner) = owner.filter(|owner| *owner != run.acting)
        && !plane.delegated_member_active(owner).await?
    {
        return Err(ApiError::forbidden(
            "the Bot owner's Account is disabled or has left the Space",
        ));
    }
    if run.quiet {
        let record = store.record();
        let pending = match resume_pending_with_billing(
            Some(record.as_ref()),
            state,
            deps.model.as_ref(),
            deps.plane.quota.as_ref(),
            deps.plane.expiry.clock().now(),
            run,
        )
        .await
        {
            Ok(pending) => pending,
            // A quiet check that cannot resume (a drained Computer, an
            // exhausted credit, or a Model it can no longer resolve) ends as a
            // failed Run. Letting the error leave this pump would stop the
            // Watcher for good and strand every later trigger behind it.
            Err(error) => {
                let events = fail_run(
                    store,
                    state,
                    run,
                    &format!("I could not continue my run: {error}"),
                    &error.to_string(),
                    runs,
                )
                .await?;
                return Ok(Finished::Completed(events));
            }
        };
        return finish_quiet_run(plane, deps, pending).await;
    }
    let latest_approval = store
        .reader()
        .latest_approvals_for_runs(&[run.id])
        .await
        .map_err(store_error)?
        .remove(&run.id);
    let vault_requests = store
        .reader()
        .vault_requests_for_run(run.id)
        .await
        .map_err(store_error)?;
    let resume_kind = {
        let state = state.read().map_err(|_| ApiError::internal("state lock"))?;
        crate::state::waits::classify_resume_with(
            &state,
            run,
            latest_approval.as_ref(),
            &vault_requests,
        )
    };
    if matches!(resume_kind, Some(ResumeKind::Resumable(_))) {
        // The run's Model is resolved once, before its tools are chosen: the
        // offer and the adapter must name the same Model.
        let pending = {
            let _commit = locks.provider_commit().await;
            let record = store.record();
            resume_pending_with_billing(
                Some(record.as_ref()),
                state,
                deps.model.as_ref(),
                deps.plane.quota.as_ref(),
                deps.plane.expiry.clock().now(),
                run,
            )
            .await
        };
        let pending = match pending {
            Ok(pending) => pending,
            Err(error) => {
                let events = fail_run(
                    store,
                    state,
                    run,
                    &format!("I could not continue my run: {error}"),
                    &error.to_string(),
                    runs,
                )
                .await?;
                return Ok(Finished::Completed(events));
            }
        };
        let deployment_oauth_clients =
            super::execution::deployment_oauth_clients_for_run(plane, run.bot, run.acting).await?;
        let screens_for_run = screens_offered(state, &pending, links);
        let mut offered = offered_tools(
            state,
            local_plugins,
            store,
            blobs,
            plane.config.policy.security.clone(),
            &plane.oauth,
            &deployment_oauth_clients,
            secrets,
            run.bot,
            run.acting,
            instructions_only,
            solo_local,
            screens_for_run,
            Some(run.chat),
            Some(run.id),
            Some(links),
            super::execution::existing_run_token(plane, run.id).as_deref(),
        )
        .await;
        super::execution::offer_subagent_tools(&mut offered, run.subagent);
        // A resumed step can name a granted Computer or transfer_file; the
        // first turn offered those, and the replay must offer the same set.
        super::execution::offer_multi_computer_tools(&mut offered, state, run.id, run.bot);
        restore_loaded_tools(state, run.id, &offered.mcp, &mut offered.tools);
        // The Model adapter decides whether a replayed picture may reach the
        // Provider, for live and recovered results alike.
        let pictures = replay_pictures(blobs_port, picture_computer, run).await;
        let (history, history_cursors, resume, base_usage) =
            match prepare_resume(store, state, run, &offered.mcp, &pictures).await {
                Ok(plan) => plan,
                Err(error) => {
                    eprintln!("neha: cannot resume run {}: {error}", run.id);
                    let events = fail_resume(store, state, run, runs).await?;
                    return Ok(Finished::Completed(events));
                }
            };
        let mut resume = Some(resume);
        load_resume_continuation(store, run.id, &mut resume).await?;
        let Some(resume) = resume else {
            return Err(ApiError::internal("the resumed step is missing"));
        };
        return Box::pin(finish_run_with(
            plane,
            deps,
            FinishInput {
                pending,
                history,
                history_cursors,
                continuation: None,
                resume: Some(resume),
                base_usage,
                recovery: None,
                attempted: std::sync::Arc::new(AtomicBool::new(false)),
                offered,
                meter: None,
            },
        ))
        .await;
    }
    let recovering = matches!(resume_kind, Some(ResumeKind::Recovering)) || recovered_at_takeover;
    if !recovering {
        tracing::warn!(
            target: "neha::runs",
            event = "run.resume.failed",
            run_id = %run.id,
            reason = "not_resumable",
            "run is not resumable"
        );
        let events = fail_resume(store, state, run, runs).await?;
        return Ok(Finished::Completed(events));
    }
    // A run whose final answer the record already holds finishes without a
    // Model, so a missing Model is only an error for a run that continues.
    let pending = {
        let _commit = locks.provider_commit().await;
        let record = store.record();
        resume_pending_with_billing(
            Some(record.as_ref()),
            state,
            deps.model.as_ref(),
            deps.plane.quota.as_ref(),
            deps.plane.expiry.clock().now(),
            run,
        )
        .await
    };
    let deployment_oauth_clients =
        super::execution::deployment_oauth_clients_for_run(plane, run.bot, run.acting).await?;
    let screens_for_run = pending
        .as_ref()
        .map_or(neha_bot::run::ScreenOffer::None, |pending| {
            screens_offered(state, pending, links)
        });
    let mut recovered_offered = offered_tools(
        state,
        local_plugins,
        store,
        blobs,
        plane.config.policy.security.clone(),
        &plane.oauth,
        &deployment_oauth_clients,
        secrets,
        run.bot,
        run.acting,
        instructions_only,
        solo_local,
        screens_for_run,
        Some(run.chat),
        Some(run.id),
        Some(links),
        super::execution::existing_run_token(plane, run.id).as_deref(),
    )
    .await;
    super::execution::offer_subagent_tools(&mut recovered_offered, run.subagent);
    super::execution::offer_multi_computer_tools(&mut recovered_offered, state, run.id, run.bot);
    restore_loaded_tools(
        state,
        run.id,
        &recovered_offered.mcp,
        &mut recovered_offered.tools,
    );
    let pictures = replay_pictures(blobs_port, picture_computer, run).await;
    let mut recovery =
        match prepare_recovery(store, state, run, &recovered_offered.mcp, &pictures).await {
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
                neha_bot::run::pause_recovered_final(run.bot).await;
                match finish_recovered_final(
                    store,
                    state,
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
                            .read()
                            .map_err(|_| ApiError::internal("state lock"))?
                            .runs
                            .get(&run.id)
                            .cloned()
                            .ok_or_else(|| ApiError::internal("the run is gone"))?;
                        let pictures =
                            replay_pictures(blobs_port, picture_computer, &current).await;
                        recovery = match prepare_recovery(
                            store,
                            state,
                            &current,
                            &recovered_offered.mcp,
                            &pictures,
                        )
                        .await
                        {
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
                    history_cursors,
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
                            run,
                            &format!("I could not continue my run: {error}"),
                            &error.to_string(),
                            runs,
                        )
                        .await?;
                        return Ok(Finished::Completed(events));
                    }
                };
                return Box::pin(finish_run_with(
                    plane,
                    deps,
                    FinishInput {
                        pending,
                        history,
                        history_cursors,
                        continuation,
                        resume,
                        base_usage,
                        recovery: Some((next_step, unknown)),
                        attempted: std::sync::Arc::new(AtomicBool::new(false)),
                        // The plan named every call with this catalog; the
                        // resumed loop uses the same one instead of discovering
                        // again.
                        offered: recovered_offered,
                        meter: None,
                    },
                ))
                .await;
            }
        }
    }
}

/// Builds recovery history from the rows in its projected snapshot.
fn recovery_input_from_snapshot<'a>(
    snapshot: HistorySnapshot,
    state: &State,
    run: &crate::state::RunView,
    mcp: &'a McpCatalog,
    prerequisite_evidence: &HashMap<Id, neha_bot::run::PrerequisiteEvidence>,
) -> RecoveryInput<'a> {
    let (history, history_cursors) = if run.subagent.is_some() {
        (subagent_history_from_snapshot(&snapshot, run), Vec::new())
    } else {
        (
            history_messages_from_snapshot(
                &snapshot,
                state,
                Some(run.message),
                prerequisite_evidence,
            ),
            neha_bot::run::history_cursors_from_snapshot(&snapshot, Some(run.message)),
        )
    };
    RecoveryInput {
        history,
        history_cursors,
        snapshot,
        mcp,
    }
}

/// Rebuilds the Messages and the [`Resume`] one waiting run continues from.
pub(crate) async fn prepare_resume(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: &crate::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<
    (
        Vec<neha_loop::Message>,
        Vec<neha_bot::run::HistoryCursor>,
        Resume,
        neha::usage::Usage,
    ),
    ApiError,
> {
    let prerequisite_evidence =
        neha_bot::run::load_prerequisite_evidence(store, state, run.id).await;
    let run_approvals = store
        .reader()
        .approvals_for_run(run.id)
        .await
        .map_err(store_error)?;
    let run_vault_requests = store
        .reader()
        .vault_requests_for_run(run.id)
        .await
        .map_err(store_error)?;
    let (snapshot, state) = load_history_snapshot(store, state, run.id).await?;
    let run = state
        .runs
        .get(&run.id)
        .cloned()
        .ok_or_else(|| ApiError::internal("the Run is gone"))?;
    let input = recovery_input_from_snapshot(snapshot, &state, &run, mcp, &prerequisite_evidence);
    Ok(neha_bot::run::plan_resume_with(
        &state,
        &run,
        &run_approvals,
        &run_vault_requests,
        input,
        pictures,
    )?)
}

/// Plans how one run this Space start found interrupted continues.
pub(crate) async fn prepare_recovery(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    run: &crate::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    prepare_recovery_snapshot(store, state, run, mcp, pictures).await
}

#[cfg(test)]
pub(crate) fn recovery_input<'a>(
    state: &State,
    run: &crate::state::RunView,
    mcp: &'a McpCatalog,
) -> RecoveryInput<'a> {
    let snapshot = HistorySnapshot::from_state(HistoryRequest::for_run(run, state), state);
    recovery_input_from_snapshot(snapshot, state, run, mcp, &HashMap::new())
}

#[cfg(test)]
pub(crate) fn prepare_resume_for_test(
    state: crate::state::StateRef<'_>,
    run: &crate::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<
    (
        Vec<neha_loop::Message>,
        Vec<neha_bot::run::HistoryCursor>,
        Resume,
        neha::usage::Usage,
    ),
    neha_bot::error::BotError,
> {
    let state = state
        .read()
        .map_err(|_| neha_bot::error::BotError::internal("state lock"))?;
    let snapshot = HistorySnapshot::from_state(HistoryRequest::for_run(run, &state), &state);
    let input = recovery_input_from_snapshot(snapshot, &state, run, mcp, &HashMap::new());
    plan_resume(&state, run, input, pictures)
}

#[cfg(test)]
pub(crate) fn prepare_recovery_for_test(
    state: crate::state::StateRef<'_>,
    run: &crate::state::RunView,
    mcp: &McpCatalog,
    pictures: &HashMap<String, Picture>,
) -> Result<RecoveryPlan, String> {
    let state = state.read().map_err(|_| "the state is locked".to_owned())?;
    let snapshot = HistorySnapshot::from_state(HistoryRequest::for_run(run, &state), &state);
    let input = recovery_input_from_snapshot(snapshot, &state, run, mcp, &HashMap::new());
    plan_recovery(&state, run, input, pictures)
}

/// Records a recovered action with the command-side runtime's scrubber.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record_recovered_action(
    store: &ProjectedStore,
    state: crate::state::StateRef<'_>,
    pending: &PendingRun,
    action: &crate::state::ActionView,
    output: String,
    error: Option<String>,
    status: RecordedActionStatus,
    scrubbed: Scrubbed,
) -> Result<(), neha_bot::error::BotError> {
    record_recovered_action_with(
        store, state, pending, action, output, error, status, scrubbed,
    )
    .await
}

#[cfg(test)]
mod tests {
    use neha::id::Id;

    use super::*;

    /// A quiet Watcher check whose approval was answered while Compute no
    /// longer admits it ends as a failed Run. `resume_run` returning the error
    /// would end the Bot's pump, so every later Watcher trigger would be
    /// stranded behind it.
    #[tokio::test]
    async fn a_quiet_resume_that_cannot_start_ends_the_run_instead_of_the_pump() {
        let space = crate::commands::fixtures::TestSpace::open().await;
        let owner = Id::new();
        let mut bot = crate::commands::fixtures::bot_view();
        bot.owner = owner;
        let chat = crate::state::ChatView {
            id: Id::new(),
            owner,
            bot: bot.id,
            status: crate::state::ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
        };
        bot.chat = chat.id;
        let mut run = crate::commands::fixtures::run_view(None);
        run.bot = bot.id;
        run.chat = chat.id;
        run.acting = owner;
        run.quiet = true;
        // The quiet check owns no client command to settle.
        run.settles_command = false;
        run.status = crate::state::RunStatus::Waiting;
        {
            let mut state = space.state.write().unwrap();
            state.bots.insert(bot.id, bot);
            state.chats.insert(chat.id, chat);
            state.runs.insert(run.id, run.clone());
        }

        // The Space has no Model the quiet check could continue with, which
        // is exactly the start-time refusal the old code propagated.
        let finished = resume_run(&space.plane, space.deps(), &run, false)
            .await
            .expect("a quiet resume that cannot start must not stop the pump");

        assert!(
            matches!(finished, Finished::Completed(ref events) if !events.is_empty()),
            "the Run ends with its failure events"
        );
        // A terminal Run leaves Hot State for the projected record.
        let stored = space
            .plane
            .store
            .reader()
            .run_by_id(run.id)
            .await
            .unwrap()
            .expect("the Run stays in the record");
        assert_eq!(stored.status, crate::state::RunStatus::Failed);
        assert!(
            stored
                .error
                .as_deref()
                .is_some_and(|error| error.contains("default Model")),
            "the failure names why the check could not start: {:?}",
            stored.error
        );
        assert!(
            space.state.read().unwrap().messages.is_empty(),
            "a quiet check never posts its failure to the Chat"
        );
    }
}
