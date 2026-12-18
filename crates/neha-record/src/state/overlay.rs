//! Copy-on-write state over an immutable base State.
//!
//! Point writes clone one entity. Retain records tombstones and leaves
//! survivors in the base. Every touched slot carries the sequence of the event
//! that last touched it, so consuming an overlay yields an owned, coalesced
//! [`StateDelta`] without cloning or materializing the base State.
//!
//! Ordered Vec deltas retain base indexes for point updates and removals. A
//! remove followed by a push of the same ID is one append whose
//! [`VecAppend::replaces_base`] names the old base slot: materialization removes
//! that slot and appends the final value, preserving the direct reducer's
//! move-to-end order without emitting a tombstone plus a second entity ID.
//!
//! Duplicate positional IDs are preserved exactly as the direct reducer's Vec
//! and order-vector operations produce them. [`StateDelta::duplicate_ids`] is a
//! diagnostic only: entity and projection materializers reject a duplicate
//! their primary key cannot represent. Reducer acceptance is unchanged.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;

use neha::id::Id;
use neha::seq::Seq;

use super::access::{EntityKind, Lookup, ReadSet};
use super::{MessageView, State, ThreadView};

pub use super::access::OverlayState;
pub use super::access::StateDelta;

/// Test-only counters on the same apply paths production uses.
#[cfg(test)]
pub mod probes {
    use std::cell::Cell;

    thread_local! {
        static VEC_APPLY_CALLS: Cell<usize> = const { Cell::new(0) };
        static ORDER_APPLY_CALLS: Cell<usize> = const { Cell::new(0) };
        static HISTORY_BASE_ITERATIONS: Cell<usize> = const { Cell::new(0) };
        static HISTORY_SCOPE_IDS: Cell<usize> = const { Cell::new(0) };
    }

    pub fn reset() {
        VEC_APPLY_CALLS.with(|count| count.set(0));
        ORDER_APPLY_CALLS.with(|count| count.set(0));
        HISTORY_BASE_ITERATIONS.with(|count| count.set(0));
        HISTORY_SCOPE_IDS.with(|count| count.set(0));
    }

    pub fn record_vec_apply() {
        VEC_APPLY_CALLS.with(|count| count.set(count.get() + 1));
    }

    pub fn record_order_apply() {
        ORDER_APPLY_CALLS.with(|count| count.set(count.get() + 1));
    }

    pub fn record_history_base_iteration() {
        HISTORY_BASE_ITERATIONS.with(|count| count.set(count.get() + 1));
    }

    pub fn record_history_scope_id() {
        HISTORY_SCOPE_IDS.with(|count| count.set(count.get() + 1));
    }

    pub fn vec_apply_calls() -> usize {
        VEC_APPLY_CALLS.with(Cell::get)
    }

    pub fn order_apply_calls() -> usize {
        ORDER_APPLY_CALLS.with(Cell::get)
    }

    pub fn history_base_iterations() -> usize {
        HISTORY_BASE_ITERATIONS.with(Cell::get)
    }

    pub fn history_scope_ids() -> usize {
        HISTORY_SCOPE_IDS.with(Cell::get)
    }
}

/// Test-only A/B materialization of an owned delta over its immutable base.
#[cfg(any(test, feature = "test-support"))]
pub trait MaterializeStateDelta {
    /// Applies the touched delta to a clone of `base`.
    fn materialize(&self, base: &State) -> State;
}

/// The final value of one touched slot and the event that last touched it.
#[derive(Clone, Debug, PartialEq)]
pub struct Touch<T> {
    /// The after-image after all touched events were reduced.
    pub value: T,
    /// The last event sequence that actually touched this slot.
    pub seq: Seq,
}

impl<T> Touch<T> {
    fn new(value: T, seq: Seq) -> Self {
        Self { value, seq }
    }
}

/// A coalesced after-image or tombstone for one touched entity.
#[derive(Clone, Debug, PartialEq)]
pub enum Change<T> {
    /// The entity's value after the touched events.
    Upsert(Touch<T>),
    /// The entity was removed.
    Delete {
        /// The last event sequence that touched the removal.
        seq: Seq,
    },
}

impl<T> Change<T> {
    fn upsert(value: T, seq: Seq) -> Self {
        Self::Upsert(Touch::new(value, seq))
    }

    fn delete(seq: Seq) -> Self {
        Self::Delete { seq }
    }
}

/// Touched keys in a HashMap-backed State collection.
#[derive(Clone, Debug, PartialEq)]
pub struct MapDelta<K, V> {
    /// One final change per touched key.
    pub changes: Vec<(K, Change<V>)>,
}

impl<K, V> Default for MapDelta<K, V> {
    fn default() -> Self {
        Self {
            changes: Vec::new(),
        }
    }
}

impl<K, V> MapDelta<K, V> {
    /// Applies only touched keys without cloning the map.
    pub fn apply_to(&self, state: &mut HashMap<K, V>)
    where
        K: Eq + Hash + Clone,
        V: Clone,
    {
        for (key, change) in &self.changes {
            match change {
                Change::Upsert(touch) => {
                    state.insert(key.clone(), touch.value.clone());
                }
                Change::Delete { .. } => {
                    state.remove(key);
                }
            }
        }
    }

    /// Applies point changes to a map. Used by the test-only State A/B check.
    pub fn materialize(&self, base: &HashMap<K, V>) -> HashMap<K, V>
    where
        K: Eq + Hash + Clone,
        V: Clone,
    {
        let mut state = base.clone();
        for (key, change) in &self.changes {
            match change {
                Change::Upsert(touch) => {
                    state.insert(key.clone(), touch.value.clone());
                }
                Change::Delete { .. } => {
                    state.remove(key);
                }
            }
        }
        state
    }
}

/// Touched keys in a BTreeMap-backed State collection, emitted in key order.
#[derive(Clone, Debug, PartialEq)]
pub struct BTreeMapDelta<K, V> {
    /// One final change per touched key.
    pub changes: Vec<(K, Change<V>)>,
}

impl<K, V> Default for BTreeMapDelta<K, V> {
    fn default() -> Self {
        Self {
            changes: Vec::new(),
        }
    }
}

impl<K, V> BTreeMapDelta<K, V> {
    /// Applies only touched keys without cloning the map.
    pub fn apply_to(&self, state: &mut BTreeMap<K, V>)
    where
        K: Ord + Clone,
        V: Clone,
    {
        for (key, change) in &self.changes {
            match change {
                Change::Upsert(touch) => {
                    state.insert(key.clone(), touch.value.clone());
                }
                Change::Delete { .. } => {
                    state.remove(key);
                }
            }
        }
    }

    /// Applies point changes to a map. Used by the test-only State A/B check.
    pub fn materialize(&self, base: &BTreeMap<K, V>) -> BTreeMap<K, V>
    where
        K: Ord + Clone,
        V: Clone,
    {
        let mut state = base.clone();
        for (key, change) in &self.changes {
            match change {
                Change::Upsert(touch) => {
                    state.insert(key.clone(), touch.value.clone());
                }
                Change::Delete { .. } => {
                    state.remove(key);
                }
            }
        }
        state
    }
}

