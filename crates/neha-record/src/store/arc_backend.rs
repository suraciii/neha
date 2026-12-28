//! `ReadBackend` and `RecordBackend` forwarding through `Arc<dyn RecordBackend>`.

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::seq::Seq;

use super::archive::WorkspaceArchiveRow;
use super::background::{BackgroundProcessRow, BackgroundProcessSummary};
use super::rows::{
    BotCostTotals, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy,
    UsageRecordRow,
};
use super::{
    AppendPlanner, AppendRequest, AppendResult, CommandRecord, DigestWatermark, EventPage,
    InboundClaim, MemberQuotaWrite, P2pPeer, PlannedAppend, Projection, PruneEventsReport,
    QuotaPolicyWrite, ReadBackend, ReadWatermark, ReasoningSummary, RecordBackend, Routing,
    RoutingIds, StoreError, StoreReader, StoredChannelConnection, StoredChannelDeliveredCard,
    StoredChannelMissedNotice, StoredPushSubscription, StoredReasoning, StoredRunMetadata,
    StoredVaultValue, TaskCreatedOrigin, WakeupContext, projected, read,
};
use crate::config::WorkspaceArchivePolicy;
use crate::ownership::OwnershipGuard;
use crate::projection::ProjectionMetadata;
use crate::state::{State, cold_read};

