//! Batch-scoped cold state consumed by the event reducer.
//!
//! Hot [`State`] keeps only bounded control data. Large historical families a
//! reducer validates against are read from a projection snapshot for one
//! batch, written into an overlay delta, and discarded with the plan. The same
//! types back a complete replay oracle when [`ReadSet::all`] permits every
//! point read.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map};
use std::hash::Hash;
use std::sync::Arc;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use thiserror::Error;

use super::access::{EntityKey, EntityKind, Lookup, Questions, ReadEntity, ReadSet, Runs};
use super::overlay::{Change, GroupThreadsDelta, MapDelta, SetDelta, Touch};
use super::{
    ApprovalView, BotUsage, CompactionView, FileView, MemoryView, MessageView, PageAcl, PageRecord,
    PageSummaryView, PageView, QuestionView, RunScope, RunView, StandingWorkFireView, State,
    TaskView, ThreadView, VaultRequestView,
};

pub use super::access::required;

/// The stable cursor, ID, and Chat tie-breaker for one history entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HistoryOrder(pub Seq, pub Id, pub Id);

/// A File's stable identity within its Conversation.
pub type HistoryKey = (Id, Id);

/// The identity, cursor order, and scope index an entity contributes.
///
/// A File is keyed by `(id, chat)`; a Message by `(id, seq)`, so one Message
/// ID may name several cursors. Writes to one key are last-wins and never move
/// another key.
pub trait HistoryEntity: Clone {
    /// The storage key.
    type Key: Copy + Ord + Hash + std::fmt::Debug;

    /// The stable identifier used for point lookup.
    fn history_id(&self) -> Id;
    /// The key used for point lookup.
    fn history_key(&self) -> Self::Key;
    /// The cursor order; the ID breaks ties between equal cursors.
    fn history_order(&self) -> HistoryOrder;
    /// The Conversation whose cascade removes this entity.
    fn history_scope(&self) -> Id;
}

impl HistoryEntity for FileView {
    type Key = HistoryKey;

    fn history_id(&self) -> Id {
        self.id
    }

    fn history_key(&self) -> Self::Key {
        (self.id, self.chat)
    }

    fn history_order(&self) -> HistoryOrder {
        HistoryOrder(self.seq, self.id, self.chat)
    }

    fn history_scope(&self) -> Id {
        self.chat
    }
}

impl HistoryEntity for MessageView {
    type Key = (Id, Seq);

    fn history_id(&self) -> Id {
        self.id
    }

    fn history_key(&self) -> Self::Key {
        (self.id, self.seq)
    }

    fn history_order(&self) -> HistoryOrder {
        HistoryOrder(self.seq, self.id, self.chat)
    }

    fn history_scope(&self) -> Id {
        self.chat
    }
}

/// A history invariant or a cursor the batch's preload did not load.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum HistoryError {
    /// The batch's read set did not load this Conversation cursor.
    ///
    /// The wording matches the reducer's point-read [`Lookup::NotLoaded`]
    /// refusal so a cursor read cannot leak a different sentence pattern.
    #[error("reducer read set omitted Messages ({0:?}, {1:?})")]
    NotLoaded(Id, Seq),
}

/// The final after-image or tombstone for one touched history identifier.
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryChange<T> {
    /// Insert a new entity or replace one in its current Conversation.
    Upsert(T),
    /// Replace an entity removed earlier in the same batch, at its new cursor.
    Recreate(T),
    /// The entity is absent after the batch.
    Delete,
}

/// The last projection-visible write or deletion for one entity ID.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryProjectionChange<T> {
    /// The event sequence that produced this after-image or tombstone.
    pub seq: Seq,
    /// The after-image, or `None` for a deletion.
    pub value: Option<T>,
}

/// Touched history identifiers and the independent single-ID projection log.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryDelta<T: HistoryEntity> {
    /// One final change per touched identifier.
    pub changes: BTreeMap<T::Key, HistoryChange<T>>,
    /// The last actual write or deletion per projection primary key.
    pub projection: BTreeMap<Id, HistoryProjectionChange<T>>,
}

impl<T: HistoryEntity> Default for HistoryDelta<T> {
    fn default() -> Self {
        Self {
            changes: BTreeMap::new(),
            projection: BTreeMap::new(),
        }
    }
}

impl<T: HistoryEntity> HistoryDelta<T> {
    /// Returns whether this delta changes no history entity.
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Applies only touched identifiers without cloning the collection.
    pub fn apply_to(&self, state: &mut HistoryLog<T>) {
        if self.is_empty() {
            return;
        }
        state.apply(self);
    }

    /// Applies the delta to a clone of `base` for an A/B check.
    #[cfg(any(test, feature = "test-support"))]
    pub fn materialize(&self, base: &HistoryLog<T>) -> HistoryLog<T> {
        let mut state = base.clone();
        state.apply(self);
        state
    }
}

#[derive(Clone, Debug, PartialEq)]
struct HistoryEntry<T> {
    order: HistoryOrder,
    value: T,
}

/// Cold history keyed by its stable identity, cursor order, and Conversation.
///
/// Point reads need no completeness promise: a cursor read is allowed only
/// when the snapshot either is the complete replay oracle or explicitly
/// preloaded that `(scope, seq)` cursor. Iteration covers the loaded rows.
#[derive(Clone, Debug, PartialEq)]
#[allow(private_bounds)]
pub struct HistoryLog<T: HistoryEntity> {
    by_key: HashMap<T::Key, HistoryEntry<T>>,
    by_order: BTreeMap<HistoryOrder, T::Key>,
    by_scope: HashMap<Id, BTreeSet<T::Key>>,
    /// Each `(id, scope)` and the cursor orders that name it, so a point read
    /// returns the earliest entity like the old positional scan did.
    by_id: HashMap<(Id, Id), BTreeSet<HistoryOrder>>,
    /// Each `(scope, seq)` and the keys that occupy that cursor.
    by_scope_order: HashMap<(Id, Seq), BTreeSet<T::Key>>,
    complete: bool,
    complete_cursors: HashSet<(Id, Seq)>,
}

/// The cold Message history: every loaded or same-batch Message by `(id, seq)`.
pub type MessageLog = HistoryLog<MessageView>;

/// The cold File history: every loaded or same-batch File by `(id, chat)`.
pub type FileLog = HistoryLog<FileView>;

impl<T: HistoryEntity> Default for HistoryLog<T> {
    fn default() -> Self {
        Self {
            by_key: HashMap::new(),
            by_order: BTreeMap::new(),
            by_scope: HashMap::new(),
            by_id: HashMap::new(),
            by_scope_order: HashMap::new(),
            complete: true,
            complete_cursors: HashSet::new(),
        }
    }
}

/// Empties a cold collection and returns its allocation once it grew past a
/// small threshold, so one burst does not pin peak heap memory.
pub(crate) trait ClearAndShrink {
    /// Clears the collection and shrinks it when its capacity exceeds `threshold`.
    fn clear_and_shrink(&mut self, threshold: usize);
}

impl<K: Eq + Hash, V> ClearAndShrink for HashMap<K, V> {
    fn clear_and_shrink(&mut self, threshold: usize) {
        self.clear();
        if self.capacity() > threshold {
            self.shrink_to(0);
        }
    }
}

impl<T: Eq + Hash> ClearAndShrink for HashSet<T> {
    fn clear_and_shrink(&mut self, threshold: usize) {
        self.clear();
        if self.capacity() > threshold {
            self.shrink_to(0);
        }
    }
}

impl<T> ClearAndShrink for Vec<T> {
    fn clear_and_shrink(&mut self, threshold: usize) {
        self.clear();
        if self.capacity() > threshold {
            self.shrink_to(0);
        }
    }
}

impl<K, V> ClearAndShrink for BTreeMap<K, V> {
    fn clear_and_shrink(&mut self, _threshold: usize) {
        self.clear();
    }
}

#[allow(private_bounds)]
impl<T: HistoryEntity> HistoryLog<T> {
    /// Rebuilds a complete log from an entity set.
    pub fn from_complete(values: impl IntoIterator<Item = T>) -> Self {
        let mut log = Self::default();
        for value in values {
            log.push(value);
        }
        log
    }

    /// Builds a partial log whose only readable cursor reads are the named
    /// `(scope, seq)` cursors.
    pub fn preloaded(
        values: impl IntoIterator<Item = T>,
        complete_cursors: impl IntoIterator<Item = (Id, Seq)>,
    ) -> Self {
        let mut log = Self::from_complete(values);
        log.complete = false;
        log.complete_cursors = complete_cursors.into_iter().collect();
        log
    }

    /// Clears all resident entries while keeping log metadata.
    pub fn clear(&mut self) {
        self.by_key.clear();
        self.by_order.clear();
        self.by_scope.clear();
        self.by_id.clear();
        self.by_scope_order.clear();
    }

    /// Clears all resident entries and releases indexes that outgrew `threshold`.
    pub fn clear_and_shrink(&mut self, threshold: usize) {
        self.by_key.clear_and_shrink(threshold);
        self.by_order.clear_and_shrink(threshold);
        self.by_scope.clear_and_shrink(threshold);
        self.by_id.clear_and_shrink(threshold);
        self.by_scope_order.clear_and_shrink(threshold);
    }

    /// Returns the number of retained entities.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// Returns whether no entities are retained.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// Looks up one storage key without requiring a complete log.
    pub fn get_keyed(&self, key: &T::Key) -> Option<&T> {
        self.by_key.get(key).map(|entry| &entry.value)
    }

    /// Looks up the earliest entity for one `(id, scope)` pair.
    ///
    /// A repeated entity ID may name several cursors. A point read keeps the
    /// old positional scan's semantics and returns the first in cursor order;
    /// it does not require the scope to be complete.
    pub fn get_first(&self, id: Id, scope: Id) -> Option<&T> {
        self.by_id
            .get(&(id, scope))
            .and_then(|orders| orders.first())
            .and_then(|order| self.by_order.get(order))
            .map(|key| &self.by_key[key].value)
    }

    /// Looks up the entity at one cursor within a Conversation.
    pub fn get_at(&self, scope: Id, seq: Seq) -> Result<Option<&T>, HistoryError> {
        if !self.cursor_complete(scope, seq) {
            return Err(HistoryError::NotLoaded(scope, seq));
        }
        Ok(self.by_scope_order.get(&(scope, seq)).and_then(|keys| {
            keys.iter()
                .min_by_key(|key| self.by_key[*key].order)
                .map(|key| &self.by_key[key].value)
        }))
    }

    /// Iterates a complete log's entities in cursor order.
    pub fn iter(&self) -> HistoryIter<'_, T> {
        debug_assert!(
            self.complete,
            "cannot iterate an incomplete history log; use iter_loaded for loaded rows"
        );
        self.iter_loaded()
    }

    /// Iterates the loaded entities in cursor order without requiring a
    /// complete scope.
    pub fn iter_loaded(&self) -> HistoryIter<'_, T> {
        HistoryIter {
            orders: self.by_order.values(),
            by_key: &self.by_key,
        }
    }

    /// Returns the cursor-latest entity of a complete log.
    pub fn last(&self) -> Option<&T> {
        debug_assert!(
            self.complete,
            "cannot read the end of an incomplete history log"
        );
        self.by_order
            .values()
            .next_back()
            .and_then(|key| self.by_key.get(key))
            .map(|entry| &entry.value)
    }

    /// Inserts an entity, or replaces the entity already at that key. One File
    /// ID in another Chat and one Message ID at another cursor are distinct
    /// entities and remain independently addressable.
    pub fn push(&mut self, value: T) {
        let key = value.history_key();
        self.remove_value(&key);
        self.insert_value(value);
    }

    /// Removes one entity by key.
    pub fn remove(&mut self, key: &T::Key) -> Option<T> {
        self.remove_value(key)
    }

    /// Atomically removes every loaded entity in the given Conversation scopes.
    pub fn remove_scopes(&mut self, scopes: &HashSet<Id>) -> Vec<T> {
        let mut removed = Vec::new();
        for scope in scopes {
            let Some(keys) = self.by_scope.get(scope) else {
                continue;
            };
            let keys = keys.iter().copied().collect::<Vec<_>>();
            for key in keys {
                if let Some(value) = self.remove_value(&key) {
                    removed.push(value);
                }
            }
        }
        removed
    }

    /// Applies a coalesced delta by composite key.
    pub fn apply(&mut self, delta: &HistoryDelta<T>) {
        if delta.is_empty() {
            return;
        }
        for (key, change) in &delta.changes {
            match change {
                HistoryChange::Delete => {
                    self.remove_value(key);
                }
                HistoryChange::Upsert(value) | HistoryChange::Recreate(value) => {
                    self.remove_value(key);
                    self.insert_value(value.clone());
                }
            }
        }
    }

    /// Returns every loaded key in one Conversation scope.
    fn keys_in_scope(&self, scope: &Id) -> impl Iterator<Item = T::Key> + '_ {
        self.by_scope.get(scope).into_iter().flatten().copied()
    }

    fn cursor_complete(&self, scope: Id, seq: Seq) -> bool {
        self.complete || self.complete_cursors.contains(&(scope, seq))
    }

    fn insert_value(&mut self, value: T) {
        let key = value.history_key();
        let order = value.history_order();
        let scope = value.history_scope();
        self.by_id
            .entry((value.history_id(), scope))
            .or_default()
            .insert(order);
        self.by_scope_order
            .entry((scope, order.0))
            .or_default()
            .insert(key);
        self.by_key.insert(key, HistoryEntry { order, value });
        self.by_order.insert(order, key);
        self.by_scope.entry(scope).or_default().insert(key);
    }

    fn remove_value(&mut self, key: &T::Key) -> Option<T> {
        let entry = self.by_key.remove(key)?;
        self.by_order.remove(&entry.order);
        let scope = entry.value.history_scope();
        if let Some(orders) = self.by_id.get_mut(&(entry.value.history_id(), scope)) {
            orders.remove(&entry.order);
            if orders.is_empty() {
                self.by_id.remove(&(entry.value.history_id(), scope));
            }
        }
        if let Some(keys) = self.by_scope_order.get_mut(&(scope, entry.order.0)) {
            keys.remove(key);
            if keys.is_empty() {
                self.by_scope_order.remove(&(scope, entry.order.0));
            }
        }
        let remove_scope = if let Some(ids) = self.by_scope.get_mut(&scope) {
            ids.remove(key);
            ids.is_empty()
        } else {
            false
        };
        if remove_scope {
            self.by_scope.remove(&scope);
        }
        Some(entry.value)
    }
}

impl HistoryLog<MessageView> {
    /// Looks up one Message by its `(identifier, cursor)` key.
    pub fn get(&self, key: &(Id, Seq)) -> Option<&MessageView> {
        self.get_keyed(key)
    }
}