/// One touched base position in an ordered Vec.
#[derive(Clone, Debug, PartialEq)]
pub struct VecBaseChange<T> {
    /// The stable entity ID at this base position.
    pub id: Id,
    /// The position in the immutable base Vec.
    pub index: usize,
    /// The final after-image or tombstone.
    pub change: Change<T>,
}

/// One appended Vec entity. `replaces_base` is set when this append coalesces
/// a remove/recreate of the same ID and therefore moves it to the end.
#[derive(Clone, Debug, PartialEq)]
pub struct VecAppend<T> {
    /// The final after-image and its last touch sequence.
    pub touch: Touch<T>,
    /// The base slot removed before this value was appended, if any.
    /// Projection materializers emit one Upsert at the final append ordinal,
    /// never a base tombstone plus a second row for the same entity ID.
    pub replaces_base: Option<usize>,
}

/// Touched base positions and appended entities of an ordered Vec.
///
/// Duplicate IDs are preserved by position, matching the direct reducer's Vec
/// semantics. [`VecDelta::duplicate_ids`] is diagnostic only; the entity and
/// projection materializers reject a primary key they cannot represent.
/// Which records the reducer accepts is unchanged.
#[derive(Clone, Debug, PartialEq)]
pub struct VecDelta<T> {
    /// Base point updates and removals, ordered by base index.
    pub base: Vec<VecBaseChange<T>>,
    /// Final appended entities, in append order.
    pub appended: Vec<VecAppend<T>>,
}

impl<T> Default for VecDelta<T> {
    fn default() -> Self {
        Self {
            base: Vec::new(),
            appended: Vec::new(),
        }
    }
}

impl<T> VecDelta<T> {
    /// Returns whether this delta changes no ordered-Vec position.
    pub fn is_empty(&self) -> bool {
        self.base.is_empty() && self.appended.is_empty()
    }

    /// Returns each entity ID that occurs more than once in this delta.
    /// This diagnostic never rewrites or deduplicates the positional delta.
    pub fn duplicate_ids(&self, id: fn(&T) -> Id) -> Vec<Id> {
        let mut seen = HashSet::new();
        let mut duplicates = Vec::new();
        for id in self
            .base
            .iter()
            .map(|change| change.id)
            .chain(self.appended.iter().map(|append| id(&append.touch.value)))
        {
            if !seen.insert(id) && !duplicates.contains(&id) {
                duplicates.push(id);
            }
        }
        duplicates
    }
}

impl<T: Clone> VecDelta<T> {
    /// Applies point replacements, removals, and appends in place.
    pub fn apply_to(&self, state: &mut Vec<T>) {
        #[cfg(test)]
        probes::record_vec_apply();
        if self.is_empty() {
            return;
        }
        for change in &self.base {
            if let Change::Upsert(touch) = &change.change {
                state[change.index] = touch.value.clone();
            }
        }
        let removed = self
            .base
            .iter()
            .filter(|change| matches!(change.change, Change::Delete { .. }))
            .map(|change| change.index)
            .chain(
                self.appended
                    .iter()
                    .filter_map(|append| append.replaces_base),
            )
            .collect::<BTreeSet<_>>();
        let mut index = 0;
        state.retain(|_| {
            let keep = !removed.contains(&index);
            index += 1;
            keep
        });
        state.extend(
            self.appended
                .iter()
                .map(|append| append.touch.value.clone()),
        );
    }

    /// Applies the delta without changing the order of untouched base values.
    /// Used by the test-only State A/B check.
    pub fn materialize(&self, base: &[T]) -> Vec<T> {
        if self.is_empty() {
            return base.to_vec();
        }
        let removed = self
            .base
            .iter()
            .filter(|change| matches!(change.change, Change::Delete { .. }))
            .map(|change| change.index)
            .chain(
                self.appended
                    .iter()
                    .filter_map(|append| append.replaces_base),
            )
            .collect::<BTreeSet<_>>();
        let replacements = self
            .base
            .iter()
            .filter_map(|change| match &change.change {
                Change::Upsert(touch) => Some((change.index, &touch.value)),
                Change::Delete { .. } => None,
            })
            .collect::<HashMap<_, _>>();
        let mut state = base
            .iter()
            .enumerate()
            .filter(|(index, _)| !removed.contains(index))
            .map(|(index, value)| {
                replacements
                    .get(&index)
                    .map_or_else(|| (*value).clone(), |replacement| (**replacement).clone())
            })
            .collect::<Vec<_>>();
        state.extend(
            self.appended
                .iter()
                .map(|append| append.touch.value.clone()),
        );
        state
    }
}

/// Touched membership changes in a HashSet-backed State collection.
#[derive(Clone, Debug, PartialEq)]
pub struct SetDelta<K> {
    /// `(key, inserted, last_touch_seq)` for each touched key.
    pub changes: Vec<(K, bool, Seq)>,
}

impl<K> Default for SetDelta<K> {
    fn default() -> Self {
        Self {
            changes: Vec::new(),
        }
    }
}

impl<K> SetDelta<K> {
    /// Applies touched membership without cloning the set.
    pub fn apply_to(&self, state: &mut HashSet<K>)
    where
        K: Eq + Hash + Clone,
    {
        for (key, inserted, _) in &self.changes {
            if *inserted {
                state.insert(key.clone());
            } else {
                state.remove(key);
            }
        }
    }

    /// Applies membership changes. Used by the test-only State A/B check.
    pub fn materialize(&self, base: &HashSet<K>) -> HashSet<K>
    where
        K: Eq + Hash + Clone,
    {
        let mut state = base.clone();
        for (key, inserted, _) in &self.changes {
            if *inserted {
                state.insert(key.clone());
            } else {
                state.remove(key);
            }
        }
        state
    }
}

/// Coalesced changes to one order vector.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OrderDelta {
    /// Newly appended IDs, including duplicates, in direct Vec::push order.
    pub appended: Vec<Id>,
    /// Removed base positions and their IDs, ordered by base index.
    pub removed: Vec<(usize, Id)>,
    /// The last event sequence that touched this order vector.
    pub seq: Option<Seq>,
}

impl OrderDelta {
    /// Returns whether this delta changes no order membership.
    pub fn is_empty(&self) -> bool {
        self.appended.is_empty() && self.removed.is_empty()
    }

    /// Applies removed base positions and appends without cloning the Vec.
    pub fn apply_to(&self, state: &mut Vec<Id>) {
        #[cfg(test)]
        probes::record_order_apply();
        if self.is_empty() {
            return;
        }
        let removed = self
            .removed
            .iter()
            .map(|(index, _)| *index)
            .collect::<BTreeSet<_>>();
        let mut index = 0;
        state.retain(|_| {
            let keep = !removed.contains(&index);
            index += 1;
            keep
        });
        state.extend(self.appended.iter().copied());
    }

    /// Applies the order delta. Used by the test-only State A/B check.
    pub fn materialize(&self, base: &[Id]) -> Vec<Id> {
        if self.is_empty() {
            return base.to_vec();
        }
        let removed = self
            .removed
            .iter()
            .map(|(index, _)| *index)
            .collect::<BTreeSet<_>>();
        base.iter()
            .enumerate()
            .filter(|(index, _)| !removed.contains(index))
            .map(|(_, id)| *id)
            .chain(self.appended.iter().copied())
            .collect()
    }
}

/// A scalar's final value when it was touched.
#[derive(Clone, Debug, PartialEq)]
pub struct ScalarDelta<T> {
    /// The final value and its last touch sequence, or `None` when untouched.
    pub value: Option<Touch<T>>,
}

