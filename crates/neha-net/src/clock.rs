//! Operating-system clock readings shared by process adapters.
//!
//! Domain crates read time through the `neha_record::clock::Clock` seam or an
//! injected callback. The infrastructure adapters that share this base crate
//! read the operating system clock here, so the reading stays in one place.

use std::time::{SystemTime, UNIX_EPOCH};

/// Returns the current Unix time in whole seconds.
#[must_use]
pub fn unix_seconds_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}

/// Returns the current Unix time in microseconds.
#[must_use]
pub fn unix_micros_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_micros()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
