//! Answers and releases a Run's screen takeover request.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde_json::{Value, json};

use crate::commands::{
    CommandContext, Outcome, append, can_use_bot_or_not_found, json_error, recorded_outcome,
    replay_owned, store_error,
};
#[cfg(any(test, feature = "test-support"))]
use crate::commands::{pause_release_before_resume, pause_withdraw_before_answer};
use crate::conversation::drafts::MessageDraft;
use crate::identity::Account;
use crate::server::{ApiError, control_change_draft, notify_control_change};

/// Answers one run's takeover request.
///
/// Take control records the User's acceptance and changes nothing else: the
/// request stays answerable and visible until a claim for that User takes the
/// screen, which turns it into a wait for control. Not now records the
/// answer and resumes the run with the sentence that says the User could not
/// take over; after an acceptance the same answer withdraws it.
pub(crate) async fn takeover_decide(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    run: Id,
    request: Id,
    take_control: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    // The answer is a wait transition of one run on one screen: the screen's
    // guard is held from the read through the append, so a claim, a release,
    // and another answer to the same request are ordered with it and can never
    // record incompatible answers.
    let hot_first = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.runs.get(&run).cloned().map(|first| {
            let group = state.groups.contains_key(&first.chat);
            (first, group)
        })
    };
    let (first, group) = match hot_first {
        Some(found) => found,
        None => {
            let projected = context
                .store
                .reader()
                .run_by_id(run)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::not_found("no such run"))?;
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if !state.bots.contains_key(&projected.bot)
                || (!state.chats.contains_key(&projected.chat)
                    && !state.groups.contains_key(&projected.chat))
            {
                return Err(ApiError::not_found("no such run"));
            }
            let group = state.groups.contains_key(&projected.chat);
            (projected, group)
        }
    };
    if first.acting != account.id {
        return Err(ApiError::forbidden(
            "only the User the Bot acts for answers a takeover request",
        ));
    }
    if group {
        let allowed = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.can_act_in_conversation(first.chat, first.bot, account.id)
        };
        if !allowed {
            return Err(ApiError::not_found("no such run"));
        }
    } else {
        // Taking the Bot's access away takes the right to answer for its Run.
        can_use_bot_or_not_found(context, first.bot, account.id)?;
    }
    let computer = first
        .computer
        .ok_or_else(|| ApiError::internal("the run has no Computer"))?;
    let ordering = context
        .screens
        .lock_control(computer, first.bot)
        .await
        .map_err(|_| ApiError::internal("state lock"))?;
    // One answer per request, even when two clients answer at once.
    let _decisions = context.locks.approvals().await;
    let hot_view = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if take_control
            && let Some(machine) = state.computers.get(&computer)
            && machine.kind == "local"
            && (machine.owner != account.id
                || state.owned_bot(first.bot, account.id).is_none()
                || state.groups.contains_key(&first.chat)
                || !context.links.supports_local_control(computer))
        {
            return Err(ApiError::invalid_argument("this Local screen is read-only"));
        }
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
        wait.reason == neha::record::RunWaitReason::Takeover && wait.request == Some(request)
    }) else {
        drop(ordering);
        return current_takeover(
            context,
            command_id,
            fingerprint,
            account,
            &view,
            "stale_request",
        )
        .await;
    };
    if waiting.answer == Some(neha::record::TakeoverAnswer::NotNow) {
        drop(ordering);
        return current_takeover(
            context,
            command_id,
            fingerprint,
            account,
            &view,
            "already_resolved",
        )
        .await;
    }
    let mut drafts = Vec::new();
    let mut result = json!({
        "run": run,
        "user": account.id,
        "request": request,
    });
    if take_control {
        result["status"] = json!("taking_control");
        // A second Take control for the same request is the same acceptance:
        // it records nothing new and answers with the state it found.
        if waiting.answer.is_some() {
            drop(ordering);
            return current_takeover(
                context,
                command_id,
                fingerprint,
                account,
                &view,
                "taking_control",
            )
            .await;
        }
        drafts.push(
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(account.id),
                json!({
                    "run": run,
                    "reason": neha::record::RunWaitReason::Takeover,
                    "text": waiting.text,
                    "answer": neha::record::TakeoverAnswer::TakeControl,
                    "request": request,
                }),
            )
            .acting(account.id),
        );
        let mut result_waiting = json!({
            "reason": "takeover",
            "text": waiting.text,
            "answer": "take_control",
            "request": request,
        });
        // A User who already holds this screen (including inside the
        // reconnect grace) takes the screen by accepting: the accepted
        // request becomes the wait for control now, in the same append, so a
        // release that follows resumes the run instead of leaving the Card
        // waiting for a claim the panel will not send.
        if context.screens.holds(computer, view.bot, account.id) {
            drafts.push(
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::User(account.id),
                    json!({
                        "run": run,
                        "reason": neha::record::RunWaitReason::Control,
                        "answer": neha::record::TakeoverAnswer::TakeControl,
                        "request": request,
                    }),
                )
                .acting(account.id),
            );
            result_waiting = json!({
                "reason": "control",
                "answer": "take_control",
                "request": request,
            });
        }
        result["waiting"] = result_waiting;
        result["run_status"] = serde_json::to_value(view.status).map_err(json_error)?;
    } else {
        // Not now is the User's words in the Chat; the run reads the sentence
        // the prompt carries and continues without them. An accepted request
        // is withdrawn the same way: the User is done without the screen.
        let message = Id::new();
        let text = "Not now. Continue without me, and try another way if you can.";
        drafts.push(
            MessageDraft::user_reply(account.id, view.chat, message, text.to_owned(), run)
                .into_draft(),
        );
        if let Some(task) = crate::commands::task_transition_for_run(
            context.store,
            context.state,
            &view,
            neha::record::TaskState::Claimed,
        )
        .await?
        {
            drafts.push(task);
        }
        drafts.push(
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(account.id),
                json!({
                    "run": run,
                    "reason": neha::record::RunWaitReason::Takeover,
                    "text": waiting.text,
                    "answer": neha::record::TakeoverAnswer::NotNow,
                    "request": request,
                }),
            )
            .acting(account.id),
        );
        drafts.push(crate::screens::run_resumed_draft(
            &view,
            neha::record::RunResumeReason::TakeoverDeclined,
            crate::state::TAKEOVER_DECLINED_NOTE,
        ));
        result["status"] = json!("declined");
        result["message"] = json!(message);
        result["text"] = json!(text);
        result["run_status"] = json!(crate::state::RunStatus::Running);
        result["waiting"] = Value::Null;
    }
    let queued = if take_control {
        Vec::new()
    } else {
        vec![view.bot]
    };
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    drop(ordering);
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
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
async fn current_takeover(
    context: &CommandContext<'_>,
    command_id: Id,
    fingerprint: String,
    account: &Account,
    view: &crate::state::RunView,
    status: &str,
) -> Result<Outcome, ApiError> {
    let mut result = json!({
        "run": view.id,
        "user": account.id,
        "status": status,
        "run_status": view.status,
    });
    result["waiting"] = serde_json::to_value(&view.waiting).map_err(json_error)?;
    // An idempotent answer still owes a retry the same reply.
    context
        .store
        .record_command_result(command_id, &fingerprint, result.clone())
        .await
        .map_err(store_error)?;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// The drafts that turn the takeover requests one User accepted on a screen
/// into waits for that screen, when their claim took it.
pub(crate) fn claim_takeover_drafts(
    state: crate::state::StateRef<'_>,
    computer: Id,
    bot: Id,
    user: Id,
) -> Vec<EventDraft> {
    let Ok(state) = state.read() else {
        return Vec::new();
    };
    state
        .accepted_takeovers(computer, bot, user)
        .iter()
        .map(|run| {
            let request = run.waiting.as_ref().and_then(|wait| wait.request);
            EventDraft::new(
                EventKind::RunWaiting,
                Author::User(user),
                json!({
                    "run": run.id,
                    "reason": neha::record::RunWaitReason::Control,
                    "answer": neha::record::TakeoverAnswer::TakeControl,
                    "request": request,
                }),
            )
            .acting(user)
        })
        .collect()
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
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let computer = {
        let state = context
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
        if !(context.links.offers_screen(computer, &computer_view.kind)
            || (computer_view.kind == "local"
                && computer_view.owner == account.id
                && context.links.supports_local_control(computer)))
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
        .screens
        .lock_control(computer, bot)
        .await
        .map_err(|_| ApiError::internal("state lock"))?;
    let Some(change) = context
        .screens
        .release_held_intent(computer, bot, account.id)
    else {
        // The screen's guard stays held: answering the accepted takeover is a
        // wait transition of the same screen, ordered with every claim and
        // with a claim's conversion of the same request.
        return release_unclaimed_takeover(
            context,
            account,
            command_id,
            fingerprint,
            bot,
            computer,
            ordering,
        )
        .await;
    };
    let resumed = crate::screens::control_resume_drafts(
        context.store,
        context.state,
        change.computer(),
        change.bot(),
    )
    .await
    .map_err(store_error)?;
    // The release reads the waits its screen held, then records them: the
    // screen's guard stays held across both, so another resume path cannot
    // record a second resume for the same wait in between.
    #[cfg(any(test, feature = "test-support"))]
    pause_release_before_resume(change.computer()).await;
    let mut drafts = vec![control_change_draft(&change)];
    drafts.extend(resumed.iter().cloned());
    let result = json!({
        "user": account.id,
        "bot": bot,
        "computer": computer,
        "session": change.session(),
        "action": change.action(),
        "resumed": !resumed.is_empty(),
    });
    // The record takes the change and the resumes it settles before the live
    // lease moves or the Computer hears the release: a store failure leaves
    // the control held, so a retry records one release and wakes the run.
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        drop(ordering);
        return recorded_outcome(context.store, command_id).await;
    }
    let released = context.screens.release_held(computer, bot, account.id);
    debug_assert!(
        released.is_some(),
        "the screen's guard holds the control the release planned on"
    );
    notify_control_change(context.links, context.state, &change);
    drop(ordering);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: crate::screens::control::resumed_bots(&resumed),
        events: appended.events,
    })
}

