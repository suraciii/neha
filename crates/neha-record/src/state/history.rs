//! Keyed history with cursor order and Conversation-scoped indexes.
//!
//! A complete collection can be serialized as the same plain array older
//! snapshots stored. Partial preloads keep point lookup available without
//! pretending that an iteration or cascade over the whole collection is safe.
//! A File is keyed by `(file_id, chat)`, so the same ID may exist in different
//! Conversations. A Message is keyed by `(message_id, seq)`: a repeated
//! `MessageAdded` for one ID at a later cursor is a second entity, so cursor
//! reads and compaction boundaries keep addressing the Message they name.
//! Writes to one key are last-wins and never move another key.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map};
use std::hash::Hash;
use std::marker::PhantomData;

use neha::id::Id;
use neha::seq::Seq;
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeSeq};
use thiserror::Error;

use super::access::{EntityKind, Lookup, ReadSet};
#[cfg(test)]
use super::overlay;
use super::{FileView, MessageView};

/// The stable cursor, ID, and Chat tie-breaker for one history entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HistoryOrder(pub Seq, pub Id, pub Id);

/// A File's stable identity within its Conversation.
pub type HistoryKey = (Id, Id);

/// The identity, cursor order, and scope index an entity contributes.
pub trait HistoryEntity: Clone {
    /// The storage key. A File is keyed by `(id, chat)`; a Message by
    /// `(id, seq)`, so one Message ID may name several cursors.
    type Key: Copy + Ord + std::hash::Hash + std::fmt::Debug;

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

/// A history invariant or partial-collection refusal.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum HistoryError {
    /// The operation needs every entity, but the collection is partial.
    #[error("history collection is incomplete")]
    Incomplete,
    /// The cascade needs every entity in this Conversation.
    #[error("history scope {0} is incomplete")]
    IncompleteScope(Id),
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
    pub fn apply_to(&self, state: &mut HistoryCollection<T>) {
        if self.is_empty() {
            return;
        }
        state.apply(self);
    }