impl<T> Default for ScalarDelta<T> {
    fn default() -> Self {
        Self { value: None }
    }
}

impl<T> ScalarDelta<T> {
    /// Replaces a touched scalar in place.
    pub fn apply_to(&self, state: &mut T)
    where
        T: Clone,
    {
        if let Some(touch) = &self.value {
            *state = touch.value.clone();
        }
    }

    /// Returns the scalar after applying this delta.
    pub fn get<'a>(&'a self, base: &'a T) -> T
    where
        T: Clone,
    {
        self.value
            .as_ref()
            .map_or_else(|| base.clone(), |touch| touch.value.clone())
    }
}

/// A touched Group's structural thread-map change.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupChange {
    /// The group exists with this final thread map. `removed` names base
    /// threads absent from the replacement; final thread after-images are
    /// emitted in [`GroupThreadsDelta::threads`].
    Replace {
        /// The last event sequence that replaced the group map.
        seq: Seq,
        /// Base thread IDs removed by the replacement.
        removed: Vec<Id>,
    },
    /// The group and all of its threads were removed.
    Delete {
        /// The last event sequence that removed the group.
        seq: Seq,
    },
}

/// Touched Group Threads, grouped by stable `(group, thread)` key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupThreadsDelta {
    /// Final thread after-images and tombstones outside deleted groups.
    pub threads: Vec<((Id, Id), Change<ThreadView>)>,
    /// Structural changes for touched groups.
    pub groups: Vec<(Id, GroupChange)>,
}

impl GroupThreadsDelta {
    /// Applies only touched groups and threads without cloning the index.
    pub fn apply_to(&self, state: &mut HashMap<Id, HashMap<Id, ThreadView>>) {
        for (group, change) in &self.groups {
            match change {
                GroupChange::Replace { removed, .. } => {
                    let threads = state.entry(*group).or_default();
                    for thread in removed {
                        threads.remove(thread);
                    }
                }
                GroupChange::Delete { .. } => {
                    state.remove(group);
                }
            }
        }
        for ((group, thread), change) in &self.threads {
            match change {
                Change::Upsert(touch) => {
                    state
                        .entry(*group)
                        .or_default()
                        .insert(*thread, touch.value.clone());
                }
                Change::Delete { .. } => {
                    if let Some(threads) = state.get_mut(group) {
                        threads.remove(thread);
                    }
                }
            }
        }
    }

    /// Applies group structure and thread changes. Used by the test-only A/B
    /// check and visits only the groups and threads named by the delta.
    pub fn materialize(
        &self,
        base: &HashMap<Id, HashMap<Id, ThreadView>>,
    ) -> HashMap<Id, HashMap<Id, ThreadView>> {
        let mut state = base.clone();
        for (group, change) in &self.groups {
            match change {
                GroupChange::Replace { removed, .. } => {
                    let threads = state.entry(*group).or_default();
                    for thread in removed {
                        threads.remove(thread);
                    }
                }
                GroupChange::Delete { .. } => {
                    state.remove(group);
                }
            }
        }
        for ((group, thread), change) in &self.threads {
            match change {
                Change::Upsert(touch) => {
                    state
                        .entry(*group)
                        .or_default()
                        .insert(*thread, touch.value.clone());
                }
                Change::Delete { .. } => {
                    if let Some(threads) = state.get_mut(group) {
                        threads.remove(thread);
                    }
                }
            }
        }
        state
    }
}

/// A map overlay with typed point reads and touched-key writes.
#[derive(Clone)]
pub struct OverlayMap<'a, K, V, H: EntityKind> {
    base: &'a HashMap<K, V>,
    preloaded: Option<&'a HashMap<K, V>>,
    iter_preloaded: bool,
    changes: HashMap<K, Change<V>>,
    kind: std::marker::PhantomData<H>,
}

