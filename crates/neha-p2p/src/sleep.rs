//! Wall-clock sleep slices of at most 30 seconds.
//!
//! Tokio's timers use `CLOCK_MONOTONIC`, which pauses while a laptop sleeps,
//! so one long `sleep_until(ticket_expiry)` can fire late after resume. Neha
//! therefore waits in slices that wake at most every 30 seconds and re-reads
//! the wall clock each time, for pairing windows, ticket expiry and relay
//! retry deadlines.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The longest single timer sleep used by [`sleep_until_wall_clock`].
pub const MAX_SLEEP_SLICE: Duration = Duration::from_secs(30);

/// Returns the current Unix time in whole seconds (0 if the clock predates
/// the Unix epoch).
#[must_use]
pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Waits until `deadline_unix_secs`, re-reading the wall clock every ≤30s.
///
/// Returns immediately when the deadline has already passed. A deadline in the
/// past or one that the wall clock jumps past during a slice ends the wait as
/// soon as the next slice wakes.
pub async fn sleep_until_wall_clock(deadline_unix_secs: u64) {
    loop {
        let now = unix_now_secs();
        if now >= deadline_unix_secs {
            return;
        }
        let remaining = deadline_unix_secs.saturating_sub(now);
        let slice = remaining.min(MAX_SLEEP_SLICE.as_secs());
        tokio::time::sleep(Duration::from_secs(slice)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximum_slice_is_thirty_seconds() {
        assert_eq!(MAX_SLEEP_SLICE, Duration::from_secs(30));
    }

    #[tokio::test]
    async fn past_deadline_returns_immediately() {
        let started = tokio::time::Instant::now();
        sleep_until_wall_clock(unix_now_secs().saturating_sub(10)).await;
        assert!(started.elapsed() < Duration::from_millis(200));
    }

    #[tokio::test]
    async fn one_second_deadline_is_honoured() {
        let target = unix_now_secs() + 1;
        sleep_until_wall_clock(target).await;
        assert!(unix_now_secs() >= target);
    }
}
