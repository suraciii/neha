//! The acting User's answer to a Question.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, GroupRole, QuestionDecision};
use serde_json::json;

use crate::conversation::drafts::MessageDraft;
use crate::identity::Account;
use crate::server::ApiError;
use crate::state::RunStatus;

use super::{
    CommandContext, Outcome, append, can_use_bot_or_not_found, recorded_outcome, replay_owned,
    store_error,
};

/// Answers or skips one Question as its acting User.
pub(super) async fn question_decide(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    question: Id,
    decision: QuestionDecision,
) -> Result<Outcome, ApiError> {
    let _answers = context.approvals.lock().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let hot_view = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.question(question).cloned()
    };
    let view = match hot_view {
        Some(view) => view,
        None => {
            let projected = context
                .store
                .reader()
                .question_by_id(question)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::not_found("no such Question"))?;
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if !state.bots.contains_key(&projected.bot)
                || (!state.chats.contains_key(&projected.chat)
                    && !state.groups.contains_key(&projected.chat))
            {
                return Err(ApiError::not_found("no such Question"));
            }
            projected
        }
    };
    let group = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let group = state.groups.contains_key(&view.chat);
        if group {
            if !state
                .group_role(view.chat, account.id)
                .is_some_and(|role| role.includes(GroupRole::Post))
            {
                return Err(ApiError::forbidden(
                    "only a Group writer answers a Question",
                ));
            }
        } else if view.acting != account.id {
            return Err(ApiError::forbidden(
                "only the User the Bot acts for answers a Question",
            ));
        }
        if !state.can_act_in_conversation(view.chat, view.bot, account.id) {
            return Err(ApiError::not_found("no such Question"));
        }
        group
    };
    if !group {
        can_use_bot_or_not_found(context, view.bot, account.id)?;
    }
    decision
        .validate()
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    if let QuestionDecision::Answered {
        option: Some(option),
        ..
    } = &decision
        && !view
            .input
            .options
            .as_ref()
            .is_some_and(|options| options.get(*option).is_some())
    {
        return Err(ApiError::invalid_argument(
            "an option answer names one of the Question's options",
        ));
    }
    let _gate = context.runs.gate(view.bot).await;
    let (view, run, due) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let Some(view) = state.question(question).cloned() else {
            return Err(ApiError::conflict("the Question is already answered"));
        };
        if !view.pending() {
            return Err(ApiError::conflict("the Question is already answered"));
        }
        let Some(run) = state.runs.get(&view.run).cloned() else {
            return Err(ApiError::conflict(
                "the run no longer waits for this Question",
            ));
        };
        if run.status != RunStatus::Waiting || run.question != Some(question) {
            return Err(ApiError::conflict(
                "the run no longer waits for this Question",
            ));
        }
        (
            view,
            run,
            crate::expiry::due_request(
                &state,
                &context.expiry,
                crate::state::waits::ExpirableWait::Question(question),
            ),
        )
    };
    if let Some(due) = due {
        let result = json!({
            "question": question,
            "run": run.id,
            "user": account.id,
            "status": "expired",
        });
        let appended = append(
            context.store,
            context.state,
            command_id,
            fingerprint,
            vec![crate::expiry::expiry_draft(due)],
            Some(result.clone()),
            None,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.store, command_id).await;
        }
        return Ok(Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: vec![view.bot],
            events: appended.events,
        });
    }
    let answer = Id::new();
    let mut drafts = vec![
        EventDraft::new(
            EventKind::QuestionDecided,
            Author::User(account.id),
            json!({
                "question": question,
                "run": run.id,
                "user": account.id,
                "message": if matches!(decision, QuestionDecision::Answered { .. }) {
                    Some(answer)
                } else {
                    None
                },
                "decision": decision,
            }),
        )
        .acting(account.id),
    ];
    if let Some(task) = crate::commands::task_transition_for_run(
        context.store,
        context.state,
        &run,
        neha::record::TaskState::Claimed,
    )
    .await?
    {
        drafts.insert(0, task);
    }
    if let QuestionDecision::Answered { text, .. } = &decision {
        drafts.insert(
            0,
            MessageDraft::user_answer(
                account.id,
                run.chat,
                answer,
                text.to_owned(),
                run.id,
                view.message,
            )
            .into_draft(),
        );
    }
    let result = json!({
        "question": question,
        "run": run.id,
        "user": account.id,
        "decision": decision,
    });
    let appended = append(
        context.store,
        context.state,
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
        queued: vec![view.bot],
        events: appended.events,
    })
}
