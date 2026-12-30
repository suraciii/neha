//! The acting User's answer to a Question.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, QuestionAnswer, QuestionDecision};
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::conversation::drafts::MessageDraft;
use neha_record::state::{QuestionRefusal, RunStatus, StateAccess};

use neha_space_api::responses::{QuestionDecideResult, QuestionDecideStatus};

use crate::commands::{
    ApprovalsEnv, Outcome, append, can_use_bot_or_not_found, json_error, recorded_outcome,
    replay_owned, store_error,
};

/// Answers or skips one Question as its acting User.
pub(crate) async fn question_decide(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    question: Id,
    decision: QuestionAnswer,
    source_channel: Option<neha::record::MessageSourceChannel>,
) -> Result<Outcome, ApiError> {
    let decision: QuestionDecision = decision.into();
    let _answers = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let hot_view = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.question(question).cloned()
    };
    let view = match hot_view {
        Some(view) => view,
        None => {
            let projected = context
                .core
                .store
                .reader()
                .question_by_id(question)
                .await
                .map_err(store_error)?
                .ok_or_else(|| ApiError::not_found("no such Question"))?;
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if !state.bots.contains_key(&projected.bot)
                || neha_record::state::StateAccess::container_kind(&*state, projected.chat)
                    .is_none()
            {
                return Err(ApiError::not_found("no such Question"));
            }
            projected
        }
    };
    let group = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        match state.question_refusal(&view, account.id) {
            // Board answers are Thread-scoped as well.
            None => neha_record::state::StateAccess::is_threaded_container(&*state, view.chat),
            Some(QuestionRefusal::Writer) => {
                return Err(ApiError::forbidden(
                    "only a Group writer answers a Question",
                ));
            }
            Some(QuestionRefusal::Acting) => {
                return Err(ApiError::forbidden(
                    "only the User the Bot acts for answers a Question",
                ));
            }
            Some(QuestionRefusal::Unreachable) => {
                return Err(ApiError::not_found("no such Question"));
            }
        }
    };
    if !group {
        can_use_bot_or_not_found(context.core.state, view.bot, account.id)?;
    }
    view.input
        .validate_decision(&decision)
        .map_err(|error| match error {
            neha::record::EventDataError::Data(message) => ApiError::invalid_argument(message),
            other => ApiError::invalid_argument(other.to_string()),
        })?;
    let _gate = context.core.runs.gate(view.bot).await;
    let (view, run, due) = {
        let state = context
            .core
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
            neha_bot::expiry::due_request_with(
                &state,
                &context.core.expiry,
                neha_record::state::waits::ExpirableWait::Question(question),
                None,
                None,
            ),
        )
    };
    if let Some(due) = due {
        let result = serde_json::to_value(QuestionDecideResult {
            question,
            run: Some(run.id),
            user: account.id,
            decision: None,
            status: Some(QuestionDecideStatus::Expired),
        })
        .map_err(json_error)?;
        let appended = append(
            context.core.store,
            account.id,
            command_id,
            fingerprint,
            vec![neha_bot::expiry::expiry_draft(due)],
            Some(result.clone()),
            None,
        )
        .await?;
        if appended.existing {
            return recorded_outcome(context.core.store, command_id).await;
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
            .with_source_channel(source_channel)
            .into_draft(),
        );
    }
    let result = serde_json::to_value(QuestionDecideResult {
        question,
        run: Some(run.id),
        user: account.id,
        decision: Some(decision),
        status: None,
    })
    .map_err(json_error)?;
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
        queued: vec![view.bot],
        events: appended.events,
    })
}

/// Answers `question_list`: every Question of one Conversation the caller
/// reads. A Conversation the caller cannot read reads as missing.
pub(crate) async fn question_list_command(
    context: &ApprovalsEnv<'_>,
    account: &Account,
    conversation: Id,
) -> Result<Outcome, ApiError> {
    {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(conversation, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    let views = context
        .core
        .store
        .reader()
        .questions_in(conversation, None)
        .await
        .map_err(store_error)?;
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let views = views
        .into_iter()
        .map(|view| {
            let audience = state.question_audience(&view, account.id);
            let mut value = serde_json::to_value(&view).map_err(json_error)?;
            if let Some(object) = value.as_object_mut() {
                object.insert("direct".to_owned(), serde_json::json!(audience.direct));
                object.insert(
                    "can_answer".to_owned(),
                    serde_json::json!(audience.can_answer),
                );
                object.insert("waiting_on".to_owned(), serde_json::json!(view.acting));
            }
            Ok(value)
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let result = serde_json::to_value(views).map_err(json_error)?;
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}