    /// Applies the delta to a clone of `base` for the State A/B check.
    #[cfg(any(test, feature = "test-support"))]
    pub fn materialize(&self, base: &HistoryCollection<T>) -> HistoryCollection<T> {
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

/// Entities keyed by their stable identity, cursor order, and Conversation.
///
/// Point reads need no completeness promise. Iteration and whole-collection
/// mutation do; partial callers use `try_iter` or scope cascades whose scopes
/// were explicitly preloaded.
#[derive(Clone, Debug, PartialEq)]
#[allow(private_bounds)]
pub struct HistoryCollection<T: HistoryEntity> {
    by_key: HashMap<T::Key, HistoryEntry<T>>,
    by_order: BTreeMap<HistoryOrder, T::Key>,
    by_scope: HashMap<Id, BTreeSet<T::Key>>,
    /// Each `(id, scope)` and the cursor orders that name it, so a point read
    /// returns the earliest entity like the old positional scan did.
    by_id: HashMap<(Id, Id), BTreeSet<HistoryOrder>>,
    /// Each `(scope, seq)` and the keys that occupy that cursor.
    by_scope_order: HashMap<(Id, Seq), BTreeSet<T::Key>>,
    complete: bool,
    complete_scopes: HashSet<Id>,
    complete_cursors: HashSet<(Id, Seq)>,
}

impl<T: HistoryEntity> Default for HistoryCollection<T> {
    fn default() -> Self {
        Self {
            by_key: HashMap::new(),
            by_order: BTreeMap::new(),
            by_scope: HashMap::new(),
            by_id: HashMap::new(),
            by_scope_order: HashMap::new(),
            complete: true,
            complete_scopes: HashSet::new(),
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

// State publicly exposes the collection, while its mutation API stays crate-private.
#[allow(private_bounds)]
impl<T: HistoryEntity> HistoryCollection<T> {
    /// Rebuilds a complete collection from its legacy array representation.
    pub fn from_complete(values: impl IntoIterator<Item = T>) -> Self {
        let mut collection = Self::default();
        for value in values {
            collection.push(value);
        }
        collection
    }

    /// Builds a partial collection and records the scopes known to be complete.
    pub fn preloaded(
        values: impl IntoIterator<Item = T>,
        complete_scopes: impl IntoIterator<Item = Id>,
    ) -> Self {
        let mut collection = Self::from_complete(values);
        collection.complete = false;
        collection.complete_scopes = complete_scopes.into_iter().collect();
        collection
    }

    /// Marks specific `(scope, seq)` cursors complete for point `get_at` reads
    /// without loading the entire Conversation.
    #[must_use]
    pub fn with_complete_cursors(mut self, cursors: impl IntoIterator<Item = (Id, Seq)>) -> Self {
        self.complete_cursors.extend(cursors);
        self
    }

    /// Clears all resident entries while keeping the collection empty.
    pub fn clear(&mut self) {
        self.by_key.clear();
        self.by_order.clear();
        self.by_scope.clear();
        self.by_id.clear();
        self.by_scope_order.clear();
    }

    /// Clears all resident entries and returns the index allocations when the
    /// collection outgrew `threshold`, keeping an evicted collection from
    /// pinning a burst's peak heap memory.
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

    /// Looks up one storage key without requiring a complete collection.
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
    ///
    /// This is a point read over the scope's cursor index, not a scan of the
    /// collection. A partial preload refuses a scope it did not mark complete
    /// before reading it.
    pub fn get_at(&self, scope: Id, seq: Seq) -> Result<Option<&T>, HistoryError> {
        if !self.cursor_complete(scope, seq) {
            return Err(HistoryError::IncompleteScope(scope));
        }
        Ok(self.by_scope_order.get(&(scope, seq)).and_then(|keys| {
            keys.iter()
                .min_by_key(|key| self.by_key[*key].order)
                .map(|key| &self.by_key[key].value)
        }))
    }

    /// Iterates a complete collection in cursor order.
    ///
    /// Partial preloads must use `try_iter` so omission is reported rather
    /// than silently returning an incomplete history.
    pub fn iter(&self) -> HistoryIter<'_, T> {
        self.try_iter()
            .expect("cannot iterate an incomplete history collection")
    }

    /// Returns the cursor-latest entity of a complete collection.
    pub fn last(&self) -> Option<&T> {
        assert!(
            self.complete,
            "cannot read the end of an incomplete history collection"
        );
        self.by_order
            .values()
            .next_back()
            .and_then(|key| self.by_key.get(key))
            .map(|entry| &entry.value)
    }

    /// Iterates a complete collection in cursor order, or reports a preload gap.
    pub fn try_iter(&self) -> Result<HistoryIter<'_, T>, HistoryError> {
        if !self.complete {
            return Err(HistoryError::Incomplete);
        }
        Ok(HistoryIter {
            orders: self.by_order.values(),
            by_key: &self.by_key,
        })
    }

    /// Inserts an entity, or replaces the entity already at that key. One File
    /// ID in another Chat and one Message ID at another cursor are distinct
    /// entities and remain independently addressable.
    pub fn push(&mut self, value: T) {
        let key = value.history_key();
        self.remove_value(&key);
        self.insert_value(value);
    }

    /// Removes one entity by identifier.
    pub fn remove(&mut self, key: &T::Key) -> Option<T> {
        self.remove_value(key)
    }

    /// Retains only entities accepted by `keep` in a complete collection.
    #[cfg(any(test, feature = "test-support"))]
    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) -> Result<(), HistoryError> {
        if !self.complete {
            return Err(HistoryError::Incomplete);
        }
        let removed = self
            .by_order
            .values()
            .filter(|key| !keep(&self.by_key[*key].value))
            .copied()
            .collect::<Vec<_>>();
        for id in removed {
            self.remove_value(&id);
        }
        Ok(())
    }

    /// Atomically removes the entities in complete Conversation scopes.
    pub fn remove_scopes(&mut self, scopes: &HashSet<Id>) -> Result<Vec<T>, HistoryError> {
        for scope in scopes {
            if !self.scope_complete(scope) {
                return Err(HistoryError::IncompleteScope(*scope));
            }
        }
        let mut removed = Vec::new();
        for scope in scopes {
            let Some(ids) = self.by_scope.get(scope) else {
                continue;
            };
            let ids = ids.iter().copied().collect::<Vec<_>>();
            for id in ids {
                #[cfg(test)]
                overlay::probes::record_history_scope_id();
                if let Some(value) = self.remove_value(&id) {
                    removed.push(value);
                }
            }
        }
        Ok(removed)
    }

    /// Applies a coalesced delta by composite key. Each after-image uses its
    /// entity's cursor and Conversation without disturbing another key.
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

    fn scope_complete(&self, scope: &Id) -> bool {
        self.complete || self.complete_scopes.contains(scope)
    }

    fn cursor_complete(&self, scope: Id, seq: Seq) -> bool {
        self.scope_complete(&scope) || self.complete_cursors.contains(&(scope, seq))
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
        self.remove_scope_id(&scope, key);
        Some(entry.value)
    }

    fn remove_scope_id(&mut self, scope: &Id, key: &T::Key) {
        let remove_scope = if let Some(ids) = self.by_scope.get_mut(scope) {
            ids.remove(key);
            ids.is_empty()
        } else {
            false
        };
        if remove_scope {
            self.by_scope.remove(scope);
        }
    }
}

impl HistoryCollection<MessageView> {
    /// Looks up one Message by its `(identifier, cursor)` key.
    #[cfg(any(test, feature = "test-support"))]
    pub fn get(&self, key: &(Id, Seq)) -> Option<&MessageView> {
        self.get_keyed(key)
    }
}

impl HistoryCollection<FileView> {
    /// Looks up one File in a Conversation.
    pub fn get(&self, chat: Id, id: Id) -> Option<&FileView> {
        self.get_keyed(&(id, chat))
    }
}

/// Cursor-ordered iteration over a complete history collection.
#[allow(private_bounds)]
pub struct HistoryIter<'a, T: HistoryEntity> {
    orders: btree_map::Values<'a, HistoryOrder, T::Key>,
    by_key: &'a HashMap<T::Key, HistoryEntry<T>>,
}

impl<'a, T: HistoryEntity> Iterator for HistoryIter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<Self::Item> {
        let id = self.orders.next()?;
        #[cfg(test)]
        overlay::probes::record_history_base_iteration();
        Some(&self.by_key[id].value)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.orders.size_hint()
    }
}

