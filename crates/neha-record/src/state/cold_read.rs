//! The cold read planner: the historical state a commit batch reads before
//! reducing its events.
//!
//! A Space keeps Hot state to Class A entities, active Runs, and pending or
//! active-Run Questions, so it reads the cold collections one batch's reducer
//! will point-read from the projection before the append transaction opens. The
//! read records the projection snapshot's cursor and manifest, so
//! [`crate::commit::CommitPlan`] can refuse a snapshot that is not the plan's
//! expected sequence.
//!
//! A File is keyed by `(id, chat)`: one ID may exist in two Conversations, so a
//! point read names both. `file_scopes` stores exactly that key, which means a
//! requested Conversation's row proves that attachment and a missing row is
//! the File being absent from that Conversation, not an unprovable one.
//! `file_scopes` also loads the rows a Conversation cascade removes, because
//! the projection deletes those rows per File.
//!
//! A cascade that deletes a Bot or removes a User also deletes Runs. The
//! reducer may not scan the resident Run history for them once that history is
//! unloaded, so the cold read names the Runs each cascade scope removes: the
//! projection is asked with the same predicate the projection and entity
//! writers apply (#657), and the reducer deletes those typed ids instead of
//! retaining the Run map.
//!
//! Pages travel with the event that names one, and `UserRemoved` loads every
//! Page its owner holds; `BotDeleted` loads its Pages as one snapshot
//! (`sql_pages_by_bot`) so the cascade removes writable Pages while read-only
//! archives survive. Task events load the Task, its dependency closure, and
//! (when a completion may unlock dependents) the waiting Tasks of its Group.
//!
//! A batch that point-reads another historical collection needs that
//! collection's own cold read entries.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    EventData, EventDraft, EventKind, PAGE_CARD_KIND, PageCardReference, StandingOutcome,
};
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::projection::{RunScope, manifest_version_compatible};
use crate::state::{
    ColdSnapshot, FileLog, FileView, MessageLog, MessageView, ReadSet, State, StateAccess,
};
use crate::store_error::StoreError;

/// The largest ID or scope set one cold read statement binds.
///
/// SQLite caps a statement at 999 variables; PostgreSQL has a larger but still
/// finite cap. Chunking at the same size keeps both backends on the same rows.
pub const COLD_READ_CHUNK: usize = 500;

/// The largest exact `(chat, file)` pair set one point-read statement binds.
///
/// A pair costs two binds; staying under 800 variables keeps SQLite's 999
/// variable cap while PostgreSQL accepts the same statements.
pub const COLD_READ_PAIR_CHUNK: usize = 400;

/// Why a projection snapshot could not serve a cold read.
#[derive(Debug, thiserror::Error)]
pub enum ColdReadError {
    /// The projection could not be read.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// This reader has no projection rows to serve a cold read.
    #[error("this record reader does not support cold reads")]
    Unsupported,
    /// The projection marker does not certify the File-scope table.
    ///
    /// A version 2 manifest was written before `file_scopes` existed, so
    /// its rows cannot be trusted for a cold read. The Space must rebuild.
    #[error("the projection manifest does not certify File scopes; restart to rebuild projections")]
    Untrusted,
    /// The projection cursor is not recorded, so no snapshot can be validated.
    #[error("the projection cursor is not recorded")]
    MissingCursor,
}

/// The historical entities, cascade scopes, and watermark one commit batch
/// needs from one projection snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColdReadRequest {
    /// The base State's last applied sequence.
    pub expected_seq: Seq,
    /// The File identifiers the batch's events name.
    ///
    /// Point reads are expressed by [`Self::read_set`]; a File ID alone cannot
    /// prove which Conversation's row the batch may read, so the reader never
    /// fetches rows by ID alone.
    pub file_ids: BTreeSet<Id>,
    /// The Conversations whose complete File scope the batch's cascades touch.
    pub file_scopes: BTreeSet<Id>,
    /// Specific `(chat, up_to_seq)` cursors checked by `ChatCompacted`.
    pub message_cursors: BTreeSet<(Id, Seq)>,
    /// `(message, chat)` point reads to fetch from SQL.
    pub sql_messages: BTreeSet<(Id, Id)>,
    /// Page IDs to fetch from `pages` + `page_versions`.
    pub sql_pages: BTreeSet<Id>,
    /// Bots whose Pages must be loaded from `pages` on `BotDeleted`.
    pub sql_pages_by_bot: BTreeSet<Id>,
    /// Owner IDs whose Pages must be loaded from `pages` on `UserRemoved`.
    pub page_owner_scopes: BTreeSet<Id>,
    /// Task IDs to fetch from `tasks`.
    pub sql_tasks: BTreeSet<Id>,
    /// Task IDs whose direct `needs` must also be loaded from `tasks`.
    pub chase_task_needs_direct: BTreeSet<Id>,
    /// Task IDs whose transitive `needs` closure must be loaded for cycle checks.
    pub chase_task_needs_transitive: BTreeSet<Id>,
    /// Completed Task IDs whose 1-hop `Waiting` dependents (and their direct `needs`)
    /// must be loaded from `tasks` for `unlock()`.
    pub chase_task_unlocks: BTreeSet<Id>,
    /// Run IDs whose bound Task (`active_run_id = run`) must be loaded from
    /// `tasks`.
    ///
    /// Only the three expiry events request this, for the N-1 replay
    /// compatibility rule that unblocks a Task bound to an expired wait.
    pub sql_tasks_by_active_run: BTreeSet<Id>,
    /// Approval IDs to fetch from `approvals`.
    pub sql_approvals: BTreeSet<Id>,
    /// Memory IDs to fetch from `memories`.
    pub sql_memories: BTreeSet<Id>,
    /// Vault request IDs to fetch from `vault_requests` (also chases `request.run`).
    pub sql_vault_requests: BTreeSet<Id>,
    /// `(run, step, call)` keys to fetch from `vault_requests` for `VaultAnswered`.
    pub sql_vault_requests_by_call: BTreeSet<(Id, u32, String)>,
    /// Run IDs not present in Hot `base.runs` to fetch from `runs`.
    pub sql_runs: BTreeSet<Id>,
    /// Question IDs not present in Hot `base.questions` to fetch from `questions`.
    pub sql_questions: BTreeSet<Id>,
    /// Targeted `(work_id, scheduled_at)` firing keys to fetch from `standing_firings`.
    pub sql_standing_firing_occurrences: BTreeSet<(Id, Timestamp)>,
    /// Targeted `(work_id, run_id)` firing keys to fetch from `standing_firings`.
    pub sql_standing_firing_runs: BTreeSet<(Id, Id)>,
    /// Compaction keys `(chat, thread, bot)` to fetch from `compactions`.
    pub sql_compactions: BTreeSet<(Id, Option<Id>, Id)>,
    /// Group Thread keys `(group, thread)` to fetch from `threads`.
    pub sql_group_threads: BTreeSet<(Id, Id)>,
    /// Run IDs (not in Hot `base.runs`) whose anchor `run.message` (and Group
    /// Thread, if any) must be chased inside the same repeatable-read snapshot.
    pub chase_run_messages: BTreeSet<Id>,
    /// Run IDs (not in Hot `base.runs`) whose `standing_work_id` firing row
    /// must be chased on `RunFinished`.
    pub chase_run_standing: BTreeSet<Id>,
    /// `(run, message)` pairs for `RunSteered` whose Run was not in Hot `base.runs`.
    pub chase_steer_messages: BTreeSet<(Id, Id)>,
    /// `(group, message)` pairs for `MessageAdded` in a Group whose parent or
    /// source Message's `thread_id` must be chased into `threads`.
    pub chase_group_thread_messages: BTreeSet<(Id, Id)>,
    /// The historical point reads the batch's reducer may make.
    pub read_set: ReadSet,
    /// The Run-deletion scopes the batch's cascades remove.
    ///
    /// One batch may carry several cascades (two deleted Bots, or a User
    /// removal beside a Bot deletion), so the scopes stay separate: the
    /// reducer deletes the Runs of its own event and never another event's.
    pub run_scopes: Vec<RunScope>,
    /// `(computer, lowercased folder)` folder reservations the reducers read.
    ///
    /// Only `BotCreated` (its own Computer and folder) and `BotMoved` (the
    /// Computer it leaves) read a reservation; the other Bot events and
    /// `ComputerDeleted` read none.
    pub bot_workspace_dir_reservations: BTreeSet<(Id, String)>,
}