impl HistoryLog<FileView> {
    /// Looks up one File in a Conversation.
    pub fn get(&self, chat: Id, id: Id) -> Option<&FileView> {
        self.get_keyed(&(id, chat))
    }
}

/// Cursor-ordered iteration over a cold history log.
#[allow(private_bounds)]
pub struct HistoryIter<'a, T: HistoryEntity> {
    orders: btree_map::Values<'a, HistoryOrder, T::Key>,
    by_key: &'a HashMap<T::Key, HistoryEntry<T>>,
}

impl<'a, T: HistoryEntity> Iterator for HistoryIter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        let id = self.orders.next()?;
        Some(&self.by_key[id].value)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.orders.size_hint()
    }
}

impl<T: HistoryEntity> ExactSizeIterator for HistoryIter<'_, T> {}
impl<T: HistoryEntity> std::iter::FusedIterator for HistoryIter<'_, T> {}

impl<'a, T: HistoryEntity> IntoIterator for &'a HistoryLog<T> {
    type Item = &'a T;
    type IntoIter = HistoryIter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// A typed key in the Memory collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memories;

impl EntityKind for Memories {
    type Key = Id;
    const NAME: &'static str = "Memories";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Memory(*key))
    }
}

/// A typed key in the Vault request collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaultRequests;

impl EntityKind for VaultRequests {
    type Key = Id;
    const NAME: &'static str = "VaultRequests";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::VaultRequest(*key))
    }
}

/// A typed key in the Approval collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Approvals;

impl EntityKind for Approvals {
    type Key = Id;
    const NAME: &'static str = "Approvals";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Approval(*key))
    }
}

/// A typed key in the Compaction collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compactions;

impl EntityKind for Compactions {
    type Key = (Id, Option<Id>, Id);
    const NAME: &'static str = "Compactions";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Compaction(*key))
    }
}

/// A typed key in the Standing Work firing-history collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StandingFirings;

impl EntityKind for StandingFirings {
    type Key = Id;
    const NAME: &'static str = "StandingFirings";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::StandingFirings(*key))
    }
}

/// A typed key in the Message history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Messages;

impl EntityKind for Messages {
    type Key = (Id, Id);
    const NAME: &'static str = "Messages";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Message(*key))
    }
}

/// A typed key in the File history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Files;

impl EntityKind for Files {
    type Key = HistoryKey;
    const NAME: &'static str = "Files";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::File(*key))
    }
}

/// The typed key for one Group Thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupThreads;

impl EntityKind for GroupThreads {
    type Key = (Id, Id);
    const NAME: &'static str = "group_threads";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::GroupThread {
            group: key.0,
            thread: key.1,
        })
    }
}

/// A typed key in the Page collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pages;

impl EntityKind for Pages {
    type Key = Id;
    const NAME: &'static str = "Pages";
    const HISTORY: bool = true;

    fn read_key(key: &Self::Key) -> Option<ReadEntity> {
        Some(ReadEntity::Page(*key))
    }
}

/// A typed key in the Page ACL collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageAcls;

impl EntityKind for PageAcls {
    type Key = Id;
    const NAME: &'static str = "PageAcls";
}

/// A typed key in the Task collection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct Tasks;

impl EntityKind for Tasks {
    type Key = Id;
    const NAME: &'static str = "Tasks";
}

/// The cold snapshot one commit batch reads from the projection.
///
/// M1.2a populated `memories`, `vault_requests`, and `vault_uses`; M1.2b added
/// `approvals`, `compactions`, and `standing_firings`; M1.2c added `messages`,
/// `files`, and `group_threads`; M1.2d added `pages`, `page_acls`, and `tasks`;
/// M1.2e completes the cold state with `terminal_runs`, `questions`, and the
/// cascade Run id sets.
#[derive(Clone, Debug, PartialEq)]
pub struct ColdSnapshot {
    /// The projection cursor this snapshot was read at.
    pub watermark: Seq,
    /// Memory entries loaded for this batch.
    pub memories: HashMap<Id, MemoryView>,
    /// Vault requests loaded for this batch.
    pub vault_requests: HashMap<Id, VaultRequestView>,
    /// Vault (entry, Computer) uses loaded for a complete replay oracle.
    pub vault_uses: HashSet<(Id, Id)>,
    /// Approvals loaded for this batch.
    pub approvals: HashMap<Id, ApprovalView>,
    /// Compaction boundaries loaded for this batch.
    pub compactions: HashMap<(Id, Option<Id>, Id), CompactionView>,
    /// Standing Work firing histories loaded for this batch.
    pub standing_firings: HashMap<Id, Vec<StandingWorkFireView>>,
    /// Messages loaded for this batch, indexed by ID, cursor, and Conversation.
    pub messages: MessageLog,
    /// Files loaded for this batch, indexed by ID and Conversation.
    pub files: FileLog,
    /// Group Threads loaded for this batch, by Group and root Message.
    pub group_threads: HashMap<Id, HashMap<Id, ThreadView>>,
    /// Pages and their immutable versions loaded for this batch.
    pub pages: HashMap<Id, PageRecord>,
    /// Page ACLs loaded for this batch.
    pub page_acls: HashMap<Id, PageAcl>,
    /// Tasks loaded for this batch.
    pub tasks: BTreeMap<Id, TaskView>,
    /// Terminal Runs that left Hot state, by identifier.
    pub terminal_runs: HashMap<Id, RunView>,
    /// Historical Questions that left Hot state, by identifier.
    pub questions: HashMap<Id, QuestionView>,
    /// The Runs each cascade scope removes, as the projection names them.
    pub run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
    /// The still-active Runs of each cascade Bot scope's own Bot.
    pub active_run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
}

impl Default for ColdSnapshot {
    fn default() -> Self {
        Self {
            watermark: Seq::ZERO,
            memories: HashMap::new(),
            vault_requests: HashMap::new(),
            vault_uses: HashSet::new(),
            approvals: HashMap::new(),
            compactions: HashMap::new(),
            standing_firings: HashMap::new(),
            messages: MessageLog::default(),
            files: FileLog::default(),
            group_threads: HashMap::new(),
            pages: HashMap::new(),
            page_acls: HashMap::new(),
            tasks: BTreeMap::new(),
            terminal_runs: HashMap::new(),
            questions: HashMap::new(),
            run_ids: BTreeMap::new(),
            active_run_ids: BTreeMap::new(),
        }
    }
}

impl ColdSnapshot {
    /// An empty snapshot carrying one projection watermark.
    #[must_use]
    pub fn new(watermark: Seq) -> Self {
        Self {
            watermark,
            ..Self::default()
        }
    }
}

/// Coalesced cold writes produced by one validated event batch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColdDelta {
    /// Final changes to Memory entries.
    pub memories: MapDelta<Id, MemoryView>,
    /// Final changes to Vault requests.
    pub vault_requests: MapDelta<Id, VaultRequestView>,
    /// Final membership changes to Vault uses.
    pub vault_uses: SetDelta<(Id, Id)>,
    /// Final changes to Approval cards.
    pub approvals: MapDelta<Id, ApprovalView>,
    /// Final changes to Compaction boundaries.
    pub compactions: MapDelta<(Id, Option<Id>, Id), CompactionView>,
    /// Final changes to Standing Work firing histories.
    pub standing_firings: MapDelta<Id, Vec<StandingWorkFireView>>,
    /// Final changes and projection log for Message history.
    pub messages: HistoryDelta<MessageView>,
    /// Final changes and projection log for File history.
    pub files: HistoryDelta<FileView>,
    /// Touched Group Threads and group structure.
    pub group_threads: GroupThreadsDelta,
    /// Final changes to Page records and their versions.
    pub pages: MapDelta<Id, PageRecord>,
    /// Final changes to Page ACLs.
    pub page_acls: MapDelta<Id, PageAcl>,
    /// Final changes to Tasks.
    pub tasks: MapDelta<Id, TaskView>,
    /// Final changes to terminal Runs.
    pub terminal_runs: MapDelta<Id, RunView>,
    /// Final changes to historical Questions.
    pub questions: MapDelta<Id, QuestionView>,
}

impl ColdDelta {
    /// Returns whether this delta touches no cold collection.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.memories.changes.is_empty()
            && self.vault_requests.changes.is_empty()
            && self.vault_uses.changes.is_empty()
            && self.approvals.changes.is_empty()
            && self.compactions.changes.is_empty()
            && self.standing_firings.changes.is_empty()
            && self.messages.is_empty()
            && self.files.is_empty()
            && self.group_threads.threads.is_empty()
            && self.group_threads.groups.is_empty()
            && self.pages.changes.is_empty()
            && self.page_acls.changes.is_empty()
            && self.tasks.changes.is_empty()
            && self.terminal_runs.changes.is_empty()
            && self.questions.changes.is_empty()
    }

    /// Applies this delta to a materialized cold snapshot.
    pub fn apply_to(&self, snapshot: &mut ColdSnapshot) {
        for (id, change) in &self.memories.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.memories.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } => {
                    snapshot.memories.remove(id);
                }
                Change::Evict(_) => {
                    snapshot.memories.remove(id);
                }
            }
        }
        for (id, change) in &self.vault_requests.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.vault_requests.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } => {
                    snapshot.vault_requests.remove(id);
                }
                Change::Evict(_) => {
                    snapshot.vault_requests.remove(id);
                }
            }
        }
        for (key, inserted, _) in &self.vault_uses.changes {
            if *inserted {
                snapshot.vault_uses.insert(*key);
            } else {
                snapshot.vault_uses.remove(key);
            }
        }
        for (id, change) in &self.approvals.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.approvals.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } => {
                    snapshot.approvals.remove(id);
                }
                Change::Evict(_) => {
                    snapshot.approvals.remove(id);
                }
            }
        }
        for (key, change) in &self.compactions.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.compactions.insert(*key, touch.value.clone());
                }
                Change::Delete { .. } => {
                    snapshot.compactions.remove(key);
                }
                Change::Evict(_) => {
                    snapshot.compactions.remove(key);
                }
            }
        }
        for (id, change) in &self.standing_firings.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.standing_firings.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } => {
                    snapshot.standing_firings.remove(id);
                }
                Change::Evict(_) => {
                    snapshot.standing_firings.remove(id);
                }
            }
        }
        self.messages.apply_to(&mut snapshot.messages);
        self.files.apply_to(&mut snapshot.files);
        self.group_threads.apply_to(&mut snapshot.group_threads);
        for (id, change) in &self.pages.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.pages.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } => {
                    snapshot.pages.remove(id);
                }
                Change::Evict(_) => {
                    snapshot.pages.remove(id);
                }
            }
        }
        for (id, change) in &self.page_acls.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.page_acls.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } => {
                    snapshot.page_acls.remove(id);
                }
                Change::Evict(_) => {
                    snapshot.page_acls.remove(id);
                }
            }
        }
        for (id, change) in &self.tasks.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.tasks.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } => {
                    snapshot.tasks.remove(id);
                }
                Change::Evict(_) => {
                    snapshot.tasks.remove(id);
                }
            }
        }
        for (id, change) in &self.terminal_runs.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.terminal_runs.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } | Change::Evict(_) => {
                    snapshot.terminal_runs.remove(id);
                }
            }
        }
        for (id, change) in &self.questions.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.questions.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } | Change::Evict(_) => {
                    snapshot.questions.remove(id);
                }
            }
        }
    }
}

/// The single cold-state surface reducers read and write.
pub trait ColdAccess: Sized {
    /// Starts an event transaction at `seq`.
    fn begin_event(&mut self, seq: Seq);
    /// Commits the current event transaction.
    fn commit_event(&mut self);
    /// Rolls back the current event transaction.
    fn rollback_event(&mut self);

    /// Reads one Memory entry after applying the batch read set.
    fn memory(&self, id: &Id) -> Lookup<&MemoryView, Memories>;
    /// Reads one Memory entry for a point write or in-place update.
    fn memory_mut(&mut self, id: &Id) -> Lookup<&mut MemoryView, Memories>;
    /// Inserts or replaces one Memory entry.
    fn insert_memory(&mut self, id: Id, value: MemoryView) -> Option<MemoryView>;
    /// Removes one Memory entry.
    fn remove_memory(&mut self, id: &Id) -> Option<MemoryView>;
    /// Removes Memory entries the cascade no longer keeps.
    fn retain_memories(&mut self, keep: impl FnMut(&Id, &MemoryView) -> bool);
    /// Iterates the loaded Memory entries and current in-batch writes.
    fn memories(&self) -> impl Iterator<Item = &MemoryView>;

    /// Reads one Vault request after applying the batch read set.
    fn vault_request(&self, id: &Id) -> Lookup<&VaultRequestView, VaultRequests>;
    /// Reads one Vault request for a point write or in-place update.
    fn vault_request_mut(&mut self, id: &Id) -> Lookup<&mut VaultRequestView, VaultRequests>;
    /// Inserts or replaces one Vault request.
    fn insert_vault_request(&mut self, id: Id, value: VaultRequestView)
    -> Option<VaultRequestView>;
    /// Removes Vault requests the cascade no longer keeps.
    fn retain_vault_requests(&mut self, keep: impl FnMut(&Id, &VaultRequestView) -> bool);
    /// Iterates the loaded Vault requests and current in-batch writes.
    fn vault_requests(&self) -> impl Iterator<Item = &VaultRequestView>;
    /// Finds the Vault request a Run step and call asked for, when loaded.
    fn vault_request_by_call(&self, run: Id, step: u32, call: &str) -> Option<&VaultRequestView> {
        self.vault_requests()
            .find(|request| request.run == run && request.step == step && request.call == call)
    }

    /// Records that one Computer may hold one Vault entry.
    fn insert_vault_use(&mut self, entry: Id, computer: Id);
    /// Returns whether one Computer was recorded as receiving one Vault entry.
    fn vault_use_seen(&self, entry: Id, computer: Id) -> bool;

    /// Reads one Approval after applying the batch read set.
    fn approval(&self, id: &Id) -> Lookup<&ApprovalView, Approvals>;
    /// Reads one Approval for a point write or in-place update.
    fn approval_mut(&mut self, id: &Id) -> Lookup<&mut ApprovalView, Approvals>;
    /// Records one Approval card.
    fn push_approval(&mut self, value: ApprovalView);
    /// Removes one Approval card.
    fn remove_approval(&mut self, id: &Id) -> Option<ApprovalView>;
    /// Removes Approval cards a cascade no longer keeps.
    fn retain_approvals(&mut self, keep: impl FnMut(&Id, &ApprovalView) -> bool);
    /// Iterates the loaded Approval cards and current in-batch writes.
    fn approvals(&self) -> impl Iterator<Item = &ApprovalView>;
    /// Returns the latest Approval of one Run.
    fn latest_approval(&self, run: Id) -> Option<&ApprovalView> {
        self.approvals()
            .filter(|view| view.run == run)
            .max_by_key(|view| view.seq)
    }
    /// Reads one Approval without read-set gating.
    fn approval_value(&self, id: &Id) -> Option<&ApprovalView> {
        match self.approval(id) {
            Lookup::Loaded(view) => Some(view),
            Lookup::Absent | Lookup::NotLoaded(_) => None,
        }
    }

