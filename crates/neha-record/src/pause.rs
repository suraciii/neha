//! One-shot rendezvous for tests that need to hold a particular operation.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::Notify;

#[derive(Default)]
struct Signals {
    reached: Notify,
    release: Notify,
}

type Pending<K> = Arc<Mutex<HashMap<K, Arc<Signals>>>>;

/// Only the first hit after arming a key waits. Unarmed calls never allocate.
pub struct PauseMap<K>(OnceLock<Pending<K>>);

impl<K> Default for PauseMap<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K> PauseMap<K> {
    /// Creates an empty set of test pauses, including for static test hooks.
    pub const fn new() -> Self {
        Self(OnceLock::new())
    }
}

impl<K: Eq + Hash> PauseMap<K> {
    /// Whether the next operation would still consume a pause for this key.
    pub fn is_armed(&self, key: &K) -> bool {
        self.0.get().is_some_and(|pending| {
            pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .contains_key(key)
        })
    }

    /// Holds the next operation for this key until the test releases the guard.
    pub fn arm(&self, key: K) -> PauseGuard<K>
    where
        K: Clone,
    {
        let pending = self.0.get_or_init(Default::default);
        let signals = Arc::new(Signals::default());
        let mut armed = pending.lock().unwrap_or_else(|error| error.into_inner());
        let previous = armed.get(&key);
        assert!(
            previous.is_none(),
            "a PauseMap key cannot be armed again before its pause is hit"
        );
        armed.insert(key.clone(), Arc::clone(&signals));
        drop(armed);
        PauseGuard {
            pending: pending.clone(),
            key,
            signals,
        }
    }

    /// Signals the test and waits without holding the map lock.
    pub async fn hit<Q: Eq + Hash + ?Sized>(&self, key: &Q)
    where
        K: Borrow<Q>,
    {
        let Some(pending) = self.0.get() else { return };
        let pause = pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(key);
        if let Some(pause) = pause {
            pause.reached.notify_one();
            pause.release.notified().await;
        }
    }
}

/// Dropping the guard disarms a pending pause or resumes an operation already
/// waiting, even if the test unwinds before its explicit release.
#[must_use = "keep the guard alive until the operation reaches the pause"]
pub struct PauseGuard<K: Eq + Hash> {
    pending: Pending<K>,
    key: K,
    signals: Arc<Signals>,
}

impl<K: Eq + Hash> PauseGuard<K> {
    /// Waits for the operation to reach this particular pause.
    pub async fn reached(&self) {
        self.signals.reached.notified().await;
    }

    /// Resumes the operation, or cancels the pause if it has not been hit.
    pub fn release(self) {
        drop(self);
    }
}

impl<K: Eq + Hash> Drop for PauseGuard<K> {
    fn drop(&mut self) {
        {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            // A hit consumes the entry. Another operation may already be armed.
            if pending
                .get(&self.key)
                .is_some_and(|s| Arc::ptr_eq(s, &self.signals))
            {
                pending.remove(&self.key);
            }
        }
        self.signals.release.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    #[tokio::test]
    async fn dropping_a_guard_releases_only_its_own_hit() {
        let map = PauseMap::new();
        let first = map.arm(1);
        let mut hit = Box::pin(map.hit(&1));
        assert!(hit.as_mut().now_or_never().is_none());
        first.reached().await;
        let next = map.arm(1);
        drop(first);
        assert!(map.is_armed(&1));
        assert!(hit.now_or_never().is_some());
        let mut again = Box::pin(map.hit(&1));
        assert!(again.as_mut().now_or_never().is_none());
        next.release();
        assert!(again.now_or_never().is_some());
        drop(map.arm(2));
        assert!(!map.is_armed(&2));
        assert!(map.hit(&2).now_or_never().is_some());
    }

    #[test]
    fn arming_a_key_again_before_a_hit_is_a_test_bug() {
        let map = PauseMap::new();
        let first = map.arm(1);
        let duplicated = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = map.arm(1);
        }));
        assert!(
            duplicated.is_err(),
            "a second arm before the hit must panic"
        );
        assert!(map.is_armed(&1), "the first pause stays armed");
        drop(first);
        assert!(!map.is_armed(&1));
    }

    #[tokio::test]
    async fn a_poisoned_map_stays_usable() {
        let map = PauseMap::new();
        let first = map.arm(1);
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let pending = map.0.get().expect("the first arm initializes the map");
            let _guard = pending.lock().expect("the map lock is clean");
            panic!("poison the pause map");
        }));
        assert!(poisoned.is_err());
        assert!(
            map.is_armed(&1),
            "a poisoned mutex still reports armed keys"
        );

        let mut hit = Box::pin(map.hit(&1));
        assert!(hit.as_mut().now_or_never().is_none());
        first.reached().await;
        first.release();
        assert!(
            hit.now_or_never().is_some(),
            "dropping the guard releases a poisoned hit"
        );

        let next = map.arm(2);
        assert!(map.is_armed(&2));
        next.release();
        assert!(!map.is_armed(&2));
        assert!(map.hit(&2).now_or_never().is_some());
    }
}
