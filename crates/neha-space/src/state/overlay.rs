//! Copy-on-write state over an immutable base State.
//!
//! Point writes clone one entity. Retain records tombstones and leaves
//! survivors in the base. Ordered collections preserve their Vec order, and
//! scalar/order changes are applied only when the overlay is materialized.

#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use neha::id::Id;
use neha::time::Timestamp;

use super::access::{EntityKind, Lookup, ReadSet};
use super::{FileView, MessageView, State};

pub(crate) use super::access::OverlayState;

/// An after-image or tombstone for one touched entity.
#[derive(Clone, Debug)]
pub(crate) enum EntityDelta<T> {
    /// The entity's value after the touched events.
    Upsert(T),
    /// The entity was removed.
    Delete,
}

/// A map overlay with typed point reads and touched-key writes.
#[derive(Clone)]
pub(crate) struct OverlayMap<'a, K, V, H: EntityKind> {
    base: &'a HashMap<K, V>,
    changes: HashMap<K, EntityDelta<V>>,
    kind: std::marker::PhantomData<H>,
}

impl<'a, K, V, H: EntityKind<Key = K>> OverlayMap<'a, K, V, H>
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    pub(crate) fn new(base: &'a HashMap<K, V>) -> Self {
        Self {
            base,
            changes: HashMap::new(),
            kind: std::marker::PhantomData,
        }
    }

    pub(crate) fn get(&self, key: &K, read_set: &ReadSet) -> Lookup<&V, H> {
        if let Some(change) = self.changes.get(key) {
            return match change {
                EntityDelta::Upsert(value) => Lookup::Loaded(value),
                EntityDelta::Delete => Lookup::Absent,
            };
        }
        if !read_set.contains::<H>(key) {
            return Lookup::NotLoaded(super::access::EntityKey { key: key.clone() });
        }
        self.base.get(key).map_or(Lookup::Absent, Lookup::Loaded)
    }

    pub(crate) fn get_mut(&mut self, key: &K, read_set: &ReadSet) -> Lookup<&mut V, H> {
        if !self.changes.contains_key(key) {
            if !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: key.clone() });
            }
            if let Some(value) = self.base.get(key) {
                self.changes
                    .insert(key.clone(), EntityDelta::Upsert(value.clone()));
            }
        }
        match self.changes.get_mut(key) {
            Some(EntityDelta::Upsert(value)) => Lookup::Loaded(value),
            Some(EntityDelta::Delete) | None => Lookup::Absent,
        }
    }

    pub(crate) fn get_optional(&self, key: &K, read_set: &ReadSet) -> Option<&V> {
        match self.get(key, read_set) {
            Lookup::Loaded(value) => Some(value),
            Lookup::Absent => None,
            Lookup::NotLoaded(_) => unreachable!("hot map entities are always loaded"),
        }
    }

    pub(crate) fn get_mut_optional(&mut self, key: &K, read_set: &ReadSet) -> Option<&mut V> {
        match self.get_mut(key, read_set) {
            Lookup::Loaded(value) => Some(value),
            Lookup::Absent => None,
            Lookup::NotLoaded(_) => unreachable!("hot map entities are always loaded"),
        }
    }

    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        let previous = match self.changes.get(&key) {
            Some(EntityDelta::Upsert(value)) => Some(value.clone()),
            Some(EntityDelta::Delete) => None,
            None => self.base.get(&key).cloned(),
        };
        self.changes.insert(key, EntityDelta::Upsert(value));
        previous
    }

    pub(crate) fn remove(&mut self, key: &K) -> Option<V> {
        let previous = match self.changes.get(key) {
            Some(EntityDelta::Upsert(value)) => Some(value.clone()),
            Some(EntityDelta::Delete) => None,
            None => self.base.get(key).cloned(),
        };
        if self.base.contains_key(key) {
            self.changes.insert(key.clone(), EntityDelta::Delete);
        } else {
            self.changes.remove(key);
        }
        previous
    }

    pub(crate) fn entry(&mut self, key: K) -> &mut V
    where
        V: Default,
    {
        if matches!(self.changes.get(&key), Some(EntityDelta::Delete)) {
            self.changes
                .insert(key.clone(), EntityDelta::Upsert(V::default()));
        }
        if !self.changes.contains_key(&key) {
            let value = self.base.get(&key).cloned().unwrap_or_default();
            self.changes.insert(key.clone(), EntityDelta::Upsert(value));
        }
        match self.changes.get_mut(&key) {
            Some(EntityDelta::Upsert(value)) => value,
            Some(EntityDelta::Delete) | None => unreachable!("entry inserted an upsert"),
        }
    }

    pub(crate) fn entry_loaded(&mut self, key: K, read_set: &ReadSet) -> Lookup<&mut V, H>
    where
        V: Default,
    {
        if matches!(self.changes.get(&key), Some(EntityDelta::Delete)) {
            self.changes
                .insert(key.clone(), EntityDelta::Upsert(V::default()));
        }
        if !self.changes.contains_key(&key) {
            if !read_set.contains::<H>(&key) {
                return Lookup::NotLoaded(super::access::EntityKey { key });
            }
            let value = self.base.get(&key).cloned().unwrap_or_default();
            self.changes.insert(key.clone(), EntityDelta::Upsert(value));
        }
        match self.changes.get_mut(&key) {
            Some(EntityDelta::Upsert(value)) => Lookup::Loaded(value),
            Some(EntityDelta::Delete) | None => Lookup::Absent,
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.base
            .iter()
            .filter(move |(key, _)| {
                !matches!(
                    self.changes.get(*key),
                    Some(EntityDelta::Delete | EntityDelta::Upsert(_))
                )
            })
            .chain(
                self.changes
                    .iter()
                    .filter_map(|(key, change)| match change {
                        EntityDelta::Upsert(value) => Some((key, value)),
                        EntityDelta::Delete => None,
                    }),
            )
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        let removed = self
            .iter()
            .filter(|(key, value)| !keep(key, value))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in removed {
            self.remove(&key);
        }
    }

    pub(crate) fn update(&mut self, mut update: impl FnMut(&K, &mut V)) {
        let keys = self.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
        for key in keys {
            if let Lookup::Loaded(value) = self.get_mut(&key, &ReadSet::all()) {
                update(&key, value);
            }
        }
    }

    pub(crate) fn update_where(
        &mut self,
        mut filter: impl FnMut(&K, &V) -> bool,
        mut update: impl FnMut(&K, &mut V),
    ) {
        let keys = self
            .iter()
            .filter(|(key, value)| filter(key, value))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in keys {
            if let Lookup::Loaded(value) = self.get_mut(&key, &ReadSet::all()) {
                update(&key, value);
            }
        }
    }

    pub(crate) fn materialize(&self, base: &HashMap<K, V>) -> HashMap<K, V> {
        let mut state = base.clone();
        for (key, change) in &self.changes {
            match change {
                EntityDelta::Upsert(value) => {
                    state.insert(key.clone(), value.clone());
                }
                EntityDelta::Delete => {
                    state.remove(key);
                }
            }
        }
        state
    }
}

