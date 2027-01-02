use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use ts_rs::TS;

use crate::computer::ComputerMcpServerConfigInput;
use crate::id::Id;
use crate::memory::{MemoryKind, MemoryScope};
pub use crate::record::QuestionAnswer;
use crate::record::{
    ApprovalMode, ComputerUpdatePolicy, GroupBotSubscription, GroupMemberRef, GroupPrincipal,
    GroupRole, InFlightMode, LocalExecutionPolicy, McpScope, OAuthTokenAuthMethod,
    OutgoingDraftValues, PageAccess, RuleEffect, TaskState,
};
use crate::seq::Seq;

use super::{
    AutomationCreate, AutomationFire, AutomationWebhookSecretGenerate, AutomationWebhookTest,
    BackgroundProcessInspect, BackgroundProcessList, BackgroundProcessStop, BotActiveRuns,
    BotCreate, BotSharing, BotTempChatCreate, BotTempChatRevoke, BotTempChatStatus,
    BotTemplateExport, BotTemplateImport, BotTemplatePreview, BotTemplatePublish,
    BotTemplateRevoke, BotTemplateStatus, BotUpdate, CatalogSearch, ComputerCreate,
    ComputerSshCreate, ComputerSshProbe, ComputerSshUpdate, ComputerUpdate, DeferredWakeCancel,
    DeferredWakeList, EntityResolve, GroupCreate, GroupUpdate, LabsSet, LibraryPageCursor,
    LibraryPinKind, McpAdd, McpAppCall, McpAppResource, McpDisconnect, McpSignInStart, MessageSend,
    ModelOverrideField, ModelSet, ModelSetEnabled, ProviderAdd, ProviderConnect, ProviderEdit,
    ProviderPreview, ProviderProtocol, ProviderTest, RunItemDetail, RunList, RunTrace, Search,
    SkillAdd, SkillDraftConfirm, SkillDraftDismiss, SkillDraftShow, SkillSaveUndo, SkillUpdate,
    SpaceQuotaDefaultSet, SpaceQuotaMemberSet, StoredWebSearchConfig, TaskStatusThreadTarget,
    UsageSummaryRequest, VaultSecret, VaultSet, VaultSubmission, VaultUpdate,
};

/// Which archived Tasks or Threads a list read returns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFilter {
    /// Return only active items; this is the default.
    #[default]
    Exclude,
    /// Return only archived items.
    Only,
    /// Return both active and archived items.
    Include,
}
// The pagination limits `CommandCall`'s doc links name live in the
// facade module; rustdoc resolves intra-doc links in this module's
// scope, and the doc comments stay byte-identical because ts-rs copies
// them into surface.ts.
#[cfg(doc)]
use super::{
    DEFAULT_GROUP_THREAD_LIST_LIMIT, MAX_FILE_LIST_LIMIT, MAX_GROUP_THREAD_IDS,
    MAX_GROUP_THREAD_LIST_LIMIT, MAX_LIBRARY_ITEMS, MAX_SUBAGENT_LIST_LIMIT, MAX_TASK_LIST_LIMIT,
};

