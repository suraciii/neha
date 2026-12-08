//! Composite-key history with cursor order and Conversation-scoped indexes.
//!
//! A complete collection can be serialized as the same plain array older
//! snapshots stored. Partial preloads keep point lookup available without
//! pretending that an iteration or cascade over the whole collection is safe.
//! A File is keyed by `(file_id, chat)`, so the same ID may exist in different
//! Conversations. Writes to one key are last-wins and never move another key.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map};
use std::marker::PhantomData;

use neha::id::Id;
use neha::seq::Seq;
use serde::{Deserialize, Deserializer, Serialize, Serializer, ser::SerializeSeq};
use thiserror::Error;

use super::FileView;
use super::access::{EntityKind, Lookup, ReadSet};
#[cfg(test)]
use super::overlay;

/// The stable cursor, ID, and Chat tie-breaker for one history entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct HistoryOrder(pub(crate) Seq, pub(crate) Id, pub(crate) Id);

/// The stable identity of one history entity within its Conversation.
pub(crate) type HistoryKey = (Id, Id);

/// The identity, cursor order, and scope index an entity contributes.
pub(crate) trait HistoryEntity: Clone {
    /// The stable identifier used for point lookup.
    fn history_id(&self) -> Id;
    /// The cursor order; the ID breaks ties between equal cursors.
    fn history_order(&self) -> HistoryOrder;
    /// The Conversation whose cascade removes this entity.
    fn history_scope(&self) -> Id;

    /// The composite point-lookup key.
    fn history_key(&self) -> HistoryKey {
        (self.history_id(), self.history_scope())
    }
}

impl HistoryEntity for FileView {
    fn history_id(&self) -> Id {
        self.id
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
pub(crate) enum HistoryError {
    /// The operation needs every entity, but the collection is partial.
    #[error("history collection is incomplete")]
    Incomplete,
    /// The cascade needs every entity in this Conversation.
    #[error("history scope {0} is incomplete")]
    IncompleteScope(Id),
}

/// The final after-image or tombstone for one touched history identifier.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum HistoryChange<T> {
    /// Insert a new entity or replace one in its current Conversation.
    Upsert(T),
    /// Replace an entity removed earlier in the same batch, at its new cursor.
    Recreate(T),
    /// The entity is absent after the batch.
    Delete,
}

/// The last projection-visible write or deletion for one entity ID.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HistoryProjectionChange<T> {
    /// The event sequence that produced this after-image or tombstone.
    pub(crate) seq: Seq,
    /// The after-image, or `None` for a deletion.
    pub(crate) value: Option<T>,
}

/// Touched history identifiers and the independent single-ID projection log.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HistoryDelta<T> {
    /// One final change per touched identifier.
    pub(crate) changes: BTreeMap<HistoryKey, HistoryChange<T>>,
    /// The last actual write or deletion per projection primary key.
    pub(crate) projection: BTreeMap<Id, HistoryProjectionChange<T>>,
}

impl<T> Default for HistoryDelta<T> {
    fn default() -> Self {
        Self {
            changes: BTreeMap::new(),
            projection: BTreeMap::new(),
        }
    }
}

impl<T: HistoryEntity> HistoryDelta<T> {
    /// Returns whether this delta changes no history entity.
    pub(crate) fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Applies only touched identifiers without cloning the collection.
    pub(crate) fn apply_to(&self, state: &mut HistoryCollection<T>) {
        if self.is_empty() {
            return;
        }
        state.apply(self);
    }

    /// Applies the delta to a clone of `base` for the State A/B check.
    #[cfg(test)]
    pub(crate) fn materialize(&self, base: &HistoryCollection<T>) -> HistoryCollection<T> {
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

/// Entities keyed by ID, cursor order, and Conversation scope.
///
/// Point reads need no completeness promise. Iteration and whole-collection
/// mutation do; partial callers use `try_iter` or scope cascades whose scopes
/// were explicitly preloaded.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryCollection<T> {
    by_key: HashMap<HistoryKey, HistoryEntry<T>>,
    by_order: BTreeMap<HistoryOrder, HistoryKey>,
    by_scope: HashMap<Id, BTreeSet<HistoryKey>>,
    complete: bool,
    complete_scopes: HashSet<Id>,
}

impl<T> Default for HistoryCollection<T> {
    fn default() -> Self {
        Self {
            by_key: HashMap::new(),
            by_order: BTreeMap::new(),
            by_scope: HashMap::new(),
            complete: true,
            complete_scopes: HashSet::new(),
        }
    }
}

// State publicly exposes the collection, while its mutation API stays crate-private.
#[allow(private_bounds)]
impl<T: HistoryEntity> HistoryCollection<T> {
    /// Rebuilds a complete collection from its legacy array representation.
    pub(crate) fn from_complete(values: impl IntoIterator<Item = T>) -> Self {
        let mut collection = Self::default();
        for value in values {
            collection.push(value);
        }
        collection
    }

