//! Answers and releases a Run's screen takeover request.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::json;

use crate::commands::{
    ApprovalsEnv, Outcome, WorkspaceEnv, append, json_error, recorded_outcome, replay_owned,
    store_error,
};
#[cfg(any(test, feature = "test-support"))]
use crate::commands::{pause_release_before_resume, pause_withdraw_before_answer};
use crate::error::ApiError;
use crate::identity::Account;
use crate::screens::ScreenEvent;
use crate::screens::control::{control_change_draft, notify_control_change};
use neha_record::conversation::drafts::MessageDraft;
use neha_record::state::{ControlRequestRefusal, RunStatus, RunWaitView, State, StateAccess};
use neha_record_sql::store::AppendRequest;
use neha_space_api::responses::{ControlDecision, ControlDecisionStatus, ControlReleaseResult};

/// The User's Chat sentence when they completed a Local task that has no
/// screen-control channel.
const LOCAL_ASSISTANCE_HANDLED_MESSAGE: &str = "I've handled it, continue.";

/// The recovery instruction for that answer. The User may have changed the
/// app, so the Run observes it again before choosing its next action.
const LOCAL_ASSISTANCE_HANDLED_NOTE: &str =
    "The User has handled the local task; observe the app again before continuing.";

/// Answers one run's takeover request.
///
/// Take control records the User's acceptance and changes nothing else: the
/// request stays answerable and visible until a claim for that User takes the
/// screen, which turns it into a wait for control. Not now records the
/// answer and resumes the run with the sentence that says the User could not
/// take over; after an acceptance the same answer withdraws it. On a Local
/// Computer without screen control, Take control means the User handled the
/// requested task directly, so it records that sentence and resumes at once.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn control_decide(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    run: Id,
    request: Id,
    take_control: bool,
    handled: bool,
    source_channel: Option<neha::record::MessageSourceChannel>,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // The answer is a wait transition of one run on one screen: the screen's
    // guard is held from the read through the append, so a claim, a release,
    // and another answer to the same request are ordered with it and can never
    // record incompatible answers.
    let hot_first = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.runs.get(&run).cloned().map(|first| {
            let group = state.is_threaded_container(first.chat);
            (first, group)
        })
    };
    let (first, _group) = match hot_first {
        Some(found) => found,
        None => {
            let projected = context
                .core
                .store
                .reader()
                .run_by_id(run)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::not_found("no such run"))?;
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if !state.bots.contains_key(&projected.bot)
                || (!state.chats.contains_key(&projected.chat)
                    && !state.is_threaded_container(projected.chat))
            {
                return Err(ApiError::not_found("no such run"));
            }
            let group = state.is_threaded_container(projected.chat);
            (projected, group)
        }
    };
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        match state.control_request_refusal(&first, account.id) {
            None => {}
            Some(ControlRequestRefusal::Acting) => {
                return Err(ApiError::forbidden(
                    "only the User the Bot acts for answers a control request",
                ));
            }
            Some(ControlRequestRefusal::Unreachable) => {
                return Err(ApiError::not_found("no such run"));
            }
        }
    }
    let computer = first
        .computer
        .ok_or_else(|| ApiError::internal("the run has no Computer"))?;
    let ordering = context
        .computers
        .screens
        .lock_control(computer, first.bot)
        .await
        .map_err(|_| ApiError::internal("state lock"))?;
    // One answer per request, even when two clients answer at once.
    let _decisions = context.core.locks.approvals().await;
    let local_assistance = if take_control {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        match state.computers.get(&computer) {
            Some(machine) if machine.kind == "local" => {
                if machine.owner != account.id
                    || state.owned_bot(first.bot, account.id).is_none()
                    || !state.is_solo_owner_container(first.chat, account.id)
                {
                    return Err(ApiError::invalid_argument("this Local screen is read-only"));
                }
                handled || !context.computers.links.supports_local_control(computer)
            }
            _ => false,
        }
    } else {
        false
    };
    let hot_view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // Only the Bot's owner can open, claim, or release its Screen; letting
        // a non-owner accept Take control would strand the Run in taking_control.
        if take_control && state.owned_bot(first.bot, account.id).is_none() {
            return Err(ApiError::forbidden(
                "only the Bot's owner can take control of its screen",
            ));
        }
        state.runs.get(&run).cloned()
    };
    let view = match hot_view {
        Some(view) => view,
        None => context
            .core
            .store
            .reader()
            .run_by_id(run)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::not_found("no such run"))?,
    };
    // The answer names the request it answers. A delayed answer to an earlier
    // request of the same run reads the run's current state and changes
    // nothing, so a retry from a slow client cannot answer a later Card.
    let Some(waiting) = view.waiting.clone().filter(|wait| {
        wait.reason == neha::record::RunWaitReason::ControlRequest && wait.request == Some(request)
    }) else {
        drop(ordering);
        return current_control_request(
            context,
            command_id,
            fingerprint,
            account,
            &view,
            ControlDecisionStatus::StaleRequest,
        )
        .await;
    };
    if waiting.answer == Some(neha::record::ControlAnswer::NotNow) {
        drop(ordering);
        return current_control_request(
            context,
            command_id,
            fingerprint,
            account,
            &view,
            ControlDecisionStatus::AlreadyResolved,
        )
        .await;
    }
    let mut drafts = Vec::new();
    let mut decision = ControlDecision {
        run,
        user: account.id,
        request: Some(request),
        status: ControlDecisionStatus::TakingControl,
        run_status: None,
        waiting: None,
        message: None,
        text: None,
    };
    if take_control && local_assistance {
        // This Local Computer exposes app control but no Screen a client can
        // claim. The User completed the requested task directly, so record
        // their sentence and resume immediately instead of waiting for a claim
        // that can never arrive.
        let message = Id::new();
        drafts.push(
            MessageDraft::user_reply(
                account.id,
                view.chat,
                message,
                LOCAL_ASSISTANCE_HANDLED_MESSAGE.to_owned(),
                run,
            )
            .with_source_channel(source_channel)
            .into_draft(),
        );
        drafts.push(
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(account.id),
                json!({
                    "run": run,
                    "reason": neha::record::RunWaitReason::ControlRequest,
                    "text": waiting.text,
                    "answer": neha::record::ControlAnswer::NotNow,
                    "request": request,
                }),
            )
            .acting(account.id),
        );
        drafts.push(crate::screens::run_resumed_draft(
            &view,
            neha::record::RunResumeReason::ControlRequestDeclined,
            LOCAL_ASSISTANCE_HANDLED_NOTE,
        ));
        decision.status = ControlDecisionStatus::Declined;
        decision.message = Some(message);
        decision.text = Some(LOCAL_ASSISTANCE_HANDLED_MESSAGE.to_owned());
        decision.run_status = Some(neha_record::state::RunStatus::Running);
        decision.waiting = Some(None);
    } else if take_control {
        // A second Take control for the same request is the same acceptance:
        // it records nothing new and answers with the state it found.
        if waiting.answer.is_some() {
            drop(ordering);
            return current_control_request(
                context,
                command_id,
                fingerprint,
                account,
                &view,
                ControlDecisionStatus::TakingControl,
            )
            .await;
        }
        drafts.push(
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(account.id),
                json!({
                    "run": run,
                    "reason": neha::record::RunWaitReason::ControlRequest,
                    "text": waiting.text,
                    "answer": neha::record::ControlAnswer::TakeControl,
                    "request": request,
                }),
            )
            .acting(account.id),
        );
        let mut result_waiting = RunWaitView {
            reason: neha::record::RunWaitReason::ControlRequest,
            text: waiting.text.clone(),
            answer: Some(neha::record::ControlAnswer::TakeControl),
            request: Some(request),
            computer: None,
        };
        // A User who already holds this screen (including inside the
        // reconnect grace) takes the screen by accepting: the accepted
        // request becomes the wait for control now, in the same append, so a
        // release that follows resumes the run instead of leaving the Card
        // waiting for a claim the panel will not send.
        if context
            .computers
            .screens
            .holds(computer, view.bot, account.id)
        {
            drafts.push(
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::User(account.id),
                    json!({
                        "run": run,
                        "reason": neha::record::RunWaitReason::Control,
                        "answer": neha::record::ControlAnswer::TakeControl,
                        "request": request,
                    }),
                )
                .acting(account.id),
            );
            result_waiting = RunWaitView {
                reason: neha::record::RunWaitReason::Control,
                text: None,
                answer: Some(neha::record::ControlAnswer::TakeControl),
                request: Some(request),
                computer: None,
            };
        }
        decision.waiting = Some(Some(result_waiting));
        decision.run_status = Some(view.status);
    } else {
        // Not now is the User's words in the Chat; the run reads the sentence
        // the prompt carries and continues without them. An accepted request
        // is withdrawn the same way: the User is done without the screen.
        let message = Id::new();
        let text = "Not now. Continue without me, and try another way if you can.";
        drafts.push(
            MessageDraft::user_reply(account.id, view.chat, message, text.to_owned(), run)
                .with_source_channel(source_channel)
                .into_draft(),
        );
        drafts.push(
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(account.id),
                json!({
                    "run": run,
                    "reason": neha::record::RunWaitReason::ControlRequest,
                    "text": waiting.text,
                    "answer": neha::record::ControlAnswer::NotNow,
                    "request": request,
                }),
            )
            .acting(account.id),
        );
        drafts.push(crate::screens::run_resumed_draft(
            &view,
            neha::record::RunResumeReason::ControlRequestDeclined,
            neha_record::state::CONTROL_REQUEST_DECLINED_NOTE,
        ));
        decision.status = ControlDecisionStatus::Declined;
        decision.message = Some(message);
        decision.text = Some(text.to_owned());
        decision.run_status = Some(neha_record::state::RunStatus::Running);
        decision.waiting = Some(None);
    }
    let result = serde_json::to_value(decision).map_err(json_error)?;
    let queued = if take_control && !local_assistance {
        Vec::new()
    } else {
        vec![view.bot]
    };
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    drop(ordering);
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued,
        events: appended.events,
    })
}