impl<'a, K, V, H: EntityKind<Key = K>> OverlayMap<'a, K, V, H>
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    pub fn new(base: &'a HashMap<K, V>) -> Self {
        Self {
            base,
            preloaded: None,
            iter_preloaded: false,
            changes: HashMap::new(),
            kind: std::marker::PhantomData,
        }
    }

    pub fn use_preloaded(&mut self, preloaded: &'a HashMap<K, V>) {
        self.preloaded = Some(preloaded);
    }

    /// Makes preloaded entries visible to [`Self::iter`] and [`Self::values`]
    /// in addition to point lookups (used for `page_acls` and `vault_requests`,
    /// while keeping `runs` isolated from preloaded terminal Runs).
    pub fn use_preloaded_iterable(&mut self, preloaded: &'a HashMap<K, V>) {
        self.preloaded = Some(preloaded);
        self.iter_preloaded = true;
    }

    fn source_get(&self, key: &K) -> Option<&'a V> {
        self.base
            .get(key)
            .or_else(|| self.preloaded.and_then(|map| map.get(key)))
    }

    fn source_contains(&self, key: &K) -> bool {
        self.base.contains_key(key) || self.preloaded.is_some_and(|map| map.contains_key(key))
    }

    pub fn get(&self, key: &K, read_set: &ReadSet) -> Lookup<&V, H> {
        if let Some(change) = self.changes.get(key) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } => Lookup::Absent,
            };
        }
        if !read_set.contains::<H>(key) {
            return Lookup::NotLoaded(super::access::EntityKey { key: key.clone() });
        }
        self.source_get(key).map_or(Lookup::Absent, Lookup::Loaded)
    }

    /// Reads one resident entry from the overlay or base map without checking
    /// `read_set`. Callers use this only for Hot-resident subsets (such as
    /// active Runs) whose absent entries cannot satisfy an active-state check.
    pub fn get_resident(&self, key: &K) -> Option<&V> {
        match self.changes.get(key) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. }) => None,
            None => self.base.get(key),
        }
    }

    pub fn get_mut(&mut self, key: &K, read_set: &ReadSet, seq: Seq) -> Lookup<&mut V, H> {
        if !self.changes.contains_key(key) {
            if !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: key.clone() });
            }
            if let Some(value) = self.source_get(key) {
                self.changes
                    .insert(key.clone(), Change::upsert(value.clone(), seq));
            }
        }
        if let Some(Change::Upsert(touch)) = self.changes.get_mut(key) {
            touch.seq = seq;
        }
        match self.changes.get_mut(key) {
            Some(Change::Upsert(touch)) => Lookup::Loaded(&mut touch.value),
            Some(Change::Delete { .. }) | None => Lookup::Absent,
        }
    }

    pub fn get_optional(&self, key: &K, read_set: &ReadSet) -> Option<&V> {
        match self.get(key, read_set) {
            Lookup::Loaded(value) => Some(value),
            Lookup::Absent => None,
            Lookup::NotLoaded(_) => unreachable!("hot map entities are always loaded"),
        }
    }

    pub fn get_mut_optional(&mut self, key: &K, read_set: &ReadSet, seq: Seq) -> Option<&mut V> {
        match self.get_mut(key, read_set, seq) {
            Lookup::Loaded(value) => Some(value),
            Lookup::Absent => None,
            Lookup::NotLoaded(_) => unreachable!("hot map entities are always loaded"),
        }
    }

    pub fn insert(&mut self, key: K, value: V, seq: Seq) -> Option<V> {
        let previous = match self.changes.get(&key) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. }) => None,
            None => self.source_get(&key).cloned(),
        };
        self.changes.insert(key, Change::upsert(value, seq));
        previous
    }

    pub fn remove(&mut self, key: &K, seq: Seq) -> Option<V> {
        let previous = match self.changes.get(key) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. }) => None,
            None => self.source_get(key).cloned(),
        };
        if self.source_contains(key) {
            self.changes.insert(key.clone(), Change::delete(seq));
        } else {
            self.changes.remove(key);
        }
        previous
    }

    /// Removes a key the caller knows exists in the full collection.
    ///
    /// A partial base may not carry the value, so [`Self::remove`] would drop
    /// the change and applying the delta to the committed State would leave
    /// the entry behind. This records the tombstone regardless, which is what
    /// a cascade over an index that is complete when the base is not needs.
    /// It returns nothing: the caller is deleting history it cannot use, so
    /// it must not clone the removed value to answer a return nobody reads.
    ///
    /// Two cascade scopes in one batch may name the same key. The first scope
    /// to remove it owns the tombstone's sequence: the record position that
    /// ended the entity is the first deletion, not a later repetition.
    pub fn remove_known(&mut self, key: &K, seq: Seq) {
        if matches!(self.changes.get(key), Some(Change::Delete { .. })) {
            return;
        }
        self.changes.insert(key.clone(), Change::delete(seq));
    }

    pub fn entry(&mut self, key: K, seq: Seq) -> &mut V
    where
        V: Default,
    {
        if matches!(self.changes.get(&key), Some(Change::Delete { .. })) {
            self.changes
                .insert(key.clone(), Change::upsert(V::default(), seq));
        }
        if !self.changes.contains_key(&key) {
            let value = self.base.get(&key).cloned().unwrap_or_default();
            self.changes.insert(key.clone(), Change::upsert(value, seq));
        } else if let Some(Change::Upsert(touch)) = self.changes.get_mut(&key) {
            touch.seq = seq;
        }
        match self.changes.get_mut(&key) {
            Some(Change::Upsert(touch)) => &mut touch.value,
            Some(Change::Delete { .. }) | None => unreachable!("entry inserted an upsert"),
        }
    }

    pub fn entry_loaded(&mut self, key: K, read_set: &ReadSet, seq: Seq) -> Lookup<&mut V, H>
    where
        V: Default,
    {
        if matches!(self.changes.get(&key), Some(Change::Delete { .. })) {
            self.changes
                .insert(key.clone(), Change::upsert(V::default(), seq));
        }
        if !self.changes.contains_key(&key) {
            if !read_set.contains::<H>(&key) {
                return Lookup::NotLoaded(super::access::EntityKey { key });
            }
            let value = self.source_get(&key).cloned().unwrap_or_default();
            self.changes.insert(key.clone(), Change::upsert(value, seq));
        } else if let Some(Change::Upsert(touch)) = self.changes.get_mut(&key) {
            touch.seq = seq;
        }
        match self.changes.get_mut(&key) {
            Some(Change::Upsert(touch)) => Lookup::Loaded(&mut touch.value),
            Some(Change::Delete { .. }) | None => Lookup::Absent,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.base
            .iter()
            .filter(move |(key, _)| {
                !matches!(
                    self.changes.get(*key),
                    Some(Change::Delete { .. } | Change::Upsert(_))
                )
            })
            .chain(
                self.preloaded
                    .filter(|_| self.iter_preloaded)
                    .into_iter()
                    .flat_map(|map| map.iter())
                    .filter(move |(key, _)| {
                        !self.base.contains_key(*key)
                            && !matches!(
                                self.changes.get(*key),
                                Some(Change::Delete { .. } | Change::Upsert(_))
                            )
                    }),
            )
            .chain(
                self.changes
                    .iter()
                    .filter_map(|(key, change)| match change {
                        Change::Upsert(touch) => Some((key, &touch.value)),
                        Change::Delete { .. } => None,
                    }),
            )
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool, seq: Seq) {
        let removed = self
            .iter()
            .filter(|(key, value)| !keep(key, value))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in removed {
            self.remove(&key, seq);
        }
    }

    pub fn update(&mut self, mut update: impl FnMut(&K, &mut V), seq: Seq) {
        let keys = self.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
        for key in keys {
            if let Lookup::Loaded(value) = self.get_mut(&key, &ReadSet::all(), seq) {
                update(&key, value);
            }
        }
    }

    pub fn update_where(
        &mut self,
        mut filter: impl FnMut(&K, &V) -> bool,
        mut update: impl FnMut(&K, &mut V),
        seq: Seq,
    ) {
        let keys = self
            .iter()
            .filter(|(key, value)| filter(key, value))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in keys {
            if let Lookup::Loaded(value) = self.get_mut(&key, &ReadSet::all(), seq) {
                update(&key, value);
            }
        }
    }

    pub fn materialize(&self, base: &HashMap<K, V>) -> HashMap<K, V> {
        let mut state = base.clone();
        for (key, change) in &self.changes {
            match change {
                Change::Upsert(touch) => {
                    state.insert(key.clone(), touch.value.clone());
                }
                Change::Delete { .. } => {
                    state.remove(key);
                }
            }
        }
        state
    }

    pub fn into_delta(self) -> MapDelta<K, V> {
        MapDelta {
            changes: self.changes.into_iter().collect(),
        }
    }
}

/// A BTreeMap overlay with the same semantics as [`OverlayMap`].
#[derive(Clone)]
pub struct OverlayBTreeMap<'a, K, V, H: EntityKind> {
    base: &'a std::collections::BTreeMap<K, V>,
    preloaded: Option<&'a std::collections::BTreeMap<K, V>>,
    changes: HashMap<K, Change<V>>,
    kind: std::marker::PhantomData<H>,
}