    /// Reads one Compaction boundary after applying the batch read set.
    fn compaction(&self, key: &(Id, Option<Id>, Id)) -> Lookup<&CompactionView, Compactions>;
    /// Inserts or replaces one Compaction boundary.
    fn insert_compaction(
        &mut self,
        key: (Id, Option<Id>, Id),
        value: CompactionView,
    ) -> Option<CompactionView>;
    /// Removes Compaction boundaries a cascade no longer keeps.
    fn retain_compactions(
        &mut self,
        keep: impl FnMut(&(Id, Option<Id>, Id), &CompactionView) -> bool,
    );
    /// Iterates the loaded Compaction boundaries and current in-batch writes.
    fn compactions(&self) -> impl Iterator<Item = (&(Id, Option<Id>, Id), &CompactionView)>;
    /// Reads one Compaction boundary without read-set gating.
    fn compaction_value(&self, key: &(Id, Option<Id>, Id)) -> Option<&CompactionView> {
        match self.compaction(key) {
            Lookup::Loaded(view) => Some(view),
            Lookup::Absent | Lookup::NotLoaded(_) => None,
        }
    }

    /// Reads one Standing Work's firing history after the batch read set.
    fn standing_firing(&self, work: &Id) -> Lookup<&Vec<StandingWorkFireView>, StandingFirings>;
    /// Reads one firing history for an in-place update.
    fn standing_firing_mut(
        &mut self,
        work: &Id,
    ) -> Lookup<&mut Vec<StandingWorkFireView>, StandingFirings>;
    /// Reads or creates one firing history for an append.
    fn standing_firing_entry(
        &mut self,
        work: &Id,
    ) -> Lookup<&mut Vec<StandingWorkFireView>, StandingFirings>;
    /// Iterates the loaded firing histories and current in-batch writes.
    fn standing_firings(&self) -> impl Iterator<Item = (&Id, &Vec<StandingWorkFireView>)>;
    /// Reads one firing history without read-set gating.
    fn standing_firing_history(&self, work: &Id) -> Option<&Vec<StandingWorkFireView>>;
    /// Returns whether one occurrence already has a firing.
    fn standing_fired(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.standing_firing_history(&work).is_some_and(|history| {
            history
                .iter()
                .any(|firing| firing.scheduled_at == scheduled_at)
        })
    }

    /// Reads one Message by identifier and Conversation, returning the
    /// earliest cursor when an old record reused the ID.
    fn message(&self, id: Id, chat: Id) -> Lookup<&MessageView, Messages>;
    /// Inserts one Message at its `(id, seq)` cursor.
    fn push_message(&mut self, value: MessageView);
    /// Removes every loaded Message in the given Conversations.
    fn remove_messages_in_chats(&mut self, scopes: &HashSet<Id>, seq: Seq);

    /// Reads one File in a Conversation.
    fn file(&self, key: &HistoryKey) -> Lookup<&FileView, Files>;
    /// Reads one File in a Conversation without hiding an unloaded point read.
    fn file_of(&self, chat: Id, file: Id) -> Lookup<&FileView, Files> {
        match self.file(&(file, chat)) {
            Lookup::Loaded(view) if view.chat == chat => Lookup::Loaded(view),
            Lookup::Loaded(_) => Lookup::Absent,
            missing => missing,
        }
    }
    /// Stores one File at its `(id, chat)` key.
    fn push_file(&mut self, value: FileView);
    /// Removes one File and records its projection tombstone.
    fn remove_file(&mut self, key: &HistoryKey, seq: Seq) -> bool;
    /// Removes every loaded File in the given Conversations.
    fn remove_files_in_chats(&mut self, scopes: &HashSet<Id>, seq: Seq);

    /// Reads one Group Thread.
    fn group_thread(&self, group: Id, thread: Id) -> Lookup<&ThreadView, GroupThreads>;
    /// Reads one Group Thread for an in-place update.
    fn group_thread_mut(&mut self, group: Id, thread: Id) -> Lookup<&mut ThreadView, GroupThreads>;
    /// Records one Thread summary.
    fn insert_group_thread(&mut self, group: Id, thread: Id, value: ThreadView);
    /// Replaces one Group's thread map with an empty map.
    fn create_group_threads(&mut self, group: Id);
    /// Removes one Group's threads.
    fn remove_group_threads(&mut self, group: Id) -> bool;

    /// Reads one Page record after applying the batch read set.
    fn page(&self, id: &Id) -> Lookup<&PageRecord, Pages>;
    /// Reads one Page record for a point write or in-place update.
    fn page_mut(&mut self, id: &Id) -> Lookup<&mut PageRecord, Pages>;
    /// Inserts or replaces one Page record.
    fn insert_page(&mut self, id: Id, value: PageRecord) -> Option<PageRecord>;
    /// Removes one Page record.
    fn remove_page(&mut self, id: &Id) -> Option<PageRecord>;
    /// Removes one Page record the caller knows exists in the full collection.
    fn remove_page_known(&mut self, id: &Id);
    /// Removes Page records a cascade no longer keeps.
    fn retain_pages(&mut self, keep: impl FnMut(&Id, &PageRecord) -> bool);
    /// Iterates the loaded Page records and current in-batch writes.
    fn pages(&self) -> impl Iterator<Item = (&Id, &PageRecord)>;

    /// Reads one Page ACL after applying the batch read set.
    fn page_acl(&self, id: &Id) -> Lookup<&PageAcl, PageAcls>;
    /// Inserts or replaces one Page ACL.
    fn insert_page_acl(&mut self, id: Id, value: PageAcl) -> Option<PageAcl>;
    /// Removes one Page ACL.
    fn remove_page_acl(&mut self, id: &Id) -> Option<PageAcl>;
    /// Iterates the loaded Page ACLs and current in-batch writes.
    fn page_acl_entries(&self) -> impl Iterator<Item = (&Id, &PageAcl)>;

    /// Reads one Task after applying the batch read set.
    fn task(&self, id: &Id) -> Lookup<&TaskView, Tasks>;
    /// Reads one Task for a point write or in-place update.
    fn task_mut(&mut self, id: &Id) -> Lookup<&mut TaskView, Tasks>;
    /// Inserts or replaces one Task.
    fn insert_task(&mut self, id: Id, value: TaskView) -> Option<TaskView>;
    /// Removes Tasks a cascade no longer keeps.
    fn retain_tasks(&mut self, keep: impl FnMut(&Id, &TaskView) -> bool);
    /// Iterates the loaded Tasks and current in-batch writes in key order.
    fn tasks(&self) -> impl Iterator<Item = &TaskView>;

    /// Reads one terminal Run after applying the batch read set.
    fn terminal_run(&self, id: &Id) -> Lookup<&RunView, Runs>;
    /// Reads one terminal Run for an in-place update (`delivered`).
    fn terminal_run_mut(&mut self, id: &Id) -> Lookup<&mut RunView, Runs>;
    /// Inserts or replaces one terminal Run.
    fn insert_terminal_run(&mut self, id: Id, value: RunView) -> Option<RunView>;
    /// Removes one terminal Run.
    fn remove_terminal_run(&mut self, id: &Id) -> Option<RunView>;
    /// Removes terminal Runs a cascade no longer keeps.
    fn retain_terminal_runs(&mut self, keep: impl FnMut(&Id, &RunView) -> bool);
    /// Iterates the loaded terminal Runs and current in-batch writes.
    fn terminal_runs(&self) -> impl Iterator<Item = &RunView>;
    /// Returns a terminal Run without read-set gating.
    fn terminal_run_value(&self, id: &Id) -> Option<&RunView>;

    /// Reads one historical Question after applying the batch read set.
    fn question(&self, id: &Id) -> Lookup<&QuestionView, Questions>;
    /// Inserts or replaces one historical Question.
    fn insert_question(&mut self, id: Id, value: QuestionView) -> Option<QuestionView>;
    /// Removes one historical Question.
    fn remove_question(&mut self, id: &Id) -> Option<QuestionView>;
    /// Removes historical Questions a cascade no longer keeps.
    fn retain_questions(&mut self, keep: impl FnMut(&Id, &QuestionView) -> bool);
    /// Iterates the loaded historical Questions and current in-batch writes.
    fn questions(&self) -> impl Iterator<Item = &QuestionView>;
    /// Returns a historical Question without read-set gating.
    fn question_value(&self, id: &Id) -> Option<&QuestionView>;

    /// Records a terminal Run revived into Hot state for this event.
    fn note_revived_run(&mut self, run: Id);
    /// Takes the terminal Runs revived into Hot state for this event.
    fn take_revived_runs(&mut self) -> Vec<Id>;

    /// The Runs each cascade scope removes, when the batch loaded one.
    ///
    /// `None` means the caller reduced over a complete cold store and must scan
    /// its terminal Runs through [`Self::terminal_runs`]. `Some` means the
    /// projection named the exact Run IDs each scope removes.
    fn cascaded_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        None
    }

    /// The still-active Runs of each preloaded Bot scope's own Bot.
    fn cascaded_active_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        None
    }

    /// Returns whether a quiet check Run already owns one Standing Work occurrence.
    fn quiet_check_seen(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.terminal_runs().any(|run| {
            run.quiet
                && run.standing_work == Some(work)
                && run.standing_scheduled_at == Some(scheduled_at)
        })
    }

    /// Reads the Message at one Conversation cursor from the loaded snapshot.
    fn message_at(&self, chat: Id, seq: Seq) -> Result<Option<&MessageView>, HistoryError>;
}

/// Point-write log for one history collection inside an event batch.
#[derive(Clone, Debug, PartialEq)]
struct LogWrites<T: HistoryEntity> {
    changes: BTreeMap<T::Key, HistoryChange<T>>,
    projection: BTreeMap<Id, HistoryProjectionChange<T>>,
}

impl<T: HistoryEntity> Default for LogWrites<T> {
    fn default() -> Self {
        Self {
            changes: BTreeMap::new(),
            projection: BTreeMap::new(),
        }
    }
}

impl<T: HistoryEntity> LogWrites<T> {
    fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.projection.is_empty()
    }

    fn push(&mut self, value: T) {
        let id = value.history_id();
        let seq = value.history_order().0;
        self.record_projection(id, seq, Some(value.clone()));
        let key = value.history_key();
        let change = match self.changes.get(&key) {
            Some(HistoryChange::Upsert(_)) => HistoryChange::Upsert(value),
            Some(HistoryChange::Recreate(_) | HistoryChange::Delete) => {
                HistoryChange::Recreate(value)
            }
            None => HistoryChange::Upsert(value),
        };
        self.changes.insert(key, change);
    }

    fn remove_key(&mut self, key: &T::Key, seq: Seq, base: &HistoryLog<T>) -> bool {
        let id = match self.changes.get(key) {
            Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) => {
                Some(value.history_id())
            }
            Some(HistoryChange::Delete) => None,
            None => base.get_keyed(key).map(HistoryEntity::history_id),
        };
        let Some(id) = id else {
            return false;
        };
        self.record_projection(id, seq, None);
        if base.get_keyed(key).is_some() {
            self.changes.insert(*key, HistoryChange::Delete);
        } else {
            self.changes.remove(key);
        }
        true
    }

    fn remove_scopes(&mut self, scopes: &HashSet<Id>, seq: Seq, base: &HistoryLog<T>) {
        let mut keys = BTreeSet::new();
        for scope in scopes {
            for key in base.keys_in_scope(scope) {
                if matches!(self.changes.get(&key), Some(HistoryChange::Delete)) {
                    continue;
                }
                keys.insert(key);
            }
        }
        for (key, change) in &self.changes {
            let (HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) = change else {
                continue;
            };
            if scopes.contains(&value.history_scope()) {
                keys.insert(*key);
            }
        }
        for key in keys {
            let id = self
                .changes
                .get(&key)
                .and_then(|change| match change {
                    HistoryChange::Upsert(value) | HistoryChange::Recreate(value) => {
                        Some(value.history_id())
                    }
                    HistoryChange::Delete => None,
                })
                .or_else(|| base.get_keyed(&key).map(HistoryEntity::history_id))
                .expect("a scoped key names a live entity");
            self.record_projection(id, seq, None);
            if base.get_keyed(&key).is_some() {
                self.changes.insert(key, HistoryChange::Delete);
            } else {
                self.changes.remove(&key);
            }
        }
    }

    fn into_delta(self) -> HistoryDelta<T> {
        HistoryDelta {
            changes: self.changes,
            projection: self.projection,
        }
    }

    fn record_projection(&mut self, id: Id, seq: Seq, value: Option<T>) {
        if self.projection.get(&id).is_none_or(|old| seq >= old.seq) {
            self.projection
                .insert(id, HistoryProjectionChange { seq, value });
        }
    }
}

/// Nested Group Thread writes with base-thread replacement and deletion.
#[derive(Clone, Debug, PartialEq)]
enum GroupDelta<V> {
    Replace {
        threads: HashMap<Id, V>,
        touched: HashMap<Id, Seq>,
        seq: Seq,
    },
    Delete {
        seq: Seq,
    },
}

/// Point writes for Group Threads inside an event batch.
#[derive(Clone, Debug, Default, PartialEq)]
struct GroupWrites {
    changes: HashMap<(Id, Id), Change<ThreadView>>,
    groups: HashMap<Id, GroupDelta<ThreadView>>,
}

impl GroupWrites {
    fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.groups.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ColdWrites {
    memories: HashMap<Id, Change<MemoryView>>,
    vault_requests: HashMap<Id, Change<VaultRequestView>>,
    vault_uses: HashMap<(Id, Id), (bool, Seq)>,
    approvals: HashMap<Id, Change<ApprovalView>>,
    compactions: HashMap<(Id, Option<Id>, Id), Change<CompactionView>>,
    standing_firings: HashMap<Id, Change<Vec<StandingWorkFireView>>>,
    messages: LogWrites<MessageView>,
    files: LogWrites<FileView>,
    group_threads: GroupWrites,
    pages: HashMap<Id, Change<PageRecord>>,
    page_acls: HashMap<Id, Change<PageAcl>>,
    tasks: HashMap<Id, Change<TaskView>>,
    terminal_runs: HashMap<Id, Change<RunView>>,
    questions: HashMap<Id, Change<QuestionView>>,
    revived: BTreeSet<Id>,
}

/// One batch's cold overlay over an immutable projection snapshot.
///
/// Point reads observe earlier events in the same batch and roll back on a
/// rejected event. [`Self::into_delta`] exports the coalesced changes for
/// routing and projection planning.
#[derive(Clone, Debug)]
pub struct ColdStore {
    base: Arc<ColdSnapshot>,
    read_set: ReadSet,
    writes: ColdWrites,
    current_seq: Seq,
    checkpoint: Option<Box<ColdStore>>,
    preloaded: bool,
}

impl PartialEq for ColdStore {
    fn eq(&self, other: &Self) -> bool {
        self.base == other.base
            && self.read_set == other.read_set
            && self.writes == other.writes
            && self.preloaded == other.preloaded
    }
}

impl ColdStore {
    /// Builds an overlay over a projection snapshot with its point-read set.
    #[must_use]
    pub fn from_snapshot(snapshot: ColdSnapshot, read_set: ReadSet) -> Self {
        Self {
            base: Arc::new(snapshot),
            read_set,
            writes: ColdWrites::default(),
            current_seq: Seq::ZERO,
            checkpoint: None,
            preloaded: false,
        }
    }

