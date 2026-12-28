//! The coalesced, backend-neutral projection change one commit writes.

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::usage::Usage;

use super::{
    ActionRow, ActiveRunEntryRow, ActiveRunRow, ApprovalExceptionRow, ApprovalRow, ApprovalRuleRow,
    AutomationFiringRow, AutomationRow, BoardGrantRow, BoardRow, BotRow,
    BotTemplateLinkProjectionRow, ChatRow, CompactionRow, ComputerGrantRow, ComputerRow, FileRow,
    FileScopeRow, FirstUseConsentRow, GroupBotActivityRow, GroupMemberRow, GroupRow,
    LabsOverrideRow, McpRow, MemoryRow, MemoryTombstoneRow, MessageRow, ModelRow,
    NotificationMuteRow, OwnerComputerConsentRow, PagePublicLinkProjectionRow, PageRow,
    PageVersionRow, PluginRow, ProjectionKey, ProjectionRow, ProjectionRowKey, ProjectionTable,
    ProviderRow, QuestionRow, RunRow, RunScope, RunSteerRow, ScreenGenerationRow, ScreenMoveRow,
    ScriptRunConsentRow, SkillRow, SpaceSettingsRow, SpaceUserRow, TaskRow, ThreadRow,
    UserPreferenceRow, VaultEntryRow, VaultRequestRow, VaultUseRow,
};