/// A BTreeMap overlay with the same semantics as [`OverlayMap`].
#[derive(Clone)]
pub(crate) struct OverlayBTreeMap<'a, K, V, H: EntityKind> {
    base: &'a std::collections::BTreeMap<K, V>,
    changes: HashMap<K, EntityDelta<V>>,
    kind: std::marker::PhantomData<H>,
}

impl<'a, K, V, H: EntityKind<Key = K>> OverlayBTreeMap<'a, K, V, H>
where
    K: Eq + Hash + Clone + Ord,
    V: Clone,
{
    pub(crate) fn new(base: &'a std::collections::BTreeMap<K, V>) -> Self {
        Self {
            base,
            changes: HashMap::new(),
            kind: std::marker::PhantomData,
        }
    }

    pub(crate) fn get(&self, key: &K, _read_set: &ReadSet) -> Option<&V> {
        match self.changes.get(key) {
            Some(EntityDelta::Upsert(value)) => Some(value),
            Some(EntityDelta::Delete) => None,
            None => self.base.get(key),
        }
    }

    pub(crate) fn get_mut(&mut self, key: &K, _read_set: &ReadSet) -> Option<&mut V> {
        if !self.changes.contains_key(key)
            && let Some(value) = self.base.get(key)
        {
            self.changes
                .insert(key.clone(), EntityDelta::Upsert(value.clone()));
        }
        match self.changes.get_mut(key) {
            Some(EntityDelta::Upsert(value)) => Some(value),
            Some(EntityDelta::Delete) | None => None,
        }
    }

    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        let previous = match self.changes.get(&key) {
            Some(EntityDelta::Upsert(value)) => Some(value.clone()),
            Some(EntityDelta::Delete) => None,
            None => self.base.get(&key).cloned(),
        };
        self.changes.insert(key, EntityDelta::Upsert(value));
        previous
    }

    pub(crate) fn remove(&mut self, key: &K) -> Option<V> {
        let previous = match self.changes.get(key) {
            Some(EntityDelta::Upsert(value)) => Some(value.clone()),
            Some(EntityDelta::Delete) => None,
            None => self.base.get(key).cloned(),
        };
        if self.base.contains_key(key) {
            self.changes.insert(key.clone(), EntityDelta::Delete);
        } else {
            self.changes.remove(key);
        }
        previous
    }

    pub(crate) fn entry(&mut self, key: K) -> &mut V
    where
        V: Default,
    {
        if matches!(self.changes.get(&key), Some(EntityDelta::Delete)) {
            self.changes
                .insert(key.clone(), EntityDelta::Upsert(V::default()));
        }
        if !self.changes.contains_key(&key) {
            let value = self.base.get(&key).cloned().unwrap_or_default();
            self.changes.insert(key.clone(), EntityDelta::Upsert(value));
        }
        match self.changes.get_mut(&key) {
            Some(EntityDelta::Upsert(value)) => value,
            Some(EntityDelta::Delete) | None => unreachable!("entry inserted an upsert"),
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        let mut entries = Vec::new();
        entries.extend(self.base.iter().filter(|(key, _)| {
            !matches!(
                self.changes.get(*key),
                Some(EntityDelta::Delete | EntityDelta::Upsert(_))
            )
        }));
        entries.extend(
            self.changes
                .iter()
                .filter_map(|(key, change)| match change {
                    EntityDelta::Upsert(value) => Some((key, value)),
                    EntityDelta::Delete => None,
                }),
        );
        entries.sort_by_key(|(key, _)| *key);
        entries.into_iter()
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        let removed = self
            .iter()
            .filter(|(key, value)| !keep(key, value))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in removed {
            self.remove(&key);
        }
    }

    pub(crate) fn update(&mut self, mut update: impl FnMut(&K, &mut V)) {
        let keys = self.iter().map(|(key, _)| key.clone()).collect::<Vec<_>>();
        for key in keys {
            if let Some(value) = self.get_mut(&key, &ReadSet::all()) {
                update(&key, value);
            }
        }
    }

    pub(crate) fn update_where(
        &mut self,
        mut filter: impl FnMut(&K, &V) -> bool,
        mut update: impl FnMut(&K, &mut V),
    ) {
        let keys = self
            .iter()
            .filter(|(key, value)| filter(key, value))
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in keys {
            if let Some(value) = self.get_mut(&key, &ReadSet::all()) {
                update(&key, value);
            }
        }
    }

    pub(crate) fn materialize(
        &self,
        base: &std::collections::BTreeMap<K, V>,
    ) -> std::collections::BTreeMap<K, V> {
        let mut state = base.clone();
        for (key, change) in &self.changes {
            match change {
                EntityDelta::Upsert(value) => {
                    state.insert(key.clone(), value.clone());
                }
                EntityDelta::Delete => {
                    state.remove(key);
                }
            }
        }
        state
    }
}

