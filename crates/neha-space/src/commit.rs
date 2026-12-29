//! Command commits.
//!
//! One append records a command's events, result, confirmations, and Vault
//! value changes in the Store's transaction. After a new append succeeds, the
//! same events update the in-process projection; a replay leaves that projection
//! untouched.

use neha::id::Id;
use neha::record::EventDraft;
use serde_json::Value;

use crate::error::ApiError;
use neha_record_sql::store::{
    AppendRequest, AppendResult, ProjectedStore, SecretWrite, VaultValueWrite,
};

pub(crate) use neha_record::commit::CommitRoutingMeta;
#[cfg(test)]
pub(crate) use neha_record::commit::ephemeral_vault_deletes;
#[cfg(test)]
pub(crate) use neha_record::commit::{ApprovalRoutingMeta, QuestionRoutingMeta, RunRoutingMeta};

/// Appends one command's events and records `actor` as the User who ran it.
///
/// The actor travels with the receipt (`commands.actor_id`), so an idempotent
/// replay is authorized from the column alone and never from the result JSON.
pub(crate) async fn append(
    store: &ProjectedStore,
    actor: Id,
    command: Id,
    fingerprint: String,
    drafts: Vec<EventDraft>,
    result: Option<Value>,
    confirmation: Option<(Id, Value)>,
) -> Result<AppendResult, ApiError> {
    append_confirming(
        store,
        actor,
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
    actor: Id,
    command: Id,
    fingerprint: String,
    drafts: Vec<EventDraft>,
    result: Option<Value>,
    vault_writes: Vec<VaultValueWrite>,
) -> Result<AppendResult, ApiError> {
    let mut request = AppendRequest::new(command, fingerprint, drafts)
        .with_actor(actor)
        .with_vault_writes(vault_writes);
    if let Some(result) = result {
        request = request.with_result(result);
    }
    append_request(store, request).await
}

/// Appends one command's events with auxiliary secret changes in the same transaction.
pub(crate) async fn append_with_secrets(
    store: &ProjectedStore,
    actor: Id,
    command: Id,
    fingerprint: String,
    drafts: Vec<EventDraft>,
    result: Option<Value>,
    secret_writes: Vec<SecretWrite>,
) -> Result<AppendResult, ApiError> {
    let mut request = AppendRequest::new(command, fingerprint, drafts)
        .with_actor(actor)
        .with_secret_writes(secret_writes);
    if let Some(result) = result {
        request = request.with_result(result);
    }
    append_request(store, request).await
}

/// Appends a command's events and settles other commands' results with them.
pub(crate) async fn append_confirming(
    store: &ProjectedStore,
    actor: Id,
    command: Id,
    fingerprint: String,
    drafts: Vec<EventDraft>,
    result: Option<Value>,
    confirmations: Vec<(Id, Value)>,
) -> Result<AppendResult, ApiError> {
    let mut request = AppendRequest::new(command, fingerprint, drafts).with_actor(actor);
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
        neha_record_sql::store::StoreError::InvalidEvent(message) => {
            ApiError::invalid_argument(message)
        }
        other => store_error(other),
    })?;
    Ok(appended)
}

pub(crate) fn store_error(error: neha_record_sql::store::StoreError) -> ApiError {
    match error {
        neha_record_sql::store::StoreError::IdempotencyConflict(id) => {
            ApiError::idempotency_conflict(format!(
                "command {id} was reused with different parameters"
            ))
        }
        neha_record_sql::store::StoreError::CommandActorMismatch(_) => {
            ApiError::forbidden("a recorded command belongs to another User")
        }
        neha_record_sql::store::StoreError::UpgradeRequired { kind } => {
            ApiError::unsupported_version(format!("this Space must be upgraded to read {kind}"))
        }
        neha_record_sql::store::StoreError::AlreadyOwned => {
            ApiError::unavailable("this Space is moving to another owner")
        }
        neha_record_sql::store::StoreError::FatalProjection(_)
        | neha_record_sql::store::StoreError::CommitUnknown(_)
        | neha_record_sql::store::StoreError::Closed => {
            ApiError::unavailable("this Space must restart before it can accept writes")
        }
        other => ApiError::internal(other.to_string()),
    }
}
