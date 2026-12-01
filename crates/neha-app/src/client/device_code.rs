//! The time budget shared by device-login and Computer-pairing approval polls.

use std::time::{Duration, Instant};

/// One approval code's deadline and retry schedule.
///
/// The two approval flows have different questions and warnings, but they
/// give every request and sleep the same lifetime: one request may take at
/// most thirty seconds, a pending answer waits the server's interval, and a
/// transient failure backs off from one second to thirty. The caller keeps
/// the answer that ends its own flow.
pub(crate) struct PollBudget {
    deadline: Instant,
    interval: Duration,
    retry: Duration,
}

impl PollBudget {
    /// Starts a budget, or returns `None` when the lifetime cannot be represented.
    pub(crate) fn new(expires_in: u64, interval: u64) -> Option<Self> {
        let deadline = Instant::now().checked_add(Duration::from_secs(expires_in))?;
        Some(Self {
            deadline,
            interval: Duration::from_secs(interval),
            retry: Duration::from_secs(1),
        })
    }

    /// How long a pending answer asks the caller to wait.
    pub(crate) fn interval(&self) -> Duration {
        self.interval
    }

    /// The next request's timeout, or `None` once the code has expired.
    pub(crate) fn request_timeout(&self) -> Option<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        (!remaining.is_zero()).then_some(remaining.min(Duration::from_secs(30)))
    }

    /// The wait after a failed request, and the backoff for the next failure.
    pub(crate) fn retry_delay(&mut self) -> Duration {
        let wait = self.retry;
        self.retry = (self.retry * 2).min(Duration::from_secs(30));
        wait
    }

    /// A sleep clipped to the lifetime, or `None` when no time remains.
    pub(crate) fn pause(&self, wait: Duration) -> Option<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        (!remaining.is_zero()).then_some(wait.min(remaining))
    }
}