/// One touched base position in an ordered Vec overlay.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VecSlot {
    /// The base position has a touched after-image.
    Replace(usize),
    /// The base position was removed.
    Removed,
}

/// An ordered Vec overlay. Only touched base positions are stored; point
/// access and removal touch the first match, while retain visits every
/// surviving position in order.
#[derive(Clone)]
pub(crate) struct OverlayVec<'a, T, H: EntityKind> {
    base: &'a [T],
    slots: HashMap<usize, VecSlot>,
    replacements: HashMap<usize, T>,
    appended: Vec<T>,
    id: fn(&T) -> Id,
    kind: std::marker::PhantomData<H>,
}

impl<'a, T, H: EntityKind<Key = Id>> OverlayVec<'a, T, H>
where
    T: Clone,
{
    pub(crate) fn new(base: &'a [T], id: fn(&T) -> Id) -> Self {
        Self {
            base,
            slots: HashMap::new(),
            replacements: HashMap::new(),
            appended: Vec::new(),
            id,
            kind: std::marker::PhantomData,
        }
    }

    fn base_value(&self, index: usize) -> &T {
        match self.slots.get(&index) {
            None => &self.base[index],
            Some(VecSlot::Replace(replacement)) => &self.replacements[replacement],
            Some(VecSlot::Removed) => unreachable!("a removed slot has no value"),
        }
    }

    fn matches(&self, index: usize, key: Id) -> bool {
        match self.slots.get(&index) {
            None => (self.id)(&self.base[index]) == key,
            Some(VecSlot::Replace(replacement)) => {
                (self.id)(&self.replacements[replacement]) == key
            }
            Some(VecSlot::Removed) => false,
        }
    }

    fn replace(&mut self, index: usize) -> &mut T {
        if !matches!(self.slots.get(&index), Some(VecSlot::Replace(_))) {
            self.replacements.insert(index, self.base[index].clone());
            self.slots.insert(index, VecSlot::Replace(index));
        }
        self.replacements
            .get_mut(&index)
            .unwrap_or_else(|| unreachable!("a replacement slot has no value"))
    }

    pub(crate) fn get(&self, key: &Id, read_set: &ReadSet) -> Lookup<&T, H> {
        for index in 0..self.base.len() {
            if !self.matches(index, *key) {
                continue;
            }
            if !self.slots.contains_key(&index) && !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: *key });
            }
            return Lookup::Loaded(self.base_value(index));
        }
        if let Some(value) = self.appended.iter().find(|value| (self.id)(value) == *key) {
            return Lookup::Loaded(value);
        }
        if !read_set.contains::<H>(key) {
            Lookup::NotLoaded(super::access::EntityKey { key: *key })
        } else {
            Lookup::Absent
        }
    }

    pub(crate) fn get_mut(&mut self, key: &Id, read_set: &ReadSet) -> Lookup<&mut T, H> {
        for index in 0..self.base.len() {
            if !self.matches(index, *key) {
                continue;
            }
            if !self.slots.contains_key(&index) && !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: *key });
            }
            return Lookup::Loaded(self.replace(index));
        }
        if let Some(value) = self
            .appended
            .iter_mut()
            .find(|value| (self.id)(value) == *key)
        {
            return Lookup::Loaded(value);
        }
        if !read_set.contains::<H>(key) {
            Lookup::NotLoaded(super::access::EntityKey { key: *key })
        } else {
            Lookup::Absent
        }
    }

    pub(crate) fn get_optional(&self, key: &Id, read_set: &ReadSet) -> Option<&T> {
        match self.get(key, read_set) {
            Lookup::Loaded(value) => Some(value),
            Lookup::Absent => None,
            Lookup::NotLoaded(_) => unreachable!("hot ordered entities are always loaded"),
        }
    }

    pub(crate) fn get_mut_optional(&mut self, key: &Id, read_set: &ReadSet) -> Option<&mut T> {
        match self.get_mut(key, read_set) {
            Lookup::Loaded(value) => Some(value),
            Lookup::Absent => None,
            Lookup::NotLoaded(_) => unreachable!("hot ordered entities are always loaded"),
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
        (0..self.base.len())
            .filter_map(move |index| match self.slots.get(&index) {
                None => Some(&self.base[index]),
                Some(VecSlot::Replace(replacement)) => Some(&self.replacements[replacement]),
                Some(VecSlot::Removed) => None,
            })
            .chain(self.appended.iter())
    }

    pub(crate) fn push(&mut self, value: T) {
        self.appended.push(value);
    }

    pub(crate) fn remove(&mut self, key: &Id) -> Option<T> {
        for index in 0..self.base.len() {
            if !self.matches(index, *key) {
                continue;
            }
            let value = match self.slots.get(&index) {
                None => self.base[index].clone(),
                Some(VecSlot::Replace(replacement)) => self
                    .replacements
                    .remove(replacement)
                    .unwrap_or_else(|| unreachable!("a replacement slot has no value")),
                Some(VecSlot::Removed) => continue,
            };
            self.slots.insert(index, VecSlot::Removed);
            return Some(value);
        }
        let position = self
            .appended
            .iter()
            .position(|value| (self.id)(value) == *key)?;
        Some(self.appended.remove(position))
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        for index in 0..self.base.len() {
            if matches!(self.slots.get(&index), Some(VecSlot::Removed)) {
                continue;
            }
            if keep(self.base_value(index)) {
                continue;
            }
            if let Some(VecSlot::Replace(replacement)) = self.slots.get(&index) {
                self.replacements.remove(replacement);
            }
            self.slots.insert(index, VecSlot::Removed);
        }
        self.appended.retain(|value| keep(value));
    }

    pub(crate) fn update_where(
        &mut self,
        mut filter: impl FnMut(&T) -> bool,
        mut update: impl FnMut(&mut T),
    ) {
        for index in 0..self.base.len() {
            if matches!(self.slots.get(&index), Some(VecSlot::Removed))
                || !filter(self.base_value(index))
            {
                continue;
            }
            update(self.replace(index));
        }
        for value in &mut self.appended {
            if filter(value) {
                update(value);
            }
        }
    }

    pub(crate) fn materialize(&self, _base: &[T]) -> Vec<T> {
        self.iter().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn changed_len(&self) -> usize {
        self.slots.len() + self.appended.len()
    }
}

/// A set overlay with insert/delete tombstones.
#[derive(Clone)]
pub(crate) struct OverlaySet<'a, K> {
    base: &'a HashSet<K>,
    changes: HashMap<K, bool>,
}