impl<T: HistoryEntity> ExactSizeIterator for HistoryIter<'_, T> {}
impl<T: HistoryEntity> std::iter::FusedIterator for HistoryIter<'_, T> {}

/// Consuming cursor-ordered iteration over a history collection.
#[allow(private_bounds)]
pub struct HistoryIntoIter<T: HistoryEntity> {
    orders: btree_map::IntoValues<HistoryOrder, T::Key>,
    by_key: HashMap<T::Key, HistoryEntry<T>>,
}

impl<T: HistoryEntity> Iterator for HistoryIntoIter<T> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> {
        let id = self.orders.next()?;
        Some(
            self.by_key
                .remove(&id)
                .expect("a history order names a present key")
                .value,
        )
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.orders.size_hint()
    }
}

impl<T: HistoryEntity> ExactSizeIterator for HistoryIntoIter<T> {}
impl<T: HistoryEntity> std::iter::FusedIterator for HistoryIntoIter<T> {}

impl<'a, T: HistoryEntity> IntoIterator for &'a HistoryCollection<T> {
    type Item = &'a T;
    type IntoIter = HistoryIter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<T: HistoryEntity> IntoIterator for HistoryCollection<T> {
    type Item = T;
    type IntoIter = HistoryIntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        let Self {
            by_key,
            by_order,
            complete,
            ..
        } = self;
        assert!(complete, "cannot consume an incomplete history collection");
        HistoryIntoIter {
            orders: by_order.into_values(),
            by_key,
        }
    }
}

