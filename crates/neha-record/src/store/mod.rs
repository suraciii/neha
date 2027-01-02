//! The Record storage seam and its backend-neutral contracts.
//!
//! The SQL backends live outside the domain crate; this module owns the
//! backend traits, the request/result DTOs, and the cloneable reader.

mod reader;
mod routing;
mod write;

pub mod append_rules;
pub mod archive;
pub mod background;
pub mod deferred_wake;
pub mod p2p;
pub mod projected;
pub mod read;
pub mod rows;

pub use p2p::{P2pPeer, P2pPeerKind};
pub use projected::{CommitReactor, EventPublisher, ProjectedStore};
pub use read::{
    BotTemplateLinkRow, DigestWatermark, FileSearchMatch, LatestNonSelfMessage, PageLibraryRows,
    PagePublicLinkRow, ParticipatedThreadsResult, ReadWatermark, ThreadSnapshot, UnreadRootSignal,
    UnreadThreadSignal,
};

pub use crate::state::Projection;
pub use crate::store_error::StoreError;
pub use reader::StoreReader;
pub use routing::{
    ApprovalRouting, EventPage, PageRouting, RawEvent, RawEventPage, Routing, RoutingIds,
    RunRouting, TaskCreatedOrigin, TaskRouting, VaultRequestRouting,
};
pub use write::{
    AppendPlanner, AppendRequest, AppendResult, CommandRecord, Confirmation, ContinuationWrite,
    DeferredWakeClaim, InboundClaim, MAX_LIBRARY_PINS_PER_SCOPE, MAX_REASONING_BYTES,
    MAX_REASONING_PREVIEW_CHARS, MemberQuotaWrite, PlannedAppend, PruneEventsReport,
    QuotaPolicyWrite, ReasoningRow, ReasoningSummary, ReasoningWrite, RunMetadataWrite,
    SecretWrite, StoredChannelConnection, StoredChannelDeliveredCard, StoredChannelMissedNotice,
    StoredPushSubscription, StoredReasoning, StoredRunMetadata, StoredVaultValue, ThreadReadClear,
    VaultValueWrite, WakeupBaseProvider, WakeupContext, thinking_level_from_text,
    thinking_level_to_text,
};

use std::collections::HashMap;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::seq::Seq;

use crate::config::WorkspaceArchivePolicy;
use crate::projection::ProjectionMetadata;
use crate::state::cold_read;
use archive::WorkspaceArchiveRow;
use background::{BackgroundProcessRow, BackgroundProcessSummary};
use deferred_wake::DeferredWakeRow;
use rows::{
    BotCostTotals, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy,
    UsageRecordRow,
};

pub trait ReadBackend: Send + Sync {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>>;

    /// Sums the distinct File bytes retained by this Space.
    ///
    /// Repeated records of one SHA-256 count once, at that digest's greatest
    /// recorded size. An empty File table returns zero.
    fn total_file_bytes(&self) -> BoxFuture<'_, Result<u64, StoreError>>;

    /// Reads only the projection rows needed to route one record page.
    fn routing_for<'a>(&'a self, ids: &'a RoutingIds)
    -> BoxFuture<'a, Result<Routing, StoreError>>;

    /// Returns the origin facts recorded for a Task.
    ///
    /// SQLite reads the Task row directly. A pre-schema-77 PostgreSQL writer
    /// keeps the creating event authoritative while a mixed-version rollout
    /// still admits it.
    fn task_created_origin(
        &self,
        _task: Id,
    ) -> BoxFuture<'_, Result<Option<TaskCreatedOrigin>, StoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns the UI locale recorded on the most recent Run for `(chat, acting)`
    /// that named one, if any.
    fn last_run_locale(
        &self,
        _chat: Id,
        _acting: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// Reads one typed projection snapshot from the SQL read pool.
    fn projection_read(
        &self,
        _request: read::ReadRequest,
    ) -> BoxFuture<'_, Result<read::ReadResponse, StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record reader does not support projection reads".to_owned(),
            ))
        })
    }

    /// Reads the Files one commit batch may point-read from one projection
    /// snapshot and reports the snapshot's cursor. A snapshot that cannot
    /// prove a requested `(file, chat)` attachment fails closed rather than
    /// reading it as absent.
    fn read_cold(
        &self,
        _request: cold_read::ColdReadRequest,
    ) -> BoxFuture<'_, Result<cold_read::ColdReadBatch, cold_read::ColdReadError>> {
        Box::pin(async { Err(cold_read::ColdReadError::Unsupported) })
    }
}

