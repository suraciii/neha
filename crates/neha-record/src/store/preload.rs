//! The historical state a commit batch reads before reducing its events.
//!
//! The live State still carries every File today. A Space that unloads that
//! history instead reads the Files one batch's reducer will point-read from the
//! projection, before the append transaction opens. The preload records the
//! projection snapshot's cursor and manifest, so [`crate::commit::CommitPlan`]
//! can refuse a snapshot that is not the plan's expected sequence.
//!
//! A File is keyed by `(id, chat)`: one ID may exist in two Conversations, so a
//! point read names both. `proj_file_scopes` stores exactly that key, which
//! means a requested Conversation's row proves that attachment and a missing
//! row is the File being absent from that Conversation, not an unprovable one.
//! A whole Conversation's File scope is complete when the reader fetched it in
//! one snapshot, so a Conversation cascade either removes every File or fails
//! as a whole before it changes anything.
//!
//! A cascade that deletes a Bot or removes a User also deletes Runs. The
//! reducer may not scan the resident Run history for them once that history is
//! unloaded, so the preload names the Runs each cascade scope removes: the
//! projection is asked with the same predicate the projection and entity
//! writers apply (#657), and the reducer deletes those typed ids instead of
//! retaining the Run map.
//!
//! Only File history and the cascaded Run ids are preloaded at this stage. A
//! batch that point-reads another historical collection needs that collection's
//! own preload entries.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use neha::id::Id;
use neha::record::{
    EventData, EventDraft, EventKind, PAGE_CARD_KIND, PageAccess, PageCardReference, RunOrigin,
    StandingOutcome,
};
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::projection::{RunScope, manifest_version_compatible};
use crate::state::{
    CompactionView, FileView, HistoryCollection, MessageView, PageRecord, QuestionView, ReadSet,
    RunView, StandingWorkFireView, State, StateAccess, ThreadView,
};

use super::StoreError;

/// The largest ID or scope set one preload statement binds.
///
/// SQLite caps a statement at 999 variables; PostgreSQL has a larger but still
/// finite cap. Chunking at the same size keeps both backends on the same rows.
pub const PRELOAD_CHUNK: usize = 500;

/// The largest exact `(chat, file)` pair set one point-read statement binds.
///
/// A pair costs two binds; staying under 800 variables keeps SQLite's 999
/// variable cap while PostgreSQL accepts the same statements.
pub const PRELOAD_PAIR_CHUNK: usize = 400;

/// Why a projection snapshot could not serve a preload.
#[derive(Debug, thiserror::Error)]
pub enum PreloadError {
    /// The projection could not be read.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// This reader has no projection rows to serve a preload.
    #[error("this record reader does not support preloads")]
    Unsupported,
    /// The projection marker does not certify the File-scope table.
    ///
    /// A version 2 manifest was written before `proj_file_scopes` existed, so
    /// its rows cannot be trusted for a preload. The Space must rebuild.
    #[error("the projection manifest does not certify File scopes; restart to rebuild projections")]
    Untrusted,
    /// The projection cursor is not recorded, so no snapshot can be validated.
    #[error("the projection cursor is not recorded")]
    MissingCursor,
}

