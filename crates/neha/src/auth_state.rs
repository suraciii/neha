//! Deployment-wide transient authentication state and sliding-window budgets.
//!
//! The storage boundary, its value vocabulary, and the process-local backend
//! live in the domain so the Space and the Control Plane share one contract.
//! The Cluster PostgreSQL backend lives in `neha-host` alongside the
//! `auth_state` and `rate_limit_attempts` Host tables.

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;

/// Transient authentication storage failed.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct AuthStateError(String);

impl AuthStateError {
    /// Creates an authentication state storage error with the given message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// One stored value and its Unix-microsecond expiry.
#[derive(Clone, Debug)]
pub struct StoredAuthState {
    /// The serialized value.
    pub value: Vec<u8>,
    /// The Unix-microsecond deadline.
    pub expires_at: i64,
}

/// Whether one rate-limit reservation entered the current window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimitPermit {
    /// Whether the request may proceed.
    pub allowed: bool,
    /// The reservation timestamp returned for a later refund.
    pub window_start: i64,
}

/// The storage boundary for short-lived authentication state.
///
/// Methods are object-safe through boxed futures. `consume` is the atomic
/// one-use operation; `update` compares the previous bytes so concurrent
/// settlements cannot both replace the same value.
pub trait AuthStateBackend: Send + Sync {
    /// Reads one live value.
    fn get<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>>;
    /// Stores one value until its Unix-microsecond deadline.
    fn put<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        value: Vec<u8>,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>>;
    /// Atomically removes and returns one live value.
    fn consume<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>>;
    /// Removes one value and reports whether it existed.
    fn remove<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>>;
    /// Lists the live values of one kind for bounded-ceremony cleanup.
    fn entries<'a>(
        &'a self,
        kind: &'a str,
    ) -> BoxFuture<'a, Result<Vec<(String, StoredAuthState)>, AuthStateError>>;
    /// Replaces a value only when its previous bytes still match.
    fn update<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        expected: &'a [u8],
        value: Vec<u8>,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>>;
    /// Atomically reserves one attempt in a sliding window.
    fn reserve_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        window_seconds: i64,
        limit: u32,
        max_keys: usize,
        now_micros: i64,
    ) -> BoxFuture<'a, Result<RateLimitPermit, AuthStateError>>;
    /// Returns one reservation identified by its timestamp.
    fn refund_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        window_start: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>>;
    /// Clears every attempt for one key.
    fn clear_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), AuthStateError>>;
    /// Deletes expired values and old rate-limit attempts.
    fn sweep<'a>(&'a self) -> BoxFuture<'a, Result<(), AuthStateError>>;
}

