//! Interactive capture pacing for Local screen viewers.
//!
//! A Local viewer's frame requests are served at the cadence the desktop is
//! in: input from the User makes capture responsive, a changing screen is
//! watched at a steady rate, and an unchanged screen backs off so an idle
//! viewer costs little CPU and bandwidth. Every Local viewer shares one
//! [`InputActivity`] so input through any of them wakes the others.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tokio::sync::Notify;

/// How long after a Local viewer's input the desktop stays in its active cadence.
pub(crate) const ACTIVE_WINDOW_MS: u64 = 1_500;
/// Capture interval while the User is actively operating the desktop.
pub(crate) const ACTIVE_INTERVAL: Duration = Duration::from_millis(60);
/// Capture interval while the screen is being watched and can change.
pub(crate) const VIEWING_INTERVAL: Duration = Duration::from_millis(180);
/// Capture interval after the screen has been identical for a while.
pub(crate) const STATIC_INTERVAL: Duration = Duration::from_millis(500);
/// How many consecutive identical frames put the pacer in its static cadence.
pub(crate) const STATIC_IDENTICAL_FRAMES: u32 = 5;

/// No input has reached a Local desktop yet.
const NEVER: u64 = u64::MAX;

/// Shared Local input activity: when input last reached the desktop and a
/// wake signal for viewers sleeping between captures.
pub(crate) struct InputActivity {
    origin: tokio::time::Instant,
    last_input_ms: AtomicU64,
    last_capture_ms: AtomicU64,
    wake: Notify,
}

impl InputActivity {
    pub(crate) fn new() -> Self {
        Self {
            origin: tokio::time::Instant::now(),
            last_input_ms: AtomicU64::new(NEVER),
            last_capture_ms: AtomicU64::new(NEVER),
            wake: Notify::new(),
        }
    }

    /// Records that a User's input reached the desktop and wakes capture waits.
    #[cfg(any(feature = "daemon", test))]
    pub(crate) fn note_input(&self) {
        self.last_input_ms.store(self.now_ms(), Ordering::Release);
        self.wake.notify_waiters();
    }

    /// Records that a capture completed, setting the floor for the next one.
    pub(crate) fn note_capture(&self) {
        self.last_capture_ms.store(self.now_ms(), Ordering::Release);
    }

    /// Milliseconds since this handle was created.
    pub(crate) fn now_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(NEVER - 1)
    }

    /// When input last reached a Local desktop, if any has.
    pub(crate) fn last_input_ms(&self) -> Option<u64> {
        let last = self.last_input_ms.load(Ordering::Acquire);
        (last != NEVER).then_some(last)
    }

    /// When the last capture finished, if any has.
    pub(crate) fn last_capture_ms(&self) -> Option<u64> {
        let last = self.last_capture_ms.load(Ordering::Acquire);
        (last != NEVER).then_some(last)
    }

    /// The interval before the next capture for a run of identical frames.
    pub(crate) fn interval(&self, identical_frames: u32) -> Duration {
        pacing_interval(self.now_ms(), self.last_input_ms(), identical_frames)
    }

    /// Whether the desktop is in its static cadence now.
    pub(crate) fn is_static(&self, identical_frames: u32) -> bool {
        is_static(self.now_ms(), self.last_input_ms(), identical_frames)
    }

    fn is_active(&self) -> bool {
        active(self.now_ms(), self.last_input_ms())
    }

    /// How long remains before [`ACTIVE_INTERVAL`] has passed since the last
    /// capture.
    fn active_floor(&self) -> Duration {
        let Some(last) = self.last_capture_ms() else {
            return Duration::ZERO;
        };
        ACTIVE_INTERVAL.saturating_sub(Duration::from_millis(self.now_ms().saturating_sub(last)))
    }

    /// Waits out the current capture interval, returning early when viewer
    /// input arrives, but never sooner than [`ACTIVE_INTERVAL`] after the
    /// previous capture.
    pub(crate) async fn wait_for_capture(&self, identical_frames: u32) {
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            // Register before reading the clock so input from another task
            // between the deadline calculation and the sleep cannot be missed.
            notified.as_mut().enable();
            let delay = self.interval(identical_frames);
            tokio::select! {
                () = tokio::time::sleep(delay) => return,
                () = notified => {
                    // Input makes the desktop active again; capture now rather
                    // than serving the remainder of a viewing or static wait,
                    // but wait out the active interval since the last capture
                    // so an idle-to-active wake cannot capture twice in a row.
                    if self.is_active() {
                        tokio::time::sleep(self.active_floor()).await;
                        return;
                    }
                }
            }
        }
    }
}