    /// Builds an overlay over a projection snapshot read for a commit batch.
    ///
    /// A batch whose reducer removes a Group records the Group's thread-scope
    /// delete even when the snapshot loaded no Thread rows, because the SQL
    /// predicate removes the rows the snapshot did not name.
    #[must_use]
    pub fn from_preloaded_snapshot(snapshot: ColdSnapshot, read_set: ReadSet) -> Self {
        Self {
            preloaded: true,
            ..Self::from_snapshot(snapshot, read_set)
        }
    }

    /// Builds the complete replay oracle: every point read is allowed and
    /// every absent key is genuinely absent until an event writes it.
    #[must_use]
    pub fn complete() -> Self {
        Self {
            base: Arc::new(ColdSnapshot::default()),
            read_set: ReadSet::all(),
            writes: ColdWrites::default(),
            current_seq: Seq::ZERO,
            checkpoint: None,
            preloaded: false,
        }
    }

    /// Returns a shared handle to the immutable snapshot this overlay reads.
    #[must_use]
    pub(crate) fn base_arc(&self) -> Arc<ColdSnapshot> {
        Arc::clone(&self.base)
    }

    /// Copies the current base and writes into one materialized snapshot.
    #[must_use]
    pub fn snapshot(&self) -> ColdSnapshot {
        let mut snapshot = (*self.base).clone();
        self.writes_as_delta().apply_to(&mut snapshot);
        snapshot
    }

    /// Returns a value from the base snapshot or pending writes without read-set
    /// gating. Callers use this for complete replay accessors and tests.
    #[must_use]
    pub fn memory_value(&self, id: &Id) -> Option<&MemoryView> {
        match self.writes.memories.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.memories.get(id),
        }
    }