impl Default for ColdReadRequest {
    fn default() -> Self {
        Self {
            expected_seq: Seq::ZERO,
            file_ids: BTreeSet::new(),
            file_scopes: BTreeSet::new(),
            message_cursors: BTreeSet::new(),
            sql_messages: BTreeSet::new(),
            sql_pages: BTreeSet::new(),
            sql_pages_by_bot: BTreeSet::new(),
            page_owner_scopes: BTreeSet::new(),
            sql_tasks: BTreeSet::new(),
            chase_task_needs_direct: BTreeSet::new(),
            chase_task_needs_transitive: BTreeSet::new(),
            chase_task_unlocks: BTreeSet::new(),
            sql_tasks_by_active_run: BTreeSet::new(),
            sql_approvals: BTreeSet::new(),
            sql_memories: BTreeSet::new(),
            sql_vault_requests: BTreeSet::new(),
            sql_vault_requests_by_call: BTreeSet::new(),
            sql_runs: BTreeSet::new(),
            sql_questions: BTreeSet::new(),
            sql_standing_firing_occurrences: BTreeSet::new(),
            sql_standing_firing_runs: BTreeSet::new(),
            sql_compactions: BTreeSet::new(),
            sql_group_threads: BTreeSet::new(),
            chase_run_messages: BTreeSet::new(),
            chase_run_standing: BTreeSet::new(),
            chase_steer_messages: BTreeSet::new(),
            chase_group_thread_messages: BTreeSet::new(),
            read_set: ReadSet::default(),
            run_scopes: Vec::new(),
            bot_workspace_dir_reservations: BTreeSet::new(),
        }
    }
}

impl ColdReadRequest {
    /// Returns whether this batch needs any SQL projection read before commit.
    ///
    /// Commits that only touch Hot control/active-run state (for example
    /// `ActionStarted`, `ActionFinished`, `RunStep`, or `BotUpdated`) skip the
    /// SQL round-trip completely and construct an empty batch at `expected_seq`.
    pub fn needs_cold_read(&self) -> bool {
        !self.file_ids.is_empty()
            || !self.file_scopes.is_empty()
            || !self.message_cursors.is_empty()
            || !self.sql_messages.is_empty()
            || !self.sql_pages.is_empty()
            || !self.sql_pages_by_bot.is_empty()
            || !self.page_owner_scopes.is_empty()
            || !self.sql_tasks.is_empty()
            || !self.chase_task_needs_direct.is_empty()
            || !self.chase_task_needs_transitive.is_empty()
            || !self.chase_task_unlocks.is_empty()
            || !self.sql_tasks_by_active_run.is_empty()
            || !self.sql_approvals.is_empty()
            || !self.sql_memories.is_empty()
            || !self.sql_vault_requests.is_empty()
            || !self.sql_vault_requests_by_call.is_empty()
            || !self.sql_runs.is_empty()
            || !self.sql_questions.is_empty()
            || !self.sql_standing_firing_occurrences.is_empty()
            || !self.sql_standing_firing_runs.is_empty()
            || !self.sql_compactions.is_empty()
            || !self.sql_group_threads.is_empty()
            || !self.chase_run_messages.is_empty()
            || !self.chase_run_standing.is_empty()
            || !self.chase_steer_messages.is_empty()
            || !self.chase_group_thread_messages.is_empty()
            || !self.run_scopes.is_empty()
            || !self.bot_workspace_dir_reservations.is_empty()
    }

    /// Derives every historical entity one batch of already-committed events
    /// may read from the base State (used by resumable rebuild and catch-up).
    pub fn for_events(base: &State, expected_seq: Seq, events: &[neha::record::Event]) -> Self {
        let drafts: Vec<EventDraft> = events
            .iter()
            .map(|event| {
                let mut draft = EventDraft::new(event.kind, event.author, event.data.clone());
                if let Some(acting) = event.acting {
                    draft = draft.acting(acting);
                }
                draft
            })
            .collect();
        Self::for_batch(base, expected_seq, &drafts)
    }

