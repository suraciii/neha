//! The caller's own plain-language approval exceptions.
//!
//! An exception is User-wide: it spans every Bot that acts for the User. The
//! record is authoritative, so a second device reads the same rules and a
//! retried command replays the answer the first attempt recorded.

use neha::id::Id;
use neha::record::{
    Author, BUILTIN_PAYMENTS_EXCEPTION_ID, EventDraft, EventKind,
    MAX_APPROVAL_EXCEPTION_TEXT_CHARS, MAX_APPROVAL_EXCEPTIONS, RuleEffect,
};
use neha::time::Timestamp;
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::ApprovalExceptionView;

use super::{CommandContext, Outcome, append, recorded_outcome, replay_owned};

/// Builds the result a command answers and records.
///
/// The recorded copy names its User so [`replay_owned`] authorizes a retry;
/// the answered copy keeps only the declared result shape.
fn answer(account: Id, mut views: Vec<ApprovalExceptionView>) -> (Value, Value) {
    sort_views(&mut views);
    let public = json!({"approval_exceptions": views});
    let mut recorded = public.clone();
    recorded["user"] = json!(account);
    (public, recorded)
}

/// Removes the internal owner field from a replayed outcome.
fn public_outcome(mut outcome: Outcome) -> Outcome {
    if let Some(object) = outcome.result.as_object_mut() {
        object.remove("user");
    }
    outcome
}

/// Orders the built-in payment exception first and custom rules by creation.
fn sort_views(views: &mut [ApprovalExceptionView]) {
    views.sort_by(|left, right| {
        let left_builtin = left.id == BUILTIN_PAYMENTS_EXCEPTION_ID;
        let right_builtin = right.id == BUILTIN_PAYMENTS_EXCEPTION_ID;
        right_builtin
            .cmp(&left_builtin)
            .then_with(|| left.created_at.cmp(&right.created_at))
            .then_with(|| left.id.cmp(&right.id))
    });
}

/// Returns the built-in payment exception view as its default.
fn builtin_view(enabled: bool) -> ApprovalExceptionView {
    ApprovalExceptionView {
        id: BUILTIN_PAYMENTS_EXCEPTION_ID.to_owned(),
        effect: RuleEffect::Ask,
        text: String::new(),
        enabled,
        created_at: 0,
    }
}

/// Adds a custom approval exception for the caller.
pub(super) async fn add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    effect: RuleEffect,
    text: String,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(public_outcome(outcome));
    }
    let text = text.trim().to_owned();
    let chars = text.chars().count();
    if chars == 0 {
        return Err(ApiError::invalid_argument(
            "an approval exception needs text",
        ));
    }
    if chars > MAX_APPROVAL_EXCEPTION_TEXT_CHARS {
        return Err(ApiError::invalid_argument(format!(
            "an approval exception can carry at most {MAX_APPROVAL_EXCEPTION_TEXT_CHARS} characters"
        )));
    }
    // Exception changes serialize together so two clients cannot exceed the
    // custom limit or race the same stored row.
    let _decisions = context.locks().approvals().await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(public_outcome(outcome));
    }
    let id = Id::new().to_string();
    let created_at = Timestamp::now().as_microseconds();
    let (public, recorded) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if state.custom_approval_exception_count(account.id) >= MAX_APPROVAL_EXCEPTIONS {
            return Err(ApiError::invalid_argument(format!(
                "a User may keep at most {MAX_APPROVAL_EXCEPTIONS} custom approval exceptions"
            )));
        }
        let mut views = state.approval_exceptions_of(account.id);
        views.push(ApprovalExceptionView {
            id: id.clone(),
            effect,
            text: text.clone(),
            enabled: true,
            created_at,
        });
        answer(account.id, views)
    };
    let draft = EventDraft::new(
        EventKind::ApprovalExceptionAdded,
        Author::User(account.id),
        json!({
            "user": account.id,
            "id": id,
            "effect": effect,
            "text": text,
            "enabled": true,
            "created_at": created_at,
        }),
    );
    let appended = append(
        context.store(),
        command_id,
        fingerprint,
        vec![draft],
        Some(recorded),
        None,
    )
    .await?;
    if appended.existing {
        return Ok(public_outcome(
            recorded_outcome(context.store(), command_id).await?,
        ));
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: public,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Removes one of the caller's approval exceptions.
pub(super) async fn remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    id: String,
) -> Result<Outcome, ApiError> {
    let _decisions = context.locks().approvals().await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(public_outcome(outcome));
    }
    let (public, recorded) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // Only a stored row may be removed. The built-in payments row exists
        // only while it is turned off; a foreign User's rule looks exactly
        // like a missing one.
        if state.approval_exception_row(account.id, &id).is_none() {
            return Err(ApiError::invalid_argument("no such approval exception"));
        }
        let views = state.approval_exceptions_of(account.id);
        let updated = if id == BUILTIN_PAYMENTS_EXCEPTION_ID {
            // Deleting the stored off row restores the built-in default.
            views
                .into_iter()
                .map(|view| {
                    if view.id == BUILTIN_PAYMENTS_EXCEPTION_ID {
                        builtin_view(true)
                    } else {
                        view
                    }
                })
                .collect()
        } else {
            views.into_iter().filter(|view| view.id != id).collect()
        };
        answer(account.id, updated)
    };
    let draft = EventDraft::new(
        EventKind::ApprovalExceptionRemoved,
        Author::User(account.id),
        json!({"user": account.id, "id": id}),
    );
    let appended = append(
        context.store(),
        command_id,
        fingerprint,
        vec![draft],
        Some(recorded),
        None,
    )
    .await?;
    if appended.existing {
        return Ok(public_outcome(
            recorded_outcome(context.store(), command_id).await?,
        ));
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: public,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Turns one approval exception on or off.
pub(super) async fn toggle(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    id: String,
    enabled: bool,
) -> Result<Outcome, ApiError> {
    let _decisions = context.locks().approvals().await;
    if let Some(outcome) = replay_owned(context.store(), command_id, &fingerprint, account).await? {
        return Ok(public_outcome(outcome));
    }
    let (public, recorded) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // The built-in payments rule always exists, whether stored on or off.
        // A custom rule must have a stored row, and another User's rule reads
        // as missing rather than leaking its existence.
        if id != BUILTIN_PAYMENTS_EXCEPTION_ID
            && state.approval_exception_row(account.id, &id).is_none()
        {
            return Err(ApiError::invalid_argument("no such approval exception"));
        }
        let mut views = state.approval_exceptions_of(account.id);
        let Some(view) = views.iter_mut().find(|view| view.id == id) else {
            return Err(ApiError::invalid_argument("no such approval exception"));
        };
        view.enabled = enabled;
        if view.id == BUILTIN_PAYMENTS_EXCEPTION_ID {
            *view = builtin_view(enabled);
        }
        answer(account.id, views)
    };
    let draft = EventDraft::new(
        EventKind::ApprovalExceptionToggled,
        Author::User(account.id),
        json!({
            "user": account.id,
            "id": id,
            "enabled": enabled,
        }),
    );
    let appended = append(
        context.store(),
        command_id,
        fingerprint,
        vec![draft],
        Some(recorded),
        None,
    )
    .await?;
    if appended.existing {
        return Ok(public_outcome(
            recorded_outcome(context.store(), command_id).await?,
        ));
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: public,
        queued: Vec::new(),
        events: appended.events,
    })
}