impl<T: HistoryEntity + Serialize> Serialize for HistoryCollection<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        if !self.complete {
            return Err(serde::ser::Error::custom(
                "cannot serialize an incomplete history collection",
            ));
        }
        let mut sequence = serializer.serialize_seq(Some(self.len()))?;
        for value in self.iter() {
            sequence.serialize_element(value)?;
        }
        sequence.end()
    }
}

impl<'de, T: HistoryEntity + Deserialize<'de>> Deserialize<'de> for HistoryCollection<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Self::from_complete(Vec::<T>::deserialize(deserializer)?))
    }
}

/// Copy-on-write history changes over an immutable base collection.
#[derive(Clone)]
#[allow(private_bounds)]
pub struct HistoryOverlay<'a, T: HistoryEntity, H: EntityKind> {
    base: &'a HistoryCollection<T>,
    changes: BTreeMap<T::Key, HistoryChange<T>>,
    projection: BTreeMap<Id, HistoryProjectionChange<T>>,
    kind: PhantomData<H>,
}

impl<'a, T: HistoryEntity, H: EntityKind> HistoryOverlay<'a, T, H> {
    pub fn new(base: &'a HistoryCollection<T>) -> Self {
        Self {
            base,
            changes: BTreeMap::new(),
            projection: BTreeMap::new(),
            kind: PhantomData,
        }
    }

    pub fn push(&mut self, value: T) {
        let key = value.history_key();
        self.record_projection(
            value.history_id(),
            value.history_order().0,
            Some(value.clone()),
        );
        let change = match self.changes.get(&key) {
            Some(HistoryChange::Upsert(_)) => HistoryChange::Upsert(value),
            Some(HistoryChange::Recreate(_) | HistoryChange::Delete) => {
                HistoryChange::Recreate(value)
            }
            None => HistoryChange::Upsert(value),
        };
        self.changes.insert(key, change);
    }

    /// Removes one entity by its composite key and records its projection tombstone.
    pub fn remove_key(&mut self, key: &T::Key, seq: Seq) -> bool {
        let id = match self.changes.get(key) {
            Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) => {
                Some(value.history_id())
            }
            Some(HistoryChange::Delete) => None,
            None => self
                .base
                .by_key
                .get(key)
                .map(|entry| entry.value.history_id()),
        };
        let Some(id) = id else {
            return false;
        };
        self.record_projection(id, seq, None);
        if self.base.by_key.contains_key(key) {
            self.changes.insert(*key, HistoryChange::Delete);
        } else {
            self.changes.remove(key);
        }
        true
    }

    /// Removes only the indexed identifiers in the named scopes. Every scope is
    /// checked before the first change, so an incomplete scope rejects the whole
    /// cascade without leaving a partial overlay.
    pub fn remove_scopes(&mut self, scopes: &HashSet<Id>, seq: Seq) -> Result<(), HistoryError> {
        for scope in scopes {
            if !self.base.complete && !self.base.complete_scopes.contains(scope) {
                return Err(HistoryError::IncompleteScope(*scope));
            }
        }
        let mut keys = BTreeSet::new();
        for scope in scopes {
            if let Some(scope_ids) = self.base.by_scope.get(scope) {
                for key in scope_ids {
                    #[cfg(test)]
                    overlay::probes::record_history_scope_id();
                    match self.changes.get(key) {
                        Some(HistoryChange::Delete) => continue,
                        Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value))
                            if value.history_scope() != *scope =>
                        {
                            continue;
                        }
                        _ => {
                            keys.insert(*key);
                        }
                    }
                }
            }
        }
        for (key, change) in &self.changes {
            let (HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) = change else {
                continue;
            };
            if scopes.contains(&value.history_scope()) && keys.insert(*key) {
                #[cfg(test)]
                overlay::probes::record_history_scope_id();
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
                .or_else(|| {
                    self.base
                        .by_key
                        .get(&key)
                        .map(|entry| entry.value.history_id())
                })
                .expect("a scoped key names a live entity");
            self.record_projection(id, seq, None);
            if self.base.by_key.contains_key(&key) {
                self.changes.insert(key, HistoryChange::Delete);
            } else {
                self.changes.remove(&key);
            }
        }
        Ok(())
    }

    pub fn materialize(&self) -> HistoryCollection<T> {
        let mut collection = self.base.clone();
        collection.apply(&self.clone().into_delta());
        collection
    }

    pub fn into_delta(self) -> HistoryDelta<T> {
        HistoryDelta {
            changes: self.changes,
            projection: self.projection,
        }
    }

    /// Returns how many entity keys this overlay has touched.
    #[cfg(any(test, feature = "test-support"))]
    pub fn changed_len(&self) -> usize {
        self.changes.len()
    }

    fn record_projection(&mut self, id: Id, seq: Seq, value: Option<T>) {
        if self.projection.get(&id).is_none_or(|old| seq >= old.seq) {
            self.projection
                .insert(id, HistoryProjectionChange { seq, value });
        }
    }
}

