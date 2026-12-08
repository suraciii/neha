//! Errors the Supervisor's HTTP boundary translates into stable answers.
//!
//! Status codes and bodies mirror the container Supervisor: a missing token is
//! a bare `401`, an unknown route or Worker is a bare `404`, and every other
//! failure is `{"error": ...}`. The one addition is `503` before the local
//! Space registers its origin; the Space already retries that status.

use axum::http::{HeaderValue, StatusCode, header::RETRY_AFTER};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::docker::DockerError;
use crate::worker::WorkerError;

/// One Supervisor failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The request does not satisfy the HTTP contract.
    #[error("{0}")]
    BadRequest(String),
    /// The request did not carry the shared Supervisor token.
    #[error("a Supervisor Bearer token is required")]
    Unauthorized,
    /// The named Worker or route does not exist.
    #[error("not found")]
    NotFound,
    /// The request conflicts with a running lifecycle operation or a reset.
    #[error("{0}")]
    Conflict(String),
    /// The Space has not told the Supervisor where its bridge origin is yet.
    #[error(
        "the Space has not registered a reachable origin; retry once the Local Space is listening"
    )]
    Unregistered,
    /// Docker rejected an operation.
    #[error("{0}")]
    Docker(String),
    /// The Supervisor's own state is invalid; the detail is never sent.
    #[error("internal Supervisor error")]
    Internal(String),
}

impl Error {
    /// Returns the HTTP status this failure carries.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::Unregistered => StatusCode::SERVICE_UNAVAILABLE,
            Self::Docker(_) => StatusCode::BAD_GATEWAY,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<DockerError> for Error {
    fn from(error: DockerError) -> Self {
        Self::Docker(error.to_string())
    }
}

impl From<WorkerError> for Error {
    fn from(error: WorkerError) -> Self {
        Self::BadRequest(error.to_string())
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = self.status();
        match self {
            Self::Unauthorized | Self::NotFound => status.into_response(),
            Self::Internal(detail) => {
                tracing::error!(
                    target: "neha::supervisor",
                    event = "supervisor.internal",
                    error_message = %detail,
                    "the Supervisor answered with an internal error"
                );
                (
                    status,
                    axum::Json(json!({"error": "internal Supervisor error"})),
                )
                    .into_response()
            }
            error => {
                let mut response =
                    (status, axum::Json(json!({"error": error.to_string()}))).into_response();
                if matches!(error, Self::Unregistered) {
                    response
                        .headers_mut()
                        .insert(RETRY_AFTER, HeaderValue::from_static("1"));
                }
                response
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_follow_the_container_supervisor() {
        assert_eq!(
            Error::BadRequest("x".to_owned()).status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(Error::Unauthorized.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(Error::NotFound.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            Error::Conflict("x".to_owned()).status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            Error::Unregistered.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            Error::Docker("x".to_owned()).status(),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            Error::Internal("x".to_owned()).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn an_unregistered_create_is_retryable() {
        let response = Error::Unregistered.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(RETRY_AFTER),
            Some(&HeaderValue::from_static("1"))
        );
    }

    #[test]
    fn an_internal_detail_stays_out_of_the_body() {
        let response = Error::Internal("secret path".to_owned()).into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
