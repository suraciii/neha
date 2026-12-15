//! Rules shared by every diagnostic signal.
//!
//! Errors are scrubbed by [`neha::diagnostics::scrub_error`], which the shared
//! kernel owns so the Computer daemon and the Worker can apply it without the
//! Space; a value a caller supplies may enter an event only through
//! [`neha_telemetry::diagnostics::sanitize_value`]. The rules keep credentials
//! and content out of logs even when an error message or header is hostile.
//!
//! The shared trace-context and user-value rules live in
//! [`neha_telemetry::diagnostics`]; this module keeps the Space's existing
//! paths and adds [`storage_kind`], which names the Space's app-level storage.

pub use neha_telemetry::diagnostics::*;

/// Names the kind of storage a Space uses, for logs and support reports.
#[must_use]
pub fn storage_kind(storage: &crate::config::Storage) -> &'static str {
    match storage {
        crate::config::Storage::Local => "local",
        crate::config::Storage::S3(_) => "s3",
    }
}