/// The historical entities, cascade scopes, and watermark one commit batch
/// needs from one projection snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreloadRequest {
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
    /// The private Chats whose Messages a cascade removes in SQL without
    /// loading their rows into RAM.
    pub message_scopes: BTreeSet<Id>,
    /// Specific `(chat, up_to_seq)` cursors checked by `ChatCompacted`.
    pub message_cursors: BTreeSet<(Id, Seq)>,
    /// `(message, chat)` point reads to fetch from SQL.
    pub sql_messages: BTreeSet<(Id, Id)>,
    /// Page IDs to fetch from `proj_pages` + `proj_page_versions`.
    pub sql_pages: BTreeSet<Id>,
    /// Run IDs not present in Hot `base.runs` to fetch from `proj_runs`.
    pub sql_runs: BTreeSet<Id>,
    /// Question IDs not present in Hot `base.questions` to fetch from `proj_questions`.
    pub sql_questions: BTreeSet<Id>,
    /// Standing Work IDs whose firing history to fetch from `proj_standing_firings`.
    pub sql_standing_firings: BTreeSet<Id>,
    /// Compaction keys `(chat, thread, bot)` to fetch from `proj_compactions`.
    pub sql_compactions: BTreeSet<(Id, Option<Id>, Id)>,
    /// Group Thread keys `(group, thread)` to fetch from `proj_threads`.
    pub sql_group_threads: BTreeSet<(Id, Id)>,
    /// Run IDs (not in Hot `base.runs`) whose anchor `run.message` (and Group
    /// Thread, if any) must be chased inside the same repeatable-read snapshot.
    pub chase_run_messages: BTreeSet<Id>,
    /// Run IDs (not in Hot `base.runs`) whose `standing_work_id` firing history
    /// must be chased on `RunFinished`.
    pub chase_run_standing: BTreeSet<Id>,
    /// `(run, message)` pairs for `RunSteered` whose Run was not in Hot `base.runs`.
    pub chase_steer_messages: BTreeSet<(Id, Id)>,
    /// `(group, message)` pairs for `MessageAdded` in a Group whose parent or
    /// source Message's `thread_id` must be chased into `proj_threads`.
    pub chase_group_thread_messages: BTreeSet<(Id, Id)>,
    /// `(standing_work, scheduled_at)` pairs whose evicted quiet check Runs
    /// must be checked so Watcher escalations transfer their quota slot.
    pub standing_quiet_checks: BTreeSet<(Id, Timestamp)>,
    /// The historical point reads the batch's reducer may make.
    pub read_set: ReadSet,
    /// The Run-deletion scopes the batch's cascades remove.
    ///
    /// One batch may carry several cascades (two deleted Bots, or a User
    /// removal beside a Bot deletion), so the scopes stay separate: the
    /// reducer deletes the Runs of its own event and never another event's.
    pub run_scopes: Vec<RunScope>,
}

impl Default for PreloadRequest {
    fn default() -> Self {
        Self {
            expected_seq: Seq::ZERO,
            file_ids: BTreeSet::new(),
            file_scopes: BTreeSet::new(),
            message_scopes: BTreeSet::new(),
            message_cursors: BTreeSet::new(),
            sql_messages: BTreeSet::new(),
            sql_pages: BTreeSet::new(),
            sql_runs: BTreeSet::new(),
            sql_questions: BTreeSet::new(),
            sql_standing_firings: BTreeSet::new(),
            sql_compactions: BTreeSet::new(),
            sql_group_threads: BTreeSet::new(),
            chase_run_messages: BTreeSet::new(),
            chase_run_standing: BTreeSet::new(),
            chase_steer_messages: BTreeSet::new(),
            chase_group_thread_messages: BTreeSet::new(),
            standing_quiet_checks: BTreeSet::new(),
            read_set: ReadSet::default(),
            run_scopes: Vec::new(),
        }
    }
}

