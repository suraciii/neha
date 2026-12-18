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
//! - `groups -> admit -> provider_commit -> revocations -> screen_geometry ->
//!   workspace_change -> gate -> computer_assignments`
//!
//! so the deep command chains (`approvals -> groups -> admit -> gate ->
//! computer_assignments`, `provider_writes -> approvals -> provider_commit`,
//! `management -> library -> approvals`) and the pump chain (`admit -> provider
//! commit -> revoking -> start gate`) share one table. A departure holds `roles`
//! across its whole disposal, which is why `roles` is first; a Bot's own data
//! locks (`pairings`, `signins`) and locks outside the command plane (`screens`,
//! uploads, standing decisions) keep their own order and are not ranked here.
//!
//! A Hosted screen-size change takes `screen_geometry` before
//! `computer_assignments` and holds the per-Computer gate across its network
//! acknowledgement, record, and generation notice; it takes
//! `computer_assignments` only after the acknowledgement, for the final
//! ownership/conflict check and append, so the slow RPC never blocks every
//! Computer assignment in the Space. A Computer handshake also takes
//! `screen_geometry` before `computer_assignments`, so it reads and restates
//! only a size that has finished changing. A Run's screen action takes the
//! same per-Computer gate around its final generation check and Worker
//! dispatch, and may take the Bot's gate inside it for a Vault audit. The
//! screen control guard (`screens.lock_control`) is outside this table but is
//! always taken after the geometry gate, never before it.
//!
//! A Local Computer's workspace change takes `workspace_change` before
//! `computer_assignments` and holds the per-Computer gate across its network
//! acknowledgement, record, and link update; it takes `computer_assignments`
//! only after the acknowledgement, for the final ownership/conflict check and
//! append, so the slow RPC never blocks every Computer assignment in the
//! Space. The gate is per Computer, so another Computer's changes and
//! assignments are not held up.
//!
//! Under `debug_assertions` every acquisition records its key in the root
//! stack of its task and panics when the key is not strictly above the highest
//! held key: an inversion, a descending id, or a second take of a held lock
//! that would otherwise deadlock. The check runs before the lock is awaited, so
//! a contended inversion panics instead of blocking. A root's stack is shared
//! by the guards it hands out, so a guard that ends up dropped in another task
//! releases the entry of the task that took it instead of erasing the current
//! task's entry. Release builds compile the stack and the check out.
//!
//! `tokio::spawn` does not inherit task-locals, so a task that may take one of
//! these locks must enter a root with [`command_root`] or [`pump_root`] itself:
//! the command entry, each Run pump, the HTTP request tasks (middleware seeds
//! them in debug and test builds only), the WebSocket upgrade tasks, the expiry
//! and standing loops, the cluster control and departure cleanup entries, and
//! the tests that drive handlers directly. A task that enters no root is
//! unchecked, never refused.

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
pub enum Rank {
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
    /// A Hosted Computer's screen-size change against every screen action it
    /// would fence. It sits above `revocations` and below `gate`: a size
    /// change holds it across its RPC and takes `computer_assignments` only
    /// after the acknowledgement, while a screen action may take its Bot's
    /// gate (through a Vault audit or record append) while holding it.
    ScreenGeometry,
    /// A Local Computer's workspace change against every other change to the
    /// same Computer. It sits above `screen_geometry` and below `gate`: a
    /// workspace change holds it across its RPC and takes
    /// `computer_assignments` only after the acknowledgement, so one slow
    /// machine never blocks another's workspace changes.
    WorkspaceChange,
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
pub struct LockKey {
    rank: Rank,
    id: Option<Id>,
}

impl LockKey {
    /// The key of a lock that exists once in the Space.
    pub fn single(rank: Rank) -> Self {
        Self { rank, id: None }
    }

    /// The key of one entity's lock, ordered by its id.
    pub fn keyed(rank: Rank, id: Id) -> Self {
        Self { rank, id: Some(id) }
    }
}

/// One root a task can enter; the domain only labels a diagnosis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Domain {
    /// A command handler, an HTTP write, an in-loop tool, or a control action.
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
pub struct Locks {
    roles: tokio::sync::Mutex<()>,
    management: tokio::sync::Mutex<()>,
    library: tokio::sync::Mutex<()>,
    provider_writes: tokio::sync::Mutex<()>,
    approvals: tokio::sync::Mutex<()>,
    board_attachments: tokio::sync::Mutex<()>,
    groups: GroupLocks,
    signin_start: tokio::sync::Mutex<()>,
    provider_commit: tokio::sync::Mutex<()>,
    screen_geometry: ScreenGeometryLocks,
    workspace_change: KeyedLocks,
    computer_assignments: tokio::sync::Mutex<()>,
}

impl Locks {
    /// Serializes role changes and the transfer.
    pub async fn roles(&self) -> LockGuard<'_> {
        LockGuard::single(&self.roles, Rank::Roles).await
    }

