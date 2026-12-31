//! The neutral clock seam used across domain and runtime services.
//!
//! Keeping [`Clock`], [`ClockExt`], [`ClockInterval`], and the test
//! `ManualClock` in the zero-I/O domain crate lets every layer depend on one
//! wall-and-monotonic time contract without pulling `tokio` or reading the
//! operating system clock directly. Production processes supply the canonical
//! `SystemClock` from `neha-net`.

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::Poll;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;

use crate::time::Timestamp;

/// The wall and monotonic clock Neha services read and sleep against.
pub trait Clock: Send + Sync {
    /// Returns the current wall-clock timestamp (UTC).
    fn now(&self) -> Timestamp;

    /// Returns the current monotonic instant for elapsed-time and expiry
    /// measurements that must not follow wall-clock steps.
    fn monotonic_now(&self) -> Instant;

    /// Waits until the wall clock reaches `at`.
    fn sleep_until(&self, at: Timestamp) -> BoxFuture<'static, ()>;

    /// Waits until the monotonic clock reaches `at`.
    fn sleep_until_monotonic(&self, at: Instant) -> BoxFuture<'static, ()>;

    /// Waits for `duration` of monotonic time.
    ///
    /// The default implementation delegates to
    /// [`Clock::sleep_until_monotonic`]. `ManualClock` overrides this to read
    /// the monotonic clock and register the deadline under a single lock.
    fn sleep(&self, duration: Duration) -> BoxFuture<'static, ()> {
        self.sleep_until_monotonic(self.monotonic_now() + duration)
    }
}

/// Error returned when a [`ClockExt::timeout`] or [`ClockExt::timeout_at`]
/// deadline elapses before its inner future completes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Elapsed;

impl fmt::Display for Elapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("deadline has elapsed")
    }
}

impl std::error::Error for Elapsed {}

/// Extension helpers for any [`Clock`] (including `Arc<dyn Clock>`,
/// `&dyn Clock`, and `&ManualClock`).
pub trait ClockExt: Clock {
    /// Runs `future` to completion or returns [`Elapsed`] if `duration`
    /// elapses on this clock first.
    ///
    /// When both `future` and the deadline are ready on the same poll, `future`
    /// wins (matching `tokio::time::timeout`).
    fn timeout<F: Future + Send>(
        &self,
        duration: Duration,
        future: F,
    ) -> impl Future<Output = Result<F::Output, Elapsed>> + Send + use<Self, F> {
        timeout_future(self.sleep(duration), future)
    }

    /// Runs `future` to completion or returns [`Elapsed`] if `deadline`
    /// elapses on this clock's monotonic timeline first.
    ///
    /// When both `future` and the deadline are ready on the same poll, `future`
    /// wins (matching `tokio::time::timeout_at`).
    fn timeout_at<F: Future + Send>(
        &self,
        deadline: Instant,
        future: F,
    ) -> impl Future<Output = Result<F::Output, Elapsed>> + Send + use<Self, F> {
        timeout_future(self.sleep_until_monotonic(deadline), future)
    }
}

impl<C: Clock + ?Sized> ClockExt for C {}

async fn timeout_future<F: Future>(
    mut sleep: BoxFuture<'static, ()>,
    future: F,
) -> Result<F::Output, Elapsed> {
    let mut future = core::pin::pin!(future);
    core::future::poll_fn(|cx| {
        if let Poll::Ready(value) = future.as_mut().poll(cx) {
            return Poll::Ready(Ok(value));
        }
        if Pin::new(&mut sleep).poll(cx).is_ready() {
            return Poll::Ready(Err(Elapsed));
        }
        Poll::Pending
    })
    .await
}

/// A periodic timer backed by a [`Clock`] with `Delay` missed-tick semantics.
///
/// After each tick completes, the next deadline is scheduled `period` after the
/// clock's current monotonic instant (`now + period`), so a large clock jump
/// (such as advancing a `ManualClock` by an hour) fires once rather than
/// bursting missed ticks.
///
/// [`ClockInterval::tick`] is cancellation-safe: dropping its future preserves
/// the armed sleep and deadline for the next call.
pub struct ClockInterval {
    clock: Arc<dyn Clock>,
    period: Duration,
    next_deadline: Instant,
    pending: Option<BoxFuture<'static, ()>>,
}

