//! Operating-system clock readings and the canonical [`SystemClock`] shared by
//! infrastructure and runtime adapters.
//!
//! Domain crates read time through the [`neha::clock::Clock`] seam or an
//! injected callback. The infrastructure adapters that share this base crate
//! read the operating system clock here, so the reading stays in one place.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::FutureExt as _;
use futures_util::future::BoxFuture;
use neha::clock::Clock;
use neha::time::Timestamp;

/// The production clock: UTC wall time and the operating system's monotonic
/// clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn monotonic_now(&self) -> Instant {
        Instant::now()
    }

    fn sleep_until(&self, at: Timestamp) -> BoxFuture<'static, ()> {
        let delay = at
            .as_microseconds()
            .saturating_sub(Timestamp::now().as_microseconds())
            .max(0);
        tokio::time::sleep(Duration::from_micros(u64::try_from(delay).unwrap_or(0))).boxed()
    }

    fn sleep_until_monotonic(&self, at: Instant) -> BoxFuture<'static, ()> {
        tokio::time::sleep_until(tokio::time::Instant::from_std(at)).boxed()
    }

    fn sleep(&self, duration: Duration) -> BoxFuture<'static, ()> {
        tokio::time::sleep(duration).boxed()
    }
}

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
