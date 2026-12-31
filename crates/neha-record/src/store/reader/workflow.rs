//! Reader methods over the projection reads: conversation history,
//! Automation, memory, Vault, approvals, and task lookups.

use std::collections::HashMap;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;

use super::StoreReader;
use crate::state::{
    AutomationFireView, CompactionView, FileView, MessageView, RunView, TaskView, ThreadView,
};
use crate::store::StoreError;
use crate::store::read::{
    ActiveMainRun, ActiveSubagentRun, AutomationOccurrence, BotReplyQuery, DeliveryContext,
    DeliveryContextQuery, HandoffBudgetRequest, HistoryRequest, HistorySearchRequest,
    HistorySnapshot, HistoryWindowRequest, LaneRunQuery, LaneRuns, PageCursor, PageWindow,
    PendingDeliveryQuery, QueuePlaceQuery, ReadRequest, SteerMessages, TaskAssignment,
    ThreadActivity, ThreadActivityRequest, WakeupHydration, WakeupHydrationRequest,
    sorted_unique_ids,
};

impl StoreReader {
    /// Reports whether a Bot wrote in this Thread after the prior summary.
    pub async fn bot_replied_since(&self, query: BotReplyQuery) -> Result<bool, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotReplied(query))
            .await?
            .bot_replied_since()
    }

    /// Counts the automatic handoffs since the Thread's latest human Message.
    pub async fn handoff_count(&self, request: HandoffBudgetRequest) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::HandoffCount(request))
            .await?
            .handoff_count()
    }

    /// Reads one Automation's projected firings, newest first.
    ///
    /// `None` means at least one legacy row has no record sequence, so the
    /// caller must use Hot history rather than mix unknown and known ordering.
    pub async fn automation_history(
        &self,
        work: Id,
        limit: usize,
    ) -> Result<Option<Vec<AutomationFireView>>, StoreError> {
        self.backend
            .projection_read(ReadRequest::AutomationHistory { work, limit })
            .await?
            .automation_history()
    }

    /// Reads every projected row one prompt or recovery history needs in a
    /// single repeatable-read transaction.
    pub async fn history_snapshot(
        &self,
        request: HistoryRequest,
    ) -> Result<HistorySnapshot, StoreError> {
        self.backend
            .projection_read(ReadRequest::HistorySnapshot(request))
            .await?
            .history_snapshot()
    }

    /// Searches one Conversation's history for Messages that hold every word.
    pub async fn search_conversation_history(
        &self,
        request: HistorySearchRequest,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::SearchConversationHistory(request))
            .await?
            .messages()
    }

    /// Reads one contiguous window of one Conversation's history.
    pub async fn read_conversation_window(
        &self,
        request: HistoryWindowRequest,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ReadConversationWindow(request))
            .await?
            .messages()
    }

    /// Reads every Group Thread's activity at or before one cursor.
    pub async fn group_thread_activity(
        &self,
        request: ThreadActivityRequest,
    ) -> Result<Vec<ThreadActivity>, StoreError> {
        self.backend
            .projection_read(ReadRequest::GroupThreadActivity(request))
            .await?
            .thread_activity()
    }

    /// Reads the finished, unread Subagent Runs one runtime scope still owns.
    pub async fn pending_deliveries(
        &self,
        query: PendingDeliveryQuery,
    ) -> Result<Vec<RunView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingDeliveries(query))
            .await?
            .pending_deliveries()
    }

    /// Reads one execution lane's earliest queued Run and working state.
    pub async fn lane_runs(&self, query: LaneRunQuery) -> Result<LaneRuns, StoreError> {
        self.backend
            .projection_read(ReadRequest::LaneRuns(query))
            .await?
            .lane_runs()
    }

    /// Reads the active Subagent Runs of one Bot from the partial Subagent index.
    pub async fn active_subagent_runs(
        &self,
        bot: Id,
    ) -> Result<Vec<ActiveSubagentRun>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveSubagentRuns { bot })
            .await?
            .active_subagent_runs()
    }

    /// Reads the active (`queued` or `running`) Main-lane Runs of one Bot from
    /// the partial active-Bot index.
    pub async fn active_main_runs(&self, bot: Id) -> Result<Vec<ActiveMainRun>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveMainRuns { bot })
            .await?
            .active_main_runs()
    }

    /// Reads how many Main-lane Runs of one Bot hold a specific Conversation
    /// or Thread lane (`queued` or `running`).
    pub async fn active_lane_run_count(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveLaneRunCount { bot, chat, thread })
            .await?
            .active_run_count()
    }

    /// Reads the Runs and cursors one finished Subagent's delivery decides with.
    pub async fn delivery_context(
        &self,
        query: DeliveryContextQuery,
    ) -> Result<DeliveryContext, StoreError> {
        self.backend
            .projection_read(ReadRequest::DeliveryContext(query))
            .await?
            .delivery_context()
    }

    /// Reads the place a queued Run holds in its Bot's queue.
    pub async fn queue_place(&self, query: QueuePlaceQuery) -> Result<u32, StoreError> {
        self.backend
            .projection_read(ReadRequest::QueuePlace(query))
            .await?
            .queue_place()
    }

    /// Reads the Board Task currently bound to `run`, if any.
    ///
    /// The commit reactor reads Hot state for the same answer, so only recovery
    /// tests still ask the projection; the read stays part of the projection
    /// contract both backends implement.
    pub async fn active_task_for_run(&self, run: Id) -> Result<Option<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveTaskForRun { run })
            .await?
            .active_task_for_run()
    }

    /// Point-reads steer Messages and their Conversation-scoped File rows.
    pub async fn steer_messages(
        &self,
        chat: Id,
        message_ids: Vec<Id>,
    ) -> Result<SteerMessages, StoreError> {
        if message_ids.is_empty() {
            return Ok(SteerMessages::default());
        }
        self.backend
            .projection_read(ReadRequest::SteerMessages { chat, message_ids })
            .await?
            .steer_messages()
    }

    /// Reads active (`queued`, `running`, `waiting`) Automation Run IDs,
    /// optionally scoped to one Automation, in `seq ASC` order.
    pub async fn automation_active_runs(&self, work: Option<Id>) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::AutomationActiveRuns { work })
            .await?
            .automation_active_runs()
    }

    /// Point-reads the firing and/or quiet check Run for one Automation
    /// occurrence `(work, scheduled_at)`.
    pub async fn automation_occurrence(
        &self,
        work: Id,
        scheduled_at: Timestamp,
    ) -> Result<AutomationOccurrence, StoreError> {
        self.backend
            .projection_read(ReadRequest::AutomationOccurrence { work, scheduled_at })
            .await?
            .automation_occurrence()
    }

    /// Reads the handled (fired or quiet-checked) occurrence instants of one
    /// Automation in `[from, until]` (inclusive).
    pub async fn automation_handled_occurrences(
        &self,
        work: Id,
        from: Timestamp,
        until: Option<Timestamp>,
    ) -> Result<std::collections::BTreeSet<Timestamp>, StoreError> {
        self.backend
            .projection_read(ReadRequest::AutomationHandledOccurrences { work, from, until })
            .await?
            .automation_handled_occurrences()
    }

    /// Reads terminal quiet check Runs whose `(work, scheduled_at)` has no
    /// firing row in `automation_firings`, in `seq ASC` order.
    pub async fn automation_unfired_checks(&self) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::AutomationUnfiredChecks)
            .await?
            .automation_unfired_checks()
    }

    /// Reads the bounded projection rows needed to rebuild `WakeupState` from
    /// an entities-hydrated Hot `State`.
    pub async fn wakeup_hydration(
        &self,
        request: WakeupHydrationRequest,
    ) -> Result<WakeupHydration, StoreError> {
        self.backend
            .projection_read(ReadRequest::WakeupHydration(request))
            .await?
            .wakeup_hydration()
    }

    /// Reads one Group Thread by identifier, optionally constrained to `group`.
    pub async fn thread(
        &self,
        group: Option<Id>,
        thread: Id,
    ) -> Result<Option<ThreadView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Thread { group, thread })
            .await?
            .thread()
    }

    /// Point-reads File views belonging to `chat` from `file_scopes`.
    pub async fn files_in_scope(
        &self,
        chat: Id,
        file_ids: Vec<Id>,
    ) -> Result<HashMap<Id, FileView>, StoreError> {
        if file_ids.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend
            .projection_read(ReadRequest::FilesInScope { chat, file_ids })
            .await?
            .files_in_scope()
    }

    /// Reads the latest compaction boundary for `(chat, thread, bot)`.
    pub async fn compaction(
        &self,
        chat: Id,
        thread: Option<Id>,
        bot: Id,
    ) -> Result<Option<CompactionView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Compaction { chat, thread, bot })
            .await?
            .compaction()
    }

    /// Reads the newest bounded window of Questions in a Conversation, oldest
    /// first, plus every pending Question regardless of age.
    pub async fn questions_in(
        &self,
        chat: Id,
        limit: Option<usize>,
    ) -> Result<Vec<crate::state::QuestionView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Questions { chat, limit })
            .await?
            .questions()
    }

    /// Reads all Questions for any Run in `runs`, ordered by `seq ASC`.
    pub async fn questions_for_runs(
        &self,
        runs: &[Id],
    ) -> Result<Vec<crate::state::QuestionView>, StoreError> {
        if runs.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(ReadRequest::QuestionsForRuns {
                runs: sorted_unique_ids(runs.to_vec()),
            })
            .await?
            .questions()
    }

    /// Reads one Question by identifier from `questions`.
    pub async fn question_by_id(
        &self,
        question: Id,
    ) -> Result<Option<crate::state::QuestionView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Question { question })
            .await?
            .question()
    }

    /// Reads one Approval by identifier from `approvals`.
    pub async fn approval_by_id(
        &self,
        approval: Id,
    ) -> Result<Option<crate::state::ApprovalView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Approval { approval })
            .await?
            .approval()
    }

    /// Reads the Conversations where `bot` authored a Message/File or appeared
    /// on a handoff path, so Bot deletion tombstones do not scan Hot history.
    pub async fn bot_affected_groups(&self, bot: Id) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotAffectedGroups { bot })
            .await?
            .bot_affected_groups()
    }

    /// Reads the pending Question identifiers of one Conversation.
    pub async fn pending_question_ids(&self, chat: Id) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingQuestionIds { chat })
            .await?
            .pending_question_ids()
    }

    /// Reads how many Runs of one Bot hold its queue or work.
    pub async fn active_run_count(&self, bot: Id) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::ActiveRunCount { bot })
            .await?
            .active_run_count()
    }

    /// Reads the Task whose work log is `(group, thread)`, if any.
    pub async fn task_for_thread(
        &self,
        group: Id,
        thread: Id,
    ) -> Result<Option<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::TaskForThread { group, thread })
            .await?
            .task()
    }

    /// Reads the full Task currently bound to `active_run_id == run`, if any.
    pub async fn task_for_active_run(&self, run: Id) -> Result<Option<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::TaskForActiveRun { run })
            .await?
            .task()
    }

    /// Batch-reads Tasks by primary key.
    pub async fn tasks_by_ids(&self, ids: &[Id]) -> Result<HashMap<Id, TaskView>, StoreError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = self
            .backend
            .projection_read(ReadRequest::TasksByIds {
                ids: sorted_unique_ids(ids.to_vec()),
            })
            .await?
            .tasks()?;
        Ok(rows.into_iter().map(|task| (task.task, task)).collect())
    }

    /// Batch-reads Tasks bound to any of `runs`.
    pub async fn tasks_for_active_runs(&self, runs: &[Id]) -> Result<Vec<TaskView>, StoreError> {
        if runs.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(ReadRequest::TasksForActiveRuns {
                runs: sorted_unique_ids(runs.to_vec()),
            })
            .await?
            .tasks()
    }

    /// Batch-reads Tasks owning any of `(group, thread)` pairs.
    pub async fn tasks_for_threads(&self, pairs: &[(Id, Id)]) -> Result<Vec<TaskView>, StoreError> {
        if pairs.is_empty() {
            return Ok(Vec::new());
        }
        let mut unique = pairs.to_vec();
        unique.sort_unstable();
        unique.dedup();
        self.backend
            .projection_read(ReadRequest::TasksForThreads { pairs: unique })
            .await?
            .tasks()
    }

    /// Reads bound (`active_run_id IS NOT NULL`) `claimed` or `blocked` Tasks
    /// filtered optionally by Board (`group`) and/or claiming Bot
    /// (`claimed_by`).
    pub async fn bound_tasks(
        &self,
        group: Option<Id>,
        claimed_by: Option<Id>,
    ) -> Result<Vec<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::BoundTasks { group, claimed_by })
            .await?
            .tasks()
    }

    /// Reads the projected `(task, group)` identifiers of Tasks assigned to
    /// `bot` in keyset batches.
    pub async fn tasks_by_assignee(&self, bot: Id) -> Result<Vec<TaskAssignment>, StoreError> {
        self.backend
            .projection_read(ReadRequest::TasksByAssignee { bot })
            .await?
            .task_assignments()
    }

    /// Counts Tasks per state for each requested Board/Group ID.
    pub async fn task_state_counts_for_groups(
        &self,
        groups: &[Id],
    ) -> Result<HashMap<Id, HashMap<neha::record::TaskState, usize>>, StoreError> {
        if groups.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend
            .projection_read(ReadRequest::TaskStateCounts {
                groups: sorted_unique_ids(groups.to_vec()),
            })
            .await?
            .task_state_counts()
    }

    /// Returns the named Groups that hold at least one archived Task.
    pub async fn archived_task_groups(
        &self,
        groups: &[Id],
    ) -> Result<std::collections::BTreeSet<Id>, StoreError> {
        if groups.is_empty() {
            return Ok(std::collections::BTreeSet::new());
        }
        self.backend
            .projection_read(ReadRequest::ArchivedTaskGroups {
                groups: groups.to_vec(),
            })
            .await?
            .archived_task_groups()
    }

    /// Reads one keyset page of every completed or failed Task above a digest
    /// cursor, newest first.
    ///
    /// The caller still checks that the reader may read the Task's Board or
    /// Group; this query only narrows the projection to the two terminal
    /// states and rows newer than `floor`, so a shared Board's outcomes reach
    /// every reader who may still open it.
    pub async fn terminal_tasks_page(
        &self,
        groups: Vec<Id>,
        floor: Option<Seq>,
        after: Option<(Seq, Id)>,
        limit: usize,
    ) -> Result<Vec<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::OutcomeTasks {
                groups,
                floor,
                after,
                limit,
            })
            .await?
            .tasks()
    }

    /// Reads `Waiting` Tasks in `group` whose `needs` list references `completed_task`.
    pub async fn waiting_dependents(
        &self,
        group: Id,
        completed_task: Id,
    ) -> Result<Vec<TaskView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::WaitingDependents {
                group,
                completed_task,
            })
            .await?
            .tasks()
    }

    /// Reads pending (`decided IS NULL AND expired = 0`) Approvals, optionally
    /// scoped to one Conversation and/or restricted to rows with `expires_at`.
    pub async fn pending_approvals(
        &self,
        chat: Option<Id>,
        with_expiry_only: bool,
    ) -> Result<Vec<crate::state::ApprovalView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingApprovals {
                chat,
                with_expiry_only,
            })
            .await?
            .approvals()
    }

    /// Reads every Approval belonging to `run`, ordered by `seq ASC`.
    pub async fn approvals_for_run(
        &self,
        run: Id,
    ) -> Result<Vec<crate::state::ApprovalView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ApprovalsForRun { run })
            .await?
            .approvals()
    }

    /// Reads the Approval for `(run, action)`, if any.
    pub async fn approval_for_action(
        &self,
        run: Id,
        action: Id,
    ) -> Result<Option<crate::state::ApprovalView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::ApprovalForAction { run, action })
            .await?
            .approval()
    }

    /// Reads the latest Approval (`seq DESC`) per Run for every Run in `runs`.
    pub async fn latest_approvals_for_runs(
        &self,
        runs: &[Id],
    ) -> Result<HashMap<Id, crate::state::ApprovalView>, StoreError> {
        if runs.is_empty() {
            return Ok(HashMap::new());
        }
        self.backend
            .projection_read(ReadRequest::LatestApprovalsForRuns {
                runs: sorted_unique_ids(runs.to_vec()),
            })
            .await?
            .approvals_by_run()
    }

    /// Reads one bounded keyset window of Pages belonging to `chat`, ordered by
    /// `updated DESC, page_id DESC`.
    ///
    /// A caller that must apply a live ACL passes each window's `next` cursor
    /// back until it is absent, so a Page that is not readable cannot starve
    /// an older readable Page from the result.
    pub async fn pages_by_chat_page(
        &self,
        chat: Id,
        after: Option<PageCursor>,
        limit: usize,
    ) -> Result<PageWindow, StoreError> {
        self.backend
            .projection_read(ReadRequest::PagesByChat { chat, after, limit })
            .await?
            .page_window()
    }

    /// Reads one bounded keyset window of Pages owned by `owner`, ordered by
    /// `updated DESC, page_id DESC`.
    pub async fn pages_by_owner_page(
        &self,
        owner: Id,
        after: Option<PageCursor>,
        limit: usize,
    ) -> Result<PageWindow, StoreError> {
        self.backend
            .projection_read(ReadRequest::PagesByOwner {
                owner,
                after,
                limit,
            })
            .await?
            .page_window()
    }

    /// Reads one bounded keyset window of Pages written by `bot`, ordered by
    /// `updated DESC, page_id DESC`.
    pub async fn pages_by_bot_page(
        &self,
        bot: Id,
        after: Option<PageCursor>,
        limit: usize,
    ) -> Result<PageWindow, StoreError> {
        self.backend
            .projection_read(ReadRequest::PagesByBot { bot, after, limit })
            .await?
            .page_window()
    }

    /// Reads a Bot's Memory entries in `seq ASC` order (`active_only = true` filters
    /// to `superseded = 0`). The SQL read pages through every matching entry in
    /// bounded keyset batches and never truncates the result.
    pub async fn bot_memories(
        &self,
        bot: Id,
        active_only: bool,
    ) -> Result<Vec<crate::state::MemoryView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotMemories { bot, active_only })
            .await?
            .memories()
    }

    /// Reads the active Memory entries that match a kind and scope filter.
    ///
    /// A caller that is only allowed to see owner-scope Guidelines passes
    /// `Some(MemoryKind::Rule)` and `Some(MemoryScope::Owner)` so the store
    /// never returns a Note or another scope's text to the process at all.
    pub async fn bot_memories_where(
        &self,
        bot: Id,
        active_only: bool,
        kind: Option<neha::memory::MemoryKind>,
        scope: Option<neha::memory::MemoryScope>,
    ) -> Result<Vec<crate::state::MemoryView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotMemoriesWhere {
                bot,
                active_only,
                kind,
                scope,
            })
            .await?
            .memories()
    }

    /// Counts one Bot's active Memory entries of one kind without reading text.
    pub async fn bot_memory_count(
        &self,
        bot: Id,
        active_only: bool,
        kind: neha::memory::MemoryKind,
    ) -> Result<u64, StoreError> {
        self.backend
            .projection_read(ReadRequest::BotMemoryCount {
                bot,
                active_only,
                kind,
            })
            .await?
            .memory_count()
    }

    /// Reads recent memory texts explicitly deleted by a User (`Author::User`)
    /// in one `(bot, scope, scope_id, acting)` scope, newest first.
    ///
    /// Used by silent compaction memory flushes so user-deleted memories are
    /// not resurrected from older chat history.
    pub async fn user_removed_memories(
        &self,
        bot: Id,
        scope: neha::memory::MemoryScope,
        scope_id: Option<Id>,
        acting: Id,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.backend
            .projection_read(ReadRequest::UserRemovedMemories {
                bot,
                scope,
                scope_id,
                acting,
                limit,
            })
            .await?
            .removed_memory_texts()
    }

    /// Counts each Bot's active Owner-scoped Memory entries for `owner`.
    ///
    /// One grouped read answers every Bot the User owns, so a Bot list never
    /// queries once per Bot.
    pub async fn owner_memory_counts(&self, owner: Id) -> Result<HashMap<Id, u32>, StoreError> {
        self.backend
            .projection_read(ReadRequest::OwnerMemoryCounts { owner })
            .await?
            .owner_memory_counts()
    }

    /// Point-reads one Memory entry by primary key.
    pub async fn memory(&self, memory: Id) -> Result<Option<crate::state::MemoryView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::Memory { memory })
            .await?
            .memory()
    }

    /// Point-reads one Vault credential request by primary key.
    pub async fn vault_request(
        &self,
        request: Id,
    ) -> Result<Option<crate::state::VaultRequestView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::VaultRequest { request })
            .await?
            .vault_request()
    }

    /// Reads the newest bounded window of Vault credential requests for
    /// `(acting, chat)` in `seq ASC` order, plus every pending request
    /// regardless of age.
    pub async fn vault_requests_in_chat(
        &self,
        acting: Id,
        chat: Id,
        limit: Option<usize>,
    ) -> Result<Vec<crate::state::VaultRequestView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::VaultRequestsInChat {
                acting,
                chat,
                limit,
            })
            .await?
            .vault_requests()
    }

    /// Reads pending Vault credential requests, optionally filtered by `acting`,
    /// `chat`, and/or `expires_at IS NOT NULL`, in `seq ASC` order.
    pub async fn pending_vault_requests(
        &self,
        acting: Option<Id>,
        chat: Option<Id>,
        with_expiry_only: bool,
    ) -> Result<Vec<crate::state::VaultRequestView>, StoreError> {
        self.backend
            .projection_read(ReadRequest::PendingVaultRequests {
                acting,
                chat,
                with_expiry_only,
            })
            .await?
            .vault_requests()
    }

    /// Reads all Vault credential requests for any Run in `runs`, ordered by `seq ASC`.
    pub async fn vault_requests_for_runs(
        &self,
        runs: &[Id],
    ) -> Result<Vec<crate::state::VaultRequestView>, StoreError> {
        if runs.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(ReadRequest::VaultRequestsForRuns {
                runs: sorted_unique_ids(runs.to_vec()),
            })
            .await?
            .vault_requests()
    }

    /// Reads all Vault credential requests for one Run, ordered by `seq ASC`.
    pub async fn vault_requests_for_run(
        &self,
        run: Id,
    ) -> Result<Vec<crate::state::VaultRequestView>, StoreError> {
        self.vault_requests_for_runs(&[run]).await
    }

    /// Reads every Vault entry ID ever delivered to `computer` (`vault_uses`).
    ///
    /// The SQL read pages through every matching entry in bounded keyset
    /// batches and never truncates the result.
    pub async fn vault_uses_on_computer(&self, computer: Id) -> Result<Vec<Id>, StoreError> {
        self.backend
            .projection_read(ReadRequest::VaultUsesOnComputer { computer })
            .await?
            .vault_uses()
    }
}
