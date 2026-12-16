//! SQL implementations of the Record backend contracts.
//!
//! The backend-neutral traits, DTOs, and rules stay in `neha-record`; the
//! SQLite/PostgreSQL implementations and their SQL helpers live here.

pub use neha_record::store::*;

pub mod append;
pub mod append_rules;
pub mod archive;
pub mod auxiliary;
pub mod background;
pub mod billing;
pub mod channel;
#[cfg(feature = "postgres")]
pub mod postgres;
pub mod preload;
pub mod projection_metadata;
pub mod read;
pub mod reads;
pub mod rows;
pub mod sql_error;
pub mod sqlite;
#[cfg(test)]
mod sqlite_history_test;

pub use sql_error::{SqlError, sql_error};

#[cfg(feature = "test-support")]
static FAIL_LEGACY_MARKER: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Returns whether a test asked the next legacy-marker write for `path` to fail.
#[cfg(feature = "test-support")]
pub fn legacy_marker_fails_for_test(path: &std::path::Path) -> bool {
    FAIL_LEGACY_MARKER.lock().unwrap().contains(path)
}

/// Makes the next legacy-marker write for `path` fail, once, for a test.
#[cfg(feature = "test-support")]
pub fn fail_legacy_import_done_for_test(path: &std::path::Path) {
    FAIL_LEGACY_MARKER
        .lock()
        .unwrap()
        .insert(path.to_path_buf());
}

/// Clears a pending legacy-marker failure for `path`.
#[cfg(feature = "test-support")]
pub fn reset_legacy_import_done_for_test(path: &std::path::Path) {
    FAIL_LEGACY_MARKER.lock().unwrap().remove(path);
}