impl fmt::Debug for ClockInterval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClockInterval")
            .field("period", &self.period)
            .field("next_deadline", &self.next_deadline)
            .field("armed", &self.pending.is_some())
            .finish()
    }
}

impl ClockInterval {
    /// Creates an interval whose first tick fires after `period`.
    ///
    /// Use [`ClockInterval::new_at`] to supply an explicit first deadline
    /// (for example `clock.monotonic_now()` for an immediate first tick).
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>, period: Duration) -> Self {
        let first_at = clock.monotonic_now() + period;
        Self::new_at(clock, first_at, period)
    }

    /// Creates an interval whose first tick fires at `first_at`, and subsequent
    /// ticks fire `period` after each completed tick (`Delay` semantics).
    #[must_use]
    pub fn new_at(clock: Arc<dyn Clock>, first_at: Instant, period: Duration) -> Self {
        Self {
            clock,
            period,
            next_deadline: first_at,
            pending: None,
        }
    }

    /// Returns the interval's period.
    #[must_use]
    pub fn period(&self) -> Duration {
        self.period
    }

    /// Waits for the next tick and returns the clock's monotonic instant at
    /// completion.
    pub async fn tick(&mut self) -> Instant {
        let sleep = self
            .pending
            .get_or_insert_with(|| self.clock.sleep_until_monotonic(self.next_deadline));
        sleep.await;
        self.pending = None;
        let now = self.clock.monotonic_now();
        self.next_deadline = now + self.period;
        now
    }

    /// Resets the interval so the next tick fires `period` from now.
    pub fn reset(&mut self) {
        self.reset_after(self.period);
    }

    /// Resets the interval so the next tick fires `duration` from now.
    pub fn reset_after(&mut self, duration: Duration) {
        self.reset_at(self.clock.monotonic_now() + duration);
    }

    /// Resets the interval so the next tick fires at `deadline`.
    pub fn reset_at(&mut self, deadline: Instant) {
        self.pending = None;
        self.next_deadline = deadline;
    }
}

#[cfg(any(test, feature = "test-support"))]
mod manual {
    use core::future::Future;
    use core::pin::Pin;
    use core::task::{Context, Poll, Waker};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use futures_util::FutureExt as _;
    use futures_util::future::BoxFuture;

    use super::Clock;
    use crate::time::Timestamp;

    #[derive(Clone, Copy, Debug)]
    enum Deadline {
        Wall(Timestamp),
        Monotonic(Instant),
    }

    #[derive(Debug)]
    struct Waiter {
        id: u64,
        deadline: Deadline,
        waker: Option<Waker>,
        fired: bool,
    }

    #[derive(Debug)]
    struct ManualClockState {
        wall: Timestamp,
        monotonic: Instant,
        auto_wake: bool,
        observations: u64,
        next_id: u64,
        registrations: u64,
        waiters: Vec<Waiter>,
        observers: Vec<(u64, Waker)>,
    }

    impl ManualClockState {
        fn new(wall: Timestamp, monotonic: Instant) -> Self {
            Self {
                wall,
                monotonic,
                auto_wake: true,
                observations: 0,
                next_id: 1,
                registrations: 0,
                waiters: Vec::new(),
                observers: Vec::new(),
            }
        }

        fn alloc_id(&mut self) -> u64 {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            id
        }

        fn is_due(&self, deadline: Deadline) -> bool {
            match deadline {
                Deadline::Wall(at) => self.wall >= at,
                Deadline::Monotonic(at) => self.monotonic >= at,
            }
        }

        fn active_sleepers(&self) -> usize {
            self.waiters.iter().filter(|waiter| !waiter.fired).count()
        }