    /// Derives every historical entity one batch may read from the base State
    /// and its drafts.
    pub fn for_batch(base: &State, expected_seq: Seq, drafts: &[EventDraft]) -> Self {
        let mut request = Self {
            expected_seq,
            ..Self::default()
        };
        let cascades = drafts
            .iter()
            .any(|draft| matches!(draft.kind, EventKind::BotDeleted | EventKind::UserRemoved));
        let mut chats = if cascades {
            base.chats
                .iter()
                .map(|(chat, view)| (*chat, (view.owner, view.bot)))
                .collect::<BTreeMap<_, _>>()
        } else {
            BTreeMap::new()
        };
        let mut file_scopes = BTreeSet::new();
        let mut batch_groups: HashSet<Id> = HashSet::new();
        // Tracks Runs created earlier in the same batch: (chat, message, standing_work).
        let mut batch_runs: HashMap<Id, (Id, Id, Option<Id>)> = HashMap::new();
        // Tracks Messages created earlier in the same batch so later events in
        // the same batch still add them to `read_set` without paying a SQL read.
        let mut batch_messages: HashSet<(Id, Id)> = HashSet::new();
        let mut batch_questions: HashMap<Id, Id> = HashMap::new();
        let mut batch_vault_requests: HashMap<Id, Id> = HashMap::new();
        let mut batch_vault_request_calls: HashSet<(Id, u32, String)> = HashSet::new();
        let mut batch_tasks: HashSet<Id> = HashSet::new();
        let mut batch_task_needs: HashMap<Id, Vec<Id>> = HashMap::new();
        let mut batch_approvals: HashSet<Id> = HashSet::new();
        let mut batch_memories: HashSet<Id> = HashSet::new();
        let mut batch_bot_folders: HashMap<Id, String> = HashMap::new();

        for draft in drafts {
            let Ok(data) = draft.kind.decode(&draft.data) else {
                continue;
            };
            match data {
                EventData::FileAdded(added) => request.file(added.chat, added.file),
                EventData::FileDeleted(deleted) => request.file(deleted.chat, deleted.file),
                EventData::GroupCreated(created) => {
                    batch_groups.insert(created.group);
                }
                EventData::BoardCreated(created) if created.standalone => {
                    batch_groups.insert(created.board);
                }
                EventData::MessageAdded(added) => {
                    let is_group = base.is_threaded_container(added.chat)
                        || batch_groups.contains(&added.chat);
                    for file in neha::record::canonical_message_files(added.file, &added.files) {
                        request.file(added.chat, file);
                    }
                    if let Some(file) = added.card.as_ref().and_then(|card| card.file) {
                        request.file(added.chat, file);
                    }
                    if let Some(card) = &added.card
                        && card.kind == PAGE_CARD_KIND
                        && let Some(input) = &card.input
                        && let Ok(reference) =
                            serde_json::from_value::<PageCardReference>(input.clone())
                    {
                        request.page(reference.page, true);
                    }
                    if let Some(handoff) = &added.handoff {
                        request.message(added.chat, handoff.root, &batch_messages);
                    }
                    if let Some(reply) = added.reply_to {
                        request.message(added.chat, reply, &batch_messages);
                        if is_group {
                            request
                                .chase_group_thread_messages
                                .insert((added.chat, reply));
                        }
                    }
                    if let Some(run_id) = added.run {
                        request.run(base, &batch_runs, run_id);
                        if let Some(run) = base.runs.get(&run_id) {
                            request.message(added.chat, run.message, &batch_messages);
                            if is_group {
                                if let Some(thread) = run.thread_id {
                                    request.group_thread(added.chat, thread);
                                }
                                request
                                    .chase_group_thread_messages
                                    .insert((added.chat, run.message));
                            }
                        } else if let Some((_, msg, _)) = batch_runs.get(&run_id) {
                            request.message(added.chat, *msg, &batch_messages);
                            if is_group {
                                request
                                    .chase_group_thread_messages
                                    .insert((added.chat, *msg));
                            }
                        } else {
                            request.chase_run_messages.insert(run_id);
                        }
                    }
                    for run_id in &added.runs {
                        request.run(base, &batch_runs, *run_id);
                    }
                    if is_group {
                        request.group_thread(added.chat, added.message);
                    }
                    batch_messages.insert((added.message, added.chat));
                }
                EventData::ChatCompacted(compacted) => {
                    request
                        .message_cursors
                        .insert((compacted.chat, compacted.up_to_seq));
                    request.compaction(compacted.chat, compacted.thread, compacted.bot);
                }
                EventData::ChatCreated(added) if cascades => {
                    chats.insert(added.chat, (added.owner, added.bot));
                }
                EventData::TaskCreated(created) => {
                    request.message(created.group, created.root_message, &batch_messages);
                    request.task(&batch_tasks, created.task);
                    for need in &created.needs {
                        request.task(&batch_tasks, *need);
                    }
                    batch_tasks.insert(created.task);
                    batch_task_needs.insert(created.task, created.needs);
                }
                EventData::TaskUpdated(updated) => {
                    request.task(&batch_tasks, updated.task);
                    if let Some(needs) = &updated.needs {
                        let mut queue: Vec<Id> = needs.clone();
                        let mut visited: HashSet<Id> = HashSet::new();
                        while let Some(need) = queue.pop() {
                            if !visited.insert(need) {
                                continue;
                            }
                            request.task(&batch_tasks, need);
                            if batch_tasks.contains(&need) {
                                if let Some(children) = batch_task_needs.get(&need) {
                                    queue.extend(children.iter().copied());
                                }
                            } else {
                                request.chase_task_needs_transitive.insert(need);
                            }
                        }
                        batch_task_needs.insert(updated.task, needs.clone());
                    } else if !batch_tasks.contains(&updated.task) {
                        request.chase_task_needs_direct.insert(updated.task);
                    }
                }
                EventData::TaskStateChanged(changed) => {
                    request.task(&batch_tasks, changed.task);
                    if !batch_tasks.contains(&changed.task) {
                        request.chase_task_needs_direct.insert(changed.task);
                    }
                    if changed.state == neha::record::TaskState::Completed {
                        request.chase_task_unlocks.insert(changed.task);
                    }
                }
                EventData::PageCreated(created) => {
                    request.page(created.page, true);
                }
                EventData::PageSaved(saved) => request.page(saved.page, true),
                EventData::PageRenamed(renamed) => request.page(renamed.page, true),
                EventData::PageAccessChanged(changed) => request.page(changed.page, true),
                EventData::PageDeleted(deleted) => request.page(deleted.page, true),
                EventData::PageTransferred(transferred) => request.page(transferred.page, true),
                EventData::PageArchived(archived) => request.page(archived.page, true),
                EventData::PagePublicLinkEnabled(enabled) => request.page(enabled.page, true),
                EventData::PagePublicLinkRevoked(revoked) => request.page(revoked.page, true),
                EventData::RunQueued(queued) => {
                    request.message(queued.chat, queued.message, &batch_messages);
                    request.run(base, &batch_runs, queued.run);
                    if let Some(parent) = queued.subagent_parent {
                        request.run(base, &batch_runs, parent);
                    }
                    batch_runs.insert(
                        queued.run,
                        (queued.chat, queued.message, queued.standing_work),
                    );
                }
                EventData::RunStarted(started) => {
                    request.run(base, &batch_runs, started.run);
                    request.message(started.chat, started.message, &batch_messages);
                    batch_runs
                        .entry(started.run)
                        .or_insert((started.chat, started.message, None));
                }
                EventData::RunContext(data) => request.run(base, &batch_runs, data.run),
                EventData::RunAccess(data) => request.run(base, &batch_runs, data.run),
                EventData::RunFinished(finished) => {
                    request.run(base, &batch_runs, finished.run);
                    if let Some(work) = base
                        .runs
                        .get(&finished.run)
                        .and_then(|run| run.standing_work)
                        .or_else(|| batch_runs.get(&finished.run).and_then(|(_, _, work)| *work))
                    {
                        request.standing_firing_run(work, finished.run);
                    } else if !base.runs.contains_key(&finished.run)
                        && !batch_runs.contains_key(&finished.run)
                    {
                        request.chase_run_standing.insert(finished.run);
                    }
                }
                EventData::RunStep(data) => request.run(base, &batch_runs, data.run),
                EventData::ActionStarted(data) => request.run(base, &batch_runs, data.run),
                EventData::ActionFinished(data) => request.run(base, &batch_runs, data.run),
                EventData::RunReply(reply) => {
                    request.run(base, &batch_runs, reply.run);
                    if let Some(run) = base.runs.get(&reply.run) {
                        request.message(run.chat, run.message, &batch_messages);
                    } else if let Some((chat, msg, _)) = batch_runs.get(&reply.run) {
                        request.message(*chat, *msg, &batch_messages);
                    } else {
                        request.chase_run_messages.insert(reply.run);
                    }
                    for child in &reply.consumed_deliveries {
                        request.run(base, &batch_runs, *child);
                        if let Some(run) = base.runs.get(child) {
                            request.message(run.chat, run.message, &batch_messages);
                        } else if let Some((chat, msg, _)) = batch_runs.get(child) {
                            request.message(*chat, *msg, &batch_messages);
                        } else {
                            request.chase_run_messages.insert(*child);
                        }
                    }
                }
                EventData::RunSteered(steered) => {
                    request.run(base, &batch_runs, steered.run);
                    if let Some(run) = base.runs.get(&steered.run) {
                        request.message(run.chat, steered.message, &batch_messages);
                    } else if let Some((chat, _, _)) = batch_runs.get(&steered.run) {
                        request.message(*chat, steered.message, &batch_messages);
                    } else {
                        request
                            .chase_steer_messages
                            .insert((steered.run, steered.message));
                    }
                }
                EventData::SubagentAnswered(data) => request.run(base, &batch_runs, data.run),
                EventData::RunWaiting(data) => {
                    request.run(base, &batch_runs, data.run);
                }
                EventData::RunResumed(data) => {
                    request.run(base, &batch_runs, data.run);
                }
                EventData::RunPlanned(data) => request.run(base, &batch_runs, data.run),
                EventData::MemoryAdded(added) => {
                    request.memory(base, &batch_memories, added.memory);
                    for replaced in &added.replaces {
                        request.memory(base, &batch_memories, *replaced);
                    }
                    batch_memories.insert(added.memory);
                }
                EventData::MemoryRemoved(removed) => {
                    request.memory(base, &batch_memories, removed.memory);
                }
                EventData::MemoryAnswered(data) => request.run(base, &batch_runs, data.run),
                EventData::ApprovalRequested(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.approval(base, &batch_approvals, data.approval);
                    batch_approvals.insert(data.approval);
                }
                EventData::ApprovalDecided(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.approval(base, &batch_approvals, data.approval);
                }
                EventData::ApprovalExpired(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.approval(base, &batch_approvals, data.approval);
                    request.task_by_active_run(base, &batch_runs, &batch_groups, data.run);
                }
                EventData::QuestionRequested(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.question(base, &batch_questions, data.question);
                    request.message(data.chat, data.message, &batch_messages);
                    batch_questions.insert(data.question, data.chat);
                }
                EventData::QuestionDecided(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.question(base, &batch_questions, data.question);
                    if let Some(message) = data.message {
                        if let Some(chat) = base
                            .questions
                            .get(&data.question)
                            .map(|question| question.chat)
                            .or_else(|| batch_questions.get(&data.question).copied())
                            .or_else(|| base.runs.get(&data.run).map(|run| run.chat))
                            .or_else(|| batch_runs.get(&data.run).map(|(chat, _, _)| *chat))
                        {
                            request.message(chat, message, &batch_messages);
                        } else {
                            request.chase_steer_messages.insert((data.run, message));
                        }
                    }
                }
                EventData::QuestionExpired(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.question(base, &batch_questions, data.question);
                    request.task_by_active_run(base, &batch_runs, &batch_groups, data.run);
                }
                EventData::VaultRequested(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.vault_request(base, &batch_vault_requests, data.request);
                    batch_vault_requests.insert(data.request, data.run);
                    batch_vault_request_calls.insert((data.run, data.step, data.call));
                }
                EventData::VaultSaved(data) => {
                    if let Some(req) = data.request {
                        request.vault_request(base, &batch_vault_requests, req);
                        if let Some(run) = batch_vault_requests.get(&req).copied() {
                            request.run(base, &batch_runs, run);
                        }
                    }
                }
                EventData::VaultAnswered(data) => {
                    request.run(base, &batch_runs, data.run);
                    if !batch_vault_request_calls.contains(&(
                        data.run,
                        data.step,
                        data.call.clone(),
                    )) {
                        request
                            .sql_vault_requests_by_call
                            .insert((data.run, data.step, data.call));
                    }
                }
                EventData::VaultDeclined(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.vault_request(base, &batch_vault_requests, data.request);
                }
                EventData::VaultRequestGranted(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.vault_request(base, &batch_vault_requests, data.request);
                }
                EventData::CredentialExpired(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.vault_request(base, &batch_vault_requests, data.request);
                    request.task_by_active_run(base, &batch_runs, &batch_groups, data.run);
                }
                EventData::StandingWorkFired(fired) => {
                    request.standing_firing_occurrence(fired.work, fired.scheduled_at);
                    match fired.outcome {
                        StandingOutcome::Started { run, .. } | StandingOutcome::Checked { run } => {
                            request.run(base, &batch_runs, run);
                        }
                        StandingOutcome::Skipped { .. } => {}
                    }
                }
                EventData::BotCreated(created) => {
                    let folder = created
                        .workspace_dir
                        .as_deref()
                        .map_or_else(|| created.bot.to_string(), str::to_owned)
                        .to_lowercase();
                    request
                        .bot_workspace_dir_reservations
                        .insert((created.computer, folder.clone()));
                    batch_bot_folders.insert(created.bot, folder);
                }
                EventData::BotMoved(moved) => {
                    // The reducer preserves the reservation on the Computer the
                    // Bot leaves, so the batch reads that pair. A Bot created
                    // earlier in this batch carries its folder in memory.
                    if let Some(folder) = batch_bot_folders.get(&moved.bot).cloned().or_else(|| {
                        base.bots
                            .get(&moved.bot)
                            .map(|bot| bot.effective_workspace_dir().to_lowercase())
                    }) {
                        request
                            .bot_workspace_dir_reservations
                            .insert((moved.from, folder));
                    }
                }
                EventData::BoardDeleted(deleted) => {
                    file_scopes.insert(deleted.board);
                }
                EventData::UserRemoved(removed) => {
                    let chats = take_chats(&mut chats, |(owner, _)| *owner == removed.user);
                    file_scopes.extend(chats.iter().copied());
                    request.run_scopes.push(RunScope::Chats(chats));
                    request.page_owner_scopes.insert(removed.user);
                }
                EventData::BotDeleted(deleted) => {
                    let chats = take_chats(&mut chats, |(_, bot)| *bot == deleted.bot);
                    file_scopes.extend(chats.iter().copied());
                    request.run_scopes.push(RunScope::Bot {
                        bot: deleted.bot,
                        chats,
                    });
                    request.sql_pages_by_bot.insert(deleted.bot);
                }
                _ => {}
            }
        }
        request.file_scopes = file_scopes;
        request
    }

