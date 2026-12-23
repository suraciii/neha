//! Errors the Space returns through its API.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use neha::error::ErrorCode;

use crate::identity::IdentityError;
use neha_blob::blobs::BlobsError;

/// The failing component of a 5xx response, for the one error event.
#[derive(Clone)]
pub(crate) struct ErrorCause(pub(crate) &'static str);

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: ErrorCode,
    message: String,
    cause: &'static str,
    /// A route-specific stable code that is not a Command-surface code.
    wire_code: Option<&'static str>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            cause: "internal",
            wire_code: None,
        }
    }

    /// Returns the text a client reads.
    #[doc(hidden)]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Names the failing component for the one correlated 5xx error line.
    pub(crate) fn with_cause(mut self, cause: &'static str) -> Self {
        self.cause = cause;
        self
    }

    /// Prefixes the message with what already committed before this failure.
    ///
    /// A composed write reports the steps that landed so the Model can finish
    /// the work instead of repeating a write that already happened.
    pub(crate) fn with_prelude(mut self, prelude: impl AsRef<str>) -> Self {
        self.message = format!("{}: {}", prelude.as_ref(), self.message);
        self
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, message)
    }

    pub(crate) fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, ErrorCode::Forbidden, message)
    }

    pub(crate) fn invalid_argument(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, ErrorCode::InvalidArgument, message)
    }

    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
    }

    pub(crate) fn idempotency_conflict(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::CONFLICT,
            ErrorCode::IdempotencyConflict,
            message,
        )
    }

    pub(crate) fn unsupported_version(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, ErrorCode::UnsupportedVersion, message)
    }

    pub(crate) fn unavailable(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::Unavailable,
            message,
        )
        .with_cause("unavailable")
    }

    pub(crate) fn redaction_unavailable(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::RedactionUnavailable,
            message,
        )
        .with_cause("unavailable")
    }

    pub(crate) fn quota(message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, ErrorCode::Quota, message)
    }

    pub(crate) fn internal(_message: impl Into<String>) -> Self {
        // The message can carry a remote response body or a path; the request
        // middleware records the one 5xx event instead.
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "the Space hit an internal error",
        )
    }

    #[doc(hidden)]
    pub fn code(&self) -> ErrorCode {
        self.code
    }

    /// Uses a route-specific stable code in the JSON error body.
    pub(crate) fn with_wire_code(mut self, code: &'static str) -> Self {
        self.wire_code = Some(code);
        self
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = serde_json::json!({
            "code": self.wire_code.unwrap_or_else(|| self.code.as_str()),
            "message": self.message,
        });

        let mut response = (self.status, Json(body)).into_response();
        response.extensions_mut().insert(ErrorCause(self.cause));
        response
    }
}

impl From<BlobsError> for ApiError {
    fn from(error: BlobsError) -> Self {
        crate::metrics::install().blob_error(error.kind());
        tracing::debug!(
            target: "neha::blob",
            event = "blob.fail",
            operation = if error.is_unavailable() { "unavailable" } else { "internal" },
            error_kind = error.kind(),
            "a File store operation failed"
        );
        if error.is_unavailable() {
            // The store is down, not broken: a caller may retry.
            return ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ErrorCode::Unavailable,
                "the File store is unavailable",
            )
            .with_cause(error.kind());
        }

        ApiError::internal("").with_cause(error.kind())
    }
}

pub(crate) fn identity_error(error: IdentityError) -> ApiError {
    match error {
        IdentityError::Fenced => ApiError::unavailable("this Space is moving to another owner"),
        IdentityError::InvalidName => ApiError::new(
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidArgument,
            error.to_string(),
        ),
        IdentityError::NameTaken | IdentityError::AlreadyInitialized => {
            ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, error.to_string())
        }
        IdentityError::TooManyPending => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairings are waiting; try again later",
        ),
        other => ApiError::internal(other.to_string()),
    }
}

#[cfg(feature = "test-support")]
impl ApiError {
    /// The error code the API answered with.
    pub fn test_code(&self) -> neha::error::ErrorCode {
        self.code
    }

    /// The message the API answered with.
    pub fn test_message(&self) -> &str {
        &self.message
    }
}