impl<'a, T: HistoryEntity, H: EntityKind<Key = T::Key>> HistoryOverlay<'a, T, H> {
    pub fn get(&self, key: &T::Key, read_set: &ReadSet) -> Lookup<&T, H> {
        match self.changes.get(key) {
            Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) => {
                Lookup::Loaded(value)
            }
            Some(HistoryChange::Delete) => Lookup::Absent,
            None if read_set.contains::<H>(key) => self
                .base
                .get_keyed(key)
                .map_or(Lookup::Absent, Lookup::Loaded),
            None => Lookup::NotLoaded(super::access::EntityKey { key: *key }),
        }
    }
}

impl<'a, T: HistoryEntity, H: EntityKind<Key = (Id, Id)>> HistoryOverlay<'a, T, H> {
    /// Looks up the earliest entity for one `(id, scope)` pair, following the
    /// batch's changes first and then the base.
    pub fn get_first(&self, id: Id, scope: Id, read_set: &ReadSet) -> Lookup<&T, H> {
        if !read_set.contains::<H>(&(id, scope)) {
            return Lookup::NotLoaded(super::access::EntityKey { key: (id, scope) });
        }
        let mut best: Option<(HistoryOrder, &T)> = None;
        if let Some(orders) = self.base.by_id.get(&(id, scope)) {
            for order in orders {
                let key = self.base.by_order[order];
                match self.changes.get(&key) {
                    Some(HistoryChange::Delete) => continue,
                    Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) => {
                        best = Some((*order, value));
                        break;
                    }
                    None => {
                        best = Some((*order, &self.base.by_key[&key].value));
                        break;
                    }
                }
            }
        }
        for change in self.changes.values() {
            let (HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) = change else {
                continue;
            };
            if value.history_id() != id || value.history_scope() != scope {
                continue;
            }
            let order = value.history_order();
            if best.is_none_or(|(known, _)| order < known) {
                best = Some((order, value));
            }
        }
        best.map_or(Lookup::Absent, |(_, value)| Lookup::Loaded(value))
    }
}