    fn file(&mut self, chat: Id, file: Id) {
        self.file_ids.insert(file);
        self.read_set.insert_file(file, chat);
    }

    fn message(&mut self, chat: Id, message: Id, batch_messages: &HashSet<(Id, Id)>) {
        self.read_set.insert_message(message, chat);
        if !batch_messages.contains(&(message, chat)) {
            self.sql_messages.insert((message, chat));
        }
    }

    fn page(&mut self, page: Id, fetch_sql: bool) {
        self.read_set.insert_page(page);
        // Every loaded Page carries its derived ACL.
        self.read_set.insert_page_acl(page);
        if fetch_sql {
            self.sql_pages.insert(page);
        }
    }

    fn run(&mut self, base: &State, batch_runs: &HashMap<Id, (Id, Id, Option<Id>)>, run: Id) {
        // Hot residents need no SQL row, but a cascade earlier in this batch
        // can remove one; the cold fallback then reads this key, so keep it
        // in the read set without paying for a SQL read.
        self.read_set.insert_terminal_run(run);
        if !base.runs.contains_key(&run) && !batch_runs.contains_key(&run) {
            self.sql_runs.insert(run);
        }
    }

    fn question(&mut self, base: &State, batch_questions: &HashMap<Id, Id>, question: Id) {
        // A hot Question evicted or removed earlier in this batch falls back
        // to the cold snapshot; keep the point read available without loading
        // a resident Question from SQL.
        self.read_set.insert_question(question);
        if !base.questions.contains_key(&question) && !batch_questions.contains_key(&question) {
            self.sql_questions.insert(question);
        }
    }