/// A command and its parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "name", content = "args", rename_all = "snake_case")]
pub enum CommandCall {
    /// Lists the caller's current notification mute projection.
    NotificationList,
    /// Changes one of the caller's recorded notification mutes.
    NotificationMute {
        /// The Space, Group, or Bot to mute or unmute.
        scope: crate::record::NotificationScope,
        /// Whether notifications for this scope are muted.
        muted: bool,
    },
    /// Lists the caller's recorded sending preferences.
    PreferenceList,
    /// Changes how the caller's next Message behaves while its Bot works.
    PreferenceSet {
        /// The mode a send uses unless that send names one.
        in_flight_mode: InFlightMode,
    },
    /// Changes how often the caller's Bots ask before acting.
    PreferenceApprovalModeSet {
        /// The mode the caller's Bots use unless a later change replaces it.
        approval_mode: ApprovalMode,
    },
    /// Adds a plain-language approval exception for every Bot of the caller.
    ApprovalExceptionAdd {
        /// Whether matching actions ask first or need not ask in Auto review.
        effect: RuleEffect,
        /// The User's plain-language rule.
        text: String,
    },
    /// Removes one of the caller's stored approval exceptions.
    ApprovalExceptionRemove {
        /// The stored exception identifier, or the built-in payment exception.
        id: String,
    },
    /// Turns one of the caller's approval exceptions on or off.
    ApprovalExceptionToggle {
        /// The stored exception identifier, or the built-in payment exception.
        id: String,
        /// Whether the exception is enabled.
        enabled: bool,
    },
    /// Chooses the Model Auto review calls for the Space, or clears it.
    SpaceReviewModelSet {
        /// The Space or Deployment Model to review with, or `None` to follow
        /// the Space's default resolution.
        model: Option<Id>,
    },
    /// Reports this desktop session's active conversation lease.
    PresenceReport {
        /// Whether the client is visible and focused.
        active: bool,
        /// The Conversation currently in view, when active.
        conversation: Option<Id>,
        /// The Thread currently in view inside `conversation`, when active.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        thread: Option<Id>,
    },
    /// Lists the caller's persisted Conversation and Thread read watermarks
    /// along with authoritative direct-unread projections.
    ReadStateList,
    /// Advances the caller's persisted read watermark for one Conversation or
    /// Thread and clears any manual-unread marker on it.
    ReadMark {
        /// The Conversation being marked read.
        conversation: Id,
        /// The Thread inside `conversation`, when marking a Thread read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        thread: Option<Id>,
        /// The record cursor the User has read through.
        seq: Seq,
    },
    /// Sets or clears a manual-unread marker on one Conversation or Thread.
    ReadMarkUnread {
        /// The Conversation being marked unread or read.
        conversation: Id,
        /// The Thread inside `conversation`, when targeting a Thread.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        thread: Option<Id>,
        /// Whether the manual-unread marker is set; defaults to `true`.
        #[serde(default = "default_read_mark_unread")]
        unread: bool,
    },
    /// Marks every active Thread in one Group or Board read up to its latest
    /// activity cursor.
    ReadMarkAllThreads {
        /// The Group or Board whose Threads are marked read.
        conversation: Id,
    },
    /// Lists the Automation the caller may manage.
    AutomationList {
        /// The Bot whose Automation to list; absent lists every Automation
        /// of the Bots the caller may use.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        bot: Option<Id>,
    },
    /// Creates an Automation for a Bot the caller may use.
    AutomationCreate(AutomationCreate),
    /// Changes an Automation. Only its creator or the Bot owner may.
    AutomationUpdate(crate::record::AutomationUpdate),
    /// Removes an Automation. Only its creator or the Bot owner may.
    AutomationRemove {
        /// The Automation to remove.
        work: Id,
    },
    /// Runs an Automation once now, under the usual firing limits.
    AutomationRun {
        /// The Automation to run.
        work: Id,
    },
    /// Lists an Automation's recent firings, newest first.
    AutomationHistory {
        /// The Automation whose history to read.
        work: Id,
        /// The maximum number of firings; absent means 20 and the cap is 20.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    /// Issues or rotates one Webhook Automation's access secret. The response
    /// carries the plaintext secret exactly once.
    AutomationWebhookSecretGenerate(AutomationWebhookSecretGenerate),
    /// Replays one sample payload through a Webhook Automation's real
    /// untrusted-source admission path without an external HTTP request.
    AutomationWebhookTest(AutomationWebhookTest),
    /// Fires a Webhook Automation from the authenticated local Session.
    AutomationFire(AutomationFire),
    /// Connects a Provider to the Space.
    ProviderAdd(ProviderAdd),
    /// Connects a known vendor whose preset comes from the catalog.
    ProviderConnect(ProviderConnect),
    /// Discovers the Models a Provider offers now.
    ProviderRefresh {
        /// The Provider to refresh.
        provider: Id,
    },
    /// Changes a Provider's own fields.
    ProviderEdit(ProviderEdit),
    /// Removes a Provider and the Models it offers.
    ProviderRemove {
        /// The Provider to remove.
        provider: Id,
    },
    /// Lists every Provider the catalog knows.
    CatalogList,
    /// Shows the Models a catalog vendor would resolve to, without writing.
    CatalogShow {
        /// The catalog vendor id, such as `deepseek`.
        vendor: String,
        /// The protocol to resolve the Models for; absent uses the vendor's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        protocol: Option<ProviderProtocol>,
    },
    /// Searches deduplicated catalog Model specs for filling in custom Models.
    CatalogSearch(CatalogSearch),
    /// Shows the catalog's cache state.
    CatalogStatus,
    /// Fetches the catalog again.
    CatalogRefresh,
    /// Lists the Space's Providers.
    ProviderList,
    /// Lists the Space's Models.
    ModelList,
    /// Makes a Model the Space's default.
    ModelDefault {
        /// The Model the Space uses by default from now on.
        model: Id,
    },
    /// States fields of one Model, leaving every other field inherited.
    ModelSet(ModelSet),
    /// Enables or disables several Models of one Provider in one write.
    ModelSetEnabled(ModelSetEnabled),
    /// Clears stated fields of one Model, restoring what it inherits.
    ModelReset {
        /// The Model to reset.
        model: Id,
        /// The fields to clear; empty clears every field.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fields: Vec<ModelOverrideField>,
    },
    /// Resolves a Provider's Models without writing a Provider or a key.
    ProviderPreview(ProviderPreview),
    /// Probes a saved Provider or an unsaved draft without writing anything.
    ProviderTest(ProviderTest),
    /// Reads aggregated Usage, cost, and cache savings for the caller or Space.
    UsageSummary(UsageSummaryRequest),
    /// Reads the caller's monthly quota status and the Space's Deployment credit.
    QuotaStatus,
    /// Reads Space Member monthly quota configuration and current-month spend.
    SpaceQuotaGet,
    /// Sets or clears the Space's default monthly Member spending limit.
    SpaceQuotaDefaultSet(SpaceQuotaDefaultSet),
    /// Sets or clears one User's monthly spending limit override.
    SpaceQuotaMemberSet(SpaceQuotaMemberSet),
    /// Adds a real Computer the User just paired.
    ComputerAdd {
        /// The pairing code the machine showed.
        code: String,
        /// Whether to grant the caller's existing Primary Bot access. Settings
        /// pairs without an implicit grant and chooses a Bot afterward; an
        /// omitted field keeps the grant for older callers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        grant_primary: Option<bool>,
    },
    /// Lists the caller's Computers.
    ComputerList,
    /// Lists the background processes the caller may see.
    #[serde(alias = "process_session_list")]
    BackgroundProcessList(BackgroundProcessList),
    /// Reads one background process's terminal or stream.
    #[serde(alias = "process_session_inspect")]
    BackgroundProcessInspect(BackgroundProcessInspect),
    /// Stops one background process.
    #[serde(alias = "process_session_stop")]
    BackgroundProcessStop(BackgroundProcessStop),
    /// Lists pending deferred self-wakes for a Conversation or Thread.
    DeferredWakeList(DeferredWakeList),
    /// Cancels pending deferred self-wakes for a Conversation or Thread.
    DeferredWakeCancel(DeferredWakeCancel),
    /// Creates a Hosted Computer.
    ComputerCreate(ComputerCreate),
    /// Changes who may use a Computer.
    ComputerUpdate(ComputerUpdate),
    /// Chooses whether the Space asks before updating one of the caller's
    /// Local Computers or updates it when it is idle.
    ///
    /// Only the Computer's owner may set it, and only a Local Computer has an
    /// update policy. Another Member, including an Admin, is refused as if the
    /// Computer did not exist.
    ComputerSetUpdatePolicy {
        /// The Local Computer whose policy changes.
        computer: Id,
        /// The policy the owner chose.
        policy: ComputerUpdatePolicy,
    },
    /// Starts updating one of the caller's Local Computers to the Space's
    /// target version.
    ///
    /// Only the Computer's owner may start an update. The command answers once
    /// the update is dispatched, not when it finishes: the returned view
    /// reports `updating`, and a client follows the Computer's progress until
    /// it reports a terminal stage. An offline Computer, a daemon that cannot
    /// update itself, or a Space with no package for the machine is refused.
    ComputerApplyUpdate {
        /// The Local Computer to update.
        computer: Id,
    },
    /// Chooses how much the caller's Bots may do natively on one of their
    /// Local Computers.
    ComputerExecutionPolicySet {
        /// The Local Computer whose policy changes.
        computer: Id,
        /// The policy the owner chose.
        policy: LocalExecutionPolicy,
    },
    /// Withdraws one application's grant on one of the caller's Local Computers.
    ///
    /// Only the Computer's owner may revoke an application grant. Revoking an
    /// application that is not granted succeeds without writing another event.
    ComputerAppGrantRevoke {
        /// The Local Computer whose application grant is withdrawn.
        computer: Id,
        /// The application's canonical id.
        app_id: String,
    },
    /// Chooses whether bringing an allowed application to the foreground asks
    /// first on one of the caller's Local Computers.
    ///
    /// Only the Computer's owner may set this policy. Repeating the current
    /// value succeeds without writing another event.
    ComputerAppForegroundPolicySet {
        /// The Local Computer whose foreground policy changes.
        computer: Id,
        /// Whether foreground consent is required before an application takes focus.
        require_foreground_consent: bool,
    },
    /// Asks one of the caller's Local Computers to show its permission guide
    /// or open the operating system's permission settings for a permission
    /// the Computer reported as missing.
    ComputerPermissionRequest {
        /// The Local Computer.
        computer: Id,
        /// The permission kind the Computer reported, such as `accessibility`
        /// or `screen_recording`.
        permission: String,
        /// Whether to open the operating system's settings directly instead
        /// of showing the guided prompt.
        open_settings: bool,
    },
    /// Reads the Computer-local MCP servers one of the caller's Computers
    /// has configured.
    ///
    /// Only the Computer's owner may read its local configuration; another
    /// Member, including an Admin, is refused as if the Computer did not
    /// exist. The configuration never enters the Space's Record.
    ComputerMcpConfigGet {
        /// The Computer whose local MCP servers to read.
        computer: Id,
    },
    /// Replaces the Computer-local MCP servers one of the caller's Computers
    /// has configured.
    ///
    /// Only the Computer's owner may change its local configuration. The
    /// complete table travels, so a field the editing form does not change
    /// (such as a working directory or a timeout override) survives a round
    /// trip. The daemon validates, saves, and hot-reloads the configuration;
    /// nothing is written to the Space's Record.
    ComputerMcpConfigSet {
        /// The Computer whose local MCP servers change.
        computer: Id,
        /// The complete server table the owner chose.
        servers: Vec<ComputerMcpServerConfigInput>,
    },
    /// Tests one configured Computer-local MCP server by listing its tools over
    /// the Computer's daemon channel.
    ///
    /// Only the Computer's owner may test its local MCP servers; another
    /// Member, including an Admin, is refused as if the Computer did not
    /// exist. Only a server already saved on the Computer may be tested.
    ComputerMcpTest {
        /// The Computer whose local MCP server to test.
        computer: Id,
        /// The configured server's name.
        server: String,
    },
    /// Renames a Desktop.
    ComputerRename {
        /// The Desktop.
        computer: Id,
        /// Its new name.
        name: String,
    },
    /// Clears a Hosted Computer's Workspace.
    ComputerReset {
        /// The Hosted Computer to reset.
        computer: Id,
    },
    /// Revokes a Local Computer's credential and disconnects its daemon.
    ComputerRevoke {
        /// The Local Computer to revoke.
        computer: Id,
    },
    /// Lets one of the caller's Bots use one of their Computers beside its
    /// Home Computer.
    ComputerGrantAdd {
        /// The Computer the Bot may use.
        computer: Id,
        /// The Bot that may use it.
        bot: Id,
    },
    /// Revokes a Bot's use of one of the caller's Computers.
    ComputerGrantRemove {
        /// The Computer the Bot may no longer use.
        computer: Id,
        /// The Bot that may no longer use it.
        bot: Id,
    },
    /// Reads whether this Space runs managed Desktops and how many it allows.
    ComputerCapabilities,
    /// Wakes a worker-backed Desktop.
    ComputerWake {
        /// The Desktop.
        computer: Id,
    },
    /// Stops a worker-backed Desktop.
    ComputerStop {
        /// The Desktop.
        computer: Id,
    },
    /// Lists every Hosted Computer in the Space for its Owner or an Admin.
    ComputerAdminInventory,
    /// Stops any Hosted Computer's worker for the Space Owner or an Admin.
    ComputerAdminStop {
        /// The Computer.
        computer: Id,
    },
    /// Deletes an empty worker-backed Desktop.
    ComputerDelete {
        /// The Desktop.
        computer: Id,
    },
    /// Dials an SSH host once to report its host key and offered sign-in
    /// methods.
    ComputerSshProbe(ComputerSshProbe),
    /// Creates an SSH Computer.
    ComputerSshCreate(ComputerSshCreate),
    /// Changes an SSH Computer's connection settings.
    ComputerSshUpdate(ComputerSshUpdate),
    /// Creates a Bot with its Computer and Chat.
    BotCreate(BotCreate),
    /// Changes a Bot's file access.
    BotUpdate(BotUpdate),
    /// Changes who else may use a Bot.
    BotSharing(BotSharing),
    /// Deletes a Bot the caller owns.
    BotDelete {
        /// The Bot to delete.
        bot: Id,
    },
    /// Moves a Bot to another Computer its owner owns.
    BotMove {
        /// The Bot.
        bot: Id,
        /// The Computer it should work on.
        computer: Id,
    },
    /// Lists the caller's Bots.
    BotList,
    /// Shows one Bot.
    BotShow {
        /// The Bot.
        bot: Id,
    },
    /// Exports one Bot as a `.neha-bot` template file.
    BotTemplateExport(BotTemplateExport),
    /// Previews one `.neha-bot` template against this Space without writing.
    BotTemplatePreview(BotTemplatePreview),
    /// Creates a Bot from one `.neha-bot` template.
    BotTemplateImport(BotTemplateImport),
    /// Publishes or updates the public read-only link for a Bot's template.
    BotTemplatePublish(BotTemplatePublish),
    /// Shows one Bot's public template link state to its owner.
    BotTemplateStatus(BotTemplateStatus),
    /// Revokes one Bot's public template link.
    BotTemplateRevoke(BotTemplateRevoke),
    /// Creates or reads an active 24-hour temporary chat link for one Bot.
    BotTempChatCreate(BotTempChatCreate),
    /// Shows one Bot's temporary chat link state to its owner.
    BotTempChatStatus(BotTempChatStatus),
    /// Revokes one Bot's temporary chat link.
    BotTempChatRevoke(BotTempChatRevoke),
    /// Lists the caller's Chats.
    ChatList,
    /// Lists the caller's Chats and Groups.
    ConversationList,
    /// Creates a Group.
    GroupCreate(GroupCreate),
    /// Changes a Group's name or discovery description.
    GroupUpdate(GroupUpdate),
    /// Lists the caller's Groups.
    GroupList,
    /// Shows one Group.
    GroupShow {
        /// The Group.
        group: Id,
    },
    /// Sets one principal's role in a Group.
    GroupGrantSet {
        /// The Group.
        group: Id,
        /// The User, Bot, or everyone the role applies to.
        principal: GroupPrincipal,
        /// The role it holds.
        role: GroupRole,
    },
    /// Revokes one principal's role in a Group.
    GroupGrantRevoke {
        /// The Group.
        group: Id,
        /// The User, Bot, or everyone whose role is revoked.
        principal: GroupPrincipal,
    },
    /// Sets how one Bot answers new Messages in a Group.
    GroupBotSubscribe {
        /// The Group.
        group: Id,
        /// The Bot whose subscription changes.
        bot: Id,
        /// How it answers new Messages.
        subscription: GroupBotSubscription,
    },
    /// Lists a container's Threads, most recently active first.
    GroupThreadsList {
        /// The Group or standalone Board.
        group: Id,
        /// Whether to include archived Threads; defaults to excluding them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        archived: Option<ArchiveFilter>,
        /// Maximum number of Threads to return (clamped to
        /// [`MAX_GROUP_THREAD_LIST_LIMIT`]); omitted reads the newest
        /// [`DEFAULT_GROUP_THREAD_LIST_LIMIT`] Threads.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
        /// Keyset cursor: return Threads older than this activity cursor.
        /// `before_seq` and `before_thread` travel together.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before_seq: Option<Seq>,
        /// The Thread id that breaks a tie at `before_seq`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before_thread: Option<Id>,
        /// Read these Threads by id instead of paging the directory; bounded
        /// to [`MAX_GROUP_THREAD_IDS`] ids.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        threads: Option<Vec<Id>>,
    },
    /// Archives or restores one Thread and its bound Task.
    ThreadArchive {
        /// The Group or standalone Board that holds the Thread.
        chat: Id,
        /// The Thread's root Message.
        thread: Id,
        /// True to archive, false to restore.
        archived: bool,
    },
    /// Clears stale work progress on a 1:1 Chat or a plain Group/Board Thread.
    WorkPlanClear {
        /// The 1:1 Chat or the Group or standalone Board.
        chat: Id,
        /// The Group or Board Thread; absent for a 1:1 Chat.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        thread: Option<Id>,
    },
    /// Adds a User or Bot to a Group.
    GroupMemberAdd {
        /// The Group.
        group: Id,
        /// The member to add.
        member: GroupMemberRef,
    },
    /// Removes a User or Bot from a Group.
    GroupMemberRemove {
        /// The Group.
        group: Id,
        /// The member to remove.
        member: GroupMemberRef,
    },
    /// Leaves a Group the caller does not own.
    GroupLeave {
        /// The Group.
        group: Id,
    },
    /// Archives or restores a Group.
    GroupArchive {
        /// The Group.
        group: Id,
        /// True to archive, false to restore.
        archived: bool,
    },
    /// Deletes a Group the caller owns.
    GroupDelete {
        /// The Group.
        group: Id,
    },
    /// Creates a Task in a threaded container, with a new root Message.
    TaskCreate {
        /// The Group or standalone Board.
        group: Id,
        /// The Task's first Message.
        text: String,
        /// An optional short human-readable title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        title: Option<String>,
        /// Optional initial state: `draft` (Backlog alignment) or `ready` (default).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        state: Option<TaskState>,
        /// When creating a `draft` Task with an assignee, start one initial alignment Run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        start_run: Option<bool>,
        /// A named Bot, when the Task names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assignee: Option<Id>,
        /// The labels a Board matches.
        #[serde(default)]
        tags: Vec<String>,
        /// Tasks that must complete first.
        #[serde(default)]
        needs: Vec<Id>,
        /// Optional File ids from a readable Conversation to attach to the new Task's root Message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        file_ids: Option<Vec<Id>>,
        /// Optional originating 1:1 Chat to post a clickable `task_ref` Card back into.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        source_chat: Option<Id>,
    },
    /// Promotes a root Message into a Task in place or on another Board.
    TaskPromote {
        /// The root Message.
        message: Id,
        /// An optional short human-readable title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        title: Option<String>,
        /// Optional initial state: `draft` (Backlog alignment) or `ready` (default).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        state: Option<TaskState>,
        /// A named Bot, when the Task names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assignee: Option<Id>,
        /// The labels a Board matches.
        #[serde(default)]
        tags: Vec<String>,
        /// Tasks that must complete first.
        #[serde(default)]
        needs: Vec<Id>,
        /// The destination Board. Omit to keep the Task in the original Group.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<Id>,
    },
    /// Changes a Task's title, assignee, labels, or dependencies.
    TaskUpdate {
        /// The Task.
        task: Id,
        /// The new human-readable title, when the change sets one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        title: Option<String>,
        /// Whether to clear the explicit title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        clear_title: Option<bool>,
        /// Whether to remove the current assignee.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clear_assignee: Option<bool>,
        /// A named Bot, when the change names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assignee: Option<Id>,
        /// The new labels, when the change replaces them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tags: Option<Vec<String>>,
        /// The new dependencies, when the change replaces them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        needs: Option<Vec<Id>>,
    },
    /// Moves one Task between `draft` (Backlog alignment) and `ready` (released for execution).
    TaskSetState {
        /// The Task.
        task: Id,
        /// Target state (`draft`, `ready`, `in_progress`, or `blocked`).
        state: TaskState,
        /// Optional updated title applied alongside the transition.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        title: Option<String>,
        /// Why the Task enters `blocked` (1 to 160 characters, no control characters).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        reason: Option<String>,
    },
    /// Lists Tasks in a Group or Board.
    TaskList {
        /// A threaded container, when listing its own Tasks.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<Id>,
        /// The Board, when a Board owns the list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<Id>,
        /// Keyset cursor returning Tasks strictly after this Task ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        after_task: Option<Id>,
        /// Maximum number of Tasks to return (clamped to [`MAX_TASK_LIST_LIMIT`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
        /// Whether to include archived Tasks; defaults to excluding them.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        archived: Option<ArchiveFilter>,
    },
    /// Shows one Task.
    TaskShow {
        /// The Task.
        task: Id,
    },
    /// Reads live Task Status hydration for up to 40 Tasks and 40 Threads.
    TaskStatusRefresh {
        /// Task targets to hydrate.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tasks: Option<Vec<Id>>,
        /// Thread targets to hydrate.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        threads: Option<Vec<TaskStatusThreadTarget>>,
    },
    /// Cancels one Task.
    TaskCancel {
        /// The Task.
        task: Id,
    },
    /// Reopens one completed, failed, or canceled Task.
    TaskReopen {
        /// The Task.
        task: Id,
    },
    /// Explicitly marks one Task completed.
    TaskComplete {
        /// The Task.
        task: Id,
        /// An optional short completion summary (1 to 160 characters).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        summary: Option<String>,
    },
    /// Archives or restores one Task through its bound Thread.
    TaskArchive {
        /// The Task.
        task: Id,
        /// True to archive, false to restore.
        archived: bool,
    },
    /// Archives every archivable completed Task in one Group or Board.
    TaskArchiveCompleted {
        /// The Group or standalone Board whose completed Tasks to archive.
        chat: Id,
    },
    /// Creates a Board.
    BoardCreate {
        /// Its name.
        name: String,
        /// A one-line description of what it is for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Users who may post.
        #[serde(default)]
        users: Vec<Id>,
        /// Bots granted access to the Board.
        #[serde(default)]
        bots: Vec<Id>,
        /// The Bots that may claim its Tasks.
        #[serde(default)]
        claimants: Vec<Id>,
        /// The labels its Tasks match.
        #[serde(default)]
        tags: Vec<String>,
        /// Whether every User in the Space may read the Board.
        #[serde(default)]
        public: bool,
    },
    /// Sets one principal's Board Grant.
    BoardGrantSet {
        /// The Board.
        board: Id,
        /// The recipient.
        principal: GroupPrincipal,
        /// The granted role.
        role: GroupRole,
    },
    /// Removes one Board Grant.
    BoardGrantRevoke {
        /// The Board.
        board: Id,
        /// The recipient.
        principal: GroupPrincipal,
    },
    /// Archives or restores a Board.
    BoardArchive {
        /// The Board.
        board: Id,
        /// True to archive, false to restore.
        archived: bool,
    },
    /// Saves a Board's shared Markdown Canvas.
    ///
    /// `expected_revision` is the caller's optimistic lock: it names the
    /// revision the caller read, `0` when no Canvas exists. A save that lost
    /// the race is refused, so concurrent writers never overwrite each other.
    BoardCanvasSave {
        /// The Board.
        board: Id,
        /// The revision the caller read, or zero when no Canvas exists.
        expected_revision: u64,
        /// The new Markdown.
        content: String,
    },
    /// Lists readable Pages and Files in a Board's Library.
    ///
    /// Pinned items are always returned whole; the regular lists page with
    /// `pages_cursor` and `files_cursor`.
    BoardLibrary {
        /// The Board.
        board: Id,
        /// Continues the regular Page list after this Page cursor, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pages_cursor: Option<LibraryPageCursor>,
        /// Continues the regular File list older than this record cursor, when
        /// named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        files_cursor: Option<Seq>,
        /// Maximum number of regular Pages and Files to return (clamped to
        /// [`MAX_LIBRARY_ITEMS`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
    },
    /// Removes a File from a Board's Library.
    BoardFileDelete {
        /// The Board.
        board: Id,
        /// The File to remove.
        file: Id,
    },
    /// Changes a Board.
    BoardUpdate {
        /// The Board.
        board: Id,
        /// Its new name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Its new claimants.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claimants: Option<Vec<Id>>,
        /// Its new labels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tags: Option<Vec<String>>,
        /// Its new one-line description.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Whether the description goes back to none.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clear_description: bool,
    },
    /// Deletes a Board.
    BoardDelete {
        /// The Board.
        board: Id,
    },
    /// Lists the caller's Boards.
    BoardList {
        /// Select archived Boards instead of active Boards.
        #[serde(default)]
        archived: bool,
    },
    /// Shows one Board.
    BoardShow {
        /// The Board.
        board: Id,
    },
    /// Saves a Group's shared Markdown Canvas.
    ///
    /// `expected_revision` is the caller's optimistic lock: it names the
    /// revision the caller read, `0` when no Canvas exists. A save that lost
    /// the race is refused, so concurrent writers never overwrite each other.
    GroupCanvasSave {
        /// The Group.
        group: Id,
        /// The revision the caller read; `0` writes the first Canvas.
        expected_revision: u64,
        /// The whole Canvas, as Markdown; an empty string clears it.
        content: String,
    },
    /// Opens the caller's Chat with a Bot, creating it on first open.
    ChatOpen {
        /// The Bot.
        bot: Id,
    },
    /// Lists a Chat's Files.
    FileList {
        /// The Chat.
        chat: Id,
        /// Keyset cursor returning Files strictly older than this sequence.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before_seq: Option<Seq>,
        /// Maximum number of Files to return (clamped to [`MAX_FILE_LIST_LIMIT`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
    },
    /// Resolves inline entity references to their live readable titles.
    ///
    /// Unauthorized, deleted, and missing entities are omitted uniformly.
    EntityResolve(EntityResolve),
    /// Shows one Page the caller may read.
    PageShow {
        /// The Page.
        page: Id,
    },
    /// Lists a Bot's Pages and delivered Files that the caller may read.
    PageLibrary {
        /// The Bot.
        bot: Id,
    },
    /// Pins or unpins one File or Page in the caller's Library scope.
    LibraryPinSet {
        /// The Bot or Board whose Library holds the item.
        scope: Id,
        /// Whether the item is a File or a Page.
        item_kind: LibraryPinKind,
        /// The pinned File or Page.
        item_id: Id,
        /// Whether the item is pinned or unpinned.
        pinned: bool,
    },
    /// Changes who may read a Page. Only its owner may call this.
    PageSharing {
        /// The Page.
        page: Id,
        /// Who may read it besides the owner.
        access: PageAccess,
    },
    /// Renames a Page. Only its owner may call this.
    PageRename {
        /// The Page.
        page: Id,
        /// Its new title.
        title: String,
    },
    /// Deletes a Page. Only its owner may call this.
    PageDelete {
        /// The Page.
        page: Id,
    },
    /// Enables one revocable public read-only link for a Page. Only its owner
    /// may call this, and only when the deployment configures a public-pages
    /// origin and allows public Page links.
    PagePublicLinkEnable {
        /// The Page.
        page: Id,
    },
    /// Revokes a Page's active public read-only link. Only its owner may call
    /// this.
    PagePublicLinkRevoke {
        /// The Page.
        page: Id,
    },
    /// Reads a Chat's Messages.
    ChatRead {
        /// The Chat.
        chat: Id,
        /// Starts after this cursor (forward catch-up; mutually exclusive with `before_seq`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        from: Option<Seq>,
        /// Reads older Messages strictly before this sequence (mutually exclusive with `from`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before_seq: Option<Seq>,
        /// Maximum number of Messages to return (default 50, max 200).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
        /// Reads one specific Message in this Chat by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        message: Option<Id>,
    },
    /// Reads a Chat's or Group's Messages.
    ConversationRead {
        /// The Conversation.
        conversation: Id,
        /// Starts after this cursor (forward catch-up; mutually exclusive with `before_seq`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        from: Option<Seq>,
        /// Only this Thread's root and replies, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        thread: Option<Id>,
        /// Reads older Messages strictly before this sequence (mutually exclusive with `from`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        before_seq: Option<Seq>,
        /// Maximum number of Messages to return (default 50, max 200).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
        /// Reads only root Messages (omitting Thread replies; mutually exclusive with `thread`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        roots_only: bool,
        /// Reads one specific Message in this Conversation by ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        message: Option<Id>,
    },
    /// Searches the record the caller can read.
    ///
    /// The answer groups the newest matches by kind; `older` widens each
    /// group to older matches, and `before` continues from the `next_cursor`
    /// a previous answer named.
    Search(Search),
    /// Sends a Message to a Chat.
    MessageSend(MessageSend),
    /// Shows one run.
    RunShow {
        /// The run.
        run: Id,
    },
    /// Reads one Run's usage total and the event that last changed it.
    ///
    /// The answer names only the total, sequence, and Run identifier; a long
    /// Run's steps and actions are neither loaded nor copied.
    RunUsage {
        /// The run.
        run: Id,
    },
    /// Reads one Run's current context composition.
    ///
    /// The answer is read-only: nothing is committed, queued, or written.
    RunContext {
        /// The run.
        run: Id,
    },
    /// Stops a run the caller is acting for.
    ///
    /// A stopped run records `neha.run.finished` with status `cancelled`: no
    /// further step, action, or approval runs for it, and its Chat reads idle.
    RunStop {
        /// The run.
        run: Id,
    },
    /// Lists the Runs the caller acts for.
    RunList(RunList),
    /// Reads one Bot's live active main work and concurrency occupancy, scoped
    /// to the Conversations the caller may read.
    BotActiveRuns(BotActiveRuns),
    /// Reads one Run's steps and merged tool calls, one page at a time.
    RunTrace(RunTrace),
    /// Reads one step's reasoning or one action's full input and output.
    RunItemDetail(RunItemDetail),
    /// Lists the Subagents in one Conversation.
    SubagentList {
        /// The Chat or Group.
        chat: Id,
        /// Maximum number of recent Subagent Runs to aggregate (clamped to [`MAX_SUBAGENT_LIST_LIMIT`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limit: Option<usize>,
    },
    /// Shows one Subagent in detail.
    SubagentShow {
        /// The Subagent.
        subagent: Id,
    },
    /// Stops one Subagent's active Run.
    SubagentStop {
        /// The Subagent.
        subagent: Id,
    },
    /// Lists every request that waits for the caller across Chats and Groups.
    ///
    /// The answer is derived from live state: an Approval, Question, Credential
    /// request, or screen takeover request leaves the list as soon as the
    /// record settles it.
    AttentionList,
    /// Dismisses one active soft summon or blocked Task for the caller.
    SummonDismiss {
        /// The summon or blocked Task identifier from `attention_list`.
        summon: Id,
    },
    /// Suggests three starting prompts for an empty Chat with one Bot.
    ///
    /// The answer is read-only: it records no Event, and when no Model can
    /// answer it returns the static fallback suggestions. The command arrived
    /// with protocol version 40, and a client sends it only after a hello at
    /// that version: a Space from before it refuses the handshake, so no
    /// unknown command reaches it and the client keeps its own static copy.
    /// A refusal for any other reason is read as no dynamic suggestions too.
    ChatSuggestions {
        /// The Bot whose empty Chat asks for suggestions.
        bot: Id,
        /// The reader's language, `zh` or `en`; absent reads as `en`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        locale: Option<String>,
    },
    /// Suggests the User's likely next message after a Bot reply.
    ///
    /// The answer is read-only: it records no Event, never enters a Run's
    /// context, and returns no suggestion on any timeout, invalid reply, low
    /// budget, or failed state gate.
    ChatNextPrompt(ChatNextPrompt),
    /// Cancels an in-flight `chat_next_prompt` for one Conversation message.
    ///
    /// This command is a fast read so it never waits behind the slow probe it
    /// cancels.
    ChatNextPromptCancel(ChatNextPromptCancel),
    /// Reads the caller's Primary Bot digest: the count of waiting requests and
    /// recent unread Board Task results, and one short summary when at least two
    /// of them wait.
    ///
    /// A result whose Task last changed before this Space process started
    /// counts as seen; only results that finish while this process runs appear
    /// until the caller acknowledges them.
    ///
    /// The summary is generated by the shared read-only assist helper. Without
    /// a usable Model, or after a timeout, the answer carries a deterministic
    /// summary instead. A call with fewer than two items reads no Model.
    ///
    /// The command arrived with protocol version 41, and version 42 added the
    /// optional `locale`. A client sends the argument frame only after a hello
    /// at that version: an older Space refuses the handshake, so no unknown
    /// command reaches it. The Space still decodes the version-41 frame with
    /// no `args` object.
    DigestSnapshot {
        /// The reader's language, `zh` or `en`; absent reads as `en`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        locale: Option<String>,
    },
    /// Marks every recent Board Task result the caller's digest lists as seen.
    ///
    /// The watermark lives in this Space process's memory: it records no event
    /// and is forgotten when the Space restarts, while the next process's start
    /// cursor keeps older results hidden. Repeating the call with no newer
    /// result only advances the reported time.
    ///
    /// The watermark advances to `up_to_seq`, or to the record's current end
    /// when absent, and never moves backwards. Version 42 added the optional
    /// cursor while the Space still decodes the version-41 frame with no
    /// `args` object.
    DigestAck {
        /// The newest outcome sequence the caller saw; absent marks the
        /// record's current end.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        up_to_seq: Option<Seq>,
    },
    /// Lists the approvals the caller can answer.
    ApprovalList {
        /// Only this Chat's approvals, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<Id>,
    },
    /// Answers an approval.
    ApprovalDecide {
        /// The approval.
        approval: Id,
        /// Whether the action may run.
        allow: bool,
        /// Whether the answer also makes a lasting rule.
        lasting: bool,
        /// The User's edited outgoing draft values, when this card carries one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        outgoing_draft: Option<OutgoingDraftValues>,
    },
    /// Answers or skips a Question.
    QuestionDecide {
        /// The Question.
        question: Id,
        /// The acting User's answer.
        decision: QuestionAnswer,
    },
    /// Lists the Questions of one Conversation the caller can read, with their state.
    QuestionList {
        /// The Chat or Group.
        conversation: Id,
    },
    /// Answers a run's takeover request.
    #[serde(alias = "takeover_decide")]
    ControlDecide {
        /// The run that asked.
        run: Id,
        /// The request the answer is for.
        ///
        /// A run may ask more than once, so an answer names the request it
        /// answers: a delayed answer to an earlier request changes nothing.
        request: Id,
        /// Whether the User takes control of the Bot's screen. A false answer
        /// continues the run without them; after an acceptance it withdraws
        /// the request and continues the run the same way.
        take_control: bool,
        /// Explicit same-machine Local assistance completion: when true on a
        /// Local Computer the owner is sitting in front of, records that the
        /// User handled the request directly and resumes without waiting for a
        /// remote screen claim.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        handled: Option<bool>,
    },
    /// Gives back control of one Bot's screen.
    ///
    /// A terminal client releases the screen its account holds without a
    /// viewer's connection; the run that stood aside for the screen resumes.
    ControlRelease {
        /// The Bot whose screen the caller controls.
        bot: Id,
    },
    /// Lists lasting rules the caller made or can manage.
    RuleList {
        /// Only this Bot's rules, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot: Option<Id>,
    },
    /// Adds a lasting rule.
    RuleAdd {
        /// The Bot it constrains.
        bot: Id,
        /// The Computer whose actions the rule covers.
        ///
        /// Absent covers the Bot's Home Computer only. A Computer tool rule
        /// never crosses to another Computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        computer: Option<Id>,
        /// Whether matching actions ask or run without asking.
        effect: RuleEffect,
        /// The tool name.
        tool: String,
        /// The shell command prefix a matching shell action starts with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command_prefix: Option<String>,
        /// The path prefix a matching file action's path starts with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path_prefix: Option<String>,
        /// The skill whose script a `run_skill_script` rule matches, by name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill: Option<String>,
        /// The script a `run_skill_script` rule matches, within that skill.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        script: Option<String>,
        /// The MCP server whose tool the rule matches, by name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server: Option<String>,
    },
    /// Removes a lasting rule.
    RuleRemove {
        /// The rule.
        rule: Id,
    },
    /// Adds a skill to the Space's library or to a Bot's.
    SkillAdd(SkillAdd),
    /// Lists skills: the Space's and the caller's Bots', or one Bot's when named.
    SkillList {
        /// Only this Bot's enabled skills, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bot: Option<Id>,
    },
    /// Shows one visible skill's document, scripts, and supplementary file names.
    SkillDetail {
        /// The skill to read.
        skill: Id,
        /// One exact script name to read instead of the skill summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        script: Option<String>,
    },
    /// Updates a custom skill's description, body, and optionally its scripts.
    SkillUpdate(SkillUpdate),
    /// Removes a skill from its library.
    SkillRemove {
        /// The skill.
        skill: Id,
    },
    /// Lets a Bot use a skill.
    BotSkillEnable {
        /// The Bot.
        bot: Id,
        /// The skill.
        skill: Id,
    },
    /// Stops a Bot using a skill.
    BotSkillDisable {
        /// The Bot.
        bot: Id,
        /// The skill.
        skill: Id,
    },
    /// Saves one pending Skill draft, optionally editing its title or purpose.
    SkillDraftConfirm(SkillDraftConfirm),
    /// Cancels one pending Skill draft.
    SkillDraftDismiss(SkillDraftDismiss),
    /// Reads one pending Skill draft's full content for review.
    SkillDraftShow(SkillDraftShow),
    /// Undoes one quiet Skill save from the snapshot its Card names.
    SkillSaveUndo(SkillSaveUndo),
    /// Connects an MCP server.
    McpAdd(McpAdd),
    /// Probes one remote Streamable HTTP MCP server URL without recording it.
    ///
    /// Any signed-in member may probe a URL when custom MCP URLs are enabled
    /// (or when the URL is verified against the enabled public directory), so
    /// personal MCP setup sees the server's name, tools, and sign-in need first.
    McpPreviewUrl(crate::plugin::McpUrlPreviewRequest),
    /// Lists the MCP servers the caller may see.
    McpList,
    /// Lists the tools one visible MCP server offers with the caller's credential.
    McpTools {
        /// The server whose tools to read.
        server: Id,
    },
    /// Calls one tool an app Card's server offers the app.
    McpAppCall(McpAppCall),
    /// Reads one `ui://` resource an app Card's server offers the app.
    McpAppResource(McpAppResource),
    /// Disconnects an MCP server.
    McpRemove {
        /// The server.
        server: Id,
    },
    /// Connects the signed-in User to an existing server with their own
    /// credential.
    McpConnect {
        /// The server.
        server: Id,
        /// The credential to attach for the caller.
        credential: Option<String>,
    },
    /// Disconnects the caller's personal credential from an MCP server.
    ///
    /// The server and its Bot enablement stay; only the caller's stored
    /// credential is removed. An Admin may instead clear a Space server's
    /// retired Space-shared credential slot with `clear_legacy_space`.
    McpDisconnect(McpDisconnect),
    /// Starts an MCP sign-in; the answer carries a browser URL to open.
    McpSignInStart(McpSignInStart),
    /// Reports what became of a sign-in.
    McpSignInStatus {
        /// The sign-in the start answered with.
        sign_in: Id,
    },
    /// Finishes a sign-in a command line started with a loopback redirect.
    McpSignInFinish {
        /// The sign-in the start answered with.
        sign_in: Id,
        /// The authorization code the loopback receiver received.
        code: String,
        /// The state token the authorization server returned unchanged.
        state: String,
        /// The path the loopback receiver received the callback at.
        ///
        /// The Space's plan names an issuer-keyed callback path, so a code
        /// that arrived on another issuer's path belongs to another flow: the
        /// finish compares the path the command line received with the path of
        /// the registered redirect and refuses a mismatch before exchanging
        /// the code. The receiver strips the query it got with the callback.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// The issuer the authorization server named, when it named one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        iss: Option<String>,
    },
    /// Configures the OAuth client a remote MCP server signs in with.
    ///
    /// On a Space server any member may configure a personal override
    /// (`--scope user`); only the Admin configures the Space's shared app
    /// (`--scope space`). The owner of a personal server configures its
    /// client. The secret travels to the Vault and never enters the record or
    /// an answer.
    #[serde(rename = "mcp_oauth_client_set")]
    McpOAuthClientSet {
        /// The HTTP server the client belongs to.
        server: Id,
        /// Which client slot the command targets: `user` configures the
        /// caller's personal override on a Space server (or a personal
        /// server's own client), `space` configures a Space server's shared
        /// client. Omitted keeps the historical Admin default of `space` and
        /// targets the caller's personal override for a member.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<McpScope>,
        /// The client identifier the authorization server issued.
        client_id: String,
        /// The client secret, when the client is confidential.
        ///
        /// An empty value removes a stored secret, leaving a public client that
        /// authenticates with its identifier alone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "string | null")]
        client_secret: Option<VaultSecret>,
        /// The scope the client asks for; absent asks for what discovery names.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scopes: Option<String>,
        /// How the client authenticates at the token endpoint; absent defaults
        /// to `client_secret_basic` when a secret is given, else `none`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth_method: Option<OAuthTokenAuthMethod>,
        /// Whether the client sends the RFC 8707 `resource`; absent stays on.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_resource: Option<bool>,
    },
    /// Removes a server's preconfigured OAuth client and its secret.
    #[serde(rename = "mcp_oauth_client_clear")]
    McpOAuthClientClear {
        /// The server.
        server: Id,
        /// Which client slot the command targets: `user` clears the caller's
        /// personal override on a Space server (or a personal server's own
        /// client), `space` clears a Space server's shared client. Omitted
        /// keeps the historical Admin default of `space` and targets the
        /// caller's personal override for a member.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<McpScope>,
    },
    /// Reports the OAuth client a server would sign in with, and the redirect
    /// URI an Admin registers at the authorization server.
    #[serde(rename = "mcp_oauth_info")]
    McpOAuthInfo {
        /// The server.
        server: Id,
    },
    /// Lets a Bot call an MCP server's tools.
    BotMcpEnable {
        /// The Bot.
        bot: Id,
        /// The server.
        server: Id,
    },
    /// Stops a Bot calling an MCP server's tools.
    BotMcpDisable {
        /// The Bot.
        bot: Id,
        /// The server.
        server: Id,
    },
    /// Configures the Bot's own static credential for one enabled Space MCP
    /// server.
    ///
    /// Only the Bot's owner may configure it, the Bot cannot be a Primary Bot,
    /// and personal mailbox plugins are excluded. The credential is sealed in
    /// the Space Vault and never enters the record.
    BotMcpCredentialSet {
        /// The Bot.
        bot: Id,
        /// The Space MCP server the Bot has enabled.
        server: Id,
        /// The bearer token the Bot's Runs use for this server.
        credential: String,
    },
    /// Clears the Bot's own credential for one enabled Space MCP server.
    BotMcpCredentialClear {
        /// The Bot.
        bot: Id,
        /// The Space MCP server the Bot has enabled.
        server: Id,
    },
    /// Installs a package whose bytes were already read and shown.
    ///
    /// The digest is a precondition: a directory source can change between the
    /// read that showed it and this command, and the bytes the Space records
    /// must be the bytes the caller showed.
    PluginInstallPinned {
        /// The source: a repository URL pinned to a commit, or a directory.
        source: String,
        /// The digest of the package the caller read.
        digest: String,
    },
    /// Reads one installed package and what it brought.
    PluginDetail {
        /// The package.
        plugin: Id,
    },
    /// Reads a package from a source without installing it.
    PluginPreview {
        /// The source: a repository URL pinned to a commit, or a directory.
        source: String,
    },
    /// Lists the configured package indexes and the packages they offer.
    PluginBrowse {
        /// Ignore a cached index and read each configured index again.
        refresh: bool,
    },
    /// Reads a package from an index without installing it.
    PluginPreviewIndex {
        /// The configured index base URL.
        index: String,
        /// The package name in the index.
        name: String,
    },
    /// Installs a package from an index.
    ///
    /// The answer the Admin confirmed must still be what the index offers: a
    /// changed entry or archive is refused rather than installed.
    PluginInstallIndex {
        /// The configured index base URL.
        index: String,
        /// The package name in the index.
        name: String,
        /// The package content digest the preview stated.
        expected_digest: String,
        /// The package source the preview stated.
        expected_source: String,
        /// The installed package digest the update started from, when replacing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_installed_digest: Option<String>,
    },
    /// Reads one inline MCP server URL without installing it.
    ///
    /// The URL's server is probed for a name, description, homepage, icon, and
    /// public tools, then synthesized into the package an install would add.
    /// The answer names the content digest and the exact inputs the install
    /// must send back. Only the Admin may preview.
    PluginPreviewUrl(crate::plugin::UrlPreviewRequest),
    /// Installs one inline MCP server whose preview was already read.
    ///
    /// The inputs and digest the preview answered are the precondition: a
    /// changed URL, name, version, description, homepage, header, sign-in
    /// flag, or icon produces another digest and is refused rather than
    /// installed. Only the Admin may install.
    PluginInstallUrl(crate::plugin::UrlInstallRequest),
    /// Searches the Deployment's enabled public MCP directory on demand.
    ///
    /// The search runs only when the caller asks; nothing is fetched while a
    /// page opens. Every signed-in member may search, and only the Admin may
    /// install a result.
    PublicDirectorySearch {
        /// The words to search for; at least three characters are needed.
        query: String,
    },
    /// Lists the installed packages.
    PluginList,
    /// Removes an installed package and what it brought.
    PluginRemove {
        /// The package.
        plugin: Id,
    },
    /// Lets the Space offer a package.
    PluginEnable {
        /// The package.
        plugin: Id,
    },
    /// Stops the Space offering a package.
    PluginDisable {
        /// The package.
        plugin: Id,
    },
    /// Lists a Bot's memory entries and the room each kind has left.
    MemoryList {
        /// The Bot.
        bot: Id,
    },
    /// Saves one memory entry of a Bot from the client.
    MemorySave {
        /// The Bot whose memory holds the entry.
        bot: Id,
        /// Its kind.
        kind: MemoryKind,
        /// Where it applies.
        scope: MemoryScope,
        /// The Chat or Group it applies in; absent for an owner entry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope_id: Option<Id>,
        /// Its text.
        text: String,
        /// The entry this write replaces.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replaces: Option<Id>,
    },
    /// Removes one memory entry of a Bot.
    MemoryRemove {
        /// The Bot the entry must belong to; the removal is refused when the
        /// entry belongs to another Bot.
        bot: Id,
        /// The entry.
        memory: Id,
    },
    /// Lists the caller's Vault entries and credential requests.
    VaultList {
        /// The Chat whose requests to list, answered or not. Without one, only
        /// the requests still waiting on the caller.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat: Option<Id>,
    },
    /// Saves a Vault entry for the caller.
    VaultSet(VaultSet),
    /// Removes one of the caller's Vault entries.
    VaultRemove {
        /// The entry.
        entry: Id,
    },
    /// Answers a pending credential request with one value for the Vault.
    ///
    /// This is the answer every client wrote before schemas existed: one value,
    /// saved for good. A structured field set, a reuse grant, or a one-off
    /// entry uses [`Self::VaultSubmitScoped`] instead, which a Space from
    /// before schemas refuses outright rather than ignoring its scope.
    VaultSubmit {
        /// The request.
        request: Id,
        /// The value; the Space seals it and never records it.
        #[ts(type = "string")]
        value: VaultSecret,
    },
    /// Answers a pending credential request with a schema-shaped, granted, or
    /// one-off entry.
    ///
    /// The answer carries the secret fields of a schema-shaped entry, the
    /// non-secret values a card filled, an entry the User already holds, or a
    /// one-off save. A Space from before schemas does not know the command, so
    /// it refuses the answer instead of saving a one-off value for good.
    VaultSubmitScoped(VaultSubmission),
    /// Declines a pending credential request.
    VaultDecline {
        /// The request.
        request: Id,
    },
    /// Changes one of the caller's Vault entries' label, hint, or Bots.
    VaultUpdate(VaultUpdate),
    /// Replaces one of the caller's Vault entries' value.
    ///
    /// A structured entry names only the secret fields the User changed; an
    /// absent field keeps its stored value and an empty field clears an
    /// optional one.
    VaultReplace {
        /// The entry.
        entry: Id,
        /// The single value, for an entry written before schemas existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "string | null")]
        value: Option<VaultSecret>,
        /// The secret fields, keyed by schema field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "Record<string, string> | null")]
        secrets: Option<BTreeMap<String, VaultSecret>>,
    },
    /// Lists the Space's Users and their roles.
    UserList,
    /// Reads the Space's settings.
    SpaceSettings,
    /// Reads the Space's name, authoritative origin, and Computer support.
    SpaceInfo,
    /// Reads the caller's resolved feature flags and experimental feature list.
    FeatureFlags,
    /// Toggles or resets an experimental (`Labs`) feature flag.
    LabsSet(LabsSet),
    /// Changes the Space's settings. Only the Space Owner or an Admin may.
    ///
    /// Each setting is a patch: an absent field keeps the current value.
    SpaceUpdate {
        /// Retired: ignored, because a joining User always receives a Primary
        /// Bot. Old clients still send the boolean.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        welcome_bot: Option<bool>,
        /// Whether all Automation is paused; absent keeps the current value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        automations_paused: Option<bool>,
        /// Whether Members may configure Personal Providers; absent keeps current value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_personal_providers: Option<bool>,
    },
    /// Changes the Space's Hosted Computer quotas. Only the Space Owner or an Admin
    /// may.
    SpaceQuotasUpdate {
        /// How many Hosted Computers one User may hold.
        #[serde(alias = "desktops_per_user")]
        hosted_computers_per_user: u32,
        /// How many Hosted Computers the whole Space may hold.
        #[serde(alias = "desktops_per_space")]
        hosted_computers_per_space: u32,
    },
    /// Changes the Space's concurrency limits. Only the Space Owner or an Admin
    /// may.
    SpaceLimitsUpdate(SpaceLimitsUpdate),
    /// Changes a User's role.
    UserSetRole {
        /// The User.
        user: Id,
        /// The role it takes: an Admin or a Member.
        role: crate::role::Role,
    },
    /// Reads the web search configuration the caller may read and edit.
    WebSearchGet,
    /// Runs one live test search with a scope's saved web search configuration
    /// and key. The test records no Usage row and debits no Deployment.
    WebSearchTest {
        /// Whether to test the caller's Personal configuration instead of the
        /// Space's.
        personal: bool,
    },
    /// Changes the Space's web search configuration. Only the Space Owner or
    /// an Admin may.
    SpaceWebSearchSet {
        /// The configuration to store; an absent mode keeps the current one.
        config: StoredWebSearchConfig,
        /// A replacement Search API key; absent keeps the stored key.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "string | null")]
        api_key: Option<VaultSecret>,
        /// Whether to remove the stored Search API key.
        #[serde(default)]
        clear_api_key: bool,
    },
    /// Changes the caller's personal web search configuration.
    ///
    /// A personal Search configuration is usable only when the Space allows
    /// Personal Providers and the caller's container is their own.
    PersonalWebSearchSet {
        /// The configuration to store; an absent mode keeps the current one.
        config: StoredWebSearchConfig,
        /// A replacement Search API key; absent keeps the stored key.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "string | null")]
        api_key: Option<VaultSecret>,
        /// Whether to remove the stored Search API key.
        #[serde(default)]
        clear_api_key: bool,
    },
    /// Transfers the Space to another User.
    UserTransfer {
        /// The User who becomes the Owner.
        user: Id,
    },
}

const fn default_read_mark_unread() -> bool {
    true
}

/// The arguments of `space_limits_update`.
///
/// Each field is a three-state patch: omitted keeps the Space's current
/// override, `null` clears it back to the configured baseline, and a number
/// sets it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceLimitsUpdate {
    /// The per-Bot Main-lane run limit.
    #[serde(
        default,
        deserialize_with = "deserialize_space_limit_patch",
        skip_serializing_if = "SpaceLimitPatch::is_keep"
    )]
    #[ts(optional)]
    #[ts(type = "number | null")]
    pub max_concurrent_runs_per_bot: SpaceLimitPatch,
    /// The per-Bot Subagent limit.
    #[serde(
        default,
        deserialize_with = "deserialize_space_limit_patch",
        skip_serializing_if = "SpaceLimitPatch::is_keep"
    )]
    #[ts(optional)]
    #[ts(type = "number | null")]
    pub max_concurrent_subagents: SpaceLimitPatch,
    /// The Space-wide Automation limit.
    #[serde(
        default,
        deserialize_with = "deserialize_space_limit_patch",
        skip_serializing_if = "SpaceLimitPatch::is_keep"
    )]
    #[ts(optional)]
    #[ts(type = "number | null")]
    pub automations_concurrent: SpaceLimitPatch,
}

