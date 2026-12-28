//! The single cold-state surface reducers read and write, implemented over the
//! batch-scoped [`ColdStore`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::state::access::{EntityKey, Lookup};
use crate::state::overlay::{Change, Touch};
use crate::state::{
    ApprovalView, AutomationFireView, CompactionView, FileView, MemoryView, MessageView, PageAcl,
    PageRecord, QuestionView, RunScope, RunView, TaskView, ThreadView, VaultRequestView,
};

use super::log::{HistoryError, HistoryKey};
use super::store::{
    ColdStore, GroupDelta, insert_map, lookup_log, lookup_map, mutate_map, remove_map, retain_map,
};

use super::{
    Approvals, AutomationFirings, Compactions, Files, GroupThreads, HistoricalQuestions, Memories,
    MemoryTombstoneChange, MemoryTombstoneKey, MemoryTombstoneRetire, Messages, PageAcls, Pages,
    Tasks, TerminalRuns, VaultRequests,
};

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
    /// Records the tombstone of one Memory entry a User removed, capturing
    /// the entry's text and this record position before the entry goes away.
    fn tombstone_memory(&mut self, entry: &MemoryView, removed_seq: Seq);
    /// Clears the tombstone matching one Memory entry a write re-added.
    fn clear_memory_tombstone(&mut self, entry: &MemoryView);
    /// Removes the tombstones one permanent entity deletion covers.
    fn retire_memory_tombstones(&mut self, retire: MemoryTombstoneRetire);
    /// Records the durable `RunSteered` fact of one Run and Message at the
    /// steering event's sequence. Recording the same pair again is idempotent.
    fn record_run_steer(&mut self, run: Id, message: Id, seq: Seq);
    /// Drops pending Run steer writes for Runs a permanent deletion removes;
    /// the deletion's SQL cascade removes their stored rows.
    fn retire_run_steers(&mut self, runs: &BTreeSet<Id>);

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

    /// Reads the folder reservation of one Computer for a lowercased folder.
    ///
    /// `None` means the folder is free on that Computer; `Some(owner)` means a
    /// row reserves it, with `None` owner for a tombstone (a deleted or
    /// imported Bot's folder).
    fn bot_workspace_dir_reservation(&self, computer: Id, folder: &str) -> Option<Option<Id>>;
    /// Reserves one lowercased folder name on one Computer.
    ///
    /// `preserve_existing` keeps a stored reservation or tombstone, matching
    /// the writer's `ON CONFLICT DO NOTHING`; otherwise the write replaces the
    /// stored owner.
    fn reserve_bot_workspace_dir(
        &mut self,
        computer: Id,
        folder: String,
        owner: Option<Id>,
        preserve_existing: bool,
    );
    /// Deletes every folder reservation one removed Computer held, clearing its
    /// loaded and pending rows and recording the deletion.
    fn delete_computer_bot_workspace_dirs(&mut self, computer: Id);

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

    /// Reads one Automation's firing history after the batch read set.
    fn automation_firing(&self, work: &Id) -> Lookup<&Vec<AutomationFireView>, AutomationFirings>;
    /// Reads one firing history for an in-place update.
    fn automation_firing_mut(
        &mut self,
        work: &Id,
    ) -> Lookup<&mut Vec<AutomationFireView>, AutomationFirings>;
    /// Reads or creates one firing history for an append.
    fn automation_firing_entry(
        &mut self,
        work: &Id,
    ) -> Lookup<&mut Vec<AutomationFireView>, AutomationFirings>;
    /// Iterates the loaded firing histories and current in-batch writes.
    fn automation_firings(&self) -> impl Iterator<Item = (&Id, &Vec<AutomationFireView>)>;
    /// Reads one firing history without read-set gating.
    fn automation_firing_history(&self, work: &Id) -> Option<&Vec<AutomationFireView>>;
    /// Returns whether one occurrence already has a firing.
    fn automation_fired(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.automation_firing_history(&work)
            .is_some_and(|history| {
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
    fn terminal_run(&self, id: &Id) -> Lookup<&RunView, TerminalRuns>;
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
    fn question(&self, id: &Id) -> Lookup<&QuestionView, HistoricalQuestions>;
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

    /// The still-active Runs of each cold-read Bot scope's own Bot.
    fn cascaded_active_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        None
    }

    /// Returns whether a quiet check Run already owns one Automation occurrence.
    fn quiet_check_seen(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.terminal_runs().any(|run| {
            run.quiet
                && run.automation == Some(work)
                && run.automation_scheduled_at == Some(scheduled_at)
        })
    }

    /// Reads the Message at one Conversation cursor from the loaded snapshot.
    fn message_at(&self, chat: Id, seq: Seq) -> Result<Option<&MessageView>, HistoryError>;
}

impl ColdAccess for ColdStore {
    fn begin_event(&mut self, seq: Seq) {
        self.writes.revived.clear();
        if self.event_checkpoints {
            #[cfg(test)]
            crate::state::overlay::probes::record_checkpoint();
            self.checkpoint = Some(Box::new(self.clone()));
        }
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
        lookup_map(
            &self.writes.memories,
            &self.base.memories,
            &self.read_set,
            id,
        )
    }

    fn memory_mut(&mut self, id: &Id) -> Lookup<&mut MemoryView, Memories> {
        mutate_map(
            &mut self.writes.memories,
            &self.base.memories,
            &self.read_set,
            id,
            self.current_seq,
        )
    }

    fn insert_memory(&mut self, id: Id, value: MemoryView) -> Option<MemoryView> {
        insert_map(
            &mut self.writes.memories,
            &self.base.memories,
            id,
            value,
            self.current_seq,
        )
    }

    fn remove_memory(&mut self, id: &Id) -> Option<MemoryView> {
        remove_map(
            &mut self.writes.memories,
            &self.base.memories,
            id,
            self.current_seq,
        )
    }

    fn retain_memories(&mut self, keep: impl FnMut(&Id, &MemoryView) -> bool) {
        retain_map(
            &mut self.writes.memories,
            &self.base.memories,
            self.current_seq,
            keep,
        );
    }

    fn memories(&self) -> impl Iterator<Item = &MemoryView> {
        self.memories_iter()
    }

    fn tombstone_memory(&mut self, entry: &MemoryView, removed_seq: Seq) {
        let Some(key) = MemoryTombstoneKey::from_entry(entry) else {
            return;
        };
        self.writes.memory_tombstones.insert(
            key,
            MemoryTombstoneChange::Upsert {
                text: entry.text.clone(),
                removed_seq,
            },
        );
    }

    fn clear_memory_tombstone(&mut self, entry: &MemoryView) {
        let Some(key) = MemoryTombstoneKey::from_entry(entry) else {
            return;
        };
        self.writes
            .memory_tombstones
            .insert(key, MemoryTombstoneChange::Delete);
    }

    fn retire_memory_tombstones(&mut self, retire: MemoryTombstoneRetire) {
        self.writes
            .memory_tombstones
            .retain(|key, _| !retire.matches(key));
    }

    fn record_run_steer(&mut self, run: Id, message: Id, seq: Seq) {
        self.writes.run_steers.insert((run, message), seq);
    }

    fn retire_run_steers(&mut self, runs: &BTreeSet<Id>) {
        self.writes
            .run_steers
            .retain(|(run, _), _| !runs.contains(run));
    }

    fn vault_request(&self, id: &Id) -> Lookup<&VaultRequestView, VaultRequests> {
        lookup_map(
            &self.writes.vault_requests,
            &self.base.vault_requests,
            &self.read_set,
            id,
        )
    }

    fn vault_request_mut(&mut self, id: &Id) -> Lookup<&mut VaultRequestView, VaultRequests> {
        mutate_map(
            &mut self.writes.vault_requests,
            &self.base.vault_requests,
            &self.read_set,
            id,
            self.current_seq,
        )
    }

    fn insert_vault_request(
        &mut self,
        id: Id,
        value: VaultRequestView,
    ) -> Option<VaultRequestView> {
        insert_map(
            &mut self.writes.vault_requests,
            &self.base.vault_requests,
            id,
            value,
            self.current_seq,
        )
    }

    fn retain_vault_requests(&mut self, keep: impl FnMut(&Id, &VaultRequestView) -> bool) {
        retain_map(
            &mut self.writes.vault_requests,
            &self.base.vault_requests,
            self.current_seq,
            keep,
        );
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

    fn bot_workspace_dir_reservation(&self, computer: Id, folder: &str) -> Option<Option<Id>> {
        let key = (computer, folder.to_owned());
        let stored = || {
            if self
                .writes
                .bot_workspace_dir_computer_deletes
                .contains(&computer)
            {
                None
            } else {
                self.base.bot_workspace_dir_reservations.get(&key).copied()
            }
        };
        match self.writes.bot_workspace_dir_reservations.get(&key) {
            Some(write) if write.preserve_existing => stored().or(Some(write.owner)),
            Some(write) => Some(write.owner),
            None => stored(),
        }
    }

    fn reserve_bot_workspace_dir(
        &mut self,
        computer: Id,
        folder: String,
        owner: Option<Id>,
        preserve_existing: bool,
    ) {
        let key = (computer, folder);
        let write = super::snapshot::BotWorkspaceDirReservationWrite {
            owner,
            preserve_existing,
        };
        if preserve_existing {
            self.writes
                .bot_workspace_dir_reservations
                .entry(key)
                .or_insert(write);
        } else {
            self.writes
                .bot_workspace_dir_reservations
                .insert(key, write);
        }
    }

    fn delete_computer_bot_workspace_dirs(&mut self, computer: Id) {
        self.writes
            .bot_workspace_dir_reservations
            .retain(|(known, _), _| *known != computer);
        self.writes
            .bot_workspace_dir_computer_deletes
            .insert(computer);
    }

    fn approval(&self, id: &Id) -> Lookup<&ApprovalView, Approvals> {
        lookup_map(
            &self.writes.approvals,
            &self.base.approvals,
            &self.read_set,
            id,
        )
    }

    fn approval_mut(&mut self, id: &Id) -> Lookup<&mut ApprovalView, Approvals> {
        mutate_map(
            &mut self.writes.approvals,
            &self.base.approvals,
            &self.read_set,
            id,
            self.current_seq,
        )
    }

    fn push_approval(&mut self, value: ApprovalView) {
        let key = value.approval;
        self.writes.approvals.insert(
            key,
            Change::Upsert(Touch {
                value,
                seq: self.current_seq,
            }),
        );
    }

    fn remove_approval(&mut self, id: &Id) -> Option<ApprovalView> {
        remove_map(
            &mut self.writes.approvals,
            &self.base.approvals,
            id,
            self.current_seq,
        )
    }

    fn retain_approvals(&mut self, keep: impl FnMut(&Id, &ApprovalView) -> bool) {
        retain_map(
            &mut self.writes.approvals,
            &self.base.approvals,
            self.current_seq,
            keep,
        );
    }

    fn approvals(&self) -> impl Iterator<Item = &ApprovalView> {
        self.approvals_iter()
    }

    fn approval_value(&self, id: &Id) -> Option<&ApprovalView> {
        ColdStore::approval_value(self, id)
    }

    fn compaction(&self, key: &(Id, Option<Id>, Id)) -> Lookup<&CompactionView, Compactions> {
        lookup_map(
            &self.writes.compactions,
            &self.base.compactions,
            &self.read_set,
            key,
        )
    }

    fn insert_compaction(
        &mut self,
        key: (Id, Option<Id>, Id),
        value: CompactionView,
    ) -> Option<CompactionView> {
        insert_map(
            &mut self.writes.compactions,
            &self.base.compactions,
            key,
            value,
            self.current_seq,
        )
    }

    fn retain_compactions(
        &mut self,
        keep: impl FnMut(&(Id, Option<Id>, Id), &CompactionView) -> bool,
    ) {
        retain_map(
            &mut self.writes.compactions,
            &self.base.compactions,
            self.current_seq,
            keep,
        );
    }

    fn compactions(&self) -> impl Iterator<Item = (&(Id, Option<Id>, Id), &CompactionView)> {
        self.compactions_iter()
    }

    fn compaction_value(&self, key: &(Id, Option<Id>, Id)) -> Option<&CompactionView> {
        ColdStore::compaction_value(self, key)
    }

    fn automation_firing(&self, work: &Id) -> Lookup<&Vec<AutomationFireView>, AutomationFirings> {
        lookup_map(
            &self.writes.automation_firings,
            &self.base.automation_firings,
            &self.read_set,
            work,
        )
    }

    fn automation_firing_mut(
        &mut self,
        work: &Id,
    ) -> Lookup<&mut Vec<AutomationFireView>, AutomationFirings> {
        mutate_map(
            &mut self.writes.automation_firings,
            &self.base.automation_firings,
            &self.read_set,
            work,
            self.current_seq,
        )
    }

    fn automation_firing_entry(
        &mut self,
        work: &Id,
    ) -> Lookup<&mut Vec<AutomationFireView>, AutomationFirings> {
        if matches!(
            self.writes.automation_firings.get(work),
            Some(Change::Delete { .. } | Change::Evict(_))
        ) {
            self.writes.automation_firings.insert(
                *work,
                Change::Upsert(Touch {
                    value: Vec::new(),
                    seq: self.current_seq,
                }),
            );
        }
        if !self.writes.automation_firings.contains_key(work) {
            if !self.read_set.contains::<AutomationFirings>(work) {
                return Lookup::NotLoaded(EntityKey { key: *work });
            }
            let value = self
                .base
                .automation_firings
                .get(work)
                .cloned()
                .unwrap_or_default();
            self.writes.automation_firings.insert(
                *work,
                Change::Upsert(Touch {
                    value,
                    seq: self.current_seq,
                }),
            );
        } else if let Some(Change::Upsert(touch)) = self.writes.automation_firings.get_mut(work) {
            touch.seq = self.current_seq;
        }
        match self.writes.automation_firings.get_mut(work) {
            Some(Change::Upsert(touch)) => Lookup::Loaded(&mut touch.value),
            Some(Change::Delete { .. } | Change::Evict(_)) | None => Lookup::Absent,
        }
    }

    fn automation_firings(&self) -> impl Iterator<Item = (&Id, &Vec<AutomationFireView>)> {
        self.automation_firings_iter()
    }

    fn automation_firing_history(&self, work: &Id) -> Option<&Vec<AutomationFireView>> {
        ColdStore::automation_firing_history(self, work)
    }

    fn message(&self, id: Id, chat: Id) -> Lookup<&MessageView, Messages> {
        // A Message this batch wrote or deleted is authoritative regardless of
        // the snapshot read set, matching every other cold collection.
        let written = self
            .writes
            .messages
            .touches_id_scope(&self.base.messages, id, chat);
        if !written && !self.read_set.contains::<Messages>(&(id, chat)) {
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
        lookup_log(&self.writes.files, &self.base.files, &self.read_set, key)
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
            if self.cold_read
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
        lookup_map(&self.writes.pages, &self.base.pages, &self.read_set, id)
    }

    fn page_mut(&mut self, id: &Id) -> Lookup<&mut PageRecord, Pages> {
        mutate_map(
            &mut self.writes.pages,
            &self.base.pages,
            &self.read_set,
            id,
            self.current_seq,
        )
    }

    fn insert_page(&mut self, id: Id, value: PageRecord) -> Option<PageRecord> {
        insert_map(
            &mut self.writes.pages,
            &self.base.pages,
            id,
            value,
            self.current_seq,
        )
    }

    fn remove_page(&mut self, id: &Id) -> Option<PageRecord> {
        remove_map(
            &mut self.writes.pages,
            &self.base.pages,
            id,
            self.current_seq,
        )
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

    fn retain_pages(&mut self, keep: impl FnMut(&Id, &PageRecord) -> bool) {
        retain_map(
            &mut self.writes.pages,
            &self.base.pages,
            self.current_seq,
            keep,
        );
    }

    fn pages(&self) -> impl Iterator<Item = (&Id, &PageRecord)> {
        self.pages_iter()
    }

    fn page_acl(&self, id: &Id) -> Lookup<&PageAcl, PageAcls> {
        lookup_map(
            &self.writes.page_acls,
            &self.base.page_acls,
            &self.read_set,
            id,
        )
    }

    fn insert_page_acl(&mut self, id: Id, value: PageAcl) -> Option<PageAcl> {
        insert_map(
            &mut self.writes.page_acls,
            &self.base.page_acls,
            id,
            value,
            self.current_seq,
        )
    }

    fn remove_page_acl(&mut self, id: &Id) -> Option<PageAcl> {
        remove_map(
            &mut self.writes.page_acls,
            &self.base.page_acls,
            id,
            self.current_seq,
        )
    }

    fn page_acl_entries(&self) -> impl Iterator<Item = (&Id, &PageAcl)> {
        self.page_acls_iter()
    }

    fn task(&self, id: &Id) -> Lookup<&TaskView, Tasks> {
        lookup_map(&self.writes.tasks, &self.base.tasks, &self.read_set, id)
    }

    fn task_mut(&mut self, id: &Id) -> Lookup<&mut TaskView, Tasks> {
        mutate_map(
            &mut self.writes.tasks,
            &self.base.tasks,
            &self.read_set,
            id,
            self.current_seq,
        )
    }

    fn insert_task(&mut self, id: Id, value: TaskView) -> Option<TaskView> {
        insert_map(
            &mut self.writes.tasks,
            &self.base.tasks,
            id,
            value,
            self.current_seq,
        )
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

    fn terminal_run(&self, id: &Id) -> Lookup<&RunView, TerminalRuns> {
        lookup_map(
            &self.writes.terminal_runs,
            &self.base.terminal_runs,
            &self.read_set,
            id,
        )
    }

    fn insert_terminal_run(&mut self, id: Id, value: RunView) -> Option<RunView> {
        insert_map(
            &mut self.writes.terminal_runs,
            &self.base.terminal_runs,
            id,
            value,
            self.current_seq,
        )
    }

    fn remove_terminal_run(&mut self, id: &Id) -> Option<RunView> {
        remove_map(
            &mut self.writes.terminal_runs,
            &self.base.terminal_runs,
            id,
            self.current_seq,
        )
    }

    fn retain_terminal_runs(&mut self, keep: impl FnMut(&Id, &RunView) -> bool) {
        retain_map(
            &mut self.writes.terminal_runs,
            &self.base.terminal_runs,
            self.current_seq,
            keep,
        );
    }

    fn terminal_runs(&self) -> impl Iterator<Item = &RunView> {
        self.terminal_runs_iter()
    }

    fn terminal_run_value(&self, id: &Id) -> Option<&RunView> {
        ColdStore::terminal_run_value(self, id)
    }

    fn question(&self, id: &Id) -> Lookup<&QuestionView, HistoricalQuestions> {
        lookup_map(
            &self.writes.questions,
            &self.base.questions,
            &self.read_set,
            id,
        )
    }

    fn insert_question(&mut self, id: Id, value: QuestionView) -> Option<QuestionView> {
        insert_map(
            &mut self.writes.questions,
            &self.base.questions,
            id,
            value,
            self.current_seq,
        )
    }

    fn remove_question(&mut self, id: &Id) -> Option<QuestionView> {
        remove_map(
            &mut self.writes.questions,
            &self.base.questions,
            id,
            self.current_seq,
        )
    }

    fn retain_questions(&mut self, keep: impl FnMut(&Id, &QuestionView) -> bool) {
        retain_map(
            &mut self.writes.questions,
            &self.base.questions,
            self.current_seq,
            keep,
        );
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
        self.cold_read.then_some(&self.base.run_ids)
    }

    fn cascaded_active_run_ids(&self) -> Option<&BTreeMap<RunScope, BTreeSet<Id>>> {
        self.cold_read.then_some(&self.base.active_run_ids)
    }

    fn message_at(&self, chat: Id, seq: Seq) -> Result<Option<&MessageView>, HistoryError> {
        self.writes
            .messages
            .message_at(&self.base.messages, chat, seq)
    }
}