    /// Serializes management writes with the loss of their authority.
    pub async fn management(&self) -> LockGuard<'_> {
        LockGuard::single(&self.management, Rank::Management).await
    }

    /// Serializes library changes: skills, MCP servers, packages, and Pages.
    pub async fn library(&self) -> LockGuard<'_> {
        LockGuard::single(&self.library, Rank::Library).await
    }

    /// Serializes Provider writes.
    pub async fn provider_writes(&self) -> LockGuard<'_> {
        LockGuard::single(&self.provider_writes, Rank::ProviderWrites).await
    }

    /// Serializes approval answers, rules, questions, and Vault writes.
    pub async fn approvals(&self) -> LockGuard<'_> {
        LockGuard::single(&self.approvals, Rank::Approvals).await
    }

    /// Serializes Board attachments and deletion.
    pub async fn board_attachments(&self) -> LockGuard<'_> {
        LockGuard::single(&self.board_attachments, Rank::BoardAttachments).await
    }

    /// Returns the per-Group locks.
    pub fn groups(&self) -> &GroupLocks {
        &self.groups
    }

    /// Serializes the planning of a browser sign-in start.
    pub async fn signin_start(&self) -> LockGuard<'_> {
        LockGuard::single(&self.signin_start, Rank::SigninStart).await
    }

    /// Serializes a Provider commit with a queued Run's snapshot.
    pub async fn provider_commit(&self) -> LockGuard<'_> {
        LockGuard::single(&self.provider_commit, Rank::ProviderCommit).await
    }

    /// Serializes one Hosted Computer's screen-size change with every screen
    /// action dispatched to it.
    ///
    /// A size change holds this from before it sends the size request through
    /// the record and generation notice; a screen action holds it across its
    /// final generation check and its dispatch to the Computer. The lock is
    /// per Computer, so another Computer's actions and changes are not held up.
    pub async fn screen_geometry(&self, computer: Id) -> OwnedLockGuard<()> {
        self.screen_geometry.lock(computer).await
    }

    /// Serializes one Local Computer's workspace change with every other
    /// workspace change for the same Computer.
    ///
    /// A workspace change holds this from before it sends the workspace
    /// request through the record and the link update; it takes
    /// `computer_assignments` only after the acknowledgement. The lock is per
    /// Computer, so another Computer's workspace changes are not held up.
    pub async fn workspace_change(&self, computer: Id) -> OwnedLockGuard<()> {
        self.workspace_change
            .lock(Rank::WorkspaceChange, computer)
            .await
    }

    /// Returns how many Computers have a screen-geometry gate entry.
    ///
    /// A test asserts that an unauthorized or no-change update never creates
    /// one, so a request for an arbitrary Id cannot grow the table.
    #[cfg(any(test, feature = "test-support"))]
    pub fn screen_geometry_tracked_for_test(&self) -> usize {
        self.screen_geometry.tracked()
    }

    /// Serializes Computer creation and Bot assignment.
    pub async fn computer_assignments(&self) -> LockGuard<'_> {
        LockGuard::single(&self.computer_assignments, Rank::ComputerAssignments).await
    }

    /// Returns whether the approvals lock is currently held, for a test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn approvals_held_for_test(&self) -> bool {
        self.approvals.try_lock().is_err()
    }

    /// Returns whether the Computer-assignment lock is held, for a test.
    #[cfg(any(test, feature = "test-support"))]
    pub fn computer_assignments_held_for_test(&self) -> bool {
        self.computer_assignments.try_lock().is_err()
    }

    /// Holds the approvals lock for a test that controls a writer's pace.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn hold_approvals_for_test<'a>(&'a self) -> tokio::sync::MutexGuard<'a, ()> {
        self.approvals.lock().await
    }
}

