//! The cloneable reader handle over a record backend's read side.

use std::collections::HashMap;
use std::sync::Arc;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;

use super::{
    DigestWatermark, EventPage, FileSearchMatch, LatestNonSelfMessage, PageLibraryRows,
    ParticipatedThreadsResult, ReadBackend, ReadWatermark, Routing, RoutingIds, StoreError,
    TaskCreatedOrigin, ThreadSnapshot, UnreadRootSignal, UnreadThreadSignal, read,
};
use crate::state::{BotUsage, FileView, MessageView, PageView, RunView, cold_read};

mod workflow;

/// A cloneable reader over the record.
#[derive(Clone)]
pub struct StoreReader {
    backend: Arc<dyn ReadBackend>,
}

impl StoreReader {
    /// Returns how many distinct startup restart-recovery boots closed at
    /// least one action at or after `since`.
    ///
    /// The count reads the idempotency receipts of the startup closure
    /// commands (`recover.restart:<boot_id>:...`), so one restart that closes
    /// several Runs counts once and the number survives process restarts.
    pub async fn recent_restart_recovery_boot_count(
        &self,
        since: Timestamp,
    ) -> Result<u64, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RecentRestartRecoveryBootCount { since })
            .await?
            .restart_recovery_boot_count()
    }

    /// Reads a bounded page after a cursor.
    pub async fn events_from(&self, cursor: Seq, limit: usize) -> Result<EventPage, StoreError> {
        self.backend.events_from(cursor, limit).await
    }

    /// Reads summon-added and summon-dismissed events at or after
    /// `since_micros`, oldest first.
    pub async fn summon_events(
        &self,
        since_micros: i64,
    ) -> Result<Vec<neha::record::Event>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::SummonEvents { since_micros })
            .await?
            .summon_events()
    }

    /// Returns the latest failed Run of each `(chat, thread)` pair that has
    /// one, keyed by the pair.
    pub async fn latest_failed_runs(
        &self,
        pairs: &[(Id, Id)],
    ) -> Result<HashMap<(Id, Id), read::FailedRunMark>, StoreError> {
        if pairs.is_empty() {
            return Ok(HashMap::new());
        }
        let mut unique = pairs.to_vec();
        unique.sort_unstable();
        unique.dedup();
        self.backend
            .projection_read(read::ReadRequest::LatestFailedRuns { pairs: unique })
            .await?
            .latest_failed_runs()
    }

    /// Sums the distinct File bytes retained by this Space.
    pub async fn total_file_bytes(&self) -> Result<u64, StoreError> {
        self.backend.total_file_bytes().await
    }

    /// Returns the origin facts recorded for a Task.
    ///
    /// The Task row's `external_taint` and `origin_message_id` columns are the
    /// durable source. A Task row whose taint fact was never materialized
    /// fails closed as tainted.
    pub async fn task_created_origin(
        &self,
        task: Id,
    ) -> Result<Option<TaskCreatedOrigin>, StoreError> {
        self.backend.task_created_origin(task).await
    }

    /// Returns the UI locale recorded on the most recent Run for `(chat, acting)`
    /// that named one, if any.
    pub async fn last_run_locale(
        &self,
        chat: Id,
        acting: Id,
    ) -> Result<Option<String>, StoreError> {
        self.backend.last_run_locale(chat, acting).await
    }

    /// Returns the Schedule Automation lineage recorded on a Run's queuing fact.
    pub async fn run_origin_automation(
        &self,
        run: Id,
        queued_seq: Seq,
    ) -> Result<Option<Id>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RunOriginAutomation { run, queued_seq })
            .await?
            .run_origin_automation()
    }

    /// Reads only the projection rows needed to route one record page.
    pub async fn routing_for(&self, ids: &RoutingIds) -> Result<Routing, StoreError> {
        self.backend.routing_for(ids).await
    }

    /// Reads the Files one commit batch may point-read from one snapshot.
    pub async fn read_cold(
        &self,
        request: cold_read::ColdReadRequest,
    ) -> Result<cold_read::ColdReadBatch, cold_read::ColdReadError> {
        self.backend.read_cold(request).await
    }

    /// Reads the projection rows one notification batch needs in one snapshot.
    pub async fn push_notifications(
        &self,
        request: read::PushNotificationRequest,
    ) -> Result<read::PushNotifications, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PushNotifications(request))
            .await?
            .push_notifications()
    }

    /// Reads Run status counts, recent Runs, and pending Approval count.
    pub async fn projection_metrics(&self) -> Result<read::ProjectionMetrics, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Metrics)
            .await?
            .metrics()
    }

    /// Reads only the active Run status counts exported by `/metrics`.
    pub async fn run_status_counts(&self) -> Result<read::RunStatusCounts, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RunStatusCounts)
            .await?
            .run_status_counts()
    }

    /// Reads the latest projected quiet check that owns an Automation firing.
    pub async fn automation_baseline(
        &self,
        request: read::AutomationBaselineRequest,
    ) -> Result<Option<neha::computer::ShellOutput>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::AutomationBaseline(request))
            .await?
            .automation_baseline()
    }

    /// Reads a Conversation's Messages after a cursor, oldest first.
    ///
    /// `None` preserves the command contract's unbounded history read. The
    /// optional bound is for internal callers that explicitly want a page.
    pub async fn messages_after(
        &self,
        chat: Id,
        thread: Option<Id>,
        after: Seq,
        limit: Option<usize>,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Messages {
                chat,
                thread,
                after,
                limit,
            })
            .await?
            .messages()
    }

    /// Reads a bounded page or single targeted Message for a Conversation.
    pub async fn message_page(
        &self,
        query: read::MessagePageQuery,
    ) -> Result<read::MessagePageRows, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::MessagePage(query))
            .await?
            .message_page()
    }

    /// Reads the latest Message preview for each named Conversation in one batched query.
    pub async fn last_message_previews(
        &self,
        chats: &[Id],
    ) -> Result<std::collections::BTreeMap<Id, crate::state::LastMessagePreview>, StoreError> {
        if chats.is_empty() {
            return Ok(std::collections::BTreeMap::new());
        }
        self.backend
            .projection_read(read::ReadRequest::LastMessagePreviews {
                chats: chats.to_vec(),
            })
            .await?
            .last_message_previews()
    }

    /// Reads every Thread of a Group, most recently active first.
    ///
    /// The SQL read pages through every Thread in bounded keyset batches and
    /// never truncates the result.
    pub async fn threads_for_group(&self, group: Id) -> Result<Vec<ThreadSnapshot>, StoreError> {
        self.threads_for_group_filtered(group, neha::surface::ArchiveFilter::Exclude)
            .await
    }

    /// Reads the Threads of a Group with the requested archive filter.
    pub async fn threads_for_group_filtered(
        &self,
        group: Id,
        archived: neha::surface::ArchiveFilter,
    ) -> Result<Vec<ThreadSnapshot>, StoreError> {
        self.threads_for_group_page(group, archived, None, None)
            .await
    }

    /// Reads one page of a Group's Threads, most recently active first.
    ///
    /// `before` is the `(last_activity_seq, thread id)` cursor of the last
    /// Thread the caller already holds; `limit` bounds the page. Both absent
    /// reads the whole directory, which is what a caller with no paging need
    /// still asks for.
    pub async fn threads_for_group_page(
        &self,
        group: Id,
        archived: neha::surface::ArchiveFilter,
        before: Option<(Seq, Id)>,
        limit: Option<usize>,
    ) -> Result<Vec<ThreadSnapshot>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Threads {
                group,
                archived,
                before,
                limit,
            })
            .await?
            .threads()
    }

    /// Reads the named Threads by ID in one batched projection query.
    pub async fn threads_by_ids(&self, ids: &[Id]) -> Result<Vec<ThreadSnapshot>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::ThreadsByIds { ids: ids.to_vec() })
            .await?
            .threads()
    }

    /// Reads up to `limit` newest Files in a Conversation (strictly before `before` when set),
    /// returned in chronological ascending `seq` order.
    pub async fn files_page(
        &self,
        chat: Id,
        before: Option<Seq>,
        limit: usize,
    ) -> Result<Vec<FileView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::FilesPage {
                chat,
                before,
                limit,
            })
            .await?
            .files()
    }

    /// Reads the earliest File in one Conversation matching `(sha256, name, media_type)`.
    pub async fn file_by_sha256(
        &self,
        chat: Id,
        sha256: String,
        name: String,
        media_type: String,
    ) -> Result<Option<FileView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::FileBySha256 {
                chat,
                sha256,
                name,
                media_type,
            })
            .await?
            .file()
    }
    /// Reads the unbound `blocked` Tasks of the named Groups in one projection snapshot.
    pub async fn blocked_tasks_for_groups(
        &self,
        groups: &[Id],
    ) -> Result<Vec<crate::state::TaskView>, StoreError> {
        if groups.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::Tasks {
                groups: groups.to_vec(),
                filter: read::TaskListFilter::BlockedUnbound,
                after_task: None,
                limit: None,
                archived: neha::surface::ArchiveFilter::Exclude,
                completed_since: None,
            })
            .await?
            .tasks_without_history()
    }

    /// Reads the Tasks of the named Groups in one projection snapshot.
    pub async fn tasks_for_groups(
        &self,
        groups: &[Id],
        ready_only: bool,
    ) -> Result<Vec<crate::state::TaskView>, StoreError> {
        let filter = if ready_only {
            read::TaskListFilter::ReadyUnbound
        } else {
            read::TaskListFilter::All
        };
        self.backend
            .projection_read(read::ReadRequest::Tasks {
                groups: groups.to_vec(),
                filter,
                after_task: None,
                limit: None,
                archived: neha::surface::ArchiveFilter::Exclude,
                completed_since: None,
            })
            .await?
            .tasks_without_history()
    }

    /// Reads the `claimed` and `in_progress` Tasks of the named Groups in one
    /// projection snapshot.
    pub async fn in_progress_tasks_for_groups(
        &self,
        groups: &[Id],
    ) -> Result<Vec<crate::state::TaskView>, StoreError> {
        if groups.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::Tasks {
                groups: groups.to_vec(),
                filter: read::TaskListFilter::InProgress,
                after_task: None,
                limit: None,
                archived: neha::surface::ArchiveFilter::Exclude,
                completed_since: None,
            })
            .await?
            .tasks_without_history()
    }

    /// Reads a keyset-bounded page of Tasks for the named Groups.
    pub async fn tasks_page(
        &self,
        groups: &[Id],
        after_task: Option<Id>,
        limit: Option<usize>,
    ) -> Result<Vec<crate::state::TaskView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Tasks {
                groups: groups.to_vec(),
                filter: read::TaskListFilter::All,
                after_task,
                limit,
                archived: neha::surface::ArchiveFilter::Exclude,
                completed_since: None,
            })
            .await?
            .tasks_without_history()
    }

    /// Reads a keyset-bounded page of Tasks for the named Groups with the
    /// requested archive filter.
    pub async fn tasks_page_filtered(
        &self,
        groups: &[Id],
        after_task: Option<Id>,
        limit: Option<usize>,
        archived: neha::surface::ArchiveFilter,
    ) -> Result<Vec<crate::state::TaskView>, StoreError> {
        self.tasks_page_filtered_since(groups, after_task, limit, archived, None)
            .await
    }

    /// Reads a keyset-bounded page of Tasks for the named Groups with the
    /// requested archive filter and an optional completion-time floor for
    /// completed Tasks.
    pub async fn tasks_page_filtered_since(
        &self,
        groups: &[Id],
        after_task: Option<Id>,
        limit: Option<usize>,
        archived: neha::surface::ArchiveFilter,
        completed_since: Option<neha::time::Timestamp>,
    ) -> Result<Vec<crate::state::TaskView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Tasks {
                groups: groups.to_vec(),
                filter: read::TaskListFilter::All,
                after_task,
                limit,
                archived,
                completed_since,
            })
            .await?
            .tasks_without_history()
    }

    /// Reads Pages by ID in a single batched query, sorted newest updated first.
    pub async fn pages_by_ids(
        &self,
        ids: &[Id],
        limit: Option<usize>,
    ) -> Result<Vec<neha::surface::PageView>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::PagesByIds {
                ids: ids.to_vec(),
                limit,
            })
            .await?
            .pages()
    }

    /// Reads Files by ID in one batched query, sorted newest record cursor
    /// first (`seq DESC, file_id DESC`).
    pub async fn files_by_ids(
        &self,
        ids: &[Id],
        limit: Option<usize>,
    ) -> Result<Vec<FileView>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::FilesByIds {
                ids: ids.to_vec(),
                limit,
            })
            .await?
            .files()
    }

    /// Reads one Task from its projection row.
    pub async fn task_by_id(&self, task: Id) -> Result<Option<crate::state::TaskView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Task { task })
            .await?
            .task()
    }

    /// Reads one Message from its projection row.
    pub async fn message_by_id(&self, message: Id) -> Result<Option<MessageView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Message { message })
            .await?
            .message()
    }

    /// Reads specific Messages by ID in one batched projection query.
    pub async fn messages_by_ids(&self, ids: &[Id]) -> Result<Vec<MessageView>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::MessagesByIds { ids: ids.to_vec() })
            .await?
            .messages()
    }

    /// Reads one terminal Run from its projection row.
    ///
    /// Active Runs must come from Hot state: the projection cannot represent
    /// their queue position or other process-local execution state.
    pub async fn run_by_id(&self, run: Id) -> Result<Option<RunView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Run { run })
            .await?
            .run()
    }

    /// Reads the latest top-level Run of one Thread, whatever its status.
    pub async fn latest_thread_run(
        &self,
        chat: Id,
        thread: Id,
    ) -> Result<Option<RunView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::LatestThreadRun { chat, thread })
            .await?
            .run()
    }

    /// Returns whether another top-level Run in the same Thread succeeded
    /// after `run` was queued or after its last recorded activity.
    pub async fn thread_has_newer_succeeded_run(
        &self,
        chat: Id,
        thread: Id,
        run: Id,
        seq: Seq,
        finished_at: Timestamp,
    ) -> Result<bool, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::ThreadHasNewerSucceededRun {
                chat,
                thread,
                run,
                seq,
                finished_at,
            })
            .await?
            .thread_has_newer_succeeded_run()
    }

    /// Reads only the identity, Thread anchor, and status used by Hot gates.
    pub async fn run_identity(&self, run: Id) -> Result<Option<read::RunIdentity>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RunIdentity { run })
            .await?
            .run_identity()
    }

    /// Reads only the acting User and usage total of one Run.
    pub async fn run_usage(&self, run: Id) -> Result<Option<read::RunUsageRead>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RunUsage { run })
            .await?
            .run_usage()
    }

    /// Reads one Run of any status with its projected actions and auxiliary
    /// history fields from one SQL snapshot.
    pub async fn run_snapshot(&self, run: Id) -> Result<Option<read::RunSnapshot>, StoreError> {
        Ok(self
            .backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::One(run)))
            .await?
            .runs()?
            .runs
            .pop())
    }

    /// Reads one Run of any status with only its most recent action rows.
    pub async fn run_trace(
        &self,
        run: Id,
        action_limit: usize,
    ) -> Result<Option<read::RunSnapshot>, StoreError> {
        Ok(self
            .backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::Trace {
                run,
                action_limit,
            }))
            .await?
            .runs()?
            .runs
            .pop())
    }

    /// Reads several Runs of any status with only their most recent action
    /// rows each, in one bounded read. Each Run comes from the summary columns
    /// only: `steps` and `plan` are empty.
    pub async fn run_traces(
        &self,
        runs: &[Id],
        action_limit: usize,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::Traces {
                runs: runs.to_vec(),
                action_limit,
            }))
            .await?
            .runs()
    }

    /// Reads the terminal page and active markers for one Run list scope.
    pub async fn run_page(
        &self,
        query: read::RunListQuery,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::List(query)))
            .await?
            .runs()
    }

    /// Reads the child Runs one trace header lists.
    pub async fn run_children(
        &self,
        parent: Id,
        acting: Id,
        chat: Id,
        limit: usize,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::Children(
                read::RunChildrenQuery {
                    parent,
                    acting,
                    chat,
                    limit,
                },
            )))
            .await?
            .runs()
    }

    /// Reads the named Runs needed to fill Message summaries in one batch.
    pub async fn runs_by_ids(&self, runs: &[Id]) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(read::RunReadRequest::Ids(
                runs.to_vec(),
            )))
            .await?
            .runs()
    }

    /// Reads every projected Run anchored to one Message for one
    /// `(chat, bot, acting)` scope, regardless of origin or status.
    pub async fn runs_for_anchor_message(
        &self,
        chat: Id,
        bot: Id,
        acting: Id,
        message: Id,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(
                read::RunReadRequest::AnchorMessage {
                    chat,
                    bot,
                    acting,
                    message,
                },
            ))
            .await?
            .runs()
    }

    /// Reads prior terminal User Runs in one Conversation/Thread for
    /// stopped-Run isolation and conditional failed-Run handoff.
    pub async fn conversation_user_runs(
        &self,
        query: read::ConversationUserRunsQuery,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(
                read::RunReadRequest::ConversationUserHistory(query),
            ))
            .await?
            .runs()
    }

    /// Reads prior terminal Runs in one Conversation/Thread for bounded
    /// tool-trace replay without loading the failed-Run handoff's action-tool
    /// summaries.
    pub async fn conversation_user_trace_runs(
        &self,
        query: read::ConversationUserRunsQuery,
    ) -> Result<read::RunSnapshotBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Runs(
                read::RunReadRequest::ConversationUserHistoryForTrace(query),
            ))
            .await?
            .runs()
    }

    /// Reads follow-up input Message IDs (Question answers and steer Messages)
    /// associated with the named Runs in `(min_seq, max_seq]`.
    pub async fn run_input_messages(
        &self,
        runs: Vec<Id>,
        min_seq: Seq,
        max_seq: Seq,
    ) -> Result<HashMap<Id, Vec<Id>>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::RunInputMessages {
                runs,
                min_seq,
                max_seq,
            })
            .await?
            .run_input_messages()
    }

    /// Reads Subagent history without scanning Hot Runs or Messages.
    pub async fn subagent_runs(
        &self,
        query: read::SubagentQuery,
    ) -> Result<read::SubagentBatch, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Subagents(query))
            .await?
            .subagents()
    }

    /// Aggregates every Bot's usage from projected Runs.
    pub async fn bot_usages(
        &self,
        now: neha::time::Timestamp,
    ) -> Result<HashMap<Id, BotUsage>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::BotUsages { bot: None, now })
            .await?
            .bot_usages()
    }

    /// Reads one Computer's folder reservations from the projection.
    ///
    /// An empty `folders` list reads every reserved folder on the Computer; a
    /// non-empty list reads only those lowercased folder names.
    pub async fn bot_workspace_dir_reservations(
        &self,
        computer: Id,
        folders: Vec<String>,
    ) -> Result<HashMap<String, Option<Id>>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::BotWorkspaceDirReservations { computer, folders })
            .await?
            .bot_workspace_dir_reservations()
    }

    /// Aggregates one Bot's usage from projected Runs.
    pub async fn bot_usage(
        &self,
        bot: Id,
        now: neha::time::Timestamp,
    ) -> Result<BotUsage, StoreError> {
        Ok(self
            .backend
            .projection_read(read::ReadRequest::BotUsages {
                bot: Some(bot),
                now,
            })
            .await?
            .bot_usages()?
            .remove(&bot)
            .unwrap_or_default())
    }

    /// Counts admitted Automation firings and unfired quiet checks in `(since, until]`,
    /// optionally excluding one Run ID (used when a quiet check transfers its slot).
    pub async fn automation_admissions_in_window(
        &self,
        since: neha::time::Timestamp,
        until: neha::time::Timestamp,
        excluded: Option<Id>,
    ) -> Result<u64, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::AutomationAdmissionsInWindow {
                since,
                until,
                excluded,
            })
            .await?
            .automation_admissions()
    }

    /// Reads one File's immutable projection row.
    pub async fn file_by_id(&self, file: Id) -> Result<Option<FileView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::File { file })
            .await?
            .file()
    }

    /// Reads one Run action's picture digest with the Run identity and cursor
    /// the route uses to choose between this snapshot and a later Hot read.
    pub async fn action_image(
        &self,
        run: Id,
        action: Id,
    ) -> Result<Option<read::ActionImageSnapshot>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::ActionImage { run, action })
            .await?
            .action_image()
    }

    /// Reads one Page's current projection row.
    pub async fn page_by_id(&self, page: Id) -> Result<Option<PageView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::Page { page })
            .await?
            .page()
    }

    /// Reads one Page's active public link, or `None` when it has none.
    ///
    /// The caller checks the Page's ownership before using the digest: the
    /// row itself names no reader.
    pub async fn page_public_link(
        &self,
        page: Id,
    ) -> Result<Option<read::PagePublicLinkRow>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PagePublicLink { page })
            .await?
            .page_public_link()
    }

    /// Reads every active public link of the Space, by Page identifier.
    pub async fn page_public_links(&self) -> Result<Vec<read::PagePublicLinkRow>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PagePublicLinks)
            .await?
            .page_public_links()
    }

    /// Reads one Bot's public template link, active or tombstoned.
    ///
    /// The caller checks the Bot's ownership before using the digest: the row
    /// itself names no reader.
    pub async fn bot_template_link(
        &self,
        bot: Id,
    ) -> Result<Option<read::BotTemplateLinkRow>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::BotTemplateLink { bot })
            .await?
            .bot_template_link()
    }

    /// Reads one User's pins in one Library scope, most recently pinned first,
    /// then by item kind and identifier.
    ///
    /// A pin outlives the item it names: the caller filters the keys against
    /// the Library items it can read right now.
    pub async fn library_pins(
        &self,
        user: Id,
        scope: Id,
    ) -> Result<Vec<neha::surface::LibraryPinKey>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::LibraryPins { user, scope })
            .await?
            .library_pins()
    }

    /// Reads one User's persisted Attention Digest watermark, if they ever
    /// marked the digest seen.
    pub async fn digest_watermark(&self, user: Id) -> Result<Option<DigestWatermark>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::DigestWatermark { user })
            .await?
            .digest_watermark()
    }

    /// Reads all persisted read watermark rows for `user`.
    pub async fn read_watermarks(&self, user: Id) -> Result<Vec<ReadWatermark>, StoreError> {
        self.read_watermarks_for(user, None).await
    }

    /// Reads the User baseline and the marks in the selected Conversation, or all of them.
    pub async fn read_watermarks_for(
        &self,
        user: Id,
        conversation: Option<Id>,
    ) -> Result<Vec<ReadWatermark>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::ReadWatermarks { user, conversation })
            .await?
            .read_watermarks()
    }

    /// Reads the persisted read watermark rows for the named `(conversation, thread)` pairs.
    pub async fn read_watermarks_for_threads(
        &self,
        user: Id,
        targets: Vec<(Id, Id)>,
    ) -> Result<Vec<ReadWatermark>, StoreError> {
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::ReadWatermarksForThreads { user, targets })
            .await?
            .read_watermarks()
    }

    /// Reads the latest visible non-self Message per Conversation.
    pub async fn latest_non_self_messages(
        &self,
        user: Id,
        chats: Vec<Id>,
        roots_only: bool,
    ) -> Result<std::collections::BTreeMap<Id, LatestNonSelfMessage>, StoreError> {
        if chats.is_empty() {
            return Ok(std::collections::BTreeMap::new());
        }
        self.backend
            .projection_read(read::ReadRequest::LatestNonSelfMessages {
                user,
                chats,
                roots_only,
            })
            .await?
            .latest_non_self_messages()
    }

    /// Checks unread root Messages in shared Groups for direct-relevance signals.
    pub async fn unread_root_signals(
        &self,
        user: Id,
        groups: Vec<(Id, Seq)>,
    ) -> Result<std::collections::BTreeMap<Id, UnreadRootSignal>, StoreError> {
        if groups.is_empty() {
            return Ok(std::collections::BTreeMap::new());
        }
        self.backend
            .projection_read(read::ReadRequest::UnreadRootSignals { user, groups })
            .await?
            .unread_root_signals()
    }

    /// Reads bounded recently active Threads per Group/Board above `after_seq`.
    pub async fn recent_active_threads(
        &self,
        groups: Vec<Id>,
        after_seq: Seq,
        limit_per_group: usize,
    ) -> Result<std::collections::BTreeMap<Id, Vec<ThreadSnapshot>>, StoreError> {
        if groups.is_empty() || limit_per_group == 0 {
            return Ok(std::collections::BTreeMap::new());
        }
        self.backend
            .projection_read(read::ReadRequest::RecentActiveThreads {
                groups,
                after_seq,
                limit_per_group,
            })
            .await?
            .recent_active_threads()
    }

    /// Checks unread Thread Messages for non-self visibility and direct-relevance signals.
    pub async fn unread_thread_signals(
        &self,
        user: Id,
        targets: Vec<(Id, Id, Seq)>,
    ) -> Result<std::collections::BTreeMap<(Id, Id), UnreadThreadSignal>, StoreError> {
        if targets.is_empty() {
            return Ok(std::collections::BTreeMap::new());
        }
        self.backend
            .projection_read(read::ReadRequest::UnreadThreadSignals { user, targets })
            .await?
            .unread_thread_signals()
    }

    /// Reads the bounded set of Threads in `groups` that `user` participates in
    /// (as root author, reply participant, or owner of a bound Task).
    pub async fn participated_threads(
        &self,
        user: Id,
        groups: Vec<Id>,
        limit: usize,
    ) -> Result<ParticipatedThreadsResult, StoreError> {
        if groups.is_empty() {
            return Ok(ParticipatedThreadsResult {
                threads: std::collections::BTreeMap::new(),
                complete: true,
            });
        }
        if limit == 0 {
            return Ok(ParticipatedThreadsResult {
                threads: std::collections::BTreeMap::new(),
                complete: false,
            });
        }
        self.backend
            .projection_read(read::ReadRequest::ParticipatedThreads {
                user,
                groups,
                limit,
            })
            .await?
            .participated_threads()
    }

    /// Reads up to `limit` Pages whose title holds `needle_folded`,
    /// case-insensitively, newest update first (`updated DESC, page_id ASC`).
    ///
    /// `chat` narrows the read to one Conversation and `bot` narrows the read
    /// to one authoring Bot. The caller applies the search fold and the Page
    /// ACL to every row before showing it.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn search_pages(
        &self,
        needle_folded: &str,
        chat: Option<Id>,
        bot: Option<Id>,
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        limit: usize,
    ) -> Result<Vec<PageView>, StoreError> {
        self.search_pages_after(needle_folded, chat, bot, since, until, None, limit)
            .await
    }

    /// Reads up to `limit` Pages after `after` in the Page search order
    /// (`updated DESC, page_id ASC`).
    ///
    /// `after` is the `(updated, page_id)` of the previous page's last row, so
    /// a caller can walk every matching row without gaps or duplicates. The
    /// cursor comparison matches the read's ordering in both store backends.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_pages_after(
        &self,
        needle_folded: &str,
        chat: Option<Id>,
        bot: Option<Id>,
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        after: Option<(neha::time::Timestamp, Id)>,
        limit: usize,
    ) -> Result<Vec<PageView>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.backend
            .projection_read(read::ReadRequest::SearchPages {
                needle_folded: needle_folded.to_owned(),
                chat,
                bot,
                since,
                until,
                after,
                limit,
            })
            .await?
            .pages()
    }

    /// Reads a Bot's Pages and delivered Files in their established order.
    pub async fn page_library(&self, bot: Id) -> Result<PageLibraryRows, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::PageLibrary { bot })
            .await?
            .page_library()
    }

    /// Searches Message projections inside the caller-authorized Conversations.
    ///
    /// `query` is the shared case-folded needle.
    /// `limit` includes the extra candidate used to report that older matches
    /// exist. The caller rechecks the current Hot ACL and resource presence.
    pub async fn search_messages(
        &self,
        query: &str,
        chats: &[Id],
        files_only: bool,
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        limit: usize,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.search_messages_before(query, chats, files_only, since, until, None, limit)
            .await
    }

    /// Searches Message projections inside the caller-authorized Conversations,
    /// reading only matches strictly older than `before` in `(seq, id)` order.
    ///
    /// `query` is the shared case-folded needle.
    /// `limit` includes the extra candidate used to report that older matches
    /// exist. The caller rechecks the current Hot ACL and resource presence.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_messages_before(
        &self,
        query: &str,
        chats: &[Id],
        files_only: bool,
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        before: Option<(Seq, Id)>,
        limit: usize,
    ) -> Result<Vec<MessageView>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::SearchMessages(read::MessageSearch {
                query: query.to_owned(),
                chats: chats.to_vec(),
                files_only,
                since,
                until,
                before,
                limit,
            }))
            .await?
            .search_messages()
    }

    /// Searches File projections and resolves each File's first carrier Message.
    ///
    /// `query` is the shared case-folded needle.
    /// `limit` includes the extra candidate used to report that older matches
    /// exist. The caller rechecks the current Hot ACL and resource presence.
    pub async fn search_files(
        &self,
        query: &str,
        chats: &[Id],
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        limit: usize,
    ) -> Result<Vec<FileSearchMatch>, StoreError> {
        self.search_files_before(query, chats, since, until, None, limit)
            .await
    }

    /// Searches File projections and resolves each File's first carrier
    /// Message, reading only matches strictly older than `before` in
    /// `(seq, id)` order.
    ///
    /// `query` is the shared case-folded needle.
    /// `limit` includes the extra candidate used to report that older matches
    /// exist. The caller rechecks the current Hot ACL and resource presence.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_files_before(
        &self,
        query: &str,
        chats: &[Id],
        since: Option<neha::time::Timestamp>,
        until: Option<neha::time::Timestamp>,
        before: Option<(Seq, Id)>,
        limit: usize,
    ) -> Result<Vec<FileSearchMatch>, StoreError> {
        self.backend
            .projection_read(read::ReadRequest::SearchFiles(read::FileSearch {
                query: query.to_owned(),
                chats: chats.to_vec(),
                since,
                until,
                before,
                limit,
            }))
            .await?
            .search_files()
    }

    /// Wraps a read backend in the cloneable reader handle.
    #[must_use]
    pub fn from_backend(backend: Arc<dyn ReadBackend>) -> Self {
        Self { backend }
    }
}
