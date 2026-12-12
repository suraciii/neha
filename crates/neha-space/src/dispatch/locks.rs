//! The async locks one cross-aggregate Message transaction holds.
//!
//! A [`LockPlan`] never holds `State`: the caller reads State only in short
//! synchronous blocks while the plan is alive. The acquisition order is the
//! one the Message paths share: the container lock (Groups and Boards),
//! then the admit locks of the Bots the transaction admits, then the gates of
//! every Bot whose events it writes. Each set is taken in ascending Bot
//! order. The User send admits and gates the same addressed Bots; the handoff
//! admits only its target and gates both its source and target.
//!
//! The pump's path is a different conditional order: `admit → Provider
//! commit → revoking → start gate`. It does not use this plan.
//!
//! A duplicate command that reaches a post-lock replay check must call
//! [`LockPlan::release`] before it waits for the recorded outcome; otherwise
//! it would hold the Group and gates while the writer that finishes it runs.

use crate::commands::OwnedLockGuard;
use neha::id::Id;

use crate::bot::run::RunQueue;
use crate::commands::GroupLocks;

/// The async locks a Message transaction holds until it records its events.
#[derive(Default)]
pub(crate) struct LockPlan {
    // Reverse acquisition order, so a plan dropped without `release` wakes in
    // the same order an explicit release does.
    gates: Vec<OwnedLockGuard<()>>,
    admits: Vec<OwnedLockGuard<()>>,
    groups: Vec<OwnedLockGuard<()>>,
}

impl LockPlan {
    /// Builds an empty plan.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Board and Group Threads serialize on their own container ID before Bot admission.
    pub(crate) async fn lock_group(&mut self, groups: &GroupLocks, chat: Id) {
        self.groups.extend(groups.lock_many(&[chat]).await);
    }

    /// Takes a Bot's admit lock. Callers pass Bots in ascending order.
    pub(crate) async fn admit(&mut self, runs: &RunQueue, bot: Id) {
        self.admits.push(runs.admit(bot).await);
    }

    /// Takes a Bot's gate. Callers pass Bots in ascending order and only
    /// after their admit locks. The gated set may include a handoff source
    /// that is not admitted.
    pub(crate) async fn gate(&mut self, runs: &RunQueue, bot: Id) {
        self.gates.push(runs.gate(bot).await);
    }

    /// Releases every lock so the caller can wait for a command that already
    /// committed without blocking the writer that finishes it.
    pub(crate) fn release(&mut self) {
        self.gates.clear();
        self.admits.clear();
        self.groups.clear();
    }

    /// Whether the plan holds no lock.
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.groups.is_empty() && self.admits.is_empty() && self.gates.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::sync::Notify;

    use super::*;

    #[tokio::test]
    async fn release_unblocks_the_next_plan() {
        let (groups, runs, chat, bot) = (
            Arc::new(GroupLocks::default()),
            Arc::new(RunQueue::new()),
            Id::new(),
            Id::new(),
        );
        let mut held = LockPlan::new();
        held.lock_group(&groups, chat).await;
        held.admit(&runs, bot).await;
        held.gate(&runs, bot).await;

        let acquired = Arc::new(Notify::new());
        let waiter = {
            let (groups, runs, acquired) = (
                Arc::clone(&groups),
                Arc::clone(&runs),
                Arc::clone(&acquired),
            );
            tokio::spawn(async move {
                let mut plan = LockPlan::new();
                plan.lock_group(&groups, chat).await;
                plan.admit(&runs, bot).await;
                plan.gate(&runs, bot).await;
                acquired.notify_one();
            })
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(50), acquired.notified())
                .await
                .is_err(),
            "the next plan cannot take a held Group lock"
        );

        held.release();
        assert!(held.is_empty());
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("the next plan takes every released lock")
            .unwrap();
    }
}