impl<'a, K: Eq + Hash + Clone> OverlaySet<'a, K> {
    pub(crate) fn new(base: &'a HashSet<K>) -> Self {
        Self {
            base,
            changes: HashMap::new(),
        }
    }

    pub(crate) fn contains(&self, key: &K) -> bool {
        self.changes
            .get(key)
            .copied()
            .unwrap_or_else(|| self.base.contains(key))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &K> {
        self.base
            .iter()
            .filter(move |key| !self.changes.contains_key(*key))
            .chain(
                self.changes
                    .iter()
                    .filter_map(|(key, inserted)| inserted.then_some(key)),
            )
    }

    pub(crate) fn insert(&mut self, key: K) {
        self.changes.insert(key, true);
    }

    pub(crate) fn remove(&mut self, key: &K) -> bool {
        let present = self.contains(key);
        if self.base.contains(key) {
            self.changes.insert(key.clone(), false);
        } else {
            self.changes.remove(key);
        }
        present
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        let removed = self
            .iter()
            .filter(|key| !keep(key))
            .cloned()
            .collect::<Vec<_>>();
        for key in removed {
            self.remove(&key);
        }
    }

    pub(crate) fn materialize(&self, base: &HashSet<K>) -> HashSet<K> {
        let mut state = base.clone();
        for (key, inserted) in &self.changes {
            if *inserted {
                state.insert(key.clone());
            } else {
                state.remove(key);
            }
        }
        state
    }
}

/// An order-vector overlay that preserves base order and append order.
#[derive(Clone)]
pub(crate) struct OverlayOrder<'a> {
    base: &'a [Id],
    appended: Vec<Id>,
    removed: HashSet<usize>,
}