/// One coalesced backend-neutral projection change.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectionMutation {
    MessageUpsert(Box<MessageRow>),
    MessageDelete(Id),
    /// Removes every message row of a Conversation a cascade removed.
    MessageScopeDelete {
        chat_id: Id,
    },
    /// Removes every Thread row of a Group a cascade removed.
    GroupThreadsDelete {
        group_id: Id,
    },
    /// Removes every Approval row of a deleted Bot.
    ApprovalBotDelete {
        bot_id: Id,
    },
    /// Removes every Approval row of a Conversation a cascade removed.
    ApprovalScopeDelete {
        chat_id: Id,
    },
    /// Removes every Question row of a Conversation a cascade removed.
    QuestionScopeDelete {
        chat_id: Id,
    },
    /// Removes every Compaction row of a deleted Bot (Chats and Groups alike).
    CompactionBotDelete {
        bot_id: Id,
    },
    /// Removes every Compaction row of a Conversation a cascade removed.
    CompactionScopeDelete {
        chat_id: Id,
    },
    /// A private-chat compaction marker update; text and FTS are unchanged.
    MessageCompaction {
        chat_id: Id,
        boundary_seq: neha::seq::Seq,
        compacted: bool,
        summary: Option<String>,
    },
    ThreadUpsert(Box<ThreadRow>),
    ThreadDelete(Id),
    RefreshThreadRunStatus {
        chat_id: Id,
        thread_id: Id,
    },
    FileUpsert(Box<FileRow>),
    FileDelete(Id),
    FileScopeUpsert(Box<FileScopeRow>),
    FileScopeDelete {
        chat_id: Id,
        file_id: Id,
    },
    RunUpsert(Box<RunRow>),
    /// A real run tombstone. `actions` is the explicit base action list.
    RunDelete {
        run_id: Id,
        chat_id: Id,
        actions: Vec<Id>,
        refresh_status: bool,
    },
    /// Removes every Run a cascade event deletes, with its actions, using one
    /// scoped predicate instead of one `RunDelete` per Run.
    RunScopeDelete {
        scope: RunScope,
    },
    /// Adds one started Run's usage to its Bot's all-time total and moves the
    /// Bot's `since_started_at` back to its earliest started Run.
    ///
    /// `run` names the mutation so one commit emits at most one delta for a
    /// Run; the writer applies the delta atomically to `bot_usage_totals`.
    BotUsageTotalDelta {
        run: Id,
        bot: Id,
        started_at: Timestamp,
        delta: Usage,
    },
    /// Resolves a run's thread from the already written message row by its
    /// primary key, without scanning the in-memory message history.
    ResolveRunThread {
        run_id: Id,
        chat_id: Id,
        message_id: Id,
        refresh_status: bool,
    },
    /// Removes actions left by a previous run incarnation with the same ID.
    RunActionsReconcile {
        run_id: Id,
        final_action_ids: Vec<Id>,
        stale_action_ids: Vec<Id>,
        delete_all: bool,
    },
    /// Clears `screenshot_generation` on all actions of a finished Run.
    RunClearScreenshotGenerations {
        run_id: Id,
    },
    ActionUpsert(Box<ActionRow>),
    ApprovalUpsert(Box<ApprovalRow>),
    ApprovalDelete(Id),
    QuestionUpsert(Box<QuestionRow>),
    QuestionDelete(Id),
    PageUpsert(Box<PageRow>),
    /// Deletes the page and every immutable version by `page_id`.
    PageDelete(Id),
    /// Deletes every writable Page (and its immutable versions) belonging to a
    /// deleted Bot, excluding any Page archived to `read_only` in the same
    /// batch (since deletes run before upserts).
    PageBotDelete {
        bot_id: Id,
        keep_page_ids: Vec<Id>,
    },
    /// Deletes old immutable versions while retaining a recreated Page row.
    PageVersionsDelete(Id),
    PageVersionUpsert(Box<PageVersionRow>),
    /// Writes a Page's public link, replacing any link the Page held before.
    PagePublicLinkUpsert(Box<PagePublicLinkProjectionRow>),
    /// Deletes a Page's public link, whatever token it holds (a Page delete
    /// cascade; the `PageDelete` statement deletes it too).
    PagePublicLinkDelete(Id),
    /// Revokes a Page's public link only while it still holds `token_hash`: a
    /// revoke that names a token an earlier enable already replaced leaves
    /// the current link alone.
    PagePublicLinkRevoke {
        page: Id,
        token_hash: String,
    },
    /// Writes a Bot's template link row (active when `token_hash` is `Some`,
    /// tombstoned when it is `None`). `preserve_published_at` keeps an active
    /// stored row's first publication time; a tombstone or missing row takes
    /// the row's own `published_at`.
    BotTemplateLinkUpsert {
        row: Box<BotTemplateLinkProjectionRow>,
        preserve_published_at: bool,
    },
    /// Revokes the stored template link in place, preserving `published_at`.
    /// A Bot with no stored row is left alone.
    BotTemplateLinkRevoke {
        bot: Id,
        revoked_at: Timestamp,
        updated_at: Timestamp,
        seq: Seq,
    },
    /// Deletes a Bot's template link row (a Bot deletion cascade).
    BotTemplateLinkDelete(Id),
    CompactionUpsert(Box<CompactionRow>),
    CompactionDelete {
        chat_id: Id,
        thread_key: String,
        bot_id: Id,
    },
    TaskUpsert(Box<TaskRow>),
    TaskDelete(Id),
    /// Deletes every Task of a deleted standalone Board.
    TaskScopeDelete {
        group_id: Id,
    },
    AutomationFiringUpsert(Box<AutomationFiringRow>),
    GroupBotActivityUpsert(Box<GroupBotActivityRow>),
    MemoryUpsert(Box<MemoryRow>),
    MemoryDelete(Id),
    /// Deletes every Memory entry of a deleted Bot.
    MemoryBotDelete {
        bot_id: Id,
    },
    /// Writes or replaces one Memory tombstone row.
    MemoryTombstoneUpsert(Box<MemoryTombstoneRow>),
    /// Deletes one Memory tombstone row by its canonical match key.
    MemoryTombstoneDelete {
        bot_id: Id,
        scope: neha::memory::MemoryScope,
        scope_id: String,
        acting_user_id: String,
        match_hash: String,
    },
    /// Writes or replaces one durable `RunSteered` fact row.
    RunSteerUpsert(Box<RunSteerRow>),
    VaultRequestUpsert(Box<VaultRequestRow>),
    VaultRequestDelete(Id),
    /// Deletes every Vault request of a deleted Bot.
    VaultRequestBotDelete {
        bot_id: Id,
    },
    /// Deletes every Vault request of a deleted standalone Board.
    VaultRequestScopeDelete {
        chat_id: Id,
    },
    VaultUseUpsert(Box<VaultUseRow>),
    BotUpsert(Box<BotRow>),
    BotDelete(Id),
    ComputerUpsert(Box<ComputerRow>),
    ComputerDelete(Id),
    ComputerGrantUpsert(Box<ComputerGrantRow>),
    ComputerGrantDelete {
        computer_id: Id,
        bot_id: Id,
    },
    ChatUpsert(Box<ChatRow>),
    ChatDelete(Id),
    GroupUpsert(Box<GroupRow>),
    GroupDelete(Id),
    GroupMemberUpsert(Box<GroupMemberRow>),
    /// Deletes every `group_members` row for `group_id` before replacing or
    /// removing the parent Group.
    GroupMembersDelete {
        group_id: Id,
    },
    BoardUpsert(Box<BoardRow>),
    BoardDelete(Id),
    BoardGrantUpsert(Box<BoardGrantRow>),
    /// Deletes every `board_grants` row for `board_id` before replacing or
    /// removing the parent Board.
    BoardGrantsDelete {
        board_id: Id,
    },
    AutomationUpsert(Box<AutomationRow>),
    AutomationDelete(Id),
    SpaceSettingsUpsert(Box<SpaceSettingsRow>),
    SpaceUserUpsert(Box<SpaceUserRow>),
    SpaceUserDelete(Id),
    ProviderUpsert(Box<ProviderRow>),
    ProviderDelete(Id),
    ModelUpsert(Box<ModelRow>),
    ModelDelete(Id),
    ApprovalRuleUpsert(Box<ApprovalRuleRow>),
    ApprovalRuleDelete(Id),
    SkillUpsert(Box<SkillRow>),
    SkillDelete(Id),
    McpUpsert(Box<McpRow>),
    McpDelete(Id),
    PluginUpsert(Box<PluginRow>),
    PluginDelete(Id),
    VaultEntryUpsert(Box<VaultEntryRow>),
    VaultEntryDelete(Id),
    UserPreferenceUpsert(Box<UserPreferenceRow>),
    UserPreferenceDelete(Id),
    NotificationMuteUpsert(Box<NotificationMuteRow>),
    NotificationMuteDelete {
        user_id: Id,
        scope_json: String,
    },
    ApprovalExceptionUpsert(Box<ApprovalExceptionRow>),
    ApprovalExceptionDelete {
        user_id: Id,
        id: String,
    },
    LabsOverrideUpsert(Box<LabsOverrideRow>),
    LabsOverrideDelete {
        scope: neha::flags::LabsScope,
        user_id: Option<Id>,
        flag_key: String,
    },
    FirstUseConsentUpsert(Box<FirstUseConsentRow>),
    FirstUseConsentDelete {
        bot_id: Id,
        user_id: Id,
        computer_id: Id,
    },
    ScriptRunConsentUpsert(Box<ScriptRunConsentRow>),
    ScriptRunConsentDelete {
        bot_id: Id,
        user_id: Id,
        skill_id: Id,
        script: String,
    },
    OwnerComputerConsentUpsert(Box<OwnerComputerConsentRow>),
    OwnerComputerConsentDelete {
        owner_id: Id,
        computer_id: Id,
    },
    ScreenGenerationUpsert(Box<ScreenGenerationRow>),
    ScreenGenerationDelete {
        computer_id: Id,
        bot_key: String,
    },
    ScreenMoveUpsert(Box<ScreenMoveRow>),
    ScreenMoveDelete(Id),
    ActiveRunUpsert(Box<ActiveRunRow>),
    ActiveRunDelete(Id),
    /// Deletes every `active_runs` row covered by a cascade scope.
    ActiveRunScopeDelete {
        scope: RunScope,
    },
    ActiveRunEntryUpsert(Box<ActiveRunEntryRow>),
    ActiveRunEntryDelete {
        run_id: Id,
        entry_kind: &'static str,
        entry_key: String,
    },
    /// Deletes every `active_run_entries` row belonging to one finished Run.
    ActiveRunEntriesDelete {
        run_id: Id,
    },
    /// Deletes every `active_run_entries` row belonging to active Runs covered
    /// by a cascade scope (runs before `ActiveRunScopeDelete`).
    ActiveRunEntriesScopeDelete {
        scope: RunScope,
    },
    /// Reserves one folder name on one Computer; `preserve_existing` keeps a
    /// stored owner or tombstone (INSERT ... ON CONFLICT DO NOTHING).
    BotWorkspaceDirReservationUpsert {
        computer: Id,
        folder: String,
        owner: Option<Id>,
        preserve_existing: bool,
    },
    /// Removes every folder reservation one deleted Computer held.
    BotWorkspaceDirComputerDelete {
        computer: Id,
    },
}

