//! Shared, SQL-free Push Relay protocol, runtime, HTTP/SSE handlers, and
//! in-memory mailbox.
//!
//! `neha-host` plugs in its SQLite/PostgreSQL store and Host/Space session
//! authentication; `neha-relay` plugs in the in-memory mailbox and invite-token
//! authentication.

mod memory;
mod protocol;
pub mod router;
pub mod runtime;

pub use memory::MemoryPushRelay;
pub use neha::routing::normalize_custom_relay_url;
pub use protocol::*;
pub use router::{BackendFuture, PushRelayApp, PushRelayBackend, router};
pub use runtime::{
    MAX_STREAMS_PER_CHANNEL, MAX_STREAMS_PER_HOST, PG_NOTIFY_CHANNEL, PUSH_RATE_LIMIT,
    PUSH_RATE_WINDOW, PushRelay, SSE_KEEPALIVE_INTERVAL, STREAM_DEGRADED_POLL_INTERVAL,
    STREAM_HEALTHY_POLL_INTERVAL, STREAM_TOUCH_INTERVAL, StreamGuard, StreamLimitError, WakeSignal,
};

/// Errors the Push Relay HTTP handlers answer.
#[derive(Clone, Debug)]
pub struct PushRelayError {
    status: axum::http::StatusCode,
    code: &'static str,
    message: String,
}

impl PushRelayError {
    /// Builds an error from explicit status, code, and message parts.
    #[must_use]
    pub fn from_parts(
        status: axum::http::StatusCode,
        code: &'static str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    /// `400 invalid_argument`.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::from_parts(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid_argument",
            message,
        )
    }

    /// `401 unauthorized`.
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::from_parts(
            axum::http::StatusCode::UNAUTHORIZED,
            "unauthorized",
            message,
        )
    }

    /// `403 forbidden`.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::from_parts(axum::http::StatusCode::FORBIDDEN, "forbidden", message)
    }

    /// `404 not_found`.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::from_parts(axum::http::StatusCode::NOT_FOUND, "not_found", message)
    }

    /// `409 conflict`.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::from_parts(axum::http::StatusCode::CONFLICT, "conflict", message)
    }

    /// `410 gone`.
    pub fn gone(message: impl Into<String>) -> Self {
        Self::from_parts(axum::http::StatusCode::GONE, "gone", message)
    }

    /// `413 payload_too_large`.
    pub fn payload_too_large(message: impl Into<String>) -> Self {
        Self::from_parts(
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            message,
        )
    }

    /// `415 unsupported_media_type`.
    pub fn unsupported_media_type(message: impl Into<String>) -> Self {
        Self::from_parts(
            axum::http::StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            message,
        )
    }

    /// `429 rate_limited`.
    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::from_parts(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            message,
        )
    }

    /// `503 unavailable`.
    pub fn service_unavailable(message: impl Into<String>) -> Self {
        Self::from_parts(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            message,
        )
    }

    /// `500 internal`.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::from_parts(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            message,
        )
    }

    /// HTTP status code this error answers with.
    #[must_use]
    pub fn status(&self) -> axum::http::StatusCode {
        self.status
    }
}

impl std::fmt::Display for PushRelayError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for PushRelayError {}

impl axum::response::IntoResponse for PushRelayError {
    fn into_response(self) -> axum::response::Response {
        (
            self.status,
            axum::Json(serde_json::json!({"code": self.code, "message": self.message})),
        )
            .into_response()
    }
}