impl<'a, K, V, H: EntityKind<Key = K>> OverlayBTreeMap<'a, K, V, H>
where
    K: Eq + Hash + Clone + Ord,
    V: Clone,
{
    pub fn new(base: &'a std::collections::BTreeMap<K, V>) -> Self {
        Self {
            base,
            preloaded: None,
            changes: HashMap::new(),
            kind: std::marker::PhantomData,
        }
    }

    pub fn use_preloaded(&mut self, preloaded: &'a std::collections::BTreeMap<K, V>) {
        self.preloaded = Some(preloaded);
    }

    fn source_get(&self, key: &K) -> Option<&'a V> {
        self.base
            .get(key)
            .or_else(|| self.preloaded.and_then(|map| map.get(key)))
    }

    fn source_contains(&self, key: &K) -> bool {
        self.base.contains_key(key) || self.preloaded.is_some_and(|map| map.contains_key(key))
    }

    pub fn get(&self, key: &K, _read_set: &ReadSet) -> Option<&V> {
        match self.changes.get(key) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. }) => None,
            None => self.source_get(key),
        }
    }

    pub fn get_mut(&mut self, key: &K, _read_set: &ReadSet, seq: Seq) -> Option<&mut V> {
        if !self.changes.contains_key(key)
            && let Some(value) = self.source_get(key)
        {
            self.changes
                .insert(key.clone(), Change::upsert(value.clone(), seq));
        }
        if let Some(Change::Upsert(touch)) = self.changes.get_mut(key) {
            touch.seq = seq;
        }
        match self.changes.get_mut(key) {
            Some(Change::Upsert(touch)) => Some(&mut touch.value),
            Some(Change::Delete { .. }) | None => None,
        }
    }

    pub fn insert(&mut self, key: K, value: V, seq: Seq) -> Option<V> {
        let previous = match self.changes.get(&key) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. }) => None,
            None => self.source_get(&key).cloned(),
        };
        self.changes.insert(key, Change::upsert(value, seq));
        previous
    }

    pub fn remove(&mut self, key: &K, seq: Seq) -> Option<V> {
        let previous = match self.changes.get(key) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. }) => None,
            None => self.source_get(key).cloned(),
        };
        if self.source_contains(key) {
            self.changes.insert(key.clone(), Change::delete(seq));
        } else {
            self.changes.remove(key);
        }
        previous
    }

    pub fn entry(&mut self, key: K, seq: Seq) -> &mut V
    where
        V: Default,
    {
        if matches!(self.changes.get(&key), Some(Change::Delete { .. })) {
            self.changes
                .insert(key.clone(), Change::upsert(V::default(), seq));
        }
        if !self.changes.contains_key(&key) {
            let value = self.source_get(&key).cloned().unwrap_or_default();
            self.changes.insert(key.clone(), Change::upsert(value, seq));
        } else if let Some(Change::Upsert(touch)) = self.changes.get_mut(&key) {
            touch.seq = seq;
        }
        match self.changes.get_mut(&key) {
            Some(Change::Upsert(touch)) => &mut touch.value,
            Some(Change::Delete { .. }) | None => unreachable!("entry inserted an upsert"),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        let mut entries = Vec::new();
        entries.extend(self.base.iter().filter(|(key, _)| {
            !matches!(
                self.changes.get(*key),
                Some(Change::Delete { .. } | Change::Upsert(_))
            )
        }));
        if let Some(preloaded) = self.preloaded {
            entries.extend(preloaded.iter().filter(|(key, _)| {
                !self.base.contains_key(*key)
                    && !matches!(
                        self.changes.get(*key),
                        Some(Change::Delete { .. } | Change::Upsert(_))
                    )
            }));
        }
        entries.extend(
            self.changes
                .iter()
                .filter_map(|(key, change)| match change {
                    Change::Upsert(touch) => Some((key, &touch.value)),
                    Change::Delete { .. } => None,
                }),
        );
        entries.sort_by_key(|(key, _)| *key);
        entries.into_iter()
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool, seq: Seq) {
        let removed = self
            .iter()
            .filter(|(key, value)| !keep(key, value))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in removed {
            self.remove(&key, seq);
        }
    }

    pub fn update(&mut self, mut update: impl FnMut(&K, &mut V), seq: Seq) {
        let keys = self.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
        for key in keys {
            if let Some(value) = self.get_mut(&key, &ReadSet::all(), seq) {
                update(&key, value);
            }
        }
    }

    pub fn update_where(
        &mut self,
        mut filter: impl FnMut(&K, &V) -> bool,
        mut update: impl FnMut(&K, &mut V),
        seq: Seq,
    ) {
        let keys = self
            .iter()
            .filter(|(key, value)| filter(key, value))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in keys {
            if let Some(value) = self.get_mut(&key, &ReadSet::all(), seq) {
                update(&key, value);
            }
        }
    }

    pub fn materialize(
        &self,
        base: &std::collections::BTreeMap<K, V>,
    ) -> std::collections::BTreeMap<K, V> {
        let mut state = base.clone();
        for (key, change) in &self.changes {
            match change {
                Change::Upsert(touch) => {
                    state.insert(key.clone(), touch.value.clone());
                }
                Change::Delete { .. } => {
                    state.remove(key);
                }
            }
        }
        state
    }

    pub fn into_delta(self) -> BTreeMapDelta<K, V> {
        let mut changes = self.changes.into_iter().collect::<Vec<_>>();
        changes.sort_by(|(left, _), (right, _)| left.cmp(right));
        BTreeMapDelta { changes }
    }
}

/// One touched base position in an ordered Vec overlay.
#[derive(Clone, Copy)]
enum VecSlot {
    /// The base position has a touched after-image.
    Replace(Seq),
    /// The base position was removed.
    Removed(Seq),
}

/// An ordered Vec overlay. Only touched base positions are stored; point
/// access and removal touch the first match, while retain visits every
/// surviving position in order.
#[derive(Clone)]
pub struct OverlayVec<'a, T, H: EntityKind> {
    base: &'a [T],
    preloaded: Option<&'a HashMap<Id, T>>,
    shadowed_preloaded: HashSet<Id>,
    slots: HashMap<usize, VecSlot>,
    replacements: HashMap<usize, T>,
    appended: Vec<VecAppend<T>>,
    removed_ids: HashMap<Id, BTreeSet<usize>>,
    id: fn(&T) -> Id,
    kind: std::marker::PhantomData<H>,
}