/// The background-process port: process records the Space owns.
pub trait ProcessStore: Send + Sync {
    /// Inserts or replaces one background process.
    fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Returns one background process, when this Space records it.
    fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<Option<BackgroundProcessRow>, StoreError>>;

    /// Returns every background process one owner holds in one Bot.
    fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;

    /// Returns every background process one Bot started.
    fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;

    /// Returns every background process one Computer holds.
    fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;

    /// Returns every background process in one Conversation without loading
    /// `conversation_snapshot` payloads.
    fn background_processes_for_chat(
        &self,
        chat: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;

    /// Returns every background process in any of `chats` without loading
    /// `conversation_snapshot` payloads, in one batched query.
    fn background_processes_for_chats(
        &self,
        chats: &[Id],
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;

    /// Returns every background process one acting User started without
    /// loading `conversation_snapshot` payloads.
    fn background_processes_for_acting_user(
        &self,
        acting_user: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;

    /// Returns every background process this Space records.
    fn background_processes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;

    /// Returns every background process this Space records without loading
    /// `conversation_snapshot` JSON payloads, reporting only whether each row
    /// carries a stored snapshot.
    fn background_processes_all_summaries(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessSummary>, StoreError>>;

    /// Returns the bounded list window one `background_process_list` call
    /// sends: every running process plus the newest `ended_limit` ended
    /// processes that match the query's filters and the caller's visibility
    /// predicate.
    ///
    /// The visibility predicate is the acting User's own rows plus the rows on
    /// `resource_computers` (the Computers the caller owns, whose other Users'
    /// rows the caller reads as resource lines). A Chat- or Thread-scoped list
    /// passes an empty `resource_computers` because it shows only the caller's
    /// own rows; another member's newer ended rows then never crowd out the
    /// caller's window. A `before` cursor pages older ended rows.
    fn background_processes_list_window(
        &self,
        query: background::BackgroundProcessListQuery,
    ) -> BoxFuture<'_, Result<background::BackgroundProcessListWindow, StoreError>>;

    /// Returns the recent recorded turns of one coding-agent session inside
    /// one permission domain, oldest first.
    ///
    /// The domain is the Computer, the acting User, the Conversation, the Bot,
    /// and the Thread: a turn recorded under another User, Conversation, Bot,
    /// or Thread never joins the stitch, even when the agent's session id is
    /// identical, and a `None` Thread matches only rows without one. Only rows
    /// that already carry a scrubbed conversation snapshot answer, and at most
    /// `limit` of the newest turns are returned.
    #[allow(clippy::too_many_arguments)]
    fn background_processes_for_conversation(
        &self,
        computer: Id,
        acting_user_id: Id,
        chat_id: Id,
        bot_id: Id,
        thread_id: Option<Id>,
        agent_tool: String,
        agent_session_id: String,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>>;

    /// Records one coding conversation captured for a background process.
    ///
    /// A `None` session id or snapshot keeps the value already recorded, so a
    /// later no-op capture never erases an earlier answer; a row that no longer
    /// exists is a silent no-op.
    fn set_background_conversation(
        &self,
        computer: Id,
        session: String,
        agent_session_id: Option<String>,
        snapshot: Option<String>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Records that one background process exited.
    fn mark_background_process_exited(
        &self,
        computer: Id,
        session: String,
        exit_code: Option<i32>,
        exited_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Monotonically marks one background process as externally tainted after
    /// an externally tainted Run writes to it (`process_write`).
    fn mark_background_process_externally_tainted(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Replaces one background process's armed silence watch.
    fn update_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: Option<u64>,
        watch_idle_secs: Option<u32>,
        watch_max_secs: Option<u32>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Increments one process's automatic-wake count and returns the new value.
    fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<u32, StoreError>>;

    /// Clears one armed silence watch when it is still `watch_id`, and
    /// returns how many rows changed.
    fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;

    /// Clears the automatic-wake budget of every running process one owner
    /// holds, and returns how many rows changed.
    fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;

    /// Removes one background process.
    fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>>;
}

/// The external-channel port: connections, inbound receipts, delivered cards,
/// approval tags, and persisted UI locales.
pub trait ChannelStore: Send + Sync {
    /// Returns every external channel connection of this Space.
    fn channel_connections(
        &self,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>>;

    /// Returns one external channel connection.
    #[allow(dead_code)]
    // Read by the Store contract tests; runtime paths patch single fields.
    fn channel_connection(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>>;

    /// Inserts or replaces one external channel connection.
    // Used by the Store contract tests; runtime paths use the atomic forms.
    #[allow(dead_code)]
    fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Removes one external channel connection.
    // Used by the Store contract tests; runtime paths use the atomic forms.
    #[allow(dead_code)]
    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Claims the poller lease for one connection.
    ///
    /// The PostgreSQL adapter decides expiry with the database clock; a
    /// single-process SQLite Space claims its own rows.
    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        generation: i64,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;

    /// Releases one connection's poller lease while this Pod still owns it.
    fn release_channel_poll<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        generation: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;

    /// Writes one connection's poll cursor only while its token generation is current.
    fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Resumes one connection only when its pause has expired.
    fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Writes one connection's status only while its token generation is current.
    fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Writes or clears `last_error` for an active connection of `generation`
    /// while `pod_id` still owns its poller lease, without altering its status
    /// or poller lease.
    fn update_channel_last_error(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        last_error: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Changes one connection's target and/or sync mode without touching poll
    /// state.
    fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Records one inbound message's reply context without touching the cursor.
    fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Reports whether one external message was already routed.
    fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Stores one connection and its sealed token in one transaction.
    fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Removes one connection, its origins, markers, and sealed token together.
    fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Returns the persisted short tag of one Approval.
    fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>>;

    /// Persists one Approval's final short tag; an existing row wins.
    fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Resolves one persisted short tag to its Approval.
    fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> BoxFuture<'_, Result<Option<Id>, StoreError>>;

    /// Claims one external message for delivery.
    ///
    /// A receipt left `inflight` for at least three minutes before
    /// `created_at` is stale and is taken over, refreshing its `created_at`
    /// and answering [`InboundClaim::Claimed`]. An unexpired `inflight`
    /// receipt answers [`InboundClaim::InflightPending`]. A `routed` or
    /// `dropped` receipt is never replaced and answers
    /// [`InboundClaim::Finalized`], so a completed delivery stays deduplicated
    /// while a poller that died before finalizing its claim does not lose the
    /// message.
    fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<InboundClaim, StoreError>>;

    /// Records that one external message was routed.
    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Forgets one routed-message receipt so a failed delivery retries.
    fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Removes the routed-message records of one connection.
    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Returns the connection that started one Run, when a channel did.
    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>>;

    /// Records the connection that started one Run, idempotently.
    fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Removes every Run origin of one connection.
    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>>;

    /// Removes the Run origin of one terminal Run.
    fn delete_channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Removes every connection of one User and returns their identifiers.
    fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>>;

    /// Upserts delivered waiting cards for one or more connections.
    fn save_channel_delivered_cards(
        &self,
        cards: Vec<StoredChannelDeliveredCard>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Lists persisted delivered waiting cards for one connection, newest first.
    fn channel_delivered_cards_for_connection(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>>;

    /// Lists persisted delivered cards across connections matching one `(card_kind, card_id)`.
    fn channel_delivered_cards_for_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>>;

    /// Deletes every persisted delivered-card row matching `(card_kind, card_id)`.
    fn delete_channel_delivered_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Deletes one persisted delivered-card row for one connection.
    fn delete_channel_delivered_card_for_connection(
        &self,
        connection: Id,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Appends one missed WeChat notice, pruning oldest rows past `max_per_connection`.
    fn append_channel_missed_notice(
        &self,
        notice: StoredChannelMissedNotice,
        max_per_connection: usize,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Reads all missed notices for one connection (oldest first) without
    /// removing them, so a failed digest send can retry on the next inbound
    /// message.
    fn channel_missed_notices(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelMissedNotice>, StoreError>>;

    /// Removes the named missed notices of one connection after a successful
    /// digest send.
    fn delete_channel_missed_notices(
        &self,
        connection: Id,
        ids: Vec<Id>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Deletes inbound-message receipts older than `ttl_days` before `now`.
    fn prune_expired_channel_inbound(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;

    /// Reads one User's persisted UI locale (`en-US` / `zh-CN`), if synced.
    fn user_locale(&self, user: Id) -> BoxFuture<'_, Result<Option<String>, StoreError>>;

    /// Persists one User's UI locale (`en-US` / `zh-CN`).
    fn set_user_locale(
        &self,
        user: Id,
        locale: String,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Removes one User's persisted UI locale (called on member leave).
    fn delete_user_locale(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>>;
}

/// The usage ledger port: billing rows, aggregation, quotas, and deployment
/// sync markers.
pub trait UsageLedger: Send + Sync {
    fn record_usage(&self, row: UsageRecordRow) -> BoxFuture<'_, Result<(), StoreError>>;

    fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>>;

    /// Aggregates the filtered `usage_summary` ledgers directly in SQL.
    fn usage_summary_aggregates(
        &self,
        query: crate::billing::UsageSummaryQuery,
    ) -> BoxFuture<'_, Result<crate::billing::UsageSummaryAggregates, StoreError>>;

    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
        include_compute: bool,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;

    fn all_members_month_space_spend(
        &self,
        month_key: String,
        include_compute: bool,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>>;

    fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> BoxFuture<'_, Result<HashMap<Id, crate::billing::MemberComputeTotals>, StoreError>>;

    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>>;

    fn bot_usage_costs(
        &self,
        acting_user: Id,
        bot: Option<Id>,
        now_micros: i64,
    ) -> BoxFuture<'_, Result<HashMap<Id, BotCostTotals>, StoreError>>;

    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>>;

    fn set_quota_policy(
        &self,
        _policy: StoredQuotaPolicy,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record backend does not support quota policy updates".to_owned(),
            ))
        })
    }

    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        actor: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>>;

    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>>;

    fn set_member_quota(&self, _quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record backend does not support member quota updates".to_owned(),
            ))
        })
    }

    fn delete_member_quota(&self, _user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record backend does not support member quota updates".to_owned(),
            ))
        })
    }

    fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        actor: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>>;

    fn unsynced_deployment_usage(&self) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>>;

    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>>;

    fn unsynced_deployment_spend_micro_usd(
        &self,
        user: Option<Id>,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;

    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>>;

    fn record_compute_usage(
        &self,
        row: ComputeUsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>>;

    fn unsynced_compute_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>>;

    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>>;
}

/// The Workspace archive port: archive policy, lifecycle ledger, and the
/// wakeup index bound to the live projection.
pub trait ArchiveStore: Send + Sync {
    /// Installs the Workspace archive idle-days and always-on policy.
    ///
    /// The default policy disables archiving (`idle_days == 0`), so a backend
    /// that never receives a policy behaves exactly like the previous build.
    fn set_workspace_archive_policy(&self, policy: WorkspaceArchivePolicy);

    /// Returns the installed Workspace archive policy.
    fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy;

    /// Inserts or replaces one Workspace archive row.
    fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Returns one Hosted Computer's archive row, when this Space records one.
    fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>>;

    /// Returns every Workspace archive row this Space records.
    fn computer_workspace_archives(
        &self,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceArchiveRow>, StoreError>>;

    /// Records a wake or activity of one Hosted Computer.
    fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Records that the last Bot was removed from one Hosted Computer.
    fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Clears `unassigned_since` when a Bot is assigned to one Computer.
    fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Atomically refreshes only one existing row's activity time.
    fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Atomically starts archiving one active Workspace and returns the new
    /// archive generation. Any pending multipart upload recorded for the
    /// previous generation is cleared with the generation's object metadata.
    fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: String,
    ) -> BoxFuture<'_, Result<Option<i64>, StoreError>>;

    /// Persists the in-flight S3 multipart upload for one pending archive
    /// attempt, only while that attempt is still the row's own.
    ///
    /// This is an install-once compare-and-set: it updates only a row that is
    /// `archiving` at the given generation with the same pending `object_key`
    /// and no recorded upload yet. `false` means the row moved on, the pending
    /// key differs, or another writer already recorded an upload, so the caller
    /// must not overwrite a later attempt's upload id. The upload id is cleared
    /// when the attempt completes or fails, and when a new generation begins.
    fn set_workspace_archive_upload<'a>(
        &'a self,
        computer: Id,
        generation: i64,
        object_key: &'a str,
        upload_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;

    /// Defers one active Workspace's archive clock to `now`.
    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Records a verified archive object and moves `archiving -> archived`,
    /// clearing any recorded multipart upload id.
    fn complete_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        object_key: String,
        sha256: String,
        bytes: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Rolls a failed archive attempt back from `archiving -> active`,
    /// clearing any recorded multipart upload id.
    fn fail_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Moves one verified archived Workspace into `restoring`.
    fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Completes a restore: `restoring -> active`, awake now, clearing the
    /// archive object metadata and any recorded multipart upload id.
    fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Rolls a failed restore back to `archived`, optionally advancing the
    /// restore generation, and returns the updated row.
    fn fail_workspace_restore(
        &self,
        computer: Id,
        bump_generation: bool,
        now: i64,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>>;

    /// Removes one Computer's archive row.
    fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Atomically removes one Computer's archive row, settles one command,
    /// and refreshes the wakeup index.
    fn settle_archived_reset(
        &self,
        computer: Id,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Returns the earliest archive deadline across this Space's active and
    /// in-flight archive rows.
    ///
    /// Active rows contribute only while the policy is enabled; `archiving`
    /// and `restoring` rows always return a resume deadline about 60 seconds
    /// from now, even when archiving is disabled or always-on blocks new
    /// archives, so an in-flight transfer is never abandoned.
    fn earliest_archive_due_at(
        &self,
    ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>>;

    /// Attaches or clears the live projection context used to refresh the
    /// wakeup index after a Workspace archive ledger mutation.
    fn set_wakeup_context(&self, _context: Option<WakeupContext>) {}

    /// Recomputes `space_next_wakeups` from the live projection base and the
    /// archive ledger through the one authoritative wakeup calculation.
    ///
    /// Both the archive gate and the archive policy must be enabled; active
    /// and in-flight rows then merge through the same authoritative
    /// calculation. `ProjectedStore::open` calls this once to recover a
    /// deadline written offline while the target was pre-contract or archiving
    /// was disabled. With the policy off it is a no-op, keeping the default
    /// deployment free of extra startup writes.
    fn refresh_wakeup(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async { Ok(()) })
    }
}

/// The deferred-wake port: per-Conversation/Thread one-shot self-wakes the
/// Space owns.
pub trait DeferredWakeStore: Send + Sync {
    /// Inserts or replaces the single deferred wake slot for
    /// `(row.bot_id, row.chat_id, row.thread_id)`.
    fn upsert_deferred_wake(&self, row: DeferredWakeRow) -> BoxFuture<'_, Result<(), StoreError>> {
        let _ = row;
        Box::pin(async { Ok(()) })
    }

    /// Reads one slot by `(bot, chat, thread)`.
    fn deferred_wake(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
    ) -> BoxFuture<'_, Result<Option<DeferredWakeRow>, StoreError>> {
        let _ = (bot, chat, thread);
        Box::pin(async { Ok(None) })
    }

    /// Lists all `Pending` deferred wakes in one `(chat, thread)` scope.
    fn pending_deferred_wakes_for_scope(
        &self,
        chat: Id,
        thread: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<DeferredWakeRow>, StoreError>> {
        let _ = (chat, thread);
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Lists all `Pending` deferred wakes across a Conversation (any Thread).
    fn pending_deferred_wakes_for_chat(
        &self,
        chat: Id,
    ) -> BoxFuture<'_, Result<Vec<DeferredWakeRow>, StoreError>> {
        let _ = chat;
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Lists all `Pending` deferred wakes across the Space.
    fn pending_deferred_wakes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<DeferredWakeRow>, StoreError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Lists all `Pending` deferred wakes across the Space whose `due_at <= now`.
    fn due_deferred_wakes(
        &self,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<DeferredWakeRow>, StoreError>> {
        let _ = now;
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Returns the earliest `due_at` of any `Pending` deferred wake in this Space.
    fn earliest_deferred_wake_due_at(
        &self,
    ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>> {
        Box::pin(async { Ok(None) })
    }

    /// Returns the earliest `due_at` strictly after `after` of any `Pending`
    /// deferred wake in this Space.
    fn earliest_deferred_wake_due_after(
        &self,
        after: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>> {
        let _ = after;
        Box::pin(async { Ok(None) })
    }

    /// Atomically transitions one `Pending` slot whose `due_at <= now` to
    /// `Fired`, clears `due_at`, and increments `consecutive_wakes`. Returns
    /// the updated row when this call claimed the firing, or `None` if another
    /// caller already fired, cancelled, or rescheduled it.
    fn claim_due_deferred_wake(
        &self,
        bot: Id,
        chat: Id,
        thread: Option<Id>,
        expected_due_at: neha::time::Timestamp,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Option<DeferredWakeRow>, StoreError>> {
        let _ = (bot, chat, thread, expected_due_at, now);
        Box::pin(async { Ok(None) })
    }

    /// Cancels `Pending` deferred wakes in `(chat, thread)` (optionally
    /// narrowed to one Bot and/or excluding wakes scheduled by
    /// `exclude_origin_run`), keeping `consecutive_wakes` if non-zero. Returns
    /// how many pending wakes were cancelled.
    fn cancel_pending_deferred_wakes(
        &self,
        chat: Id,
        thread: Option<Id>,
        bot: Option<Id>,
        exclude_origin_run: Option<Id>,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        let _ = (chat, thread, bot, exclude_origin_run, now);
        Box::pin(async { Ok(0) })
    }

    /// Deletes all deferred wake rows (both pending and wake-budget counters)
    /// for `(chat, thread)` — called when a human sends a Message or a Task
    /// settles. Returns how many rows were removed.
    fn reset_deferred_wakes_for_scope(
        &self,
        chat: Id,
        thread: Option<Id>,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        let _ = (chat, thread);
        Box::pin(async { Ok(0) })
    }

    /// Deletes every deferred wake row belonging to a Conversation (e.g., on
    /// Group/Board archive or deletion).
    fn delete_deferred_wakes_for_chat(&self, chat: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        let _ = chat;
        Box::pin(async { Ok(0) })
    }

    /// Deletes every deferred wake row belonging to a Bot.
    fn delete_deferred_wakes_for_bot(&self, bot: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        let _ = bot;
        Box::pin(async { Ok(0) })
    }

    /// Deletes every deferred wake row belonging to a removed User.
    fn delete_deferred_wakes_for_user(&self, user: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        let _ = user;
        Box::pin(async { Ok(0) })
    }

    /// Returns whether any `Pending` deferred wake exists anywhere in the Space.
    fn has_pending_deferred_wakes(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(self.earliest_deferred_wake_due_at().await?.is_some()) })
    }

    /// Returns whether a `Pending` deferred wake originated from `automation_id`.
    fn has_pending_deferred_wake_for_automation(
        &self,
        automation_id: Id,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        let _ = automation_id;
        Box::pin(async { Ok(false) })
    }
}

/// The core Record port: events, reads, secrets, commands, and lifecycle.
pub trait RecordBackend:
    ReadBackend
    + ProcessStore
    + DeferredWakeStore
    + ChannelStore
    + UsageLedger
    + ArchiveStore
    + Send
    + Sync
{
    fn reader(&self) -> StoreReader;

    fn space_scope(&self) -> &str;

    /// Returns the schema version this build understands.
    fn build_schema_version(&self) -> i64 {
        crate::projection::MAX_AUTHORITY_KIND_VERSION
    }

    /// Returns whether every reader understands schema 79 Workspace archive
    /// multipart uploads.
    ///
    /// A multipart archive persists its S3 upload id on the archive row, so it
    /// may start only once `min_reader_version` reaches
    /// [`neha::schema::WORKSPACE_ARCHIVE_MULTIPART_SCHEMA_VERSION`]. PostgreSQL
    /// keeps the gate behind `migrate-schema --contract`, while SQLite migrates
    /// synchronously on open and always allows it. An N-1 writer that never
    /// names the column would otherwise settle the archive row and leave a
    /// pending multipart upload behind.
    fn workspace_archive_multipart_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(true) })
    }

    /// Whether every reader understands schema 80 Space concurrency-limit
    /// writes (`min_reader_version >= 80`).
    fn space_limits_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(true) })
    }

    /// Whether every reader understands schema 81 Task status honesty writes
    /// (`min_reader_version >= 81`): `TaskStateChanged.source`,
    /// `TaskState::InProgress`, and an unbound `Blocked`.
    fn task_status_honesty_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(true) })
    }

    /// Whether every reader understands schema 85 paused Task and User Stop
    /// writes (`min_reader_version >= 85`): `RunFinished.stop_cause` and
    /// `TaskState::Paused`.
    fn paused_task_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(true) })
    }

    /// Whether every reader understands schema 86 per-member MCP OAuth client
    /// overrides (`min_reader_version >= 86`).
    ///
    /// `McpOAuthClientSet` and `McpOAuthClientCleared` carry
    /// `#[serde(deny_unknown_fields)]`, so a schema 85 reader cannot decode an
    /// event that names `user`. PostgreSQL waits for `migrate-schema --contract`;
    /// SQLite migrates synchronously on open and always allows them.
    fn mcp_user_oauth_clients_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(true) })
    }

    /// Whether every reader understands schema 82 Local Computer application
    /// policy writes (`min_reader_version >= 82`).
    ///
    /// A schema 81 reader treats `ComputerAppGrantSet`,
    /// `ComputerAppGrantRevoked`, and `ComputerAppForegroundPolicySet` as
    /// `UpgradeRequired`, so PostgreSQL waits for `migrate-schema --contract`;
    /// SQLite migrates synchronously on open and always allows them.
    fn computer_app_policy_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(true) })
    }

    /// Whether every reader understands schema 84 Thread archive writes
    /// (`min_reader_version >= 83`).
    ///
    /// A schema 83 reader treats `ThreadArchived` as `UpgradeRequired`, so
    /// PostgreSQL waits for `migrate-schema --contract`; SQLite migrates
    /// synchronously on open and always allows it.
    fn thread_archive_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        Box::pin(async { Ok(true) })
    }

    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Replaces one sealed secret only while it still holds `expected`.
    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>>;

    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>>;

    fn secrets_for<'a>(
        &'a self,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Vec<u8>>, StoreError>>;

    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>>;

    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>>;

    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>>;

    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>>;

    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>>;

    fn delete_secrets(&self, _prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record backend does not support bulk secret deletion".to_owned(),
            ))
        })
    }

    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>>;

    fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    #[cfg(any(test, feature = "test-support"))]
    fn append(&self, _request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>> {
        Box::pin(async {
            Err(StoreError::Corrupt(
                "this record backend does not support unplanned raw appends".to_owned(),
            ))
        })
    }

    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>>;

    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>>;

    /// Reads one named outbound follower's persisted Record cursor from the
    /// Space's `meta` key-value table, or `None` when it has never persisted
    /// one.
    fn follower_cursor<'a>(
        &'a self,
        name: &'a str,
    ) -> BoxFuture<'a, Result<Option<Seq>, StoreError>>;

    /// Persists one named outbound follower's Record cursor in the Space's
    /// `meta` key-value table. The stored cursor never moves backwards.
    fn set_follower_cursor<'a>(
        &'a self,
        name: &'a str,
        seq: Seq,
    ) -> BoxFuture<'a, Result<(), StoreError>>;

    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>>;

    /// Advances `meta.floor_seq` (when eligible) and prunes physical `events`
    /// rows `<= floor_seq` in bounded 5,000-row transactions.
    fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<PruneEventsReport, StoreError>>;

    /// Prunes settled `commands` idempotency receipts older than `ttl_days` in
    /// bounded 5,000-row transactions, preserving in-flight/unsettled rows and
    /// active Run receipts.
    fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>>;

    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>>;

    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>>;

    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>>;

    fn record_command_result(
        &self,
        command: Id,
        fingerprint: String,
        actor: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Pins or unpins one File or Page in a User's Library scope without
    /// appending events.
    ///
    /// Returns `false` only when pinning a new item would push the User past
    /// the per-scope pin limit; unpinning and re-pinning an existing key always
    /// return `true`. The write is transaction-atomic on the backend.
    fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<bool, StoreError>>;

    /// Records a User's Attention Digest watermark without appending events.
    ///
    /// The watermark never moves backwards: a stale cursor or an older wall
    /// time keeps the stored value. Returns the watermark now held.
    fn set_digest_watermark(
        &self,
        user: Id,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<DigestWatermark, StoreError>>;

    /// Initializes a User's cold-start read baseline if none is stored yet,
    /// returning the stored baseline cursor.
    fn ensure_read_baseline(
        &self,
        user: Id,
        baseline_seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Seq, StoreError>>;

    /// Advances a User's read watermark for one Conversation or Thread without
    /// appending events, clearing `manual_unread` and never moving `read_seq`
    /// backwards.
    fn set_read_watermark(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<ReadWatermark, StoreError>>;

    /// Sets or clears a User's manual-unread marker on one Conversation or
    /// Thread without moving `read_seq`.
    fn set_manual_unread(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        manual_unread: bool,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<ReadWatermark, StoreError>>;

    /// Atomically advances a batch of Thread read watermarks inside one
    /// Conversation.
    fn set_read_watermarks_batch(
        &self,
        user: Id,
        conversation: Id,
        threads: Vec<(Id, Seq)>,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<ReadWatermark>, StoreError>>;

    /// Inserts or replaces one paired P2P peer endpoint without appending
    /// events.
    ///
    /// Every column is written, so a caller that re-pairs an endpoint decides
    /// whether to clear its `revoked_at`.
    fn upsert_p2p_peer(&self, peer: P2pPeer) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Reads every paired P2P peer, including revoked ones, ordered by
    /// creation time then endpoint identifier.
    fn p2p_peers(&self) -> BoxFuture<'_, Result<Vec<P2pPeer>, StoreError>>;

    /// Reads every active (unrevoked) paired P2P peer, ordered by creation
    /// time then endpoint identifier.
    fn active_p2p_peers(&self) -> BoxFuture<'_, Result<Vec<P2pPeer>, StoreError>>;

    /// Revokes every active peer bound to `session`, stamping `revoked_at`
    /// with `now`.
    ///
    /// Returns the revoked endpoint identifiers, sorted; a second call returns
    /// an empty list because already-revoked rows are left untouched. Peers of
    /// the same owner bound to another session stay active.
    fn revoke_p2p_peers_for_session(
        &self,
        session: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>>;

    /// Revokes every active peer bound to `computer`, stamping `revoked_at`
    /// with `now` and returning the revoked endpoint identifiers (idempotent).
    fn revoke_p2p_peers_for_computer(
        &self,
        computer: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>>;

    /// Revokes every active peer owned by `owner`, stamping `revoked_at` with
    /// `now` and returning the revoked endpoint identifiers (idempotent).
    fn revoke_p2p_peers_for_owner(
        &self,
        owner: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>>;

    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha::Continuation>, StoreError>>;

    fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>>;

    fn reasoning_summaries<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>>;

    fn reasoning_texts<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>>;

    fn run_metadata<'a>(
        &'a self,
        runs: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>>;

    fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
        actor: Id,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>>;

    fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>>;

    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>>;

    #[allow(dead_code)]
    fn set_min_reader_version(&self, _version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async { Ok(()) })
    }

    /// Returns the backend's durable byte gauge, when it has one.
    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        Box::pin(async { Ok(None) })
    }

    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>>;

    /// Closes the backend without checkpointing a projection.
    fn close_without_checkpoint(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        self.close()
    }

    /// Checkpoints the wakeup index for a caller-owned projection and closes the backend.
    fn close_projected<'a>(
        &'a self,
        _seq: Seq,
        _next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.close())
    }

    /// Checkpoints the wakeup index and releases the writer lease atomically.
    ///
    /// A backend with a lease overrides this with one transaction; the default
    /// has no lease to release, so the checkpoint alone is atomic.
    fn close_projected_releasing_lease<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(self.close_projected(seq, next_wakeup_at))
    }

    /// Settles a handoff whose checkpoint failed: writes a due-now wakeup and
    /// releases the writer lease atomically, without a projection check.
    fn settle_handoff(&self, _now: neha::time::Timestamp) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(self.close())
    }

    /// Releases the writer lease without deleting its monotonic row.
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        Box::pin(async { Ok(()) })
    }
}
