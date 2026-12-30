use std::sync::atomic::Ordering;
use std::time::Duration;

use neha::id::Id;
use tokio::sync::watch;

use neha_record::state::RunStatus;

use super::*;

/// One held Local first-use claim. Dropping it releases the claim, so every
/// error return between the claim and the card append wakes the next Lane.
pub struct FirstUseClaim<'a> {
    runs: &'a RunQueue,
    key: FirstUseKey,
    token: u64,
    held: bool,
}

impl FirstUseClaim<'_> {
    /// Keeps the claim after the card was recorded; its decision releases it.
    pub fn keep(mut self) {
        self.held = false;
    }
}

impl Drop for FirstUseClaim<'_> {
    fn drop(&mut self) {
        if self.held {
            self.runs.release_first_use_if_owned(self.key, self.token);
        }
    }
}

/// Works the runs of one Bot, one at a time.
/// Releases first-use claims once a Run has a recorded terminal state.
///
/// A Waiting Run keeps its claim: its first-use card is still unanswered.
pub(super) fn release_first_use_if_terminal(deps: &RunDeps, run: Id) {
    let terminal = deps.plane.state.read().is_ok_and(|state| {
        state
            .runs
            .get(&run)
            .is_some_and(|view| view.status.is_terminal())
    });
    if terminal {
        deps.plane.runs.release_first_use_for_run(run);
    }
}

impl RunQueue {
    /// Reseeds in-flight `FirstUseLocal` claims from SQL-loaded pending Approval
    /// rows when a Space wakes from passivation or restarts, preventing a
    /// concurrent lane from raising a duplicate first-use card.
    pub fn reseed_first_use_with(
        &self,
        state: &neha_record::state::State,
        pending_approvals: &[neha_record::state::ApprovalView],
    ) {
        let mut claims = self.first_use.lock().expect("first-use lock");
        for approval in pending_approvals {
            if approval.reason != neha::record::ApprovalReason::FirstUseLocal
                || approval.decided.is_some()
                || approval.expired
            {
                continue;
            }
            let still_waiting = state.runs.get(&approval.run).is_some_and(|run| {
                run.status == RunStatus::Waiting && run.approval == Some(approval.approval)
            });
            if !still_waiting {
                continue;
            }
            claims
                .entry((approval.bot, approval.acting, approval.computer))
                .or_insert_with(|| {
                    let (sender, _) = watch::channel(0_u64);
                    let token = self.first_use_token.fetch_add(1, Ordering::SeqCst) + 1;
                    (approval.run, token, sender)
                });
        }
    }

    /// Reseeds in-flight `FirstUseLocal` claims from pending Approval cards a
    /// caller loaded for `state` when a Space wakes from passivation or
    /// restarts, preventing a concurrent lane from raising a duplicate
    /// first-use card.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reseed_first_use(
        &self,
        state: &neha_record::state::State,
        pending_approvals: &[neha_record::state::ApprovalView],
    ) {
        self.reseed_first_use_with(state, pending_approvals);
    }

    /// Claims the first-use approval for one Local Computer.
    ///
    /// The first caller inserts a claim and returns; a later caller subscribes
    /// to the claim's watch before releasing the lock, so a release that lands
    /// between the check and the wait still wakes it.
    #[cfg(test)]
    pub async fn claim_first_use(&self, key: FirstUseKey, owner: Id) -> FirstUseClaim<'_> {
        self.claim_first_use_inner(key, owner, None).await
    }

    /// Claims the first-use approval, clearing a claim whose owner is gone or
    /// already terminal. A Group deletion or member removal can end the owner
    /// without running its recorder cleanup.
    pub async fn claim_first_use_with_state(
        &self,
        key: FirstUseKey,
        owner: Id,
        state: neha_record::state::StateRef<'_>,
    ) -> FirstUseClaim<'_> {
        self.claim_first_use_inner(key, owner, Some(state)).await
    }

    async fn claim_first_use_inner(
        &self,
        key: FirstUseKey,
        owner: Id,
        state: Option<neha_record::state::StateRef<'_>>,
    ) -> FirstUseClaim<'_> {
        loop {
            // A draining Pod hands the Space to a new owner: a Lane waiting
            // behind another Lane's first-use card stops waiting here instead
            // of holding the drain open. The unowned claim releases nothing.
            if self.draining() {
                return FirstUseClaim {
                    runs: self,
                    key,
                    token: 0,
                    held: false,
                };
            }
            let (token, wait) = {
                let mut claims = self.first_use.lock().expect("first use lock");
                let existing = claims.get(&key).map(|(existing_owner, token, sender)| {
                    (*existing_owner, *token, sender.subscribe())
                });
                match existing {
                    Some((existing_owner, existing_token, receiver)) => {
                        let stale = state.is_some_and(|state| {
                            state.read().is_ok_and(|state| {
                                state
                                    .runs
                                    .get(&existing_owner)
                                    .is_none_or(|run| !run.status.is_active())
                            })
                        });
                        if stale {
                            let notify = claims.remove(&key).map(|(_, _, notify)| notify);
                            drop(claims);
                            if let Some(notify) = notify {
                                notify.send_replace(0);
                            }
                            continue;
                        }
                        (existing_token, Some(receiver))
                    }
                    None => {
                        let (sender, _) = tokio::sync::watch::channel(0_u64);
                        let token = self.first_use_token.fetch_add(1, Ordering::SeqCst) + 1;
                        claims.insert(key, (owner, token, sender));
                        (token, None)
                    }
                }
            };
            let Some(mut receiver) = wait else {
                return FirstUseClaim {
                    runs: self,
                    key,
                    token,
                    held: true,
                };
            };
            let mut drain = self.drain.subscribe();
            if *drain.borrow_and_update() {
                continue;
            }
            if state.is_some() {
                // A cancellation can end the owner without running the
                // recorder's cleanup (a Group member removal cancels the Run).
                // Recheck the owner periodically instead of sleeping forever.
                tokio::select! {
                    _ = receiver.changed() => {}
                    _ = drain.changed() => {}
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
            } else {
                tokio::select! {
                    _ = receiver.changed() => {}
                    _ = drain.changed() => {}
                }
            }
        }
    }

    /// Releases the claim only when the guard's token still owns the key.
    fn release_first_use_if_owned(&self, key: FirstUseKey, token: u64) {
        let notify = {
            let mut claims = self.first_use.lock().expect("first use lock");
            if claims.get(&key).is_some_and(|(_, held, _)| *held == token) {
                claims.remove(&key).map(|(_, _, notify)| notify)
            } else {
                None
            }
        };
        if let Some(notify) = notify {
            notify.send_replace(0);
        }
    }

    /// Releases the first-use claim after its decision or expiry.
    pub fn release_first_use(&self, key: (Id, Id, Id)) {
        let sender = self
            .first_use
            .lock()
            .expect("first use lock")
            .remove(&key)
            .map(|(_, _, sender)| sender);
        if let Some(sender) = sender {
            sender.send_replace(0);
        }
    }

    /// Releases every claim a terminal Run owned.
    pub fn release_first_use_for_run(&self, run: Id) {
        let mut senders = Vec::new();
        {
            let mut claims = self.first_use.lock().expect("first use lock");
            let keys: Vec<_> = claims
                .iter()
                .filter(|(_, (owner, _, _))| *owner == run)
                .map(|(key, _)| *key)
                .collect();
            for key in keys {
                if let Some((_, _, sender)) = claims.remove(&key) {
                    senders.push(sender);
                }
            }
        }
        for sender in senders {
            sender.send_replace(0);
        }
    }
}