impl<'a, T: HistoryEntity, H: EntityKind> HistoryOverlay<'a, T, H> {
    /// Looks up the entity at one cursor within a Conversation.
    ///
    /// A `(scope, seq)` read names no entity ID, so it cannot be expressed as
    /// a read-set entry. The read is allowed only when the scope is complete in
    /// the base: the batch's preload must carry the whole Conversation, the
    /// same promise a Conversation cascade already makes. A change in this
    /// overlay never makes an incomplete scope readable.
    pub fn get_at(&self, scope: Id, seq: Seq) -> Result<Option<&T>, HistoryError> {
        if !self.base.cursor_complete(scope, seq) {
            return Err(HistoryError::IncompleteScope(scope));
        }
        let mut best: Option<&T> = None;
        for change in self.changes.values() {
            let (HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) = change else {
                continue;
            };
            if value.history_scope() == scope
                && value.history_order().0 == seq
                && best.is_none_or(|known| value.history_order() < known.history_order())
            {
                best = Some(value);
            }
        }
        if let Some(value) = best {
            return Ok(Some(value));
        }
        let Some(base) = self.base.get_at(scope, seq)? else {
            return Ok(None);
        };
        Ok(match self.changes.get(&base.history_key()) {
            Some(HistoryChange::Delete) => None,
            Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value))
                if value.history_order().0 == seq =>
            {
                Some(value)
            }
            Some(HistoryChange::Upsert(_) | HistoryChange::Recreate(_)) => None,
            None => Some(base),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(value: i64) -> Seq {
        Seq::from_i64(value).unwrap()
    }

    fn file(id: Id, chat: Id, seq_value: i64, name: &str) -> FileView {
        FileView {
            id,
            chat,
            name: name.to_owned(),
            media_type: "text/csv".to_owned(),
            size: 7,
            sha256: "a".repeat(64),
            author: neha::record::Author::User(Id::new()),
            acting: None,
            at: neha::time::Timestamp::UNIX_EPOCH,
            seq: seq(seq_value),
        }
    }

    fn ids(files: &HistoryCollection<FileView>) -> Vec<Id> {
        files.iter().map(|file| file.id).collect()
    }

    #[test]
    fn upsert_uses_the_new_cursor_without_changing_scope() {
        let scope = Id::new();
        let first = Id::new();
        let second = Id::new();
        let mut files = HistoryCollection::from_complete([
            file(first, scope, 1, "first"),
            file(second, scope, 2, "second"),
        ]);
        let updated = file(first, scope, 3, "updated");
        let mut delta = HistoryDelta::default();
        delta
            .changes
            .insert((first, scope), HistoryChange::Upsert(updated.clone()));
        files.apply(&delta);
        assert_eq!(ids(&files), vec![second, first]);
        assert_eq!(files.get_keyed(&(first, scope)), Some(&updated));
        assert_eq!(
            files.remove_scopes(&HashSet::from([scope])).unwrap().len(),
            2
        );
        assert!(files.is_empty());
    }

    #[test]
    fn cross_chat_id_reuse_coexists_and_scope_delete_isolated() {
        let first_scope = Id::new();
        let second_scope = Id::new();
        let first = Id::new();
        let original = file(first, first_scope, 1, "first");
        let foreign = file(first, second_scope, 2, "foreign");
        let mut files = HistoryCollection::from_complete([original.clone()]);
        files.push(foreign.clone());
        assert_eq!(files.len(), 2);
        assert_eq!(files.get_keyed(&(first, first_scope)), Some(&original));
        assert_eq!(files.get_keyed(&(first, second_scope)), Some(&foreign));

        let mut delta = HistoryDelta::default();
        let updated_foreign = file(first, second_scope, 3, "updated");
        delta.changes.insert(
            (first, second_scope),
            HistoryChange::Upsert(updated_foreign.clone()),
        );
        files.apply(&delta);
        assert_eq!(files.get_keyed(&(first, first_scope)), Some(&original));
        assert_eq!(
            files.get_keyed(&(first, second_scope)),
            Some(&updated_foreign)
        );

        assert_eq!(
            files
                .remove_scopes(&HashSet::from([first_scope]))
                .unwrap()
                .len(),
            1
        );
        assert!(files.get_keyed(&(first, first_scope)).is_none());
        assert_eq!(
            files.get_keyed(&(first, second_scope)),
            Some(&updated_foreign)
        );
    }

    #[test]
    fn delete_recreate_and_duplicate_push_are_last_wins() {
        let chat = Id::new();
        let first = Id::new();
        let second = Id::new();
        let third = Id::new();
        let mut files = HistoryCollection::from_complete([
            file(first, chat, 1, "first"),
            file(second, chat, 2, "second"),
            file(third, chat, 3, "third"),
        ]);

        let mut delta = HistoryDelta::default();
        delta.changes.insert((second, chat), HistoryChange::Delete);
        files.apply(&delta);
        assert_eq!(ids(&files), vec![first, third]);

        let recreated = file(second, chat, 4, "recreated");
        delta.changes.clear();
        delta
            .changes
            .insert((second, chat), HistoryChange::Recreate(recreated.clone()));
        files.apply(&delta);
        assert_eq!(ids(&files), vec![first, third, second]);
        assert_eq!(files.get_keyed(&(second, chat)), Some(&recreated));

        let last = file(first, chat, 5, "last");
        files.push(last.clone());
        assert_eq!(ids(&files), vec![third, second, first]);
        assert_eq!(files.get_keyed(&(first, chat)), Some(&last));
        assert_eq!(files.len(), 3);
    }

    #[test]
    fn equal_cursors_use_the_id_tie_break() {
        let chat = Id::new();
        let first = Id::new();
        let second = Id::new();
        let mut expected = vec![first, second];
        expected.sort_unstable();
        let files = HistoryCollection::from_complete([
            file(second, chat, 1, "second"),
            file(first, chat, 1, "first"),
        ]);
        assert_eq!(ids(&files), expected);
    }

    #[test]
    fn projection_log_keeps_add_then_delete_when_net_changes_are_empty() {
        let chat = Id::new();
        let id = Id::new();
        let files = HistoryCollection::default();
        let mut overlay = HistoryOverlay::<FileView, super::super::access::Files>::new(&files);
        overlay.push(file(id, chat, 2, "added"));
        overlay
            .remove_scopes(&HashSet::from([chat]), seq(3))
            .unwrap();

        let delta = overlay.into_delta();
        assert!(delta.changes.is_empty());
        let projection = delta.projection.get(&id).unwrap();
        assert_eq!(projection.seq, seq(3));
        assert_eq!(projection.value, None);
    }

    #[test]
    fn projection_log_repeated_cleanup_does_not_replace_a_later_write() {
        let chat_a = Id::new();
        let chat_b = Id::new();
        let id = Id::new();
        let files = HistoryCollection::from_complete([file(id, chat_a, 1, "first")]);
        let mut overlay = HistoryOverlay::<FileView, super::super::access::Files>::new(&files);
        overlay
            .remove_scopes(&HashSet::from([chat_a]), seq(2))
            .unwrap();
        let written = file(id, chat_b, 3, "written");
        overlay.push(written.clone());
        overlay
            .remove_scopes(&HashSet::from([chat_a]), seq(4))
            .unwrap();

        let projection = overlay.into_delta().projection.remove(&id).unwrap();
        assert_eq!(projection.seq, seq(3));
        assert_eq!(projection.value, Some(written));
    }

    #[test]
    fn serde_keeps_same_chat_last_wins_and_cross_chat_coexistence() {
        let chat = Id::new();
        let first = file(Id::new(), chat, 1, "first");
        let second = file(Id::new(), chat, 2, "second");
        let files = HistoryCollection::from_complete([first.clone(), second.clone()]);
        let encoded = serde_json::to_vec(&files).unwrap();
        let legacy = serde_json::to_vec(&vec![first.clone(), second.clone()]).unwrap();
        assert_eq!(encoded, legacy);

        let decoded: HistoryCollection<FileView> = serde_json::from_slice(&legacy).unwrap();
        assert_eq!(decoded, files);
        assert_eq!(decoded.get(chat, first.id), Some(&first));

        let last = file(first.id, chat, 3, "last");
        let duplicate =
            serde_json::to_vec(&vec![first.clone(), last.clone(), second.clone()]).unwrap();
        let decoded: HistoryCollection<FileView> = serde_json::from_slice(&duplicate).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded.get(chat, first.id), Some(&last));
        assert_eq!(ids(&decoded), vec![second.id, first.id]);

        let foreign_chat = Id::new();
        let foreign = file(first.id, foreign_chat, 4, "foreign");
        let legacy = serde_json::to_vec(&vec![first.clone(), foreign.clone()]).unwrap();
        let decoded: HistoryCollection<FileView> = serde_json::from_slice(&legacy).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded.get(chat, first.id), Some(&first));
        assert_eq!(decoded.get(foreign_chat, first.id), Some(&foreign));