impl<'a> OverlayOrder<'a> {
    pub(crate) fn new(base: &'a [Id]) -> Self {
        Self {
            base,
            appended: Vec::new(),
            removed: HashSet::new(),
        }
    }

    pub(crate) fn push(&mut self, id: Id) {
        self.appended.push(id);
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&Id) -> bool) {
        for (index, id) in self.base.iter().enumerate() {
            if self.removed.contains(&index) {
                continue;
            }
            if !keep(id) {
                self.removed.insert(index);
            }
        }
        self.appended.retain(|id| keep(id));
    }

    pub(crate) fn materialize(&self, base: &[Id]) -> Vec<Id> {
        base.iter()
            .enumerate()
            .filter(|(index, _)| !self.removed.contains(index))
            .map(|(_, id)| *id)
            .chain(self.appended.iter().copied())
            .collect()
    }
}

/// A scalar overlay with base fallback.
#[derive(Clone, Default)]
pub(crate) struct OverlayScalar<T> {
    value: Option<T>,
}

impl<T: Clone> OverlayScalar<T> {
    pub(crate) fn get(&self, base: &T) -> T {
        self.value.clone().unwrap_or_else(|| base.clone())
    }

    pub(crate) fn set(&mut self, value: T) {
        self.value = Some(value);
    }
}

