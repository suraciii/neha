//! The copy-on-write cold store: one batch's overlay over a projection
//! snapshot and its coalesced delta export.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::sync::Arc;

use neha::id::Id;
use neha::record::Author;
use neha::seq::Seq;

use crate::state::access::{EntityKey, EntityKind, Lookup, ReadSet};
use crate::state::overlay::{Change, GroupThreadsDelta, MapDelta, SetDelta, Touch};
use crate::state::{
    ApprovalView, AutomationFireView, CompactionView, FileView, MemoryView, MessageView, PageAcl,
    PageRecord, QuestionView, RunView, TaskView, ThreadView, VaultRequestView,
};

use super::log::{HistoryChange, HistoryEntity, HistoryLog, LogWrites};
use super::snapshot::{
    BotWorkspaceDirReservationWrite, ColdDelta, ColdSnapshot, MemoryTombstoneChange,
    MemoryTombstoneKey,
};

/// Nested Group Thread writes with base-thread replacement and deletion.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum GroupDelta<V> {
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
pub(super) struct GroupWrites {
    pub(super) changes: HashMap<(Id, Id), Change<ThreadView>>,
    pub(super) groups: HashMap<Id, GroupDelta<ThreadView>>,
}

impl GroupWrites {
    fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.groups.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ColdWrites {
    pub(super) memories: HashMap<Id, Change<MemoryView>>,
    pub(super) memory_tombstones: BTreeMap<MemoryTombstoneKey, MemoryTombstoneChange>,
    pub(super) run_steers: BTreeMap<(Id, Id), Seq>,
    pub(super) vault_requests: HashMap<Id, Change<VaultRequestView>>,
    pub(super) vault_uses: HashMap<(Id, Id), (bool, Seq)>,
    pub(super) approvals: HashMap<Id, Change<ApprovalView>>,
    pub(super) compactions: HashMap<(Id, Option<Id>, Id), Change<CompactionView>>,
    pub(super) automation_firings: HashMap<Id, Change<Vec<AutomationFireView>>>,
    pub(super) messages: LogWrites<MessageView>,
    pub(super) files: LogWrites<FileView>,
    pub(super) group_threads: GroupWrites,
    pub(super) pages: HashMap<Id, Change<PageRecord>>,
    pub(super) page_acls: HashMap<Id, Change<PageAcl>>,
    pub(super) tasks: HashMap<Id, Change<TaskView>>,
    pub(super) terminal_runs: HashMap<Id, Change<RunView>>,
    pub(super) questions: HashMap<Id, Change<QuestionView>>,
    pub(super) bot_workspace_dir_reservations:
        HashMap<(Id, String), BotWorkspaceDirReservationWrite>,
    pub(super) bot_workspace_dir_computer_deletes: BTreeSet<Id>,
    pub(super) revived: BTreeSet<Id>,
}

impl ColdWrites {
    fn is_empty(&self) -> bool {
        self.memories.is_empty()
            && self.memory_tombstones.is_empty()
            && self.run_steers.is_empty()
            && self.vault_requests.is_empty()
            && self.vault_uses.is_empty()
            && self.approvals.is_empty()
            && self.compactions.is_empty()
            && self.automation_firings.is_empty()
            && self.messages.is_empty()
            && self.files.is_empty()
            && self.group_threads.is_empty()
            && self.pages.is_empty()
            && self.page_acls.is_empty()
            && self.tasks.is_empty()
            && self.terminal_runs.is_empty()
            && self.questions.is_empty()
            && self.bot_workspace_dir_reservations.is_empty()
            && self.bot_workspace_dir_computer_deletes.is_empty()
    }