/// Weakly-tracked per-ID mutex map that reclaims idle entries when their last
/// guard or waiter drops.
#[derive(Debug, Default)]
pub struct KeyedLocks {
    locks: Arc<Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>>,
}

struct WeakMapCleanup {
    locks: Arc<Mutex<HashMap<Id, std::sync::Weak<tokio::sync::Mutex<()>>>>>,
    id: Id,
}

impl Drop for WeakMapCleanup {
    fn drop(&mut self) {
        if let Ok(mut locks) = self.locks.lock()
            && locks
                .get(&self.id)
                .is_some_and(|weak| weak.strong_count() == 0)
        {
            locks.remove(&self.id);
        }
    }
}

impl KeyedLocks {
    /// Creates an empty keyed lock table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires the per-ID mutex under `rank`, removing its map entry once the
    /// last guard or waiter releases it (including on cancellation or panic).
    pub async fn lock(&self, rank: Rank, id: Id) -> OwnedLockGuard<()> {
        let lock = {
            let mut locks = self.locks.lock().expect("keyed locks");
            if let Some(lock) = locks.get(&id).and_then(std::sync::Weak::upgrade) {
                lock
            } else {
                locks.retain(|_, weak| weak.strong_count() > 0);
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                locks.insert(id, Arc::downgrade(&lock));
                lock
            }
        };
        let cleanup = WeakMapCleanup {
            locks: Arc::clone(&self.locks),
            id,
        };
        OwnedLockGuard::acquire_with_cleanup(LockKey::keyed(rank, id), lock, cleanup).await
    }

    /// Returns how many live keys are currently tracked.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn tracked(&self) -> usize {
        self.locks.lock().expect("keyed locks").len()
    }

    /// Returns whether `id`'s mutex is currently held.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn is_held(&self, id: Id) -> bool {
        self.locks
            .lock()
            .expect("keyed locks")
            .get(&id)
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|lock| lock.try_lock().is_err())
    }
}

/// Per-Computer gates for Hosted screen-size changes.
#[derive(Debug, Default)]
pub struct ScreenGeometryLocks {
    locks: KeyedLocks,
}

impl ScreenGeometryLocks {
    #[cfg(any(test, feature = "test-support"))]
    fn tracked(&self) -> usize {
        self.locks.tracked()
    }

    async fn lock(&self, computer: Id) -> OwnedLockGuard<()> {
        self.locks.lock(Rank::ScreenGeometry, computer).await
    }
}

/// A held command-plane lock with its place in the global order.
pub struct LockGuard<'a> {
    // Declared first so the lock is released before its rank leaves the stack.
    guard: tokio::sync::MutexGuard<'a, ()>,
    _order: RankGuard,
}

impl<'a> LockGuard<'a> {
    /// Takes a lock that exists once in the Space.
    pub async fn single(lock: &'a tokio::sync::Mutex<()>, rank: Rank) -> Self {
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
    // Drop order matters: release mutex (`Arc`) first, pop lock rank second,
    // then prune dead `Weak` map entry last so `strong_count() == 0` is visible.
    guard: tokio::sync::OwnedMutexGuard<T>,
    _order: RankGuard,
    _cleanup: Option<WeakMapCleanup>,
}

impl<T> OwnedLockGuard<T> {
    pub async fn acquire(key: LockKey, lock: Arc<tokio::sync::Mutex<T>>) -> Self {
        // Recorded before waiting, so a contended inversion panics instead of
        // blocking and a self re-entry does not deadlock.
        let order = RankGuard::enter(key);
        let guard = lock.lock_owned().await;
        Self {
            guard,
            _order: order,
            _cleanup: None,
        }
    }

