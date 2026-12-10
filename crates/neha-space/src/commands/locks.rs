//! The command plane's logical locks and the order every writer takes them in.
//!
//! One command, Run pump, or HTTP request may hold several of these locks at
//! once. Each logical lock has a fixed rank in one global order, and a writer
//! must take a lock whose rank is strictly above every lock it already holds.
//! A lock that exists once per Bot, Group, or other entity also carries that
//! entity's id, so a writer takes those entities in ascending id order and
//! never takes the same entity twice. The legitimate nestings are all
//! linearizations of that order:
//!
//! - `roles -> management -> library -> provider_writes -> approvals`
//! - `approvals -> board_attachments -> groups -> signin_start`
//! - `groups -> admit -> provider_commit -> revocations -> gate ->
//!   computer_assignments`
//!
//! so the deep command chains (`approvals -> groups -> admit -> gate ->
//! computer_assignments`, `provider_writes -> approvals -> provider_commit`,
//! `management -> library -> approvals`) and the pump chain (`admit -> provider
//! commit -> revoking -> start gate`) share one table. A departure holds `roles`
//! across its whole disposal, which is why `roles` is first; a Bot's own data
//! locks (`pairings`, `signins`) and locks outside the command plane (`screens`,
//! uploads, standing decisions) keep their own order and are not ranked here.
//!
//! Under `debug_assertions` every acquisition records its key in a task-local
//! stack and panics when the key is not strictly above the highest held key:
//! an inversion, a descending id, or a second take of a held lock that would
//! otherwise deadlock. The check runs before the lock is awaited, so a
//! contended inversion panics instead of blocking. Release builds compile the
//! stack and the check out.
//!
//! `tokio::spawn` does not inherit task-locals, so a task that may take one of
//! these locks must enter a root with [`command_root`] or [`pump_root`] itself:
//! the command entry, each Run pump, the HTTP request tasks (middleware seeds
//! them), the WebSocket upgrade tasks, the expiry and standing loops, and a
//! departure cleanup do. A task that enters no root is unchecked, never
//! refused; tests that drive handlers directly can wrap them in
//! [`command_root`] when they want the check.

use std::collections::HashMap;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex};

use neha::id::Id;

use order::RankGuard;

/// The fixed rank of each logical lock in the global order.
///
/// The declaration order is the rank order. The two documented paths are both
/// increasing in it, so a single table covers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Rank {
    /// Role changes and the ownership transfer.
    Roles,
    /// Space management writes.
    Management,
    /// Skills, MCP servers, packages, and Pages.
    Library,
    /// Provider writes, including their slow HTTP step.
    ProviderWrites,
    /// Approval answers, rules, questions, and Vault writes.
    Approvals,
    /// Board attachments and Board deletion.
    BoardAttachments,
    /// Group membership, sends, and Canvas saves, in Group-id order.
    Groups,
    /// The planning of a browser sign-in start (never covers the library).
    SigninStart,
    /// A Bot's place in its Run queue.
    Admit,
    /// A Provider write's append with a queued Run's snapshot.
    ProviderCommit,
    /// Computer channel registration against a revocation.
    Revocations,
    /// A change to a Run's life and the events that record it.
    Gate,
    /// Computer creation and Bot assignment.
    ComputerAssignments,
}

/// One acquisition's place in the global order.
///
/// The rank orders different logical locks; the id orders the same rank when a
/// lock exists per entity (Group, Bot admit, Bot gate). Other locks carry no
/// id, so a key is unique and an acquisition of the same key again is a
/// re-entry that would deadlock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LockKey {
    rank: Rank,
    id: Option<Id>,
}

impl LockKey {
    /// The key of a lock that exists once in the Space.
    pub(crate) fn single(rank: Rank) -> Self {
        Self { rank, id: None }
    }

    /// The key of one entity's lock, ordered by its id.
    pub(crate) fn keyed(rank: Rank, id: Id) -> Self {
        Self { rank, id: Some(id) }
    }
}

/// One root a task can enter; the domain only labels a diagnosis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Domain {
    /// A command handler, an HTTP write, or an in-loop tool.
    Command,
    /// A Run pump.
    Pump,
}

/// Every logical lock the command plane serializes with, in one owner.
///
/// Keeping them together defines the one lock order (see [`Rank`]); the access
/// methods are the only acquisition surface, so the rank check cannot be
/// skipped by taking an inner mutex directly.
#[derive(Debug, Default)]
pub(crate) struct Locks {
    roles: tokio::sync::Mutex<()>,
    management: tokio::sync::Mutex<()>,
    library: tokio::sync::Mutex<()>,
    provider_writes: tokio::sync::Mutex<()>,
    approvals: tokio::sync::Mutex<()>,
    board_attachments: tokio::sync::Mutex<()>,
    groups: GroupLocks,
    signin_start: tokio::sync::Mutex<()>,
    provider_commit: tokio::sync::Mutex<()>,
    computer_assignments: tokio::sync::Mutex<()>,
}