/// The typed key for one Group Thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GroupThreads;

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
    Replace(HashMap<Id, V>),
    Delete,
}

/// A nested map overlay that clones one Thread rather than a Group's whole
/// thread map.
#[derive(Clone)]
pub(crate) struct OverlayNestedMap<'a, V, H: EntityKind> {
    base: &'a HashMap<Id, HashMap<Id, V>>,
    changes: HashMap<(Id, Id), EntityDelta<V>>,
    groups: HashMap<Id, GroupDelta<V>>,
    kind: std::marker::PhantomData<H>,
}

impl<'a, V, H: EntityKind<Key = (Id, Id)>> OverlayNestedMap<'a, V, H>
where
    V: Clone,
{
    pub(crate) fn new(base: &'a HashMap<Id, HashMap<Id, V>>) -> Self {
        Self {
            base,
            changes: HashMap::new(),
            groups: HashMap::new(),
            kind: std::marker::PhantomData,
        }
    }

    pub(crate) fn get(&self, key: &(Id, Id), read_set: &ReadSet) -> Lookup<&V, H> {
        if let Some(GroupDelta::Delete) = self.groups.get(&key.0) {
            return Lookup::Absent;
        }
        if let Some(GroupDelta::Replace(threads)) = self.groups.get(&key.0) {
            return threads.get(&key.1).map_or(Lookup::Absent, Lookup::Loaded);
        }
        if let Some(change) = self.changes.get(key) {
            return match change {
                EntityDelta::Upsert(value) => Lookup::Loaded(value),
                EntityDelta::Delete => Lookup::Absent,
            };
        }
        if !read_set.contains::<H>(key) {
            return Lookup::NotLoaded(super::access::EntityKey { key: *key });
        }
        self.base
            .get(&key.0)
            .and_then(|threads| threads.get(&key.1))
            .map_or(Lookup::Absent, Lookup::Loaded)
    }

    pub(crate) fn get_mut(&mut self, key: &(Id, Id), read_set: &ReadSet) -> Lookup<&mut V, H> {
        if !self.changes.contains_key(key) {
            if let Some(GroupDelta::Delete) = self.groups.get(&key.0) {
                return Lookup::Absent;
            }
            if let Some(GroupDelta::Replace(threads)) = self.groups.get_mut(&key.0) {
                return threads
                    .get_mut(&key.1)
                    .map_or(Lookup::Absent, Lookup::Loaded);
            }
            if !read_set.contains::<H>(key) {
                return Lookup::NotLoaded(super::access::EntityKey { key: *key });
            }
            if let Some(value) = self
                .base
                .get(&key.0)
                .and_then(|threads| threads.get(&key.1))
            {
                self.changes
                    .insert(*key, EntityDelta::Upsert(value.clone()));
            }
        }
        match self.changes.get_mut(key) {
            Some(EntityDelta::Upsert(value)) => Lookup::Loaded(value),
            Some(EntityDelta::Delete) | None => Lookup::Absent,
        }
    }

    pub(crate) fn insert(&mut self, group: Id, thread: Id, value: V) {
        if let Some(GroupDelta::Delete) = self.groups.get(&group) {
            self.groups
                .insert(group, GroupDelta::Replace(HashMap::new()));
        }
        if let Some(GroupDelta::Replace(threads)) = self.groups.get_mut(&group) {
            threads.insert(thread, value);
            return;
        }
        self.changes
            .insert((group, thread), EntityDelta::Upsert(value));
    }

    pub(crate) fn replace_group(&mut self, group: Id, threads: HashMap<Id, V>) {
        self.changes.retain(|(known, _), _| *known != group);
        self.groups.insert(group, GroupDelta::Replace(threads));
    }

    pub(crate) fn remove_group(&mut self, group: Id) -> Option<HashMap<Id, V>> {
        let existed = match self.groups.get(&group) {
            Some(GroupDelta::Delete) => false,
            Some(GroupDelta::Replace(_)) => true,
            None => {
                self.base.contains_key(&group)
                    || self.changes.keys().any(|(known, _)| *known == group)
            }
        };
        if !existed {
            return None;
        }
        let mut threads = self.base.get(&group).cloned().unwrap_or_default();
        if let Some(GroupDelta::Replace(replacement)) = self.groups.get(&group) {
            threads = replacement.clone();
        }
        for ((known, thread), change) in &self.changes {
            if *known == group {
                match change {
                    EntityDelta::Upsert(value) => {
                        threads.insert(*thread, value.clone());
                    }
                    EntityDelta::Delete => {
                        threads.remove(thread);
                    }
                }
            }
        }
        self.changes.retain(|(known, _), _| *known != group);
        self.groups.insert(group, GroupDelta::Delete);
        Some(threads)
    }

    pub(crate) fn materialize(
        &self,
        base: &HashMap<Id, HashMap<Id, V>>,
    ) -> HashMap<Id, HashMap<Id, V>> {
        let mut state = base.clone();
        for (group, delta) in &self.groups {
            match delta {
                GroupDelta::Replace(threads) => {
                    state.insert(*group, threads.clone());
                }
                GroupDelta::Delete => {
                    state.remove(group);
                }
            }
        }
        for ((group, thread), change) in &self.changes {
            if matches!(
                self.groups.get(group),
                Some(GroupDelta::Replace(_) | GroupDelta::Delete)
            ) {
                continue;
            }
            match change {
                EntityDelta::Upsert(value) => {
                    state
                        .entry(*group)
                        .or_default()
                        .insert(*thread, value.clone());
                }
                EntityDelta::Delete => {
                    if let Some(threads) = state.get_mut(group) {
                        threads.remove(thread);
                    }
                }
            }
        }
        state
    }
}