impl ProjectionMutation {
    pub const fn is_delete(&self) -> bool {
        matches!(
            self,
            Self::MessageDelete(_)
                | Self::MessageScopeDelete { .. }
                | Self::GroupThreadsDelete { .. }
                | Self::ApprovalBotDelete { .. }
                | Self::ApprovalScopeDelete { .. }
                | Self::QuestionScopeDelete { .. }
                | Self::CompactionBotDelete { .. }
                | Self::CompactionScopeDelete { .. }
                | Self::ThreadDelete(_)
                | Self::FileDelete(_)
                | Self::FileScopeDelete { .. }
                | Self::RunDelete { .. }
                | Self::RunScopeDelete { .. }
                | Self::RunActionsReconcile { .. }
                | Self::PageVersionsDelete(_)
                | Self::ApprovalDelete(_)
                | Self::QuestionDelete(_)
                | Self::PageDelete(_)
                | Self::PageBotDelete { .. }
                | Self::PagePublicLinkDelete(_)
                | Self::PagePublicLinkRevoke { .. }
                | Self::BotTemplateLinkDelete(_)
                | Self::CompactionDelete { .. }
                | Self::TaskDelete(_)
                | Self::TaskScopeDelete { .. }
                | Self::MemoryDelete(_)
                | Self::MemoryBotDelete { .. }
                | Self::MemoryTombstoneDelete { .. }
                | Self::VaultRequestDelete(_)
                | Self::VaultRequestBotDelete { .. }
                | Self::VaultRequestScopeDelete { .. }
                | Self::BotDelete(_)
                | Self::ComputerDelete(_)
                | Self::ComputerGrantDelete { .. }
                | Self::ChatDelete(_)
                | Self::GroupDelete(_)
                | Self::GroupMembersDelete { .. }
                | Self::BoardDelete(_)
                | Self::BoardGrantsDelete { .. }
                | Self::AutomationDelete(_)
                | Self::SpaceUserDelete(_)
                | Self::ProviderDelete(_)
                | Self::ModelDelete(_)
                | Self::ApprovalRuleDelete(_)
                | Self::SkillDelete(_)
                | Self::McpDelete(_)
                | Self::PluginDelete(_)
                | Self::VaultEntryDelete(_)
                | Self::UserPreferenceDelete(_)
                | Self::NotificationMuteDelete { .. }
                | Self::ApprovalExceptionDelete { .. }
                | Self::LabsOverrideDelete { .. }
                | Self::FirstUseConsentDelete { .. }
                | Self::ScriptRunConsentDelete { .. }
                | Self::OwnerComputerConsentDelete { .. }
                | Self::ScreenGenerationDelete { .. }
                | Self::ScreenMoveDelete(_)
                | Self::ActiveRunDelete(_)
                | Self::ActiveRunScopeDelete { .. }
                | Self::ActiveRunEntryDelete { .. }
                | Self::ActiveRunEntriesDelete { .. }
                | Self::ActiveRunEntriesScopeDelete { .. }
        )
    }

