//! Command commits.
//!
//! One append records a command's events, result, confirmations, and Vault
//! value changes in the Store's transaction. After a new append succeeds, the
//! same events update the in-process projection; a replay leaves that projection
//! untouched.

use neha::id::Id;
use neha::record::{Event, EventDraft};
use serde_json::Value;

use crate::error::ApiError;
use crate::store::{
    AppendRequest, AppendResult, ProjectedStore, Projection, SecretWrite, VaultValueWrite,
};

mod plan;
pub(crate) use plan::CommitRoutingMeta;
#[cfg(test)]
pub(crate) use plan::{
    ApprovalRoutingMeta, QuestionRoutingMeta, RunRoutingMeta, VaultRequestRoutingMeta,
};
#[allow(unused_imports)]
pub(crate) use plan::{CommitPlan, CommitPlanError};

pub(crate) async fn append(
    store: &ProjectedStore,
    command: Id,
    fingerprint: String,
    drafts: Vec<EventDraft>,
    result: Option<Value>,
    confirmation: Option<(Id, Value)>,
) -> Result<AppendResult, ApiError> {
    append_confirming(
        store,
        command,
        fingerprint,
        drafts,
        result,
        confirmation.into_iter().collect(),
    )
    .await
}

/// Appends one command's events with Vault value changes in the same transaction.
pub(crate) async fn append_with_vault(
    store: &ProjectedStore,
    command: Id,
    fingerprint: String,
    drafts: Vec<EventDraft>,
    result: Option<Value>,
    vault_writes: Vec<VaultValueWrite>,
) -> Result<AppendResult, ApiError> {
    let mut request =
        AppendRequest::new(command, fingerprint, drafts).with_vault_writes(vault_writes);
    if let Some(result) = result {
        request = request.with_result(result);
    }
    append_request(store, request).await
}

/// Appends one command's events with auxiliary secret changes in the same transaction.
pub(crate) async fn append_with_secrets(
    store: &ProjectedStore,
    command: Id,
    fingerprint: String,
    drafts: Vec<EventDraft>,
    result: Option<Value>,
    secret_writes: Vec<SecretWrite>,
) -> Result<AppendResult, ApiError> {
    let mut request =
        AppendRequest::new(command, fingerprint, drafts).with_secret_writes(secret_writes);
    if let Some(result) = result {
        request = request.with_result(result);
    }
    append_request(store, request).await
}

/// Appends a command's events and settles other commands' results with them.
pub(crate) async fn append_confirming(
    store: &ProjectedStore,
    command: Id,
    fingerprint: String,
    drafts: Vec<EventDraft>,
    result: Option<Value>,
    confirmations: Vec<(Id, Value)>,
) -> Result<AppendResult, ApiError> {
    let mut request = AppendRequest::new(command, fingerprint, drafts);
    if let Some(result) = result {
        request = request.with_result(result);
    }
    for (confirmed, result) in confirmations {
        request = request.with_confirmation(confirmed, result);
    }
    append_request(store, request).await
}

pub(crate) async fn append_request(
    store: &ProjectedStore,
    request: AppendRequest,
) -> Result<AppendResult, ApiError> {
    let appended = store.append(request).await.map_err(|error| match error {
        crate::store::StoreError::InvalidEvent(message) => ApiError::invalid_argument(message),
        other => store_error(other),
    })?;
    Ok(appended)
}

pub(crate) fn apply(state: crate::state::StateRef<'_>, events: &[Event]) -> Result<(), ApiError> {
    let mut state = state
        .write()
        .map_err(|_| ApiError::internal("state lock"))?;
    for event in events {
        state.apply(event).map_err(ApiError::internal)?;
    }

    Ok(())
}

pub(crate) fn store_error(error: crate::store::StoreError) -> ApiError {
    match error {
        crate::store::StoreError::IdempotencyConflict(id) => ApiError::idempotency_conflict(
            format!("command {id} was reused with different parameters"),
        ),
        crate::store::StoreError::UpgradeRequired { kind } => {
            ApiError::unsupported_version(format!("this Space must be upgraded to read {kind}"))
        }
        crate::store::StoreError::AlreadyOwned => {
            ApiError::unavailable("this Space is moving to another owner")
        }
        crate::store::StoreError::FatalProjection(_)
        | crate::store::StoreError::CommitUnknown(_)
        | crate::store::StoreError::Closed => {
            ApiError::unavailable("this Space must restart before it can accept writes")
        }
        other => ApiError::internal(other.to_string()),
    }
}

/// Returns the value rows one Run's end deletes: its one-off entries.
///
/// The record's `RunFinished` drops the entries from the projection; the
/// caller deletes the sealed rows in the same transaction, so a restart never
/// leaves a value with no entry.
pub(crate) fn ephemeral_vault_deletes(
    state: crate::state::StateRef<'_>,
    run: Id,
) -> Vec<VaultValueWrite> {
    state.read().ok().map_or_else(Vec::new, |state| {
        state
            .ephemeral_vault_entries(run)
            .into_iter()
            .map(|entry| VaultValueWrite::Delete { entry: entry.entry })
            .collect()
    })
}

/// Adds one finished Run's one-off value deletes to a commit's Vault writes.
///
/// The caller writes the `RunFinished` event, so it can never forget the rows:
/// the store derives them from the event itself. A row a command already
/// deletes in the same transaction is left alone.
pub(crate) fn add_ephemeral_vault_deletes(
    state: crate::state::StateRef<'_>,
    run: Id,
    writes: &mut Vec<VaultValueWrite>,
) {
    for write in ephemeral_vault_deletes(state, run) {
        let VaultValueWrite::Delete { entry } = &write else {
            continue;
        };
        if writes.iter().any(
            |known| matches!(known, VaultValueWrite::Delete { entry: deleted } if deleted == entry),
        ) {
            continue;
        }
        writes.push(write);
    }
}