    async fn acquire_with_cleanup(
        key: LockKey,
        lock: Arc<tokio::sync::Mutex<T>>,
        cleanup: WeakMapCleanup,
    ) -> Self {
        // Declare `_cleanup` before `lock` so if this future is cancelled at
        // `.await` or `RankGuard::enter` panics, `lock` drops first and
        // `_cleanup` observes `strong_count() == 0`.
        let _cleanup = cleanup;
        let lock = lock;
        let order = RankGuard::enter(key);
        let guard = lock.lock_owned().await;
        Self {
            guard,
            _order: order,
            _cleanup: Some(_cleanup),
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
pub struct GroupLocks {
    locks: KeyedLocks,
}

impl GroupLocks {
    /// Locks Groups in a stable, ascending id order.
    pub async fn lock_many(&self, groups: &[Id]) -> Vec<OwnedLockGuard<()>> {
        let mut ids = groups.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut guards = Vec::with_capacity(ids.len());
        for id in ids {
            guards.push(self.locks.lock(Rank::Groups, id).await);
        }
        guards
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn tracked_for_test(&self) -> usize {
        self.locks.tracked()
    }
}

/// Runs `future` as a command root: a task that may take command-plane locks.
///
/// A task already inside a root keeps its stack, so a handler calling another
/// handler does not reset the order. `tokio::spawn` does not inherit
/// task-locals: every spawned task that may reach a lock calls this (or
/// [`pump_root`]) itself, or is left unchecked.
#[doc(hidden)]
pub async fn command_root<F: Future>(future: F) -> F::Output {
    order::root(Domain::Command, future).await
}

/// Runs `future` as a Run-pump root.
///
/// The same global order applies; entering a pump root only labels diagnostics
/// so a pump inversion names the pump that took it.
pub async fn pump_root<F: Future>(future: F) -> F::Output {
    order::root(Domain::Pump, future).await
}

/// Returns whether the current task has entered a lock-order root, for tests.
///
/// Test builds assert it where a path must seed itself (for example the Run
/// stop shared by cluster control and departure cleanup).
#[cfg(all(debug_assertions, any(test, feature = "test-support")))]
pub fn in_lock_order_root() -> bool {
    order::in_root()
}

#[cfg(debug_assertions)]
mod order {
    use std::sync::{Arc, Mutex, MutexGuard};

    use tokio::task_local;

    use super::{Domain, Future, LockKey};

    /// The locks one root holds, with a token per acquisition so a guard can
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

    /// A panic inside `acquire` poisons the region; a rank check must still be
    /// able to release through it, so every holder recovers the poison.
    fn lock_held(held: &Mutex<Held>) -> MutexGuard<'_, Held> {
        held.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A task root: the domain that labels diagnoses and the stack it shares
    /// with every guard the task hands out.
    struct Root {
        domain: Domain,
        held: Arc<Mutex<Held>>,
    }

    task_local! {
        static ROOT: Root;
    }

    /// A rank recorded in the root's stack, released on drop.
    ///
    /// The guard carries the root's stack, not a lookup of the current task's
    /// task-local: a guard that is moved to another task must release the entry
    /// of the task that acquired it, and must not touch the receiving task's
    /// stack.
    pub(super) struct RankGuard {
        token: Option<u64>,
        held: Option<Arc<Mutex<Held>>>,
    }

    impl RankGuard {
        pub(super) fn enter(key: LockKey) -> Self {
            ROOT.try_with(|root| {
                let token = lock_held(&root.held).acquire(root.domain, key);
                RankGuard {
                    token: Some(token),
                    held: Some(Arc::clone(&root.held)),
                }
            })
            .unwrap_or(RankGuard {
                token: None,
                held: None,
            })
        }
    }

    impl Drop for RankGuard {
        fn drop(&mut self) {
            if let (Some(token), Some(held)) = (self.token, &self.held) {
                lock_held(held).release(token);
            }
        }
    }

    /// Returns whether the current task is inside a root.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn in_root() -> bool {
        ROOT.try_with(|_| ()).is_ok()
    }

    pub(super) async fn root<F: Future>(domain: Domain, future: F) -> F::Output {
        if ROOT.try_with(|_| ()).is_ok() {
            return future.await;
        }
        ROOT.scope(
            Root {
                domain,
                held: Arc::new(Mutex::new(Held::default())),
            },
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
    use std::collections::HashMap;
    use std::pin::Pin;
    use std::sync::Mutex;

    /// Per-Bot admit/gate locks mirroring the Run queue's lock order.
    #[derive(Default)]
    struct BotLocks {
        bots: Mutex<HashMap<Id, BotPump>>,
    }

    #[derive(Default)]
    struct BotPump {
        admit: Arc<tokio::sync::Mutex<()>>,
        gate: Arc<tokio::sync::Mutex<()>>,
    }

    impl BotLocks {
        async fn admit(&self, bot: Id) -> OwnedLockGuard<()> {
            let lock = {
                let mut bots = self.bots.lock().expect("bot locks");
                Arc::clone(&bots.entry(bot).or_default().admit)
            };
            OwnedLockGuard::acquire(LockKey::keyed(Rank::Admit, bot), lock).await
        }

        async fn gate(&self, bot: Id) -> OwnedLockGuard<()> {
            let lock = {
                let mut bots = self.bots.lock().expect("bot locks");
                Arc::clone(&bots.entry(bot).or_default().gate)
            };
            OwnedLockGuard::acquire(LockKey::keyed(Rank::Gate, bot), lock).await
        }
    }

    use std::sync::Arc;
    use std::task::{Context, Poll, Waker};
    #[cfg(debug_assertions)]
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn the_documented_nestings_pass() {
        let locks = Locks::default();
        let runs = BotLocks::default();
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
            // Setting the Primary Bot holds the management lock across the
            // approvals lock and its append.
            let _management = locks.management().await;
            let _approvals = locks.approvals().await;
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
        let runs = BotLocks::default();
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
        let runs = BotLocks::default();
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
        let runs = BotLocks::default();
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
        let runs = BotLocks::default();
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
        let locks = Arc::new(Locks::default());
        command_root(async {
            // The parent holds the highest rank for as long as the child runs.
            let _high = locks.computer_assignments().await;
            let child_locks = Arc::clone(&locks);
            // If the spawn inherited the parent's stack, the child's Approvals
            // acquisition would invert; a spawned task enters no root, so it is
            // unchecked until it seeds itself.
            tokio::spawn(async move {
                let _approvals = child_locks.approvals().await;
                let _groups = child_locks.groups().lock_many(&[Id::new()]).await;
            })
            .await
            .expect("the unseeded child checks no order");
        })
        .await;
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

    #[tokio::test]
    async fn a_workspace_change_gate_is_per_computer() {
        let locks = Arc::new(Locks::default());
        let first = Id::new();
        let second = Id::new();
        let parent_locks = Arc::clone(&locks);
        command_root(async move {
            let held = parent_locks.workspace_change(first).await;
            // Another Computer's workspace change is admitted while this one
            // is held.
            let other_locks = Arc::clone(&parent_locks);
            let other = tokio::spawn(async move {
                let _guard = other_locks.workspace_change(second).await;
            });
            tokio::time::timeout(std::time::Duration::from_secs(2), other)
                .await
                .expect("a different Computer is not blocked")
                .expect("the other Computer's change finishes");
            // The same Computer's change waits for the held gate.
            let same_locks = Arc::clone(&parent_locks);
            let mut same = tokio::spawn(async move {
                let _guard = same_locks.workspace_change(first).await;
            });
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(50), &mut same)
                    .await
                    .is_err(),
                "the same Computer's workspace change waits"
            );
            drop(held);
            tokio::time::timeout(std::time::Duration::from_secs(2), same)
                .await
                .expect("the released gate admits the waiter")
                .expect("the waiter finishes");
        })
        .await;
    }

    /// A future that stays pending until the test hands the task to another
    /// thread, so one scoped future can be polled on two OS threads.
    struct Handoff(std::sync::mpsc::Receiver<()>);

    impl Future for Handoff {
        type Output = ();

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()> {
            match self.0.try_recv() {
                Ok(()) => Poll::Ready(()),
                Err(std::sync::mpsc::TryRecvError::Empty) => Poll::Pending,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    panic!("the thread hand-off sender was dropped")
                }
            }
        }
    }

    /// Polls a pinned future once with a no-op waker.
    fn poll_once<F: Future>(future: &mut Pin<Box<F>>) -> Poll<F::Output> {
        let mut context = Context::from_waker(Waker::noop());
        future.as_mut().poll(&mut context)
    }

    #[test]
    fn the_rank_stack_follows_the_task_across_threads() {
        let locks = Locks::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut future = Box::pin(command_root(async move {
            let _approvals = locks.approvals().await;
            let before = std::thread::current().id();
            Handoff(receiver).await;
            let after = std::thread::current().id();
            let _groups = locks.groups().lock_many(&[Id::new()]).await;
            (before, after)
        }));
        assert!(poll_once(&mut future).is_pending());
        sender
            .send(())
            .expect("the future waits for a thread hand-off");
        // A `block_on` task never migrates; polling the same scoped future on
        // another OS thread is the deterministic form of what the runtime does
        // when it moves a task between workers.
        let (before, after) = std::thread::scope(|scope| {
            scope
                .spawn(|| match poll_once(&mut future) {
                    Poll::Ready(threads) => threads,
                    Poll::Pending => panic!("the resumed future finished"),
                })
                .join()
                .expect("the migrated poll finishes")
        });
        assert_ne!(
            before, after,
            "the rank stack must follow the task onto the resuming thread"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn an_inversion_after_a_thread_migration_panics() {
        let locks = Locks::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        let mut future = Box::pin(command_root(async move {
            let _assignment = locks.computer_assignments().await;
            Handoff(receiver).await;
            let _approvals = locks.approvals().await;
        }));
        assert!(poll_once(&mut future).is_pending());
        sender
            .send(())
            .expect("the future waits for a thread hand-off");
        let panicked = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let _ = poll_once(&mut future);
                    }))
                    .is_err()
                })
                .join()
                .expect("the hand-off thread runs")
        });
        assert!(
            panicked,
            "the rank held before the migration must be visible after it"
        );
    }

    // A release build compiles the guards to no-ops, so there is no stack to
    // corrupt and no expected inversion to observe.
    #[cfg(debug_assertions)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn moving_a_guard_to_another_task_keeps_both_stacks_intact() {
        let locks = Arc::new(Locks::default());
        let runs = Arc::new(BotLocks::default());
        let bot = Id::new();
        let (guard_tx, guard_rx) = tokio::sync::oneshot::channel();
        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();

        // The receiving task holds a higher rank. Dropping the moved guard
        // must release the sender's token in the sender's root; if it erased
        // this task's token instead, the approval below would not panic.
        let receive_locks = Arc::clone(&locks);
        let receiver = tokio::spawn(command_root(async move {
            let _assignment = receive_locks.computer_assignments().await;
            let moved = guard_rx.await.expect("the sender's guard arrives");
            drop(moved);
            assert!(
                dropped_tx.send(()).is_ok(),
                "the sender learns the guard was dropped"
            );
            let _approvals = receive_locks.approvals().await;
        }));

        let send_runs = Arc::clone(&runs);
        let sender = tokio::spawn(command_root(async move {
            let admit = send_runs.admit(bot).await;
            assert!(
                guard_tx.send(admit).is_ok(),
                "the receiver takes the transferred guard"
            );
            dropped_rx
                .await
                .expect("the receiver dropped the moved guard");
            // The moved guard must have released this root's token, so the same
            // Bot can be admitted again instead of seeing a stale equal rank.
            let _again = send_runs.admit(bot).await;
        }));

        sender
            .await
            .expect("the sending root released its own token");
        let receiving = receiver
            .await
            .expect_err("the receiving root still holds its assignment rank");
        assert!(receiving.is_panic());
    }

    #[tokio::test]
    async fn keyed_locks_reclaim_entries_on_drop_cancellation_and_rank_panic() {
        let locks = KeyedLocks::new();
        let id = Id::new();

        // 1. Normal acquire & drop reclaims the Weak map entry immediately.
        let guard = locks.lock(Rank::Groups, id).await;
        assert_eq!(locks.tracked(), 1);
        assert!(locks.is_held(id));

        // 2. A contending waiter cancelled before acquisition leaves no entry
        //    behind once the holder drops.
        let mut waiter = Box::pin(locks.lock(Rank::Groups, id));
        assert!(poll_once(&mut waiter).is_pending());
        drop(waiter);
        assert_eq!(locks.tracked(), 1);
        drop(guard);
        assert_eq!(locks.tracked(), 0);
        assert!(!locks.is_held(id));

        // 3. A rank-inversion panic before acquiring drops its Arc before the
        //    cleanup guard so the map entry is still reclaimed.
        #[cfg(debug_assertions)]
        {
            let panicked = tokio::spawn(command_root(async move {
                let outer = KeyedLocks::new();
                let key_a = Id::new();
                let key_b = Id::new();
                let _higher = outer.lock(Rank::ComputerAssignments, key_a).await;
                let inner_panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut fut = Box::pin(outer.lock(Rank::Groups, key_b));
                    let _ = poll_once(&mut fut);
                }))
                .is_err();
                assert!(inner_panicked, "lower rank after higher rank must panic");
                assert_eq!(
                    outer.tracked(),
                    1,
                    "the panicked key_b acquisition must not leak an entry"
                );
            }))
            .await;
            panicked.expect("rank panic cleanup check succeeded");
        }
    }
}