impl Locks {
    /// Serializes role changes and the transfer.
    pub(crate) async fn roles(&self) -> LockGuard<'_> {
        LockGuard::single(&self.roles, Rank::Roles).await
    }

    /// Serializes management writes with the loss of their authority.
    pub(crate) async fn management(&self) -> LockGuard<'_> {
        LockGuard::single(&self.management, Rank::Management).await
    }

    /// Serializes library changes: skills, MCP servers, packages, and Pages.
    pub(crate) async fn library(&self) -> LockGuard<'_> {
        LockGuard::single(&self.library, Rank::Library).await
    }

    /// Serializes Provider writes.
    pub(crate) async fn provider_writes(&self) -> LockGuard<'_> {
        LockGuard::single(&self.provider_writes, Rank::ProviderWrites).await
    }

    /// Serializes approval answers, rules, questions, and Vault writes.
    pub(crate) async fn approvals(&self) -> LockGuard<'_> {
        LockGuard::single(&self.approvals, Rank::Approvals).await
    }

    /// Serializes Board attachments and deletion.
    pub(crate) async fn board_attachments(&self) -> LockGuard<'_> {
        LockGuard::single(&self.board_attachments, Rank::BoardAttachments).await
    }

    /// Returns the per-Group locks.
    pub(crate) fn groups(&self) -> &GroupLocks {
        &self.groups
    }

    /// Serializes the planning of a browser sign-in start.
    pub(crate) async fn signin_start(&self) -> LockGuard<'_> {
        LockGuard::single(&self.signin_start, Rank::SigninStart).await
    }

    /// Serializes a Provider commit with a queued Run's snapshot.
    pub(crate) async fn provider_commit(&self) -> LockGuard<'_> {
        LockGuard::single(&self.provider_commit, Rank::ProviderCommit).await
    }

    /// Serializes Computer creation and Bot assignment.
    pub(crate) async fn computer_assignments(&self) -> LockGuard<'_> {
        LockGuard::single(&self.computer_assignments, Rank::ComputerAssignments).await
    }

    /// Returns whether the approvals lock is currently held, for a test.
    #[cfg(test)]
    pub(crate) fn approvals_held_for_test(&self) -> bool {
        self.approvals.try_lock().is_err()
    }

    /// Returns whether the Computer-assignment lock is held, for a test.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn computer_assignments_held_for_test(&self) -> bool {
        self.computer_assignments.try_lock().is_err()
    }

    /// Holds the approvals lock for a test that controls a writer's pace.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn hold_approvals_for_test<'a>(&'a self) -> tokio::sync::MutexGuard<'a, ()> {
        self.approvals.lock().await
    }
}

/// A held command-plane lock with its place in the global order.
pub(crate) struct LockGuard<'a> {
    // Declared first so the lock is released before its rank leaves the stack.
    guard: tokio::sync::MutexGuard<'a, ()>,
    _order: RankGuard,
}

impl<'a> LockGuard<'a> {
    /// Takes a lock that exists once in the Space.
    pub(crate) async fn single(lock: &'a tokio::sync::Mutex<()>, rank: Rank) -> Self {
        Self::acquire(lock, LockKey::single(rank)).await
    }

    async fn acquire(lock: &'a tokio::sync::Mutex<()>, key: LockKey) -> Self {
        // The rank is recorded before waiting: a task that would invert the
        // order must panic even when the lock it wants is contended (or is
        // already held by itself), not deadlock first.
        let order = RankGuard::enter(key);
        let guard = lock.lock().await;
        Self {
            guard,
            _order: order,
        }
    }
}

impl Deref for LockGuard<'_> {
    type Target = ();

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl DerefMut for LockGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

/// A held owned lock with its place in the global order.
///
/// Public because the Run queue hands one to integration tests through
/// `admit` and `gate`; its fields and acquisition stay inside the crate.
pub struct OwnedLockGuard<T> {
    guard: tokio::sync::OwnedMutexGuard<T>,
    _order: RankGuard,
}

