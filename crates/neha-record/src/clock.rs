//! The neutral clock seam used by expiry, presence, billing, token lifetimes,
//! automation, and tests.
//!
//! Keeping this trait in a kernel module avoids coupling unrelated domains
//! (such as billing and model metering) to the expiry scheduler.

use std::time::Instant;

#[cfg(any(test, feature = "test-support"))]
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};
#[cfg(any(test, feature = "test-support"))]
use std::time::Duration;

#[cfg(any(test, feature = "test-support"))]
use futures_util::FutureExt as _;
use neha::time::Timestamp;
#[cfg(any(test, feature = "test-support"))]
use tokio::sync::Notify;

/// The wall and monotonic clock Space services read and sleep against.
pub trait Clock: Send + Sync {
    /// Returns the current instant.
    fn now(&self) -> Timestamp;

    /// Returns the current monotonic instant for elapsed-time and expiry
    /// measurements that must not follow wall-clock steps.
    fn monotonic_now(&self) -> Instant;

    /// Waits until the given instant.
    fn sleep_until(&self, at: Timestamp) -> futures_util::future::BoxFuture<'static, ()>;
}

/// A clock an integration test advances without waiting for wall time.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug)]
pub struct ManualClock {
    /// The wall and monotonic instants advance together under one lock, so a
    /// test can never observe one moved and the other still behind.
    now: Arc<Mutex<(Timestamp, Instant)>>,
    changed: Arc<Notify>,
    observations: AtomicU64,
    sleepers: Arc<AtomicUsize>,
    auto_wake: AtomicBool,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for ManualClock {
    fn default() -> Self {
        Self {
            now: Arc::new(Mutex::new((
                Timestamp::from_microseconds(1_764_112_704_123_456).unwrap(),
                Instant::now(),
            ))),
            changed: Arc::new(Notify::new()),
            observations: AtomicU64::new(0),
            sleepers: Arc::new(AtomicUsize::new(0)),
            auto_wake: AtomicBool::new(true),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ManualClock {
    /// Returns how often the scheduler has read this clock.
    #[must_use]
    pub fn observations(&self) -> u64 {
        self.observations.load(Ordering::SeqCst)
    }

    /// Returns how many deadline sleeps are currently armed.
    #[must_use]
    pub fn sleepers(&self) -> usize {
        self.sleepers.load(Ordering::SeqCst)
    }

    /// Returns a shared counter tests can await without sleeping.
    fn sleeper_counter(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.sleepers)
    }

    /// Stops `advance` from waking the watcher, for a deterministic late-answer test.
    pub fn pause(&self) {
        self.auto_wake.store(false, Ordering::SeqCst);
    }

    /// Advances the clock and wakes every deadline waiting on it.
    pub fn advance(&self, duration: Duration) {
        let mut now = self.now.lock().expect("manual clock lock");
        now.0 = Timestamp::from_microseconds(
            now.0.as_microseconds() + i64::try_from(duration.as_micros()).unwrap_or(i64::MAX),
        )
        .unwrap_or(now.0);
        now.1 += duration;
        drop(now);
        if self.auto_wake.load(Ordering::SeqCst) {
            self.changed.notify_waiters();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        self.observations.fetch_add(1, Ordering::SeqCst);
        self.now.lock().expect("manual clock lock").0
    }

    fn monotonic_now(&self) -> Instant {
        self.now.lock().expect("manual clock lock").1
    }

    fn sleep_until(&self, at: Timestamp) -> futures_util::future::BoxFuture<'static, ()> {
        let changed = self.changed.clone();
        let now = Arc::clone(&self.now);
        let sleepers = self.sleeper_counter();
        async move {
            struct SleepGuard(Arc<AtomicUsize>);
            impl Drop for SleepGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            sleepers.fetch_add(1, Ordering::SeqCst);
            let _guard = SleepGuard(sleepers);
            loop {
                let mut notified = Box::pin(changed.notified());
                notified.as_mut().enable();
                if now.lock().expect("manual clock lock").0 >= at {
                    return;
                }
                notified.as_mut().await;
                let current = now.lock().expect("manual clock lock").0;
                if current >= at {
                    return;
                }
            }
        }
        .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_manual_clock_wakes_at_the_deadline_without_wall_time() {
        let clock = Arc::new(ManualClock::default());
        let now = clock.now();
        let at = Timestamp::from_microseconds(now.as_microseconds() + 1_000_000).unwrap();
        let sleeping = clock.sleep_until(at);
        tokio::pin!(sleeping);
        assert!(futures_util::poll!(sleeping.as_mut()).is_pending());
        clock.advance(Duration::from_secs(1));
        sleeping.await;
    }

    #[test]
    fn a_manual_clock_advances_wall_and_monotonic_time_together() {
        let clock = ManualClock::default();
        let wall = clock.now().as_microseconds();
        let monotonic = clock.monotonic_now();
        clock.advance(Duration::from_millis(250));
        assert_eq!(clock.now().as_microseconds(), wall + 250_000);
        assert_eq!(
            clock.monotonic_now(),
            monotonic + Duration::from_millis(250)
        );
    }
}
