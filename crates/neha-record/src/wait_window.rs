//! The moving deadline shared by a viewer's watch and a Run's lazy bind.
//!
//! A held image pull keeps a wait alive up to the overall pull budget. When
//! the pull finishes, the ordinary attach window starts from that moment,
//! because the container start that follows is part of the same first start;
//! the overall budget still caps it.
//!
//! A Hosted Worker may also wait in the Supervisor's queue for a free active
//! slot. That queue has its own budget, anchored when the wait first enters
//! the queue so a long image pull or Workspace restore before it cannot eat
//! the queue window. Leaving the queue starts the ordinary attach and pull
//! windows from the moment the Worker is admitted, so queue time never
//! consumes the startup budget and a pull observed before or during the queue
//! cannot shorten the new window.

/// The moving deadline of one wait for a Computer's channel.
pub struct WaitWindow {
    started: tokio::time::Instant,
    attach: std::time::Duration,
    pull_limit: std::time::Duration,
    queue_limit: std::time::Duration,
    pull_seen: bool,
    pull_finished: Option<tokio::time::Instant>,
    queued: bool,
    /// When this wait first entered the queue. A later re-entry keeps the
    /// first anchor so a Worker that keeps queuing cannot reset its budget.
    first_queued: Option<tokio::time::Instant>,
    queue_finished: Option<tokio::time::Instant>,
}

impl WaitWindow {
    /// Starts one wait with its attach and overall pull budgets.
    ///
    /// The queue budget defaults to the overall pull budget; callers with a
    /// different queue limit override it with [`Self::with_queue_limit`].
    pub fn new(
        started: tokio::time::Instant,
        attach: std::time::Duration,
        pull_limit: std::time::Duration,
    ) -> Self {
        Self {
            started,
            attach,
            pull_limit,
            queue_limit: pull_limit,
            pull_seen: false,
            pull_finished: None,
            queued: false,
            first_queued: None,
            queue_finished: None,
        }
    }

    /// Sets the overall budget a wait may spend queued for an active slot.
    #[must_use]
    pub fn with_queue_limit(mut self, queue_limit: std::time::Duration) -> Self {
        self.queue_limit = queue_limit;
        self
    }

    /// Records the pull and queue state this wait observed.
    ///
    /// While queued the wait follows the queue budget from the first instant
    /// it entered the queue and ignores pull state: a pull seen before or
    /// during the queue belongs to an earlier admission attempt. Each
    /// observation that leaves the queue records when the ordinary startup
    /// window began, clears the old pull record, and resumes from the pull
    /// state current at that moment.
    pub fn observe(&mut self, pulling: bool, queued: bool, now: tokio::time::Instant) {
        if queued {
            self.queued = true;
            // Anchor the queue budget on the first entry. A Worker that
            // re-enters the queue later keeps the original anchor.
            self.first_queued.get_or_insert(now);
            return;
        }
        if self.queued {
            self.queued = false;
            // A Worker can enter the queue again after it started (a Pod that
            // became unschedulable). Each departure starts a fresh startup
            // window from when the Worker left the queue.
            self.queue_finished = Some(now);
            self.pull_seen = pulling;
            self.pull_finished = None;
            return;
        }
        if pulling {
            // A new pull returns the wait to the overall pull budget and
            // clears the finished window it had started.
            self.pull_seen = true;
            self.pull_finished = None;
        } else if self.pull_seen && self.pull_finished.is_none() {
            self.pull_finished = Some(now);
        }
    }

    /// Returns whether this wait is currently queued for a Worker slot.
    #[must_use]
    pub fn is_queued(&self) -> bool {
        self.queued
    }