/// Builds the process-local authentication state backend reading wall time
/// through `now`, in Unix microseconds.
///
/// Production passes the operating system clock from the deployment adapter;
/// tests inject a clock they can advance so expiry is deterministic.
#[must_use]
pub fn local_with_clock(now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Arc<dyn AuthStateBackend> {
    Arc::new(LocalAuthState::with_clock(now))
}

struct LocalAuthState {
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    values: std::sync::Mutex<HashMap<(String, String), StoredAuthState>>,
    /// Rate-limit attempts grouped by kind, then key, so one kind's keys are
    /// inspected without walking every other kind.
    rates: std::sync::Mutex<HashMap<String, RateBucket>>,
}

impl LocalAuthState {
    fn with_clock(now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self {
            now,
            values: std::sync::Mutex::new(HashMap::new()),
            rates: std::sync::Mutex::new(HashMap::new()),
        }
    }

    fn now(&self) -> i64 {
        (self.now)()
    }
}

/// One kind's sliding-window reservations.
///
/// `last_now` keeps a kind's clock monotonic: callers read the wall clock
/// before taking the mutex, so a slower caller can arrive with an earlier
/// timestamp than the one already accepted. Clamping to the latest accepted
/// time keeps the sliding window well defined. `window` is the last window
/// the kind reserved with, so `sweep` can drop stale keys without the
/// reservation path walking every key.
#[derive(Default)]
struct RateBucket {
    attempts: HashMap<String, Vec<i64>>,
    last_now: i64,
    window: i64,
    /// When the reservation path last pruned the whole kind. Pruning once per
    /// window bounds an actively used kind to one window of stale keys.
    pruned_at: i64,
}

impl AuthStateBackend for LocalAuthState {
    fn get<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            let mut values = self
                .values
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let index = (kind, key);
            let Some(stored) = values.get(&index) else {
                return Ok(None);
            };
            if stored.expires_at <= self.now() {
                values.remove(&index);
                return Ok(None);
            }
            Ok(Some(stored.value.clone()))
        })
    }

    fn put<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        value: Vec<u8>,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            self.values
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(
                    (kind.to_owned(), key.to_owned()),
                    StoredAuthState { value, expires_at },
                );
            Ok(())
        })
    }

    fn consume<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            let mut values = self
                .values
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(stored) = values.remove(&(kind, key)) else {
                return Ok(None);
            };
            if stored.expires_at <= self.now() {
                return Ok(None);
            }
            Ok(Some(stored.value))
        })
    }

    fn remove<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            Ok(self
                .values
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&(kind.to_owned(), key.to_owned()))
                .is_some())
        })
    }

    fn entries<'a>(
        &'a self,
        kind: &'a str,
    ) -> BoxFuture<'a, Result<Vec<(String, StoredAuthState)>, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let now = self.now();
            let mut values = self
                .values
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            values.retain(|(held_kind, _), stored| held_kind != &kind || stored.expires_at > now);
            Ok(values
                .iter()
                .filter(|((held_kind, _), _)| held_kind == &kind)
                .map(|((_, key), stored)| (key.clone(), stored.clone()))
                .collect())
        })
    }

    fn update<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        expected: &'a [u8],
        value: Vec<u8>,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<bool, AuthStateError>> {
        Box::pin(async move {
            let kind = kind.to_owned();
            let key = key.to_owned();
            let expected = expected.to_vec();
            let mut values = self
                .values
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let index = (kind, key);
            let Some(stored) = values.get(&index) else {
                return Ok(false);
            };
            if stored.expires_at <= self.now() || stored.value != expected {
                return Ok(false);
            }
            values.insert(index, StoredAuthState { value, expires_at });
            Ok(true)
        })
    }

    fn reserve_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        window_seconds: i64,
        limit: u32,
        max_keys: usize,
        now_micros: i64,
    ) -> BoxFuture<'a, Result<RateLimitPermit, AuthStateError>> {
        Box::pin(async move {
            let window = window_seconds
                .max(1)
                .checked_mul(1_000_000)
                .unwrap_or(i64::MAX);
            let mut rates = self
                .rates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let bucket = rates.entry(kind.to_owned()).or_default();
            // A caller computes `now_micros` before taking this lock, so two
            // threads can arrive out of timestamp order. Clamping keeps the
            // window monotonic: the sliding window never moves backwards.
            let now = now_micros.max(bucket.last_now);
            bucket.last_now = now;
            bucket.window = window;
            let cutoff = now.saturating_sub(window);
            // An actively used kind prunes all of its keys at most once per
            // window, so stale siblings leave without biasing the requests in
            // between (the clamp above keeps that clock monotonic).
            if now.saturating_sub(bucket.pruned_at) >= window {
                bucket.attempts.retain(|_, attempts| {
                    attempts.retain(|at| *at > cutoff);
                    !attempts.is_empty()
                });
                bucket.pruned_at = now;
            }
            // A key is new when it is absent or all of its attempts aged out.
            // Filtering only this key is what the old per-call global retain
            // computed for it, since filtering is idempotent and every caller
            // of a kind passes one window while wall-clock time moves forward.
            let new_key = if let Some(attempts) = bucket.attempts.get_mut(key) {
                attempts.retain(|at| *at > cutoff);
                attempts.is_empty()
            } else {
                true
            };
            if new_key {
                bucket.attempts.remove(key);
            }
            // Only the capacity gate reads other keys, and it runs only for a
            // new key whose bucket already looks full. Because the periodic
            // prune above may lag by up to one window, re-prune here with the
            // exact cutoff before deciding: a key that survives has an attempt
            // newer than `cutoff` and would have survived the old per-call
            // retain too; a key absent here had nothing the old retain could
            // count. Bucket length then equals the old kind-scoped `keys` count
            // at the only decision that consults it.
            if new_key && bucket.attempts.len() >= max_keys {
                bucket.attempts.retain(|_, attempts| {
                    attempts.retain(|at| *at > cutoff);
                    !attempts.is_empty()
                });
                if bucket.attempts.len() >= max_keys {
                    return Ok(RateLimitPermit {
                        allowed: false,
                        window_start: now,
                    });
                }
            }
            // Capacity is checked before the per-key limit, and a denied
            // request records no timestamp.
            let attempts = bucket.attempts.entry(key.to_owned()).or_default();
            if attempts.len() >= limit as usize {
                return Ok(RateLimitPermit {
                    allowed: false,
                    window_start: now,
                });
            }
            attempts.push(now);
            Ok(RateLimitPermit {
                allowed: true,
                window_start: now,
            })
        })
    }

    fn refund_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
        window_start: i64,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let mut rates = self
                .rates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(bucket) = rates.get_mut(kind) else {
                return Ok(());
            };
            if let Some(attempts) = bucket.attempts.get_mut(key) {
                if let Some(position) = attempts
                    .iter()
                    .rposition(|attempt| *attempt == window_start)
                {
                    attempts.remove(position);
                }
                if attempts.is_empty() {
                    bucket.attempts.remove(key);
                }
            }
            if bucket.attempts.is_empty() {
                rates.remove(kind);
            }
            Ok(())
        })
    }

    fn clear_rate<'a>(
        &'a self,
        kind: &'a str,
        key: &'a str,
    ) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let mut rates = self
                .rates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(bucket) = rates.get_mut(kind) {
                bucket.attempts.remove(key);
                if bucket.attempts.is_empty() {
                    rates.remove(kind);
                }
            }
            Ok(())
        })
    }

    fn sweep<'a>(&'a self) -> BoxFuture<'a, Result<(), AuthStateError>> {
        Box::pin(async move {
            let now = self.now();
            self.values
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .retain(|_, stored| stored.expires_at > now);
            let mut rates = self
                .rates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            rates.retain(|_, bucket| {
                // This sweep bounds an *idle* kind whose own reservation path
                // has not run for a while. Each kind is judged by the window it
                // reserved with, so a short window does not keep a key for the
                // values table's daily floor. `pruned_at` is left alone: the
                // next reservation may prune the kind again, which is safe.
                let cutoff = now.saturating_sub(bucket.window.max(1));
                bucket.attempts.retain(|_, attempts| {
                    attempts.retain(|at| *at > cutoff);
                    !attempts.is_empty()
                });
                !bucket.attempts.is_empty()
            });
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::*;

    fn backend_at(now: i64) -> (Arc<AtomicI64>, Arc<dyn AuthStateBackend>) {
        let clock = Arc::new(AtomicI64::new(now));
        let state = local_with_clock(Arc::new({
            let clock = Arc::clone(&clock);
            move || clock.load(Ordering::SeqCst)
        }));
        (clock, state)
    }

    #[tokio::test]
    async fn local_values_expire_on_the_injected_clock_and_consume_once() {
        let (clock, state) = backend_at(1_900_000_000_000_000);
        let now = clock.load(Ordering::SeqCst);
        state
            .put("challenge", "one", b"value".to_vec(), now + 1_000_000)
            .await
            .unwrap();
        assert_eq!(
            state.get("challenge", "one").await.unwrap(),
            Some(b"value".to_vec())
        );
        assert_eq!(
            state.consume("challenge", "one").await.unwrap(),
            Some(b"value".to_vec())
        );
        assert_eq!(state.consume("challenge", "one").await.unwrap(), None);

        // Advancing the injected wall clock past a deadline expires the value
        // without touching the process clock.
        state
            .put("challenge", "two", b"value".to_vec(), now + 1_000_000)
            .await
            .unwrap();
        clock.store(now + 2_000_000, Ordering::SeqCst);
        assert_eq!(state.get("challenge", "two").await.unwrap(), None);

        // `update` compares the expected bytes only while the entry is live.
        let now = clock.load(Ordering::SeqCst);
        state
            .put("challenge", "three", b"value".to_vec(), now + 10)
            .await
            .unwrap();
        assert!(
            state
                .update(
                    "challenge",
                    "three",
                    b"value",
                    b"new".to_vec(),
                    now + 10_000_000
                )
                .await
                .unwrap()
        );
        assert!(
            !state
                .update(
                    "challenge",
                    "three",
                    b"stale",
                    b"x".to_vec(),
                    now + 10_000_000
                )
                .await
                .unwrap()
        );
        clock.store(now + 10_000_000, Ordering::SeqCst);
        assert!(
            !state
                .update(
                    "challenge",
                    "three",
                    b"new",
                    b"x".to_vec(),
                    now + 20_000_000
                )
                .await
                .unwrap(),
            "an expired entry never updates"
        );

        // `entries` drops expired values of its kind and `sweep` clears them.
        let now = clock.load(Ordering::SeqCst);
        state
            .put("challenge", "live", b"v".to_vec(), now + 1_000_000)
            .await
            .unwrap();
        state
            .put("challenge", "dead", b"v".to_vec(), now - 1)
            .await
            .unwrap();
        let keys = state
            .entries("challenge")
            .await
            .unwrap()
            .into_iter()
            .map(|(key, _)| key)
            .collect::<Vec<_>>();
        assert_eq!(keys, vec!["live".to_owned()]);
        clock.store(now + 2_000_000, Ordering::SeqCst);
        state.sweep().await.unwrap();
        assert!(state.entries("challenge").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn local_rate_limits_are_atomic_and_refundable() {
        let (_clock, state) = backend_at(1_900_000_000_000_000);
        let now = 1_900_000_000;
        let first = state
            .reserve_rate("login", "one", 900, 2, 10, now)
            .await
            .unwrap();
        let second = state
            .reserve_rate("login", "one", 900, 2, 10, now + 1)
            .await
            .unwrap();
        assert!(first.allowed && second.allowed);
        assert!(
            !state
                .reserve_rate("login", "one", 900, 2, 10, now + 1)
                .await
                .unwrap()
                .allowed
        );
        state
            .refund_rate("login", "one", first.window_start)
            .await
            .unwrap();
        assert!(
            state
                .reserve_rate("login", "one", 900, 2, 10, now + 2)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            !state
                .reserve_rate("login", "one", 900, 2, 10, now + 3)
                .await
                .unwrap()
                .allowed
        );
        state
            .refund_rate("login", "one", second.window_start)
            .await
            .unwrap();
        assert!(
            state
                .reserve_rate("login", "one", 900, 2, 10, now + 4)
                .await
                .unwrap()
                .allowed,
            "the recorded older reservation, not the newest one, was refunded"
        );
    }

    #[tokio::test]
    async fn local_rate_limit_pruning_is_scoped_to_the_requested_kind() {
        let (_clock, state) = backend_at(1_900_000_000_000_000);
        let now = 1_900_000_000;
        assert!(
            state
                .reserve_rate("hosting-login", "same", 900, 1, 10, now)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            state
                .reserve_rate("hosting-device-poll", "same", 60, 1, 10, now + 61_000_000)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            !state
                .reserve_rate("hosting-login", "same", 900, 1, 10, now + 62_000_000)
                .await
                .unwrap()
                .allowed,
            "a short device window must not erase the password budget"
        );
    }

    #[tokio::test]
    async fn local_rate_limit_capacity_is_scoped_by_kind() {
        let (_clock, state) = backend_at(1_900_000_000_000_000);
        let now = 1_900_000_000;
        const KEYS: usize = 200;
        for index in 0..KEYS {
            assert!(
                state
                    .reserve_rate(
                        "hosting-code",
                        &format!("email:{index}"),
                        900,
                        3,
                        usize::MAX,
                        now
                    )
                    .await
                    .unwrap()
                    .allowed
            );
        }
        assert!(
            !state
                .reserve_rate("hosting-code", "email:new", 900, 3, KEYS, now)
                .await
                .unwrap()
                .allowed,
            "the email-code bucket is full at its capacity"
        );
        assert!(
            state
                .reserve_rate("hosting-login", "owner@example.com", 900, 5, KEYS, now)
                .await
                .unwrap()
                .allowed,
            "email-code keys must not consume the login bucket"
        );
    }

    #[tokio::test]
    async fn local_rate_limit_keeps_the_window_monotonic_when_callers_race() {
        let (_clock, state) = backend_at(1_900_000_000_000_000);
        let now = 1_900_000_000;
        // Callers read the clock before taking the backend lock, so a slower
        // caller can arrive with an earlier timestamp. The first reservation
        // sets the kind's clock.
        let first = state
            .reserve_rate("login", "first", 60, 1, 10, now)
            .await
            .unwrap();
        assert!(first.allowed);
        // The late arrival is clamped to the latest accepted time instead of
        // moving the window backwards and resurrecting an expired attempt.
        let late = state
            .reserve_rate("login", "late", 60, 1, 10, now - 30_000_000)
            .await
            .unwrap();
        assert!(late.allowed);
        assert_eq!(
            late.window_start, now,
            "the sliding window must never move backwards"
        );
        // The earlier reservation is still inside the same window, so the
        // clamped call did not rewind the clock for the whole kind.
        let blocked = state
            .reserve_rate("login", "first", 60, 1, 10, now + 1)
            .await
            .unwrap();
        assert!(
            !blocked.allowed,
            "the first attempt must still occupy the window"
        );
    }

    #[tokio::test]
    async fn local_rate_limit_capacity_denies_new_keys_until_the_window_passes() {
        let (_clock, state) = backend_at(1_900_000_000_000_000);
        let now = 1_900_000_000;
        let window = 10 * 1_000_000;
        // Capacity gates new keys only: a key that already holds a reservation
        // still reserves while the bucket is full.
        assert!(
            state
                .reserve_rate("existing", "only", 10, 3, 1, now)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            !state
                .reserve_rate("existing", "new", 10, 3, 1, now + 1)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            state
                .reserve_rate("existing", "only", 10, 3, 1, now + 2)
                .await
                .unwrap()
                .allowed,
            "a key that already holds a reservation does not consume a new slot"
        );

        // Staggered so the admission below can only come from the capacity
        // gate's own re-prune, not from the once-per-window periodic prune.
        assert!(
            state
                .reserve_rate("hosting-login", "first", 10, 3, 2, now)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            state
                .reserve_rate("hosting-login", "second", 10, 3, 2, now + 1)
                .await
                .unwrap()
                .allowed
        );
        assert!(
            !state
                .reserve_rate("hosting-login", "third", 10, 3, 2, now + 1)
                .await
                .unwrap()
                .allowed,
            "a new key is refused once the kind bucket holds max_keys live keys"
        );
        // One window later the periodic prune drops `first` (reserved at
        // `now`) and keeps `second`; `third` takes the freed slot.
        assert!(
            state
                .reserve_rate("hosting-login", "third", 10, 3, 2, now + window)
                .await
                .unwrap()
                .allowed
        );
        // Two seconds later `second` is stale, but the periodic prune is not
        // due for another eight seconds: only the capacity gate's re-prune with
        // the exact cutoff can admit `fourth`.
        assert!(
            state
                .reserve_rate(
                    "hosting-login",
                    "fourth",
                    10,
                    3,
                    2,
                    now + window + 2_000_000
                )
                .await
                .unwrap()
                .allowed,
            "the capacity gate must re-prune between periodic prunes"
        );
        assert!(
            !state
                .reserve_rate("hosting-login", "fifth", 10, 3, 2, now + window + 3_000_000)
                .await
                .unwrap()
                .allowed,
            "the freed slot was taken by `fourth`"
        );
    }

    #[tokio::test]
    async fn local_rate_limit_prunes_stale_siblings_once_per_window() {
        let state = LocalAuthState::with_clock(Arc::new(|| 1_900_000_000_000_000));
        let now = 1_900_000_000;
        let window = 900 * 1_000_000;
        for index in 0..50 {
            assert!(
                state
                    .reserve_rate("code", &format!("email:{index}"), 900, 3, usize::MAX, now)
                    .await
                    .unwrap()
                    .allowed
            );
        }
        assert!(
            state
                .reserve_rate("code", "email:inside", 900, 3, usize::MAX, now + 1)
                .await
                .unwrap()
                .allowed
        );
        {
            let rates = state
                .rates
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(
                rates["code"].attempts.len(),
                51,
                "an in-window request must not prune live siblings"
            );
        }
        // One window later, an unrelated request prunes every stale sibling;
        // no sweep is involved.
        assert!(
            state
                .reserve_rate("code", "email:fresh", 900, 3, usize::MAX, now + window + 1)
                .await
                .unwrap()
                .allowed
        );
        let rates = state
            .rates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let bucket = &rates["code"];
        assert_eq!(
            bucket.attempts.len(),
            1,
            "stale siblings must leave once per window: {:?}",
            bucket.attempts.keys().collect::<Vec<_>>()
        );
        assert!(bucket.attempts.contains_key("email:fresh"));
    }
}