impl PreloadRequest {
    /// Returns whether this batch needs any SQL projection read before commit.
    ///
    /// Commits that only touch Hot control/active-run state (for example
    /// `ActionStarted`, `ActionFinished`, `RunStep`, or `BotUpdated`) skip the
    /// SQL round-trip completely and construct an empty batch at `expected_seq`.
    pub fn needs_projection_read(&self) -> bool {
        !self.file_ids.is_empty()
            || !self.file_scopes.is_empty()
            || !self.message_cursors.is_empty()
            || !self.sql_messages.is_empty()
            || !self.sql_pages.is_empty()
            || !self.sql_runs.is_empty()
            || !self.sql_questions.is_empty()
            || !self.sql_standing_firings.is_empty()
            || !self.sql_compactions.is_empty()
            || !self.sql_group_threads.is_empty()
            || !self.chase_run_messages.is_empty()
            || !self.chase_run_standing.is_empty()
            || !self.chase_steer_messages.is_empty()
            || !self.chase_group_thread_messages.is_empty()
            || !self.standing_quiet_checks.is_empty()
            || !self.run_scopes.is_empty()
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
        let mut any_decoded = false;

        for draft in drafts {
            let Ok(data) = draft.kind.decode(&draft.data) else {
                continue;
            };
            any_decoded = true;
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
                    if let Some(file) = added.file {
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
                }
                EventData::PageCreated(created) => {
                    let exists = base.page_acls.contains_key(&created.page);
                    request.page(created.page, exists);
                }
                EventData::PageSaved(saved) => request.page(saved.page, true),
                EventData::PageRenamed(renamed) => request.page(renamed.page, true),
                EventData::PageAccessChanged(changed) => request.page(changed.page, true),
                EventData::PageDeleted(deleted) => request.page(deleted.page, true),
                EventData::PageTransferred(transferred) => request.page(transferred.page, true),
                EventData::PageArchived(archived) => request.page(archived.page, true),
                EventData::RunQueued(queued) => {
                    request.message(queued.chat, queued.message, &batch_messages);
                    request.run(base, &batch_runs, queued.run);
                    if let Some(parent) = queued.subagent_parent {
                        request.run(base, &batch_runs, parent);
                    }
                    if queued.origin == RunOrigin::StandingWork
                        && !queued.quiet
                        && let (Some(work), Some(scheduled_at)) =
                            (queued.standing_work, queued.standing_scheduled_at)
                        && !base.runs.values().any(|run| {
                            run.quiet
                                && run.standing_work == Some(work)
                                && run.standing_scheduled_at == Some(scheduled_at)
                        })
                    {
                        request.standing_quiet_checks.insert((work, scheduled_at));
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
                        request.standing_firings(work);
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
                EventData::RunWaiting(data) => request.run(base, &batch_runs, data.run),
                EventData::RunResumed(data) => request.run(base, &batch_runs, data.run),
                EventData::RunPlanned(data) => request.run(base, &batch_runs, data.run),
                EventData::MemoryAnswered(data) => request.run(base, &batch_runs, data.run),
                EventData::ApprovalRequested(data) => request.run(base, &batch_runs, data.run),
                EventData::ApprovalDecided(data) => request.run(base, &batch_runs, data.run),
                EventData::ApprovalExpired(data) => request.run(base, &batch_runs, data.run),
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
                }
                EventData::VaultRequested(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.read_set.insert_vault_request(data.request);
                    batch_vault_requests.insert(data.request, data.run);
                }
                EventData::VaultSaved(data) => {
                    if let Some(req) = data.request {
                        request.read_set.insert_vault_request(req);
                        if let Some(run) = base
                            .vault_requests
                            .get(&req)
                            .map(|view| view.run)
                            .or_else(|| batch_vault_requests.get(&req).copied())
                        {
                            request.run(base, &batch_runs, run);
                        }
                    }
                }
                EventData::VaultAnswered(data) => {
                    request.run(base, &batch_runs, data.run);
                }
                EventData::VaultDeclined(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.read_set.insert_vault_request(data.request);
                }
                EventData::VaultRequestGranted(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.read_set.insert_vault_request(data.request);
                }
                EventData::CredentialExpired(data) => {
                    request.run(base, &batch_runs, data.run);
                    request.read_set.insert_vault_request(data.request);
                }
                EventData::StandingWorkFired(fired) => {
                    request.standing_firings(fired.work);
                    match fired.outcome {
                        StandingOutcome::Started { run, .. } | StandingOutcome::Checked { run } => {
                            request.run(base, &batch_runs, run);
                        }
                        StandingOutcome::Skipped { .. } => {}
                    }
                }
                EventData::BoardDeleted(deleted) => {
                    request.message_scopes.insert(deleted.board);
                    file_scopes.insert(deleted.board);
                }
                EventData::UserRemoved(removed) => {
                    let chats = take_chats(&mut chats, |(owner, _)| *owner == removed.user);
                    file_scopes.extend(chats.iter().copied());
                    request.message_scopes.extend(chats.iter().copied());
                    request.run_scopes.push(RunScope::Chats(chats));
                    for (page, acl) in &base.page_acls {
                        if acl.owner == removed.user && acl.access != PageAccess::OwnerOnly {
                            request.page(*page, true);
                        }
                    }
                }
                EventData::BotDeleted(deleted) => {
                    let chats = take_chats(&mut chats, |(_, bot)| *bot == deleted.bot);
                    file_scopes.extend(chats.iter().copied());
                    request.message_scopes.extend(chats.iter().copied());
                    request.run_scopes.push(RunScope::Bot {
                        bot: deleted.bot,
                        chats,
                    });
                }
                _ => {}
            }
        }
        if any_decoded {
            // Active Runs, retained Questions, and resident Vault requests are
            // already Hot in `base`; exposing their keys in `read_set` costs no
            // SQL while letting Conversation status projections read siblings.
            for run in base.runs.keys() {
                request.read_set.insert_run(*run);
            }
            for question in base.questions.keys() {
                request.read_set.insert_question(*question);
            }
            for vault_request in base.vault_requests.keys() {
                request.read_set.insert_vault_request(*vault_request);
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
        if fetch_sql {
            self.sql_pages.insert(page);
        }
    }

    fn run(&mut self, base: &State, batch_runs: &HashMap<Id, (Id, Id, Option<Id>)>, run: Id) {
        self.read_set.insert_run(run);
        if !base.runs.contains_key(&run) && !batch_runs.contains_key(&run) {
            self.sql_runs.insert(run);
        }
    }

    fn question(&mut self, base: &State, batch_questions: &HashMap<Id, Id>, question: Id) {
        self.read_set.insert_question(question);
        if !base.questions.contains_key(&question) && !batch_questions.contains_key(&question) {
            self.sql_questions.insert(question);
        }
    }

    fn standing_firings(&mut self, work: Id) {
        self.read_set.insert_standing_firings(work);
        self.sql_standing_firings.insert(work);
    }

    fn compaction(&mut self, chat: Id, thread: Option<Id>, bot: Id) {
        self.read_set.insert_compaction(chat, thread, bot);
        self.sql_compactions.insert((chat, thread, bot));
    }

    fn group_thread(&mut self, group: Id, thread: Id) {
        self.read_set.insert_group_thread(group, thread);
        self.sql_group_threads.insert((group, thread));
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

/// The exact point reads one preload fetches, in deterministic bind order.
pub fn requested_pairs(request: &PreloadRequest) -> Vec<(Id, Id)> {
    let mut pairs = request.read_set.files().collect::<Vec<_>>();
    pairs.sort_unstable();
    pairs
}

/// One projection snapshot's preloaded historical rows, cascade Runs, and the
/// cursor they describe.
#[derive(Clone, Debug, PartialEq)]
pub struct PreloadBatch {
    /// The projection cursor the rows were read at.
    pub watermark: Seq,
    /// Whether the reader observed a different cursor than the request named.
    pub stale: bool,
    /// The projected Files, keyed by ID and Conversation.
    pub files: HistoryCollection<FileView>,
    /// The projected Messages, when loaded for a partial-base commit.
    pub messages: Option<HistoryCollection<MessageView>>,
    /// The projected Pages and their immutable versions.
    pub pages: HashMap<Id, PageRecord>,
    /// The projected terminal Runs not resident in Hot `State::runs`.
    pub runs: HashMap<Id, RunView>,
    /// The projected historical Questions not resident in Hot `State::questions`.
    pub questions: HashMap<Id, QuestionView>,
    /// The projected Standing Work firing histories.
    pub standing_firings: HashMap<Id, Vec<StandingWorkFireView>>,
    /// The projected Compaction boundaries.
    pub compactions: HashMap<(Id, Option<Id>, Id), CompactionView>,
    /// The projected Group Threads.
    pub group_threads: HashMap<(Id, Id), ThreadView>,
    /// The Conversations whose whole File scope is resident.
    pub complete_file_scopes: HashSet<Id>,
    /// The historical point reads the rows make available.
    pub read_set: ReadSet,
    /// The Runs each cascade scope removes, as the projection named them.
    pub run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
    /// The still-active Runs of each Bot scope's own Bot.
    pub active_run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
    /// `(standing_work, scheduled_at)` pairs for which SQL holds a quiet check
    /// Run, so Watcher escalation transfers its admission slot after eviction.
    pub standing_quiet_checks: BTreeSet<(Id, Timestamp)>,
}

impl PreloadBatch {
    /// Assembles a batch from an already validated File row set.
    pub fn new(
        watermark: Seq,
        mut read_set: ReadSet,
        rows: impl IntoIterator<Item = FileView>,
        complete_file_scopes: HashSet<Id>,
    ) -> Self {
        let mut files = BTreeMap::new();
        for row in rows {
            read_set.insert_file(row.id, row.chat);
            files.insert((row.id, row.chat), row);
        }
        Self {
            watermark,
            stale: false,
            files: HistoryCollection::preloaded(
                files.into_values(),
                complete_file_scopes.iter().copied(),
            ),
            messages: None,
            pages: HashMap::new(),
            runs: HashMap::new(),
            questions: HashMap::new(),
            standing_firings: HashMap::new(),
            compactions: HashMap::new(),
            group_threads: HashMap::new(),
            complete_file_scopes,
            read_set,
            run_ids: BTreeMap::new(),
            active_run_ids: BTreeMap::new(),
            standing_quiet_checks: BTreeSet::new(),
        }
    }

    /// Builds a zero-SQL batch for a request that needs no projection reads.
    pub fn empty_for_request(watermark: Seq, request: PreloadRequest) -> Self {
        let message_scopes = request.message_scopes;
        let message_cursors = request.message_cursors;
        let complete_file_scopes = request.file_scopes.into_iter().collect::<HashSet<_>>();
        let mut run_ids = BTreeMap::new();
        let mut active_run_ids = BTreeMap::new();
        for scope in request.run_scopes {
            if matches!(scope, RunScope::Bot { .. }) {
                active_run_ids.entry(scope.clone()).or_default();
            }
            run_ids.entry(scope).or_default();
        }
        Self {
            watermark,
            stale: false,
            files: HistoryCollection::preloaded(
                std::iter::empty::<FileView>(),
                complete_file_scopes.iter().copied(),
            ),
            messages: Some(
                HistoryCollection::preloaded(std::iter::empty::<MessageView>(), message_scopes)
                    .with_complete_cursors(message_cursors),
            ),
            pages: HashMap::new(),
            runs: HashMap::new(),
            questions: HashMap::new(),
            standing_firings: HashMap::new(),
            compactions: HashMap::new(),
            group_threads: HashMap::new(),
            complete_file_scopes,
            read_set: request.read_set,
            run_ids,
            active_run_ids,
            standing_quiet_checks: BTreeSet::new(),
        }
    }

    /// Adds the typed Runs one cascade scope removes.
    #[must_use]
    pub fn with_run_ids(
        mut self,
        run_ids: impl IntoIterator<Item = (RunScope, BTreeSet<Id>)>,
    ) -> Self {
        for (scope, ids) in run_ids {
            self.run_ids.entry(scope).or_default().extend(ids);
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
            self.active_run_ids.entry(scope).or_default().extend(ids);
        }
        self
    }

    /// Attaches preloaded Messages, complete scopes, and complete cursors.
    #[must_use]
    pub fn with_messages(mut self, messages: HistoryCollection<MessageView>) -> Self {
        self.messages = Some(messages);
        self
    }

    /// Attaches preloaded Pages.
    #[must_use]
    pub fn with_pages(mut self, pages: HashMap<Id, PageRecord>) -> Self {
        self.pages = pages;
        self
    }

    /// Attaches preloaded terminal Runs.
    #[must_use]
    pub fn with_runs(mut self, runs: HashMap<Id, RunView>) -> Self {
        self.runs = runs;
        self
    }

    /// Attaches preloaded historical Questions.
    #[must_use]
    pub fn with_questions(mut self, questions: HashMap<Id, QuestionView>) -> Self {
        self.questions = questions;
        self
    }

    /// Attaches preloaded Standing Work firing histories.
    #[must_use]
    pub fn with_standing_firings(
        mut self,
        standing_firings: HashMap<Id, Vec<StandingWorkFireView>>,
    ) -> Self {
        self.standing_firings = standing_firings;
        self
    }

    /// Attaches preloaded Compaction boundaries.
    #[must_use]
    pub fn with_compactions(
        mut self,
        compactions: HashMap<(Id, Option<Id>, Id), CompactionView>,
    ) -> Self {
        self.compactions = compactions;
        self
    }

    /// Attaches preloaded Group Threads.
    #[must_use]
    pub fn with_group_threads(mut self, group_threads: HashMap<(Id, Id), ThreadView>) -> Self {
        self.group_threads = group_threads;
        self
    }

    /// Attaches preloaded quiet Standing Work check occurrences.
    #[must_use]
    pub fn with_standing_quiet_checks(
        mut self,
        standing_quiet_checks: BTreeSet<(Id, Timestamp)>,
    ) -> Self {
        self.standing_quiet_checks = standing_quiet_checks;
        self
    }

    /// Assembles a batch from one projection snapshot's row set.
    pub fn from_projection(
        watermark: Seq,
        request: PreloadRequest,
        rows: impl IntoIterator<Item = FileView>,
        run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
        active_run_ids: BTreeMap<RunScope, BTreeSet<Id>>,
    ) -> Self {
        let complete_file_scopes = request.file_scopes.into_iter().collect::<HashSet<_>>();
        Self::new(watermark, request.read_set, rows, complete_file_scopes)
            .with_run_ids(run_ids)
            .with_active_run_ids(active_run_ids)
    }

    /// The empty batch reported when the projection is not at the request's
    /// expected sequence. `CommitPlan` rejects it before reducing anything.
    pub fn stale(watermark: Seq, read_set: ReadSet) -> Self {
        Self {
            watermark,
            stale: true,
            files: HistoryCollection::preloaded(
                std::iter::empty::<FileView>(),
                std::iter::empty::<Id>(),
            ),
            messages: None,
            pages: HashMap::new(),
            runs: HashMap::new(),
            questions: HashMap::new(),
            standing_firings: HashMap::new(),
            compactions: HashMap::new(),
            group_threads: HashMap::new(),
            complete_file_scopes: HashSet::new(),
            read_set,
            run_ids: BTreeMap::new(),
            active_run_ids: BTreeMap::new(),
            standing_quiet_checks: BTreeSet::new(),
        }
    }
}

/// Validates the marker pair a preload read from one projection snapshot.
///
/// The manifest must certify the File-scope table, otherwise the rows cannot be
/// distinguished from a projection written before that table existed.
pub fn projection_snapshot(
    cursor: Option<&str>,
    manifest: Option<&str>,
) -> Result<Seq, PreloadError> {
    if !manifest_version_compatible(manifest) {
        return Err(PreloadError::Untrusted);
    }
    let cursor = cursor.ok_or(PreloadError::MissingCursor)?;
    cursor
        .parse::<i64>()
        .ok()
        .and_then(Seq::from_i64)
        .ok_or_else(|| {
            PreloadError::Store(StoreError::Corrupt(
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
    use crate::state::{ChatStatus, ChatView, HistoryCollection};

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

    fn preload_request(
        expected: i64,
        ids: impl IntoIterator<Item = Id>,
        scopes: impl IntoIterator<Item = Id>,
        pairs: &[(Id, Id)],
    ) -> PreloadRequest {
        let mut read_set = ReadSet::default();
        for (file, chat) in pairs {
            read_set.insert_file(*file, *chat);
        }
        PreloadRequest {
            expected_seq: seq(expected),
            file_ids: ids.into_iter().collect(),
            file_scopes: scopes.into_iter().collect(),
            read_set,
            run_scopes: Vec::new(),
            ..PreloadRequest::default()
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

        let request = PreloadRequest::for_batch(&base, seq(9), &drafts);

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
    fn deleting_a_board_preloads_its_complete_message_and_file_scopes() {
        let board = Id::new();
        let deletion = draft(
            EventKind::BoardDeleted,
            json!({"board": board, "members": [Id::new()]}),
        );
        let request = PreloadRequest::for_batch(&State::default(), seq(9), &[deletion]);
        assert_eq!(request.message_scopes, BTreeSet::from([board]));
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
        base.files = HistoryCollection::preloaded([], []);
        let drafts = [draft(
            EventKind::UserRemoved,
            json!({"user": member, "owner": owner}),
        )];

        let request = PreloadRequest::for_batch(&base, seq(9), &drafts);

        assert_eq!(request.file_scopes, BTreeSet::from([chat]));
        assert!(request.file_ids.is_empty());
    }

    #[test]
    fn for_batch_reports_an_undecodable_draft_as_no_files() {
        let base = State::default();
        let request =
            PreloadRequest::for_batch(&base, Seq::ZERO, &[draft(EventKind::FileAdded, json!({}))]);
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

        let request = PreloadRequest::for_batch(&base, seq(9), &drafts);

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
    fn a_preload_batch_keys_run_ids_by_cascade_scope() {
        let (bot, chat_a, chat_b) = (Id::new(), Id::new(), Id::new());
        let (first, second, third) = (Id::new(), Id::new(), Id::new());
        let bot_scope = RunScope::Bot {
            bot,
            chats: vec![chat_a],
        };
        let chat_scope = RunScope::Chats(vec![chat_b]);
        let batch = PreloadBatch::new(
            seq(4),
            ReadSet::default(),
            std::iter::empty::<FileView>(),
            HashSet::new(),
        )
        .with_run_ids([
            (bot_scope.clone(), BTreeSet::from([first, second])),
            (chat_scope.clone(), BTreeSet::from([third])),
        ])
        .with_active_run_ids([(bot_scope.clone(), BTreeSet::from([first]))]);

        assert_eq!(
            batch.run_ids.get(&bot_scope),
            Some(&BTreeSet::from([first, second]))
        );
        assert_eq!(
            batch.run_ids.get(&chat_scope),
            Some(&BTreeSet::from([third]))
        );
        assert_eq!(
            batch.active_run_ids.get(&bot_scope),
            Some(&BTreeSet::from([first]))
        );
        assert!(!batch.active_run_ids.contains_key(&chat_scope));
        let stale = PreloadBatch::stale(seq(6), ReadSet::default());
        assert!(stale.run_ids.is_empty());
        assert!(stale.active_run_ids.is_empty());
    }

    #[test]
    fn a_batch_keys_files_by_conversation_and_deduplicates_rows() {
        let (one, two) = (Id::new(), Id::new());
        let file = Id::new();
        let mut read_set = ReadSet::default();
        read_set.insert_file(file, one);
        read_set.insert_file(file, two);

        let batch = PreloadBatch::new(
            seq(4),
            read_set,
            [
                file_view(one, file),
                file_view(two, file),
                file_view(one, file),
            ],
            HashSet::from([one]),
        );

        assert_eq!(batch.watermark, seq(4));
        assert_eq!(batch.files.len(), 2);
        assert_eq!(batch.files.get_keyed(&(file, one)).unwrap().chat, one);
        assert_eq!(batch.files.get_keyed(&(file, two)).unwrap().chat, two);
        assert_eq!(batch.complete_file_scopes, HashSet::from([one]));
        assert!(batch.read_set.allows_file(file, one));
        assert!(batch.read_set.allows_file(file, two));
    }

    #[test]
    fn a_requested_scope_is_complete_even_when_it_holds_no_files() {
        let (chat, file) = (Id::new(), Id::new());
        let batch = PreloadBatch::from_projection(
            seq(3),
            preload_request(3, [file], [chat], &[]),
            [],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert!(batch.files.is_empty());
        assert_eq!(batch.complete_file_scopes, HashSet::from([chat]));
        assert!(!batch.read_set.allows_file(file, chat));
    }

    #[test]
    fn a_file_known_only_by_id_without_any_row_stays_absent() {
        let file = Id::new();
        let batch = PreloadBatch::from_projection(
            seq(3),
            preload_request(3, [file], [], &[]),
            [],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert!(batch.files.is_empty());
        assert!(batch.complete_file_scopes.is_empty());
        assert!(!batch.read_set.allows_file(file, Id::new()));
    }

    #[test]
    fn one_file_id_serves_both_conversations_that_hold_it() {
        let (chat_a, chat_b) = (Id::new(), Id::new());
        let file = Id::new();
        let request = preload_request(
            3,
            [file],
            [chat_a, chat_b],
            &[(file, chat_a), (file, chat_b)],
        );
        let batch = PreloadBatch::from_projection(
            seq(3),
            request,
            [file_view(chat_a, file), file_view(chat_b, file)],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        assert_eq!(batch.files.len(), 2);
        assert_eq!(batch.files.get_keyed(&(file, chat_a)).unwrap().chat, chat_a);
        assert_eq!(batch.files.get_keyed(&(file, chat_b)).unwrap().chat, chat_b);
        assert_eq!(batch.complete_file_scopes, HashSet::from([chat_a, chat_b]));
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
            PreloadError::Untrusted
        ));
        assert!(matches!(
            projection_snapshot(Some("3"), None).unwrap_err(),
            PreloadError::Untrusted
        ));
        assert!(matches!(
            projection_snapshot(None, Some(HOT_STATE_MANIFEST_VERSION)).unwrap_err(),
            PreloadError::MissingCursor
        ));
    }

    #[test]
    fn a_stale_snapshot_is_marked_and_carries_no_rows() {
        let batch = PreloadBatch::stale(seq(6), ReadSet::default());
        assert!(batch.stale);
        assert_eq!(batch.watermark, seq(6));
        assert!(batch.files.is_empty());
        assert!(batch.complete_file_scopes.is_empty());
    }
}