    /// Returns a Vault request from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn vault_request_value(&self, id: &Id) -> Option<&VaultRequestView> {
        match self.writes.vault_requests.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.vault_requests.get(id),
        }
    }

    /// Returns an Approval from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn approval_value(&self, id: &Id) -> Option<&ApprovalView> {
        match self.writes.approvals.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.approvals.get(id),
        }
    }

    /// Returns a Compaction boundary from the base snapshot or pending writes
    /// without read-set gating.
    #[must_use]
    pub fn compaction_value(&self, key: &(Id, Option<Id>, Id)) -> Option<&CompactionView> {
        match self.writes.compactions.get(key) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.compactions.get(key),
        }
    }

    /// Returns a Standing Work firing history from the base snapshot or pending
    /// writes without read-set gating.
    #[must_use]
    pub fn standing_firing_history(&self, work: &Id) -> Option<&Vec<StandingWorkFireView>> {
        match self.writes.standing_firings.get(work) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.standing_firings.get(work),
        }
    }

    /// Returns the earliest Message with one ID in one Conversation from the
    /// base snapshot or pending writes without read-set gating.
    #[must_use]
    pub fn message_value(&self, id: Id, chat: Id) -> Option<&MessageView> {
        let changes = &self.writes.messages.changes;
        let base = &self.base.messages;
        let mut best: Option<(HistoryOrder, &MessageView)> = None;
        if let Some(orders) = base.by_id.get(&(id, chat)) {
            for order in orders {
                let key = base.by_order[order];
                match changes.get(&key) {
                    Some(HistoryChange::Delete) => continue,
                    Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) => {
                        best = Some((*order, value));
                        break;
                    }
                    None => {
                        best = Some((*order, &base.by_key[&key].value));
                        break;
                    }
                }
            }
        }
        for change in changes.values() {
            let (HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) = change else {
                continue;
            };
            if value.id != id || value.chat != chat {
                continue;
            }
            let order = value.history_order();
            if best.is_none_or(|(known, _)| order < known) {
                best = Some((order, value));
            }
        }
        best.map(|(_, value)| value)
    }

    /// Returns one File in a Conversation from the base snapshot or pending
    /// writes without read-set gating.
    #[must_use]
    pub fn file_value(&self, chat: Id, file: Id) -> Option<&FileView> {
        let key = (file, chat);
        match self.writes.files.changes.get(&key) {
            Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) => Some(value),
            Some(HistoryChange::Delete) => None,
            None => self.base.files.get_keyed(&key),
        }
    }

    /// Returns one Group Thread from the base snapshot or pending writes
    /// without read-set gating.
    #[must_use]
    pub fn thread_value(&self, group: Id, thread: Id) -> Option<&ThreadView> {
        match self.writes.group_threads.groups.get(&group) {
            Some(GroupDelta::Delete { .. }) => None,
            Some(GroupDelta::Replace { threads, .. }) => threads.get(&thread),
            None => match self.writes.group_threads.changes.get(&(group, thread)) {
                Some(Change::Upsert(touch)) => Some(&touch.value),
                Some(Change::Delete { .. } | Change::Evict(_)) => None,
                None => self
                    .base
                    .group_threads
                    .get(&group)
                    .and_then(|threads| threads.get(&thread)),
            },
        }
    }

    /// Returns one Page record from the base snapshot or pending writes
    /// without read-set gating.
    #[must_use]
    pub fn page_value(&self, id: &Id) -> Option<&PageRecord> {
        match self.writes.pages.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.pages.get(id),
        }
    }

    /// Returns one Page ACL from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn page_acl_value(&self, id: &Id) -> Option<&PageAcl> {
        match self.writes.page_acls.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.page_acls.get(id),
        }
    }

    /// Returns one Task from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn task_value(&self, id: &Id) -> Option<&TaskView> {
        match self.writes.tasks.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.tasks.get(id),
        }
    }

    /// Returns one terminal Run from the base snapshot or pending writes
    /// without read-set gating.
    #[must_use]
    pub fn terminal_run_value(&self, id: &Id) -> Option<&RunView> {
        match self.writes.terminal_runs.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.terminal_runs.get(id),
        }
    }

    /// Iterates the loaded terminal Runs and current in-batch writes.
    pub fn terminal_runs_iter(&self) -> impl Iterator<Item = &RunView> {
        let writes = &self.writes.terminal_runs;
        self.base
            .terminal_runs
            .iter()
            .filter(move |(id, _)| !writes.contains_key(id))
            .map(|(_, value)| value)
            .chain(writes.values().filter_map(|change| match change {
                Change::Upsert(touch) => Some(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => None,
            }))
    }

    /// Returns one historical Question from the base snapshot or pending
    /// writes without read-set gating.
    #[must_use]
    pub fn question_value(&self, id: &Id) -> Option<&QuestionView> {
        match self.writes.questions.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.questions.get(id),
        }
    }

    /// Iterates the loaded historical Questions and current in-batch writes.
    pub fn questions_iter(&self) -> impl Iterator<Item = &QuestionView> {
        let writes = &self.writes.questions;
        self.base
            .questions
            .iter()
            .filter(move |(id, _)| !writes.contains_key(id))
            .map(|(_, value)| value)
            .chain(writes.values().filter_map(|change| match change {
                Change::Upsert(touch) => Some(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => None,
            }))
    }

    /// Iterates the loaded Page records and current in-batch writes.
    pub fn pages_iter(&self) -> impl Iterator<Item = (&Id, &PageRecord)> {
        let writes = &self.writes.pages;
        self.base
            .pages
            .iter()
            .filter(move |(id, _)| !writes.contains_key(*id))
            .chain(writes.iter().filter_map(|(id, change)| match change {
                Change::Upsert(touch) => Some((id, &touch.value)),
                Change::Delete { .. } | Change::Evict(_) => None,
            }))
    }

    /// Iterates the loaded Page ACLs and current in-batch writes.
    pub fn page_acls_iter(&self) -> impl Iterator<Item = (&Id, &PageAcl)> {
        let writes = &self.writes.page_acls;
        self.base
            .page_acls
            .iter()
            .filter(move |(id, _)| !writes.contains_key(*id))
            .chain(writes.iter().filter_map(|(id, change)| match change {
                Change::Upsert(touch) => Some((id, &touch.value)),
                Change::Delete { .. } | Change::Evict(_) => None,
            }))
    }

    /// Returns every loaded or same-batch Task in Task identifier order.
    #[must_use]
    pub fn task_values(&self) -> Vec<&TaskView> {
        let mut entries: Vec<(Id, &TaskView)> = self
            .base
            .tasks
            .iter()
            .filter(|(id, _)| !self.writes.tasks.contains_key(*id))
            .map(|(id, view)| (*id, view))
            .collect();
        entries.extend(
            self.writes
                .tasks
                .iter()
                .filter_map(|(id, change)| match change {
                    Change::Upsert(touch) => Some((*id, &touch.value)),
                    Change::Delete { .. } | Change::Evict(_) => None,
                }),
        );
        entries.sort_by_key(|(id, _)| *id);
        entries.into_iter().map(|(_, view)| view).collect()
    }

    /// Returns every Message from the base snapshot and pending writes in
    /// cursor order.
    #[must_use]
    pub fn message_values(&self) -> Vec<&MessageView> {
        let writes = &self.writes.messages.changes;
        let mut values: Vec<&MessageView> = self
            .base
            .messages
            .iter()
            .filter(|message| !writes.contains_key(&message.history_key()))
            .collect();
        values.extend(writes.values().filter_map(|change| match change {
            HistoryChange::Upsert(value) | HistoryChange::Recreate(value) => Some(value),
            HistoryChange::Delete => None,
        }));
        values.sort_by_key(|message| message.history_order());
        values
    }

    /// Returns every File from the base snapshot and pending writes in cursor
    /// order.
    #[must_use]
    pub fn file_values(&self) -> Vec<&FileView> {
        let writes = &self.writes.files.changes;
        let mut values: Vec<&FileView> = self
            .base
            .files
            .iter()
            .filter(|file| !writes.contains_key(&file.history_key()))
            .collect();
        values.extend(writes.values().filter_map(|change| match change {
            HistoryChange::Upsert(value) | HistoryChange::Recreate(value) => Some(value),
            HistoryChange::Delete => None,
        }));
        values.sort_by_key(|file| file.history_order());
        values
    }

    /// Returns a Chat's Messages after a cursor, marking the compaction
    /// boundary a caller resolved from the cold store.
    #[must_use]
    pub fn messages_of_with_boundary(
        &self,
        chat: Id,
        from: Option<Seq>,
        boundary: Option<&CompactionView>,
    ) -> Vec<MessageView> {
        let after = from.unwrap_or(Seq::ZERO);
        self.message_values()
            .into_iter()
            .filter(|message| message.chat == chat && message.seq > after)
            .map(|message| {
                let at_boundary = boundary.is_some_and(|view| view.up_to_seq == message.seq);
                MessageView {
                    compacted: Some(at_boundary),
                    compacted_summary: boundary
                        .filter(|_| at_boundary)
                        .map(|view| view.summary.clone()),
                    ..message.clone()
                }
            })
            .collect()
    }

    /// Builds the Model history for a Chat, oldest first.
    #[must_use]
    pub fn history(&self, chat: Id) -> Vec<(neha::record::Author, String)> {
        self.message_values()
            .into_iter()
            .filter(|message| message.chat == chat)
            .filter(|message| super::speaks_to_the_model(message))
            .map(|message| (message.author, self.model_text(message)))
            .collect()
    }

    /// Builds the Model history for a Chat between two cursors.
    #[must_use]
    pub fn history_between(
        &self,
        chat: Id,
        after: Seq,
        until: Seq,
    ) -> Vec<(neha::record::Author, String)> {
        self.message_values()
            .into_iter()
            .filter(|message| message.chat == chat && message.seq > after && message.seq <= until)
            .filter(|message| super::speaks_to_the_model(message))
            .map(|message| (message.author, self.model_text(message)))
            .collect()
    }

    /// Returns what the Model reads for one Message.
    #[must_use]
    pub fn model_text(&self, message: &MessageView) -> String {
        let mut text = self.message_text(message.chat, &message.text, &message.file_ids());
        text.push_str(&super::app_context_prompt(&message.app_context));
        text
    }

    /// Renders Message text and its Files from the same Conversation.
    #[must_use]
    pub fn message_text(&self, chat: Id, text: &str, file_ids: &[Id]) -> String {
        super::chats::format_message_text(
            text,
            file_ids
                .iter()
                .filter_map(|file| self.file_value(chat, *file)),
        )
    }

    /// Returns a Chat's Files after a cursor.
    #[must_use]
    pub fn files_of(&self, chat: Id, from: Option<Seq>) -> Vec<&FileView> {
        let after = from.unwrap_or(Seq::ZERO);
        self.file_values()
            .into_iter()
            .filter(|file| file.chat == chat && file.seq > after)
            .collect()
    }

    /// Returns one Group's Threads, most recently active first.
    #[must_use]
    pub fn thread_values(&self, group: Id) -> Vec<ThreadView> {
        let snapshot = self.snapshot();
        let Some(threads) = snapshot.group_threads.get(&group) else {
            return Vec::new();
        };
        let mut threads = threads.values().cloned().collect::<Vec<_>>();
        threads.sort_by(|left, right| {
            right
                .last_activity_seq
                .cmp(&left.last_activity_seq)
                .then_with(|| right.id.cmp(&left.id))
        });
        threads
    }

    /// Iterates the loaded Memory entries and current in-batch writes.
    pub fn memories_iter(&self) -> impl Iterator<Item = &MemoryView> {
        let writes = &self.writes.memories;
        self.base
            .memories
            .iter()
            .filter(move |(id, _)| !writes.contains_key(*id))
            .map(|(_, value)| value)
            .chain(writes.values().filter_map(|change| match change {
                Change::Upsert(touch) => Some(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => None,
            }))
    }

    /// Iterates the loaded Vault requests and current in-batch writes.
    pub fn vault_requests_iter(&self) -> impl Iterator<Item = &VaultRequestView> {
        let writes = &self.writes.vault_requests;
        self.base
            .vault_requests
            .iter()
            .filter(move |(id, _)| !writes.contains_key(*id))
            .map(|(_, value)| value)
            .chain(writes.values().filter_map(|change| match change {
                Change::Upsert(touch) => Some(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => None,
            }))
    }

    /// Iterates the loaded Approval cards and current in-batch writes.
    pub fn approvals_iter(&self) -> impl Iterator<Item = &ApprovalView> {
        let writes = &self.writes.approvals;
        self.base
            .approvals
            .iter()
            .filter(move |(id, _)| !writes.contains_key(*id))
            .map(|(_, value)| value)
            .chain(writes.values().filter_map(|change| match change {
                Change::Upsert(touch) => Some(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => None,
            }))
    }

    /// Iterates the loaded Compaction boundaries and current in-batch writes.
    pub fn compactions_iter(
        &self,
    ) -> impl Iterator<Item = (&(Id, Option<Id>, Id), &CompactionView)> {
        let writes = &self.writes.compactions;
        self.base
            .compactions
            .iter()
            .filter(move |(key, _)| !writes.contains_key(*key))
            .chain(writes.iter().filter_map(|(key, change)| match change {
                Change::Upsert(touch) => Some((key, &touch.value)),
                Change::Delete { .. } | Change::Evict(_) => None,
            }))
    }

    /// Iterates the loaded firing histories and current in-batch writes.
    pub fn standing_firings_iter(&self) -> impl Iterator<Item = (&Id, &Vec<StandingWorkFireView>)> {
        let writes = &self.writes.standing_firings;
        self.base
            .standing_firings
            .iter()
            .filter(move |(work, _)| !writes.contains_key(*work))
            .chain(writes.iter().filter_map(|(work, change)| match change {
                Change::Upsert(touch) => Some((work, &touch.value)),
                Change::Delete { .. } | Change::Evict(_) => None,
            }))
    }

    /// Iterates the loaded Vault uses and current in-batch writes.
    pub fn vault_uses_iter(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        self.base
            .vault_uses
            .iter()
            .filter(move |key| !self.writes.vault_uses.contains_key(*key))
            .copied()
            .chain(
                self.writes
                    .vault_uses
                    .iter()
                    .filter_map(|(key, (inserted, _))| inserted.then_some(*key)),
            )
    }

    /// Consumes the overlay and exports one coalesced delta.
    #[must_use]
    pub fn into_delta(self) -> ColdDelta {
        self.writes_as_delta()
    }

    fn writes_as_delta(&self) -> ColdDelta {
        ColdDelta {
            memories: map_delta(&self.writes.memories),
            vault_requests: map_delta(&self.writes.vault_requests),
            approvals: map_delta(&self.writes.approvals),
            compactions: map_delta(&self.writes.compactions),
            standing_firings: map_delta(&self.writes.standing_firings),
            messages: HistoryDelta {
                changes: self.writes.messages.changes.clone(),
                projection: self.writes.messages.projection.clone(),
            },
            files: HistoryDelta {
                changes: self.writes.files.changes.clone(),
                projection: self.writes.files.projection.clone(),
            },
            group_threads: self.group_threads_delta(),
            pages: map_delta(&self.writes.pages),
            page_acls: map_delta(&self.writes.page_acls),
            tasks: map_delta(&self.writes.tasks),
            terminal_runs: map_delta(&self.writes.terminal_runs),
            questions: map_delta(&self.writes.questions),
            vault_uses: SetDelta {
                changes: {
                    let mut changes: Vec<((Id, Id), bool, Seq)> = self
                        .writes
                        .vault_uses
                        .iter()
                        .map(|(key, (inserted, seq))| (*key, *inserted, *seq))
                        .collect();
                    changes.sort_by_key(|(key, _, _)| *key);
                    changes
                },
            },
        }
    }

    fn group_threads_delta(&self) -> GroupThreadsDelta {
        let mut group_ids = self
            .writes
            .group_threads
            .groups
            .keys()
            .copied()
            .collect::<Vec<_>>();
        group_ids.sort_unstable();
        let mut group_changes = Vec::with_capacity(group_ids.len());
        let mut thread_changes = self
            .writes
            .group_threads
            .changes
            .iter()
            .map(|(key, change)| (*key, change.clone()))
            .collect::<Vec<_>>();
        for group in group_ids {
            match self
                .writes
                .group_threads
                .groups
                .get(&group)
                .expect("a listed group exists")
            {
                GroupDelta::Delete { seq } => {
                    thread_changes.retain(|(known, _)| known.0 != group);
                    if self.base.group_threads.contains_key(&group) || self.preloaded {
                        group_changes
                            .push((group, super::overlay::GroupChange::Delete { seq: *seq }));
                    }
                }
                GroupDelta::Replace {
                    threads,
                    touched,
                    seq,
                } => {
                    let mut removed = self
                        .base
                        .group_threads
                        .get(&group)
                        .into_iter()
                        .flat_map(|threads| threads.keys())
                        .copied()
                        .filter(|thread| !threads.contains_key(thread))
                        .collect::<Vec<_>>();
                    removed.sort_unstable();
                    group_changes.push((
                        group,
                        super::overlay::GroupChange::Replace { seq: *seq, removed },
                    ));
                    for (thread, value) in threads {
                        thread_changes.push((
                            (group, *thread),
                            Change::Upsert(Touch {
                                value: value.clone(),
                                seq: touched.get(thread).copied().unwrap_or(*seq),
                            }),
                        ));
                    }
                }
            }
        }
        thread_changes.sort_by_key(|((group, thread), _)| (*group, *thread));
        GroupThreadsDelta {
            threads: thread_changes,
            groups: group_changes,
        }
    }

    /// Folds this overlay's pending writes into its mutable base snapshot.
    ///
    /// Complete replay states flush after each applied event so their delta
    /// does not grow across the record and checkpoint clones stay small.
    fn flush_writes(&mut self) {
        if self.writes.memories.is_empty()
            && self.writes.vault_requests.is_empty()
            && self.writes.vault_uses.is_empty()
            && self.writes.approvals.is_empty()
            && self.writes.compactions.is_empty()
            && self.writes.standing_firings.is_empty()
            && self.writes.messages.is_empty()
            && self.writes.files.is_empty()
            && self.writes.group_threads.is_empty()
            && self.writes.pages.is_empty()
            && self.writes.page_acls.is_empty()
            && self.writes.tasks.is_empty()
            && self.writes.terminal_runs.is_empty()
            && self.writes.questions.is_empty()
        {
            return;
        }
        let group_delta = self.group_threads_delta();
        let writes = std::mem::take(&mut self.writes);
        let delta = ColdDelta {
            memories: map_delta(&writes.memories),
            vault_requests: map_delta(&writes.vault_requests),
            approvals: map_delta(&writes.approvals),
            compactions: map_delta(&writes.compactions),
            standing_firings: map_delta(&writes.standing_firings),
            messages: writes.messages.into_delta(),
            files: writes.files.into_delta(),
            group_threads: group_delta,
            pages: map_delta(&writes.pages),
            page_acls: map_delta(&writes.page_acls),
            tasks: map_delta(&writes.tasks),
            terminal_runs: map_delta(&writes.terminal_runs),
            questions: map_delta(&writes.questions),
            vault_uses: SetDelta {
                changes: writes
                    .vault_uses
                    .into_iter()
                    .map(|(key, (inserted, seq))| (key, inserted, seq))
                    .collect(),
            },
        };
        let base = Arc::make_mut(&mut self.base);
        delta.apply_to(base);
    }

    fn set_watermark(&mut self, watermark: Seq) {
        Arc::make_mut(&mut self.base).watermark = watermark;
    }
}

fn map_delta<K: Ord + Copy, V: Clone>(changes: &HashMap<K, Change<V>>) -> MapDelta<K, V> {
    let mut changes: Vec<(K, Change<V>)> = changes
        .iter()
        .map(|(key, change)| (*key, change.clone()))
        .collect();
    changes.sort_by_key(|(key, _)| *key);
    MapDelta { changes }
}

impl ColdAccess for ColdStore {
    fn begin_event(&mut self, seq: Seq) {
        self.writes.revived.clear();
        self.checkpoint = Some(Box::new(self.clone()));
        self.current_seq = seq;
    }

    fn commit_event(&mut self) {
        self.writes.revived.clear();
        self.checkpoint = None;
    }

    fn rollback_event(&mut self) {
        if let Some(previous) = self.checkpoint.take() {
            *self = *previous;
        }
    }

    fn memory(&self, id: &Id) -> Lookup<&MemoryView, Memories> {
        if let Some(change) = self.writes.memories.get(id) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<Memories>(id) {
            return Lookup::NotLoaded(EntityKey { key: *id });
        }
        self.base
            .memories
            .get(id)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn memory_mut(&mut self, id: &Id) -> Lookup<&mut MemoryView, Memories> {
        if !self.writes.memories.contains_key(id) {
            if !self.read_set.contains::<Memories>(id) {
                return Lookup::NotLoaded(EntityKey { key: *id });
            }
            if let Some(value) = self.base.memories.get(id).cloned() {
                self.writes.memories.insert(
                    *id,
                    Change::Upsert(Touch {
                        value,
                        seq: self.current_seq,
                    }),
                );
            }
        }
        match self.writes.memories.get_mut(id) {
            Some(Change::Upsert(touch)) => {
                touch.seq = self.current_seq;
                Lookup::Loaded(&mut touch.value)
            }
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn insert_memory(&mut self, id: Id, value: MemoryView) -> Option<MemoryView> {
        let previous = match self.writes.memories.get(&id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.memories.get(&id).cloned(),
        };
        self.writes.memories.insert(
            id,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
        previous
    }

    fn remove_memory(&mut self, id: &Id) -> Option<MemoryView> {
        let previous = match self.writes.memories.get(id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.memories.get(id).cloned(),
        };
        if self.base.memories.contains_key(id) {
            self.writes.memories.insert(
                *id,
                Change::Delete {
                    seq: self.current_seq,
                },
            );
        } else {
            self.writes.memories.remove(id);
        }
        previous
    }

    fn retain_memories(&mut self, mut keep: impl FnMut(&Id, &MemoryView) -> bool) {
        let removed: Vec<Id> = self
            .memories_iter()
            .filter(|entry| !keep(&entry.memory, entry))
            .map(|entry| entry.memory)
            .collect();
        for id in removed {
            self.remove_memory(&id);
        }
    }

    fn memories(&self) -> impl Iterator<Item = &MemoryView> {
        self.memories_iter()
    }

    fn vault_request(&self, id: &Id) -> Lookup<&VaultRequestView, VaultRequests> {
        if let Some(change) = self.writes.vault_requests.get(id) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<VaultRequests>(id) {
            return Lookup::NotLoaded(EntityKey { key: *id });
        }
        self.base
            .vault_requests
            .get(id)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn vault_request_mut(&mut self, id: &Id) -> Lookup<&mut VaultRequestView, VaultRequests> {
        if !self.writes.vault_requests.contains_key(id) {
            if !self.read_set.contains::<VaultRequests>(id) {
                return Lookup::NotLoaded(EntityKey { key: *id });
            }
            if let Some(value) = self.base.vault_requests.get(id).cloned() {
                self.writes.vault_requests.insert(
                    *id,
                    Change::Upsert(Touch {
                        value,
                        seq: self.current_seq,
                    }),
                );
            }
        }
        match self.writes.vault_requests.get_mut(id) {
            Some(Change::Upsert(touch)) => {
                touch.seq = self.current_seq;
                Lookup::Loaded(&mut touch.value)
            }
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn insert_vault_request(
        &mut self,
        id: Id,
        value: VaultRequestView,
    ) -> Option<VaultRequestView> {
        let previous = match self.writes.vault_requests.get(&id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.vault_requests.get(&id).cloned(),
        };
        self.writes.vault_requests.insert(
            id,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
        previous
    }

    fn retain_vault_requests(&mut self, mut keep: impl FnMut(&Id, &VaultRequestView) -> bool) {
        let removed: Vec<Id> = self
            .vault_requests_iter()
            .filter(|request| !keep(&request.request, request))
            .map(|request| request.request)
            .collect();
        for id in removed {
            if self.base.vault_requests.contains_key(&id) {
                self.writes.vault_requests.insert(
                    id,
                    Change::Delete {
                        seq: self.current_seq,
                    },
                );
            } else {
                self.writes.vault_requests.remove(&id);
            }
        }
    }

    fn vault_requests(&self) -> impl Iterator<Item = &VaultRequestView> {
        self.vault_requests_iter()
    }

    fn insert_vault_use(&mut self, entry: Id, computer: Id) {
        self.writes
            .vault_uses
            .insert((entry, computer), (true, self.current_seq));
    }

    fn vault_use_seen(&self, entry: Id, computer: Id) -> bool {
        match self.writes.vault_uses.get(&(entry, computer)) {
            Some((inserted, _)) => *inserted,
            None => self.base.vault_uses.contains(&(entry, computer)),
        }
    }

    fn approval(&self, id: &Id) -> Lookup<&ApprovalView, Approvals> {
        if let Some(change) = self.writes.approvals.get(id) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<Approvals>(id) {
            return Lookup::NotLoaded(EntityKey { key: *id });
        }
        self.base
            .approvals
            .get(id)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn approval_mut(&mut self, id: &Id) -> Lookup<&mut ApprovalView, Approvals> {
        if !self.writes.approvals.contains_key(id) {
            if !self.read_set.contains::<Approvals>(id) {
                return Lookup::NotLoaded(EntityKey { key: *id });
            }
            if let Some(value) = self.base.approvals.get(id).cloned() {
                self.writes.approvals.insert(
                    *id,
                    Change::Upsert(Touch {
                        value,
                        seq: self.current_seq,
                    }),
                );
            }
        }
        match self.writes.approvals.get_mut(id) {
            Some(Change::Upsert(touch)) => {
                touch.seq = self.current_seq;
                Lookup::Loaded(&mut touch.value)
            }
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn push_approval(&mut self, value: ApprovalView) {
        self.writes.approvals.insert(
            value.approval,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
    }

    fn remove_approval(&mut self, id: &Id) -> Option<ApprovalView> {
        let previous = match self.writes.approvals.get(id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.approvals.get(id).cloned(),
        };
        if self.base.approvals.contains_key(id) {
            self.writes.approvals.insert(
                *id,
                Change::Delete {
                    seq: self.current_seq,
                },
            );
        } else {
            self.writes.approvals.remove(id);
        }
        previous
    }

    fn retain_approvals(&mut self, mut keep: impl FnMut(&Id, &ApprovalView) -> bool) {
        let removed: Vec<Id> = self
            .approvals_iter()
            .filter(|view| !keep(&view.approval, view))
            .map(|view| view.approval)
            .collect();
        for id in removed {
            self.remove_approval(&id);
        }
    }

    fn approvals(&self) -> impl Iterator<Item = &ApprovalView> {
        self.approvals_iter()
    }

    fn approval_value(&self, id: &Id) -> Option<&ApprovalView> {
        ColdStore::approval_value(self, id)
    }

    fn compaction(&self, key: &(Id, Option<Id>, Id)) -> Lookup<&CompactionView, Compactions> {
        if let Some(change) = self.writes.compactions.get(key) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<Compactions>(key) {
            return Lookup::NotLoaded(EntityKey { key: *key });
        }
        self.base
            .compactions
            .get(key)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn insert_compaction(
        &mut self,
        key: (Id, Option<Id>, Id),
        value: CompactionView,
    ) -> Option<CompactionView> {
        let previous = match self.writes.compactions.get(&key) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.compactions.get(&key).cloned(),
        };
        self.writes.compactions.insert(
            key,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
        previous
    }

    fn retain_compactions(
        &mut self,
        mut keep: impl FnMut(&(Id, Option<Id>, Id), &CompactionView) -> bool,
    ) {
        let removed: Vec<(Id, Option<Id>, Id)> = self
            .compactions_iter()
            .filter(|(key, view)| !keep(key, view))
            .map(|(key, _)| *key)
            .collect();
        for key in removed {
            if self.base.compactions.contains_key(&key) {
                self.writes.compactions.insert(
                    key,
                    Change::Delete {
                        seq: self.current_seq,
                    },
                );
            } else {
                self.writes.compactions.remove(&key);
            }
        }
    }

    fn compactions(&self) -> impl Iterator<Item = (&(Id, Option<Id>, Id), &CompactionView)> {
        self.compactions_iter()
    }

    fn compaction_value(&self, key: &(Id, Option<Id>, Id)) -> Option<&CompactionView> {
        ColdStore::compaction_value(self, key)
    }

    fn standing_firing(&self, work: &Id) -> Lookup<&Vec<StandingWorkFireView>, StandingFirings> {
        if let Some(change) = self.writes.standing_firings.get(work) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<StandingFirings>(work) {
            return Lookup::NotLoaded(EntityKey { key: *work });
        }
        self.base
            .standing_firings
            .get(work)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn standing_firing_mut(
        &mut self,
        work: &Id,
    ) -> Lookup<&mut Vec<StandingWorkFireView>, StandingFirings> {
        if !self.writes.standing_firings.contains_key(work) {
            if !self.read_set.contains::<StandingFirings>(work) {
                return Lookup::NotLoaded(EntityKey { key: *work });
            }
            if let Some(value) = self.base.standing_firings.get(work).cloned() {
                self.writes.standing_firings.insert(
                    *work,
                    Change::Upsert(Touch {
                        value,
                        seq: self.current_seq,
                    }),
                );
            }
        }
        match self.writes.standing_firings.get_mut(work) {
            Some(Change::Upsert(touch)) => {
                touch.seq = self.current_seq;
                Lookup::Loaded(&mut touch.value)
            }
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn standing_firing_entry(
        &mut self,
        work: &Id,
    ) -> Lookup<&mut Vec<StandingWorkFireView>, StandingFirings> {
        if matches!(
            self.writes.standing_firings.get(work),
            Some(Change::Delete { .. } | Change::Evict(_))
        ) {
            self.writes.standing_firings.insert(
                *work,
                Change::Upsert(Touch {
                    value: Vec::new(),
                    seq: self.current_seq,
                }),
            );
        }
        if !self.writes.standing_firings.contains_key(work) {
            if !self.read_set.contains::<StandingFirings>(work) {
                return Lookup::NotLoaded(EntityKey { key: *work });
            }
            let value = self
                .base
                .standing_firings
                .get(work)
                .cloned()
                .unwrap_or_default();
            self.writes.standing_firings.insert(
                *work,
                Change::Upsert(Touch {
                    value,
                    seq: self.current_seq,
                }),
            );
        } else if let Some(Change::Upsert(touch)) = self.writes.standing_firings.get_mut(work) {
            touch.seq = self.current_seq;
        }
        match self.writes.standing_firings.get_mut(work) {
            Some(Change::Upsert(touch)) => Lookup::Loaded(&mut touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn standing_firings(&self) -> impl Iterator<Item = (&Id, &Vec<StandingWorkFireView>)> {
        self.standing_firings_iter()
    }

    fn standing_firing_history(&self, work: &Id) -> Option<&Vec<StandingWorkFireView>> {
        ColdStore::standing_firing_history(self, work)
    }

    fn message(&self, id: Id, chat: Id) -> Lookup<&MessageView, Messages> {
        if !self.read_set.contains::<Messages>(&(id, chat)) {
            return Lookup::NotLoaded(EntityKey { key: (id, chat) });
        }
        self.message_value(id, chat)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn push_message(&mut self, value: MessageView) {
        self.writes.messages.push(value);
    }

    fn remove_messages_in_chats(&mut self, scopes: &HashSet<Id>, seq: Seq) {
        self.writes
            .messages
            .remove_scopes(scopes, seq, &self.base.messages);
    }

    fn file(&self, key: &HistoryKey) -> Lookup<&FileView, Files> {
        if let Some(change) = self.writes.files.changes.get(key) {
            return match change {
                HistoryChange::Upsert(value) | HistoryChange::Recreate(value) => {
                    Lookup::Loaded(value)
                }
                HistoryChange::Delete => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<Files>(key) {
            return Lookup::NotLoaded(EntityKey { key: *key });
        }
        self.base
            .files
            .get_keyed(key)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn push_file(&mut self, value: FileView) {
        self.writes.files.push(value);
    }

    fn remove_file(&mut self, key: &HistoryKey, seq: Seq) -> bool {
        self.writes.files.remove_key(key, seq, &self.base.files)
    }

    fn remove_files_in_chats(&mut self, scopes: &HashSet<Id>, seq: Seq) {
        self.writes
            .files
            .remove_scopes(scopes, seq, &self.base.files);
    }

    fn group_thread(&self, group: Id, thread: Id) -> Lookup<&ThreadView, GroupThreads> {
        if let Some(GroupDelta::Delete { .. }) = self.writes.group_threads.groups.get(&group) {
            return Lookup::Absent;
        }
        if let Some(GroupDelta::Replace { threads, .. }) =
            self.writes.group_threads.groups.get(&group)
        {
            return threads.get(&thread).map_or(Lookup::Absent, Lookup::Loaded);
        }
        if let Some(change) = self.writes.group_threads.changes.get(&(group, thread)) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<GroupThreads>(&(group, thread)) {
            return Lookup::NotLoaded(EntityKey {
                key: (group, thread),
            });
        }
        self.base
            .group_threads
            .get(&group)
            .and_then(|threads| threads.get(&thread))
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn group_thread_mut(&mut self, group: Id, thread: Id) -> Lookup<&mut ThreadView, GroupThreads> {
        let seq = self.current_seq;
        if self.writes.group_threads.groups.contains_key(&group) {
            return match self.writes.group_threads.groups.get_mut(&group) {
                Some(GroupDelta::Delete { .. }) => Lookup::Absent,
                Some(GroupDelta::Replace {
                    threads, touched, ..
                }) => match threads.get_mut(&thread) {
                    Some(value) => {
                        touched.insert(thread, seq);
                        Lookup::Loaded(value)
                    }
                    None => Lookup::Absent,
                },
                None => unreachable!("the group delta was just found"),
            };
        }
        if !self
            .writes
            .group_threads
            .changes
            .contains_key(&(group, thread))
        {
            if !self.read_set.contains::<GroupThreads>(&(group, thread)) {
                return Lookup::NotLoaded(EntityKey {
                    key: (group, thread),
                });
            }
            if let Some(value) = self
                .base
                .group_threads
                .get(&group)
                .and_then(|threads| threads.get(&thread))
                .cloned()
            {
                self.writes
                    .group_threads
                    .changes
                    .insert((group, thread), Change::Upsert(Touch { value, seq }));
            }
        }
        if let Some(Change::Upsert(touch)) =
            self.writes.group_threads.changes.get_mut(&(group, thread))
        {
            touch.seq = seq;
        }
        match self.writes.group_threads.changes.get_mut(&(group, thread)) {
            Some(Change::Upsert(touch)) => Lookup::Loaded(&mut touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn insert_group_thread(&mut self, group: Id, thread: Id, value: ThreadView) {
        let seq = self.current_seq;
        if matches!(
            self.writes.group_threads.groups.get(&group),
            Some(GroupDelta::Delete { .. })
        ) {
            self.writes.group_threads.groups.insert(
                group,
                GroupDelta::Replace {
                    threads: HashMap::new(),
                    touched: HashMap::new(),
                    seq,
                },
            );
        }
        if let Some(GroupDelta::Replace {
            threads, touched, ..
        }) = self.writes.group_threads.groups.get_mut(&group)
        {
            threads.insert(thread, value);
            touched.insert(thread, seq);
            return;
        }
        self.writes
            .group_threads
            .changes
            .insert((group, thread), Change::Upsert(Touch { value, seq }));
    }

    fn create_group_threads(&mut self, group: Id) {
        let seq = self.current_seq;
        self.writes
            .group_threads
            .changes
            .retain(|(known, _), _| *known != group);
        self.writes.group_threads.groups.insert(
            group,
            GroupDelta::Replace {
                threads: HashMap::new(),
                touched: HashMap::new(),
                seq,
            },
        );
    }

    fn remove_group_threads(&mut self, group: Id) -> bool {
        let seq = self.current_seq;
        let existed = match self.writes.group_threads.groups.get(&group) {
            Some(GroupDelta::Delete { .. }) => false,
            Some(GroupDelta::Replace { .. }) => true,
            None => {
                self.base.group_threads.contains_key(&group)
                    || self
                        .writes
                        .group_threads
                        .changes
                        .keys()
                        .any(|(known, _)| *known == group)
            }
        };
        if !existed {
            if self.preloaded
                && !matches!(
                    self.writes.group_threads.groups.get(&group),
                    Some(GroupDelta::Delete { .. })
                )
            {
                self.writes
                    .group_threads
                    .groups
                    .insert(group, GroupDelta::Delete { seq });
            }
            return false;
        }
        self.writes
            .group_threads
            .changes
            .retain(|(known, _), _| *known != group);
        self.writes
            .group_threads
            .groups
            .insert(group, GroupDelta::Delete { seq });
        true
    }

    fn page(&self, id: &Id) -> Lookup<&PageRecord, Pages> {
        if let Some(change) = self.writes.pages.get(id) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<Pages>(id) {
            return Lookup::NotLoaded(EntityKey { key: *id });
        }
        self.base
            .pages
            .get(id)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn page_mut(&mut self, id: &Id) -> Lookup<&mut PageRecord, Pages> {
        if !self.writes.pages.contains_key(id) {
            if !self.read_set.contains::<Pages>(id) {
                return Lookup::NotLoaded(EntityKey { key: *id });
            }
            if let Some(value) = self.base.pages.get(id).cloned() {
                self.writes.pages.insert(
                    *id,
                    Change::Upsert(Touch {
                        value,
                        seq: self.current_seq,
                    }),
                );
            }
        }
        match self.writes.pages.get_mut(id) {
            Some(Change::Upsert(touch)) => {
                touch.seq = self.current_seq;
                Lookup::Loaded(&mut touch.value)
            }
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn insert_page(&mut self, id: Id, value: PageRecord) -> Option<PageRecord> {
        let previous = match self.writes.pages.get(&id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.pages.get(&id).cloned(),
        };
        self.writes.pages.insert(
            id,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
        previous
    }

    fn remove_page(&mut self, id: &Id) -> Option<PageRecord> {
        let previous = match self.writes.pages.get(id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.pages.get(id).cloned(),
        };
        if self.base.pages.contains_key(id) {
            self.writes.pages.insert(
                *id,
                Change::Delete {
                    seq: self.current_seq,
                },
            );
        } else {
            self.writes.pages.remove(id);
        }
        previous
    }

    fn remove_page_known(&mut self, id: &Id) {
        if matches!(
            self.writes.pages.get(id),
            Some(Change::Delete { .. } | Change::Evict(_))
        ) {
            return;
        }
        self.writes.pages.insert(
            *id,
            Change::Delete {
                seq: self.current_seq,
            },
        );
    }

    fn retain_pages(&mut self, mut keep: impl FnMut(&Id, &PageRecord) -> bool) {
        let removed: Vec<Id> = self
            .pages_iter()
            .filter(|(id, record)| !keep(id, record))
            .map(|(id, _)| *id)
            .collect();
        for id in removed {
            self.remove_page(&id);
        }
    }

    fn pages(&self) -> impl Iterator<Item = (&Id, &PageRecord)> {
        self.pages_iter()
    }

    fn page_acl(&self, id: &Id) -> Lookup<&PageAcl, PageAcls> {
        if let Some(change) = self.writes.page_acls.get(id) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        self.base
            .page_acls
            .get(id)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn insert_page_acl(&mut self, id: Id, value: PageAcl) -> Option<PageAcl> {
        let previous = match self.writes.page_acls.get(&id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.page_acls.get(&id).cloned(),
        };
        self.writes.page_acls.insert(
            id,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
        previous
    }

    fn remove_page_acl(&mut self, id: &Id) -> Option<PageAcl> {
        let previous = match self.writes.page_acls.get(id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.page_acls.get(id).cloned(),
        };
        if self.base.page_acls.contains_key(id) {
            self.writes.page_acls.insert(
                *id,
                Change::Delete {
                    seq: self.current_seq,
                },
            );
        } else {
            self.writes.page_acls.remove(id);
        }
        previous
    }

    fn page_acl_entries(&self) -> impl Iterator<Item = (&Id, &PageAcl)> {
        self.page_acls_iter()
    }

    fn task(&self, id: &Id) -> Lookup<&TaskView, Tasks> {
        if let Some(change) = self.writes.tasks.get(id) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        self.base
            .tasks
            .get(id)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn task_mut(&mut self, id: &Id) -> Lookup<&mut TaskView, Tasks> {
        if !self.writes.tasks.contains_key(id)
            && let Some(value) = self.base.tasks.get(id).cloned()
        {
            self.writes.tasks.insert(
                *id,
                Change::Upsert(Touch {
                    value,
                    seq: self.current_seq,
                }),
            );
        }
        match self.writes.tasks.get_mut(id) {
            Some(Change::Upsert(touch)) => {
                touch.seq = self.current_seq;
                Lookup::Loaded(&mut touch.value)
            }
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn insert_task(&mut self, id: Id, value: TaskView) -> Option<TaskView> {
        let previous = match self.writes.tasks.get(&id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.tasks.get(&id).cloned(),
        };
        self.writes.tasks.insert(
            id,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
        previous
    }

    fn retain_tasks(&mut self, mut keep: impl FnMut(&Id, &TaskView) -> bool) {
        let removed: Vec<Id> = self
            .task_values()
            .into_iter()
            .filter_map(|task| (!keep(&task.task, task)).then_some(task.task))
            .collect();
        for id in removed {
            if self.base.tasks.contains_key(&id) {
                self.writes.tasks.insert(
                    id,
                    Change::Delete {
                        seq: self.current_seq,
                    },
                );
            } else {
                self.writes.tasks.remove(&id);
            }
        }
    }

    fn tasks(&self) -> impl Iterator<Item = &TaskView> {
        self.task_values().into_iter()
    }

    fn terminal_run(&self, id: &Id) -> Lookup<&RunView, Runs> {
        if let Some(change) = self.writes.terminal_runs.get(id) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<Runs>(id) {
            return Lookup::NotLoaded(EntityKey { key: *id });
        }
        self.base
            .terminal_runs
            .get(id)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn terminal_run_mut(&mut self, id: &Id) -> Lookup<&mut RunView, Runs> {
        if !self.writes.terminal_runs.contains_key(id) {
            if !self.read_set.contains::<Runs>(id) {
                return Lookup::NotLoaded(EntityKey { key: *id });
            }
            if let Some(value) = self.base.terminal_runs.get(id).cloned() {
                self.writes.terminal_runs.insert(
                    *id,
                    Change::Upsert(Touch {
                        value,
                        seq: self.current_seq,
                    }),
                );
            }
        }
        match self.writes.terminal_runs.get_mut(id) {
            Some(Change::Upsert(touch)) => {
                touch.seq = self.current_seq;
                Lookup::Loaded(&mut touch.value)
            }
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn insert_terminal_run(&mut self, id: Id, value: RunView) -> Option<RunView> {
        let previous = match self.writes.terminal_runs.get(&id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.terminal_runs.get(&id).cloned(),
        };
        self.writes.terminal_runs.insert(
            id,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
        previous
    }

    fn remove_terminal_run(&mut self, id: &Id) -> Option<RunView> {
        let previous = match self.writes.terminal_runs.get(id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.terminal_runs.get(id).cloned(),
        };
        if self.base.terminal_runs.contains_key(id) {
            self.writes.terminal_runs.insert(
                *id,
                Change::Delete {
                    seq: self.current_seq,
                },
            );
        } else {
            self.writes.terminal_runs.remove(id);
        }
        previous
    }

    fn retain_terminal_runs(&mut self, mut keep: impl FnMut(&Id, &RunView) -> bool) {
        let removed: Vec<Id> = self
            .terminal_runs_iter()
            .filter_map(|run| (!keep(&run.id, run)).then_some(run.id))
            .collect();
        for id in removed {
            self.remove_terminal_run(&id);
        }
    }

    fn terminal_runs(&self) -> impl Iterator<Item = &RunView> {
        self.terminal_runs_iter()
    }

    fn terminal_run_value(&self, id: &Id) -> Option<&RunView> {
        ColdStore::terminal_run_value(self, id)
    }

    fn question(&self, id: &Id) -> Lookup<&QuestionView, Questions> {
        if let Some(change) = self.writes.questions.get(id) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
            };
        }
        if !self.read_set.contains::<Questions>(id) {
            return Lookup::NotLoaded(EntityKey { key: *id });
        }
        self.base
            .questions
            .get(id)
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    fn insert_question(&mut self, id: Id, value: QuestionView) -> Option<QuestionView> {
        let previous = match self.writes.questions.get(&id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.questions.get(&id).cloned(),
        };
        self.writes.questions.insert(
            id,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
        previous
    }

    fn remove_question(&mut self, id: &Id) -> Option<QuestionView> {
        let previous = match self.writes.questions.get(id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. } | Change::Evict(_)) => None,
            None => self.base.questions.get(id).cloned(),
        };
        if self.base.questions.contains_key(id) {
            self.writes.questions.insert(
                *id,
                Change::Delete {
                    seq: self.current_seq,
                },
            );
        } else {
            self.writes.questions.remove(id);
        }
        previous
    }

    fn retain_questions(&mut self, mut keep: impl FnMut(&Id, &QuestionView) -> bool) {
        let removed: Vec<Id> = self
            .questions_iter()
            .filter(|question| !keep(&question.question, question))
            .map(|question| question.question)
            .collect();
        for id in removed {
            self.remove_question(&id);
        }
    }

    fn questions(&self) -> impl Iterator<Item = &QuestionView> {
        self.questions_iter()
    }

    fn question_value(&self, id: &Id) -> Option<&QuestionView> {
        ColdStore::question_value(self, id)
    }

    fn note_revived_run(&mut self, run: Id) {
        self.writes.revived.insert(run);
    }

    fn take_revived_runs(&mut self) -> Vec<Id> {
        std::mem::take(&mut self.writes.revived)
            .into_iter()
            .collect()
    }

    fn cascaded_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        self.preloaded.then_some(&self.base.run_ids)
    }

    fn cascaded_active_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        self.preloaded.then_some(&self.base.active_run_ids)
    }

    fn message_at(&self, chat: Id, seq: Seq) -> Result<Option<&MessageView>, HistoryError> {
        if !self.base.messages.cursor_complete(chat, seq) {
            return Err(HistoryError::NotLoaded(chat, seq));
        }
        let mut best: Option<&MessageView> = None;
        for change in self.writes.messages.changes.values() {
            let (HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) = change else {
                continue;
            };
            if value.chat == chat
                && value.seq == seq
                && best.is_none_or(|known| value.history_order() < known.history_order())
            {
                best = Some(value);
            }
        }
        if let Some(value) = best {
            return Ok(Some(value));
        }
        let Some(base) = self.base.messages.get_at(chat, seq)? else {
            return Ok(None);
        };
        Ok(
            match self.writes.messages.changes.get(&base.history_key()) {
                Some(HistoryChange::Delete) => None,
                Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value))
                    if value.seq == seq =>
                {
                    Some(value)
                }
                Some(HistoryChange::Upsert(_) | HistoryChange::Recreate(_)) => None,
                None => Some(base),
            },
        )
    }
}

/// A complete replay projection: Hot [`State`] plus every cold projection row.
///
/// Unit and integration fixtures use this as the projection oracle in place of
/// the retired `Projection for State`; production paths that only need a Hot
/// directory cache keep using [`State`] directly.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplayState {
    pub hot: State,
    cold: ColdStore,
}

impl Default for ReplayState {
    fn default() -> Self {
        Self {
            hot: State::default(),
            cold: ColdStore::complete(),
        }
    }
}

impl ReplayState {
    /// Builds a replay state from a Hot state and a cold snapshot.
    #[must_use]
    pub fn from_snapshot(hot: State, snapshot: ColdSnapshot) -> Self {
        Self {
            hot,
            cold: ColdStore::from_snapshot(snapshot, ReadSet::all()),
        }
    }

    /// Builds a replay state from a Hot state and a complete cold store.
    #[must_use]
    pub fn from_cold_store(hot: State, cold: ColdStore) -> Self {
        Self { hot, cold }
    }

    /// Returns the Hot projection half.
    #[must_use]
    pub fn hot(&self) -> &State {
        &self.hot
    }

    /// Returns the mutable Hot projection half.
    #[must_use]
    pub fn hot_mut(&mut self) -> &mut State {
        &mut self.hot
    }

    /// Returns the complete cold store.
    #[must_use]
    pub fn cold(&self) -> &ColdStore {
        &self.cold
    }

    /// Returns the mutable cold store for test fixtures.
    #[must_use]
    pub fn cold_mut(&mut self) -> &mut ColdStore {
        &mut self.cold
    }

    /// Returns both halves mutably for a test that drives one reducer directly.
    #[must_use]
    pub fn parts_mut(&mut self) -> (&mut State, &mut ColdStore) {
        (&mut self.hot, &mut self.cold)
    }

    /// Returns the materialized cold snapshot.
    #[must_use]
    pub fn cold_snapshot(&self) -> ColdSnapshot {
        self.cold.snapshot()
    }

    /// Returns a terminal Run from the cold snapshot.
    #[must_use]
    pub fn terminal_run(&self, run: Id) -> Option<&RunView> {
        self.cold.terminal_run_value(&run)
    }

    /// Returns a Run from Hot state or the cold terminal snapshot.
    #[must_use]
    pub fn run_record(&self, run: Id) -> Option<&RunView> {
        self.hot.runs.get(&run).or_else(|| self.terminal_run(run))
    }

    /// Iterates every Run the replay projection knows: active Runs in Hot
    /// state and terminal Runs in the cold snapshot.
    pub fn all_runs(&self) -> impl Iterator<Item = &RunView> {
        self.hot.runs.values().chain(self.cold.terminal_runs_iter())
    }

    /// Returns a Question from Hot state or the cold historical snapshot.
    #[must_use]
    pub fn question(&self, question: Id) -> Option<&QuestionView> {
        self.hot
            .questions
            .get(&question)
            .or_else(|| self.cold.question_value(&question))
    }

    /// Returns the keyed usage ledger total of a Run, or the usage its terminal
    /// view recorded before it left Hot state.
    #[must_use]
    pub fn run_usage(&self, run: Id) -> neha::usage::Usage {
        if self.hot.runs.contains_key(&run) {
            return self.hot.run_usage(run);
        }
        self.terminal_run(run)
            .and_then(|view| view.usage)
            .unwrap_or_default()
    }

    /// Aggregates every Bot's usage over Hot active Runs and cold terminal Runs.
    #[must_use]
    pub fn bot_usages(&self, now: Timestamp) -> HashMap<Id, BotUsage> {
        const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
        let seven_days = now.as_microseconds().saturating_sub(7 * DAY_MICROS);
        let thirty_days = now.as_microseconds().saturating_sub(30 * DAY_MICROS);
        let mut usages = self.hot.bot_usages(now);
        for run in self.cold.terminal_runs_iter() {
            if self.hot.runs.contains_key(&run.id) {
                continue;
            }
            let Some(started) = run.started_at else {
                continue;
            };
            let usage = usages.entry(run.bot).or_default();
            usage.since = Some(usage.since.map_or(started, |since| since.min(started)));
            let run_usage = run.usage.unwrap_or_default();
            usage.total += run_usage;
            let started = started.as_microseconds();
            if started <= now.as_microseconds() && started >= thirty_days {
                usage.last_30_days += run_usage;
                if started >= seven_days {
                    usage.last_7_days += run_usage;
                }
            }
        }
        usages
    }

    /// Aggregates one Bot's usage over Hot active Runs and cold terminal Runs.
    #[must_use]
    pub fn bot_usage(&self, bot: Id, now: Timestamp) -> BotUsage {
        self.bot_usages(now).remove(&bot).unwrap_or_default()
    }

    /// Returns every finished Subagent Run of one Bot that no reply has read,
    /// including the terminal Runs that left Hot state.
    #[must_use]
    pub fn unconsumed_subagent_runs(&self, bot: Id) -> Vec<RunView> {
        let mut runs: Vec<RunView> = self
            .hot
            .runs
            .values()
            .chain(self.cold.terminal_runs_iter())
            .filter(|run| {
                run.bot == bot
                    && run.subagent.is_some()
                    && run.status.is_terminal()
                    && run.status != super::RunStatus::Cancelled
                    && !run.delivered
            })
            .cloned()
            .collect();
        runs.sort_by_key(|run| run.seq);
        runs
    }

    /// Returns the finished Subagent Runs this Run has not read yet, including
    /// children whose terminal rows left Hot state.
    #[must_use]
    pub fn unconsumed_deliveries(&self, run: Id) -> Vec<RunView> {
        let Some(view) = self.run_record(run) else {
            return Vec::new();
        };
        if view.subagent.is_some() {
            return Vec::new();
        }
        let thread = view.thread_id;
        let mut deliveries: Vec<RunView> = self
            .hot
            .runs
            .values()
            .chain(self.cold.terminal_runs_iter())
            .filter(|child| {
                child.subagent.is_some()
                    && child.bot == view.bot
                    && child.chat == view.chat
                    && child.acting == view.acting
                    && child.thread_id == thread
                    && child.status.is_terminal()
                    && !child.delivered
            })
            .cloned()
            .collect();
        deliveries.sort_by_key(|child| child.seq);
        deliveries
    }

    /// Returns whether a quiet check Run already owns one Standing Work
    /// occurrence, including a terminal Run that left Hot state.
    #[must_use]
    pub fn standing_check_exists(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.hot.standing_check_exists(work, scheduled_at)
            || self.cold.quiet_check_seen(work, scheduled_at)
    }

    /// Releases replay-only state left by snapshots written before Run cleanup.
    ///
    /// A full replay already releases it as each Run finishes; this keeps an
    /// old snapshot and tail replay agreeing with one.
    pub fn prune_finished_replay_state(&mut self) {
        self.hot.prune_finished_replay_state();
        let finished: Vec<Id> = self
            .cold
            .terminal_runs_iter()
            .filter(|run| run.status.is_terminal())
            .map(|run| run.id)
            .collect();
        for run in finished {
            super::StateAccess::release_finished_replay_state(&mut self.hot, run);
        }
    }

    /// Applies one event through the reducer to both halves.
    pub fn apply(&mut self, event: &neha::record::Event) -> Result<(), String> {
        let mut overlay = super::OverlayState::new(&self.hot, ReadSet::all());
        super::apply_event(&mut overlay, &mut self.cold, event)?;
        overlay.into_delta().apply_to(&mut self.hot);
        self.cold.flush_writes();
        self.cold.set_watermark(event.seq);
        Ok(())
    }

    /// Applies one already coalesced cold delta to the complete cold state.
    pub fn apply_cold_delta(&mut self, delta: &ColdDelta, at_seq: Seq) {
        let mut snapshot = self.cold.snapshot();
        delta.apply_to(&mut snapshot);
        snapshot.watermark = at_seq;
        self.cold = ColdStore::from_snapshot(snapshot, ReadSet::all());
    }

    /// Returns every memory entry of one Bot, a replaced entry included.
    #[must_use]
    pub fn memories_of(&self, bot: Id) -> Vec<&MemoryView> {
        let mut entries: Vec<&MemoryView> = self
            .cold
            .memories_iter()
            .filter(|entry| entry.bot == bot && !self.hot.memory_orphaned(entry))
            .collect();
        entries.sort_by_key(|entry| (entry.seq, entry.memory));
        entries
    }

    /// Returns the memory entries of one Bot that still apply.
    #[must_use]
    pub fn active_memories_of(&self, bot: Id) -> Vec<&MemoryView> {
        let mut entries: Vec<&MemoryView> = self
            .cold
            .memories_iter()
            .filter(|entry| {
                entry.bot == bot && !entry.superseded && !self.hot.memory_orphaned(entry)
            })
            .collect();
        entries.sort_by_key(|entry| (entry.seq, entry.memory));
        entries
    }

    /// Returns the bytes of one kind one Bot's memory holds in one scope.
    #[must_use]
    pub fn memory_used_in(
        &self,
        bot: Id,
        scope: neha::memory::MemoryScope,
        scope_id: Option<Id>,
        kind: neha::memory::MemoryKind,
    ) -> usize {
        self.hot
            .memory_used_in_entries(self.cold.memories_iter(), bot, scope, scope_id, kind)
    }

    /// Returns the credential requests the acting User still has to answer.
    #[must_use]
    pub fn vault_requests_for(&self, acting: Id) -> Vec<&VaultRequestView> {
        let mut requests: Vec<&VaultRequestView> = self
            .cold
            .vault_requests_iter()
            .filter(|view| {
                view.acting == acting
                    && view.pending()
                    && self
                        .hot
                        .runs
                        .get(&view.run)
                        .is_some_and(|run| run.status == super::RunStatus::Waiting)
            })
            .collect();
        requests.sort_by_key(|view| view.seq);
        requests
    }

    /// Returns every credential request one Chat holds for one User.
    #[must_use]
    pub fn vault_requests_in(&self, acting: Id, chat: Id) -> Vec<&VaultRequestView> {
        let mut requests: Vec<&VaultRequestView> = self
            .cold
            .vault_requests_iter()
            .filter(|view| view.acting == acting && view.chat == chat)
            .filter(|view| {
                !view.pending()
                    || self
                        .hot
                        .runs
                        .get(&view.run)
                        .is_some_and(|run| run.status == super::RunStatus::Waiting)
            })
            .collect();
        requests.sort_by_key(|view| view.seq);
        requests
    }

    /// Returns the credential request one run waits to resume from.
    #[must_use]
    pub fn vault_request_for(&self, run: Id) -> Option<&VaultRequestView> {
        self.cold
            .vault_requests_iter()
            .filter(|view| view.run == run && view.saved && !view.answered && !view.declined)
            .min_by_key(|view| view.seq)
    }

    /// Returns the saved, unanswered credential request one run waits on.
    #[must_use]
    pub fn saved_vault_request(&self, run: Id) -> Option<&VaultRequestView> {
        self.vault_request_for(run)
    }

    /// Returns the saved or expired credential request one run resumes from.
    #[must_use]
    pub fn resumable_vault_request(&self, run: Id) -> Option<&VaultRequestView> {
        self.cold
            .vault_requests_iter()
            .filter(|view| {
                view.run == run
                    && !view.answered
                    && (view.saved || view.expired || view.declined || view.granted_entry.is_some())
            })
            .min_by_key(|view| view.seq)
    }

    /// Returns whether one Vault entry was delivered to one Computer before.
    #[must_use]
    pub fn vault_use_seen(&self, entry: Id, computer: Id) -> bool {
        self.cold.vault_use_seen(entry, computer)
    }

    /// Returns every Vault entry one Computer was delivered before, each once.
    #[must_use]
    pub fn vault_uses_on(&self, computer: Id) -> Vec<Id> {
        let mut entries: Vec<Id> = self
            .cold
            .vault_uses_iter()
            .filter(|(_, used_on)| *used_on == computer)
            .map(|(entry, _)| entry)
            .collect();
        entries.sort_unstable();
        entries
    }

    /// Returns one recorded Approval card.
    #[must_use]
    pub fn approval(&self, approval: Id) -> Option<&ApprovalView> {
        self.cold.approval_value(&approval)
    }

    /// Iterates every recorded Approval card.
    pub fn approvals(&self) -> impl Iterator<Item = &ApprovalView> {
        self.cold.approvals_iter()
    }

    /// Returns the approvals that still wait for their acting User.
    #[must_use]
    pub fn approvals_for(&self, acting: Id, chat: Option<Id>) -> Vec<&ApprovalView> {
        self.cold
            .approvals_iter()
            .filter(|view| view.acting == acting && view.decided.is_none())
            .filter(|view| chat.is_none_or(|chat| view.chat == chat))
            .filter(|view| {
                self.hot.runs.get(&view.run).is_some_and(|run| {
                    run.status == super::RunStatus::Waiting && run.approval == Some(view.approval)
                })
            })
            .collect()
    }

    /// Returns the Approval projections visible in a Conversation.
    #[must_use]
    pub fn approvals_visible_in(
        &self,
        conversation: Id,
        account: Id,
    ) -> Vec<super::ApprovalAudienceView> {
        if !self.hot.reads_conversation(conversation, account) {
            return Vec::new();
        }
        self.cold
            .approvals_iter()
            .filter(|view| view.chat == conversation)
            .filter_map(|view| self.hot.approval_audience(view, account))
            .collect()
    }

    /// Returns the latest approval of one Run.
    #[must_use]
    pub fn latest_approval(&self, run: Id) -> Option<&ApprovalView> {
        self.cold.latest_approval(run)
    }

    /// Returns a Chat's current compaction boundary, when it has one.
    #[must_use]
    pub fn compaction(&self, chat: Id) -> Option<&CompactionView> {
        self.cold
            .compactions_iter()
            .find_map(|((entry_chat, thread, _), view)| {
                (*entry_chat == chat && thread.is_none()).then_some(view)
            })
    }

    /// Returns a Group Thread's current compaction boundary for one Bot.
    #[must_use]
    pub fn thread_compaction(&self, chat: Id, thread: Id, bot: Id) -> Option<&CompactionView> {
        self.cold.compaction_value(&(chat, Some(thread), bot))
    }

    /// Returns a Chat's Messages after a cursor.
    #[must_use]
    pub fn messages_of(&self, chat: Id, from: Option<Seq>) -> Vec<MessageView> {
        let compaction = if super::StateAccess::is_threaded_container(&self.hot, chat) {
            None
        } else {
            self.compaction(chat)
        };
        self.cold.messages_of_with_boundary(chat, from, compaction)
    }

    /// Returns one Message in a Conversation.
    ///
    /// A repeated Message ID may name several cursors; this returns the
    /// earliest entry in cursor order.
    #[must_use]
    pub fn message(&self, id: Id, chat: Id) -> Option<&MessageView> {
        self.cold.message_value(id, chat)
    }

    /// Returns the Message at one Conversation cursor.
    pub fn message_at(&self, chat: Id, seq: Seq) -> Result<Option<&MessageView>, HistoryError> {
        self.cold.message_at(chat, seq)
    }

    /// Returns one File of a Chat.
    #[must_use]
    pub fn file_of(&self, chat: Id, file: Id) -> Option<&FileView> {
        self.cold.file_value(chat, file)
    }

    /// Returns a File in a Conversation the User can read.
    #[must_use]
    pub fn owned_file(&self, file: Id, owner: Id) -> Option<&FileView> {
        self.cold.file_values().into_iter().find(|view| {
            view.id == file
                && (self.hot.owned_chat(view.chat, owner).is_some()
                    || self.hot.reads_group(view.chat, owner).is_some())
        })
    }

    /// Returns one Page record.
    #[must_use]
    pub fn page_record(&self, page: Id) -> Option<&PageRecord> {
        self.cold.page_value(&page)
    }

    /// Returns one Page as clients read it.
    #[must_use]
    pub fn page(&self, page: Id) -> Option<&PageView> {
        self.page_record(page).map(|record| &record.view)
    }

    /// Returns one Page's ACL facts.
    #[must_use]
    pub fn page_acl(&self, page: Id) -> Option<&PageAcl> {
        self.cold.page_acl_value(&page)
    }

    /// Whether one Page's access lets the account read it.
    #[must_use]
    pub fn page_readable(&self, page: Id, account: Id) -> bool {
        self.cold.page_acl_value(&page).is_some_and(|acl| {
            self.hot
                .page_audience_readable(&acl.access, acl.owner, acl.source_chat, account)
        })
    }

    /// Returns a Page the account may read.
    #[must_use]
    pub fn reads_page(&self, page: Id, account: Id) -> Option<&PageView> {
        self.page_readable(page, account)
            .then(|| self.page(page))
            .flatten()
    }

    /// Returns the Pages one Bot hosts that the account may read.
    #[must_use]
    pub fn pages_for(&self, bot: Id, account: Id) -> Vec<PageSummaryView> {
        let mut pages: Vec<PageSummaryView> = self
            .cold
            .pages_iter()
            .filter_map(|(_, record)| {
                let page = &record.view;
                let acl = self.cold.page_acl_value(&page.id)?;
                (page.bot == bot && self.page_readable(page.id, account)).then(|| PageSummaryView {
                    id: page.id,
                    chat: acl.source_chat,
                    title: page.title.clone(),
                    current_version: page.current_version,
                    owner: acl.owner,
                    bot: page.bot,
                    access: acl.access.clone(),
                    shared: acl.owner != account,
                    updated: page.updated,
                })
            })
            .collect();
        pages.sort_by(|left, right| {
            right
                .updated
                .cmp(&left.updated)
                .then_with(|| left.id.cmp(&right.id))
        });
        pages
    }

    /// Returns one Task.
    #[must_use]
    pub fn task(&self, task: Id) -> Option<&TaskView> {
        self.cold.task_value(&task)
    }

    /// Returns the Task whose work log is one Thread of one Conversation.
    #[must_use]
    pub fn task_for_thread(&self, chat: Id, thread: Id) -> Option<&TaskView> {
        self.cold
            .task_values()
            .into_iter()
            .find(|task| task.group == chat && task.thread == thread)
    }

    /// Iterates the loaded Tasks in Task identifier order.
    pub fn tasks(&self) -> impl Iterator<Item = &TaskView> {
        self.cold.task_values().into_iter()
    }

    /// Returns a Chat's Files after a cursor.
    #[must_use]
    pub fn files_of(&self, chat: Id, from: Option<Seq>) -> Vec<&FileView> {
        self.cold.files_of(chat, from)
    }

    /// Builds the Model history for a Chat, oldest first.
    #[must_use]
    pub fn history(&self, chat: Id) -> Vec<(neha::record::Author, String)> {
        self.cold.history(chat)
    }

    /// Builds the Model history for a Chat between two cursors.
    #[must_use]
    pub fn history_between(
        &self,
        chat: Id,
        after: Seq,
        until: Seq,
    ) -> Vec<(neha::record::Author, String)> {
        self.cold.history_between(chat, after, until)
    }

    /// Returns what the Model reads for one Message.
    #[must_use]
    pub fn model_text(&self, message: &MessageView) -> String {
        self.cold.model_text(message)
    }

    /// Renders Message text and its Files from the same Conversation.
    #[must_use]
    pub fn message_text(&self, chat: Id, text: &str, file_ids: &[Id]) -> String {
        self.cold.message_text(chat, text, file_ids)
    }

    /// Returns one Thread of a Group.
    #[must_use]
    pub fn thread(&self, group: Id, root: Id) -> Option<&ThreadView> {
        self.cold.thread_value(group, root)
    }

    /// Returns a Group's Threads, most recently active first.
    #[must_use]
    pub fn threads_of(&self, group: Id) -> Vec<super::ThreadSummary> {
        self.cold
            .thread_values(group)
            .into_iter()
            .map(|thread| super::ThreadSummary {
                status: self.hot.thread_status(group, thread.id),
                background: Some(self.hot.background_for_thread(group, thread.id, None)),
                thread,
            })
            .collect()
    }

    /// Returns the exact answer recorded for one Question call.
    #[cfg(any(test, feature = "test-support"))]
    pub fn question_answer(&self, run: Id, step: u32, call: &str) -> Option<String> {
        let question = self
            .hot
            .questions
            .values()
            .chain(self.cold.questions())
            .find(|question| {
                question.run == run && question.step == step && question.call == call
            })?;
        match &question.decision {
            Some(neha::record::QuestionDecision::Answered { text, .. }) => Some(
                question
                    .answer
                    .and_then(|answer| self.cold.message_value(answer, question.chat))
                    .map(|message| self.cold.model_text(message))
                    .unwrap_or_else(|| text.clone()),
            ),
            Some(neha::record::QuestionDecision::Skipped) => Some("skipped".to_owned()),
            None if question.expired => Some("expired".to_owned()),
            None => None,
        }
    }

    /// Returns every Question of one Conversation in record order, including
    /// the historical Questions that left Hot state.
    #[must_use]
    pub fn questions_in(&self, conversation: Id) -> Vec<&QuestionView> {
        let mut views: Vec<&QuestionView> = self
            .hot
            .questions
            .values()
            .filter(|question| question.chat == conversation)
            .collect();
        for question in self.cold.questions() {
            if question.chat == conversation && !self.hot.questions.contains_key(&question.question)
            {
                views.push(question);
            }
        }
        views.sort_by_key(|question| question.seq);
        views
    }

    /// Returns recent firings, newest first.
    #[must_use]
    pub fn standing_history(&self, work: Id, limit: usize) -> Vec<StandingWorkFireView> {
        let mut history = self
            .cold
            .standing_firing_history(&work)
            .cloned()
            .unwrap_or_default();
        history.reverse();
        history.truncate(limit);
        history
    }

    /// Returns whether an occurrence already has a firing.
    #[must_use]
    pub fn standing_fired(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.cold.standing_fired(work, scheduled_at)
    }

    /// Returns whether a quiet check established a recorded fingerprint baseline.
    #[must_use]
    pub fn standing_check_is_baseline(&self, work: Id, check_run: Id) -> bool {
        self.cold
            .standing_firing_history(&work)
            .is_some_and(|history| {
                history.iter().any(|firing| match firing.outcome {
                    neha::record::StandingOutcome::Checked { run } => run == check_run,
                    neha::record::StandingOutcome::Started {
                        check: Some(check), ..
                    } => check == check_run,
                    _ => false,
                })
            })
    }

    /// Classifies how a Run is ready to continue on its Bot's pump.
    #[must_use]
    pub fn resume_kind(&self, run: &RunView) -> Option<super::waits::ResumeKind> {
        super::waits::classify_resume_with_cold(&self.hot, &self.cold, run)
    }

    /// Returns whether this Space start recovered the run.
    #[must_use]
    pub fn is_recovering(&self, run: &RunView) -> bool {
        super::waits::is_recovering(&self.hot, run)
    }

    /// Returns whether a run may resume from a settled request wait.
    #[must_use]
    pub fn is_resumable(&self, run: &RunView) -> bool {
        matches!(
            self.resume_kind(run),
            Some(super::waits::ResumeKind::Resumable(_))
        )
    }

    /// Returns whether a run is ready to continue on its pump.
    #[must_use]
    pub fn ready_to_resume(&self, run: &RunView) -> bool {
        super::waits::ready_to_resume_with_cold(&self.hot, &self.cold, run)
    }
}

impl std::ops::Deref for ReplayState {
    type Target = State;

    fn deref(&self) -> &Self::Target {
        &self.hot
    }
}

impl std::ops::DerefMut for ReplayState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.hot
    }
}

impl super::Projection for ReplayState {
    fn apply(&mut self, event: &neha::record::Event) -> Result<(), String> {
        Self::apply(self, event)
    }
}