/// Answers the accepted takeover a release finds where no control is held.
///
/// The User accepted the Bot's request but the screen was never claimed, so
/// there is nothing to give back. Their I'm done still ends the request: the
/// run continues without them, and the command reports that instead of a
/// conflict. A request nobody answered, and a screen nobody controls, are
/// reported as the state they are.
async fn release_unclaimed_takeover(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    computer: Id,
    _ordering: tokio::sync::OwnedMutexGuard<()>,
) -> Result<Outcome, ApiError> {
    let (accepted, unanswered) = {
        let state = context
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
                            wait.reason == neha::record::RunWaitReason::Takeover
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
                "the Bot is waiting for your answer to its takeover request",
            ));
        }
        return Err(ApiError::conflict("you are not controlling this screen"));
    };
    let request = run
        .waiting
        .as_ref()
        .and_then(|wait| wait.request)
        .ok_or_else(|| ApiError::internal("an accepted takeover names its request"))?;
    // The screen's guard stays held by the caller, so a claim that wants to
    // convert this same accepted request is ordered after this withdrawal.
    #[cfg(any(test, feature = "test-support"))]
    pause_withdraw_before_answer(computer).await;
    let message = Id::new();
    let text = "Not now. Continue without me, and try another way if you can.";
    let result = json!({
        "user": account.id,
        "bot": bot,
        "computer": computer,
        "session": Value::Null,
        "action": "withdrawn",
        "run": run.id,
        "request": request,
        "message": message,
        "text": text,
    });
    let mut drafts = vec![
        MessageDraft::user_reply(account.id, run.chat, message, text.to_owned(), run.id)
            .into_draft(),
    ];
    if let Some(task) = crate::commands::task_transition_for_run(
        context.store,
        context.state,
        &run,
        neha::record::TaskState::Claimed,
    )
    .await?
    {
        drafts.push(task);
    }
    drafts.push(
        EventDraft::new(
            EventKind::RunWaiting,
            Author::User(account.id),
            json!({
                "run": run.id,
                "reason": neha::record::RunWaitReason::Takeover,
                "text": run.waiting.as_ref().and_then(|wait| wait.text.clone()),
                "answer": neha::record::TakeoverAnswer::NotNow,
                "request": request,
            }),
        )
        .acting(account.id),
    );
    drafts.push(crate::screens::run_resumed_draft(
        &run,
        neha::record::RunResumeReason::TakeoverDeclined,
        crate::state::TAKEOVER_DECLINED_NOTE,
    ));
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: vec![bot],
        events: appended.events,
    })
}
