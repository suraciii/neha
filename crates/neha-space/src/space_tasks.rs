//! The background tasks one running Space owns.
//!
//! Both the single-Space [`Running`](crate::Running) path and the Hosted
//! `SpaceRuntime` path keep their tasks in one set, so a
//! fatal projection fault cancels them immediately and a normal stop cancels
//! and joins them before the home is released. The set is shared by clone; the
//! fatal handler only has to call [`SpaceTasks::abort_all`].

use std::future::Future;
use std::sync::{Arc, Mutex};

use tokio::task::{JoinHandle, JoinSet};

/// The background tasks one running Space owns.
#[derive(Clone, Default)]
#[doc(hidden)]
pub struct SpaceTasks(Arc<Mutex<Inner>>);

#[derive(Default)]
struct Inner {
    /// Futures this set spawned.
    spawned: JoinSet<()>,
    /// Handles another module already spawned.
    tracked: Vec<JoinHandle<()>>,
}

impl SpaceTasks {
    /// Builds an empty set.
    #[doc(hidden)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Spawns one task into the set.
    #[doc(hidden)]
    pub fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        self.0.lock().expect("space tasks").spawned.spawn(future);
    }

    /// Adopts an already spawned task, so this set can abort and join it too.
    #[doc(hidden)]
    pub fn track(&self, task: JoinHandle<()>) {
        self.0.lock().expect("space tasks").tracked.push(task);
    }

    /// Cancels every task without waiting.
    #[doc(hidden)]
    pub fn abort_all(&self) {
        let mut inner = self.0.lock().expect("space tasks");
        inner.spawned.abort_all();
        for task in &inner.tracked {
            task.abort();
        }
    }

    /// Cancels every task and waits until each one ends.
    #[doc(hidden)]
    pub async fn shutdown(&self) {
        let (mut spawned, tracked) = {
            let mut inner = self.0.lock().expect("space tasks");
            (
                std::mem::take(&mut inner.spawned),
                std::mem::take(&mut inner.tracked),
            )
        };
        spawned.abort_all();
        while spawned.join_next().await.is_some() {}
        for task in tracked {
            task.abort();
            let _ = task.await;
        }
    }

    /// Returns how many tasks are still running.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn running_for_test(&self) -> usize {
        let mut inner = self.0.lock().expect("space tasks");
        while inner.spawned.try_join_next().is_some() {}
        inner.spawned.len()
            + inner
                .tracked
                .iter()
                .filter(|task| !task.is_finished())
                .count()
    }

    /// Waits for every task without aborting them.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub async fn join_for_test(&self) {
        let (mut spawned, tracked) = {
            let mut inner = self.0.lock().expect("space tasks");
            (
                std::mem::take(&mut inner.spawned),
                std::mem::take(&mut inner.tracked),
            )
        };
        while spawned.join_next().await.is_some() {}
        for task in tracked {
            let _ = task.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::SpaceTasks;

    /// A fatal projection fault aborts the set; the tracked task really exits
    /// (its guard runs) instead of merely detaching.
    #[tokio::test]
    async fn abort_all_cancels_spawned_and_tracked_tasks() {
        let tasks = SpaceTasks::new();
        tasks.spawn(std::future::pending());
        let exited = Arc::new(AtomicBool::new(false));
        let started = Arc::new(tokio::sync::Notify::new());
        let task = tokio::spawn({
            let exited = Arc::clone(&exited);
            let started = Arc::clone(&started);
            async move {
                let _exit = ExitOnDrop(exited);
                started.notify_one();
                std::future::pending::<()>().await;
            }
        });
        tasks.track(task);
        started.notified().await;
        tasks.abort_all();
        tokio::time::timeout(Duration::from_secs(1), tasks.shutdown())
            .await
            .expect("every task is cancelled");
        assert!(
            exited.load(Ordering::SeqCst),
            "the tracked task really exited"
        );
        assert_eq!(tasks.running_for_test(), 0);
    }

    /// A normal stop joins the tasks it cancels before returning.
    #[tokio::test]
    async fn shutdown_waits_for_every_task() {
        let tasks = SpaceTasks::new();
        tasks.spawn(std::future::pending());
        tokio::time::timeout(Duration::from_secs(1), tasks.shutdown())
            .await
            .expect("shutdown joins the aborted task");
        assert_eq!(tasks.running_for_test(), 0);
    }

    /// Sets a flag when the task body is dropped, including on abort.
    struct ExitOnDrop(Arc<AtomicBool>);

    impl Drop for ExitOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}