impl<'a, T, H: EntityKind<Key = Id>> OverlayVec<'a, T, H>
where
    T: Clone,
{
    pub fn new(base: &'a [T], id: fn(&T) -> Id) -> Self {
        Self {
            base,
            preloaded: None,
            shadowed_preloaded: HashSet::new(),
            slots: HashMap::new(),
            replacements: HashMap::new(),
            appended: Vec::new(),
            removed_ids: HashMap::new(),
            id,
            kind: std::marker::PhantomData,
        }
    }

    pub fn use_preloaded(&mut self, preloaded: &'a HashMap<Id, T>) {
        self.preloaded = Some(preloaded);
    }

    fn base_value(&self, index: usize) -> &T {
        match self.slots.get(&index) {
            None => &self.base[index],
            Some(VecSlot::Replace(_)) => &self.replacements[&index],
            Some(VecSlot::Removed(_)) => unreachable!("a removed slot has no value"),
        }
    }

    fn matches(&self, index: usize, key: Id) -> bool {
        match self.slots.get(&index) {
            None => (self.id)(&self.base[index]) == key,
            Some(VecSlot::Replace(_)) => (self.id)(&self.replacements[&index]) == key,
            Some(VecSlot::Removed(_)) => false,
        }
    }

    fn replace(&mut self, index: usize, seq: Seq) -> &mut T {
        match self.slots.get(&index) {
            Some(VecSlot::Replace(_)) => {}
            Some(VecSlot::Removed(_)) => unreachable!("a removed slot cannot be replaced"),
            None => {
                self.replacements.insert(index, self.base[index].clone());
                self.slots.insert(index, VecSlot::Replace(seq));
            }
        }
        if let Some(VecSlot::Replace(touched)) = self.slots.get_mut(&index) {
            *touched = seq;
        }
        self.replacements
            .get_mut(&index)
            .unwrap_or_else(|| unreachable!("a replacement slot has no value"))
    }

    fn append(&mut self, value: T, seq: Seq) {
        let id = (self.id)(&value);
        let replaces_base = self
            .removed_ids
            .get(&id)
            .and_then(|indexes| indexes.first().copied());
        self.appended.push(VecAppend {
            touch: Touch::new(value, seq),
            replaces_base,
        });
    }

    pub fn get(&self, key: &Id, read_set: &ReadSet) -> Lookup<&T, H> {
        for index in 0..self.base.len() {
            if !self.matches(index, *key) {
                continue;
            }
            if !self.slots.contains_key(&index) && !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: *key });
            }
            return Lookup::Loaded(self.base_value(index));
        }
        if let Some(append) = self
            .appended
            .iter()
            .find(|append| (self.id)(&append.touch.value) == *key)
        {
            return Lookup::Loaded(&append.touch.value);
        }
        if !self.shadowed_preloaded.contains(key)
            && let Some(value) = self.preloaded.and_then(|map| map.get(key))
        {
            if !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: *key });
            }
            return Lookup::Loaded(value);
        }
        if !read_set.contains::<H>(key) {
            Lookup::NotLoaded(super::access::EntityKey { key: *key })
        } else {
            Lookup::Absent
        }
    }

    pub fn get_mut(&mut self, key: &Id, read_set: &ReadSet, seq: Seq) -> Lookup<&mut T, H> {
        for index in 0..self.base.len() {
            if !self.matches(index, *key) {
                continue;
            }
            if !self.slots.contains_key(&index) && !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: *key });
            }
            return Lookup::Loaded(self.replace(index, seq));
        }
        if let Some(position) = self
            .appended
            .iter()
            .position(|append| (self.id)(&append.touch.value) == *key)
        {
            let append = &mut self.appended[position];
            append.touch.seq = seq;
            return Lookup::Loaded(&mut append.touch.value);
        }
        if !self.shadowed_preloaded.contains(key)
            && let Some(value) = self.preloaded.and_then(|map| map.get(key)).cloned()
        {
            if !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: *key });
            }
            self.shadowed_preloaded.insert(*key);
            self.appended.push(VecAppend {
                touch: Touch::new(value, seq),
                replaces_base: None,
            });
            return Lookup::Loaded(
                &mut self
                    .appended
                    .last_mut()
                    .expect("just pushed preloaded entry")
                    .touch
                    .value,
            );
        }
        if !read_set.contains::<H>(key) {
            Lookup::NotLoaded(super::access::EntityKey { key: *key })
        } else {
            Lookup::Absent
        }
    }

    pub fn get_optional(&self, key: &Id, read_set: &ReadSet) -> Option<&T> {
        match self.get(key, read_set) {
            Lookup::Loaded(value) => Some(value),
            Lookup::Absent => None,
            Lookup::NotLoaded(_) => unreachable!("hot ordered entities are always loaded"),
        }
    }

    pub fn get_mut_optional(&mut self, key: &Id, read_set: &ReadSet, seq: Seq) -> Option<&mut T> {
        match self.get_mut(key, read_set, seq) {
            Lookup::Loaded(value) => Some(value),
            Lookup::Absent => None,
            Lookup::NotLoaded(_) => unreachable!("hot ordered entities are always loaded"),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        (0..self.base.len())
            .filter_map(move |index| match self.slots.get(&index) {
                None => Some(&self.base[index]),
                Some(VecSlot::Replace(_)) => Some(&self.replacements[&index]),
                Some(VecSlot::Removed(_)) => None,
            })
            .chain(
                self.preloaded
                    .into_iter()
                    .flat_map(|map| map.iter())
                    .filter(move |(key, _)| {
                        !self.shadowed_preloaded.contains(*key)
                            && !(0..self.base.len()).any(|index| self.matches(index, **key))
                            && !self
                                .appended
                                .iter()
                                .any(|append| (self.id)(&append.touch.value) == **key)
                    })
                    .map(|(_, value)| value),
            )
            .chain(self.appended.iter().map(|append| &append.touch.value))
    }

    pub fn push(&mut self, value: T, seq: Seq) {
        self.append(value, seq);
    }

    pub fn remove(&mut self, key: &Id, seq: Seq) -> Option<T> {
        for index in 0..self.base.len() {
            if !self.matches(index, *key) {
                continue;
            }
            let value = match self.slots.get(&index) {
                None => self.base[index].clone(),
                Some(VecSlot::Replace(_)) => self
                    .replacements
                    .remove(&index)
                    .unwrap_or_else(|| unreachable!("a replacement slot has no value")),
                Some(VecSlot::Removed(_)) => continue,
            };
            self.removed_ids
                .entry((self.id)(&self.base[index]))
                .or_default()
                .insert(index);
            self.slots.insert(index, VecSlot::Removed(seq));
            return Some(value);
        }
        if let Some(position) = self
            .appended
            .iter()
            .position(|append| (self.id)(&append.touch.value) == *key)
        {
            let append = self.appended.remove(position);
            if let Some(index) = append.replaces_base {
                self.slots.insert(index, VecSlot::Removed(seq));
            }
            return Some(append.touch.value);
        }
        if !self.shadowed_preloaded.contains(key)
            && let Some(value) = self.preloaded.and_then(|map| map.get(key)).cloned()
        {
            self.shadowed_preloaded.insert(*key);
            return Some(value);
        }
        None
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool, seq: Seq) {
        for index in 0..self.base.len() {
            if matches!(self.slots.get(&index), Some(VecSlot::Removed(_))) {
                continue;
            }
            if keep(self.base_value(index)) {
                continue;
            }
            let id = (self.id)(self.base_value(index));
            if matches!(self.slots.get(&index), Some(VecSlot::Replace(_))) {
                self.replacements.remove(&index);
            }
            self.removed_ids.entry(id).or_default().insert(index);
            self.slots.insert(index, VecSlot::Removed(seq));
        }
        if let Some(preloaded) = self.preloaded {
            let shadowed: Vec<Id> = preloaded
                .iter()
                .filter(|(key, value)| !self.shadowed_preloaded.contains(*key) && !keep(value))
                .map(|(key, _)| *key)
                .collect();
            self.shadowed_preloaded.extend(shadowed);
        }
        let removed = self
            .appended
            .iter()
            .enumerate()
            .filter_map(|(position, append)| (!keep(&append.touch.value)).then_some(position))
            .collect::<Vec<_>>();
        for position in removed.into_iter().rev() {
            if let Some(index) = self.appended.remove(position).replaces_base {
                self.slots.insert(index, VecSlot::Removed(seq));
            }
        }
    }

    pub fn update_where(
        &mut self,
        mut filter: impl FnMut(&T) -> bool,
        mut update: impl FnMut(&mut T),
        seq: Seq,
    ) {
        for index in 0..self.base.len() {
            if matches!(self.slots.get(&index), Some(VecSlot::Removed(_)))
                || !filter(self.base_value(index))
            {
                continue;
            }
            update(self.replace(index, seq));
        }
        for append in &mut self.appended {
            if filter(&append.touch.value) {
                append.touch.seq = seq;
                update(&mut append.touch.value);
            }
        }
    }

    pub fn into_delta(self) -> VecDelta<T> {
        let Self {
            base,
            slots,
            replacements,
            appended,
            id,
            ..
        } = self;
        let replaced = appended
            .iter()
            .filter_map(|append| append.replaces_base)
            .collect::<BTreeSet<_>>();
        let mut indexes = slots.keys().copied().collect::<Vec<_>>();
        indexes.sort_unstable();
        let mut changes = Vec::with_capacity(indexes.len());
        let mut replacements = replacements;
        for index in indexes {
            match slots[&index] {
                VecSlot::Replace(seq) => {
                    let value = replacements
                        .remove(&index)
                        .expect("a replacement slot has a value");
                    let id = id(&value);
                    changes.push(VecBaseChange {
                        id,
                        index,
                        change: Change::Upsert(Touch::new(value, seq)),
                    });
                }
                VecSlot::Removed(seq) => {
                    if !replaced.contains(&index) {
                        changes.push(VecBaseChange {
                            id: id(&base[index]),
                            index,
                            change: Change::delete(seq),
                        });
                    }
                }
            }
        }
        VecDelta {
            base: changes,
            appended,
        }
    }

    pub fn materialize(&self, _base: &[T]) -> Vec<T> {
        self.iter().cloned().collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn changed_len(&self) -> usize {
        self.slots.len() + self.appended.len()
    }
}

/// A set overlay with insert/delete tombstones.
#[derive(Clone)]
pub struct OverlaySet<'a, K> {
    base: &'a HashSet<K>,
    changes: HashMap<K, (bool, Seq)>,
}

