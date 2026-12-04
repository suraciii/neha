//! Resuming and recovering a Run after a wait or an interruption.
//!
//! The record holds everything a Run needs to continue: the reply, the call
//! identifiers, and the actions that finished. Planning is a pure read of the
//! record ([`prepare_resume`] and [`prepare_recovery`]); the execution itself
//! is [`super::execution`]'s.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(test)]
use neha::record::ActionStatus as RecordedActionStatus;
use neha::record::Event;
use neha_computer::Picture;
use neha_loop::Resume;

use crate::blobs::Blobs;
use crate::commands::plane::CommandPlane;
use crate::commands::store_error;
use crate::computer_link::ComputerLinks;
use crate::diagnostics::scrub_error;
use crate::expiry::Expiry;
use crate::home::Home;
use crate::model::ModelClient;
#[cfg(test)]
use crate::runs::PendingRun;
#[cfg(test)]
use crate::runs::record_recovered_action as record_recovered_action_with;
use crate::runs::{
    ContinuePlan, Finished, McpCatalog, RecordedToolNames, RecoveryInput, RecoveryPlan, RunQueue,
    RunRecoveryPlanner, fail_resume, fail_run, finish_recovered_final, history_messages_for_run,
    load_resume_continuation, plan_recovery, plan_resume, replay_pictures, resume_pending,
    screens_offered,
};
use crate::secrets::Secrets;
use crate::server::ApiError;
use crate::state::State;
use crate::store::Store;

use super::execution::{finish_quiet_run, finish_run_with, offered_tools};
#[cfg(test)]
use super::redaction::Scrubbed;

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
    groups: &crate::commands::GroupLocks,
    deps: &crate::runs::RunDeps,
    provider_commit: &tokio::sync::Mutex<()>,
    run: &crate::state::RunView,
    runs: &RunQueue,
    expiry: &Expiry,
    standing: &crate::standing::StandingControl,
    plane: &Arc<CommandPlane>,
) -> Result<Finished, ApiError> {
    if !plane.delegated_member_active(run.acting).await? {
        return Err(ApiError::forbidden(
            "the acting User is no longer a Member of this Space",
        ));
    }
    let owner = state
        .lock()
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
            groups,
            deps,
            pending,
            runs,
            expiry,
            standing,
            plane,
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
        let screens_for_run = screens_offered(
            state,
            &pending.model,
            pending.computer,
            pending.acting,
            links,
        );
        let offered = offered_tools(
            state,
            home,
            secrets,
            run.bot,
            run.acting,
            instructions_only,
            screens_for_run,
            Some(run.chat),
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
            groups,
            deps,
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
            plane,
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
        .map_or(crate::runs::ScreenOffer::None, |pending| {
            screens_offered(
                state,
                &pending.model,
                pending.computer,
                pending.acting,
                links,
            )
        });
    let recovered_offered = offered_tools(
        state,
        home,
        secrets,
        run.bot,
        run.acting,
        instructions_only,
        screens_for_run,
        Some(run.chat),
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
                    groups,
                    deps,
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
                    plane,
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
pub(crate) fn prepare_resume(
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

/// Records a recovered action with the command-side runtime's scrubber.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(crate) async fn record_recovered_action(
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

pub(super) struct CommandRecovery;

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
