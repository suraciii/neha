//! The moving deadline shared by a viewer's watch and a Run's lazy bind.
//!
//! A held image pull keeps a wait alive up to the overall pull budget. When
//! the pull finishes, the ordinary attach window starts from that moment,
//! because the container start that follows is part of the same first start;
//! the overall budget still caps it.

/// The moving deadline of one wait for a Computer's channel.
pub(crate) struct WaitWindow {
    started: tokio::time::Instant,
    attach: std::time::Duration,
    pull_limit: std::time::Duration,
    pull_seen: bool,
    pull_finished: Option<tokio::time::Instant>,
}

impl WaitWindow {
    /// Starts one wait with its attach and overall pull budgets.
    pub(crate) fn new(
        started: tokio::time::Instant,
        attach: std::time::Duration,
        pull_limit: std::time::Duration,
    ) -> Self {
        Self {
            started,
            attach,
            pull_limit,
            pull_seen: false,
            pull_finished: None,
        }
    }

    /// Records the pull state this wait observed.
    pub(crate) fn observe(&mut self, pulling: bool, now: tokio::time::Instant) {
        if pulling {
            // A new pull returns the wait to the overall pull budget and
            // clears the finished window it had started.
            self.pull_seen = true;
            self.pull_finished = None;
        } else if self.pull_seen && self.pull_finished.is_none() {
            self.pull_finished = Some(now);
        }
    }

    /// Returns the instant this wait ends.
    pub(crate) fn deadline(&self) -> tokio::time::Instant {
        let overall = self.started + self.pull_limit;
        match self.pull_finished {
            Some(finished) => (finished + self.attach).min(overall),
            None if self.pull_seen => overall,
            None => (self.started + self.attach).min(overall),
        }
    }
}
