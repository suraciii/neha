//! Cold history logs: cursor-, identity-, and scope-indexed collections plus
//! the batch point-write log the cold store folds into a delta.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map};
use std::hash::Hash;

use neha::id::Id;
use neha::seq::Seq;
use thiserror::Error;

use crate::state::{FileView, MessageView};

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

/// A history invariant or a cursor the batch's cold read did not load.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum HistoryError {
    /// The batch's read set did not load this Conversation cursor.
    ///
    /// The wording matches the reducer's point-read [`crate::state::Lookup::NotLoaded`]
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

    /// Returns the earliest entity with one identity in one scope from the
    /// pending writes or the base.
    pub(crate) fn value_by_id_scope<'a>(
        &'a self,
        base: &'a HistoryLog<T>,
        id: Id,
        scope: Id,
    ) -> Option<&'a T> {
        value_by_id_scope_in(&self.changes, base, id, scope)
    }
}

/// Returns the earliest entity with one identity in one scope from pending
/// changes or the base log, matching [`HistoryLog::get_first`].
fn value_by_id_scope_in<'a, T: HistoryEntity>(
    changes: &'a BTreeMap<T::Key, HistoryChange<T>>,
    base: &'a HistoryLog<T>,
    id: Id,
    scope: Id,
) -> Option<&'a T> {
    let mut best: Option<(HistoryOrder, &T)> = None;
    if let Some(orders) = base.by_id.get(&(id, scope)) {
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
        if value.history_id() != id || value.history_scope() != scope {
            continue;
        }
        let order = value.history_order();
        if best.is_none_or(|(known, _)| order < known) {
            best = Some((order, value));
        }
    }
    best.map(|(_, value)| value)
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
/// cold-read that `(scope, seq)` cursor. Iteration covers the loaded rows.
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
    pub fn from_cold_read(
        values: impl IntoIterator<Item = T>,
        complete_cursors: impl IntoIterator<Item = (Id, Seq)>,
    ) -> Self {
        let mut log = Self::from_complete(values);
        log.complete = false;
        log.complete_cursors = complete_cursors.into_iter().collect();
        log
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

/// Point-write log for one history collection inside an event batch.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LogWrites<T: HistoryEntity> {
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
    pub(super) fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.projection.is_empty()
    }

    pub(super) fn push(&mut self, value: T) {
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

    pub(super) fn remove_key(&mut self, key: &T::Key, seq: Seq, base: &HistoryLog<T>) -> bool {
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

    pub(super) fn remove_scopes(&mut self, scopes: &HashSet<Id>, seq: Seq, base: &HistoryLog<T>) {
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

    /// Reports whether this batch already wrote or deleted one `(id, scope)`
    /// entity, which makes the batch authoritative regardless of the read set.
    pub(super) fn touches_id_scope(&self, base: &HistoryLog<T>, id: Id, scope: Id) -> bool {
        self.changes.iter().any(|(key, change)| match change {
            HistoryChange::Upsert(value) | HistoryChange::Recreate(value) => {
                value.history_id() == id && value.history_scope() == scope
            }
            HistoryChange::Delete => base
                .get_keyed(key)
                .is_some_and(|value| value.history_id() == id && value.history_scope() == scope),
        })
    }

    /// Returns one entity at a storage key from the pending writes or the base.
    pub(super) fn value_at_keyed<'a>(
        &'a self,
        base: &'a HistoryLog<T>,
        key: &T::Key,
    ) -> Option<&'a T> {
        match self.changes.get(key) {
            Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) => Some(value),
            Some(HistoryChange::Delete) => None,
            None => base.get_keyed(key),
        }
    }

    /// Returns the pending change for one storage key, when this batch touched
    /// it at all.
    pub(super) fn change(&self, key: &T::Key) -> Option<&HistoryChange<T>> {
        self.changes.get(key)
    }

    /// Returns the earliest entity with one identity in one scope from the
    /// pending writes or the base.
    pub(crate) fn value_by_id_scope<'a>(
        &'a self,
        base: &'a HistoryLog<T>,
        id: Id,
        scope: Id,
    ) -> Option<&'a T> {
        value_by_id_scope_in(&self.changes, base, id, scope)
    }

    /// Returns every base and pending entity in cursor order.
    pub(super) fn values<'a>(&'a self, base: &'a HistoryLog<T>) -> Vec<&'a T> {
        let mut values: Vec<&T> = base
            .iter()
            .filter(|value| !self.changes.contains_key(&value.history_key()))
            .collect();
        values.extend(self.changes.values().filter_map(|change| match change {
            HistoryChange::Upsert(value) | HistoryChange::Recreate(value) => Some(value),
            HistoryChange::Delete => None,
        }));
        values.sort_by_key(|value| value.history_order());
        values
    }

    pub(super) fn into_delta(self) -> HistoryDelta<T> {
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

impl LogWrites<MessageView> {
    /// Reads the Message at one Conversation cursor from the pending writes or
    /// a cold-read snapshot.
    pub(super) fn message_at<'a>(
        &'a self,
        base: &'a MessageLog,
        chat: Id,
        seq: Seq,
    ) -> Result<Option<&'a MessageView>, HistoryError> {
        if !base.cursor_complete(chat, seq) {
            return Err(HistoryError::NotLoaded(chat, seq));
        }
        let mut best: Option<&MessageView> = None;
        for change in self.changes.values() {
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
        let Some(base) = base.get_at(chat, seq)? else {
            return Ok(None);
        };
        Ok(match self.changes.get(&base.history_key()) {
            Some(HistoryChange::Delete) => None,
            Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value))
                if value.seq == seq =>
            {
                Some(value)
            }
            Some(HistoryChange::Upsert(_) | HistoryChange::Recreate(_)) => None,
            None => Some(base),
        })
    }
}
