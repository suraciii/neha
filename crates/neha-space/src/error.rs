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
            cause: if status.is_server_error() {
                "internal"
            } else {
                "client"
            },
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

    /// Returns the failing component name attached to this error.
    pub(crate) fn cause(&self) -> &'static str {
        self.cause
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

    pub(crate) fn mcp_domain_not_allowed() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            ErrorCode::McpDomainNotAllowed,
            "this Deployment does not allow connecting to that MCP server domain",
        )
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
        tracing::warn!(
            target: "neha::blob",
            event = "blob.fail",
            operation = if error.is_unavailable() { "unavailable" } else { "internal" },
            error_kind = error.kind(),
            backend_kind = error.backend_kind().unwrap_or("none"),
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use neha::error::ErrorCode;
    use neha_blob::blobs::{Blobs, BlobsError, test_s3};
    use neha_blob::test_fake_s3::FakeS3;
    use tracing::Level;

    use super::ApiError;

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl SharedBuf {
        fn contents(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    impl std::io::Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedBuf {
        type Writer = SharedBuf;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn blobs_error_conversion_preserves_cause_and_logs_warn_with_backend_kind() {
        let (perm_blob_error, unavail_blob_error) = test_s3::block_on(async {
            let s3 = FakeS3::start().await;
            s3.register_credentials("test", "test");
            s3.store().set_deny_put(true);
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&dir.path().join("blobs"), &s3.storage("neha", "err")).unwrap();
            let perm = blobs.put_slice(b"abc").await.unwrap_err();

            let unreachable = neha::config::S3Storage {
                bucket: "neha".to_owned(),
                region: "us-east-1".to_owned(),
                prefix: "err".to_owned(),
                endpoint: "http://127.0.0.1:1".to_owned(),
                profile: None,
                virtual_host: false,
                sse_kms_key_id: None,
            };
            let down = Blobs::open_with_credentials(&unreachable, "test", "test").unwrap();
            let unavail = down.put_slice(b"abc").await.unwrap_err();
            (perm, unavail)
        });

        let buffer = SharedBuf::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(Level::WARN)
            .with_ansi(false)
            .with_writer(buffer.clone())
            .finish();

        tracing::subscriber::with_default(subscriber, || {
            let permanent = ApiError::from(perm_blob_error);
            assert_eq!(permanent.code(), ErrorCode::Internal);
            assert_eq!(permanent.cause(), "backend");

            let unavailable = ApiError::from(unavail_blob_error);
            assert_eq!(unavailable.code(), ErrorCode::Unavailable);
            assert_eq!(unavailable.cause(), "backend");

            let conflict = ApiError::from(BlobsError::ObjectConflict);
            assert_eq!(conflict.code(), ErrorCode::Internal);
            assert_eq!(conflict.cause(), "conflict");
        });

        let logs = buffer.contents();
        assert!(
            logs.contains("blob.fail"),
            "expected WARN blob.fail: {logs}"
        );
        assert!(
            logs.contains("backend_kind=\"PermissionDenied\""),
            "expected PermissionDenied backend_kind: {logs}"
        );
        assert!(
            logs.contains("backend_kind=\"none\""),
            "expected none backend_kind for non-backend BlobsError: {logs}"
        );

        assert_eq!(ApiError::internal("x").cause(), "internal");
        assert_eq!(ApiError::unavailable("x").cause(), "unavailable");
        assert_eq!(ApiError::not_found("x").cause(), "client");
        assert_eq!(ApiError::forbidden("x").cause(), "client");
        assert_eq!(ApiError::invalid_argument("x").cause(), "client");
        assert_eq!(ApiError::conflict("x").cause(), "client");
        assert_eq!(ApiError::quota("x").cause(), "client");
    }
}
