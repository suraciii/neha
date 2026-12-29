//! The production wall and monotonic clock for Space runtimes.
//!
//! The [`Clock`] seam itself lives in the zero-I/O kernel crate so expiry,
//! presence, token minting, and billing share one contract. This module owns
//! the only production implementation, because a Space process is the only
//! place that reads the operating system clock.

use std::time::{Duration, Instant};

use futures_util::FutureExt as _;
use neha::time::Timestamp;
use neha_record::clock::Clock;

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

    fn sleep_until(&self, at: Timestamp) -> futures_util::future::BoxFuture<'static, ()> {
        let delay = at
            .as_microseconds()
            .saturating_sub(Timestamp::now().as_microseconds())
            .max(0);
        tokio::time::sleep(Duration::from_micros(u64::try_from(delay).unwrap_or(0))).boxed()
    }
}