impl<'a, K: Eq + Hash + Clone> OverlaySet<'a, K> {
    pub fn new(base: &'a HashSet<K>) -> Self {
        Self {
            base,
            changes: HashMap::new(),
        }
    }

    pub fn contains(&self, key: &K) -> bool {
        self.changes
            .get(key)
            .map(|(inserted, _)| *inserted)
            .unwrap_or_else(|| self.base.contains(key))
    }

    pub fn iter(&self) -> impl Iterator<Item = &K> {
        self.base
            .iter()
            .filter(move |key| !self.changes.contains_key(*key))
            .chain(
                self.changes
                    .iter()
                    .filter_map(|(key, (inserted, _))| inserted.then_some(key)),
            )
    }

    pub fn insert(&mut self, key: K, seq: Seq) {
        self.changes.insert(key, (true, seq));
    }

    pub fn remove(&mut self, key: &K, seq: Seq) -> bool {
        let present = self.contains(key);
        if self.base.contains(key) {
            self.changes.insert(key.clone(), (false, seq));
        } else {
            self.changes.remove(key);
        }
        present
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&K) -> bool, seq: Seq) {
        let removed = self
            .iter()
            .filter(|key| !keep(key))
            .cloned()
            .collect::<Vec<_>>();
        for key in removed {
            self.remove(&key, seq);
        }
    }

    pub fn materialize(&self, base: &HashSet<K>) -> HashSet<K> {
        let mut state = base.clone();
        for (key, (inserted, _)) in &self.changes {
            if *inserted {
                state.insert(key.clone());
            } else {
                state.remove(key);
            }
        }
        state
    }

    pub fn into_delta(self) -> SetDelta<K> {
        SetDelta {
            changes: self
                .changes
                .into_iter()
                .map(|(key, (inserted, seq))| (key, inserted, seq))
                .collect(),
        }
    }
}

/// An order-vector overlay that preserves base order and append order.
#[derive(Clone)]
pub struct OverlayOrder<'a> {
    base: &'a [Id],
    appended: Vec<Id>,
    removed: BTreeSet<usize>,
    last_seq: Option<Seq>,
}

impl<'a> OverlayOrder<'a> {
    pub fn new(base: &'a [Id]) -> Self {
        Self {
            base,
            appended: Vec::new(),
            removed: BTreeSet::new(),
            last_seq: None,
        }
    }

    pub fn push(&mut self, id: Id, seq: Seq) {
        self.appended.push(id);
        self.last_seq = Some(seq);
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&Id) -> bool, seq: Seq) {
        for (index, id) in self.base.iter().enumerate() {
            if self.removed.contains(&index) {
                continue;
            }
            if !keep(id) {
                self.removed.insert(index);
            }
        }
        self.appended.retain(|id| keep(id));
        self.last_seq = Some(seq);
    }

    pub fn materialize(&self, base: &[Id]) -> Vec<Id> {
        base.iter()
            .enumerate()
            .filter(|(index, _)| !self.removed.contains(index))
            .map(|(_, id)| *id)
            .chain(self.appended.iter().copied())
            .collect()
    }

    pub fn into_delta(self) -> OrderDelta {
        OrderDelta {
            appended: self.appended,
            removed: self
                .removed
                .into_iter()
                .map(|index| (index, self.base[index]))
                .collect(),
            seq: self.last_seq,
        }
    }
}

/// A scalar overlay with base fallback.
#[derive(Clone, Default)]
pub struct OverlayScalar<T> {
    value: Option<Touch<T>>,
}

impl<T: Clone> OverlayScalar<T> {
    pub fn get(&self, base: &T) -> T {
        self.value
            .as_ref()
            .map_or_else(|| base.clone(), |touch| touch.value.clone())
    }

    pub fn set(&mut self, value: T, seq: Seq) {
        self.value = Some(Touch::new(value, seq));
    }

    pub fn into_delta(self) -> ScalarDelta<T> {
        ScalarDelta { value: self.value }
    }
}

/// The typed key for one Group Thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupThreads;

impl EntityKind for GroupThreads {
    type Key = (Id, Id);
    const NAME: &'static str = "group_threads";
    const HISTORY: bool = true;
    fn read_key(key: &Self::Key) -> Option<super::access::ReadEntity> {
        Some(super::access::ReadEntity::GroupThread {
            group: key.0,
            thread: key.1,
        })
    }
}

#[derive(Clone)]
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

/// A nested map overlay that clones one Thread rather than a Group's whole
/// thread map.
#[derive(Clone)]
pub struct OverlayNestedMap<'a, V, H: EntityKind> {
    base: &'a HashMap<Id, HashMap<Id, V>>,
    preloaded: Option<&'a HashMap<(Id, Id), V>>,
    changes: HashMap<(Id, Id), Change<V>>,
    groups: HashMap<Id, GroupDelta<V>>,
    kind: std::marker::PhantomData<H>,
}

