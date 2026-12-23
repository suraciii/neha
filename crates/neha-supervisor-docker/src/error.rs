//! Errors the Supervisor's HTTP boundary translates into stable answers.
//!
//! Every `Error` variant answers with its status and a `{"error": ...}` JSON
//! body, matching `neha-supervisor-k8s`. Retryable `503` answers add
//! `Retry-After` (`1` before the local Space registers its origin, `2` while a
//! Worker image is being pulled in the background), and image pull answers
//! carry a stable `"code"` field (`image_pulling` / `image_pull_failed`) so
//! the Space can tell them apart from ordinary failures.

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
    /// The Worker image is being pulled in the background.
    #[error("the Worker image is being pulled; retry in a moment")]
    ImagePulling,
    /// The Worker image pull failed; the create reports its recorded failure.
    #[error("{0}")]
    ImagePullFailed(String),
    /// The Hosted Worker queue is full and refused the start.
    #[error("hosted compute queue is full")]
    CapacityExhausted,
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
            Self::ImagePulling => StatusCode::SERVICE_UNAVAILABLE,
            Self::ImagePullFailed(_) => StatusCode::BAD_GATEWAY,
            Self::CapacityExhausted => StatusCode::SERVICE_UNAVAILABLE,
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
            error @ Self::ImagePulling => {
                let mut response = (
                    status,
                    axum::Json(json!({
                        "error": error.to_string(),
                        "code": "image_pulling",
                    })),
                )
                    .into_response();
                response
                    .headers_mut()
                    .insert(RETRY_AFTER, HeaderValue::from_static("2"));
                response
            }
            error @ Self::ImagePullFailed(_) => (
                status,
                axum::Json(json!({
                    "error": error.to_string(),
                    "code": "image_pull_failed",
                })),
            )
                .into_response(),
            error @ Self::CapacityExhausted => (
                status,
                axum::Json(json!({
                    "error": error.to_string(),
                    "code": neha::cluster::CAPACITY_EXHAUSTED_CODE,
                })),
            )
                .into_response(),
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
            Error::ImagePulling.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            Error::ImagePullFailed("x".to_owned()).status(),
            StatusCode::BAD_GATEWAY
        );
        assert_eq!(
            Error::CapacityExhausted.status(),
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

    #[tokio::test]
    async fn an_image_pull_is_retryable_and_the_space_can_tell_it_apart() {
        let response = Error::ImagePulling.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(RETRY_AFTER),
            Some(&HeaderValue::from_static("2"))
        );
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "error": "the Worker image is being pulled; retry in a moment",
                "code": "image_pulling",
            })
        );
    }

    #[tokio::test]
    async fn an_image_pull_failure_names_its_code_and_keeps_the_readable_error() {
        let response = Error::ImagePullFailed("registry unreachable".to_owned()).into_response();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "error": "registry unreachable",
                "code": "image_pull_failed",
            })
        );
    }

    #[tokio::test]
    async fn a_full_queue_answers_503_with_the_capacity_exhausted_code() {
        let response = Error::CapacityExhausted.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers().get(RETRY_AFTER), None);
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "error": "hosted compute queue is full",
                "code": "capacity_exhausted",
            })
        );
    }

    #[tokio::test]
    async fn unauthorized_and_not_found_answer_with_json_error_bodies() {
        let response = Error::Unauthorized.into_response();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "error": "a Supervisor Bearer token is required" })
        );

        let response = Error::NotFound.into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body, serde_json::json!({ "error": "not found" }));
    }

    #[tokio::test]
    async fn an_internal_detail_stays_out_of_the_body() {
        let response = Error::Internal("secret path".to_owned()).into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body,
            serde_json::json!({ "error": "internal Supervisor error" })
        );
    }
}