/// Extracts the stable identifier of an ordered State entity.
pub(crate) fn id_of<K: EntityKind>(value: &impl IdOf<K>) -> Id {
    value.id()
}

/// Implemented by ordered State entities through the collection specification.
pub(crate) trait IdOf<K: EntityKind> {
    fn id(&self) -> Id;
}

impl IdOf<super::access::Messages> for MessageView {
    fn id(&self) -> Id {
        self.id
    }
}

impl IdOf<super::access::Files> for FileView {
    fn id(&self) -> Id {
        self.id
    }
}

impl IdOf<super::access::StandingAdmissions> for (Id, Timestamp) {
    fn id(&self) -> Id {
        self.0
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

impl IdOf<super::access::Memories> for super::MemoryView {
    fn id(&self) -> Id {
        self.memory
    }
}

impl IdOf<super::access::VaultEntries> for super::VaultView {
    fn id(&self) -> Id {
        self.entry
    }
}

/// Materializes an overlay into an independent State for tests.
impl OverlayState<'_> {
    #[cfg(test)]
    pub(crate) fn materialize(&self) -> State {
        let mut state = self.base.clone();
        self.apply_to(&mut state);
        state
    }
}

/// The immutable base used by an overlay.
impl OverlayState<'_> {
    pub(crate) fn base(&self) -> &State {
        self.base
    }
}