/// One three-state update to a Space concurrency limit.
///
/// `Keep` leaves the current override untouched (the field was omitted),
/// `Reset` clears the override so the configured baseline applies (JSON `null`),
/// and `Set(value)` stores an explicit Space override.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpaceLimitPatch {
    /// Leave the current value unchanged.
    #[default]
    Keep,
    /// Clear the Space override and inherit the configured baseline.
    Reset,
    /// Set an explicit Space override.
    Set(u32),
}

impl SpaceLimitPatch {
    /// Returns whether this patch leaves the current value unchanged.
    #[must_use]
    pub const fn is_keep(&self) -> bool {
        matches!(self, Self::Keep)
    }

    /// Returns whether this patch resets the override.
    #[must_use]
    pub const fn is_reset(&self) -> bool {
        matches!(self, Self::Reset)
    }

    /// Returns the value this patch sets, when it sets one.
    #[must_use]
    pub const fn value(&self) -> Option<u32> {
        match self {
            Self::Set(value) => Some(*value),
            Self::Keep | Self::Reset => None,
        }
    }

    /// Applies this patch to the currently stored override value.
    #[must_use]
    pub const fn apply(&self, current: Option<u32>) -> Option<u32> {
        match self {
            Self::Keep => current,
            Self::Reset => None,
            Self::Set(value) => Some(*value),
        }
    }
}

impl Serialize for SpaceLimitPatch {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Set(value) => serializer.serialize_u32(*value),
            Self::Keep | Self::Reset => serializer.serialize_none(),
        }
    }
}

fn deserialize_space_limit_patch<'de, D>(deserializer: D) -> Result<SpaceLimitPatch, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<u32>::deserialize(deserializer)?;
    Ok(match value {
        None => SpaceLimitPatch::Reset,
        Some(value) => SpaceLimitPatch::Set(value),
    })
}

/// The arguments of `chat_next_prompt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ChatNextPrompt {
    /// The Chat or Group to predict in.
    pub chat: Id,
    /// The Group Thread to predict in; absent in a Chat or the main stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The Bot reply the suggestion follows.
    pub last_message_id: Id,
    /// The reader's language tag; absent falls back to the conversation language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub locale: Option<String>,
}

/// The arguments of `chat_next_prompt_cancel`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ChatNextPromptCancel {
    /// The Chat or Group the prediction belongs to.
    pub chat: Id,
    /// The Group Thread the prediction belongs to; absent for a Chat or the main stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The Bot reply the prediction follows.
    pub last_message_id: Id,
}