/// Answers a takeover request the record did not take.
///
/// The answer changed nothing: the request was already answered, a later one
/// replaced it, or a release resolved it. The Space records the answer and
/// replies with the run's current state, so a client that retried after a
/// race reads where the run went rather than a failure it cannot act on. A
/// client must follow the state it reads and never apply the answer it sent.
async fn current_control_request(
    context: &ApprovalsEnv<'_>,
    command_id: Id,
    fingerprint: String,
    account: &Account,
    view: &neha_record::state::RunView,
    status: ControlDecisionStatus,
) -> Result<Outcome, ApiError> {
    let result = serde_json::to_value(ControlDecision {
        run: view.id,
        user: account.id,
        request: None,
        status,
        run_status: Some(view.status),
        waiting: Some(view.waiting.clone()),
        message: None,
        text: None,
    })
    .map_err(json_error)?;
    // An idempotent answer still owes a retry the same reply.
    context
        .core
        .store
        .record_command_result(command_id, &fingerprint, account.id, result.clone())
        .await
        .map_err(store_error)?;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Gives back the screen of one Bot the caller controls.
///
/// A terminal client has no screen connection: it names the Bot whose screen
/// it holds, and the Space releases the control its account has, inside the
/// reconnect grace as well. The Computer is told the control ended, the change
/// and the resume of the runs it held are recorded together, and the Bot's
/// queue wakes.
///
/// A User who accepted a takeover and never claimed the screen holds no
/// control to release. Their release answers that request instead: the run
/// continues without them, which is the state the command reports.
pub(crate) async fn control_release(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    source_channel: Option<neha::record::MessageSourceChannel>,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let computer = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .owned_bot(bot, account.id)
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let computer = view.computer;
        let computer_view = state
            .computers
            .get(&computer)
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        if !(context
            .computers
            .links
            .offers_screen(computer, &computer_view.kind)
            || (computer_view.kind == "local"
                && computer_view.owner == account.id
                && context.computers.links.supports_local_control(computer)))
        {
            return Err(ApiError::invalid_argument(
                if computer_view.kind == "local" {
                    "this Local screen is read-only"
                } else {
                    "the Bot's Computer has no screen"
                },
            ));
        }
        computer
    };
    // The release and the Computer notice happen under the screen's control
    // guard: the state the Space applies and the truth the Computer hears are
    // ordered with every claim and with a reconnect's restatement.
    let ordering = context
        .computers
        .screens
        .lock_control(computer, bot)
        .await
        .map_err(|_| ApiError::internal("state lock"))?;
    let Some(change) = context
        .computers
        .screens
        .release_held_intent(computer, bot, account.id)
    else {
        // The screen's guard stays held: answering the accepted takeover is a
        // wait transition of the same screen, ordered with every claim and
        // with a claim's conversion of the same request.
        return release_unclaimed_control_request(
            context,
            account,
            command_id,
            fingerprint,
            bot,
            computer,
            ordering,
            source_channel,
        )
        .await;
    };
    let resumed =
        crate::screens::control_resume_drafts(context.core.state, change.computer(), change.bot())
            .map_err(store_error)?;
    // The release reads the waits its screen held, then records them: the
    // screen's guard stays held across both, so another resume path cannot
    // record a second resume for the same wait in between.
    #[cfg(any(test, feature = "test-support"))]
    pause_release_before_resume(change.computer()).await;
    let mut drafts = vec![control_change_draft(&change)];
    drafts.extend(resumed.iter().cloned());
    let result = serde_json::to_value(ControlReleaseResult {
        user: account.id,
        bot,
        computer,
        session: Some(change.session().to_owned()),
        action: change.action().to_owned(),
        resumed: Some(!resumed.is_empty()),
        run: None,
        request: None,
        message: None,
        text: None,
    })
    .map_err(json_error)?;
    // The record takes the change and the resumes it settles before the live
    // lease moves or the Computer hears the release: a store failure leaves
    // the control held, so a retry records one release and wakes the run.
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        drop(ordering);
        return recorded_outcome(context.core.store, command_id).await;
    }
    let released = context
        .computers
        .screens
        .release_held(computer, bot, account.id);
    debug_assert!(
        released.is_some(),
        "the screen's guard holds the control the release planned on"
    );
    notify_control_change(context.computers.links, context.core.state, &change);
    drop(ordering);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: crate::screens::control::resumed_bots(&resumed),
        events: appended.events,
    })
}

/// What one voice `pause_screen` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScreenPauseOutcome {
    /// The account now holds the Bot's screen through the voice's internal
    /// control-only session, which the Talker keeps and closes on voice close.
    Paused {
        /// The internal session that holds the control lease.
        session: String,
    },
    /// The account already holds the screen (through the UI, a voice pause,
    /// or another Bot on a shared Local Computer).
    AlreadyPaused,
    /// Another account controls the screen, the Bot has no controllable
    /// screen, or the caller may not control it.
    ScreenUnavailable,
    /// A pending Approval, Vault, or Control request stands in the way; the
    /// pause must not preempt it.
    WaitingOnScreen,
    /// The record refused the control change; the screen is not paused.
    Failed,
}

/// What one voice `resume_screen` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScreenResumeOutcome {
    /// The account gave the screen back and the Runs waiting for control were
    /// resumed by the record's existing release path.
    Resumed,
    /// The account holds no live or grace control of that screen. No request
    /// was withdrawn as a side effect.
    NotControlling,
    /// The record refused the release; the screen stays held for a retry.
    Failed,
}

/// The screen-control state one voice call reads to rebuild its view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScreenControlSnapshot {
    /// Whether this account holds the Bot's screen (or its shared Local
    /// Computer).
    pub controlled: bool,
    /// The Bot's current Computer, when the Bot exists.
    pub computer: Option<Id>,
    /// The Bot's Runs standing aside with `reason = control`.
    pub paused_runs: Vec<Id>,
}