    fn standing_firing_occurrence(&mut self, work: Id, scheduled_at: Timestamp) {
        self.read_set.insert_standing_firings(work);
        self.sql_standing_firing_occurrences
            .insert((work, scheduled_at));
    }

    fn standing_firing_run(&mut self, work: Id, run: Id) {
        self.read_set.insert_standing_firings(work);
        self.sql_standing_firing_runs.insert((work, run));
    }

    fn compaction(&mut self, chat: Id, thread: Option<Id>, bot: Id) {
        self.read_set.insert_compaction(chat, thread, bot);
        self.sql_compactions.insert((chat, thread, bot));
    }

    fn group_thread(&mut self, group: Id, thread: Id) {
        self.read_set.insert_group_thread(group, thread);
        self.sql_group_threads.insert((group, thread));
    }

    fn task(&mut self, batch_tasks: &HashSet<Id>, task: Id) {
        self.read_set.insert_task(task);
        if !batch_tasks.contains(&task) {
            self.sql_tasks.insert(task);
        }
    }

    /// Requests the Task bound to `run`, for the N-1 expiry replay
    /// compatibility rule.
    ///
    /// A Run known to belong to a non-threaded Chat outside the batch's new
    /// Groups cannot own a Board Task, so it skips the SQL read.
    fn task_by_active_run(
        &mut self,
        base: &State,
        batch_runs: &HashMap<Id, (Id, Id, Option<Id>)>,
        batch_groups: &HashSet<Id>,
        run: Id,
    ) {
        let known_chat = base
            .runs
            .get(&run)
            .map(|view| view.chat)
            .or_else(|| batch_runs.get(&run).map(|(chat, _, _)| *chat));
        if let Some(chat) = known_chat
            && !base.is_threaded_container(chat)
            && !batch_groups.contains(&chat)
        {
            return;
        }
        self.sql_tasks_by_active_run.insert(run);
    }

    fn approval(&mut self, _base: &State, batch_approvals: &HashSet<Id>, approval: Id) {
        self.read_set.insert_approval(approval);
        if !batch_approvals.contains(&approval) {
            self.sql_approvals.insert(approval);
        }
    }

    fn memory(&mut self, _base: &State, batch_memories: &HashSet<Id>, memory: Id) {
        self.read_set.insert_memory(memory);
        if !batch_memories.contains(&memory) {
            self.sql_memories.insert(memory);
        }
    }

    fn vault_request(
        &mut self,
        _base: &State,
        batch_vault_requests: &HashMap<Id, Id>,
        request: Id,
    ) {
        self.read_set.insert_vault_request(request);
        if !batch_vault_requests.contains_key(&request) {
            self.sql_vault_requests.insert(request);
        }
    }
}

/// Removes and returns the sorted Chats one cascade event deletes.
fn take_chats(
    chats: &mut BTreeMap<Id, (Id, Id)>,
    mut matches: impl FnMut(&(Id, Id)) -> bool,
) -> Vec<Id> {
    let taken = chats
        .iter()
        .filter_map(|(chat, view)| matches(view).then_some(*chat))
        .collect::<Vec<_>>();
    for chat in &taken {
        chats.remove(chat);
    }
    taken
}

/// The exact point reads one cold read fetches, in deterministic bind order.
pub fn requested_pairs(request: &ColdReadRequest) -> Vec<(Id, Id)> {
    let mut pairs = request.read_set.files().collect::<Vec<_>>();
    pairs.sort_unstable();
    pairs
}

/// One projection snapshot's cold historical rows and the cursor they describe.
#[derive(Clone, Debug, PartialEq)]
pub struct ColdReadBatch {
    /// The projection cursor the rows were read at.
    pub watermark: Seq,
    /// Whether the reader observed a different cursor than the request named.
    pub stale: bool,
    /// The projected cold collections loaded for this batch.
    pub cold: ColdSnapshot,
    /// The historical point reads the rows make available.
    pub read_set: ReadSet,
}

impl ColdReadBatch {
    /// Builds a zero-SQL batch with the batch's read set at one watermark.
    pub fn new(watermark: Seq, read_set: ReadSet) -> Self {
        Self {
            watermark,
            stale: false,
            cold: ColdSnapshot::new(watermark),
            read_set,
        }
    }

    /// Builds a zero-SQL batch for a request that needs no projection reads.
    pub fn empty_for_request(watermark: Seq, request: ColdReadRequest) -> Self {
        let mut cold = ColdSnapshot::new(watermark);
        cold.messages = MessageLog::from_cold_read(
            std::iter::empty::<MessageView>(),
            request.message_cursors.iter().copied(),
        );
        cold.files = FileLog::from_cold_read(
            std::iter::empty::<FileView>(),
            std::iter::empty::<(Id, Seq)>(),
        );
        for scope in request.run_scopes {
            if matches!(scope, RunScope::Bot { .. }) {
                cold.active_run_ids.entry(scope.clone()).or_default();
            }
            cold.run_ids.entry(scope).or_default();
        }
        Self {
            watermark,
            stale: false,
            cold,
            read_set: request.read_set,
        }
    }

    /// Adds the typed Runs one cascade scope removes.
    #[must_use]
    pub fn with_run_ids(
        mut self,
        run_ids: impl IntoIterator<Item = (RunScope, BTreeSet<Id>)>,
    ) -> Self {
        for (scope, ids) in run_ids {
            self.cold.run_ids.entry(scope).or_default().extend(ids);
        }
        self
    }

    /// Adds the still-active Runs of each cascade scope.
    #[must_use]
    pub fn with_active_run_ids(
        mut self,
        active_run_ids: impl IntoIterator<Item = (RunScope, BTreeSet<Id>)>,
    ) -> Self {
        for (scope, ids) in active_run_ids {
            self.cold
                .active_run_ids
                .entry(scope)
                .or_default()
                .extend(ids);
        }
        self
    }

    /// Attaches the projected cold snapshot.
    #[must_use]
    pub fn with_cold(mut self, mut cold: ColdSnapshot) -> Self {
        for file in cold.files.iter_loaded() {
            self.read_set.insert_file(file.id, file.chat);
        }
        for (scope, ids) in self.cold.run_ids {
            cold.run_ids.entry(scope).or_default().extend(ids);
        }
        for (scope, ids) in self.cold.active_run_ids {
            cold.active_run_ids.entry(scope).or_default().extend(ids);
        }
        if cold.terminal_runs.is_empty() {
            cold.terminal_runs = self.cold.terminal_runs;
        }
        if cold.questions.is_empty() {
            cold.questions = self.cold.questions;
        }
        self.cold = cold;
        self
    }