        fn fire_due_waiters(&mut self) -> Vec<Waker> {
            let wall = self.wall;
            let monotonic = self.monotonic;
            let mut wakers = Vec::new();
            for waiter in &mut self.waiters {
                let due = match waiter.deadline {
                    Deadline::Wall(at) => wall >= at,
                    Deadline::Monotonic(at) => monotonic >= at,
                };
                if !waiter.fired && due {
                    waiter.fired = true;
                    if let Some(waker) = waiter.waker.take() {
                        wakers.push(waker);
                    }
                }
            }
            wakers
        }

        fn take_observers(&mut self) -> Vec<Waker> {
            self.observers.drain(..).map(|(_, waker)| waker).collect()
        }

        fn upsert_observer(&mut self, id: u64, waker: Waker) {
            if let Some((_, slot)) = self
                .observers
                .iter_mut()
                .find(|(entry_id, _)| *entry_id == id)
            {
                *slot = waker;
            } else {
                self.observers.push((id, waker));
            }
        }

        fn remove_observer(&mut self, id: u64) {
            if let Some(index) = self
                .observers
                .iter()
                .position(|(entry_id, _)| *entry_id == id)
            {
                self.observers.swap_remove(index);
            }
        }
    }

    /// A deterministic, `multi_thread`-safe clock a test advances without
    /// waiting for wall time.
    ///
    /// Sleep waiters register on sleep construction rather than on first poll,
    /// eliminating lost wakeups when `advance` races with a spawned task's
    /// first poll. All wakeups happen after releasing the internal mutex.
    #[derive(Debug)]
    pub struct ManualClock {
        state: Arc<Mutex<ManualClockState>>,
    }

    impl Default for ManualClock {
        fn default() -> Self {
            Self::new(
                Timestamp::from_microseconds(1_764_112_704_123_456)
                    .expect("valid default manual clock timestamp"),
            )
        }
    }

    impl ManualClock {
        /// Creates a manual clock starting at `wall` and the current process
        /// monotonic instant.
        #[must_use]
        pub fn new(wall: Timestamp) -> Self {
            Self {
                state: Arc::new(Mutex::new(ManualClockState::new(wall, Instant::now()))),
            }
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, ManualClockState> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Returns how many times [`Clock::now`] has been read on this clock.
        #[must_use]
        pub fn observations(&self) -> u64 {
            self.lock().observations
        }

        /// Returns how many unfired sleep deadlines are currently armed.
        #[must_use]
        pub fn sleepers(&self) -> usize {
            self.lock().active_sleepers()
        }

        /// Returns how many sleep deadlines have fired (via `advance`, `set`, or
        /// `resume`) but have not yet been polled to completion or dropped by
        /// their owning tasks.
        #[must_use]
        pub fn unpolled_fired(&self) -> usize {
            self.lock().waiters.iter().filter(|w| w.fired).count()
        }

        /// Returns the monotonic count of sleep registrations made on this clock.
        #[must_use]
        pub fn registrations(&self) -> u64 {
            self.lock().registrations
        }

        /// Stops [`ManualClock::advance`] and [`ManualClock::set`] from waking
        /// sleeping tasks until [`ManualClock::resume`] is called.
        pub fn pause(&self) {
            self.lock().auto_wake = false;
        }

        /// Re-enables automatic waking and wakes every sleeper whose deadline
        /// has already been reached.
        pub fn resume(&self) {
            let wakers = {
                let mut state = self.lock();
                state.auto_wake = true;
                state.fire_due_waiters()
            };
            wake_all(wakers);
        }

        /// Returns whether automatic waking is currently paused.
        #[must_use]
        pub fn is_paused(&self) -> bool {
            !self.lock().auto_wake
        }

        /// Advances both wall and monotonic time together by `duration`, waking
        /// every due sleeper unless paused.
        pub fn advance(&self, duration: Duration) {
            let wakers = {
                let mut state = self.lock();
                let delta_us = i64::try_from(duration.as_micros()).unwrap_or(i64::MAX);
                state.wall = Timestamp::from_microseconds(
                    state.wall.as_microseconds().saturating_add(delta_us),
                )
                .unwrap_or(state.wall);
                state.monotonic += duration;
                if state.auto_wake {
                    state.fire_due_waiters()
                } else {
                    Vec::new()
                }
            };
            wake_all(wakers);
        }

        /// Sets the wall clock to `wall` without moving the monotonic clock,
        /// waking any wall-clock sleepers whose deadline is now reached unless
        /// paused.
        pub fn set(&self, wall: Timestamp) {
            let wakers = {
                let mut state = self.lock();
                state.wall = wall;
                if state.auto_wake {
                    state.fire_due_waiters()
                } else {
                    Vec::new()
                }
            };
            wake_all(wakers);
        }

        /// Returns the earliest pending monotonic deadline, if any.
        #[must_use]
        pub fn next_monotonic_deadline(&self) -> Option<Instant> {
            self.lock()
                .waiters
                .iter()
                .filter(|waiter| !waiter.fired)
                .filter_map(|waiter| match waiter.deadline {
                    Deadline::Monotonic(at) => Some(at),
                    Deadline::Wall(_) => None,
                })
                .min()
        }

        /// Returns the earliest pending wall-clock deadline, if any.
        #[must_use]
        pub fn next_wall_deadline(&self) -> Option<Timestamp> {
            self.lock()
                .waiters
                .iter()
                .filter(|waiter| !waiter.fired)
                .filter_map(|waiter| match waiter.deadline {
                    Deadline::Wall(at) => Some(at),
                    Deadline::Monotonic(_) => None,
                })
                .min()
        }

        /// Waits until [`ManualClock::registrations`] reaches at least `target`.
        pub fn wait_for_registrations(
            &self,
            target: u64,
        ) -> impl Future<Output = ()> + Send + 'static {
            ObserverFuture {
                state: Arc::clone(&self.state),
                condition: ObserverCondition::Registrations(target),
                observer_id: None,
            }
        }