/// Returns whether a Run is still part of the Bot's active work.
fn run_is_active(status: RunStatus) -> bool {
    matches!(
        status,
        RunStatus::Queued | RunStatus::Running | RunStatus::Waiting
    )
}

/// Returns whether any active Run of this Bot waits on a pending Approval,
/// Vault, or Control request.
///
/// A pause must never preempt one of those cards: the answer belongs to the
/// screen the user is being asked about.
fn bot_has_pending_screen_request(state: &State, bot: Id) -> bool {
    state.runs.values().any(|run| {
        run.bot == bot
            && run_is_active(run.status)
            && (run.approval.is_some()
                || run.vault_request.is_some()
                || run
                    .waiting
                    .as_ref()
                    .is_some_and(|wait| wait.reason == neha::record::RunWaitReason::ControlRequest))
    })
}

/// Returns whether any active Run of this Bot already stands aside for control.
fn bot_is_paused_for_control(state: &State, bot: Id) -> bool {
    state.runs.values().any(|run| {
        run.bot == bot
            && run_is_active(run.status)
            && run
                .waiting
                .as_ref()
                .is_some_and(|wait| wait.reason == neha::record::RunWaitReason::Control)
    })
}

/// Brings a voice conversation's own screen-control-only pause into effect.
///
/// The pause records the same `ScreenControl claimed` event and live lease a
/// viewer's Take control does, through a session that forwards no RFB and
/// accepts no input, so the UI may open the same screen and the Bot's Runs
/// stand aside at their next screen action. An in-flight action is not
/// aborted. A pending Approval, Vault, or Control request is never preempted,
/// and another account's control is never taken over.
pub(crate) async fn pause_screen(
    context: &WorkspaceEnv<'_>,
    account: Id,
    bot: Id,
) -> ScreenPauseOutcome {
    let screens = context.computers.screens;
    let (computer, kind) = {
        let Ok(state) = context.core.state.read() else {
            return ScreenPauseOutcome::Failed;
        };
        let Some(view) = state.owned_bot(bot, account) else {
            return ScreenPauseOutcome::ScreenUnavailable;
        };
        let Some(computer_view) = state.computers.get(&view.computer) else {
            return ScreenPauseOutcome::ScreenUnavailable;
        };
        if computer_view.kind == "local"
            && (computer_view.owner != account
                || !state.is_solo_owner_container(view.chat, account))
        {
            return ScreenPauseOutcome::ScreenUnavailable;
        }
        (view.computer, computer_view.kind.clone())
    };
    match kind.as_str() {
        "ssh" => return ScreenPauseOutcome::ScreenUnavailable,
        "hosted" => {
            if !context.computers.links.offers_screen(computer, "hosted") {
                return ScreenPauseOutcome::ScreenUnavailable;
            }
        }
        "local" => {
            if !context.computers.links.online(computer)
                || !context.computers.links.supports_local_control(computer)
            {
                return ScreenPauseOutcome::ScreenUnavailable;
            }
        }
        _ => return ScreenPauseOutcome::ScreenUnavailable,
    }
    let ordering = match screens.lock_control(computer, bot).await {
        Ok(ordering) => ordering,
        Err(_) => return ScreenPauseOutcome::Failed,
    };
    // A screen already held by another account, or by this account on another
    // Bot of a shared Local Computer, is the state the caller asked about.
    let local = kind == "local";
    match screens.controller(computer, bot) {
        Some(holder) if holder == account => {
            drop(ordering);
            return ScreenPauseOutcome::AlreadyPaused;
        }
        Some(_) => {
            drop(ordering);
            return ScreenPauseOutcome::ScreenUnavailable;
        }
        None => {}
    }
    if local {
        if screens.controls_computer(computer, account) {
            drop(ordering);
            return ScreenPauseOutcome::AlreadyPaused;
        }
        if screens.computer_held(computer) {
            drop(ordering);
            return ScreenPauseOutcome::ScreenUnavailable;
        }
    }
    let (pending_request, paused_for_control) = {
        let Ok(state) = context.core.state.read() else {
            drop(ordering);
            return ScreenPauseOutcome::Failed;
        };
        (
            bot_has_pending_screen_request(&state, bot),
            bot_is_paused_for_control(&state, bot),
        )
    };
    if pending_request {
        drop(ordering);
        return ScreenPauseOutcome::WaitingOnScreen;
    }
    if paused_for_control {
        drop(ordering);
        return ScreenPauseOutcome::AlreadyPaused;
    }
    // The internal session exists only as the control lease's owner: it is
    // never attached to the Computer's screen relay and carries no input.
    let session = screens.open_control_only(computer, bot, account, local);
    let claim = match screens.claim_intent(&session) {
        Ok(crate::screens::ControlClaim::Claimed(change)) => change,
        Ok(_) => {
            let _ = screens.close(&session);
            drop(ordering);
            return ScreenPauseOutcome::AlreadyPaused;
        }
        Err(_) => {
            let _ = screens.close(&session);
            drop(ordering);
            return ScreenPauseOutcome::ScreenUnavailable;
        }
    };
    // The record takes the change before the live lease moves or the Computer
    // hears it, the same order every claim uses; a store failure leaves the
    // screen free and ends the internal session.
    let recorded = context
        .core
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("screen.control:{}:claimed", claim.session()),
            vec![control_change_draft(&claim)],
        ))
        .await;
    if recorded.is_err() {
        let _ = screens.close(&session);
        drop(ordering);
        return ScreenPauseOutcome::Failed;
    }
    let applied = screens.claim(&session);
    if applied.is_err() {
        let _ = screens.close(&session);
        drop(ordering);
        return ScreenPauseOutcome::Failed;
    }
    notify_control_change(context.computers.links, context.core.state, &claim);
    if let Some(worker) = context.computers.worker {
        worker.mark_interactive(computer);
    }
    drop(ordering);
    ScreenPauseOutcome::Paused { session }
}

/// Gives back the screen a voice conversation paused, or the UI's control.
///
/// The account must actually hold a control on the Bot's Computer: on a
/// shared Local Computer that may be the control another Bot of the same
/// account took over, so "I'm done" in one Bot's voice conversation releases
/// the desktop the account holds there. No live or reconnect-grace control
/// returns `NotControlling` and never reaches the release path that withdraws
/// an accepted-but-unclaimed Control request. The release records the
/// `ScreenControl released` event and the `RunResumed` events of Runs waiting
/// for control in one append, then applies the live release and tells the
/// Computer, exactly as the viewer release does. No Approval, Vault, or
/// Control request wait is touched.
pub(crate) async fn resume_screen(
    context: &WorkspaceEnv<'_>,
    run_wake: Option<&Arc<neha_bot::run::RunDeps>>,
    account: Id,
    bot: Id,
) -> ScreenResumeOutcome {
    let screens = context.computers.screens;
    let (computer, local) = {
        let Ok(state) = context.core.state.read() else {
            return ScreenResumeOutcome::Failed;
        };
        let Some(view) = state.owned_bot(bot, account) else {
            return ScreenResumeOutcome::NotControlling;
        };
        let local = state
            .computers
            .get(&view.computer)
            .is_some_and(|computer_view| computer_view.kind == "local");
        (view.computer, local)
    };
    let ordering = match screens.lock_control(computer, bot).await {
        Ok(ordering) => ordering,
        Err(_) => return ScreenResumeOutcome::Failed,
    };
    let Some(held_bot) = screens.held_bot_for(computer, bot, account, local) else {
        drop(ordering);
        return ScreenResumeOutcome::NotControlling;
    };
    let Some(change) = screens.release_held_intent(computer, held_bot, account) else {
        drop(ordering);
        return ScreenResumeOutcome::NotControlling;
    };
    let settled = match crate::screens::control_resume_drafts(
        context.core.state,
        change.computer(),
        change.bot(),
    ) {
        Ok(settled) => settled,
        Err(_) => {
            drop(ordering);
            return ScreenResumeOutcome::Failed;
        }
    };
    let resumed = crate::screens::control::resumed_bots(&settled);
    let mut drafts = vec![control_change_draft(&change)];
    drafts.extend(settled.iter().cloned());
    let recorded = context
        .core
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("screen.control:{}:{}", change.session(), change.action()),
            drafts,
        ))
        .await;
    if recorded.is_err() {
        // The screen stays held in the record and live state, so a retry
        // records exactly one release.
        drop(ordering);
        return ScreenResumeOutcome::Failed;
    }
    let released = screens.release_held(computer, held_bot, account);
    debug_assert!(
        released.is_some(),
        "the screen's guard holds the control the release planned on"
    );
    notify_control_change(context.computers.links, context.core.state, &change);
    screens.report(change.session(), computer, ScreenEvent::ControlReleased);
    drop(ordering);
    if let Some(deps) = run_wake {
        for bot in resumed {
            context.core.runs.enqueue_deps(deps, bot);
        }
    }
    ScreenResumeOutcome::Resumed
}