impl ReadBackend for Arc<dyn RecordBackend> {
    fn events_from(
        &self,
        cursor: Seq,
        limit: usize,
    ) -> BoxFuture<'_, Result<EventPage, StoreError>> {
        (**self).events_from(cursor, limit)
    }
    fn total_file_bytes(&self) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).total_file_bytes()
    }
    fn routing_for<'a>(
        &'a self,
        ids: &'a RoutingIds,
    ) -> BoxFuture<'a, Result<Routing, StoreError>> {
        (**self).routing_for(ids)
    }
    fn automation_prompt_source(
        &self,
        _work: Id,
    ) -> BoxFuture<'_, Result<Option<(String, Id)>, StoreError>> {
        (**self).automation_prompt_source(_work)
    }
    fn task_created_origin(
        &self,
        _task: Id,
    ) -> BoxFuture<'_, Result<Option<TaskCreatedOrigin>, StoreError>> {
        (**self).task_created_origin(_task)
    }
    fn last_run_locale(
        &self,
        chat: Id,
        acting: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        (**self).last_run_locale(chat, acting)
    }
    fn projection_read(
        &self,
        _request: read::ReadRequest,
    ) -> BoxFuture<'_, Result<read::ReadResponse, StoreError>> {
        (**self).projection_read(_request)
    }
    fn read_cold(
        &self,
        _request: cold_read::ColdReadRequest,
    ) -> BoxFuture<'_, Result<cold_read::ColdReadBatch, cold_read::ColdReadError>> {
        (**self).read_cold(_request)
    }
}
impl RecordBackend for Arc<dyn RecordBackend> {
    fn reader(&self) -> StoreReader {
        (**self).reader()
    }
    fn space_scope(&self) -> &str {
        (**self).space_scope()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        (**self).as_any()
    }
    fn ownership_guard(&self) -> Option<Arc<dyn OwnershipGuard>> {
        (**self).ownership_guard()
    }
    fn database_file(&self) -> Option<&std::path::Path> {
        (**self).database_file()
    }
    fn build_schema_version(&self) -> i64 {
        (**self).build_schema_version()
    }
    fn message_source_channel_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).message_source_channel_writable()
    }
    fn unified_group_task_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).unified_group_task_writable()
    }
    fn local_grant_consent_writable(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).local_grant_consent_writable()
    }
    fn run_identity(
        &self,
        run: Id,
    ) -> BoxFuture<'_, Result<Option<read::RunIdentity>, StoreError>> {
        (**self).run_identity(run)
    }
    fn run_snapshot(
        &self,
        run: Id,
    ) -> BoxFuture<'_, Result<Option<read::RunSnapshot>, StoreError>> {
        (**self).run_snapshot(run)
    }
    fn run_page(
        &self,
        query: read::RunListQuery,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        (**self).run_page(query)
    }
    fn run_children(
        &self,
        parent: Id,
        acting: Id,
        chat: Id,
        limit: usize,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        (**self).run_children(parent, acting, chat, limit)
    }
    fn runs_by_ids(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<read::RunSnapshotBatch, StoreError>> {
        (**self).runs_by_ids(runs)
    }
    fn subagent_runs(
        &self,
        query: read::SubagentQuery,
    ) -> BoxFuture<'_, Result<read::SubagentBatch, StoreError>> {
        (**self).subagent_runs(query)
    }
    fn attach_projected_for_test(&self, _projected: &Arc<projected::ProjectedStore>) {
        (**self).attach_projected_for_test(_projected)
    }
    fn put_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).put_secret(name, ciphertext)
    }
    fn replace_secret<'a>(
        &'a self,
        name: &'a str,
        expected: &'a [u8],
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        (**self).replace_secret(name, expected, ciphertext)
    }
    fn secret<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        (**self).secret(name)
    }
    fn secrets_for<'a>(
        &'a self,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<HashMap<String, Vec<u8>>, StoreError>> {
        (**self).secrets_for(names)
    }
    fn master_key<'a>(
        &'a self,
        space_scope: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        (**self).master_key(space_scope)
    }
    fn get_or_create_master_key(
        &self,
        space_scope: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        (**self).get_or_create_master_key(space_scope, ciphertext)
    }
    fn has_encrypted_rows(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).has_encrypted_rows()
    }
    fn get_or_create_secret(
        &self,
        name: String,
        ciphertext: Vec<u8>,
    ) -> BoxFuture<'_, Result<Vec<u8>, StoreError>> {
        (**self).get_or_create_secret(name, ciphertext)
    }
    fn delete_secret(&self, name: String) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_secret(name)
    }
    fn delete_secrets(&self, _prefix: String) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_secrets(_prefix)
    }
    fn channel_connections(
        &self,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelConnection>, StoreError>> {
        (**self).channel_connections()
    }
    fn channel_connection(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<StoredChannelConnection>, StoreError>> {
        (**self).channel_connection(id)
    }
    fn save_channel_connection(
        &self,
        connection: StoredChannelConnection,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).save_channel_connection(connection)
    }
    fn delete_channel_connection(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_connection(id)
    }
    fn claim_channel_connection<'a>(
        &'a self,
        id: Id,
        generation: i64,
        pod_id: &'a str,
        lease_us: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        (**self).claim_channel_connection(id, generation, pod_id, lease_us)
    }
    fn release_channel_poll<'a>(
        &'a self,
        id: Id,
        pod_id: &'a str,
        generation: i64,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        (**self).release_channel_poll(id, pod_id, generation)
    }
    fn update_channel_cursor(
        &self,
        id: Id,
        generation: i64,
        pod_id: String,
        cursor: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).update_channel_cursor(id, generation, pod_id, cursor)
    }
    fn resume_channel_inbound(
        &self,
        id: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).resume_channel_inbound(id, generation, now)
    }
    fn update_channel_status(
        &self,
        id: Id,
        generation: i64,
        status: String,
        last_error: Option<String>,
        paused_until: Option<i64>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).update_channel_status(id, generation, status, last_error, paused_until)
    }
    fn update_channel_settings(
        &self,
        id: Id,
        target: Option<Option<Id>>,
        sync_mode: Option<String>,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).update_channel_settings(id, target, sync_mode)
    }
    fn record_channel_inbound(
        &self,
        id: Id,
        context_token: String,
        last_inbound_at: i64,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).record_channel_inbound(id, context_token, last_inbound_at, updated_at)
    }
    fn channel_inbound_seen(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).channel_inbound_seen(connection, message_id)
    }
    fn save_channel_connection_with_secret(
        &self,
        row: StoredChannelConnection,
        secret_name: String,
        sealed: Vec<u8>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).save_channel_connection_with_secret(row, secret_name, sealed)
    }
    fn delete_channel_connection_with_secret(
        &self,
        id: Id,
        secret_name: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_connection_with_secret(id, secret_name)
    }
    fn channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
    ) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        (**self).channel_approval_tag(connection, approval)
    }
    fn record_channel_approval_tag(
        &self,
        connection: Id,
        approval: Id,
        tag: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_channel_approval_tag(connection, approval, tag, created_at)
    }
    fn channel_approval_for_tag(
        &self,
        connection: Id,
        tag: String,
    ) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        (**self).channel_approval_for_tag(connection, tag)
    }
    fn begin_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<InboundClaim, StoreError>> {
        (**self).begin_channel_inbound(connection, message_id, created_at)
    }
    fn mark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
        action: String,
        created_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).mark_channel_inbound(connection, message_id, action, created_at)
    }
    fn unmark_channel_inbound(
        &self,
        connection: Id,
        message_id: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).unmark_channel_inbound(connection, message_id)
    }
    fn delete_channel_inbound(&self, connection: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_inbound(connection)
    }
    fn channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<Option<Id>, StoreError>> {
        (**self).channel_run_origin(run)
    }
    fn record_channel_run_origin(
        &self,
        run: Id,
        connection: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_channel_run_origin(run, connection)
    }
    fn delete_channel_run_origins(&self, connection: Id) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).delete_channel_run_origins(connection)
    }
    fn delete_channel_run_origin(&self, run: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_run_origin(run)
    }
    fn delete_channel_connections_for_user(
        &self,
        user: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, StoreError>> {
        (**self).delete_channel_connections_for_user(user)
    }
    fn save_channel_delivered_cards(
        &self,
        cards: Vec<StoredChannelDeliveredCard>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).save_channel_delivered_cards(cards)
    }
    fn channel_delivered_cards_for_connection(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>> {
        (**self).channel_delivered_cards_for_connection(connection)
    }
    fn channel_delivered_cards_for_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelDeliveredCard>, StoreError>> {
        (**self).channel_delivered_cards_for_card(card_kind, card_id)
    }
    fn delete_channel_delivered_card(
        &self,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_delivered_card(card_kind, card_id)
    }
    fn delete_channel_delivered_card_for_connection(
        &self,
        connection: Id,
        card_kind: String,
        card_id: Id,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_channel_delivered_card_for_connection(connection, card_kind, card_id)
    }
    fn append_channel_missed_notice(
        &self,
        notice: StoredChannelMissedNotice,
        max_per_connection: usize,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).append_channel_missed_notice(notice, max_per_connection)
    }
    fn take_channel_missed_notices(
        &self,
        connection: Id,
    ) -> BoxFuture<'_, Result<Vec<StoredChannelMissedNotice>, StoreError>> {
        (**self).take_channel_missed_notices(connection)
    }
    fn user_locale(&self, user: Id) -> BoxFuture<'_, Result<Option<String>, StoreError>> {
        (**self).user_locale(user)
    }
    fn set_user_locale(
        &self,
        user: Id,
        locale: String,
        updated_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_user_locale(user, locale, updated_at)
    }
    fn delete_user_locale(&self, user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_user_locale(user)
    }
    fn insert_background_process(
        &self,
        row: BackgroundProcessRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).insert_background_process(row)
    }
    fn background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<Option<BackgroundProcessRow>, StoreError>> {
        (**self).background_process(computer, session)
    }
    fn background_processes_for_owner(
        &self,
        bot: Id,
        owner_key: String,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_for_owner(bot, owner_key)
    }
    fn background_processes_for_bot(
        &self,
        bot: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_for_bot(bot)
    }
    fn background_processes_for_computer(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_for_computer(computer)
    }
    fn background_processes_for_chat(
        &self,
        chat: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_for_chat(chat)
    }
    fn background_processes_for_acting_user(
        &self,
        acting_user: Id,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_for_acting_user(acting_user)
    }
    fn background_processes_all(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_all()
    }
    fn background_processes_all_summaries(
        &self,
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessSummary>, StoreError>> {
        (**self).background_processes_all_summaries()
    }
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
    ) -> BoxFuture<'_, Result<Vec<BackgroundProcessRow>, StoreError>> {
        (**self).background_processes_for_conversation(
            computer,
            acting_user_id,
            chat_id,
            bot_id,
            thread_id,
            agent_tool,
            agent_session_id,
            limit,
        )
    }
    fn set_background_conversation(
        &self,
        computer: Id,
        session: String,
        agent_session_id: Option<String>,
        snapshot: Option<String>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_background_conversation(computer, session, agent_session_id, snapshot)
    }
    fn mark_background_process_exited(
        &self,
        computer: Id,
        session: String,
        exit_code: Option<i32>,
        exited_at: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).mark_background_process_exited(computer, session, exit_code, exited_at)
    }
    fn update_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: Option<u64>,
        watch_idle_secs: Option<u32>,
        watch_max_secs: Option<u32>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).update_background_process_watch(
            computer,
            session,
            watch_id,
            watch_idle_secs,
            watch_max_secs,
        )
    }
    fn bump_background_process_auto_wakes(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<u32, StoreError>> {
        (**self).bump_background_process_auto_wakes(computer, session)
    }
    fn mark_background_process_externally_tainted(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).mark_background_process_externally_tainted(computer, session)
    }
    fn clear_background_process_watch(
        &self,
        computer: Id,
        session: String,
        watch_id: u64,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).clear_background_process_watch(computer, session, watch_id)
    }
    fn reset_background_process_auto_wakes(
        &self,
        owner_key: String,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).reset_background_process_auto_wakes(owner_key)
    }
    fn delete_background_process(
        &self,
        computer: Id,
        session: String,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_background_process(computer, session)
    }
    fn set_workspace_archive_policy(&self, policy: WorkspaceArchivePolicy) {
        (**self).set_workspace_archive_policy(policy)
    }
    fn workspace_archive_policy(&self) -> WorkspaceArchivePolicy {
        (**self).workspace_archive_policy()
    }
    fn upsert_workspace_archive(
        &self,
        row: WorkspaceArchiveRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).upsert_workspace_archive(row)
    }
    fn computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        (**self).computer_workspace_archive(computer)
    }
    fn computer_workspace_archives(
        &self,
    ) -> BoxFuture<'_, Result<Vec<WorkspaceArchiveRow>, StoreError>> {
        (**self).computer_workspace_archives()
    }
    fn record_workspace_awake(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_workspace_awake(computer, now)
    }
    fn record_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_computer_unassigned(computer, now)
    }
    fn clear_computer_unassigned(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).clear_computer_unassigned(computer, now)
    }
    fn record_workspace_activity(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).record_workspace_activity(computer, now)
    }
    fn begin_workspace_archive(
        &self,
        computer: Id,
        now: i64,
        object_key: String,
    ) -> BoxFuture<'_, Result<Option<i64>, StoreError>> {
        (**self).begin_workspace_archive(computer, now, object_key)
    }
    fn defer_workspace_archive(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).defer_workspace_archive(computer, now)
    }
    fn complete_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        object_key: String,
        sha256: String,
        bytes: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).complete_workspace_archive(computer, generation, object_key, sha256, bytes, now)
    }
    fn fail_workspace_archive(
        &self,
        computer: Id,
        generation: i64,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).fail_workspace_archive(computer, generation, now)
    }
    fn begin_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).begin_workspace_restore(computer, now)
    }
    fn complete_workspace_restore(
        &self,
        computer: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).complete_workspace_restore(computer, now)
    }
    fn fail_workspace_restore(
        &self,
        computer: Id,
        bump_generation: bool,
        now: i64,
    ) -> BoxFuture<'_, Result<Option<WorkspaceArchiveRow>, StoreError>> {
        (**self).fail_workspace_restore(computer, bump_generation, now)
    }
    fn delete_computer_workspace_archive(
        &self,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).delete_computer_workspace_archive(computer)
    }
    fn settle_archived_reset(
        &self,
        computer: Id,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).settle_archived_reset(computer, command, result)
    }
    fn earliest_archive_due_at(
        &self,
    ) -> BoxFuture<'_, Result<Option<neha::time::Timestamp>, StoreError>> {
        (**self).earliest_archive_due_at()
    }
    fn push_subscriptions(&self) -> BoxFuture<'_, Result<Vec<StoredPushSubscription>, StoreError>> {
        (**self).push_subscriptions()
    }
    fn save_push_subscriptions(
        &self,
        subscriptions: Vec<StoredPushSubscription>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).save_push_subscriptions(subscriptions)
    }
    fn fail_next_push_subscription_save_for_test(&self) {
        (**self).fail_next_push_subscription_save_for_test()
    }
    fn refuse_next_append_matching_for_test(&self, _prefix: String) {
        (**self).refuse_next_append_matching_for_test(_prefix)
    }
    fn append(&self, request: AppendRequest) -> BoxFuture<'_, Result<AppendResult, StoreError>> {
        (**self).append(request)
    }
    fn append_planned(
        &self,
        request: AppendRequest,
        planner: AppendPlanner,
    ) -> BoxFuture<'_, Result<PlannedAppend, StoreError>> {
        (**self).append_planned(request, planner)
    }
    fn last_seq(&self) -> BoxFuture<'_, Result<Seq, StoreError>> {
        (**self).last_seq()
    }
    fn projection_metadata(&self) -> BoxFuture<'_, Result<ProjectionMetadata, StoreError>> {
        (**self).projection_metadata()
    }
    fn runtime_projection_rebuild_supported(&self) -> bool {
        (**self).runtime_projection_rebuild_supported()
    }
    fn rebuild_projections(&self) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        (**self).rebuild_projections()
    }
    fn catch_up_projections(
        &self,
        state: State,
        from_seq: Seq,
    ) -> BoxFuture<'_, Result<(State, Seq), StoreError>> {
        (**self).catch_up_projections(state, from_seq)
    }
    fn prune_events(
        &self,
        retention_days: u32,
        min_keep_events: i64,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<PruneEventsReport, StoreError>> {
        (**self).prune_events(retention_days, min_keep_events, now)
    }
    fn prune_expired_commands(
        &self,
        ttl_days: u32,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).prune_expired_commands(ttl_days, now)
    }
    fn replay<'a>(
        &'a self,
        projection: &'a mut dyn Projection,
    ) -> BoxFuture<'a, Result<Seq, StoreError>> {
        (**self).replay(projection)
    }
    fn command(&self, command: Id) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        (**self).command(command)
    }
    fn vault_values_for<'a>(
        &'a self,
        entries: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredVaultValue>, StoreError>> {
        (**self).vault_values_for(entries)
    }
    fn record_command_result(
        &self,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_command_result(command, fingerprint, result)
    }
    fn set_library_pin(
        &self,
        user: Id,
        scope: Id,
        item_kind: neha::surface::LibraryPinKind,
        item_id: Id,
        pinned: bool,
        pinned_at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).set_library_pin(user, scope, item_kind, item_id, pinned, pinned_at)
    }
    fn set_digest_watermark(
        &self,
        user: Id,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<DigestWatermark, StoreError>> {
        (**self).set_digest_watermark(user, seq, at)
    }
    fn ensure_read_baseline(
        &self,
        user: Id,
        baseline_seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Seq, StoreError>> {
        (**self).ensure_read_baseline(user, baseline_seq, at)
    }
    fn set_read_watermark(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        seq: Seq,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<ReadWatermark, StoreError>> {
        (**self).set_read_watermark(user, conversation, thread, seq, at)
    }
    fn set_manual_unread(
        &self,
        user: Id,
        conversation: Id,
        thread: Option<Id>,
        manual_unread: bool,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<ReadWatermark, StoreError>> {
        (**self).set_manual_unread(user, conversation, thread, manual_unread, at)
    }
    fn set_read_watermarks_batch(
        &self,
        user: Id,
        conversation: Id,
        threads: Vec<(Id, Seq)>,
        at: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<ReadWatermark>, StoreError>> {
        (**self).set_read_watermarks_batch(user, conversation, threads, at)
    }
    fn upsert_p2p_peer(&self, peer: P2pPeer) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).upsert_p2p_peer(peer)
    }
    fn p2p_peers(&self) -> BoxFuture<'_, Result<Vec<P2pPeer>, StoreError>> {
        (**self).p2p_peers()
    }
    fn active_p2p_peers(&self) -> BoxFuture<'_, Result<Vec<P2pPeer>, StoreError>> {
        (**self).active_p2p_peers()
    }
    fn revoke_p2p_peers_for_session(
        &self,
        session: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        (**self).revoke_p2p_peers_for_session(session, now)
    }
    fn revoke_p2p_peers_for_computer(
        &self,
        computer: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        (**self).revoke_p2p_peers_for_computer(computer, now)
    }
    fn revoke_p2p_peers_for_owner(
        &self,
        owner: Id,
        now: neha::time::Timestamp,
    ) -> BoxFuture<'_, Result<Vec<String>, StoreError>> {
        (**self).revoke_p2p_peers_for_owner(owner, now)
    }
    fn continuation(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<neha::Continuation>, StoreError>> {
        (**self).continuation(run, step)
    }
    fn reasoning(
        &self,
        run: Id,
        step: u32,
    ) -> BoxFuture<'_, Result<Option<StoredReasoning>, StoreError>> {
        (**self).reasoning(run, step)
    }
    fn reasoning_summaries<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, ReasoningSummary>, StoreError>> {
        (**self).reasoning_summaries(run, steps)
    }
    fn reasoning_texts<'a>(
        &'a self,
        run: Id,
        steps: &'a [u32],
    ) -> BoxFuture<'a, Result<HashMap<u32, String>, StoreError>> {
        (**self).reasoning_texts(run, steps)
    }
    fn run_metadata<'a>(
        &'a self,
        runs: &'a [Id],
    ) -> BoxFuture<'a, Result<HashMap<Id, StoredRunMetadata>, StoreError>> {
        (**self).run_metadata(runs)
    }
    fn record_usage(&self, row: UsageRecordRow) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_usage(row)
    }
    fn usage_records(
        &self,
        acting_user: Option<Id>,
        since_micros: Option<i64>,
        exclude_personal: bool,
    ) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        (**self).usage_records(acting_user, since_micros, exclude_personal)
    }
    fn usage_summary_aggregates(
        &self,
        query: crate::billing::UsageSummaryQuery,
    ) -> BoxFuture<'_, Result<crate::billing::UsageSummaryAggregates, StoreError>> {
        (**self).usage_summary_aggregates(query)
    }
    fn member_month_space_spend(
        &self,
        user: Id,
        month_key: String,
        include_compute: bool,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).member_month_space_spend(user, month_key, include_compute)
    }
    fn all_members_month_space_spend(
        &self,
        month_key: String,
        include_compute: bool,
    ) -> BoxFuture<'_, Result<HashMap<Id, u64>, StoreError>> {
        (**self).all_members_month_space_spend(month_key, include_compute)
    }
    fn compute_totals_by_member(
        &self,
        since: Option<i64>,
    ) -> BoxFuture<'_, Result<HashMap<Id, crate::billing::MemberComputeTotals>, StoreError>> {
        (**self).compute_totals_by_member(since)
    }
    fn run_costs(
        &self,
        runs: Vec<Id>,
    ) -> BoxFuture<'_, Result<HashMap<Id, RunCostTotals>, StoreError>> {
        (**self).run_costs(runs)
    }
    fn bot_usage_costs(
        &self,
        acting_user: Id,
        bot: Option<Id>,
        now_micros: i64,
    ) -> BoxFuture<'_, Result<HashMap<Id, BotCostTotals>, StoreError>> {
        (**self).bot_usage_costs(acting_user, bot, now_micros)
    }
    fn quota_policy(&self) -> BoxFuture<'_, Result<StoredQuotaPolicy, StoreError>> {
        (**self).quota_policy()
    }
    fn set_quota_policy(
        &self,
        _policy: StoredQuotaPolicy,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_quota_policy(_policy)
    }
    fn set_quota_policy_with_command(
        &self,
        write: QuotaPolicyWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        (**self).set_quota_policy_with_command(write, command, fingerprint, result)
    }
    fn member_quotas(&self) -> BoxFuture<'_, Result<Vec<StoredMemberQuota>, StoreError>> {
        (**self).member_quotas()
    }
    fn set_member_quota(&self, _quota: StoredMemberQuota) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_member_quota(_quota)
    }
    fn delete_member_quota(&self, _user: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).delete_member_quota(_user)
    }
    fn set_member_quota_with_command(
        &self,
        write: MemberQuotaWrite,
        command: Id,
        fingerprint: String,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        (**self).set_member_quota_with_command(write, command, fingerprint, result)
    }
    fn unsynced_deployment_usage(&self) -> BoxFuture<'_, Result<Vec<UsageRecordRow>, StoreError>> {
        (**self).unsynced_deployment_usage()
    }
    fn unsynced_deployment_pending(&self) -> BoxFuture<'_, Result<bool, StoreError>> {
        (**self).unsynced_deployment_pending()
    }
    fn unsynced_deployment_spend_micro_usd(
        &self,
        user: Option<Id>,
    ) -> BoxFuture<'_, Result<u64, StoreError>> {
        (**self).unsynced_deployment_spend_micro_usd(user)
    }
    fn mark_deployment_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).mark_deployment_usage_synced(id)
    }
    fn record_compute_usage(
        &self,
        row: ComputeUsageRecordRow,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).record_compute_usage(row)
    }
    fn compute_usage_records(
        &self,
        since: Option<i64>,
        owner: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        (**self).compute_usage_records(since, owner)
    }
    fn unsynced_compute_usage(
        &self,
    ) -> BoxFuture<'_, Result<Vec<ComputeUsageRecordRow>, StoreError>> {
        (**self).unsynced_compute_usage()
    }
    fn mark_compute_usage_synced(&self, id: Id) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).mark_compute_usage_synced(id)
    }
    fn claim_command(
        &self,
        command: Id,
        fingerprint: String,
    ) -> BoxFuture<'_, Result<Option<CommandRecord>, StoreError>> {
        (**self).claim_command(command, fingerprint)
    }
    fn settle_command(
        &self,
        command: Id,
        result: serde_json::Value,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).settle_command(command, result)
    }
    fn invalidate_restored_credentials(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).invalidate_restored_credentials()
    }
    fn refuse_next_append_before_commit_for_test(&self, _prefix: String) {
        (**self).refuse_next_append_before_commit_for_test(_prefix)
    }
    fn enforce_projection_marker_guard_for_test(&self) {
        (**self).enforce_projection_marker_guard_for_test()
    }
    fn set_min_reader_version(&self, _version: i64) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_min_reader_version(_version)
    }
    fn record_bytes(&self) -> BoxFuture<'_, Result<Option<u64>, StoreError>> {
        (**self).record_bytes()
    }
    fn close(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).close()
    }
    fn close_without_checkpoint(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).close_without_checkpoint()
    }
    fn close_projected<'a>(
        &'a self,
        _seq: Seq,
        _next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        (**self).close_projected(_seq, _next_wakeup_at)
    }
    fn close_projected_releasing_lease<'a>(
        &'a self,
        seq: Seq,
        next_wakeup_at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        (**self).close_projected_releasing_lease(seq, next_wakeup_at)
    }
    fn settle_handoff(&self, _now: neha::time::Timestamp) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).settle_handoff(_now)
    }
    fn release(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).release()
    }
    fn set_next_wakeup_for_test(
        &self,
        _at: Option<neha::time::Timestamp>,
    ) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).set_next_wakeup_for_test(_at)
    }
    fn set_wakeup_context(&self, _context: Option<WakeupContext>) {
        (**self).set_wakeup_context(_context)
    }
    fn refresh_wakeup(&self) -> BoxFuture<'_, Result<(), StoreError>> {
        (**self).refresh_wakeup()
    }
    fn simulate_crash_for_test(&self) -> BoxFuture<'_, ()> {
        (**self).simulate_crash_for_test()
    }
}