impl<T> OwnedLockGuard<T> {
    pub(crate) async fn acquire(key: LockKey, lock: Arc<tokio::sync::Mutex<T>>) -> Self {
        // Recorded before waiting, so a contended inversion panics instead of
        // blocking and a self re-entry does not deadlock.
        let order = RankGuard::enter(key);
        let guard = lock.lock_owned().await;
        Self {
            guard,
            _order: order,
        }
    }
}

impl<T> Deref for OwnedLockGuard<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl<T> DerefMut for OwnedLockGuard<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

/// Per-Group locks held across a membership decision and its record append.
#[derive(Debug, Default)]
pub(crate) struct GroupLocks {
    locks: Mutex<HashMap<Id, Arc<tokio::sync::Mutex<()>>>>,
}

impl GroupLocks {
    /// Locks Groups in a stable, ascending id order.
    pub(crate) async fn lock_many(&self, groups: &[Id]) -> Vec<OwnedLockGuard<()>> {
        let mut ids = groups.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut guards = Vec::with_capacity(ids.len());
        for id in ids {
            let lock = {
                let mut locks = self.locks.lock().expect("Group locks");
                Arc::clone(
                    locks
                        .entry(id)
                        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
                )
            };
            guards.push(OwnedLockGuard::acquire(LockKey::keyed(Rank::Groups, id), lock).await);
        }
        guards
    }
}

/// Runs `future` as a command root: a task that may take command-plane locks.
///
/// A task already inside a root keeps its stack, so a handler calling another
/// handler does not reset the order. `tokio::spawn` does not inherit
/// task-locals: every spawned task that may reach a lock calls this (or
/// [`pump_root`]) itself, or is left unchecked.
pub(crate) async fn command_root<F: Future>(future: F) -> F::Output {
    order::root(Domain::Command, future).await
}

/// Runs `future` as a Run-pump root.
///
/// The same global order applies; entering a pump root only labels diagnostics
/// so a pump inversion names the pump that took it.
pub(crate) async fn pump_root<F: Future>(future: F) -> F::Output {
    order::root(Domain::Pump, future).await
}

#[cfg(debug_assertions)]
mod order {
    use std::cell::RefCell;

    use tokio::task_local;

    use super::{Domain, Future, LockKey};

    /// The locks one task holds, with a token per acquisition so a guard can
    /// release its own entry even when guards drop out of order.
    #[derive(Default)]
    struct Held {
        entries: Vec<(u64, LockKey)>,
        next_token: u64,
    }

    impl Held {
        fn acquire(&mut self, domain: Domain, key: LockKey) -> u64 {
            if let Some(held) = self.entries.iter().map(|(_, key)| *key).max() {
                // The key must be strictly greater. Equal is a second take of
                // a held lock (or an entity lock taken twice): a deadlock the
                // check turns into a panic. Lower is an inversion.
                assert!(
                    key > held,
                    "lock order violation in a {domain:?} task: taking {key:?} while holding \
                     {held:?}; held keys: {:?}",
                    self.entries.iter().map(|(_, key)| *key).collect::<Vec<_>>(),
                );
            }
            let token = self.next_token;
            self.next_token = self.next_token.wrapping_add(1);
            self.entries.push((token, key));
            token
        }

        fn release(&mut self, token: u64) {
            if let Some(position) = self.entries.iter().position(|(held, _)| *held == token) {
                self.entries.remove(position);
            }
        }
    }

    /// A task root: the domain that labels diagnoses and the held locks.
    struct Stack {
        domain: Domain,
        held: Held,
    }

    task_local! {
        static STACK: RefCell<Stack>;
    }

    /// A rank recorded in the task-local stack, released on drop.
    pub(super) struct RankGuard {
        token: Option<u64>,
    }

    impl RankGuard {
        pub(super) fn enter(key: LockKey) -> Self {
            STACK
                .try_with(|stack| {
                    let mut stack = stack.borrow_mut();
                    let domain = stack.domain;
                    let token = stack.held.acquire(domain, key);
                    RankGuard { token: Some(token) }
                })
                .unwrap_or(RankGuard { token: None })
        }
    }

    impl Drop for RankGuard {
        fn drop(&mut self) {
            if let Some(token) = self.token {
                let _ = STACK.try_with(|stack| stack.borrow_mut().held.release(token));
            }
        }
    }

    pub(super) async fn root<F: Future>(domain: Domain, future: F) -> F::Output {
        if STACK.try_with(|_| ()).is_ok() {
            return future.await;
        }
        STACK
            .scope(
                RefCell::new(Stack {
                    domain,
                    held: Held::default(),
                }),
                future,
            )
            .await
    }
}

#[cfg(not(debug_assertions))]
mod order {
    use super::{Domain, Future, LockKey};

