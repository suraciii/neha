//! Batch-scoped cold state consumed by the event reducer.
//!
//! Hot [`State`] keeps only bounded control data. Large historical families a
//! reducer validates against are read from a projection snapshot for one
//! batch, written into an overlay delta, and discarded with the plan. The same
//! types back a complete replay oracle when [`ReadSet::all`] permits every
//! point read.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use neha::id::Id;
use neha::seq::Seq;

use super::access::{EntityKey, EntityKind, Lookup, ReadEntity, ReadSet};
use super::overlay::{Change, MapDelta, SetDelta, Touch};
use super::{
    ApprovalView, CompactionView, FileView, HistoryCollection, MemoryView, MessageView, PageAcl,
    PageRecord, QuestionView, RunScope, RunView, StandingWorkFireView, State, TaskView, ThreadView,
    VaultRequestView,
};

pub use super::access::required;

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

/// The cold snapshot one commit batch reads from the projection.
///
/// M1.2a populates and consumes `memories`, `vault_requests`, and
/// `vault_uses`. The remaining fields are reserved for the later cold-family
/// slices of M1.2; they stay empty and unread here so a later slice can move
/// one family without reshaping this type or the plan surface.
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
    // Reserved for the remaining cold families (M1.2b–e).
    pub messages: HistoryCollection<MessageView>,
    pub files: HashMap<(Id, Id), FileView>,
    pub pages: HashMap<Id, PageRecord>,
    pub page_acls: HashMap<Id, PageAcl>,
    pub tasks: BTreeMap<Id, TaskView>,
    pub approvals: HashMap<Id, ApprovalView>,
    pub terminal_runs: HashMap<Id, RunView>,
    pub questions: HashMap<Id, QuestionView>,
    pub compactions: HashMap<(Id, Option<Id>, Id), CompactionView>,
    pub group_threads: HashMap<(Id, Id), ThreadView>,
    pub standing_firings: HashMap<Id, Vec<StandingWorkFireView>>,
    pub run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
    pub active_run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
}

impl Default for ColdSnapshot {
    fn default() -> Self {
        Self {
            watermark: Seq::ZERO,
            memories: HashMap::new(),
            vault_requests: HashMap::new(),
            vault_uses: HashSet::new(),
            messages: HistoryCollection::default(),
            files: HashMap::new(),
            pages: HashMap::new(),
            page_acls: HashMap::new(),
            tasks: BTreeMap::new(),
            approvals: HashMap::new(),
            terminal_runs: HashMap::new(),
            questions: HashMap::new(),
            compactions: HashMap::new(),
            group_threads: HashMap::new(),
            standing_firings: HashMap::new(),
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
}

impl ColdDelta {
    /// Returns whether this delta touches no cold collection.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.memories.changes.is_empty()
            && self.vault_requests.changes.is_empty()
            && self.vault_uses.changes.is_empty()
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
            }
        }
        for (key, inserted, _) in &self.vault_uses.changes {
            if *inserted {
                snapshot.vault_uses.insert(*key);
            } else {
                snapshot.vault_uses.remove(key);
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
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ColdWrites {
    memories: HashMap<Id, Change<MemoryView>>,
    vault_requests: HashMap<Id, Change<VaultRequestView>>,
    vault_uses: HashMap<(Id, Id), (bool, Seq)>,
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
}

impl PartialEq for ColdStore {
    fn eq(&self, other: &Self) -> bool {
        self.base == other.base && self.read_set == other.read_set && self.writes == other.writes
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
            Some(Change::Delete { .. }) => None,
            None => self.base.memories.get(id),
        }
    }

    /// Returns a Vault request from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn vault_request_value(&self, id: &Id) -> Option<&VaultRequestView> {
        match self.writes.vault_requests.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. }) => None,
            None => self.base.vault_requests.get(id),
        }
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
                Change::Delete { .. } => None,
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
                Change::Delete { .. } => None,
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

    /// Folds this overlay's pending writes into its mutable base snapshot.
    ///
    /// Complete replay states flush after each applied event so their delta
    /// does not grow across the record and checkpoint clones stay small.
    fn flush_writes(&mut self) {
        if self.writes.memories.is_empty()
            && self.writes.vault_requests.is_empty()
            && self.writes.vault_uses.is_empty()
        {
            return;
        }
        let writes = std::mem::take(&mut self.writes);
        let delta = ColdDelta {
            memories: map_delta(&writes.memories),
            vault_requests: map_delta(&writes.vault_requests),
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
        self.checkpoint = Some(Box::new(self.clone()));
        self.current_seq = seq;
    }

    fn commit_event(&mut self) {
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
                Change::Delete { .. } => Lookup::Absent,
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
            Some(Change::Delete { .. }) | None => Lookup::Absent,
        }
    }

    fn insert_memory(&mut self, id: Id, value: MemoryView) -> Option<MemoryView> {
        let previous = match self.writes.memories.get(&id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. }) => None,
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
            Some(Change::Delete { .. }) => None,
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
                Change::Delete { .. } => Lookup::Absent,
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
            Some(Change::Delete { .. }) | None => Lookup::Absent,
        }
    }

    fn insert_vault_request(
        &mut self,
        id: Id,
        value: VaultRequestView,
    ) -> Option<VaultRequestView> {
        let previous = match self.writes.vault_requests.get(&id) {
            Some(Change::Upsert(touch)) => Some(touch.value.clone()),
            Some(Change::Delete { .. }) => None,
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

    /// Returns the materialized cold snapshot.
    #[must_use]
    pub fn cold_snapshot(&self) -> ColdSnapshot {
        self.cold.snapshot()
    }

    /// Applies one event through the reducer to both halves.
    pub fn apply(&mut self, event: &neha::record::Event) -> Result<(), String> {
        super::apply_event(&mut self.hot, &mut self.cold, event)?;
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
