//! The Bot domain's error and the Record mappings it owns.
//!
//! A Bot rule or runtime returns [`BotError`]: the error carries the stable
//! command-surface code and the client-facing sentence without depending on
//! the delivery layer. The command surface converts it on the way out.

use std::fmt;

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Event, EventDraft};
use serde_json::Value;

use neha_record::state::StateRef;
use neha_record::store::{AppendRequest, AppendResult, ProjectedStore, StoreError};

/// The sentence every internal failure reads, whatever detail the failure had.
///
/// The detail can carry a remote response body or a path; the request
/// middleware records the one 5xx event instead.
pub const INTERNAL_MESSAGE: &str = "the Space hit an internal error";

/// The error a Bot rule or runtime returns.
#[derive(Debug)]
pub enum BotError {
    /// The Space failed in a way it does not expose.
    Internal,
    /// A parameter is missing or malformed.
    InvalidArgument(String),
    /// The object does not exist, or the caller may not know that it exists.
    NotFound(String),
    /// The caller is authenticated but lacks the authority.
    Forbidden(String),
    /// The request conflicts with the object's current state.
    Conflict(String),
    /// The Space or a dependency is temporarily unavailable.
    Unavailable(String),
    /// A command identifier was reused with different parameters.
    IdempotencyConflict(String),
    /// The caller and the Space do not share a version.
    UnsupportedVersion(String),
}

impl BotError {
    pub fn internal(_message: impl Into<String>) -> Self {
        Self::Internal
    }

    pub fn invalid_argument(message: impl Into<String>) -> Self {
        Self::InvalidArgument(message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::Forbidden(message.into())
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    pub fn idempotency_conflict(message: impl Into<String>) -> Self {
        Self::IdempotencyConflict(message.into())
    }

    pub fn unsupported_version(message: impl Into<String>) -> Self {
        Self::UnsupportedVersion(message.into())
    }

    /// The stable code the command surface answers with.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Internal => ErrorCode::Internal,
            Self::InvalidArgument(_) => ErrorCode::InvalidArgument,
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::Forbidden(_) => ErrorCode::Forbidden,
            Self::Conflict(_) => ErrorCode::Conflict,
            Self::Unavailable(_) => ErrorCode::Unavailable,
            Self::IdempotencyConflict(_) => ErrorCode::IdempotencyConflict,
            Self::UnsupportedVersion(_) => ErrorCode::UnsupportedVersion,
        }
    }

    /// The sentence a client reads, with internal detail kept out.
    pub fn message(&self) -> &str {
        match self {
            Self::Internal => INTERNAL_MESSAGE,
            Self::InvalidArgument(message)
            | Self::NotFound(message)
            | Self::Forbidden(message)
            | Self::Conflict(message)
            | Self::Unavailable(message)
            | Self::IdempotencyConflict(message)
            | Self::UnsupportedVersion(message) => message,
        }
    }

    /// Maps a JSON serialization failure to a fixed internal error.
    pub fn json(_error: serde_json::Error) -> Self {
        Self::internal("")
    }

    /// Maps a Store failure to the code and sentence the command surface uses.
    pub fn from_store_error(error: StoreError) -> Self {
        match error {
            StoreError::IdempotencyConflict(id) => Self::idempotency_conflict(format!(
                "command {id} was reused with different parameters"
            )),
            StoreError::UpgradeRequired { kind } => {
                Self::unsupported_version(format!("this Space must be upgraded to read {kind}"))
            }
            StoreError::AlreadyOwned => Self::unavailable("this Space is moving to another owner"),
            StoreError::FatalProjection(_) | StoreError::CommitUnknown(_) | StoreError::Closed => {
                Self::unavailable("this Space must restart before it can accept writes")
            }
            other => Self::internal(other.to_string()),
        }
    }

    /// Applies the events of a committed append to the in-process projection.
    pub fn apply(state: StateRef<'_>, events: &[Event]) -> Result<(), Self> {
        let mut state = state.write().map_err(|_| Self::internal("state lock"))?;
        let mut cold = neha_record::state::ColdStore::complete();
        for event in events {
            neha_record::state::apply_event(&mut *state, &mut cold, event)
                .map_err(Self::internal)?;
        }

        Ok(())
    }

    /// Appends one command's events, result, and confirmation.
    pub async fn append(
        store: &ProjectedStore,
        command: Id,
        fingerprint: String,
        drafts: Vec<EventDraft>,
        result: Option<Value>,
        confirmation: Option<(Id, Value)>,
    ) -> Result<AppendResult, Self> {
        let mut request = AppendRequest::new(command, fingerprint, drafts);
        if let Some(result) = result {
            request = request.with_result(result);
        }
        if let Some((confirmed, result)) = confirmation {
            request = request.with_confirmation(confirmed, result);
        }
        Self::append_request(store, request).await
    }

    /// Appends one request and maps its failure like the command commit does.
    pub async fn append_request(
        store: &ProjectedStore,
        request: AppendRequest,
    ) -> Result<AppendResult, Self> {
        store.append(request).await.map_err(|error| match error {
            StoreError::InvalidEvent(message) => Self::invalid_argument(message),
            other => Self::from_store_error(other),
        })
    }
}

impl fmt::Display for BotError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for BotError {}

impl From<neha_record::conversation::Error> for BotError {
    fn from(error: neha_record::conversation::Error) -> Self {
        match error {
            neha_record::conversation::Error::NotFound(message) => {
                Self::NotFound(message.to_owned())
            }
            neha_record::conversation::Error::InvalidArgument(message) => {
                Self::InvalidArgument(message)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_internal_error_keeps_its_detail_out_of_the_message() {
        let error = BotError::internal("/home/secret key sk-test came back in a body");

        assert_eq!(error.code(), ErrorCode::Internal);
        assert_eq!(error.message(), "the Space hit an internal error");
        assert_eq!(error.to_string(), "the Space hit an internal error");
    }
}
