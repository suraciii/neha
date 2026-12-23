//! Errors the HTTP boundary translates into stable status codes.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// One Supervisor failure.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The request does not satisfy the HTTP contract.
    #[error("{0}")]
    BadRequest(String),
    /// The request did not carry the shared Supervisor token.
    #[error("a Supervisor Bearer token is required")]
    Unauthorized,
    /// The Supervisor has reached its bounded in-flight capacity.
    #[error("the Supervisor is at capacity; retry")]
    TooManyRequests,
    /// Every active slot and queue position is occupied.
    #[error("hosted compute queue is full")]
    CapacityExhausted,
    /// The Pod cache has not synced, so active capacity is unknown.
    #[error("the Hosted Worker capacity is not known yet; retry")]
    CapacityUnknown,
    /// A previous write may still be reaching the Kubernetes API server.
    #[error("a previous operation is unresolved; retry")]
    UnresolvedOperation,
    /// The write intent could not be prepared within its safety budget.
    #[error("the operation could not be prepared in time; retry")]
    PreparationTimeout,
    /// The HTTP request budget expired while the operation continues.
    #[error("request budget exhausted; the operation continues")]
    RequestBudgetExhausted,
    /// This Supervisor is not the live Leader and cannot serve mutations.
    #[error("this Supervisor is not the live Leader; retry")]
    NotLeader,
    /// A bounded Supervisor read did not finish within its request budget.
    #[error("the Supervisor request timed out; retry")]
    RequestTimeout,
    /// The named Worker does not exist.
    #[error("{0}")]
    NotFound(String),
    /// The request conflicts with durable epoch or lifecycle state.
    #[error("{0}")]
    Conflict(String),
    /// Kubernetes rejected an operation.
    #[error("the Kubernetes API request failed: {0}")]
    Kubernetes(String),
    /// Local Supervisor state is invalid.
    #[error("internal Supervisor error: {0}")]
    Internal(String),
}

impl Error {
    /// Returns the HTTP status this failure carries.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::TooManyRequests => StatusCode::TOO_MANY_REQUESTS,
            Self::CapacityExhausted => StatusCode::SERVICE_UNAVAILABLE,
            Self::CapacityUnknown => StatusCode::SERVICE_UNAVAILABLE,
            Self::UnresolvedOperation => StatusCode::SERVICE_UNAVAILABLE,
            Self::PreparationTimeout => StatusCode::SERVICE_UNAVAILABLE,
            Self::RequestBudgetExhausted => StatusCode::SERVICE_UNAVAILABLE,
            Self::NotLeader => StatusCode::SERVICE_UNAVAILABLE,
            Self::RequestTimeout => StatusCode::SERVICE_UNAVAILABLE,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::Kubernetes(_) => StatusCode::BAD_GATEWAY,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = self.status();
        let mut response = if matches!(self, Self::CapacityExhausted) {
            (
                status,
                axum::Json(json!({
                    "code": neha::cluster::CAPACITY_EXHAUSTED_CODE,
                    "error": "hosted compute queue is full",
                })),
            )
                .into_response()
        } else {
            (status, axum::Json(json!({ "error": self.to_string() }))).into_response()
        };
        if matches!(
            self,
            Self::UnresolvedOperation
                | Self::PreparationTimeout
                | Self::RequestBudgetExhausted
                | Self::RequestTimeout
        ) {
            response.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                axum::http::HeaderValue::from_static("5"),
            );
        } else if matches!(self, Self::NotLeader | Self::CapacityUnknown) {
            response.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                axum::http::HeaderValue::from_static("1"),
            );
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unresolved_operation_is_retryable() {
        let response = Error::UnresolvedOperation.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(axum::http::header::RETRY_AFTER),
            Some(&axum::http::HeaderValue::from_static("5"))
        );
    }

    #[test]
    fn an_exhausted_request_budget_is_retryable() {
        let response = Error::RequestBudgetExhausted.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(axum::http::header::RETRY_AFTER),
            Some(&axum::http::HeaderValue::from_static("5"))
        );
    }

    #[test]
    fn a_non_leader_is_retryable_in_one_second() {
        let response = Error::NotLeader.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(axum::http::header::RETRY_AFTER),
            Some(&axum::http::HeaderValue::from_static("1"))
        );
    }

    #[test]
    fn a_timed_out_request_is_retryable() {
        let response = Error::RequestTimeout.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(axum::http::header::RETRY_AFTER),
            Some(&axum::http::HeaderValue::from_static("5"))
        );
    }

    #[tokio::test]
    async fn an_exhausted_queue_names_the_stable_code() {
        let response = Error::CapacityExhausted.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .expect("the error body is readable");
        let body: serde_json::Value =
            serde_json::from_slice(&bytes).expect("the error body is JSON");
        assert_eq!(
            body,
            json!({
                "code": neha::cluster::CAPACITY_EXHAUSTED_CODE,
                "error": "hosted compute queue is full",
            })
        );
    }

    #[test]
    fn an_unknown_capacity_is_retryable_in_one_second() {
        let response = Error::CapacityUnknown.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response.headers().get(axum::http::header::RETRY_AFTER),
            Some(&axum::http::HeaderValue::from_static("1"))
        );
    }
}