    /// Builds a partial collection and records the scopes known to be complete.
    #[allow(dead_code)]
    pub(crate) fn preloaded(
        values: impl IntoIterator<Item = T>,
        complete_scopes: impl IntoIterator<Item = Id>,
    ) -> Self {
        let mut collection = Self::from_complete(values);
        collection.complete = false;
        collection.complete_scopes = complete_scopes.into_iter().collect();
        collection
    }

    /// Returns the number of retained entities.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// Returns whether no entities are retained.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// Looks up one `(id, chat)` key without requiring a complete collection.
    pub fn get(&self, chat: Id, id: Id) -> Option<&T> {
        self.by_key.get(&(id, chat)).map(|entry| &entry.value)
    }

    /// Iterates a complete collection in cursor order.
    ///
    /// Partial preloads must use `try_iter` so omission is reported rather
    /// than silently returning an incomplete history.
    pub fn iter(&self) -> HistoryIter<'_, T> {
        self.try_iter()
            .expect("cannot iterate an incomplete history collection")
    }

    /// Iterates a complete collection in cursor order, or reports a preload gap.
    pub(crate) fn try_iter(&self) -> Result<HistoryIter<'_, T>, HistoryError> {
        if !self.complete {
            return Err(HistoryError::Incomplete);
        }
        Ok(HistoryIter {
            orders: self.by_order.values(),
            by_key: &self.by_key,
        })
    }

    /// Inserts an entity, or replaces the same `(id, chat)` key. The same ID in
    /// another Chat is a distinct entity and remains independently addressable.
    pub(crate) fn push(&mut self, value: T) {
        let key = value.history_key();
        self.remove_value(&key);
        self.insert_value(value);
    }

    /// Removes one entity by identifier.
    #[allow(dead_code)]
    pub(crate) fn remove(&mut self, key: &HistoryKey) -> Option<T> {
        self.remove_value(key)
    }

    /// Retains only entities accepted by `keep` in a complete collection.
    #[allow(dead_code)]
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) -> Result<(), HistoryError> {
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
    pub(crate) fn remove_scopes(&mut self, scopes: &HashSet<Id>) -> Result<Vec<T>, HistoryError> {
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
    pub(crate) fn apply(&mut self, delta: &HistoryDelta<T>) {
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

    fn insert_value(&mut self, value: T) {
        let key = value.history_key();
        let order = value.history_order();
        let scope = value.history_scope();
        self.by_key.insert(key, HistoryEntry { order, value });
        self.by_order.insert(order, key);
        self.by_scope.entry(scope).or_default().insert(key);
    }

    fn remove_value(&mut self, key: &HistoryKey) -> Option<T> {
        let entry = self.by_key.remove(key)?;
        self.by_order.remove(&entry.order);
        let scope = entry.value.history_scope();
        self.remove_scope_id(&scope, key);
        Some(entry.value)
    }

    fn remove_scope_id(&mut self, scope: &Id, key: &HistoryKey) {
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

/// Cursor-ordered iteration over a complete history collection.
pub struct HistoryIter<'a, T> {
    orders: btree_map::Values<'a, HistoryOrder, HistoryKey>,
    by_key: &'a HashMap<HistoryKey, HistoryEntry<T>>,
}

impl<'a, T> Iterator for HistoryIter<'a, T> {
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

impl<T> ExactSizeIterator for HistoryIter<'_, T> {}
impl<T> std::iter::FusedIterator for HistoryIter<'_, T> {}

/// Consuming cursor-ordered iteration over a history collection.
pub struct HistoryIntoIter<T> {
    orders: btree_map::IntoValues<HistoryOrder, HistoryKey>,
    by_key: HashMap<HistoryKey, HistoryEntry<T>>,
}

impl<T> Iterator for HistoryIntoIter<T> {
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

impl<T> ExactSizeIterator for HistoryIntoIter<T> {}
impl<T> std::iter::FusedIterator for HistoryIntoIter<T> {}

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
pub(crate) struct HistoryOverlay<'a, T, H: EntityKind> {
    base: &'a HistoryCollection<T>,
    changes: BTreeMap<HistoryKey, HistoryChange<T>>,
    projection: BTreeMap<Id, HistoryProjectionChange<T>>,
    kind: PhantomData<H>,
}

impl<'a, T: HistoryEntity, H: EntityKind<Key = HistoryKey>> HistoryOverlay<'a, T, H> {
    pub(crate) fn new(base: &'a HistoryCollection<T>) -> Self {
        Self {
            base,
            changes: BTreeMap::new(),
            projection: BTreeMap::new(),
            kind: PhantomData,
        }
    }

    pub(crate) fn get(&self, key: &HistoryKey, read_set: &ReadSet) -> Lookup<&T, H> {
        match self.changes.get(key) {
            Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) => {
                Lookup::Loaded(value)
            }
            Some(HistoryChange::Delete) => Lookup::Absent,
            None if read_set.contains::<H>(key) => self
                .base
                .get(key.1, key.0)
                .map_or(Lookup::Absent, Lookup::Loaded),
            None => Lookup::NotLoaded(super::access::EntityKey { key: *key }),
        }
    }

    pub(crate) fn push(&mut self, value: T) {
        let key = value.history_key();
        self.record_projection(key.0, value.history_order().0, Some(value.clone()));
        let change = match self.changes.get(&key) {
            Some(HistoryChange::Upsert(_)) => HistoryChange::Upsert(value),
            Some(HistoryChange::Recreate(_) | HistoryChange::Delete) => {
                HistoryChange::Recreate(value)
            }
            None => HistoryChange::Upsert(value),
        };
        self.changes.insert(key, change);
    }

    /// Removes only the indexed identifiers in the named scopes. Every scope is
    /// checked before the first change, so an incomplete scope rejects the whole
    /// cascade without leaving a partial overlay.
    pub(crate) fn remove_scopes(
        &mut self,
        scopes: &HashSet<Id>,
        seq: Seq,
    ) -> Result<(), HistoryError> {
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
            self.record_projection(key.0, seq, None);
            if self.base.by_key.contains_key(&key) {
                self.changes.insert(key, HistoryChange::Delete);
            } else {
                self.changes.remove(&key);
            }
        }
        Ok(())
    }

    pub(crate) fn materialize(&self) -> HistoryCollection<T> {
        let mut collection = self.base.clone();
        collection.apply(&self.clone().into_delta());
        collection
    }

    pub(crate) fn into_delta(self) -> HistoryDelta<T> {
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
        assert_eq!(files.get(scope, first), Some(&updated));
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
        assert_eq!(files.get(first_scope, first), Some(&original));
        assert_eq!(files.get(second_scope, first), Some(&foreign));

        let mut delta = HistoryDelta::default();
        let updated_foreign = file(first, second_scope, 3, "updated");
        delta.changes.insert(
            (first, second_scope),
            HistoryChange::Upsert(updated_foreign.clone()),
        );
        files.apply(&delta);
        assert_eq!(files.get(first_scope, first), Some(&original));
        assert_eq!(files.get(second_scope, first), Some(&updated_foreign));

        assert_eq!(
            files
                .remove_scopes(&HashSet::from([first_scope]))
                .unwrap()
                .len(),
            1
        );
        assert!(files.get(first_scope, first).is_none());
        assert_eq!(files.get(second_scope, first), Some(&updated_foreign));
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
        assert_eq!(files.get(chat, second), Some(&recreated));

        let last = file(first, chat, 5, "last");
        files.push(last.clone());
        assert_eq!(ids(&files), vec![third, second, first]);
        assert_eq!(files.get(chat, first), Some(&last));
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
        let encoded = serde_cbor_2::to_vec(&files).unwrap();
        let legacy = serde_cbor_2::to_vec(&vec![first.clone(), second.clone()]).unwrap();
        assert_eq!(encoded, legacy);

        let decoded: HistoryCollection<FileView> = serde_cbor_2::from_slice(&legacy).unwrap();
        assert_eq!(decoded, files);
        assert_eq!(decoded.get(chat, first.id), Some(&first));

        let last = file(first.id, chat, 3, "last");
        let duplicate =
            serde_cbor_2::to_vec(&vec![first.clone(), last.clone(), second.clone()]).unwrap();
        let decoded: HistoryCollection<FileView> = serde_cbor_2::from_slice(&duplicate).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded.get(chat, first.id), Some(&last));
        assert_eq!(ids(&decoded), vec![second.id, first.id]);

        let foreign_chat = Id::new();
        let foreign = file(first.id, foreign_chat, 4, "foreign");
        let legacy = serde_cbor_2::to_vec(&vec![first.clone(), foreign.clone()]).unwrap();
        let decoded: HistoryCollection<FileView> = serde_cbor_2::from_slice(&legacy).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded.get(chat, first.id), Some(&first));
        assert_eq!(decoded.get(foreign_chat, first.id), Some(&foreign));

        let mut partial = HistoryCollection::preloaded([first], HashSet::new());
        assert_eq!(partial.try_iter().err(), Some(HistoryError::Incomplete));
        assert_eq!(partial.retain(|_| true), Err(HistoryError::Incomplete));
        assert!(serde_cbor_2::to_vec(&partial).is_err());
    }
}