impl Default for InputActivity {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether input inside the active window makes capture responsive now.
fn active(now_ms: u64, last_input_ms: Option<u64>) -> bool {
    last_input_ms.is_some_and(|last| now_ms.saturating_sub(last) < ACTIVE_WINDOW_MS)
}

/// The capture interval for the desktop's current state.
///
/// Input inside [`ACTIVE_WINDOW_MS`] takes precedence over the static cadence.
/// The frame that starts a run counts as the first of [`STATIC_IDENTICAL_FRAMES`].
pub(crate) fn pacing_interval(
    now_ms: u64,
    last_input_ms: Option<u64>,
    identical_frames: u32,
) -> Duration {
    if active(now_ms, last_input_ms) {
        ACTIVE_INTERVAL
    } else if is_static(now_ms, last_input_ms, identical_frames) {
        STATIC_INTERVAL
    } else {
        VIEWING_INTERVAL
    }
}

/// Whether no recent input and a long identical-frame run put capture in the
/// static cadence.
pub(crate) fn is_static(now_ms: u64, last_input_ms: Option<u64>, identical_frames: u32) -> bool {
    !active(now_ms, last_input_ms) && identical_frames >= STATIC_IDENTICAL_FRAMES
}

static ACTIVITY: LazyLock<Arc<InputActivity>> = LazyLock::new(|| Arc::new(InputActivity::new()));

/// The process-global Local input activity shared by the daemon and its viewers.
pub(crate) fn activity() -> Arc<InputActivity> {
    Arc::clone(&ACTIVITY)
}

/// Records input from a Local viewer that reached the desktop.
#[cfg(any(feature = "daemon", test))]
pub(crate) fn note_input() {
    ACTIVITY.note_input();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cadence_tracks_input_and_identical_frames() {
        // No input: viewing until the fifth identical frame, then static.
        assert_eq!(pacing_interval(0, None, 1), Duration::from_millis(180));
        assert_eq!(pacing_interval(10_000, None, 4), Duration::from_millis(180));
        assert_eq!(pacing_interval(10_000, None, 5), Duration::from_millis(500));

        // Input in the window is active up to, but not including, 1500ms.
        assert_eq!(
            pacing_interval(1_499, Some(0), 1),
            Duration::from_millis(60)
        );
        assert_eq!(
            pacing_interval(1_500, Some(0), 1),
            Duration::from_millis(180)
        );

        // Active input beats the static cadence; static resumes after the window.
        assert_eq!(
            pacing_interval(1_499, Some(1_000), 5),
            Duration::from_millis(60)
        );
        assert_eq!(
            pacing_interval(2_500, Some(1_000), 5),
            Duration::from_millis(500)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn input_wakes_a_sleeping_capture_and_restores_the_active_cadence() {
        let activity = Arc::new(InputActivity::new());
        let start = tokio::time::Instant::now();
        tokio::join!(activity.wait_for_capture(5), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            activity.note_input();
        });
        assert_eq!(
            start.elapsed(),
            Duration::from_millis(100),
            "input ends a long static wait early"
        );
        assert_eq!(activity.last_input_ms(), Some(100));

        let start = tokio::time::Instant::now();
        activity.wait_for_capture(5).await;
        assert_eq!(
            start.elapsed(),
            Duration::from_millis(60),
            "input restores the active cadence even after a static run"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_without_input_takes_the_cadence_its_state_asks_for() {
        let activity = InputActivity::new();
        for (frames, expected) in [
            (1, Duration::from_millis(180)),
            (5, Duration::from_millis(500)),
        ] {
            let start = tokio::time::Instant::now();
            activity.wait_for_capture(frames).await;
            assert_eq!(start.elapsed(), expected);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn input_waking_an_idle_wait_waits_out_the_active_interval_since_the_last_capture() {
        let activity = Arc::new(InputActivity::new());
        activity.note_capture();
        let start = tokio::time::Instant::now();
        tokio::join!(activity.wait_for_capture(5), async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            activity.note_input();
        });
        assert_eq!(
            start.elapsed(),
            Duration::from_millis(60),
            "input 10ms after a capture waits out the 60ms active interval"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn input_waking_an_idle_wait_after_the_active_interval_captures_at_once() {
        let activity = Arc::new(InputActivity::new());
        activity.note_capture();
        let start = tokio::time::Instant::now();
        tokio::join!(activity.wait_for_capture(5), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            activity.note_input();
        });
        assert_eq!(
            start.elapsed(),
            Duration::from_millis(100),
            "input after the active interval ends a static wait immediately"
        );
    }
}
