//! The complete replay oracle: Hot `State` plus every cold projection row.

use std::collections::HashMap;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;

use crate::state::access::ReadSet;
use crate::state::{
    ApprovalAudienceView, ApprovalView, BotUsage, CompactionView, FileView, HistoryError,
    MemoryView, MessageView, OverlayState, PageAcl, PageRecord, PageSummaryView, PageView,
    Projection, QuestionView, RunStatus, RunView, StandingWorkFireView, State, StateAccess,
    TaskView, ThreadSummary, ThreadView, VaultRequestView, apply_event,
};

use super::ColdAccess;
use super::snapshot::{ColdDelta, ColdSnapshot};
use super::store::ColdStore;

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

    /// Returns both halves mutably for a test that drives one reducer directly.
    #[must_use]
    pub fn parts_mut(&mut self) -> (&mut State, &mut ColdStore) {
        (&mut self.hot, &mut self.cold)
    }

    /// Returns the materialized cold snapshot.
    #[must_use]
    pub fn cold_snapshot(&self) -> ColdSnapshot {
        self.cold.snapshot()
    }

    /// Returns a terminal Run from the cold snapshot.
    #[must_use]
    pub fn terminal_run(&self, run: Id) -> Option<&RunView> {
        self.cold.terminal_run_value(&run)
    }

    /// Returns a Run from Hot state or the cold terminal snapshot.
    #[must_use]
    pub fn run_record(&self, run: Id) -> Option<&RunView> {
        self.hot.runs.get(&run).or_else(|| self.terminal_run(run))
    }

    /// Iterates every Run the replay projection knows: active Runs in Hot
    /// state and terminal Runs in the cold snapshot.
    pub fn all_runs(&self) -> impl Iterator<Item = &RunView> {
        self.hot.runs.values().chain(self.cold.terminal_runs_iter())
    }

    /// Returns a Question from Hot state or the cold historical snapshot.
    #[must_use]
    pub fn question(&self, question: Id) -> Option<&QuestionView> {
        self.hot
            .questions
            .get(&question)
            .or_else(|| self.cold.question_value(&question))
    }

    /// Returns the keyed usage ledger total of a Run, or the usage its terminal
    /// view recorded before it left Hot state.
    #[must_use]
    pub fn run_usage(&self, run: Id) -> neha::usage::Usage {
        if self.hot.runs.contains_key(&run) {
            return self.hot.run_usage(run);
        }
        self.terminal_run(run)
            .and_then(|view| view.usage)
            .unwrap_or_default()
    }

    /// Aggregates every Bot's usage over Hot active Runs and cold terminal Runs.
    #[must_use]
    pub fn bot_usages(&self, now: Timestamp) -> HashMap<Id, BotUsage> {
        const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
        let seven_days = now.as_microseconds().saturating_sub(7 * DAY_MICROS);
        let thirty_days = now.as_microseconds().saturating_sub(30 * DAY_MICROS);
        let mut usages = self.hot.bot_usages(now);
        for run in self.cold.terminal_runs_iter() {
            if self.hot.runs.contains_key(&run.id) {
                continue;
            }
            let Some(started) = run.started_at else {
                continue;
            };
            let usage = usages.entry(run.bot).or_default();
            usage.since = Some(usage.since.map_or(started, |since| since.min(started)));
            let run_usage = run.usage.unwrap_or_default();
            usage.total += run_usage;
            let started = started.as_microseconds();
            if started <= now.as_microseconds() && started >= thirty_days {
                usage.last_30_days += run_usage;
                if started >= seven_days {
                    usage.last_7_days += run_usage;
                }
            }
        }
        usages
    }

    /// Aggregates one Bot's usage over Hot active Runs and cold terminal Runs.
    #[must_use]
    pub fn bot_usage(&self, bot: Id, now: Timestamp) -> BotUsage {
        self.bot_usages(now).remove(&bot).unwrap_or_default()
    }

    /// Returns every finished Subagent Run of one Bot that no reply has read,
    /// including the terminal Runs that left Hot state.
    #[must_use]
    pub fn unconsumed_subagent_runs(&self, bot: Id) -> Vec<RunView> {
        let mut runs: Vec<RunView> = self
            .hot
            .runs
            .values()
            .chain(self.cold.terminal_runs_iter())
            .filter(|run| {
                run.bot == bot
                    && run.subagent.is_some()
                    && run.status.is_terminal()
                    && run.status != RunStatus::Cancelled
                    && !run.delivered
            })
            .cloned()
            .collect();
        runs.sort_by_key(|run| run.seq);
        runs
    }

    /// Returns the finished Subagent Runs this Run has not read yet, including
    /// children whose terminal rows left Hot state.
    #[must_use]
    pub fn unconsumed_deliveries(&self, run: Id) -> Vec<RunView> {
        let Some(view) = self.run_record(run) else {
            return Vec::new();
        };
        if view.subagent.is_some() {
            return Vec::new();
        }
        let thread = view.thread_id;
        let mut deliveries: Vec<RunView> = self
            .hot
            .runs
            .values()
            .chain(self.cold.terminal_runs_iter())
            .filter(|child| {
                child.subagent.is_some()
                    && child.bot == view.bot
                    && child.chat == view.chat
                    && child.acting == view.acting
                    && child.thread_id == thread
                    && child.status.is_terminal()
                    && !child.delivered
            })
            .cloned()
            .collect();
        deliveries.sort_by_key(|child| child.seq);
        deliveries
    }

    /// Returns whether a quiet check Run already owns one Standing Work
    /// occurrence, including a terminal Run that left Hot state.
    #[must_use]
    pub fn standing_check_exists(&self, work: Id, scheduled_at: Timestamp) -> bool {
        self.hot.standing_check_exists(work, scheduled_at)
            || self.cold.quiet_check_seen(work, scheduled_at)
    }

    /// Releases replay-only state left by snapshots written before Run cleanup.
    ///
    /// A full replay already releases it as each Run finishes; this keeps an
    /// old snapshot and tail replay agreeing with one.
    pub fn prune_finished_replay_state(&mut self) {
        self.hot.prune_finished_replay_state();
        let finished: Vec<Id> = self
            .cold
            .terminal_runs_iter()
            .filter(|run| run.status.is_terminal())
            .map(|run| run.id)
            .collect();
        for run in finished {
            StateAccess::release_finished_replay_state(&mut self.hot, run);
        }
    }

    /// Applies one event through the reducer to both halves.
    pub fn apply(&mut self, event: &neha::record::Event) -> Result<(), String> {
        let mut overlay = OverlayState::new(&self.hot);
        apply_event(&mut overlay, &mut self.cold, event)?;
        overlay.into_delta().apply_to(&mut self.hot);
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
                        .is_some_and(|run| run.status == RunStatus::Waiting)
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
                        .is_some_and(|run| run.status == RunStatus::Waiting)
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
                    run.status == RunStatus::Waiting && run.approval == Some(view.approval)
                })
            })
            .collect()
    }

    /// Returns the Approval projections visible in a Conversation.
    #[must_use]
    pub fn approvals_visible_in(&self, conversation: Id, account: Id) -> Vec<ApprovalAudienceView> {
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
        let compaction = if StateAccess::is_threaded_container(&self.hot, chat) {
            None
        } else {
            self.compaction(chat)
        };
        self.cold.messages_of_with_boundary(chat, from, compaction)
    }

    /// Returns one Message in a Conversation.
    ///
    /// A repeated Message ID may name several cursors; this returns the
    /// earliest entry in cursor order.
    #[must_use]
    pub fn message(&self, id: Id, chat: Id) -> Option<&MessageView> {
        self.cold.message_value(id, chat)
    }

    /// Returns the Message at one Conversation cursor.
    pub fn message_at(&self, chat: Id, seq: Seq) -> Result<Option<&MessageView>, HistoryError> {
        self.cold.message_at(chat, seq)
    }

    /// Returns one File of a Chat.
    #[must_use]
    pub fn file_of(&self, chat: Id, file: Id) -> Option<&FileView> {
        self.cold.file_value(chat, file)
    }

    /// Returns a File in a Conversation the User can read.
    #[must_use]
    pub fn owned_file(&self, file: Id, owner: Id) -> Option<&FileView> {
        self.cold.file_values().into_iter().find(|view| {
            view.id == file
                && (self.hot.owned_chat(view.chat, owner).is_some()
                    || self.hot.reads_group(view.chat, owner).is_some())
        })
    }

    /// Returns one Page record.
    #[must_use]
    pub fn page_record(&self, page: Id) -> Option<&PageRecord> {
        self.cold.page_value(&page)
    }

    /// Returns one Page as clients read it.
    #[must_use]
    pub fn page(&self, page: Id) -> Option<&PageView> {
        self.page_record(page).map(|record| &record.view)
    }

    /// Returns one Page's ACL facts.
    #[must_use]
    pub fn page_acl(&self, page: Id) -> Option<&PageAcl> {
        self.cold.page_acl_value(&page)
    }

    /// Whether one Page's access lets the account read it.
    #[must_use]
    pub fn page_readable(&self, page: Id, account: Id) -> bool {
        self.cold.page_acl_value(&page).is_some_and(|acl| {
            self.hot
                .page_audience_readable(&acl.access, acl.owner, acl.source_chat, account)
        })
    }

    /// Returns a Page the account may read.
    #[must_use]
    pub fn reads_page(&self, page: Id, account: Id) -> Option<&PageView> {
        self.page_readable(page, account)
            .then(|| self.page(page))
            .flatten()
    }

    /// Returns the Pages one Bot hosts that the account may read.
    #[must_use]
    pub fn pages_for(&self, bot: Id, account: Id) -> Vec<PageSummaryView> {
        let mut pages: Vec<PageSummaryView> = self
            .cold
            .pages_iter()
            .filter_map(|(_, record)| {
                let page = &record.view;
                let acl = self.cold.page_acl_value(&page.id)?;
                (page.bot == bot && self.page_readable(page.id, account)).then(|| PageSummaryView {
                    id: page.id,
                    chat: acl.source_chat,
                    title: page.title.clone(),
                    current_version: page.current_version,
                    owner: acl.owner,
                    bot: page.bot,
                    access: acl.access.clone(),
                    shared: acl.owner != account,
                    updated: page.updated,
                })
            })
            .collect();
        pages.sort_by(|left, right| {
            right
                .updated
                .cmp(&left.updated)
                .then_with(|| left.id.cmp(&right.id))
        });
        pages
    }

    /// Returns one Task.
    #[must_use]
    pub fn task(&self, task: Id) -> Option<&TaskView> {
        self.cold.task_value(&task)
    }

    /// Returns the Task whose work log is one Thread of one Conversation.
    #[must_use]
    pub fn task_for_thread(&self, chat: Id, thread: Id) -> Option<&TaskView> {
        self.cold
            .task_values()
            .into_iter()
            .find(|task| task.group == chat && task.thread == thread)
    }

    /// Iterates the loaded Tasks in Task identifier order.
    pub fn tasks(&self) -> impl Iterator<Item = &TaskView> {
        self.cold.task_values().into_iter()
    }

    /// Returns a Chat's Files after a cursor.
    #[must_use]
    pub fn files_of(&self, chat: Id, from: Option<Seq>) -> Vec<&FileView> {
        self.cold.files_of(chat, from)
    }

    /// Builds the Model history for a Chat, oldest first.
    #[must_use]
    pub fn history(&self, chat: Id) -> Vec<(neha::record::Author, String)> {
        self.cold.history(chat)
    }

    /// Builds the Model history for a Chat between two cursors.
    #[must_use]
    pub fn history_between(
        &self,
        chat: Id,
        after: Seq,
        until: Seq,
    ) -> Vec<(neha::record::Author, String)> {
        self.cold.history_between(chat, after, until)
    }

    /// Returns what the Model reads for one Message.
    #[must_use]
    pub fn model_text(&self, message: &MessageView) -> String {
        self.cold.model_text(message)
    }

    /// Renders Message text and its Files from the same Conversation.
    #[must_use]
    pub fn message_text(&self, chat: Id, text: &str, file_ids: &[Id]) -> String {
        self.cold.message_text(chat, text, file_ids)
    }

    /// Returns one Thread of a Group.
    #[must_use]
    pub fn thread(&self, group: Id, root: Id) -> Option<&ThreadView> {
        self.cold.thread_value(group, root)
    }

    /// Returns a Group's Threads, most recently active first.
    #[must_use]
    pub fn threads_of(&self, group: Id) -> Vec<ThreadSummary> {
        self.cold
            .thread_values(group)
            .into_iter()
            .map(|thread| ThreadSummary {
                status: self.hot.thread_status(group, thread.id),
                background: Some(self.hot.background_for_thread(group, thread.id, None)),
                thread,
            })
            .collect()
    }

    /// Returns the exact answer recorded for one Question call.
    #[cfg(any(test, feature = "test-support"))]
    pub fn question_answer(&self, run: Id, step: u32, call: &str) -> Option<String> {
        let question = self
            .hot
            .questions
            .values()
            .chain(self.cold.questions())
            .find(|question| {
                question.run == run && question.step == step && question.call == call
            })?;
        match &question.decision {
            Some(neha::record::QuestionDecision::Answered { text, .. }) => Some(
                question
                    .answer
                    .and_then(|answer| self.cold.message_value(answer, question.chat))
                    .map(|message| self.cold.model_text(message))
                    .unwrap_or_else(|| text.clone()),
            ),
            Some(neha::record::QuestionDecision::Skipped) => Some("skipped".to_owned()),
            None if question.expired => Some("expired".to_owned()),
            None => None,
        }
    }

    /// Returns every Question of one Conversation in record order, including
    /// the historical Questions that left Hot state.
    #[must_use]
    pub fn questions_in(&self, conversation: Id) -> Vec<&QuestionView> {
        let mut views: Vec<&QuestionView> = self
            .hot
            .questions
            .values()
            .filter(|question| question.chat == conversation)
            .collect();
        for question in self.cold.questions() {
            if question.chat == conversation && !self.hot.questions.contains_key(&question.question)
            {
                views.push(question);
            }
        }
        views.sort_by_key(|question| question.seq);
        views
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
    pub fn resume_kind(&self, run: &RunView) -> Option<crate::state::waits::ResumeKind> {
        crate::state::waits::classify_resume_with_cold(&self.hot, &self.cold, run)
    }

    /// Returns whether this Space start recovered the run.
    #[must_use]
    pub fn is_recovering(&self, run: &RunView) -> bool {
        crate::state::waits::is_recovering(&self.hot, run)
    }

    /// Returns whether a run may resume from a settled request wait.
    #[must_use]
    pub fn is_resumable(&self, run: &RunView) -> bool {
        matches!(
            self.resume_kind(run),
            Some(crate::state::waits::ResumeKind::Resumable(_))
        )
    }

    /// Returns whether a run is ready to continue on its pump.
    #[must_use]
    pub fn ready_to_resume(&self, run: &RunView) -> bool {
        crate::state::waits::ready_to_resume_with_cold(&self.hot, &self.cold, run)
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

impl Projection for ReplayState {
    fn apply(&mut self, event: &neha::record::Event) -> Result<(), String> {
        Self::apply(self, event)
    }
}
