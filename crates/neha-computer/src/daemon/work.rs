//! In-flight work accounting for executable replacement.
//!
//! An update replaces the whole process, not only the channel that requested
//! it. Every action, file transfer, screen session, managed process request, and
//! Computer MCP request therefore holds a `WorkGuard` for its full lifetime.
//! An update closes the gate before waiting for the count to reach zero and
//! holds it closed through `exec`, so no new work can start in the gap between
//! the final idle check and replacement.

use std::sync::{Arc, Mutex};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

type BusyProbe = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Default)]
struct State {
    active: usize,
    updates: usize,
    next_probe_id: u64,
    busy_probes: Vec<(u64, BusyProbe)>,
}

/// The work shared by every Space channel in one daemon process.
#[derive(Default)]
pub struct WorkTracker {
    state: Mutex<State>,
    update: Arc<AsyncMutex<()>>,
}

/// Registration of one Space channel's live busy probe in [`WorkTracker`].
///
/// Dropping the registration removes the probe when the channel ends.
pub(crate) struct BusyProbeRegistration {
    id: u64,
    tracker: Arc<WorkTracker>,
}

impl Drop for BusyProbeRegistration {
    fn drop(&mut self) {
        let mut state = self
            .tracker
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.busy_probes.retain(|(id, _)| *id != self.id);
    }
}

/// One executing request. Dropping the guard releases its count, including on
/// cancellation or panic.
pub(crate) struct WorkGuard {
    tracker: Arc<WorkTracker>,
}

impl Drop for WorkGuard {
    fn drop(&mut self) {
        let mut state = self
            .tracker
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active = state.active.saturating_sub(1);
    }
}

/// A closed work gate. New work is refused until every update guard is gone.
pub(crate) struct UpdateGate {
    _permit: OwnedMutexGuard<()>,
    tracker: Arc<WorkTracker>,
}

impl Drop for UpdateGate {
    fn drop(&mut self) {
        let mut state = self
            .tracker
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.updates = state.updates.saturating_sub(1);
    }
}

impl WorkTracker {
    /// Registers one Space's live busy probe (queued actions, running action,
    /// or active Run-bound processes) so any Space updating this process sees
    /// active work across every Space.
    pub(crate) fn register_busy_probe(self: &Arc<Self>, probe: BusyProbe) -> BusyProbeRegistration {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.next_probe_id = state.next_probe_id.wrapping_add(1);
        let id = state.next_probe_id;
        state.busy_probes.push((id, probe));
        BusyProbeRegistration {
            id,
            tracker: Arc::clone(self),
        }
    }

    /// Starts one request, or returns `None` while an update owns the gate.
    pub(crate) fn try_start(self: &Arc<Self>) -> Option<WorkGuard> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.updates != 0 {
            return None;
        }
        state.active += 1;
        Some(WorkGuard {
            tracker: Arc::clone(self),
        })
    }

    /// Whether no request is executing and no registered Space reports busy
    /// work. The update gate must already be closed by the caller when
    /// committing to installation so the answer cannot change before `exec`.
    pub(crate) fn is_idle(&self) -> bool {
        let probes: Vec<BusyProbe> = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.active != 0 {
                return false;
            }
            state
                .busy_probes
                .iter()
                .map(|(_, probe)| Arc::clone(probe))
                .collect()
        };
        !probes.iter().any(|probe| probe())
    }

    /// Serializes updates and refuses new work until this guard is dropped.
    pub(crate) async fn update(self: &Arc<Self>) -> UpdateGate {
        let permit = Arc::clone(&self.update).lock_owned().await;
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.updates += 1;
        }
        UpdateGate {
            _permit: permit,
            tracker: Arc::clone(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::WorkTracker;

    #[tokio::test]
    async fn an_update_waits_for_work_and_refuses_new_work_until_it_finishes() {
        let tracker = Arc::new(WorkTracker::default());
        let work = tracker.try_start().expect("work starts before an update");
        assert!(!tracker.is_idle());
        let update = tracker.update().await;
        assert!(tracker.try_start().is_none());
        drop(work);
        assert!(tracker.is_idle());
        drop(update);
        assert!(tracker.try_start().is_some());
    }

    #[test]
    fn registered_space_busy_probes_block_idle_across_spaces_until_cleared_or_dropped() {
        let tracker = Arc::new(WorkTracker::default());
        assert!(tracker.is_idle());
        let busy = Arc::new(AtomicBool::new(true));
        let registration = tracker.register_busy_probe({
            let busy = Arc::clone(&busy);
            Arc::new(move || busy.load(Ordering::SeqCst))
        });
        assert!(!tracker.is_idle());
        busy.store(false, Ordering::SeqCst);
        assert!(tracker.is_idle());
        busy.store(true, Ordering::SeqCst);
        assert!(!tracker.is_idle());
        drop(registration);
        assert!(tracker.is_idle());
    }
}