/// Ends the internal control-only session a voice conversation opened.
///
/// The session ends through the existing screen teardown, so control waits
/// for its account through the normal two-minute reconnect grace and the
/// grace timer records its end and resumes the Bot's Runs if the account does
/// not return. Only the owning account may close a control-only session.
pub(crate) async fn close_voice_control<S: crate::screens::ScreenHost + 'static>(
    server: &Arc<S>,
    account: Id,
    session: &str,
) {
    if !server.screens().is_control_only_for(session, account) {
        return;
    }
    crate::screens::control::end_session(server, session).await;
}

/// Reads the Bot's screen-control state for the Talker's hydration.
///
/// The projection supplies the Runs waiting for control; the live screen
/// state supplies whether `account` holds the screen (or its shared Local
/// Computer). Returns `None` when the account may not read the Bot.
pub(crate) fn screen_control_snapshot(
    context: &WorkspaceEnv<'_>,
    account: Id,
    bot: Id,
) -> Option<ScreenControlSnapshot> {
    let screens = context.computers.screens;
    let state = context.core.state.read().ok()?;
    let view = state.can_use_bot(bot, account)?;
    let computer = view.computer;
    let is_local = state
        .computers
        .get(&computer)
        .is_some_and(|computer_view| computer_view.kind == "local");
    let paused_runs = state
        .runs
        .values()
        .filter(|run| {
            run.bot == bot
                && run_is_active(run.status)
                && run
                    .waiting
                    .as_ref()
                    .is_some_and(|wait| wait.reason == neha::record::RunWaitReason::Control)
        })
        .map(|run| run.id)
        .collect();
    let controlled = screens.holds(computer, bot, account)
        || (is_local && screens.controls_computer(computer, account));
    Some(ScreenControlSnapshot {
        controlled,
        computer: Some(computer),
        paused_runs,
    })
}