        /// Waits until at least `count` unfired sleepers are currently armed.
        pub fn wait_for_sleepers(&self, count: usize) -> impl Future<Output = ()> + Send + 'static {
            ObserverFuture {
                state: Arc::clone(&self.state),
                condition: ObserverCondition::Sleepers(count),
                observer_id: None,
            }
        }

        fn register_sleep(
            &self,
            deadline_fn: impl FnOnce(&ManualClockState) -> Deadline,
        ) -> BoxFuture<'static, ()> {
            let (sleep, observers) = {
                let mut state = self.lock();
                let deadline = deadline_fn(&state);
                state.registrations += 1;
                let observers = state.take_observers();
                if state.is_due(deadline) {
                    (None, observers)
                } else {
                    let id = state.alloc_id();
                    state.waiters.push(Waiter {
                        id,
                        deadline,
                        waker: None,
                        fired: false,
                    });
                    (
                        Some(ManualSleep {
                            state: Arc::clone(&self.state),
                            id,
                            completed: false,
                        }),
                        observers,
                    )
                }
            };
            wake_all(observers);
            match sleep {
                Some(pending) => pending.boxed(),
                None => futures_util::future::ready(()).boxed(),
            }
        }
    }

    impl Clock for ManualClock {
        fn now(&self) -> Timestamp {
            let mut state = self.lock();
            state.observations += 1;
            state.wall
        }

        fn monotonic_now(&self) -> Instant {
            self.lock().monotonic
        }

        fn sleep_until(&self, at: Timestamp) -> BoxFuture<'static, ()> {
            self.register_sleep(|_| Deadline::Wall(at))
        }

        fn sleep_until_monotonic(&self, at: Instant) -> BoxFuture<'static, ()> {
            self.register_sleep(|_| Deadline::Monotonic(at))
        }

        fn sleep(&self, duration: Duration) -> BoxFuture<'static, ()> {
            self.register_sleep(|state| Deadline::Monotonic(state.monotonic + duration))
        }
    }

    struct ManualSleep {
        state: Arc<Mutex<ManualClockState>>,
        id: u64,
        completed: bool,
    }

    impl Future for ManualSleep {
        type Output = ();

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let this = self.get_mut();
            if this.completed {
                return Poll::Ready(());
            }
            let mut state = this.state.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(index) = state.waiters.iter().position(|waiter| waiter.id == this.id) else {
                this.completed = true;
                return Poll::Ready(());
            };
            if state.waiters[index].fired {
                let removed = state.waiters.swap_remove(index);
                drop(state);
                drop(removed);
                this.completed = true;
                Poll::Ready(())
            } else {
                let previous = state.waiters[index].waker.replace(cx.waker().clone());
                drop(state);
                drop(previous);
                Poll::Pending
            }
        }
    }

    impl Drop for ManualSleep {
        fn drop(&mut self) {
            if self.completed {
                return;
            }
            let removed = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state
                    .waiters
                    .iter()
                    .position(|waiter| waiter.id == self.id)
                    .map(|index| state.waiters.swap_remove(index))
            };
            drop(removed);
        }
    }

    #[derive(Clone, Copy)]
    enum ObserverCondition {
        Registrations(u64),
        Sleepers(usize),
    }

    impl ObserverCondition {
        fn satisfied(self, state: &ManualClockState) -> bool {
            match self {
                Self::Registrations(target) => state.registrations >= target,
                Self::Sleepers(count) => state.active_sleepers() >= count,
            }
        }
    }

    struct ObserverFuture {
        state: Arc<Mutex<ManualClockState>>,
        condition: ObserverCondition,
        observer_id: Option<u64>,
    }

    impl Future for ObserverFuture {
        type Output = ();

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let this = self.get_mut();
            let mut state = this.state.lock().unwrap_or_else(PoisonError::into_inner);
            if this.condition.satisfied(&state) {
                if let Some(id) = this.observer_id.take() {
                    state.remove_observer(id);
                }
                return Poll::Ready(());
            }
            let id = match this.observer_id {
                Some(id) => id,
                None => {
                    let id = state.alloc_id();
                    this.observer_id = Some(id);
                    id
                }
            };
            state.upsert_observer(id, cx.waker().clone());
            Poll::Pending
        }
    }

    impl Drop for ObserverFuture {
        fn drop(&mut self) {
            let Some(id) = self.observer_id.take() else {
                return;
            };
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.remove_observer(id);
        }
    }

    fn wake_all(wakers: Vec<Waker>) {
        for waker in wakers {
            waker.wake();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub use manual::ManualClock;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn manual_clock_sleeps_on_wall_monotonic_and_relative_deadlines() {
        let clock = Arc::new(ManualClock::default());
        let wall_now = clock.now();
        let wall_at = Timestamp::from_microseconds(wall_now.as_microseconds() + 1_000_000).unwrap();
        let mono_at = clock.monotonic_now() + Duration::from_secs(2);

        let wall_sleep = clock.sleep_until(wall_at);
        let mono_sleep = clock.sleep_until_monotonic(mono_at);
        let rel_sleep = clock.sleep(Duration::from_secs(3));
        assert_eq!(clock.sleepers(), 3);
        assert_eq!(clock.registrations(), 3);
        assert_eq!(clock.next_wall_deadline(), Some(wall_at));
        assert_eq!(clock.next_monotonic_deadline(), Some(mono_at));

        tokio::pin!(wall_sleep);
        tokio::pin!(mono_sleep);
        tokio::pin!(rel_sleep);
        assert!(futures_util::poll!(wall_sleep.as_mut()).is_pending());
        assert!(futures_util::poll!(mono_sleep.as_mut()).is_pending());
        assert!(futures_util::poll!(rel_sleep.as_mut()).is_pending());

        clock.advance(Duration::from_secs(1));
        assert!(futures_util::poll!(wall_sleep.as_mut()).is_ready());
        assert!(futures_util::poll!(mono_sleep.as_mut()).is_pending());
        assert_eq!(clock.sleepers(), 2);
        assert_eq!(clock.next_wall_deadline(), None);

        clock.advance(Duration::from_secs(1));
        assert!(futures_util::poll!(mono_sleep.as_mut()).is_ready());
        assert!(futures_util::poll!(rel_sleep.as_mut()).is_pending());
        assert_eq!(clock.sleepers(), 1);

        clock.advance(Duration::from_secs(1));
        rel_sleep.await;
        assert_eq!(clock.sleepers(), 0);
        assert_eq!(clock.next_monotonic_deadline(), None);
    }

    #[test]
    fn manual_clock_advances_wall_and_monotonic_together_and_set_moves_wall_only() {
        let start = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
        let clock = ManualClock::new(start);
        assert_eq!(clock.observations(), 0);
        let wall = clock.now().as_microseconds();
        assert_eq!(wall, start.as_microseconds());
        assert_eq!(clock.observations(), 1);
        let monotonic = clock.monotonic_now();

        clock.advance(Duration::from_millis(250));
        assert_eq!(clock.now().as_microseconds(), wall + 250_000);
        assert_eq!(
            clock.monotonic_now(),
            monotonic + Duration::from_millis(250)
        );

        let jumped = Timestamp::from_microseconds(wall + 10_000_000).unwrap();
        clock.set(jumped);
        assert_eq!(clock.now(), jumped);
        assert_eq!(
            clock.monotonic_now(),
            monotonic + Duration::from_millis(250)
        );
    }

    #[tokio::test]
    async fn advance_between_sleep_creation_and_first_poll_never_loses_wakeup() {
        let clock = Arc::new(ManualClock::default());
        let sleeping = clock.sleep(Duration::from_secs(5));
        assert_eq!(clock.sleepers(), 1);
        assert_eq!(clock.registrations(), 1);

        // Advance before `sleeping` is ever polled.
        clock.advance(Duration::from_secs(5));
        assert_eq!(clock.sleepers(), 0);

        tokio::pin!(sleeping);
        assert!(futures_util::poll!(sleeping.as_mut()).is_ready());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn multi_thread_wait_for_registrations_and_advance_is_race_free() {
        let clock = Arc::new(ManualClock::default());
        for i in 0..64u64 {
            let before = clock.registrations();
            let worker_clock: Arc<dyn Clock> = Arc::clone(&clock) as Arc<dyn Clock>;
            let handle = tokio::spawn(async move {
                worker_clock.sleep(Duration::from_secs(10)).await;
                i
            });
            clock.wait_for_registrations(before + 1).await;
            clock.advance(Duration::from_secs(10));
            assert_eq!(handle.await.unwrap(), i);
        }
        assert_eq!(clock.sleepers(), 0);
    }

    #[tokio::test]
    async fn dropping_cancelled_sleep_and_timeout_cleans_up_waiters() {
        let clock = Arc::new(ManualClock::default());
        {
            let _unused = clock.sleep(Duration::from_secs(30));
            assert_eq!(clock.sleepers(), 1);
        }
        assert_eq!(clock.sleepers(), 0);

        let clock_dyn: Arc<dyn Clock> = Arc::clone(&clock) as Arc<dyn Clock>;
        let result = clock_dyn
            .timeout(Duration::from_secs(30), std::future::ready(7usize))
            .await;
        assert_eq!(result, Ok(7));
        assert_eq!(clock.sleepers(), 0);
    }

    #[tokio::test]
    async fn timeout_biases_ready_future_over_elapsed_deadline_and_supports_spawn() {
        let clock = Arc::new(ManualClock::default());
        // Zero-duration timeout with an immediately-ready future must return Ok.
        let value = clock
            .timeout(Duration::ZERO, std::future::ready("ready"))
            .await;
        assert_eq!(value, Ok("ready"));

        // Pending future times out once the clock advances.
        let clock_dyn: Arc<dyn Clock> = Arc::clone(&clock) as Arc<dyn Clock>;
        let before = clock.registrations();
        let spawned = tokio::spawn(async move {
            clock_dyn
                .timeout(Duration::from_secs(5), std::future::pending::<()>())
                .await
        });
        clock.wait_for_registrations(before + 1).await;
        clock.advance(Duration::from_secs(5));
        assert_eq!(spawned.await.unwrap(), Err(Elapsed));

        // Works with borrowed local state shorter than `&clock`.
        let local = String::from("borrowed");
        let borrowed = clock
            .timeout_at(clock.monotonic_now() + Duration::from_secs(1), async {
                local.as_str()
            })
            .await;
        assert_eq!(borrowed, Ok("borrowed"));
    }

    #[tokio::test]
    async fn clock_interval_uses_delay_semantics_and_reset() {
        let clock = Arc::new(ManualClock::default());
        let start = clock.monotonic_now();
        let mut interval = ClockInterval::new(
            Arc::clone(&clock) as Arc<dyn Clock>,
            Duration::from_secs(60),
        );
        assert_eq!(interval.period(), Duration::from_secs(60));

        // Advance 1 hour: tick fires once and schedules the next tick at now + 60s.
        {
            let tick = interval.tick();
            tokio::pin!(tick);
            assert!(futures_util::poll!(tick.as_mut()).is_pending());
            assert_eq!(clock.sleepers(), 1);
            clock.advance(Duration::from_secs(3600));
            let ticked_at = tick.await;
            assert_eq!(ticked_at, start + Duration::from_secs(3600));
        }

        // Next tick must wait a full 60s, not burst 59 missed ticks.
        {
            let tick2 = interval.tick();
            tokio::pin!(tick2);
            assert!(futures_util::poll!(tick2.as_mut()).is_pending());
            clock.advance(Duration::from_secs(59));
            assert!(futures_util::poll!(tick2.as_mut()).is_pending());
            clock.advance(Duration::from_secs(1));
            assert_eq!(tick2.await, start + Duration::from_secs(3660));
        }

        // Reset cancels any armed deadline and reschedules relative to now.
        {
            let tick3 = interval.tick();
            tokio::pin!(tick3);
            assert!(futures_util::poll!(tick3.as_mut()).is_pending());
        }
        assert_eq!(clock.sleepers(), 1);
        interval.reset_after(Duration::from_secs(5));
        assert_eq!(clock.sleepers(), 0);
        {
            let tick4 = interval.tick();
            tokio::pin!(tick4);
            assert!(futures_util::poll!(tick4.as_mut()).is_pending());
            clock.advance(Duration::from_secs(5));
            assert_eq!(tick4.await, start + Duration::from_secs(3665));
        }
    }

    #[tokio::test]
    async fn pause_holds_sleepers_across_advance_until_resume() {
        let clock = Arc::new(ManualClock::default());
        clock.pause();
        assert!(clock.is_paused());

        let wall_at =
            Timestamp::from_microseconds(clock.now().as_microseconds() + 1_000_000).unwrap();
        let wall_sleep = clock.sleep_until(wall_at);
        let mono_sleep = clock.sleep(Duration::from_secs(1));
        tokio::pin!(wall_sleep);
        tokio::pin!(mono_sleep);
        assert!(futures_util::poll!(wall_sleep.as_mut()).is_pending());
        assert!(futures_util::poll!(mono_sleep.as_mut()).is_pending());

        clock.advance(Duration::from_secs(10));
        assert!(futures_util::poll!(wall_sleep.as_mut()).is_pending());
        assert!(futures_util::poll!(mono_sleep.as_mut()).is_pending());
        assert_eq!(clock.sleepers(), 2);

        clock.resume();
        assert!(!clock.is_paused());
        assert!(futures_util::poll!(wall_sleep.as_mut()).is_ready());
        assert!(futures_util::poll!(mono_sleep.as_mut()).is_ready());
        assert_eq!(clock.sleepers(), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_for_sleepers_resolves_when_background_task_arms_sleep() {
        let clock = Arc::new(ManualClock::default());
        let worker_clock: Arc<dyn Clock> = Arc::clone(&clock) as Arc<dyn Clock>;
        let handle = tokio::spawn(async move {
            worker_clock.sleep(Duration::from_secs(20)).await;
        });
        clock.wait_for_sleepers(1).await;
        assert_eq!(clock.sleepers(), 1);
        clock.advance(Duration::from_secs(20));
        handle.await.unwrap();
        assert_eq!(clock.sleepers(), 0);
    }
}
