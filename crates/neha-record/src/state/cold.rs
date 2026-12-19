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
use neha::time::Timestamp;

use super::access::{EntityKey, EntityKind, Lookup, ReadEntity, ReadSet};
use super::history::HistoryError;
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

/// The cold snapshot one commit batch reads from the projection.
///
/// M1.2a populates `memories`, `vault_requests`, and `vault_uses`; M1.2b adds
/// `approvals`, `compactions`, and `standing_firings`, plus the preloaded
/// Message cursor rows `message_at` reads while Messages remain in Hot state.
/// The remaining fields are reserved for the later cold-family slices of M1.2;
/// they stay empty and unread here so a later slice can move one family
/// without reshaping this type or the plan surface.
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
    // Reserved for the remaining cold families (M1.2b–e).
    pub messages: HistoryCollection<MessageView>,
    pub files: HashMap<(Id, Id), FileView>,
    pub pages: HashMap<Id, PageRecord>,
    pub page_acls: HashMap<Id, PageAcl>,
    pub tasks: BTreeMap<Id, TaskView>,
    pub terminal_runs: HashMap<Id, RunView>,
    pub questions: HashMap<Id, QuestionView>,
    pub group_threads: HashMap<(Id, Id), ThreadView>,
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
            approvals: HashMap::new(),
            compactions: HashMap::new(),
            standing_firings: HashMap::new(),
            messages: HistoryCollection::default(),
            files: HashMap::new(),
            pages: HashMap::new(),
            page_acls: HashMap::new(),
            tasks: BTreeMap::new(),
            terminal_runs: HashMap::new(),
            questions: HashMap::new(),
            group_threads: HashMap::new(),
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
        for (id, change) in &self.approvals.changes {
            match change {
                Change::Upsert(touch) => {
                    snapshot.approvals.insert(*id, touch.value.clone());
                }
                Change::Delete { .. } => {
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

    /// Reads the Message at one Conversation cursor from the loaded snapshot.
    ///
    /// Messages still live in Hot State during M1.2b; this cold point read
    /// serves the projection snapshot preloaded for `ChatCompacted`.
    fn message_at(&self, chat: Id, seq: Seq) -> Result<Option<&MessageView>, HistoryError>;
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ColdWrites {
    memories: HashMap<Id, Change<MemoryView>>,
    vault_requests: HashMap<Id, Change<VaultRequestView>>,
    vault_uses: HashMap<(Id, Id), (bool, Seq)>,
    approvals: HashMap<Id, Change<ApprovalView>>,
    compactions: HashMap<(Id, Option<Id>, Id), Change<CompactionView>>,
    standing_firings: HashMap<Id, Change<Vec<StandingWorkFireView>>>,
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

    /// Returns an Approval from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn approval_value(&self, id: &Id) -> Option<&ApprovalView> {
        match self.writes.approvals.get(id) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. }) => None,
            None => self.base.approvals.get(id),
        }
    }

    /// Returns a Compaction boundary from the base snapshot or pending writes
    /// without read-set gating.
    #[must_use]
    pub fn compaction_value(&self, key: &(Id, Option<Id>, Id)) -> Option<&CompactionView> {
        match self.writes.compactions.get(key) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. }) => None,
            None => self.base.compactions.get(key),
        }
    }

    /// Returns a Standing Work firing history from the base snapshot or pending
    /// writes without read-set gating.
    #[must_use]
    pub fn standing_firing_history(&self, work: &Id) -> Option<&Vec<StandingWorkFireView>> {
        match self.writes.standing_firings.get(work) {
            Some(Change::Upsert(touch)) => Some(&touch.value),
            Some(Change::Delete { .. }) => None,
            None => self.base.standing_firings.get(work),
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
                Change::Delete { .. } => None,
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
                Change::Delete { .. } => None,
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
            approvals: map_delta(&self.writes.approvals),
            compactions: map_delta(&self.writes.compactions),
            standing_firings: map_delta(&self.writes.standing_firings),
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
            && self.writes.approvals.is_empty()
            && self.writes.compactions.is_empty()
            && self.writes.standing_firings.is_empty()
        {
            return;
        }
        let writes = std::mem::take(&mut self.writes);
        let delta = ColdDelta {
            memories: map_delta(&writes.memories),
            vault_requests: map_delta(&writes.vault_requests),
            approvals: map_delta(&writes.approvals),
            compactions: map_delta(&writes.compactions),
            standing_firings: map_delta(&writes.standing_firings),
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

    fn approval(&self, id: &Id) -> Lookup<&ApprovalView, Approvals> {
        if let Some(change) = self.writes.approvals.get(id) {
            return match change {
                Change::Upsert(touch) => Lookup::Loaded(&touch.value),
                Change::Delete { .. } => Lookup::Absent,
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
            Some(Change::Delete { .. }) | None => Lookup::Absent,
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
            Some(Change::Delete { .. }) => None,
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
                Change::Delete { .. } => Lookup::Absent,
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
            Some(Change::Delete { .. }) => None,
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
                Change::Delete { .. } => Lookup::Absent,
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
            Some(Change::Delete { .. }) | None => Lookup::Absent,
        }
    }

    fn standing_firing_entry(
        &mut self,
        work: &Id,
    ) -> Lookup<&mut Vec<StandingWorkFireView>, StandingFirings> {
        if matches!(
            self.writes.standing_firings.get(work),
            Some(Change::Delete { .. })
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
            Some(Change::Delete { .. }) | None => Lookup::Absent,
        }
    }

    fn standing_firings(&self) -> impl Iterator<Item = (&Id, &Vec<StandingWorkFireView>)> {
        self.standing_firings_iter()
    }

    fn standing_firing_history(&self, work: &Id) -> Option<&Vec<StandingWorkFireView>> {
        ColdStore::standing_firing_history(self, work)
    }

    fn message_at(&self, chat: Id, seq: Seq) -> Result<Option<&MessageView>, HistoryError> {
        self.base.messages.get_at(chat, seq)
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
        self.hot.messages_of_with_boundary(chat, from, compaction)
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