    /// Returns the projection table this mutation writes.
    ///
    /// A pure variant match: the writer buckets a batch by this table without
    /// building a row key or inspecting a payload.
    pub const fn table(&self) -> ProjectionTable {
        match self {
            Self::MessageUpsert(_)
            | Self::MessageDelete(_)
            | Self::MessageScopeDelete { .. }
            | Self::MessageCompaction { .. } => ProjectionTable::Messages,
            Self::GroupThreadsDelete { .. }
            | Self::ThreadUpsert(_)
            | Self::ThreadDelete(_)
            | Self::RefreshThreadRunStatus { .. } => ProjectionTable::Threads,
            Self::FileUpsert(_) | Self::FileDelete(_) => ProjectionTable::Files,
            Self::FileScopeUpsert(_) | Self::FileScopeDelete { .. } => ProjectionTable::FileScopes,
            Self::RunUpsert(_)
            | Self::RunDelete { .. }
            | Self::RunScopeDelete { .. }
            | Self::ResolveRunThread { .. } => ProjectionTable::Runs,
            Self::BotUsageTotalDelta { .. } => ProjectionTable::BotUsageTotals,
            Self::RunActionsReconcile { .. }
            | Self::RunClearScreenshotGenerations { .. }
            | Self::ActionUpsert(_) => ProjectionTable::Actions,
            Self::ApprovalBotDelete { .. }
            | Self::ApprovalScopeDelete { .. }
            | Self::ApprovalUpsert(_)
            | Self::ApprovalDelete(_) => ProjectionTable::Approvals,
            Self::QuestionScopeDelete { .. }
            | Self::QuestionUpsert(_)
            | Self::QuestionDelete(_) => ProjectionTable::Questions,
            Self::PageUpsert(_) | Self::PageDelete(_) | Self::PageBotDelete { .. } => {
                ProjectionTable::Pages
            }
            Self::PageVersionsDelete(_) | Self::PageVersionUpsert(_) => {
                ProjectionTable::PageVersions
            }
            Self::PagePublicLinkUpsert(_)
            | Self::PagePublicLinkDelete(_)
            | Self::PagePublicLinkRevoke { .. } => ProjectionTable::PagePublicLinks,
            Self::BotTemplateLinkUpsert { .. }
            | Self::BotTemplateLinkRevoke { .. }
            | Self::BotTemplateLinkDelete(_) => ProjectionTable::BotTemplateLinks,
            Self::CompactionBotDelete { .. }
            | Self::CompactionScopeDelete { .. }
            | Self::CompactionUpsert(_)
            | Self::CompactionDelete { .. } => ProjectionTable::Compactions,
            Self::TaskUpsert(_) | Self::TaskDelete(_) | Self::TaskScopeDelete { .. } => {
                ProjectionTable::Tasks
            }
            Self::AutomationFiringUpsert(_) => ProjectionTable::AutomationFirings,
            Self::GroupBotActivityUpsert(_) => ProjectionTable::GroupBotActivity,
            Self::MemoryUpsert(_) | Self::MemoryDelete(_) | Self::MemoryBotDelete { .. } => {
                ProjectionTable::Memories
            }
            Self::MemoryTombstoneUpsert(_) | Self::MemoryTombstoneDelete { .. } => {
                ProjectionTable::MemoryTombstones
            }
            Self::RunSteerUpsert(_) => ProjectionTable::RunSteers,
            Self::VaultRequestUpsert(_)
            | Self::VaultRequestDelete(_)
            | Self::VaultRequestBotDelete { .. }
            | Self::VaultRequestScopeDelete { .. } => ProjectionTable::VaultRequests,
            Self::VaultUseUpsert(_) => ProjectionTable::VaultUses,
            Self::BotUpsert(_) | Self::BotDelete(_) => ProjectionTable::Bots,
            Self::ComputerUpsert(_) | Self::ComputerDelete(_) => ProjectionTable::Computers,
            Self::ComputerGrantUpsert(_) | Self::ComputerGrantDelete { .. } => {
                ProjectionTable::ComputerGrants
            }
            Self::ChatUpsert(_) | Self::ChatDelete(_) => ProjectionTable::Chats,
            Self::GroupUpsert(_) | Self::GroupDelete(_) => ProjectionTable::Groups,
            Self::GroupMemberUpsert(_) | Self::GroupMembersDelete { .. } => {
                ProjectionTable::GroupMembers
            }
            Self::BoardUpsert(_) | Self::BoardDelete(_) => ProjectionTable::Boards,
            Self::BoardGrantUpsert(_) | Self::BoardGrantsDelete { .. } => {
                ProjectionTable::BoardGrants
            }
            Self::AutomationUpsert(_) | Self::AutomationDelete(_) => ProjectionTable::Automations,
            Self::SpaceSettingsUpsert(_) => ProjectionTable::SpaceSettings,
            Self::SpaceUserUpsert(_) | Self::SpaceUserDelete(_) => ProjectionTable::SpaceUsers,
            Self::ProviderUpsert(_) | Self::ProviderDelete(_) => ProjectionTable::Providers,
            Self::ModelUpsert(_) | Self::ModelDelete(_) => ProjectionTable::Models,
            Self::ApprovalRuleUpsert(_) | Self::ApprovalRuleDelete(_) => {
                ProjectionTable::ApprovalRules
            }
            Self::SkillUpsert(_) | Self::SkillDelete(_) => ProjectionTable::Skills,
            Self::McpUpsert(_) | Self::McpDelete(_) => ProjectionTable::Mcps,
            Self::PluginUpsert(_) | Self::PluginDelete(_) => ProjectionTable::Plugins,
            Self::VaultEntryUpsert(_) | Self::VaultEntryDelete(_) => ProjectionTable::VaultEntries,
            Self::UserPreferenceUpsert(_) | Self::UserPreferenceDelete(_) => {
                ProjectionTable::UserPreferences
            }
            Self::NotificationMuteUpsert(_) | Self::NotificationMuteDelete { .. } => {
                ProjectionTable::NotificationMutes
            }
            Self::ApprovalExceptionUpsert(_) | Self::ApprovalExceptionDelete { .. } => {
                ProjectionTable::ApprovalExceptions
            }
            Self::LabsOverrideUpsert(_) | Self::LabsOverrideDelete { .. } => {
                ProjectionTable::LabsOverrides
            }
            Self::FirstUseConsentUpsert(_) | Self::FirstUseConsentDelete { .. } => {
                ProjectionTable::FirstUseConsents
            }
            Self::ScriptRunConsentUpsert(_) | Self::ScriptRunConsentDelete { .. } => {
                ProjectionTable::ScriptRunConsents
            }
            Self::OwnerComputerConsentUpsert(_) | Self::OwnerComputerConsentDelete { .. } => {
                ProjectionTable::OwnerComputerConsents
            }
            Self::ScreenGenerationUpsert(_) | Self::ScreenGenerationDelete { .. } => {
                ProjectionTable::ScreenGenerations
            }
            Self::ScreenMoveUpsert(_) | Self::ScreenMoveDelete(_) => ProjectionTable::ScreenMoves,
            Self::ActiveRunUpsert(_)
            | Self::ActiveRunDelete(_)
            | Self::ActiveRunScopeDelete { .. } => ProjectionTable::ActiveRuns,
            Self::ActiveRunEntryUpsert(_)
            | Self::ActiveRunEntryDelete { .. }
            | Self::ActiveRunEntriesDelete { .. }
            | Self::ActiveRunEntriesScopeDelete { .. } => ProjectionTable::ActiveRunEntries,
            Self::BotWorkspaceDirReservationUpsert { .. }
            | Self::BotWorkspaceDirComputerDelete { .. } => {
                ProjectionTable::BotWorkspaceDirReservations
            }
        }
    }