    /// Returns the instant this wait ends.
    pub fn deadline(&self) -> tokio::time::Instant {
        if self.queued {
            let queued_at = self.first_queued.unwrap_or(self.started);
            return queued_at + self.queue_limit;
        }
        let anchor = self.queue_finished.unwrap_or(self.started);
        let overall = anchor + self.pull_limit;
        match self.pull_finished {
            Some(finished) => (finished + self.attach).min(overall),
            None if self.pull_seen => overall,
            None => (anchor + self.attach).min(overall),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::WaitWindow;

    const ATTACH: Duration = Duration::from_secs(60);
    const PULL: Duration = Duration::from_secs(600);
    const QUEUE: Duration = Duration::from_secs(120);

    fn base() -> Instant {
        Instant::now()
    }

    #[test]
    fn a_queued_wait_ends_at_its_queue_limit() {
        let started = base();
        let mut window = WaitWindow::new(started, ATTACH, PULL).with_queue_limit(QUEUE);
        assert!(!window.is_queued());

        window.observe(false, true, started);
        assert!(window.is_queued());
        assert_eq!(window.deadline(), started + QUEUE);

        // A pull seen while queued must not shorten or extend the queue
        // deadline, nor leak into the window after the queue ends.
        window.observe(true, true, started + Duration::from_secs(10));
        assert_eq!(window.deadline(), started + QUEUE);
        window.observe(false, true, started + Duration::from_secs(20));
        assert_eq!(window.deadline(), started + QUEUE);
    }

    #[test]
    fn a_long_pull_before_the_queue_does_not_consume_the_queue_window() {
        let started = base();
        let mut window = WaitWindow::new(started, ATTACH, PULL).with_queue_limit(QUEUE);
        // A restore or pull runs for 150 seconds before the Worker queues.
        window.observe(true, false, started);
        let queued_at = started + Duration::from_secs(150);
        window.observe(true, true, queued_at);
        assert!(window.is_queued());
        assert_eq!(
            window.deadline(),
            queued_at + QUEUE,
            "the queue budget starts when the wait first enters the queue"
        );

        // A later queue read does not move the anchor.
        window.observe(false, true, queued_at + Duration::from_secs(30));
        assert_eq!(window.deadline(), queued_at + QUEUE);

        // Leaving the queue gives the full attach window from admission.
        let admitted = queued_at + Duration::from_secs(100);
        window.observe(false, false, admitted);
        assert_eq!(window.deadline(), admitted + ATTACH);
    }

    #[test]
    fn a_second_queue_keeps_the_first_queue_anchor() {
        let started = base();
        let mut window = WaitWindow::new(started, ATTACH, PULL).with_queue_limit(QUEUE);
        let first_queued = started + Duration::from_secs(10);
        window.observe(false, true, first_queued);
        let admitted = first_queued + Duration::from_secs(20);
        window.observe(false, false, admitted);
        assert_eq!(window.deadline(), admitted + ATTACH);

        // Re-entering the queue after admission keeps the first queue start:
        // repeated queueing cannot renew the queue budget forever.
        window.observe(false, true, admitted + Duration::from_secs(5));
        assert_eq!(window.deadline(), first_queued + QUEUE);
    }

    #[test]
    fn leaving_the_queue_starts_a_full_attach_window() {
        let started = base();
        let mut window = WaitWindow::new(started, ATTACH, PULL).with_queue_limit(QUEUE);
        window.observe(false, true, started);
        let admitted = started + Duration::from_secs(110);
        window.observe(false, false, admitted);
        assert!(!window.is_queued());
        assert_eq!(window.deadline(), admitted + ATTACH);
    }

    #[test]
    fn an_old_pull_cannot_shorten_the_post_queue_window() {
        let started = base();
        let mut window = WaitWindow::new(started, ATTACH, PULL).with_queue_limit(QUEUE);
        // A pull before the queue finished long before admission. Without the
        // queue reset it would cap the attach window at the old start.
        window.observe(true, false, started + Duration::from_secs(5));
        let pull_finished = started + Duration::from_secs(10);
        window.observe(false, false, pull_finished);
        window.observe(false, true, started + Duration::from_secs(30));

        let admitted = started + Duration::from_secs(100);
        window.observe(false, false, admitted);
        assert_eq!(
            window.deadline(),
            admitted + ATTACH,
            "a pull from before the queue must not cap the new attach window"
        );

        // A pull already running when the queue ends counts from admission:
        // its overall budget starts there and its finish starts the attach
        // window from the finish.
        let mut running = WaitWindow::new(started, ATTACH, PULL).with_queue_limit(QUEUE);
        running.observe(true, true, started + Duration::from_secs(10));
        running.observe(true, false, admitted);
        assert_eq!(
            running.deadline(),
            admitted + PULL,
            "a pull running at admission gets its own overall budget"
        );
        let pulled = admitted + Duration::from_secs(30);
        running.observe(false, false, pulled);
        assert_eq!(running.deadline(), pulled + ATTACH);
    }

    #[test]
    fn leaving_a_queue_with_a_new_pull_keeps_the_full_attach_after_it() {
        let started = base();
        let mut window = WaitWindow::new(started, ATTACH, PULL).with_queue_limit(QUEUE);
        window.observe(false, true, started);
        let admitted = started + Duration::from_secs(50);
        window.observe(false, false, admitted);
        assert_eq!(window.deadline(), admitted + ATTACH);

        // A pull that starts after admission still extends the wait.
        window.observe(true, false, admitted + Duration::from_secs(10));
        assert_eq!(window.deadline(), admitted + PULL);
        let pulled = admitted + Duration::from_secs(20);
        window.observe(false, false, pulled);
        assert_eq!(window.deadline(), pulled + ATTACH);
    }

    #[test]
    fn a_second_queue_after_starting_still_gets_a_full_attach_window() {
        let started = base();
        let mut window = WaitWindow::new(started, ATTACH, PULL).with_queue_limit(QUEUE);
        window.observe(false, true, started);
        let first_admitted = started + Duration::from_secs(50);
        window.observe(false, false, first_admitted);
        assert_eq!(window.deadline(), first_admitted + ATTACH);

        // The started Worker queues again (for example a Pod becomes
        // unschedulable), then leaves the queue later; the old departure must
        // not keep the already-expired deadline.
        window.observe(false, true, started + Duration::from_secs(60));
        let second_admitted = started + Duration::from_secs(90);
        window.observe(false, false, second_admitted);
        assert_eq!(window.deadline(), second_admitted + ATTACH);
    }

    #[test]
    fn a_never_queued_wait_keeps_the_old_behaviour() {
        let started = base();
        let mut window = WaitWindow::new(started, ATTACH, PULL);
        window.observe(false, false, started);
        assert!(!window.is_queued());
        assert_eq!(window.deadline(), started + ATTACH);

        let mut pulling = WaitWindow::new(started, ATTACH, PULL);
        pulling.observe(true, false, started);
        assert_eq!(pulling.deadline(), started + PULL);
        let finished = started + Duration::from_secs(100);
        pulling.observe(false, false, finished);
        assert_eq!(pulling.deadline(), finished + ATTACH);

        // The overall pull budget still caps a late finish.
        let mut late = WaitWindow::new(started, ATTACH, PULL);
        late.observe(true, false, started);
        late.observe(false, false, started + PULL - Duration::from_secs(10));
        assert_eq!(late.deadline(), started + PULL);
    }
}