    /// Coalesces this batch's pending writes into one delta.
    fn into_delta(self, group_threads: GroupThreadsDelta) -> ColdDelta {
        ColdDelta {
            memories: map_delta(&self.memories),
            memory_tombstones: self.memory_tombstones,
            run_steers: self.run_steers,
            vault_requests: map_delta(&self.vault_requests),
            approvals: map_delta(&self.approvals),
            compactions: map_delta(&self.compactions),
            automation_firings: map_delta(&self.automation_firings),
            messages: self.messages.into_delta(),
            files: self.files.into_delta(),
            group_threads,
            pages: map_delta(&self.pages),
            page_acls: map_delta(&self.page_acls),
            tasks: map_delta(&self.tasks),
            terminal_runs: map_delta(&self.terminal_runs),
            questions: map_delta(&self.questions),
            bot_workspace_dir_reservations: self
                .bot_workspace_dir_reservations
                .into_iter()
                .collect(),
            bot_workspace_dir_computer_deletes: self.bot_workspace_dir_computer_deletes,
            vault_uses: SetDelta {
                changes: {
                    let mut changes: Vec<((Id, Id), bool, Seq)> = self
                        .vault_uses
                        .into_iter()
                        .map(|(key, (inserted, seq))| (key, inserted, seq))
                        .collect();
                    changes.sort_by_key(|(key, _, _)| *key);
                    changes
                },
            },
        }
    }
}

/// One batch's cold overlay over an immutable projection snapshot.
///
/// Point reads observe earlier events in the same batch and roll back on a
/// rejected event. [`Self::into_delta`] exports the coalesced changes for
/// routing and projection planning.
#[derive(Clone, Debug)]
pub struct ColdStore {
    pub(super) base: Arc<ColdSnapshot>,
    pub(super) read_set: ReadSet,
    pub(super) writes: ColdWrites,
    pub(super) current_seq: Seq,
    pub(super) checkpoint: Option<Box<ColdStore>>,
    pub(super) cold_read: bool,
    pub(super) event_checkpoints: bool,
}

impl PartialEq for ColdStore {
    fn eq(&self, other: &Self) -> bool {
        self.base == other.base
            && self.read_set == other.read_set
            && self.writes == other.writes
            && self.cold_read == other.cold_read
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
            cold_read: false,
            event_checkpoints: true,
        }
    }

    /// Builds an overlay over a projection snapshot read for a commit batch.
    ///
    /// A batch whose reducer removes a Group records the Group's thread-scope
    /// delete even when the snapshot loaded no Thread rows, because the SQL
    /// predicate removes the rows the snapshot did not name.
    #[must_use]
    pub fn from_cold_read_snapshot(snapshot: ColdSnapshot, read_set: ReadSet) -> Self {
        Self {
            cold_read: true,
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
            cold_read: false,
            event_checkpoints: true,
        }
    }

    /// Selects whether each event clones a checkpoint for
    /// [`crate::state::ColdAccess::rollback_event`]. Defaults to `true`; a
    /// caller that discards the whole store on rejection passes `false`.
    #[must_use]
    pub fn with_event_checkpoints(mut self, enabled: bool) -> Self {
        self.event_checkpoints = enabled;
        self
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
        map_value(&self.writes.memories, &self.base.memories, id)
    }