    /// Assembles a batch from one projection snapshot's row set.
    pub fn from_projection(watermark: Seq, request: ColdReadRequest) -> Self {
        Self::new(watermark, request.read_set)
    }

    /// The empty batch reported when the projection is not at the request's
    /// expected sequence. `CommitPlan` rejects it before reducing anything.
    pub fn stale(watermark: Seq, read_set: ReadSet) -> Self {
        Self {
            stale: true,
            ..Self::new(watermark, read_set)
        }
    }
}

/// Validates the marker pair a cold read took from one projection snapshot.
///
/// The manifest must certify the File-scope table, otherwise the rows cannot be
/// distinguished from a projection written before that table existed.
pub fn projection_snapshot(
    cursor: Option<&str>,
    manifest: Option<&str>,
) -> Result<Seq, ColdReadError> {
    if !manifest_version_compatible(manifest) {
        return Err(ColdReadError::Untrusted);
    }
    let cursor = cursor.ok_or(ColdReadError::MissingCursor)?;
    cursor
        .parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| {
            ColdReadError::Store(StoreError::Corrupt(
                "the projection cursor is not a cursor".to_owned(),
            ))
        })
}

#[cfg(test)]
mod tests {
    use neha::record::{Author, EventKind};
    use neha::time::Timestamp;
    use serde_json::json;

    use super::*;
    use crate::projection::HOT_STATE_MANIFEST_VERSION;
    use crate::state::{ChatStatus, ChatView, FileLog};

    fn seq(value: i64) -> Seq {
        Seq::from_i64(value).unwrap()
    }

    fn chat_view(owner: Id, bot: Id) -> ChatView {
        ChatView {
            id: Id::new(),
            owner,
            bot,
            status: ChatStatus::Idle,
            active_run: None,
            plan: None,
            waiting: None,
            background: None,
            last_message_preview: None,
        }
    }

    fn draft(kind: EventKind, data: serde_json::Value) -> EventDraft {
        EventDraft::new(kind, Author::User(Id::new()), data)
    }

    fn file_added(file: Id, chat: Id) -> EventDraft {
        draft(
            EventKind::FileAdded,
            json!({
                "file": file,
                "chat": chat,
                "name": "report.csv",
                "media_type": "text/csv",
                "size": 1,
                "sha256": "a".repeat(64),
            }),
        )
    }

    fn file_view(channel: Id, id: Id) -> FileView {
        FileView {
            id,
            chat: channel,
            name: "report.csv".to_owned(),
            media_type: "text/csv".to_owned(),
            size: 1,
            sha256: "a".repeat(64),
            author: Author::User(Id::new()),
            acting: None,
            at: Timestamp::UNIX_EPOCH,
            seq: seq(1),
        }
    }

    fn cold_read_request(
        expected: i64,
        ids: impl IntoIterator<Item = Id>,
        scopes: impl IntoIterator<Item = Id>,
        pairs: &[(Id, Id)],
    ) -> ColdReadRequest {
        let mut read_set = ReadSet::default();
        for (file, chat) in pairs {
            read_set.insert_file(*file, *chat);
        }
        ColdReadRequest {
            expected_seq: seq(expected),
            file_ids: ids.into_iter().collect(),
            file_scopes: scopes.into_iter().collect(),
            read_set,
            run_scopes: Vec::new(),
            ..ColdReadRequest::default()
        }
    }

    #[test]
    fn for_batch_derives_file_ids_scopes_and_point_reads() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let (owned, shared, foreign, pending) = (Id::new(), Id::new(), Id::new(), Id::new());
        let (direct, carried, card, foreign_file) = (Id::new(), Id::new(), Id::new(), Id::new());

        let mut base = State::default();
        base.chats.insert(owned, chat_view(member, bot));
        base.chats.insert(shared, chat_view(owner, bot));
        base.chats.insert(foreign, chat_view(owner, other_bot));

        let drafts = vec![
            file_added(direct, owned),
            draft(
                EventKind::MessageAdded,
                json!({"message": Id::new(), "chat": owned, "text": "hi", "file": carried}),
            ),
            draft(
                EventKind::MessageAdded,
                json!({
                    "message": Id::new(),
                    "chat": shared,
                    "text": "",
                    "card": {"kind": "app", "file": card},
                }),
            ),
            draft(
                EventKind::ChatCreated,
                json!({"chat": pending, "owner": member, "bot": bot}),
            ),
            draft(
                EventKind::UserRemoved,
                json!({"user": member, "owner": owner}),
            ),
            draft(
                EventKind::BotDeleted,
                json!({"bot": bot, "deleted_by": owner, "groups": []}),
            ),
            draft(
                EventKind::FileAdded,
                json!({
                    "file": foreign_file,
                    "chat": foreign,
                    "name": "away.csv",
                    "media_type": "text/csv",
                    "size": 1,
                    "sha256": "a".repeat(64),
                }),
            ),
        ];

        let request = ColdReadRequest::for_batch(&base, seq(9), &drafts);

