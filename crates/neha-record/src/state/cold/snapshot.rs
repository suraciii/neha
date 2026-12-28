//! The immutable projection snapshot one commit batch reads and the coalesced
//! cold delta that batch produces.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;

use neha::id::Id;
use neha::memory::MemoryScope;
use neha::seq::Seq;

use crate::state::overlay::{Change, GroupThreadsDelta, MapDelta, SetDelta};

/// One pending folder reservation write coalesced for a batch.
///
/// `preserve_existing` keeps a stored reservation or tombstone (SQL
/// `ON CONFLICT DO NOTHING`); otherwise the write replaces it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BotWorkspaceDirReservationWrite {
    pub owner: Option<Id>,
    pub preserve_existing: bool,
}

use crate::state::{
    ApprovalView, AutomationFireView, CompactionView, FileView, MemoryView, MessageView, PageAcl,
    PageRecord, QuestionView, RunScope, RunView, TaskView, ThreadView, VaultRequestView,
};

use super::log::{FileLog, HistoryDelta, MessageLog};

/// Identifies one Memory tombstone row by its canonical match key.
///
/// Shared containers (Group and Board) leave `acting_user_id` empty, so a
/// removal by one member and a re-add by another meet on the same row. Private
/// scopes keep the acting User, isolating each User's tombstones.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MemoryTombstoneKey {
    /// The Bot whose memory held the removed entry.
    pub bot: Id,
    /// The removed entry's scope.
    pub scope: MemoryScope,
    /// The Chat, Group, or Board identifier; empty when the scope has none.
    pub scope_id: String,
    /// The acting User for a private scope; empty for a shared container.
    pub acting_user_id: String,
    /// The removed entry's normalized match text.
    pub normalized_text: String,
}

impl MemoryTombstoneKey {
    /// Builds the canonical tombstone key of one Memory entry.
    ///
    /// Returns `None` when the entry's text normalizes to nothing: an empty
    /// match key names no tombstone.
    #[must_use]
    pub fn new(
        bot: Id,
        scope: MemoryScope,
        scope_id: Option<Id>,
        acting: Id,
        text: &str,
    ) -> Option<Self> {
        let normalized_text = neha::memory::normalize_memory_match_key(text);
        if normalized_text.is_empty() {
            return None;
        }
        Some(Self {
            bot,
            scope,
            scope_id: scope_id.map(|id| id.to_string()).unwrap_or_default(),
            acting_user_id: scope
                .tombstone_actor(acting)
                .map(|id| id.to_string())
                .unwrap_or_default(),
            normalized_text,
        })
    }

    /// Builds the canonical tombstone key from one stored Memory view.
    #[must_use]
    pub fn from_entry(entry: &MemoryView) -> Option<Self> {
        Self::new(
            entry.bot,
            entry.scope,
            entry.scope_id,
            entry.acting,
            &entry.text,
        )
    }
}

/// One batch's final Memory tombstone change for one match key.
#[derive(Clone, Debug, PartialEq)]
pub enum MemoryTombstoneChange {
    /// The tombstone row is written or replaced with the text captured before
    /// a User's removal and that removal's record position.
    Upsert { text: String, removed_seq: Seq },
    /// The tombstone row is removed because a Memory write re-added its text.
    Delete,
}

/// A permanent deletion that removes the Memory tombstones of one entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryTombstoneRetire {
    /// Every tombstone of one deleted Bot.
    Bot(Id),
    /// Every private tombstone whose acting User is the removed User.
    User(Id),
    /// Every tombstone of one deleted Group.
    Group(Id),
    /// Every tombstone of one deleted standalone Board.
    Board(Id),
}

impl MemoryTombstoneRetire {
    /// Returns whether this deletion removes a tombstone with these stored
    /// scope columns.
    #[must_use]
    pub fn covers(self, bot_id: &str, scope: &str, scope_id: &str, acting_user_id: &str) -> bool {
        match self {
            Self::Bot(bot) => stored_id_matches(bot_id, bot),
            Self::User(user) => stored_id_matches(acting_user_id, user),
            Self::Group(group) => {
                scope == MemoryScope::Group.as_str() && stored_id_matches(scope_id, group)
            }
            Self::Board(board) => {
                scope == MemoryScope::Board.as_str() && stored_id_matches(scope_id, board)
            }
        }
    }

    /// Returns whether this deletion removes the tombstone named by `key`.
    #[must_use]
    pub fn matches(self, key: &MemoryTombstoneKey) -> bool {
        self.covers(
            &key.bot.to_string(),
            key.scope.as_str(),
            &key.scope_id,
            &key.acting_user_id,
        )
    }
}

fn stored_id_matches(stored: &str, id: Id) -> bool {
    stored.parse::<Id>().is_ok_and(|stored| stored == id)
}