    /// Returns a Vault request from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn vault_request_value(&self, id: &Id) -> Option<&VaultRequestView> {
        map_value(&self.writes.vault_requests, &self.base.vault_requests, id)
    }

    /// Returns an Approval from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn approval_value(&self, id: &Id) -> Option<&ApprovalView> {
        map_value(&self.writes.approvals, &self.base.approvals, id)
    }

    /// Returns a Compaction boundary from the base snapshot or pending writes
    /// without read-set gating.
    #[must_use]
    pub fn compaction_value(&self, key: &(Id, Option<Id>, Id)) -> Option<&CompactionView> {
        map_value(&self.writes.compactions, &self.base.compactions, key)
    }

    /// Returns an Automation firing history from the base snapshot or pending
    /// writes without read-set gating.
    #[must_use]
    pub fn automation_firing_history(&self, work: &Id) -> Option<&Vec<AutomationFireView>> {
        map_value(
            &self.writes.automation_firings,
            &self.base.automation_firings,
            work,
        )
    }

    /// Returns the earliest Message with one ID in one Conversation from the
    /// base snapshot or pending writes without read-set gating.
    #[must_use]
    pub fn message_value(&self, id: Id, chat: Id) -> Option<&MessageView> {
        self.writes
            .messages
            .value_by_id_scope(&self.base.messages, id, chat)
    }

    /// Returns one File in a Conversation from the base snapshot or pending
    /// writes without read-set gating.
    #[must_use]
    pub fn file_value(&self, chat: Id, file: Id) -> Option<&FileView> {
        self.writes
            .files
            .value_at_keyed(&self.base.files, &(file, chat))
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
        map_value(&self.writes.pages, &self.base.pages, id)
    }

    /// Returns one Page ACL from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn page_acl_value(&self, id: &Id) -> Option<&PageAcl> {
        map_value(&self.writes.page_acls, &self.base.page_acls, id)
    }

    /// Returns one Task from the base snapshot or pending writes without
    /// read-set gating.
    #[must_use]
    pub fn task_value(&self, id: &Id) -> Option<&TaskView> {
        map_value(&self.writes.tasks, &self.base.tasks, id)
    }

    /// Returns one terminal Run from the base snapshot or pending writes
    /// without read-set gating.
    #[must_use]
    pub fn terminal_run_value(&self, id: &Id) -> Option<&RunView> {
        map_value(&self.writes.terminal_runs, &self.base.terminal_runs, id)
    }

    /// Iterates the loaded terminal Runs and current in-batch writes.
    pub fn terminal_runs_iter(&self) -> impl Iterator<Item = &RunView> {
        map_values(&self.writes.terminal_runs, &self.base.terminal_runs)
    }

    /// Returns one historical Question from the base snapshot or pending
    /// writes without read-set gating.
    #[must_use]
    pub fn question_value(&self, id: &Id) -> Option<&QuestionView> {
        map_value(&self.writes.questions, &self.base.questions, id)
    }

    /// Iterates the loaded historical Questions and current in-batch writes.
    pub fn questions_iter(&self) -> impl Iterator<Item = &QuestionView> {
        map_values(&self.writes.questions, &self.base.questions)
    }

    /// Iterates the loaded Page records and current in-batch writes.
    pub fn pages_iter(&self) -> impl Iterator<Item = (&Id, &PageRecord)> {
        map_iter(&self.writes.pages, &self.base.pages)
    }

    /// Iterates the loaded Page ACLs and current in-batch writes.
    pub fn page_acls_iter(&self) -> impl Iterator<Item = (&Id, &PageAcl)> {
        map_iter(&self.writes.page_acls, &self.base.page_acls)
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
        self.writes.messages.values(&self.base.messages)
    }

    /// Returns every File from the base snapshot and pending writes in cursor
    /// order.
    #[must_use]
    pub fn file_values(&self) -> Vec<&FileView> {
        self.writes.files.values(&self.base.files)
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
                    task_status: None,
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
    pub fn history(&self, chat: Id) -> Vec<(Author, String)> {
        self.message_values()
            .into_iter()
            .filter(|message| message.chat == chat)
            .filter(|message| crate::state::speaks_to_the_model(message))
            .map(|message| (message.author, self.model_text(message)))
            .collect()
    }

    /// Builds the Model history for a Chat between two cursors.
    #[must_use]
    pub fn history_between(&self, chat: Id, after: Seq, until: Seq) -> Vec<(Author, String)> {
        self.message_values()
            .into_iter()
            .filter(|message| message.chat == chat && message.seq > after && message.seq <= until)
            .filter(|message| crate::state::speaks_to_the_model(message))
            .map(|message| (message.author, self.model_text(message)))
            .collect()
    }

    /// Returns what the Model reads for one Message.
    #[must_use]
    pub fn model_text(&self, message: &MessageView) -> String {
        let file_ids = message.file_ids();
        let mut text = crate::state::chats::format_message_for_model(
            message,
            file_ids
                .iter()
                .filter_map(|file| self.file_value(message.chat, *file)),
        );
        text.push_str(&crate::state::app_context_prompt(&message.app_context));
        text
    }

    /// Renders Message text and its Files from the same Conversation.
    #[must_use]
    pub fn message_text(&self, chat: Id, text: &str, file_ids: &[Id]) -> String {
        crate::state::chats::format_message_text(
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
        map_values(&self.writes.memories, &self.base.memories)
    }

    /// Iterates the loaded Vault requests and current in-batch writes.
    pub fn vault_requests_iter(&self) -> impl Iterator<Item = &VaultRequestView> {
        map_values(&self.writes.vault_requests, &self.base.vault_requests)
    }

    /// Iterates the loaded Approval cards and current in-batch writes.
    pub fn approvals_iter(&self) -> impl Iterator<Item = &ApprovalView> {
        map_values(&self.writes.approvals, &self.base.approvals)
    }

    /// Iterates the loaded Compaction boundaries and current in-batch writes.
    pub fn compactions_iter(
        &self,
    ) -> impl Iterator<Item = (&(Id, Option<Id>, Id), &CompactionView)> {
        map_iter(&self.writes.compactions, &self.base.compactions)
    }

    /// Iterates the loaded firing histories and current in-batch writes.
    pub fn automation_firings_iter(&self) -> impl Iterator<Item = (&Id, &Vec<AutomationFireView>)> {
        map_iter(
            &self.writes.automation_firings,
            &self.base.automation_firings,
        )
    }

    /// Consumes the overlay and exports one coalesced delta.
    #[must_use]
    pub fn into_delta(self) -> ColdDelta {
        let group_threads = self.group_threads_delta(&self.writes);
        self.writes.into_delta(group_threads)
    }

    fn writes_as_delta(&self) -> ColdDelta {
        let group_threads = self.group_threads_delta(&self.writes);
        self.writes.clone().into_delta(group_threads)
    }

    fn group_threads_delta(&self, writes: &ColdWrites) -> GroupThreadsDelta {
        let mut group_ids = writes
            .group_threads
            .groups
            .keys()
            .copied()
            .collect::<Vec<_>>();
        group_ids.sort_unstable();
        let mut group_changes = Vec::with_capacity(group_ids.len());
        let mut thread_changes = writes
            .group_threads
            .changes
            .iter()
            .map(|(key, change)| (*key, change.clone()))
            .collect::<Vec<_>>();
        for group in group_ids {
            match writes
                .group_threads
                .groups
                .get(&group)
                .expect("a listed group exists")
            {
                GroupDelta::Delete { seq } => {
                    thread_changes.retain(|(known, _)| known.0 != group);
                    if self.base.group_threads.contains_key(&group) || self.cold_read {
                        group_changes.push((
                            group,
                            crate::state::overlay::GroupChange::Delete { seq: *seq },
                        ));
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
                        crate::state::overlay::GroupChange::Replace { seq: *seq, removed },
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
    pub(super) fn flush_writes(&mut self) {
        if self.writes.is_empty() {
            return;
        }
        let writes = std::mem::take(&mut self.writes);
        let group_threads = self.group_threads_delta(&writes);
        let delta = writes.into_delta(group_threads);
        let base = Arc::make_mut(&mut self.base);
        delta.apply_to(base);
    }

    pub(super) fn set_watermark(&mut self, watermark: Seq) {
        Arc::make_mut(&mut self.base).watermark = watermark;
    }
}

/// A base map the cold store's point operations look through.
pub(super) trait BaseMap<K, V> {
    fn base_get(&self, key: &K) -> Option<&V>;
    fn base_contains(&self, key: &K) -> bool;
}

impl<K: Eq + Hash, V> BaseMap<K, V> for HashMap<K, V> {
    fn base_get(&self, key: &K) -> Option<&V> {
        self.get(key)
    }

    fn base_contains(&self, key: &K) -> bool {
        self.contains_key(key)
    }
}

impl<K: Ord, V> BaseMap<K, V> for BTreeMap<K, V> {
    fn base_get(&self, key: &K) -> Option<&V> {
        self.get(key)
    }

    fn base_contains(&self, key: &K) -> bool {
        self.contains_key(key)
    }
}

pub(super) fn lookup_map<'a, K, V, E, B>(
    writes: &'a HashMap<K, Change<V>>,
    base: &'a B,
    read_set: &ReadSet,
    key: &K,
) -> Lookup<&'a V, E>
where
    K: Eq + Hash + Copy,
    B: BaseMap<K, V>,
    E: EntityKind<Key = K>,
{
    if let Some(change) = writes.get(key) {
        return match change {
            Change::Upsert(touch) => Lookup::Loaded(&touch.value),
            Change::Delete { .. } | Change::Evict(_) => Lookup::Absent,
        };
    }
    if !read_set.contains::<E>(key) {
        return Lookup::NotLoaded(EntityKey { key: *key });
    }
    base.base_get(key).map_or(Lookup::Absent, Lookup::Loaded)
}

pub(super) fn mutate_map<'a, K, V, E, B>(
    writes: &'a mut HashMap<K, Change<V>>,
    base: &'a B,
    read_set: &ReadSet,
    key: &K,
    seq: Seq,
) -> Lookup<&'a mut V, E>
where
    K: Eq + Hash + Copy,
    V: Clone,
    B: BaseMap<K, V>,
    E: EntityKind<Key = K>,
{
    if !writes.contains_key(key) {
        if !read_set.contains::<E>(key) {
            return Lookup::NotLoaded(EntityKey { key: *key });
        }
        if let Some(value) = base.base_get(key).cloned() {
            writes.insert(*key, Change::Upsert(Touch { value, seq }));
        }
    }
    match writes.get_mut(key) {
        Some(Change::Upsert(touch)) => {
            touch.seq = seq;
            Lookup::Loaded(&mut touch.value)
        }
        Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
    }
}

fn map_value<'a, K, V, B>(writes: &'a HashMap<K, Change<V>>, base: &'a B, key: &K) -> Option<&'a V>
where
    K: Eq + Hash,
    B: BaseMap<K, V>,
{
    match writes.get(key) {
        Some(Change::Upsert(touch)) => Some(&touch.value),
        Some(Change::Delete { .. } | Change::Evict(_)) => None,
        None => base.base_get(key),
    }
}

pub(super) fn insert_map<K, V, B>(
    writes: &mut HashMap<K, Change<V>>,
    base: &B,
    key: K,
    value: V,
    seq: Seq,
) -> Option<V>
where
    K: Eq + Hash + Copy,
    V: Clone,
    B: BaseMap<K, V>,
{
    let previous = map_value(writes, base, &key).cloned();
    writes.insert(key, Change::Upsert(Touch { value, seq }));
    previous
}

pub(super) fn remove_map<K, V, B>(
    writes: &mut HashMap<K, Change<V>>,
    base: &B,
    key: &K,
    seq: Seq,
) -> Option<V>
where
    K: Eq + Hash + Copy,
    V: Clone,
    B: BaseMap<K, V>,
{
    let previous = map_value(writes, base, key).cloned();
    if base.base_contains(key) {
        writes.insert(*key, Change::Delete { seq });
    } else {
        writes.remove(key);
    }
    previous
}

pub(super) fn retain_map<K, V>(
    writes: &mut HashMap<K, Change<V>>,
    base: &HashMap<K, V>,
    seq: Seq,
    mut keep: impl FnMut(&K, &V) -> bool,
) where
    K: Eq + Hash + Copy,
    V: Clone,
{
    let removed: Vec<K> = map_iter(writes, base)
        .filter(|&(key, value)| !keep(key, value))
        .map(|(key, _)| *key)
        .collect();
    for key in removed {
        if base.contains_key(&key) {
            writes.insert(key, Change::Delete { seq });
        } else {
            writes.remove(&key);
        }
    }
}

fn map_iter<'a, K, V>(
    writes: &'a HashMap<K, Change<V>>,
    base: &'a HashMap<K, V>,
) -> impl Iterator<Item = (&'a K, &'a V)> + 'a
where
    K: Eq + Hash,
{
    base.iter()
        .filter(move |&(key, _)| !writes.contains_key(key))
        .chain(writes.iter().filter_map(|(key, change)| match change {
            Change::Upsert(touch) => Some((key, &touch.value)),
            Change::Delete { .. } | Change::Evict(_) => None,
        }))
}

fn map_values<'a, K, V>(
    writes: &'a HashMap<K, Change<V>>,
    base: &'a HashMap<K, V>,
) -> impl Iterator<Item = &'a V> + 'a
where
    K: Eq + Hash,
{
    map_iter(writes, base).map(|(_, value)| value)
}

pub(super) fn lookup_log<'a, T, E>(
    writes: &'a LogWrites<T>,
    base: &'a HistoryLog<T>,
    read_set: &ReadSet,
    key: &T::Key,
) -> Lookup<&'a T, E>
where
    T: HistoryEntity,
    E: EntityKind<Key = T::Key>,
{
    match writes.change(key) {
        Some(HistoryChange::Upsert(value) | HistoryChange::Recreate(value)) => {
            Lookup::Loaded(value)
        }
        Some(HistoryChange::Delete) => Lookup::Absent,
        None => {
            if !read_set.contains::<E>(key) {
                return Lookup::NotLoaded(EntityKey { key: *key });
            }
            base.get_keyed(key).map_or(Lookup::Absent, Lookup::Loaded)
        }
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