    /// Nothing is recorded outside debug builds.
    pub(super) struct RankGuard;

    impl RankGuard {
        pub(super) fn enter(_key: LockKey) -> Self {
            Self
        }
    }

    pub(super) async fn root<F: Future>(_domain: Domain, future: F) -> F::Output {
        future.await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn the_documented_nestings_pass() {
        let locks = Locks::default();
        let runs = crate::runs::RunQueue::new();
        let bot = Id::new();
        command_root(async {
            // approval_decide: approvals -> groups -> admit -> gate -> assignments.
            let _approvals = locks.approvals().await;
            let _groups = locks.groups().lock_many(&[Id::new(), Id::new()]).await;
            let _admit = runs.admit(bot).await;
            let _gate = runs.gate(bot).await;
            let _assignment = locks.computer_assignments().await;
        })
        .await;
        command_root(async {
            // provider_writes -> approvals -> provider_commit.
            let _provider_writes = locks.provider_writes().await;
            let _approvals = locks.approvals().await;
            let _commit = locks.provider_commit().await;
        })
        .await;
        command_root(async {
            // The pump chain: admit -> provider commit -> revoking -> gate.
            let revocations = tokio::sync::Mutex::new(());
            let _admit = runs.admit(bot).await;
            let _commit = locks.provider_commit().await;
            let _revoking = LockGuard::single(&revocations, Rank::Revocations).await;
            let _gate = runs.gate(bot).await;
        })
        .await;
        command_root(async {
            // A departure holds roles across management, library, and the
            // Group locks of its disposal.
            let _roles = locks.roles().await;
            let _management = locks.management().await;
            let _library = locks.library().await;
            let _approvals = locks.approvals().await;
            let _groups = locks.groups().lock_many(&[Id::new()]).await;
        })
        .await;
        command_root(async {
            // A Board deletion holds the attachment lock before every Group.
            let _attachments = locks.board_attachments().await;
            let _groups = locks.groups().lock_many(&[Id::new()]).await;
        })
        .await;
        command_root(async {
            // A Page save holds the library lock before the Bot's admit lock.
            let _library = locks.library().await;
            let _admit = runs.admit(bot).await;
        })
        .await;
        command_root(async {
            // A Board cancellation takes a Group, then its gate, with no admit.
            let _groups = locks.groups().lock_many(&[Id::new()]).await;
            let _gate = runs.gate(bot).await;
        })
        .await;
        command_root(async {
            // Sign-in planning is isolated: it never covers the library lock.
            let _start = locks.signin_start().await;
        })
        .await;
    }

    /// Sorts two distinct ids and returns them low, high.
    fn ordered_ids() -> (Id, Id) {
        let (a, b) = (Id::new(), Id::new());
        if a < b { (a, b) } else { (b, a) }
    }

    #[tokio::test]
    async fn entity_locks_taken_in_id_order_pass() {
        let runs = crate::runs::RunQueue::new();
        let (low, high) = ordered_ids();
        command_root(async {
            let _first = runs.admit(low).await;
            let _second = runs.admit(high).await;
            let _first_gate = runs.gate(low).await;
            let _second_gate = runs.gate(high).await;
        })
        .await;
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    #[should_panic(expected = "lock order violation in a Command task")]
    async fn entity_locks_taken_out_of_id_order_panic() {
        let runs = crate::runs::RunQueue::new();
        let (low, high) = ordered_ids();
        command_root(async {
            let _first = runs.admit(high).await;
            let _second = runs.admit(low).await;
        })
        .await;
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    #[should_panic(expected = "lock order violation in a Command task")]
    async fn taking_a_held_singleton_again_panics() {
        let locks = Locks::default();
        command_root(async {
            let _first = locks.approvals().await;
            let _second = locks.approvals().await;
        })
        .await;
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    #[should_panic(expected = "lock order violation in a Command task")]
    async fn taking_one_entity_twice_panics() {
        let runs = crate::runs::RunQueue::new();
        let bot = Id::new();
        command_root(async {
            let _first = runs.admit(bot).await;
            let _second = runs.admit(bot).await;
        })
        .await;
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    #[should_panic(expected = "lock order violation in a Command task")]
    async fn an_inversion_panics() {
        let locks = Locks::default();
        command_root(async {
            let _assignment = locks.computer_assignments().await;
            let _approvals = locks.approvals().await;
        })
        .await;
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    #[should_panic(expected = "lock order violation in a Pump task")]
    async fn a_pump_inversion_names_the_pump() {
        let runs = crate::runs::RunQueue::new();
        let bot = Id::new();
        pump_root(async {
            let _gate = runs.gate(bot).await;
            let _admit = runs.admit(bot).await;
        })
        .await;
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn an_inversion_panics_instead_of_waiting_for_a_contended_lock() {
        let locks = Arc::new(Locks::default());
        // Hold the lock the inverted acquisition would wait on, from a task
        // that entered no root: without the early check this join would never
        // finish.
        let _held = locks.approvals().await;
        let child = Arc::clone(&locks);
        let task = tokio::spawn(async move {
            command_root(async {
                let _assignment = child.computer_assignments().await;
                let _approvals = child.approvals().await;
            })
            .await;
        });
        let joined = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("the guard panics instead of waiting for the contended lock");
        assert!(joined.unwrap_err().is_panic());
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    #[should_panic(expected = "lock order violation")]
    async fn a_nested_root_keeps_the_outer_stack() {
        let locks = Locks::default();
        command_root(async {
            let _approvals = locks.approvals().await;
            // A command handler calls another entry point; it must not reset
            // the stack and admit the inversion below.
            command_root(async {
                let _roles = locks.roles().await;
            })
            .await;
        })
        .await;
    }

    #[tokio::test]
    async fn an_unseeded_task_is_unchecked() {
        let locks = Locks::default();
        let _assignment = locks.computer_assignments().await;
        let _approvals = locks.approvals().await;
    }

    #[tokio::test]
    async fn a_spawned_task_does_not_inherit_the_root() {
        // The parent holds the highest rank; a child that inherited the stack
        // would panic on the acquisitions below. `tokio::spawn` starts a new
        // task, so the child is unchecked until it enters a root itself.
        let locks = Arc::new(Locks::default());
        command_root(async {
            let _approvals = locks.approvals().await;
        })
        .await;
        let child = Arc::clone(&locks);
        tokio::spawn(async move {
            let _assignment = child.computer_assignments().await;
            let _approvals = child.approvals().await;
        })
        .await
        .expect("the unseeded child checks no order");
    }

    #[tokio::test]
    async fn a_guard_releases_its_own_rank_out_of_order() {
        let locks = Locks::default();
        command_root(async {
            let _roles = locks.roles().await;
            let groups = locks.groups().lock_many(&[Id::new()]).await;
            // Drop the Groups rank before the Roles rank. A stale entry would
            // make the next acquisition look like an inversion.
            drop(groups);
            let _attachments = locks.board_attachments().await;
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_stack_survives_awaiting_another_worker_thread() {
        let locks = Locks::default();
        let runs = crate::runs::RunQueue::new();
        let bot = Id::new();
        command_root(async {
            let _approvals = locks.approvals().await;
            // The task may be stolen by another worker at either await.
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            let _groups = locks.groups().lock_many(&[Id::new()]).await;
            let _gate = runs.gate(bot).await;
        })
        .await;
    }

    #[cfg(debug_assertions)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[should_panic(expected = "lock order violation")]
    async fn an_inversion_after_a_worker_thread_switch_panics() {
        let locks = Locks::default();
        command_root(async {
            let _assignment = locks.computer_assignments().await;
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            let _approvals = locks.approvals().await;
        })
        .await;
    }

    #[test]
    fn every_command_plane_lock_is_owned_here() {
        for (name, source) in [
            ("commands/plane.rs", include_str!("plane.rs")),
            ("commands.rs", include_str!("../commands.rs")),
            ("commands/fixtures.rs", include_str!("fixtures.rs")),
        ] {
            assert!(
                !source.contains("tokio::sync::Mutex<()>"),
                "{name} still declares a command-plane lock outside Locks"
            );
        }
    }

    #[test]
    fn the_run_side_duplicates_are_gone() {
        for (name, source) in [
            ("runs/recorder.rs", include_str!("../runs/recorder.rs")),
            (
                "commands/runs/execution.rs",
                include_str!("../commands/runs/execution.rs"),
            ),
            (
                "commands/runs/recovery.rs",
                include_str!("../commands/runs/recovery.rs"),
            ),
        ] {
            assert!(
                !source.contains("tokio::sync::Mutex<()>"),
                "{name} still carries a command-plane lock reference"
            );
        }
        let run_deps = include_str!("../runs.rs");
        let deps = run_deps
            .split("pub(crate) struct RunDeps")
            .nth(1)
            .and_then(|rest| rest.split("impl RunDeps").next())
            .expect("RunDeps is declared in runs.rs");
        assert!(
            !deps.contains("Mutex<()>"),
            "RunDeps duplicates a command-plane lock instead of holding Locks"
        );
    }
}