/// The cold snapshot one commit batch reads from the projection.
///
/// M1.2a populated `memories`, `vault_requests`, and `vault_uses`; M1.2b added
/// `approvals`, `compactions`, and `automation_firings`; M1.2c added `messages`,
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
    /// Automation firing histories loaded for this batch.
    pub automation_firings: HashMap<Id, Vec<AutomationFireView>>,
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
    /// Folder reservations loaded from `bot_workspace_dir_reservations` for
    /// this batch, keyed by `(computer, folder)` with the folder already in
    /// full Unicode lowercase. A missing key is unreserved; a present `None`
    /// owner is a tombstone (a deleted or imported Bot's folder).
    pub bot_workspace_dir_reservations: BTreeMap<(Id, String), Option<Id>>,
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
            automation_firings: HashMap::new(),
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
            bot_workspace_dir_reservations: BTreeMap::new(),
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
    /// The final Memory tombstone rows this batch writes or removes, keyed by
    /// their canonical match key. A permanent deletion recorded after a write
    /// drops that write here: the deletion's SQL cascade removes the row.
    pub memory_tombstones: BTreeMap<MemoryTombstoneKey, MemoryTombstoneChange>,
    /// The `RunSteered` facts this batch records, keyed by `(run, message)`
    /// with the steering event's sequence. The projected row outlives both the
    /// Run's Hot state and the pruned event stream, so a permanent deletion of
    /// the Run drops the write here: its SQL cascade removes the row.
    pub run_steers: BTreeMap<(Id, Id), Seq>,
    /// Final changes to Vault requests.
    pub vault_requests: MapDelta<Id, VaultRequestView>,
    /// Final membership changes to Vault uses.
    pub vault_uses: SetDelta<(Id, Id)>,
    /// Final changes to Approval cards.
    pub approvals: MapDelta<Id, ApprovalView>,
    /// Final changes to Compaction boundaries.
    pub compactions: MapDelta<(Id, Option<Id>, Id), CompactionView>,
    /// Final changes to Automation firing histories.
    pub automation_firings: MapDelta<Id, Vec<AutomationFireView>>,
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
    /// Folder reservation writes, keyed by `(computer, lowercased folder)`.
    pub bot_workspace_dir_reservations: BTreeMap<(Id, String), BotWorkspaceDirReservationWrite>,
    /// Computers whose every folder reservation this batch deletes.
    pub bot_workspace_dir_computer_deletes: BTreeSet<Id>,
}

impl ColdDelta {
    /// Returns whether this delta touches no cold collection.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.memories.changes.is_empty()
            && self.memory_tombstones.is_empty()
            && self.run_steers.is_empty()
            && self.vault_requests.changes.is_empty()
            && self.vault_uses.changes.is_empty()
            && self.approvals.changes.is_empty()
            && self.compactions.changes.is_empty()
            && self.automation_firings.changes.is_empty()
            && self.messages.is_empty()
            && self.files.is_empty()
            && self.group_threads.threads.is_empty()
            && self.group_threads.groups.is_empty()
            && self.pages.changes.is_empty()
            && self.page_acls.changes.is_empty()
            && self.tasks.changes.is_empty()
            && self.terminal_runs.changes.is_empty()
            && self.questions.changes.is_empty()
            && self.bot_workspace_dir_reservations.is_empty()
            && self.bot_workspace_dir_computer_deletes.is_empty()
    }

    /// Applies this delta to a materialized cold snapshot.
    pub fn apply_to(&self, snapshot: &mut ColdSnapshot) {
        // Memory tombstones and Run steer facts are projection rows the
        // planner writes, not cold snapshot state; applying a delta leaves
        // them alone.
        apply_map_delta(&self.memories, &mut snapshot.memories);
        apply_map_delta(&self.vault_requests, &mut snapshot.vault_requests);
        self.vault_uses.apply_to(&mut snapshot.vault_uses);
        apply_map_delta(&self.approvals, &mut snapshot.approvals);
        apply_map_delta(&self.compactions, &mut snapshot.compactions);
        apply_map_delta(&self.automation_firings, &mut snapshot.automation_firings);
        self.messages.apply_to(&mut snapshot.messages);
        self.files.apply_to(&mut snapshot.files);
        self.group_threads.apply_to(&mut snapshot.group_threads);
        apply_map_delta(&self.pages, &mut snapshot.pages);
        apply_map_delta(&self.page_acls, &mut snapshot.page_acls);
        apply_btree_delta(&self.tasks, &mut snapshot.tasks);
        apply_map_delta(&self.terminal_runs, &mut snapshot.terminal_runs);
        apply_map_delta(&self.questions, &mut snapshot.questions);
        // A Computer deletion removes every reservation on that Computer before
        // any later write in the same delta inserts its single row again.
        for computer in &self.bot_workspace_dir_computer_deletes {
            snapshot
                .bot_workspace_dir_reservations
                .retain(|(known, _), _| known != computer);
        }
        for ((computer, folder), write) in &self.bot_workspace_dir_reservations {
            let key = (*computer, folder.clone());
            if write.preserve_existing && snapshot.bot_workspace_dir_reservations.contains_key(&key)
            {
                continue;
            }
            snapshot
                .bot_workspace_dir_reservations
                .insert(key, write.owner);
        }
    }
}

fn apply_map_delta<K, V>(changes: &MapDelta<K, V>, target: &mut HashMap<K, V>)
where
    K: Eq + Hash + Copy,
    V: Clone,
{
    for (key, change) in &changes.changes {
        match change {
            Change::Upsert(touch) => {
                target.insert(*key, touch.value.clone());
            }
            Change::Delete { .. } | Change::Evict(_) => {
                target.remove(key);
            }
        }
    }
}

fn apply_btree_delta<K, V>(changes: &MapDelta<K, V>, target: &mut BTreeMap<K, V>)
where
    K: Ord + Copy,
    V: Clone,
{
    for (key, change) in &changes.changes {
        match change {
            Change::Upsert(touch) => {
                target.insert(*key, touch.value.clone());
            }
            Change::Delete { .. } | Change::Evict(_) => {
                target.remove(key);
            }
        }
    }
}