/// Answers the accepted takeover a release finds where no control is held.
///
/// The User accepted the Bot's request but the screen was never claimed, so
/// there is nothing to give back. Their I'm done still ends the request: the
/// run continues without them, and the command reports that instead of a
/// conflict. A request nobody answered, and a screen nobody controls, are
/// reported as the state they are.
#[allow(clippy::too_many_arguments)]
async fn release_unclaimed_control_request(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    computer: Id,
    _ordering: tokio::sync::OwnedMutexGuard<()>,
    source_channel: Option<neha::record::MessageSourceChannel>,
) -> Result<Outcome, ApiError> {
    let (accepted, unanswered) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            state.accepted_takeover_of(computer, bot, account.id),
            state
                .runs
                .values()
                .find(|run| {
                    run.bot == bot
                        && run.acting == account.id
                        && run.computer == Some(computer)
                        && run.waiting.as_ref().is_some_and(|wait| {
                            wait.reason == neha::record::RunWaitReason::ControlRequest
                                && wait.answer.is_none()
                                && wait.request.is_some()
                        })
                })
                .cloned(),
        )
    };
    let Some(run) = accepted else {
        if unanswered.is_some() {
            return Err(ApiError::conflict(
                "the Bot is waiting for your answer to its control request",
            ));
        }
        return Err(ApiError::conflict("you are not controlling this screen"));
    };
    let request = run
        .waiting
        .as_ref()
        .and_then(|wait| wait.request)
        .ok_or_else(|| ApiError::internal("an accepted control request names its request"))?;
    // The screen's guard stays held by the caller, so a claim that wants to
    // convert this same accepted request is ordered after this withdrawal.
    #[cfg(any(test, feature = "test-support"))]
    pause_withdraw_before_answer(computer).await;
    let message = Id::new();
    let text = "Not now. Continue without me, and try another way if you can.";
    let result = serde_json::to_value(ControlReleaseResult {
        user: account.id,
        bot,
        computer,
        session: None,
        action: "withdrawn".to_owned(),
        resumed: None,
        run: Some(run.id),
        request: Some(request),
        message: Some(message),
        text: Some(text.to_owned()),
    })
    .map_err(json_error)?;
    let drafts = vec![
        MessageDraft::user_reply(account.id, run.chat, message, text.to_owned(), run.id)
            .with_source_channel(source_channel)
            .into_draft(),
        EventDraft::new(
            EventKind::RunWaiting,
            Author::User(account.id),
            json!({
                "run": run.id,
                "reason": neha::record::RunWaitReason::ControlRequest,
                "text": run.waiting.as_ref().and_then(|wait| wait.text.clone()),
                "answer": neha::record::ControlAnswer::NotNow,
                "request": request,
            }),
        )
        .acting(account.id),
        crate::screens::run_resumed_draft(
            &run,
            neha::record::RunResumeReason::ControlRequestDeclined,
            neha_record::state::CONTROL_REQUEST_DECLINED_NOTE,
        ),
    ];
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: vec![bot],
        events: appended.events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::fixtures::{TestSpace, account, refused};
    use crate::computer_link::{AccessCapabilities, ScreenDeclaration};
    use crate::identity::Account;
    use neha::record::{Author, ControlAnswer, EventDraft, EventKind, RunWaitReason};
    use neha::seq::Seq;
    use neha_computer::channel::HostFrame;
    use neha_record::state::{RunStatus, RunWaitView};
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::mpsc;

    impl crate::screens::ScreenHost for TestSpace {
        fn screens(&self) -> &crate::screens::Screens {
            &self.plane.screens
        }

        fn state(&self) -> &neha_record::state::SharedState {
            &self.plane.state
        }

        fn links(&self) -> &crate::computer_link::ComputerLinks {
            &self.plane.links
        }

        fn enqueue_bot(&self, _bot: Id) {}

        fn worker_runtime(&self) -> Option<&Arc<crate::workers::WorkerRuntime>> {
            self.plane.worker_runtime.as_ref()
        }

        fn store(&self) -> &neha_record_sql::store::ProjectedStore {
            &self.plane.store
        }
    }

    /// Opens a Space whose Local Computer offers viewing and control.
    async fn screen_space() -> (
        TestSpace,
        Account,
        Id,
        Id,
        Id,
        Arc<crate::computer_link::ComputerLink>,
        mpsc::Receiver<HostFrame>,
    ) {
        let space = TestSpace::open().await;
        let owner = account(true);
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        space
            .record(
                Id::new(),
                "pause-resume-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer, "owner": owner.id, "kind": "local",
                            "workspace": "/tmp/workspace", "name": "Home",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot, "owner": owner.id, "name": "Scout",
                            "computer": computer, "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        let (frames, incoming) = mpsc::channel(8);
        let link = space.plane.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                available: Some(true),
                local_viewing: true,
                local_control: true,
                ..ScreenDeclaration::default()
            },
            neha::computer::CHANNEL_VERSION,
            None,
        );
        (space, owner, computer, bot, chat, link, incoming)
    }

    /// Opens a shared Local Computer with two Bots of the same owner.
    async fn shared_screen_space() -> (
        TestSpace,
        Account,
        Id,
        Id,
        Id,
        Id,
        Id,
        Arc<crate::computer_link::ComputerLink>,
        mpsc::Receiver<HostFrame>,
    ) {
        let space = TestSpace::open().await;
        let owner = account(true);
        let computer = Id::new();
        let (bot_a, bot_b) = (Id::new(), Id::new());
        let (chat_a, chat_b) = (Id::new(), Id::new());
        space
            .record(
                Id::new(),
                "shared-pause-resume-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer, "owner": owner.id, "kind": "local",
                            "workspace": "/tmp/workspace", "name": "Home",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot_a, "owner": owner.id, "name": "Scout",
                            "computer": computer, "chat": chat_a,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat_a, "owner": owner.id, "bot": bot_a}),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot_b, "owner": owner.id, "name": "Scribe",
                            "computer": computer, "chat": chat_b,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat_b, "owner": owner.id, "bot": bot_b}),
                    ),
                ],
                json!({}),
            )
            .await;
        let (frames, incoming) = mpsc::channel(8);
        let link = space.plane.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                available: Some(true),
                local_viewing: true,
                local_control: true,
                ..ScreenDeclaration::default()
            },
            neha::computer::CHANNEL_VERSION,
            None,
        );
        (
            space, owner, computer, bot_a, bot_b, chat_a, chat_b, link, incoming,
        )
    }

    /// Records one accepted-but-unclaimed takeover request on a Run.
    fn wait_run_for_control_request(
        space: &TestSpace,
        _owner: Id,
        _bot: Id,
        computer: Id,
        run: Id,
    ) -> Id {
        let request = Id::new();
        {
            let mut state = space.state.write().unwrap();
            let view = state.runs.get_mut(&run).unwrap();
            view.status = RunStatus::Waiting;
            view.computer = Some(computer);
            view.waiting = Some(RunWaitView {
                reason: RunWaitReason::ControlRequest,
                text: Some("Sign in, then tell me.".to_owned()),
                answer: Some(ControlAnswer::TakeControl),
                request: Some(request),
                computer: Some(computer),
            });
        }
        request
    }

    async fn events(space: &TestSpace) -> Vec<neha::record::Event> {
        space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 1000)
            .await
            .unwrap()
            .events
    }

    /// Makes `run` a Running Run and records its stand-aside for control.
    async fn wait_run_for_control(space: &TestSpace, owner: Id, bot: Id, computer: Id, run: Id) {
        {
            let mut state = space.state.write().unwrap();
            let view = state.runs.get_mut(&run).unwrap();
            view.status = RunStatus::Running;
            view.computer = Some(computer);
        }
        space
            .record(
                Id::new(),
                "run-waits-for-control",
                vec![
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(bot),
                        json!({"run": run, "reason": "control"}),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        assert_eq!(
            space.state.read().unwrap().runs[&run]
                .waiting
                .as_ref()
                .unwrap()
                .reason,
            RunWaitReason::Control
        );
    }

    #[tokio::test]
    async fn pause_records_control_and_resume_releases_and_resumes_the_run() {
        let (space, owner, computer, bot, chat, _link, _incoming) = screen_space().await;
        let context = space.context();
        let paused = pause_screen(&context.workspace_env(), owner.id, bot).await;
        let ScreenPauseOutcome::Paused { session } = paused else {
            panic!("a free Local screen pauses: {paused:?}");
        };
        assert!(space.plane.screens.controlled(computer, bot));
        assert!(space.plane.screens.holds(computer, bot, owner.id));
        let snapshot = screen_control_snapshot(&context.workspace_env(), owner.id, bot).unwrap();
        assert!(snapshot.controlled);
        assert_eq!(snapshot.computer, Some(computer));
        assert!(
            space.plane.screens.is_control_only_for(&session, owner.id),
            "voice pause registers an internal control-only session"
        );
        assert!(
            space.plane.screens.watched_bots().is_empty(),
            "control-only sessions never appear as watched viewers"
        );
        assert!(
            events(&space).await.iter().any(|event| {
                event.kind == EventKind::ScreenControl && event.data["action"] == json!("claimed")
            }),
            "the pause records the same claimed event a viewer does"
        );
        // Pausing again is idempotent without transferring ownership.
        assert_eq!(
            pause_screen(&context.workspace_env(), owner.id, bot).await,
            ScreenPauseOutcome::AlreadyPaused
        );

        let run = space.queue_run_for_test(bot, chat, owner.id);
        wait_run_for_control(&space, owner.id, bot, computer, run).await;
        assert_eq!(
            resume_screen(&context.workspace_env(), context.run_wake(), owner.id, bot).await,
            ScreenResumeOutcome::Resumed
        );
        assert!(!space.plane.screens.controlled(computer, bot));
        assert!(!space.plane.screens.is_control_only_for(&session, owner.id));
        let recorded = events(&space).await;
        assert!(recorded.iter().any(|event| {
            event.kind == EventKind::ScreenControl && event.data["action"] == json!("released")
        }));
        assert!(recorded.iter().any(|event| {
            event.kind == EventKind::RunResumed
                && event.data["run"] == json!(run)
                && event.data["reason"] == json!("control")
        }));
        // The second resume finds no control and records nothing.
        let before = recorded.len();
        assert_eq!(
            resume_screen(&context.workspace_env(), context.run_wake(), owner.id, bot).await,
            ScreenResumeOutcome::NotControlling
        );
        assert_eq!(events(&space).await.len(), before);
        assert!(
            !screen_control_snapshot(&context.workspace_env(), owner.id, bot)
                .unwrap()
                .controlled
        );
    }

    #[tokio::test]
    async fn resume_never_withdraws_an_unclaimed_control_request() {
        let (space, owner, computer, bot, chat, _link, _incoming) = screen_space().await;
        let context = space.context();
        let run = space.queue_run_for_test(bot, chat, owner.id);
        let request = Id::new();
        {
            let mut state = space.state.write().unwrap();
            let view = state.runs.get_mut(&run).unwrap();
            view.status = RunStatus::Waiting;
            view.waiting = Some(RunWaitView {
                reason: RunWaitReason::ControlRequest,
                text: Some("Please sign in.".to_owned()),
                answer: Some(ControlAnswer::TakeControl),
                request: Some(request),
                computer: Some(computer),
            });
        }
        let before = events(&space).await.len();
        // No live control is held, so this must not reach the release path
        // that withdraws an accepted-but-unclaimed Control request.
        assert_eq!(
            resume_screen(&context.workspace_env(), context.run_wake(), owner.id, bot).await,
            ScreenResumeOutcome::NotControlling
        );
        assert_eq!(events(&space).await.len(), before);
        assert_eq!(
            space.state.read().unwrap().runs[&run]
                .waiting
                .as_ref()
                .unwrap()
                .reason,
            RunWaitReason::ControlRequest
        );
        // The pending request also keeps pause from preempting it.
        assert_eq!(
            pause_screen(&context.workspace_env(), owner.id, bot).await,
            ScreenPauseOutcome::WaitingOnScreen
        );
        assert!(!space.plane.screens.controlled(computer, bot));
    }

    #[tokio::test]
    async fn pause_reports_a_run_already_waiting_for_control_and_refuses_foreign_control() {
        let (space, owner, computer, bot, chat, _link, _incoming) = screen_space().await;
        let context = space.context();
        let run = space.queue_run_for_test(bot, chat, owner.id);
        wait_run_for_control(&space, owner.id, bot, computer, run).await;
        assert_eq!(
            pause_screen(&context.workspace_env(), owner.id, bot).await,
            ScreenPauseOutcome::AlreadyPaused
        );

        // Another account's live control is never taken over.
        let other = account(false);
        let viewer = space.plane.screens.open(computer, bot, other.id);
        assert!(space.plane.screens.claim(&viewer.session).is_ok());
        assert_eq!(
            pause_screen(&context.workspace_env(), owner.id, bot).await,
            ScreenPauseOutcome::ScreenUnavailable
        );
    }

    #[tokio::test]
    async fn shared_local_takeover_by_another_bot_is_released_through_either_voice() {
        let (space, owner, computer, bot_a, bot_b, chat_a, chat_b, _link, _incoming) =
            shared_screen_space().await;
        let context = space.context();
        let screens = &space.plane.screens;
        // Bot A's voice paused the shared desktop first.
        let ScreenPauseOutcome::Paused { session: a_session } =
            pause_screen(&context.workspace_env(), owner.id, bot_a).await
        else {
            panic!("the shared Local screen pauses");
        };
        assert!(screens.holds(computer, bot_a, owner.id));
        // Bot B takes the same desktop over: the account's control moves to B.
        let viewer_b = screens.open_scoped(computer, bot_b, owner.id, true);
        assert!(screens.claim(&viewer_b.session).is_ok());
        assert!(!screens.holds(computer, bot_a, owner.id));
        assert!(screens.holds(computer, bot_b, owner.id));
        // Bot A's voice still sees the account's desktop as controlled, so
        // "I'm done" in A's conversation is not a silent no-op.
        let snapshot = screen_control_snapshot(&context.workspace_env(), owner.id, bot_a).unwrap();
        assert!(snapshot.controlled);
        assert_eq!(snapshot.computer, Some(computer));

        let run_a = space.queue_run_for_test(bot_a, chat_a, owner.id);
        wait_run_for_control(&space, owner.id, bot_a, computer, run_a).await;
        let run_b = space.queue_run_for_test(bot_b, chat_b, owner.id);
        wait_run_for_control(&space, owner.id, bot_b, computer, run_b).await;
        let before = events(&space).await.len();
        assert_eq!(
            resume_screen(
                &context.workspace_env(),
                context.run_wake(),
                owner.id,
                bot_a
            )
            .await,
            ScreenResumeOutcome::Resumed
        );
        assert!(!screens.holds(computer, bot_a, owner.id));
        assert!(!screens.controls_computer(computer, owner.id));
        assert!(!screens.holds(computer, bot_b, owner.id));
        assert!(!screens.controlled(computer, bot_a));
        // The release names the Bot that actually held the control and
        // resumes every shared screen's waiting Run, including A's.
        let recorded = events(&space).await;
        let released = &recorded[before..];
        assert!(released.iter().any(|event| {
            event.kind == EventKind::ScreenControl
                && event.data["action"] == json!("released")
                && event.data["bot"] == json!(bot_b)
        }));
        for run in [run_a, run_b] {
            assert!(
                released.iter().any(|event| {
                    event.kind == EventKind::RunResumed
                        && event.data["run"] == json!(run)
                        && event.data["reason"] == json!("control")
                }),
                "the shared screen release resumes Run {run}"
            );
        }
        // The internal pause session is no longer the control holder and the
        // control-only session has been reclaimed with its lease.
        assert!(!screens.is_control_only_for(&a_session, owner.id));
        assert!(!screens.controlled(computer, bot_b));
        // A second "I'm done" has nothing to release and records nothing.
        let before = recorded.len();
        assert_eq!(
            resume_screen(
                &context.workspace_env(),
                context.run_wake(),
                owner.id,
                bot_a
            )
            .await,
            ScreenResumeOutcome::NotControlling
        );
        assert_eq!(events(&space).await.len(), before);
    }

    #[tokio::test]
    async fn shared_local_other_account_control_and_unclaimed_request_are_left_alone() {
        let (space, owner, computer, bot_a, bot_b, _chat_a, _chat_b, _link, _incoming) =
            shared_screen_space().await;
        let context = space.context();
        let screens = &space.plane.screens;
        // Another account holds the shared desktop through Bot B.
        let other = account(false);
        let viewer_b = screens.open_scoped(computer, bot_b, other.id, true);
        assert!(screens.claim(&viewer_b.session).is_ok());
        assert!(screens.holds(computer, bot_b, other.id));
        // Bot A's owner sees no control of their own and cannot release it.
        let snapshot = screen_control_snapshot(&context.workspace_env(), owner.id, bot_a).unwrap();
        assert!(!snapshot.controlled);
        let before = events(&space).await.len();
        assert_eq!(
            resume_screen(
                &context.workspace_env(),
                context.run_wake(),
                owner.id,
                bot_a
            )
            .await,
            ScreenResumeOutcome::NotControlling
        );
        assert_eq!(events(&space).await.len(), before);
        assert!(screens.holds(computer, bot_b, other.id));
        assert_eq!(
            pause_screen(&context.workspace_env(), owner.id, bot_a).await,
            ScreenPauseOutcome::ScreenUnavailable
        );

        // An accepted-but-unclaimed Control request on Bot A is not a live
        // control: neither Bot A's nor Bot B's voice withdraws it.
        let (space, owner, computer, bot_a, bot_b, chat_a, _chat_b, _link, _incoming) =
            shared_screen_space().await;
        let context = space.context();
        let run = space.queue_run_for_test(bot_a, chat_a, owner.id);
        let request = wait_run_for_control_request(&space, owner.id, bot_a, computer, run);
        let before = events(&space).await.len();
        for bot in [bot_a, bot_b] {
            assert_eq!(
                resume_screen(&context.workspace_env(), context.run_wake(), owner.id, bot).await,
                ScreenResumeOutcome::NotControlling
            );
        }
        assert_eq!(events(&space).await.len(), before);
        let waiting = space.state.read().unwrap().runs[&run]
            .waiting
            .clone()
            .expect("the request is still waiting");
        assert_eq!(waiting.reason, RunWaitReason::ControlRequest);
        assert_eq!(waiting.request, Some(request));
        assert_eq!(waiting.answer, Some(ControlAnswer::TakeControl));
        assert!(!space.plane.screens.holds(computer, bot_a, owner.id));
        assert!(!space.plane.screens.controls_computer(computer, owner.id));
    }

    #[tokio::test]
    async fn closing_the_voice_session_keeps_grace_and_releases_after_it() {
        let (space, owner, computer, bot, chat, _link, _incoming) = screen_space().await;
        let space = Arc::new(space);
        space.plane.screens.use_fast_timings_for_test();
        space.plane.screens.set_grace(Duration::from_millis(30));
        let context = space.context();
        let ScreenPauseOutcome::Paused { session } =
            pause_screen(&context.workspace_env(), owner.id, bot).await
        else {
            panic!("the screen pauses");
        };
        let run = space.queue_run_for_test(bot, chat, owner.id);
        wait_run_for_control(&space, owner.id, bot, computer, run).await;

        close_voice_control(&space, owner.id, &session).await;
        let held = space
            .plane
            .screens
            .held_screen(computer, bot)
            .expect("the control waits through its grace");
        assert!(held.in_grace());
        assert!(space.plane.screens.controlled(computer, bot));
        assert!(!space.plane.screens.is_control_only_for(&session, owner.id));
        // The grace timer records the end and resumes the waiting Run.
        let mut released = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if !space.plane.screens.controlled(computer, bot) {
                released = true;
                break;
            }
        }
        assert!(released, "the two-minute grace still ends in time");
        let recorded = events(&space).await;
        assert!(recorded.iter().any(|event| {
            event.kind == EventKind::ScreenControl && event.data["action"] == json!("expired")
        }));
        assert!(recorded.iter().any(|event| {
            event.kind == EventKind::RunResumed
                && event.data["run"] == json!(run)
                && event.data["reason"] == json!("control")
        }));
    }

    #[tokio::test]
    async fn control_only_sessions_are_reclaimed_on_release_takeover_and_failed_claim() {
        let (space, owner, computer, bot, _chat, _link, _incoming) = screen_space().await;
        let context = space.context();

        // 1. UI release_held reclaims the control-only session cleanly.
        let ScreenPauseOutcome::Paused { session } =
            pause_screen(&context.workspace_env(), owner.id, bot).await
        else {
            panic!("pause should succeed");
        };
        assert!(space.plane.screens.is_control_only_for(&session, owner.id));
        assert!(space.plane.screens.watched_bots().is_empty());
        assert!(
            space
                .plane
                .screens
                .release_held(computer, bot, owner.id)
                .is_some()
        );
        assert!(
            !space.plane.screens.is_control_only_for(&session, owner.id),
            "release_held removes the control-only session"
        );
        assert!(space.plane.screens.watched_bots().is_empty());

        // 2. A viewer claim taking over the same account's control-only session
        //    reclaims the control-only session while keeping the viewer live.
        let ScreenPauseOutcome::Paused { session } =
            pause_screen(&context.workspace_env(), owner.id, bot).await
        else {
            panic!("pause should succeed");
        };
        let viewer = space
            .plane
            .screens
            .open_scoped(computer, bot, owner.id, true);
        let claim = space.plane.screens.claim(&viewer.session).unwrap();
        assert_eq!(
            claim,
            crate::screens::ControlClaim::TakenOver {
                previous: session.clone()
            }
        );
        assert!(
            !space.plane.screens.is_control_only_for(&session, owner.id),
            "takeover removes the superseded control-only session"
        );
        assert_eq!(space.plane.screens.watched_bots(), vec![(computer, bot)]);
        let _ = space.plane.screens.close(&viewer.session);
        let _ = space.plane.screens.release_held(computer, bot, owner.id);
        assert!(space.plane.screens.watched_bots().is_empty());

        // 3. A failed claim leaves no leaked control-only session behind.
        let other = account(false);
        let blocker = space
            .plane
            .screens
            .open_scoped(computer, bot, other.id, true);
        assert!(space.plane.screens.claim(&blocker.session).is_ok());
        let failed_session = space
            .plane
            .screens
            .open_control_only(computer, bot, owner.id, true);
        assert!(space.plane.screens.claim(&failed_session).is_err());
        let _ = space.plane.screens.close(&failed_session);
        assert!(
            !space
                .plane
                .screens
                .is_control_only_for(&failed_session, owner.id)
        );
        let _ = space.plane.screens.close(&blocker.session);
        let _ = space.plane.screens.release_held(computer, bot, other.id);
        assert!(space.plane.screens.watched_bots().is_empty());
    }

    #[tokio::test]
    async fn foreign_user_cannot_close_voice_control_or_see_controlled_snapshot() {
        let (space, owner, computer, bot, _chat, _link, _incoming) = screen_space().await;
        let other = account(false);
        {
            let mut state = space.state.write().unwrap();
            state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Everyone;
        }
        let space = Arc::new(space);
        let context = space.context();
        let ScreenPauseOutcome::Paused { session } =
            pause_screen(&context.workspace_env(), owner.id, bot).await
        else {
            panic!("owner pause should succeed");
        };

        // The owner sees controlled: true; a foreign user with Bot access sees false.
        assert!(
            screen_control_snapshot(&context.workspace_env(), owner.id, bot)
                .unwrap()
                .controlled
        );
        assert!(
            !screen_control_snapshot(&context.workspace_env(), other.id, bot)
                .unwrap()
                .controlled,
            "another user must not see the owner's control as their own"
        );

        // A foreign user's close_voice_control cannot terminate or downgrade the owner's lease.
        close_voice_control(&space, other.id, &session).await;
        assert!(space.plane.screens.is_control_only_for(&session, owner.id));
        let held = space
            .plane
            .screens
            .held_screen(computer, bot)
            .expect("owner lease remains live");
        assert!(
            !held.in_grace(),
            "foreign close_voice_control must not move owner lease into grace"
        );
        assert!(space.plane.screens.holds(computer, bot, owner.id));
    }

    #[tokio::test]
    async fn cross_bot_shared_local_computer_resume_releases_and_wakes_runs() {
        let (space, owner, computer, bot_a, chat_a, _link, _incoming) = screen_space().await;
        let (bot_b, chat_b) = (Id::new(), Id::new());
        space
            .record(
                Id::new(),
                "second-local-bot",
                vec![
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot_b, "owner": owner.id, "name": "Helper",
                            "computer": computer, "chat": chat_b,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat_b, "owner": owner.id, "bot": bot_b}),
                    ),
                ],
                json!({}),
            )
            .await;

        let context = space.context();
        let ScreenPauseOutcome::Paused { session } =
            pause_screen(&context.workspace_env(), owner.id, bot_a).await
        else {
            panic!("bot_a pause should succeed");
        };
        assert!(
            screen_control_snapshot(&context.workspace_env(), owner.id, bot_b)
                .unwrap()
                .controlled,
            "shared Local Computer control is visible from the sibling Bot"
        );

        let run_a = space.queue_run_for_test(bot_a, chat_a, owner.id);
        wait_run_for_control(&space, owner.id, bot_a, computer, run_a).await;

        // Releasing from bot_b releases the shared Local Computer lease held under bot_a.
        assert_eq!(
            resume_screen(
                &context.workspace_env(),
                context.run_wake(),
                owner.id,
                bot_b
            )
            .await,
            ScreenResumeOutcome::Resumed
        );
        assert!(!space.plane.screens.controls_computer(computer, owner.id));
        assert!(!space.plane.screens.is_control_only_for(&session, owner.id));
        let recorded = events(&space).await;
        assert!(recorded.iter().any(|event| {
            event.kind == EventKind::ScreenControl
                && event.data["action"] == json!("released")
                && event.data["bot"] == json!(bot_a)
        }));
        assert!(recorded.iter().any(|event| {
            event.kind == EventKind::RunResumed
                && event.data["run"] == json!(run_a)
                && event.data["reason"] == json!("control")
        }));
    }

    async fn control_request_space(kind: &str) -> (TestSpace, Account, Id, Id, Id, Id, Id) {
        let space = TestSpace::open().await;
        let owner = account(true);
        let (computer, bot, chat, root, run, request) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        space
            .record(
                Id::new(),
                "control-request-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": kind,
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner.id),
                        json!({"message": root, "chat": chat, "text": "help me sign in"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": run,
                            "message": root,
                        }),
                    )
                    .acting(owner.id),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": run,
                            "message": root,
                        }),
                    )
                    .acting(owner.id),
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "reason": RunWaitReason::ControlRequest,
                            "text": "Sign in to Notes.",
                            "request": request,
                        }),
                    )
                    .acting(owner.id),
                ],
                json!({}),
            )
            .await;
        (space, owner, computer, bot, chat, run, request)
    }

    #[tokio::test]
    async fn local_request_without_screen_control_records_handled_and_resumes() {
        let (space, owner, computer, _bot, _chat, run, request) =
            control_request_space("local").await;
        let handled = control_decide(
            &space.context().approvals_env(),
            &owner,
            Id::new(),
            "local-handled".to_owned(),
            run,
            request,
            true,
            false,
            None,
        )
        .await
        .expect("a Local request without screen control resumes as handled");

        assert_eq!(handled.result["status"], json!("declined"));
        assert_eq!(handled.result["run_status"], json!("running"));
        assert_eq!(handled.result["waiting"], json!(null));
        assert_eq!(
            handled.result["text"],
            json!(super::LOCAL_ASSISTANCE_HANDLED_MESSAGE)
        );
        assert!(handled.events.iter().any(|event| {
            event.kind == EventKind::MessageAdded
                && event.data["text"] == json!(super::LOCAL_ASSISTANCE_HANDLED_MESSAGE)
        }));
        assert!(handled.events.iter().any(|event| {
            event.kind == EventKind::RunWaiting && event.data["answer"] == json!("not_now")
        }));
        assert!(handled.events.iter().any(|event| {
            event.kind == EventKind::RunResumed
                && event.data["instruction"] == json!(super::LOCAL_ASSISTANCE_HANDLED_NOTE)
        }));
        let state = space.state.read().unwrap();
        assert_eq!(state.runs[&run].status, RunStatus::Running);
        assert!(state.runs[&run].waiting.is_none());
        assert!(!space.plane.screens.holds(computer, _bot, owner.id));
    }

    #[tokio::test]
    async fn hosted_request_still_waits_for_a_screen_claim() {
        let (space, owner, _computer, _bot, _chat, run, request) =
            control_request_space("hosted").await;
        let accepted = control_decide(
            &space.context().approvals_env(),
            &owner,
            Id::new(),
            "hosted-take-control".to_owned(),
            run,
            request,
            true,
            false,
            None,
        )
        .await
        .expect("a Hosted request still accepts a Screen claim");

        assert_eq!(accepted.result["status"], json!("taking_control"));
        assert_eq!(accepted.result["run_status"], json!("waiting"));
        assert_eq!(accepted.result["waiting"]["answer"], json!("take_control"));
        assert!(
            accepted
                .events
                .iter()
                .all(|event| event.kind != EventKind::RunResumed)
        );
    }

    #[tokio::test]
    async fn standalone_board_local_request_supports_cold_run() {
        let space = TestSpace::open().await;
        let (owner, computer, bot, chat, board, root, run, request) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "takeover-board-setup".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer, "owner": owner, "kind": "local",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot, "owner": owner, "name": "Scout",
                            "computer": computer, "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BoardCreated,
                        Author::User(owner),
                        json!({
                            "board": board, "owner": owner, "name": "Ops",
                            "standalone": true, "claimants": [], "tags": [],
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BoardGrantSet,
                        Author::User(owner),
                        json!({
                            "board": board,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root, "chat": board, "text": "check screen"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run, "chat": board, "bot": bot,
                            "command": run, "message": root,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run, "chat": board, "bot": bot,
                            "command": run, "message": root,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "reason": RunWaitReason::ControlRequest,
                            "text": "Please sign in.",
                            "request": request,
                        }),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();

        let owner_account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            role: neha::role::Role::Owner,
            is_admin: true,
        };
        // Declining while active succeeds, and after the Run finishes and leaves
        // Hot `state.runs`, a late takeover decision still resolves the cold
        // Standalone Board Run via SQL (`stale_request`) instead of NotFound.
        let declined = control_decide(
            &space.context().approvals_env(),
            &owner_account,
            Id::new(),
            "not-now-live-board".to_owned(),
            run,
            request,
            false,
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(declined.result["status"], json!("declined"));
        space
            .plane
            .store
            .append(neha_record_sql::store::AppendRequest::new(
                Id::new(),
                "takeover-board-finish".to_owned(),
                vec![
                    EventDraft::new(
                        EventKind::RunFinished,
                        Author::Bot(bot),
                        json!({"run": run, "status": "succeeded", "tainted": false}),
                    )
                    .acting(owner),
                ],
            ))
            .await
            .unwrap();
        assert!(
            !space.state.read().unwrap().runs.contains_key(&run),
            "terminal Run is evicted from Hot state"
        );
        let stale = control_decide(
            &space.context().approvals_env(),
            &owner_account,
            Id::new(),
            "not-now-cold-board".to_owned(),
            run,
            request,
            false,
            false,
            None,
        )
        .await
        .unwrap();
        assert_eq!(stale.result["status"], json!("stale_request"));
    }

    #[tokio::test]
    async fn a_solo_standalone_board_accepts_local_takeover_until_shared() {
        use crate::computer_link::{AccessCapabilities, ScreenDeclaration};

        let space = TestSpace::open().await;
        let (owner, other, computer, bot, board, root, run, request) = (
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
            Id::new(),
        );
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "solo-board-takeover-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(other),
                        json!({"display_name": "Bo", "is_admin": false}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": computer, "owner": owner, "kind": "local",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot, "owner": owner, "name": "Scout",
                            "computer": computer, "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::BoardCreated,
                        Author::User(owner),
                        json!({
                            "board": board, "owner": owner, "name": "Ops",
                            "standalone": true, "claimants": [], "tags": [],
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BoardGrantSet,
                        Author::User(owner),
                        json!({
                            "board": board,
                            "principal": {"kind": "bot", "id": bot},
                            "role": "post",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::User(owner),
                        json!({"message": root, "chat": board, "text": "check screen"}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run, "chat": board, "bot": bot,
                            "command": run, "message": root,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run, "chat": board, "bot": bot,
                            "command": run, "message": root,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "reason": RunWaitReason::ControlRequest,
                            "text": "Please sign in.",
                            "request": request,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;

        // A Local daemon that speaks local viewing and control makes the solo
        // Standalone Board's screen controllable.
        let (frames, _incoming) = tokio::sync::mpsc::channel(8);
        let _link = space.plane.links.connect_with_version(
            computer,
            frames,
            AccessCapabilities::SUPPORTED,
            None,
            None,
            ScreenDeclaration {
                available: Some(true),
                local_viewing: true,
                local_control: true,
                ..ScreenDeclaration::default()
            },
            neha::computer::CHANNEL_VERSION,
            None,
        );
        let owner_account = Account {
            id: owner,
            display_name: "Ada".to_owned(),
            role: neha::role::Role::Owner,
            is_admin: true,
        };
        let accepted = control_decide(
            &space.context().approvals_env(),
            &owner_account,
            Id::new(),
            "solo-board-take-control".to_owned(),
            run,
            request,
            true,
            false,
            None,
        )
        .await
        .expect("a solo Standalone Board accepts Local screen takeover");
        assert_eq!(accepted.result["status"], json!("taking_control"));
        assert_eq!(accepted.result["waiting"]["answer"], json!("take_control"));

        // A same-machine caller on a controllable Local Computer passes
        // `handled = true` and resolves directly instead of entering an
        // unclaimable `taking_control` wait.
        let handled = control_decide(
            &space.context().approvals_env(),
            &owner_account,
            Id::new(),
            "solo-board-same-machine-handled".to_owned(),
            run,
            request,
            true,
            true,
            None,
        )
        .await
        .expect("same-machine handled resolves a controllable Local Computer");
        assert_eq!(handled.result["status"], json!("declined"));
        assert_eq!(handled.result["run_status"], json!("running"));
        assert_eq!(
            handled.result["text"],
            json!(super::LOCAL_ASSISTANCE_HANDLED_MESSAGE)
        );
        // Put the Run back into ControlRequest so the shared-board assertion
        // below exercises the live wait.
        let second_request = Id::new();
        space
            .record(
                Id::new(),
                "solo-board-re-wait",
                vec![
                    EventDraft::new(
                        EventKind::RunWaiting,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "reason": RunWaitReason::ControlRequest,
                            "text": "Please sign in again.",
                            "request": second_request,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;

        // Adding a second human makes the Board shared; even an already
        // answerable request can no longer take Local control.
        space
            .record(
                Id::new(),
                "solo-board-share",
                vec![EventDraft::new(
                    EventKind::BoardGrantSet,
                    Author::User(owner),
                    json!({
                        "board": board,
                        "principal": {"kind": "user", "id": other},
                        "role": "post",
                    }),
                )],
                json!({}),
            )
            .await;
        let Err(refused) = control_decide(
            &space.context().approvals_env(),
            &owner_account,
            Id::new(),
            "shared-board-take-control".to_owned(),
            run,
            second_request,
            true,
            false,
            None,
        )
        .await
        else {
            panic!("a shared Board must keep its Local screen read-only");
        };
        assert_eq!(refused.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(
            refused.message().contains("read-only"),
            "unexpected error: {refused:?}"
        );
    }

    #[tokio::test]
    async fn control_release_refuses_a_screen_nobody_controls() {
        let (space, owner, _computer, bot, _chat, _link, _incoming) = screen_space().await;
        let context = space.context();
        let before = events(&space).await.len();
        let error = refused(
            super::control_release(
                &context.approvals_env(),
                &owner,
                Id::new(),
                "release-unheld".to_owned(),
                bot,
                None,
            )
            .await,
        );
        assert_eq!(error.code(), neha::error::ErrorCode::Conflict);
        assert_eq!(events(&space).await.len(), before);
    }

    #[tokio::test]
    async fn control_release_refuses_a_bot_without_a_screen() {
        let space = TestSpace::open().await;
        let owner = account(true);
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        space
            .record(
                Id::new(),
                "no-screen-release-setup",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                            "name": "Worker",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let context = space.context();
        let error = refused(
            super::control_release(
                &context.approvals_env(),
                &owner,
                Id::new(),
                "release-no-screen".to_owned(),
                bot,
                None,
            )
            .await,
        );
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    }
}
