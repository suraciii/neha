//! The caller's recorded sending preferences.
//!
//! A preference is the User's own: it changes how that User's next Message
//! behaves while its Bot's Run works, and it never changes another User's
//! send. The record is authoritative, so a second device reads the same value.

use neha::id::Id;
use neha::record::{ApprovalMode, Author, EventDraft, EventKind, InFlightMode};
use serde_json::json;

use crate::identity::Account;
use crate::server::ApiError;

use super::{CommandContext, Outcome, append, recorded_outcome, replay_owned};

/// Reads the caller's sending preferences.
pub(super) async fn preference_list(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let (mode, approval_mode) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            state.in_flight_mode(account.id),
            state.approval_mode(account.id),
        )
    };
    let provider = {
        let configured = context.config.approvals.review_model.as_deref();
        match context.state.read() {
            Ok(state) => crate::bot::run::auto_review::review_provider(&state, configured),
            Err(_) => None,
        }
    };
    let auto_review_available = match provider {
        Some(provider) => context.secrets.provider_key(provider).await.is_ok(),
        None => false,
    };
    Ok(Outcome {
        committed: None,
        result: json!({
            "in_flight_mode": mode,
            "approval_mode": approval_mode,
            "auto_review_available": auto_review_available,
        }),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Changes how the caller's next Message behaves while its Bot's Run works.
pub(super) async fn preference_set(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    in_flight_mode: InFlightMode,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let result = json!({"user": account.id, "in_flight_mode": in_flight_mode});
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::UserInFlightMode,
            Author::User(account.id),
            json!({"user": account.id, "in_flight_mode": in_flight_mode}),
        )],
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
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes how often the caller's Bots ask before acting.
pub(super) async fn preference_set_approval_mode(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    approval_mode: ApprovalMode,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let result = json!({"user": account.id, "approval_mode": approval_mode});
    let appended = append(
        context.store,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::UserApprovalMode,
            Author::User(account.id),
            json!({"user": account.id, "approval_mode": approval_mode}),
        )],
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
        queued: Vec::new(),
        events: appended.events,
    })
}