    pub fn key(&self) -> ProjectionRowKey {
        match self {
            Self::MessageUpsert(row) => row.key(),
            Self::MessageDelete(id) => ProjectionRowKey::text(ProjectionTable::Messages, *id),
            Self::MessageScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::Messages,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::GroupThreadsDelete { group_id } => ProjectionRowKey {
                table: ProjectionTable::Threads,
                parts: vec![ProjectionKey::Reconcile(format!("group:{group_id}"))],
            },
            Self::ApprovalBotDelete { bot_id } => ProjectionRowKey {
                table: ProjectionTable::Approvals,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::ApprovalScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::Approvals,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::QuestionScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::Questions,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::CompactionBotDelete { bot_id } => ProjectionRowKey {
                table: ProjectionTable::Compactions,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::CompactionScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::Compactions,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::MessageCompaction {
                chat_id,
                boundary_seq,
                ..
            } => ProjectionRowKey {
                table: ProjectionTable::Messages,
                parts: vec![
                    ProjectionKey::Text(chat_id.to_string()),
                    ProjectionKey::Integer(boundary_seq.as_i64()),
                ],
            },
            Self::ThreadUpsert(row) => row.key(),
            Self::ThreadDelete(id) | Self::RefreshThreadRunStatus { thread_id: id, .. } => {
                ProjectionRowKey::text(ProjectionTable::Threads, *id)
            }
            Self::FileUpsert(row) => row.key(),
            Self::FileDelete(id) => ProjectionRowKey::text(ProjectionTable::Files, *id),
            Self::FileScopeUpsert(row) => row.key(),
            Self::FileScopeDelete { chat_id, file_id } => ProjectionRowKey {
                table: ProjectionTable::FileScopes,
                parts: vec![
                    ProjectionKey::Text(chat_id.to_string()),
                    ProjectionKey::Text(file_id.to_string()),
                ],
            },
            Self::RunUpsert(row) => row.key(),
            Self::RunDelete { run_id, .. } | Self::ResolveRunThread { run_id, .. } => {
                ProjectionRowKey::text(ProjectionTable::Runs, *run_id)
            }
            Self::RunScopeDelete { scope } => ProjectionRowKey {
                table: ProjectionTable::Runs,
                parts: vec![ProjectionKey::Reconcile(scope.key())],
            },
            Self::BotUsageTotalDelta { run, .. } => ProjectionRowKey {
                table: ProjectionTable::BotUsageTotals,
                parts: vec![ProjectionKey::Reconcile(format!("run:{run}"))],
            },
            Self::RunActionsReconcile { run_id, .. } => ProjectionRowKey {
                table: ProjectionTable::Actions,
                parts: vec![ProjectionKey::Reconcile(run_id.to_string())],
            },
            Self::RunClearScreenshotGenerations { run_id } => ProjectionRowKey {
                table: ProjectionTable::Actions,
                parts: vec![ProjectionKey::Reconcile(format!(
                    "clear_screenshots:{run_id}"
                ))],
            },
            Self::ActionUpsert(row) => row.key(),
            Self::ApprovalUpsert(row) => row.key(),
            Self::ApprovalDelete(id) => ProjectionRowKey::text(ProjectionTable::Approvals, *id),
            Self::QuestionUpsert(row) => row.key(),
            Self::QuestionDelete(id) => ProjectionRowKey::text(ProjectionTable::Questions, *id),
            Self::PageUpsert(row) => row.key(),
            Self::PageDelete(id) => ProjectionRowKey::text(ProjectionTable::Pages, *id),
            Self::PageBotDelete { bot_id, .. } => ProjectionRowKey {
                table: ProjectionTable::Pages,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::PageVersionsDelete(id) => ProjectionRowKey {
                table: ProjectionTable::PageVersions,
                parts: vec![ProjectionKey::Text(id.to_string())],
            },
            Self::PageVersionUpsert(row) => row.key(),
            Self::PagePublicLinkUpsert(row) => row.key(),
            Self::PagePublicLinkDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::PagePublicLinks, *id)
            }
            Self::PagePublicLinkRevoke { page, .. } => ProjectionRowKey {
                table: ProjectionTable::PagePublicLinks,
                parts: vec![ProjectionKey::Text(page.to_string())],
            },
            Self::BotTemplateLinkUpsert { row, .. } => row.key(),
            Self::BotTemplateLinkRevoke { bot, .. } => {
                ProjectionRowKey::text(ProjectionTable::BotTemplateLinks, *bot)
            }
            Self::BotTemplateLinkDelete(bot) => {
                ProjectionRowKey::text(ProjectionTable::BotTemplateLinks, *bot)
            }
            Self::CompactionUpsert(row) => row.key(),
            Self::CompactionDelete {
                chat_id,
                thread_key,
                bot_id,
            } => ProjectionRowKey {
                table: ProjectionTable::Compactions,
                parts: vec![
                    ProjectionKey::Text(chat_id.to_string()),
                    ProjectionKey::Text(thread_key.clone()),
                    ProjectionKey::Text(bot_id.to_string()),
                ],
            },
            Self::TaskUpsert(row) => row.key(),
            Self::TaskDelete(id) => ProjectionRowKey::text(ProjectionTable::Tasks, *id),
            Self::TaskScopeDelete { group_id } => ProjectionRowKey {
                table: ProjectionTable::Tasks,
                parts: vec![ProjectionKey::Reconcile(format!("group:{group_id}"))],
            },
            Self::AutomationFiringUpsert(row) => row.key(),
            Self::GroupBotActivityUpsert(row) => row.key(),
            Self::MemoryUpsert(row) => row.key(),
            Self::MemoryDelete(id) => ProjectionRowKey::text(ProjectionTable::Memories, *id),
            Self::MemoryBotDelete { bot_id } => ProjectionRowKey {
                table: ProjectionTable::Memories,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::MemoryTombstoneUpsert(row) => row.key(),
            Self::MemoryTombstoneDelete {
                bot_id,
                scope,
                scope_id,
                acting_user_id,
                match_hash,
            } => ProjectionRowKey {
                table: ProjectionTable::MemoryTombstones,
                parts: vec![
                    ProjectionKey::Text(bot_id.to_string()),
                    ProjectionKey::Text(scope.as_str().to_owned()),
                    ProjectionKey::Text(scope_id.clone()),
                    ProjectionKey::Text(acting_user_id.clone()),
                    ProjectionKey::Text(match_hash.clone()),
                ],
            },
            Self::RunSteerUpsert(row) => row.key(),
            Self::VaultRequestUpsert(row) => row.key(),
            Self::VaultRequestDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::VaultRequests, *id)
            }
            Self::VaultRequestBotDelete { bot_id } => ProjectionRowKey {
                table: ProjectionTable::VaultRequests,
                parts: vec![ProjectionKey::Reconcile(format!("bot:{bot_id}"))],
            },
            Self::VaultRequestScopeDelete { chat_id } => ProjectionRowKey {
                table: ProjectionTable::VaultRequests,
                parts: vec![ProjectionKey::Reconcile(format!("chat:{chat_id}"))],
            },
            Self::VaultUseUpsert(row) => row.key(),
            Self::BotUpsert(row) => row.key(),
            Self::BotDelete(id) => ProjectionRowKey::text(ProjectionTable::Bots, *id),
            Self::ComputerUpsert(row) => row.key(),
            Self::ComputerDelete(id) => ProjectionRowKey::text(ProjectionTable::Computers, *id),
            Self::ComputerGrantUpsert(row) => row.key(),
            Self::ComputerGrantDelete {
                computer_id,
                bot_id,
            } => ProjectionRowKey {
                table: ProjectionTable::ComputerGrants,
                parts: vec![
                    ProjectionKey::Text(computer_id.to_string()),
                    ProjectionKey::Text(bot_id.to_string()),
                ],
            },
            Self::ChatUpsert(row) => row.key(),
            Self::ChatDelete(id) => ProjectionRowKey::text(ProjectionTable::Chats, *id),
            Self::GroupUpsert(row) => row.key(),
            Self::GroupDelete(id) => ProjectionRowKey::text(ProjectionTable::Groups, *id),
            Self::GroupMemberUpsert(row) => row.key(),
            Self::GroupMembersDelete { group_id } => ProjectionRowKey {
                table: ProjectionTable::GroupMembers,
                parts: vec![ProjectionKey::Reconcile(format!("group:{group_id}"))],
            },
            Self::BoardUpsert(row) => row.key(),
            Self::BoardDelete(id) => ProjectionRowKey::text(ProjectionTable::Boards, *id),
            Self::BoardGrantUpsert(row) => row.key(),
            Self::BoardGrantsDelete { board_id } => ProjectionRowKey {
                table: ProjectionTable::BoardGrants,
                parts: vec![ProjectionKey::Reconcile(format!("board:{board_id}"))],
            },
            Self::AutomationUpsert(row) => row.key(),
            Self::AutomationDelete(id) => ProjectionRowKey::text(ProjectionTable::Automations, *id),
            Self::SpaceSettingsUpsert(row) => row.key(),
            Self::SpaceUserUpsert(row) => row.key(),
            Self::SpaceUserDelete(id) => ProjectionRowKey::text(ProjectionTable::SpaceUsers, *id),
            Self::ProviderUpsert(row) => row.key(),
            Self::ProviderDelete(id) => ProjectionRowKey::text(ProjectionTable::Providers, *id),
            Self::ModelUpsert(row) => row.key(),
            Self::ModelDelete(id) => ProjectionRowKey::text(ProjectionTable::Models, *id),
            Self::ApprovalRuleUpsert(row) => row.key(),
            Self::ApprovalRuleDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::ApprovalRules, *id)
            }
            Self::SkillUpsert(row) => row.key(),
            Self::SkillDelete(id) => ProjectionRowKey::text(ProjectionTable::Skills, *id),
            Self::McpUpsert(row) => row.key(),
            Self::McpDelete(id) => ProjectionRowKey::text(ProjectionTable::Mcps, *id),
            Self::PluginUpsert(row) => row.key(),
            Self::PluginDelete(id) => ProjectionRowKey::text(ProjectionTable::Plugins, *id),
            Self::VaultEntryUpsert(row) => row.key(),
            Self::VaultEntryDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::VaultEntries, *id)
            }
            Self::UserPreferenceUpsert(row) => row.key(),
            Self::UserPreferenceDelete(id) => {
                ProjectionRowKey::text(ProjectionTable::UserPreferences, *id)
            }
            Self::NotificationMuteUpsert(row) => row.key(),
            Self::NotificationMuteDelete {
                user_id,
                scope_json,
            } => ProjectionRowKey {
                table: ProjectionTable::NotificationMutes,
                parts: vec![
                    ProjectionKey::Text(user_id.to_string()),
                    ProjectionKey::Text(scope_json.clone()),
                ],
            },
            Self::ApprovalExceptionUpsert(row) => row.key(),
            Self::ApprovalExceptionDelete { user_id, id } => ProjectionRowKey {
                table: ProjectionTable::ApprovalExceptions,
                parts: vec![
                    ProjectionKey::Text(user_id.to_string()),
                    ProjectionKey::Text(id.clone()),
                ],
            },
            Self::LabsOverrideUpsert(row) => row.key(),
            Self::LabsOverrideDelete {
                scope,
                user_id,
                flag_key,
            } => ProjectionRowKey {
                table: ProjectionTable::LabsOverrides,
                parts: vec![
                    ProjectionKey::Text(match scope {
                        neha::flags::LabsScope::Space => "space".to_owned(),
                        neha::flags::LabsScope::User => "user".to_owned(),
                    }),
                    ProjectionKey::Text(user_id.map_or_else(String::new, |id| id.to_string())),
                    ProjectionKey::Text(flag_key.clone()),
                ],
            },
            Self::FirstUseConsentUpsert(row) => row.key(),
            Self::FirstUseConsentDelete {
                bot_id,
                user_id,
                computer_id,
            } => ProjectionRowKey {
                table: ProjectionTable::FirstUseConsents,
                parts: vec![
                    ProjectionKey::Text(bot_id.to_string()),
                    ProjectionKey::Text(user_id.to_string()),
                    ProjectionKey::Text(computer_id.to_string()),
                ],
            },
            Self::ScriptRunConsentUpsert(row) => row.key(),
            Self::ScriptRunConsentDelete {
                bot_id,
                user_id,
                skill_id,
                script,
            } => ProjectionRowKey {
                table: ProjectionTable::ScriptRunConsents,
                parts: vec![
                    ProjectionKey::Text(bot_id.to_string()),
                    ProjectionKey::Text(user_id.to_string()),
                    ProjectionKey::Text(skill_id.to_string()),
                    ProjectionKey::Text(script.clone()),
                ],
            },
            Self::OwnerComputerConsentUpsert(row) => row.key(),
            Self::OwnerComputerConsentDelete {
                owner_id,
                computer_id,
            } => ProjectionRowKey {
                table: ProjectionTable::OwnerComputerConsents,
                parts: vec![
                    ProjectionKey::Text(owner_id.to_string()),
                    ProjectionKey::Text(computer_id.to_string()),
                ],
            },
            Self::ScreenGenerationUpsert(row) => row.key(),
            Self::ScreenGenerationDelete {
                computer_id,
                bot_key,
            } => ProjectionRowKey {
                table: ProjectionTable::ScreenGenerations,
                parts: vec![
                    ProjectionKey::Text(computer_id.to_string()),
                    ProjectionKey::Text(bot_key.clone()),
                ],
            },
            Self::ScreenMoveUpsert(row) => row.key(),
            Self::ScreenMoveDelete(id) => ProjectionRowKey::text(ProjectionTable::ScreenMoves, *id),
            Self::ActiveRunUpsert(row) => row.key(),
            Self::ActiveRunDelete(id) => ProjectionRowKey::text(ProjectionTable::ActiveRuns, *id),
            Self::ActiveRunScopeDelete { scope } => ProjectionRowKey {
                table: ProjectionTable::ActiveRuns,
                parts: vec![ProjectionKey::Reconcile(scope.key())],
            },
            Self::ActiveRunEntryUpsert(row) => row.key(),
            Self::ActiveRunEntryDelete {
                run_id,
                entry_kind,
                entry_key,
            } => ProjectionRowKey {
                table: ProjectionTable::ActiveRunEntries,
                parts: vec![
                    ProjectionKey::Text(run_id.to_string()),
                    ProjectionKey::Text((*entry_kind).to_owned()),
                    ProjectionKey::Text(entry_key.clone()),
                ],
            },
            Self::ActiveRunEntriesDelete { run_id } => ProjectionRowKey {
                table: ProjectionTable::ActiveRunEntries,
                parts: vec![ProjectionKey::Reconcile(format!("run:{run_id}"))],
            },
            Self::ActiveRunEntriesScopeDelete { scope } => ProjectionRowKey {
                table: ProjectionTable::ActiveRunEntries,
                parts: vec![ProjectionKey::Reconcile(format!("scope:{}", scope.key()))],
            },
            Self::BotWorkspaceDirReservationUpsert {
                computer, folder, ..
            } => ProjectionRowKey {
                table: ProjectionTable::BotWorkspaceDirReservations,
                parts: vec![
                    ProjectionKey::Text(computer.to_string()),
                    ProjectionKey::Text(folder.clone()),
                ],
            },
            Self::BotWorkspaceDirComputerDelete { computer } => ProjectionRowKey {
                table: ProjectionTable::BotWorkspaceDirReservations,
                parts: vec![ProjectionKey::Reconcile(format!("computer:{computer}"))],
            },
        }
    }

    pub fn row(&self) -> Option<&dyn ProjectionRow> {
        match self {
            Self::MessageUpsert(row) => Some(row.as_ref()),
            Self::ThreadUpsert(row) => Some(row.as_ref()),
            Self::FileUpsert(row) => Some(row.as_ref()),
            Self::FileScopeUpsert(row) => Some(row.as_ref()),
            Self::RunUpsert(row) => Some(row.as_ref()),
            Self::ActionUpsert(row) => Some(row.as_ref()),
            Self::ApprovalUpsert(row) => Some(row.as_ref()),
            Self::QuestionUpsert(row) => Some(row.as_ref()),
            Self::PageUpsert(row) => Some(row.as_ref()),
            Self::PageVersionUpsert(row) => Some(row.as_ref()),
            Self::PagePublicLinkUpsert(row) => Some(row.as_ref()),
            Self::CompactionUpsert(row) => Some(row.as_ref()),
            Self::TaskUpsert(row) => Some(row.as_ref()),
            Self::AutomationFiringUpsert(row) => Some(row.as_ref()),
            Self::GroupBotActivityUpsert(row) => Some(row.as_ref()),
            Self::MemoryUpsert(row) => Some(row.as_ref()),
            Self::MemoryTombstoneUpsert(row) => Some(row.as_ref()),
            Self::RunSteerUpsert(row) => Some(row.as_ref()),
            Self::VaultRequestUpsert(row) => Some(row.as_ref()),
            Self::VaultUseUpsert(row) => Some(row.as_ref()),
            Self::BotUpsert(row) => Some(row.as_ref()),
            Self::ComputerUpsert(row) => Some(row.as_ref()),
            Self::ComputerGrantUpsert(row) => Some(row.as_ref()),
            Self::ChatUpsert(row) => Some(row.as_ref()),
            Self::GroupUpsert(row) => Some(row.as_ref()),
            Self::GroupMemberUpsert(row) => Some(row.as_ref()),
            Self::BoardUpsert(row) => Some(row.as_ref()),
            Self::BoardGrantUpsert(row) => Some(row.as_ref()),
            Self::AutomationUpsert(row) => Some(row.as_ref()),
            Self::SpaceSettingsUpsert(row) => Some(row.as_ref()),
            Self::SpaceUserUpsert(row) => Some(row.as_ref()),
            Self::ProviderUpsert(row) => Some(row.as_ref()),
            Self::ModelUpsert(row) => Some(row.as_ref()),
            Self::ApprovalRuleUpsert(row) => Some(row.as_ref()),
            Self::SkillUpsert(row) => Some(row.as_ref()),
            Self::McpUpsert(row) => Some(row.as_ref()),
            Self::PluginUpsert(row) => Some(row.as_ref()),
            Self::VaultEntryUpsert(row) => Some(row.as_ref()),
            Self::UserPreferenceUpsert(row) => Some(row.as_ref()),
            Self::NotificationMuteUpsert(row) => Some(row.as_ref()),
            Self::ApprovalExceptionUpsert(row) => Some(row.as_ref()),
            Self::LabsOverrideUpsert(row) => Some(row.as_ref()),
            Self::FirstUseConsentUpsert(row) => Some(row.as_ref()),
            Self::ScriptRunConsentUpsert(row) => Some(row.as_ref()),
            Self::OwnerComputerConsentUpsert(row) => Some(row.as_ref()),
            Self::ScreenGenerationUpsert(row) => Some(row.as_ref()),
            Self::ScreenMoveUpsert(row) => Some(row.as_ref()),
            Self::ActiveRunUpsert(row) => Some(row.as_ref()),
            Self::ActiveRunEntryUpsert(row) => Some(row.as_ref()),
            _ => None,
        }
    }
}