        let mut partial = HistoryCollection::preloaded([first], HashSet::new());
        assert_eq!(partial.try_iter().err(), Some(HistoryError::Incomplete));
        assert_eq!(partial.retain(|_| true), Err(HistoryError::Incomplete));
        assert!(serde_json::to_vec(&partial).is_err());
    }

    fn message(id: Id, chat: Id, seq_value: i64) -> MessageView {
        MessageView {
            id,
            chat,
            author: neha::record::Author::User(Id::new()),
            acting: None,
            text: "hello".to_owned(),
            file: None,
            files: Vec::new(),
            card: None,
            app_context: Vec::new(),
            at: neha::time::Timestamp::UNIX_EPOCH,
            seq: seq(seq_value),
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: None,
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,
            automation: None,
        }
    }

    #[test]
    fn clear_and_shrink_releases_large_collections_and_keeps_small_ones() {
        let chat = Id::new();
        let mut files = HistoryCollection::from_complete(
            (0..128).map(|index| file(Id::new(), chat, index + 1, &format!("file-{index}"))),
        );
        assert!(files.by_key.capacity() > 64);
        assert!(files.by_id.capacity() > 64);
        assert!(files.by_scope_order.capacity() > 64);
        files.clear_and_shrink(64);
        assert!(files.is_empty());
        assert_eq!(files.iter().count(), 0);
        assert!(files.by_key.capacity() <= 64);
        assert!(files.by_order.is_empty());
        assert!(files.by_id.capacity() <= 64);
        assert!(files.by_scope_order.capacity() <= 64);

        let mut small = HistoryCollection::from_complete([file(Id::new(), chat, 1, "small")]);
        let before = [
            small.by_key.capacity(),
            small.by_scope.capacity(),
            small.by_id.capacity(),
            small.by_scope_order.capacity(),
        ];
        assert!(before.iter().all(|capacity| *capacity <= 64));
        small.clear_and_shrink(64);
        assert!(small.is_empty());
        assert_eq!(
            [
                small.by_key.capacity(),
                small.by_scope.capacity(),
                small.by_id.capacity(),
                small.by_scope_order.capacity(),
            ],
            before
        );
    }

    #[test]
    fn evict_cold_history_releases_large_history_allocations() {
        let chat = Id::new();
        let mut state = crate::state::State {
            messages: HistoryCollection::from_complete(
                (0..128).map(|index| message(Id::new(), chat, index + 1)),
            ),
            files: HistoryCollection::from_complete(
                (0..128).map(|index| file(Id::new(), chat, index + 1, &format!("file-{index}"))),
            ),
            ..crate::state::State::default()
        };

        state.evict_cold_history();

        assert!(state.messages.is_empty());
        assert!(state.files.is_empty());
        assert!(state.messages.by_key.capacity() <= 64);
        assert!(state.files.by_key.capacity() <= 64);
        assert!(state.files.by_id.capacity() <= 64);
        assert!(state.files.by_scope_order.capacity() <= 64);
    }
}