        assert_eq!(request.expected_seq, seq(9));
        assert_eq!(
            request.file_ids,
            BTreeSet::from([direct, carried, card, foreign_file])
        );
        assert_eq!(
            request.file_scopes,
            BTreeSet::from([owned, shared, pending])
        );
        assert!(request.read_set.allows_file(direct, owned));
        assert!(request.read_set.allows_file(carried, owned));
        assert!(request.read_set.allows_file(card, shared));
        assert!(!request.read_set.allows_file(carried, shared));
    }

    #[test]
    fn deleting_a_board_cold_reads_its_complete_file_scope() {
        let board = Id::new();
        let deletion = draft(
            EventKind::BoardDeleted,
            json!({"board": board, "members": [Id::new()]}),
        );
        let request = ColdReadRequest::for_batch(&State::default(), seq(9), &[deletion]);
        assert_eq!(request.file_scopes, BTreeSet::from([board]));
        assert!(request.run_scopes.is_empty());
    }

    #[test]
    fn for_batch_requests_a_cascade_scope_even_with_a_partial_base() {
        let owner = Id::new();
        let member = Id::new();
        let chat = Id::new();
        let mut base = State::default();
        base.chats.insert(chat, chat_view(member, Id::new()));
        let drafts = [draft(
            EventKind::UserRemoved,
            json!({"user": member, "owner": owner}),
        )];

        let request = ColdReadRequest::for_batch(&base, seq(9), &drafts);

        assert_eq!(request.file_scopes, BTreeSet::from([chat]));
        assert!(request.file_ids.is_empty());
    }

    #[test]
    fn for_batch_reports_an_undecodable_draft_as_no_files() {
        let base = State::default();
        let request =
            ColdReadRequest::for_batch(&base, Seq::ZERO, &[draft(EventKind::FileAdded, json!({}))]);
        assert!(request.file_ids.is_empty());
        assert!(request.file_scopes.is_empty());
        assert!(request.run_scopes.is_empty());
        assert_eq!(request.read_set, ReadSet::default());
    }

    #[test]
    fn for_batch_derives_cascade_run_scopes_in_event_order() {
        let owner = Id::new();
        let member = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        let (bot_chat, member_chat, pending) = (Id::new(), Id::new(), Id::new());
        let mut base = State::default();
        base.chats.insert(bot_chat, chat_view(owner, bot));
        base.chats.insert(member_chat, chat_view(member, other_bot));
        let drafts = vec![
            // A Chat the same batch creates belongs to the member when the
            // removal applies, so it is removed with their earlier Chat.
            draft(
                EventKind::ChatCreated,
                json!({"chat": pending, "owner": member, "bot": bot}),
            ),
            draft(
                EventKind::UserRemoved,
                json!({"user": member, "owner": owner}),
            ),
            draft(
                EventKind::BotDeleted,
                json!({"bot": bot, "deleted_by": owner, "groups": []}),
            ),
        ];

        let request = ColdReadRequest::for_batch(&base, seq(9), &drafts);

        let mut member_chats = vec![member_chat, pending];
        member_chats.sort_unstable();
        assert_eq!(
            request.run_scopes,
            vec![
                RunScope::Chats(member_chats),
                RunScope::Bot {
                    bot,
                    chats: vec![bot_chat],
                },
            ]
        );
        // The File scopes cascade over the same event-time Chats.
        assert_eq!(
            request.file_scopes,
            BTreeSet::from([member_chat, pending, bot_chat])
        );
    }

    #[test]
    fn a_cold_read_batch_keys_run_ids_by_cascade_scope() {
        let (bot, chat_a, chat_b) = (Id::new(), Id::new(), Id::new());
        let (first, second, third) = (Id::new(), Id::new(), Id::new());
        let bot_scope = RunScope::Bot {
            bot,
            chats: vec![chat_a],
        };
        let chat_scope = RunScope::Chats(vec![chat_b]);
        let batch = ColdReadBatch::new(seq(4), ReadSet::default())
            .with_run_ids([
                (bot_scope.clone(), BTreeSet::from([first, second])),
                (chat_scope.clone(), BTreeSet::from([third])),
            ])
            .with_active_run_ids([(bot_scope.clone(), BTreeSet::from([first]))]);

        assert_eq!(
            batch.cold.run_ids.get(&bot_scope),
            Some(&BTreeSet::from([first, second]))
        );
        assert_eq!(
            batch.cold.run_ids.get(&chat_scope),
            Some(&BTreeSet::from([third]))
        );
        assert_eq!(
            batch.cold.active_run_ids.get(&bot_scope),
            Some(&BTreeSet::from([first]))
        );
        assert!(!batch.cold.active_run_ids.contains_key(&chat_scope));
        let stale = ColdReadBatch::stale(seq(6), ReadSet::default());
        assert!(stale.cold.run_ids.is_empty());
        assert!(stale.cold.active_run_ids.is_empty());
    }

    #[test]
    fn a_batch_keys_files_by_conversation_and_deduplicates_rows() {
        let (one, two) = (Id::new(), Id::new());
        let file = Id::new();
        let mut read_set = ReadSet::default();
        read_set.insert_file(file, one);
        read_set.insert_file(file, two);

        let batch = ColdReadBatch::new(seq(4), read_set).with_cold(ColdSnapshot {
            files: FileLog::from_complete([
                file_view(one, file),
                file_view(two, file),
                file_view(one, file),
            ]),
            ..ColdSnapshot::new(seq(4))
        });

        assert_eq!(batch.watermark, seq(4));
        assert_eq!(batch.cold.files.len(), 2);
        assert_eq!(batch.cold.files.get_keyed(&(file, one)).unwrap().chat, one);
        assert_eq!(batch.cold.files.get_keyed(&(file, two)).unwrap().chat, two);
        assert!(batch.read_set.allows_file(file, one));
        assert!(batch.read_set.allows_file(file, two));
    }

    #[test]
    fn a_requested_scope_with_no_files_stays_absent() {
        let (chat, file) = (Id::new(), Id::new());
        let batch =
            ColdReadBatch::from_projection(seq(3), cold_read_request(3, [file], [chat], &[]));
        assert!(batch.cold.files.is_empty());
        assert!(!batch.read_set.allows_file(file, chat));
    }

    #[test]
    fn a_file_known_only_by_id_without_any_row_stays_absent() {
        let file = Id::new();
        let batch = ColdReadBatch::from_projection(seq(3), cold_read_request(3, [file], [], &[]));
        assert!(batch.cold.files.is_empty());
        assert!(!batch.read_set.allows_file(file, Id::new()));
    }

    #[test]
    fn one_file_id_serves_both_conversations_that_hold_it() {
        let (chat_a, chat_b) = (Id::new(), Id::new());
        let file = Id::new();
        let request = cold_read_request(
            3,
            [file],
            [chat_a, chat_b],
            &[(file, chat_a), (file, chat_b)],
        );
        let batch = ColdReadBatch::from_projection(seq(3), request).with_cold(ColdSnapshot {
            files: FileLog::from_complete([file_view(chat_a, file), file_view(chat_b, file)]),
            ..ColdSnapshot::new(seq(3))
        });
        assert_eq!(batch.cold.files.len(), 2);
        assert_eq!(
            batch.cold.files.get_keyed(&(file, chat_a)).unwrap().chat,
            chat_a
        );
        assert_eq!(
            batch.cold.files.get_keyed(&(file, chat_b)).unwrap().chat,
            chat_b
        );
    }

    /// The writer manifest covers `BoardDto.failed`, `BoardDto.deleted_bots`,
    /// standalone Board deletion projection cleanup, Vault secure-form DTO
    /// fields (`ephemeral_only` and `one_time_code`), the discovery description
    /// on a Bot, Board, or Group, a Local Computer's owner-chosen execution
    /// policy, the Space's chosen review Model, the host key fingerprint an
    /// SSH Computer create card pins, a Hosted Computer's screen size, the
    /// configured working folders of a Bot and a Local Computer, a Run's
    /// pinned working directory source, and the external taint level of an
    /// active Run.
    /// Older writers cannot certify them, so their snapshots are untrusted and
    /// rebuild instead of hydrating stale or incompatible rows.
    #[test]
    fn the_writer_manifest_covers_board_dto_and_delete_cleanup() {
        assert_eq!(HOT_STATE_MANIFEST_VERSION, "32");
        for older in [
            "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31",
        ] {
            assert!(
                projection_snapshot(Some("1"), Some(older)).is_err(),
                "an older writer's snapshot is untrusted"
            );
        }
    }

    #[test]
    fn projection_snapshot_requires_the_manifest_and_cursor() {
        assert_eq!(
            projection_snapshot(Some("3"), Some(HOT_STATE_MANIFEST_VERSION)).unwrap(),
            seq(3)
        );
        assert_eq!(projection_snapshot(Some("3"), Some("33")).unwrap(), seq(3));
        assert!(matches!(
            projection_snapshot(Some("3"), Some("2")).unwrap_err(),
            ColdReadError::Untrusted
        ));
        assert!(matches!(
            projection_snapshot(Some("3"), None).unwrap_err(),
            ColdReadError::Untrusted
        ));
        assert!(matches!(
            projection_snapshot(None, Some(HOT_STATE_MANIFEST_VERSION)).unwrap_err(),
            ColdReadError::MissingCursor
        ));
    }

    #[test]
    fn vault_answered_still_cold_reads_by_call_when_another_request_for_same_run_is_in_batch() {
        let state = State::default();
        let (run, chat, bot, owner, req2) = (Id::new(), Id::new(), Id::new(), Id::new(), Id::new());
        let drafts = vec![
            EventDraft::new(
                EventKind::VaultRequested,
                Author::Bot(bot),
                json!({
                    "request": req2,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 1,
                    "call": "c2",
                    "kind": "secret",
                    "name": "k2",
                    "label": "K2",
                    "purpose": "second parallel call",
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::VaultAnswered,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "step": 1,
                    "call": "c1",
                    "answer": "ok",
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::VaultAnswered,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "step": 1,
                    "call": "c2",
                    "answer": "ok",
                }),
            )
            .acting(owner),
        ];
        let request = ColdReadRequest::for_batch(&state, seq(10), &drafts);
        assert!(
            request
                .sql_vault_requests_by_call
                .contains(&(run, 1, "c1".to_owned())),
            "VaultAnswered for earlier-batch call c1 must still cold-read from SQL even when sibling c2 was requested in this batch"
        );
        assert!(
            !request
                .sql_vault_requests_by_call
                .contains(&(run, 1, "c2".to_owned())),
            "VaultAnswered for in-batch call c2 needs no SQL cold read"
        );
    }

    #[test]
    fn bot_deletion_cold_reads_its_pages_and_user_removal_its_owned_pages() {
        let state = State::default();
        let bot = Id::new();
        let user = Id::new();
        let page = Id::new();
        let chat = Id::new();
        let owner = Id::new();
        let drafts = vec![
            draft(
                EventKind::BotDeleted,
                json!({"bot": bot, "deleted_by": owner, "groups": []}),
            ),
            draft(
                EventKind::UserRemoved,
                json!({"user": user, "owner": owner}),
            ),
            EventDraft::new(
                EventKind::PageCreated,
                Author::Bot(bot),
                json!({
                    "page": page,
                    "owner": user,
                    "bot": bot,
                    "source_chat": chat,
                    "title": "Report",
                }),
            ),
        ];
        let request = ColdReadRequest::for_batch(&state, seq(10), &drafts);
        assert!(request.sql_pages_by_bot.contains(&bot));
        assert!(request.page_owner_scopes.contains(&user));
        assert!(request.sql_pages.contains(&page));
        assert!(request.read_set.contains::<crate::state::Pages>(&page));
        assert!(request.needs_cold_read());
    }

    #[test]
    fn task_events_chase_their_needs_and_unlock_dependents_from_sql() {
        let state = State::default();
        let group = Id::new();
        let root = Id::new();
        let owner = Id::new();
        let bot = Id::new();
        let created = Id::new();
        let need_a = Id::new();
        let need_b = Id::new();
        let updated = Id::new();
        let completed = Id::new();
        let task = |id: Id, needs: Vec<Id>, state: &str| {
            json!({
                "task": id,
                "group": group,
                "root_message": root,
                "owner": owner,
                "state": state,
                "tags": [],
                "needs": needs,
            })
        };
        let drafts = vec![
            draft(EventKind::TaskCreated, task(created, Vec::new(), "ready")),
            draft(
                EventKind::TaskUpdated,
                json!({"task": created, "needs": [need_a, need_b]}),
            ),
            draft(
                EventKind::TaskUpdated,
                json!({"task": updated, "tags": ["ops"]}),
            ),
            draft(
                EventKind::TaskStateChanged,
                json!({
                    "task": completed,
                    "state": "completed",
                    "run": null,
                    "bot": null,
                    "by": owner,
                }),
            ),
        ];
        let request = ColdReadRequest::for_batch(&state, seq(10), &drafts);
        for id in [created, need_a, need_b, updated, completed] {
            assert!(
                request.sql_tasks.contains(&id),
                "the SQL Task cold read names {id}"
            );
        }
        assert!(request.chase_task_needs_transitive.contains(&need_a));
        assert!(request.chase_task_needs_transitive.contains(&need_b));
        assert!(request.chase_task_needs_direct.contains(&updated));
        assert!(request.chase_task_needs_direct.contains(&completed));
        assert!(request.chase_task_unlocks.contains(&completed));
        assert!(!request.chase_task_needs_direct.contains(&created));
        // Batch-created tasks are known without another lookup.
        assert!(!request.sql_tasks.contains(&Id::new()));
        let _ = (group, root, owner, bot);
    }

    #[test]
    fn only_expiry_events_chase_their_active_run_task() {
        let run = Id::new();
        for (kind, data) in [
            (
                EventKind::ApprovalExpired,
                json!({"approval": Id::new(), "run": run}),
            ),
            (
                EventKind::QuestionExpired,
                json!({"question": Id::new(), "run": run}),
            ),
            (
                EventKind::CredentialExpired,
                json!({"request": Id::new(), "run": run}),
            ),
        ] {
            let request =
                ColdReadRequest::for_batch(&State::default(), seq(1), &[draft(kind, data)]);
            assert_eq!(
                request.sql_tasks_by_active_run,
                BTreeSet::from([run]),
                "{kind:?} must load the Task bound to its Run"
            );
            assert!(request.needs_cold_read());
        }

        // Approval/Question/Vault requests and decisions no longer chase the
        // bound Task from SQL; only the N-1 expiry replay rule does.
        for (kind, data) in [
            (
                EventKind::ApprovalRequested,
                json!({
                    "approval": Id::new(),
                    "run": run,
                    "bot": Id::new(),
                    "computer": Id::new(),
                    "chat": Id::new(),
                    "acting": Id::new(),
                    "action": Id::new(),
                    "index": 0,
                    "step": 1,
                    "call": "call-1",
                    "tool": "shell",
                    "arguments": {"command": "true"},
                    "summary": "shell: true",
                    "reason": "rule",
                    "cautions": [],
                }),
            ),
            (
                EventKind::ApprovalDecided,
                json!({
                    "approval": Id::new(),
                    "run": run,
                    "allow": true,
                    "lasting": false,
                    "user": Id::new(),
                }),
            ),
            (
                EventKind::RunWaiting,
                json!({"run": run, "reason": "control"}),
            ),
        ] {
            let request =
                ColdReadRequest::for_batch(&State::default(), seq(1), &[draft(kind, data)]);
            assert!(
                request.sql_tasks_by_active_run.is_empty(),
                "{kind:?} must not load a Task by active Run"
            );
        }
    }

    #[test]
    fn a_stale_snapshot_is_marked_and_carries_no_rows() {
        let batch = ColdReadBatch::stale(seq(6), ReadSet::default());
        assert!(batch.stale);
        assert_eq!(batch.watermark, seq(6));
        assert!(batch.cold.files.is_empty());
    }
}