impl<'a, V, H: EntityKind<Key = (Id, Id)>> OverlayNestedMap<'a, V, H>
where
    V: Clone,
{
    pub fn new(base: &'a HashMap<Id, HashMap<Id, V>>) -> Self {
        Self {
            base,
            preloaded: None,
            changes: HashMap::new(),
            groups: HashMap::new(),
            kind: std::marker::PhantomData,
        }
    }

    pub fn use_preloaded(&mut self, preloaded: &'a HashMap<(Id, Id), V>) {
        self.preloaded = Some(preloaded);
    }

    fn source_get(&self, key: &(Id, Id)) -> Option<&'a V> {
        self.base
            .get(&key.0)
            .and_then(|threads| threads.get(&key.1))
            .or_else(|| self.preloaded.and_then(|map| map.get(key)))
    }

    pub fn get(&self, key: &(Id, Id), read_set: &ReadSet) -> Lookup<&V, H> {
        if let Some(GroupDelta::Delete { .. }) = self.groups.get(&key.0) {
            return Lookup::Absent;
        }
        if let Some(GroupDelta::Replace { threads, .. }) = self.groups.get(&key.0) {
            return threads.get(&key.1).map_or(Lookup::Absent, Lookup::Loaded);
        }
        if let Some(change) = self.changes.get(key) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } => Lookup::Absent,
            };
        }
        if !read_set.contains::<H>(key) {
            return Lookup::NotLoaded(super::access::EntityKey { key: *key });
        }
        self.source_get(key).map_or(Lookup::Absent, Lookup::Loaded)
    }

    pub fn get_mut(&mut self, key: &(Id, Id), read_set: &ReadSet, seq: Seq) -> Lookup<&mut V, H> {
        if self.groups.contains_key(&key.0) {
            return match self.groups.get_mut(&key.0) {
                Some(GroupDelta::Delete { .. }) => Lookup::Absent,
                Some(GroupDelta::Replace {
                    threads, touched, ..
                }) => match threads.get_mut(&key.1) {
                    Some(value) => {
                        touched.insert(key.1, seq);
                        Lookup::Loaded(value)
                    }
                    None => Lookup::Absent,
                },
                None => unreachable!(),
            };
        }
        if !self.changes.contains_key(key) {
            if !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: *key });
            }
            if let Some(value) = self.source_get(key) {
                self.changes
                    .insert(*key, Change::upsert(value.clone(), seq));
            }
        }
        if let Some(Change::Upsert(touch)) = self.changes.get_mut(key) {
            touch.seq = seq;
        }
        match self.changes.get_mut(key) {
            Some(Change::Upsert(touch)) => Lookup::Loaded(&mut touch.value),
            Some(Change::Delete { .. }) | None => Lookup::Absent,
        }
    }

    pub fn insert(&mut self, group: Id, thread: Id, value: V, seq: Seq) {
        if matches!(self.groups.get(&group), Some(GroupDelta::Delete { .. })) {
            self.groups.insert(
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
        }) = self.groups.get_mut(&group)
        {
            threads.insert(thread, value);
            touched.insert(thread, seq);
            return;
        }
        self.changes
            .insert((group, thread), Change::upsert(value, seq));
    }

    pub fn replace_group(&mut self, group: Id, threads: HashMap<Id, V>, seq: Seq) {
        self.changes.retain(|(known, _), _| *known != group);
        self.groups.insert(
            group,
            GroupDelta::Replace {
                threads,
                touched: HashMap::new(),
                seq,
            },
        );
    }

    pub fn remove_group(&mut self, group: Id, seq: Seq) -> Option<HashMap<Id, V>> {
        let existed = match self.groups.get(&group) {
            Some(GroupDelta::Delete { .. }) => false,
            Some(GroupDelta::Replace { .. }) => true,
            None => {
                self.base.contains_key(&group)
                    || self.changes.keys().any(|(known, _)| *known == group)
            }
        };
        if !existed {
            if self.preloaded.is_some()
                && !matches!(self.groups.get(&group), Some(GroupDelta::Delete { .. }))
            {
                self.groups.insert(group, GroupDelta::Delete { seq });
            }
            return None;
        }
        let mut threads = self.base.get(&group).cloned().unwrap_or_default();
        if let Some(GroupDelta::Replace {
            threads: replacement,
            ..
        }) = self.groups.get(&group)
        {
            threads = replacement.clone();
        }
        for ((known, thread), change) in &self.changes {
            if *known == group {
                match change {
                    Change::Upsert(touch) => {
                        threads.insert(*thread, touch.value.clone());
                    }
                    Change::Delete { .. } => {
                        threads.remove(thread);
                    }
                }
            }
        }
        self.changes.retain(|(known, _), _| *known != group);
        self.groups.insert(group, GroupDelta::Delete { seq });
        Some(threads)
    }

    pub fn materialize(&self, base: &HashMap<Id, HashMap<Id, V>>) -> HashMap<Id, HashMap<Id, V>> {
        let mut state = base.clone();
        for (group, delta) in &self.groups {
            match delta {
                GroupDelta::Replace { threads, .. } => {
                    state.insert(*group, threads.clone());
                }
                GroupDelta::Delete { .. } => {
                    state.remove(group);
                }
            }
        }
        for ((group, thread), change) in &self.changes {
            if matches!(
                self.groups.get(group),
                Some(GroupDelta::Replace { .. } | GroupDelta::Delete { .. })
            ) {
                continue;
            }
            match change {
                Change::Upsert(touch) => {
                    state
                        .entry(*group)
                        .or_default()
                        .insert(*thread, touch.value.clone());
                }
                Change::Delete { .. } => {
                    if let Some(threads) = state.get_mut(group) {
                        threads.remove(thread);
                    }
                }
            }
        }
        state
    }
}

impl OverlayNestedMap<'_, ThreadView, GroupThreads> {
    pub fn into_delta(self) -> GroupThreadsDelta {
        let Self {
            base,
            preloaded,
            changes,
            mut groups,
            ..
        } = self;
        let mut group_ids = groups.keys().copied().collect::<Vec<_>>();
        group_ids.sort_unstable();
        let mut group_changes = Vec::with_capacity(group_ids.len());
        let mut thread_changes = changes.into_iter().collect::<Vec<_>>();
        for group in group_ids {
            match groups.remove(&group).expect("a listed group exists") {
                GroupDelta::Delete { seq } => {
                    thread_changes.retain(|(known, _)| known.0 != group);
                    if base.contains_key(&group) || preloaded.is_some() {
                        group_changes.push((group, GroupChange::Delete { seq }));
                    }
                }
                GroupDelta::Replace {
                    threads,
                    touched,
                    seq,
                } => {
                    let mut removed = base
                        .get(&group)
                        .into_iter()
                        .flat_map(|threads| threads.keys())
                        .copied()
                        .filter(|thread| !threads.contains_key(thread))
                        .collect::<Vec<_>>();
                    removed.sort_unstable();
                    group_changes.push((group, GroupChange::Replace { seq, removed }));
                    for (thread, value) in threads {
                        thread_changes.push((
                            (group, thread),
                            Change::upsert(value, touched.get(&thread).copied().unwrap_or(seq)),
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
}

/// Extracts the stable identifier of an ordered State entity.
pub fn id_of<K: EntityKind>(value: &impl IdOf<K>) -> Id {
    value.id()
}

/// Implemented by ordered State entities through the collection specification.
pub trait IdOf<K: EntityKind> {
    fn id(&self) -> Id;
}

impl IdOf<super::access::Messages> for MessageView {
    fn id(&self) -> Id {
        self.id
    }
}

impl IdOf<super::access::Approvals> for super::ApprovalView {
    fn id(&self) -> Id {
        self.approval
    }
}

impl IdOf<super::access::Rules> for super::RuleView {
    fn id(&self) -> Id {
        self.rule
    }
}

impl IdOf<super::access::Skills> for super::SkillView {
    fn id(&self) -> Id {
        self.id
    }
}

impl IdOf<super::access::Mcps> for super::McpServerView {
    fn id(&self) -> Id {
        self.server
    }
}

impl IdOf<super::access::Plugins> for super::PluginView {
    fn id(&self) -> Id {
        self.plugin
    }
}

impl IdOf<super::access::VaultEntries> for super::VaultView {
    fn id(&self) -> Id {
        self.entry
    }
}

/// Materializes an overlay into an independent State for tests.
impl OverlayState<'_> {
    #[cfg(any(test, feature = "test-support"))]
    pub fn materialize(&self) -> State {
        let mut state = self.base.clone();
        self.apply_to(&mut state);
        state
    }
}

/// The immutable base used by an overlay.
impl OverlayState<'_> {
    pub fn base(&self) -> &State {
        self.base
    }
}
