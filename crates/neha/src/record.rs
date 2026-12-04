//! Record events.
//!
//! Every change to a Space enters the record as an event. An event carries a
//! global sequence number, the actor that wrote it, and the data of the kind
//! it names.

use std::str::FromStr;
use ts_rs::TS;

use serde::{Deserialize, Serialize};

use crate::event::EventClass;
use crate::file::{MAX_FILE_BYTES, is_sha256};
use crate::id::Id;
use crate::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use crate::seq::Seq;
use crate::time::Timestamp;
use crate::vault;

mod data {
    mod approvals;
    mod board;
    mod group;
    mod run;
    mod standing;
    mod vault;

    pub(crate) use approvals::decode_approval_requested;
    pub use approvals::{
        ApprovalDecided, ApprovalExpired, ApprovalReason, ApprovalRequested, ApprovalScope, Caution,
    };
    pub use board::{
        BoardCreated, BoardDeleted, BoardUpdated, TaskCreated, TaskState, TaskStateChanged,
        TaskUpdated,
    };
    pub use group::{
        GroupBoardSet, GroupBotSubscription, GroupBotSubscriptionSet, GroupCreated, GroupDeleted,
        GroupGrantRevoked, GroupGrantSet, GroupMemberAdded, GroupMemberRef, GroupMemberRemoved,
        GroupPrincipal, GroupRole, GroupStateChanged,
    };
    pub use run::{
        ActionFinished, ActionStarted, ActionStatus, MAX_PLAN_ENTRIES, MAX_PLAN_TITLE_BYTES,
        MAX_RESUME_INSTRUCTION_BYTES, MAX_TAKEOVER_TEXT_BYTES, PlanEntry, PlanState, RecordedCall,
        RunAccess, RunContext, RunFinished, RunOrigin, RunPlanned, RunQueued, RunReply,
        RunResumeReason, RunResumed, RunStarted, RunStatus, RunSteered, RunStep, RunWaitReason,
        RunWaiting, ScreenControl, ScreenControlAction, ShellOutput, SkippedCall, TakeoverAnswer,
    };
    pub use standing::{
        MAX_STANDING_NAME_BYTES, MAX_STANDING_PROMPT_BYTES, MIN_STANDING_INTERVAL_SECONDS,
        StandingDaily, StandingMonthly, StandingOutcome, StandingSchedule, StandingSkipReason,
        StandingTrigger, StandingWatch, StandingWeekday, StandingWeekly, StandingWorkAdded,
        StandingWorkAutoPaused, StandingWorkFingerprint, StandingWorkFired, StandingWorkRemoved,
        StandingWorkStopped, StandingWorkUpdate, parse_standing_time,
    };
    pub use vault::{
        CredentialExpired, VaultAnswered, VaultDeclined, VaultRemoved, VaultRequested, VaultSaved,
        VaultUpdated, VaultUsed,
    };
}

use data::decode_approval_requested;
pub use data::{
    ActionFinished, ActionStarted, ActionStatus, ApprovalDecided, ApprovalExpired, ApprovalReason,
    ApprovalRequested, ApprovalScope, BoardCreated, BoardDeleted, BoardUpdated, Caution,
    CredentialExpired, GroupBoardSet, GroupBotSubscription, GroupBotSubscriptionSet, GroupCreated,
    GroupDeleted, GroupGrantRevoked, GroupGrantSet, GroupMemberAdded, GroupMemberRef,
    GroupMemberRemoved, GroupPrincipal, GroupRole, GroupStateChanged, MAX_PLAN_ENTRIES,
    MAX_PLAN_TITLE_BYTES, MAX_RESUME_INSTRUCTION_BYTES, MAX_STANDING_NAME_BYTES,
    MAX_STANDING_PROMPT_BYTES, MAX_TAKEOVER_TEXT_BYTES, MIN_STANDING_INTERVAL_SECONDS, PlanEntry,
    PlanState, RecordedCall, RunAccess, RunContext, RunFinished, RunOrigin, RunPlanned, RunQueued,
    RunReply, RunResumeReason, RunResumed, RunStarted, RunStatus, RunSteered, RunStep,
    RunWaitReason, RunWaiting, ScreenControl, ScreenControlAction, ShellOutput, SkippedCall,
    StandingDaily, StandingMonthly, StandingOutcome, StandingSchedule, StandingSkipReason,
    StandingTrigger, StandingWatch, StandingWeekday, StandingWeekly, StandingWorkAdded,
    StandingWorkAutoPaused, StandingWorkFingerprint, StandingWorkFired, StandingWorkRemoved,
    StandingWorkStopped, StandingWorkUpdate, TakeoverAnswer, TaskCreated, TaskState,
    TaskStateChanged, TaskUpdated, VaultAnswered, VaultDeclined, VaultRemoved, VaultRequested,
    VaultSaved, VaultUpdated, VaultUsed, parse_standing_time,
};

#[path = "record/data/mcp.rs"]
mod mcp;
pub use mcp::{
    BotMcpDisabled, BotMcpEnabled, MAX_MCP_ARG_BYTES, MAX_MCP_ARGS, MAX_MCP_ARGS_BYTES,
    MAX_MCP_COMMAND_BYTES, MAX_MCP_CWD_BYTES, MAX_MCP_ENV, MAX_MCP_ENV_BYTES,
    MAX_MCP_ENV_NAME_BYTES, MAX_MCP_ENV_VALUE_BYTES, MAX_MCP_NAME_BYTES, McpScope, McpServerAdded,
    McpServerRemoved, McpServerUpdated, McpTransport, StdioServer, normalize_relative,
    normalize_stdio_command, symbolic_working_directory_stays_inside, valid_mcp_env_name,
};

#[path = "record/data/page.rs"]
mod page;
pub use page::{
    MAX_PAGE_BYTES, MAX_PAGE_PEOPLE, MAX_PAGE_TITLE_BYTES, PAGE_CARD_KIND, PAGE_MEDIA_TYPE,
    PageAccess, PageAccessChanged, PageArchived, PageCardReference, PageCreated, PageDeleted,
    PageError, PageRenamed, PageSaved, PageTransferred, check_page_title,
};
/// Who wrote an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Author {
    /// A User.
    User(Id),
    /// A Bot.
    Bot(Id),
}

/// The kinds of event the record carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub enum EventKind {
    /// A User joined the Space.
    #[serde(rename = "neha.user.joined")]
    UserJoined,
    /// A User left the Space and its local resources were disposed.
    #[serde(rename = "neha.user.removed")]
    UserRemoved,
    /// A User's role changed.
    #[serde(rename = "neha.user.updated")]
    UserUpdated,
    /// The Owner transferred the Space to another User.
    #[serde(rename = "neha.user.transferred")]
    UserTransferred,
    /// An Admin changed which invitation can admit a User. It carries no
    /// secret: authorized clients refresh the pending invitation from it.
    #[serde(rename = "neha.invitation.changed")]
    InvitationChanged,
    /// An Admin changed the Space's settings.
    #[serde(rename = "neha.space.updated")]
    SpaceUpdated,
    /// An Admin changed the Space's Desktop quotas.
    #[serde(rename = "neha.space.quotas_updated")]
    SpaceQuotasUpdated,
    /// The Admin connected a Provider.
    #[serde(rename = "neha.provider.added")]
    ProviderAdded,
    /// The Admin refreshed a Provider's Models or chose their default.
    #[serde(rename = "neha.provider.models_updated")]
    ProviderModelsUpdated,
    /// The Admin replaced a Provider's API key.
    #[serde(rename = "neha.provider.key_replaced")]
    ProviderKeyReplaced,
    /// The Admin removed a Provider and its Models.
    #[serde(rename = "neha.provider.removed")]
    ProviderRemoved,
    /// A Bot was created.
    #[serde(rename = "neha.bot.created")]
    BotCreated,
    /// A Bot moved to another Computer.
    #[serde(rename = "neha.bot.moved")]
    BotMoved,
    /// A Bot's owner changed its file access.
    #[serde(rename = "neha.bot.updated")]
    BotUpdated,
    /// A Bot's owner renamed it.
    #[serde(rename = "neha.bot.renamed")]
    BotRenamed,
    /// A Bot's owner changed who else may use it.
    #[serde(rename = "neha.bot.access.changed")]
    BotAccessChanged,
    /// A Bot was deleted.
    #[serde(rename = "neha.bot.deleted")]
    BotDeleted,
    /// A Computer was created.
    #[serde(rename = "neha.computer.created")]
    ComputerCreated,
    /// A Computer's owner changed its sharing.
    #[serde(rename = "neha.computer.updated")]
    ComputerUpdated,
    /// A Desktop's owner renamed it.
    #[serde(rename = "neha.computer.renamed")]
    ComputerRenamed,
    /// A Desktop was deleted.
    #[serde(rename = "neha.computer.deleted")]
    ComputerDeleted,
    /// A Chat was created.
    #[serde(rename = "neha.chat.created")]
    ChatCreated,
    /// A Group was created.
    #[serde(rename = "neha.group.created")]
    GroupCreated,
    /// A User or Bot joined a Group.
    #[serde(rename = "neha.group.member_added")]
    GroupMemberAdded,
    /// A User or Bot left a Group.
    #[serde(rename = "neha.group.member_removed")]
    GroupMemberRemoved,
    /// A Group was deleted.
    #[serde(rename = "neha.group.deleted")]
    GroupDeleted,
    /// A Group's role for a User, Bot, or everyone was set.
    #[serde(rename = "neha.group.grant_set")]
    GroupGrantSet,
    /// A Group's role for a User, Bot, or everyone was revoked.
    #[serde(rename = "neha.group.grant_revoked")]
    GroupGrantRevoked,
    /// A Bot's subscription in a Group changed.
    #[serde(rename = "neha.group.bot_subscription_set")]
    GroupBotSubscriptionSet,
    /// A Group's aggregate state changed without exposing a Run.
    #[serde(rename = "neha.group.state_changed")]
    GroupStateChanged,
    /// A Group chose the Board its Tasks use.
    #[serde(rename = "neha.group.board_set")]
    GroupBoardSet,
    /// A Task was created.
    #[serde(rename = "neha.task.created")]
    TaskCreated,
    /// A Task's labels, assignee, or dependencies changed.
    #[serde(rename = "neha.task.updated")]
    TaskUpdated,
    /// A Task entered another lifecycle state.
    #[serde(rename = "neha.task.state_changed")]
    TaskStateChanged,
    /// A Board was created.
    #[serde(rename = "neha.board.created")]
    BoardCreated,
    /// A Board's name, claimants, or labels changed.
    #[serde(rename = "neha.board.updated")]
    BoardUpdated,
    /// A Board was deleted.
    #[serde(rename = "neha.board.deleted")]
    BoardDeleted,
    /// A Message was added to a Chat or Group.
    #[serde(rename = "neha.message.added")]
    MessageAdded,
    /// A File was added to a Chat or Group.
    #[serde(rename = "neha.file.added")]
    FileAdded,
    /// A Bot created a Page in a Chat.
    #[serde(rename = "neha.page.created")]
    PageCreated,
    /// A Bot saved a Page in a Chat.
    #[serde(rename = "neha.page.saved")]
    PageSaved,
    /// A Page's owner renamed it.
    #[serde(rename = "neha.page.renamed")]
    PageRenamed,
    /// A Page's owner changed who may read it.
    #[serde(rename = "neha.page.access.changed")]
    PageAccessChanged,
    /// A Page's owner deleted it.
    #[serde(rename = "neha.page.deleted")]
    PageDeleted,
    /// A Page's ownership moved to the Space Owner as a read-only archive.
    #[serde(rename = "neha.page.transferred")]
    PageTransferred,
    /// A Page outlived its author Bot as another User's read-only archive.
    #[serde(rename = "neha.page.archived")]
    PageArchived,
    /// A run entered its Bot's queue.
    #[serde(rename = "neha.run.queued")]
    RunQueued,
    /// A run started.
    #[serde(rename = "neha.run.started")]
    RunStarted,
    /// The directory a run works in.
    #[serde(rename = "neha.run.context")]
    RunContext,
    /// The file access a run's actions carry, fixed when it starts.
    #[serde(rename = "neha.run.access")]
    RunAccess,
    /// A run finished.
    #[serde(rename = "neha.run.finished")]
    RunFinished,
    /// A run completed one step.
    #[serde(rename = "neha.run.step")]
    RunStep,
    /// A run started one action.
    #[serde(rename = "neha.action.started")]
    ActionStarted,
    /// A run finished one action.
    #[serde(rename = "neha.action.finished")]
    ActionFinished,
    /// The Model's reply for one step, with the calls it asked to run.
    #[serde(rename = "neha.run.reply")]
    RunReply,
    /// A User Message joined the Run that was already working.
    #[serde(rename = "neha.run.steered")]
    RunSteered,
    /// A run waits for the acting User to allow or deny an action.
    #[serde(rename = "neha.approval.requested")]
    ApprovalRequested,
    /// The acting User answered an approval.
    #[serde(rename = "neha.approval.decided")]
    ApprovalDecided,
    /// An unattended run's approval expired without an answer.
    #[serde(rename = "neha.approval.expired")]
    ApprovalExpired,
    /// A lasting rule about what a Bot may do without asking.
    #[serde(rename = "neha.rule.added")]
    RuleAdded,
    /// A lasting rule was removed.
    #[serde(rename = "neha.rule.removed")]
    RuleRemoved,
    /// A skill entered a library.
    #[serde(rename = "neha.skill.added")]
    SkillAdded,
    /// A skill left its library.
    #[serde(rename = "neha.skill.removed")]
    SkillRemoved,
    /// A Bot may use a skill.
    #[serde(rename = "neha.bot.skill.enabled")]
    BotSkillEnabled,
    /// A Bot no longer uses a skill.
    #[serde(rename = "neha.bot.skill.disabled")]
    BotSkillDisabled,
    /// An MCP server was connected.
    #[serde(rename = "neha.mcp.server.added")]
    McpServerAdded,
    /// An MCP server's address or credential changed.
    #[serde(rename = "neha.mcp.server.updated")]
    McpServerUpdated,
    /// An MCP server was disconnected.
    #[serde(rename = "neha.mcp.server.removed")]
    McpServerRemoved,
    /// A Bot may call an MCP server's tools.
    #[serde(rename = "neha.bot.mcp.enabled")]
    BotMcpEnabled,
    /// A Bot may no longer call an MCP server's tools.
    #[serde(rename = "neha.bot.mcp.disabled")]
    BotMcpDisabled,
    /// A package was installed.
    #[serde(rename = "neha.plugin.installed")]
    PluginInstalled,
    /// A package was removed.
    #[serde(rename = "neha.plugin.removed")]
    PluginRemoved,
    /// The Space offers a package.
    #[serde(rename = "neha.plugin.enabled")]
    PluginEnabled,
    /// The Space no longer offers a package.
    #[serde(rename = "neha.plugin.disabled")]
    PluginDisabled,
    /// What a package's install skipped, one line each.
    #[serde(rename = "neha.plugin.reported")]
    PluginReported,
    /// A Bot learned a memory entry.
    #[serde(rename = "neha.memory.added")]
    MemoryAdded,
    /// A Bot's memory entry was removed.
    #[serde(rename = "neha.memory.removed")]
    MemoryRemoved,
    /// A memory tool call answered its Bot.
    #[serde(rename = "neha.memory.answered")]
    MemoryAnswered,
    /// A Bot compacted a span of a Chat's Messages into a summary.
    #[serde(rename = "neha.chat.compacted")]
    ChatCompacted,
    /// A Bot replaced the plan of one run.
    #[serde(rename = "neha.run.planned")]
    RunPlanned,
    /// A Bot asked the acting User for a Vault entry.
    #[serde(rename = "neha.vault.requested")]
    VaultRequested,
    /// The acting User saved a Vault entry.
    #[serde(rename = "neha.vault.saved")]
    VaultSaved,
    /// A Vault tool call answered its Bot.
    #[serde(rename = "neha.vault.answered")]
    VaultAnswered,
    /// The acting User declined a Vault request.
    #[serde(rename = "neha.vault.declined")]
    VaultDeclined,
    /// An unattended run's credential request expired without an answer.
    #[serde(rename = "neha.credential.expired")]
    CredentialExpired,
    /// A Vault entry was removed.
    #[serde(rename = "neha.vault.removed")]
    VaultRemoved,
    /// A Bot used a Vault entry in a Computer action.
    #[serde(rename = "neha.vault.used")]
    VaultUsed,
    /// The acting User changed a Vault entry's metadata.
    #[serde(rename = "neha.vault.updated")]
    VaultUpdated,
    /// A User took control of a screen, gave it back, or lost it.
    #[serde(rename = "neha.computer.control")]
    ScreenControl,
    /// A run stood aside for a User's screen control or takeover request.
    #[serde(rename = "neha.run.waiting")]
    RunWaiting,
    /// A run that stood aside resumed its work.
    #[serde(rename = "neha.run.resumed")]
    RunResumed,
    /// A Bot asked the acting User a Question.
    #[serde(rename = "neha.question.requested")]
    QuestionRequested,
    /// The acting User answered or skipped a Question.
    #[serde(rename = "neha.question.decided")]
    QuestionDecided,
    /// An unattended run's Question expired without an answer.
    #[serde(rename = "neha.question.expired")]
    QuestionExpired,
    /// A User created Standing Work.
    #[serde(rename = "neha.standing_work.added")]
    StandingWorkAdded,
    /// A User changed Standing Work.
    #[serde(rename = "neha.standing_work.updated")]
    StandingWorkUpdated,
    /// A User removed Standing Work.
    #[serde(rename = "neha.standing_work.removed")]
    StandingWorkRemoved,
    /// A Standing Work reached one of its scheduled times.
    #[serde(rename = "neha.standing_work.fired")]
    StandingWorkFired,
    /// A Watcher recorded the output fingerprint it checked.
    #[serde(rename = "neha.standing_work.fingerprint")]
    StandingWorkFingerprint,
    /// Standing Work paused itself after consecutive failed runs.
    #[serde(rename = "neha.standing_work.auto_paused")]
    StandingWorkAutoPaused,
    /// A Member's Standing Work stopped because its Bot owner left.
    #[serde(rename = "neha.standing_work.stopped")]
    StandingWorkStopped,
    /// A User changed a notification mute.
    #[serde(rename = "neha.notification.muted")]
    NotificationMuted,
    /// A User changed how a Message behaves while its Bot's Run works.
    #[serde(rename = "neha.user.in_flight_mode")]
    UserInFlightMode,
    /// A User chose the Bot that is their default entry point.
    #[serde(rename = "neha.user.primary_bot_set")]
    UserPrimaryBotSet,
}

impl EventKind {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserJoined => "neha.user.joined",
            Self::UserRemoved => "neha.user.removed",
            Self::UserUpdated => "neha.user.updated",
            Self::UserTransferred => "neha.user.transferred",
            Self::InvitationChanged => "neha.invitation.changed",
            Self::SpaceUpdated => "neha.space.updated",
            Self::SpaceQuotasUpdated => "neha.space.quotas_updated",
            Self::ProviderAdded => "neha.provider.added",
            Self::ProviderModelsUpdated => "neha.provider.models_updated",
            Self::ProviderKeyReplaced => "neha.provider.key_replaced",
            Self::ProviderRemoved => "neha.provider.removed",
            Self::BotCreated => "neha.bot.created",
            Self::BotMoved => "neha.bot.moved",
            Self::BotUpdated => "neha.bot.updated",
            Self::BotRenamed => "neha.bot.renamed",
            Self::BotAccessChanged => "neha.bot.access.changed",
            Self::BotDeleted => "neha.bot.deleted",
            Self::ComputerCreated => "neha.computer.created",
            Self::ComputerUpdated => "neha.computer.updated",
            Self::ComputerRenamed => "neha.computer.renamed",
            Self::ComputerDeleted => "neha.computer.deleted",
            Self::ChatCreated => "neha.chat.created",
            Self::GroupCreated => "neha.group.created",
            Self::GroupMemberAdded => "neha.group.member_added",
            Self::GroupMemberRemoved => "neha.group.member_removed",
            Self::GroupDeleted => "neha.group.deleted",
            Self::GroupGrantSet => "neha.group.grant_set",
            Self::GroupGrantRevoked => "neha.group.grant_revoked",
            Self::GroupBotSubscriptionSet => "neha.group.bot_subscription_set",
            Self::GroupStateChanged => "neha.group.state_changed",
            Self::GroupBoardSet => "neha.group.board_set",
            Self::TaskCreated => "neha.task.created",
            Self::TaskUpdated => "neha.task.updated",
            Self::TaskStateChanged => "neha.task.state_changed",
            Self::BoardCreated => "neha.board.created",
            Self::BoardUpdated => "neha.board.updated",
            Self::BoardDeleted => "neha.board.deleted",
            Self::MessageAdded => "neha.message.added",
            Self::FileAdded => "neha.file.added",
            Self::PageCreated => "neha.page.created",
            Self::PageSaved => "neha.page.saved",
            Self::PageRenamed => "neha.page.renamed",
            Self::PageAccessChanged => "neha.page.access.changed",
            Self::PageDeleted => "neha.page.deleted",
            Self::PageTransferred => "neha.page.transferred",
            Self::PageArchived => "neha.page.archived",
            Self::RunQueued => "neha.run.queued",
            Self::RunStarted => "neha.run.started",
            Self::RunContext => "neha.run.context",
            Self::RunAccess => "neha.run.access",
            Self::RunFinished => "neha.run.finished",
            Self::RunStep => "neha.run.step",
            Self::ActionStarted => "neha.action.started",
            Self::ActionFinished => "neha.action.finished",
            Self::RunReply => "neha.run.reply",
            Self::RunSteered => "neha.run.steered",
            Self::ApprovalRequested => "neha.approval.requested",
            Self::ApprovalDecided => "neha.approval.decided",
            Self::ApprovalExpired => "neha.approval.expired",
            Self::RuleAdded => "neha.rule.added",
            Self::RuleRemoved => "neha.rule.removed",
            Self::SkillAdded => "neha.skill.added",
            Self::SkillRemoved => "neha.skill.removed",
            Self::BotSkillEnabled => "neha.bot.skill.enabled",
            Self::BotSkillDisabled => "neha.bot.skill.disabled",
            Self::McpServerAdded => "neha.mcp.server.added",
            Self::McpServerUpdated => "neha.mcp.server.updated",
            Self::McpServerRemoved => "neha.mcp.server.removed",
            Self::BotMcpEnabled => "neha.bot.mcp.enabled",
            Self::BotMcpDisabled => "neha.bot.mcp.disabled",
            Self::PluginInstalled => "neha.plugin.installed",
            Self::PluginRemoved => "neha.plugin.removed",
            Self::PluginEnabled => "neha.plugin.enabled",
            Self::PluginDisabled => "neha.plugin.disabled",
            Self::PluginReported => "neha.plugin.reported",
            Self::MemoryAdded => "neha.memory.added",
            Self::MemoryRemoved => "neha.memory.removed",
            Self::MemoryAnswered => "neha.memory.answered",
            Self::ChatCompacted => "neha.chat.compacted",
            Self::RunPlanned => "neha.run.planned",
            Self::VaultRequested => "neha.vault.requested",
            Self::VaultSaved => "neha.vault.saved",
            Self::VaultAnswered => "neha.vault.answered",
            Self::VaultDeclined => "neha.vault.declined",
            Self::CredentialExpired => "neha.credential.expired",
            Self::VaultRemoved => "neha.vault.removed",
            Self::VaultUsed => "neha.vault.used",
            Self::VaultUpdated => "neha.vault.updated",
            Self::ScreenControl => "neha.computer.control",
            Self::RunWaiting => "neha.run.waiting",
            Self::RunResumed => "neha.run.resumed",
            Self::QuestionRequested => "neha.question.requested",
            Self::QuestionDecided => "neha.question.decided",
            Self::QuestionExpired => "neha.question.expired",
            Self::StandingWorkAdded => "neha.standing_work.added",
            Self::StandingWorkUpdated => "neha.standing_work.updated",
            Self::StandingWorkRemoved => "neha.standing_work.removed",
            Self::StandingWorkFired => "neha.standing_work.fired",
            Self::StandingWorkFingerprint => "neha.standing_work.fingerprint",
            Self::StandingWorkAutoPaused => "neha.standing_work.auto_paused",
            Self::StandingWorkStopped => "neha.standing_work.stopped",
            Self::NotificationMuted => "neha.notification.muted",
            Self::UserInFlightMode => "neha.user.in_flight_mode",
            Self::UserPrimaryBotSet => "neha.user.primary_bot_set",
        }
    }

    /// Returns how a reader that does not know this kind must treat it.
    #[must_use]
    pub const fn class(self) -> EventClass {
        match self {
            Self::MessageAdded
            | Self::FileAdded
            | Self::PageCreated
            | Self::PageSaved
            | Self::PageRenamed
            | Self::PageAccessChanged
            | Self::PageDeleted
            | Self::RunQueued
            | Self::RunStarted
            | Self::RunFinished => EventClass::Presentation,
            // A rename decides nothing about access or work: a reader that
            // does not know it keeps the name it has and reads on.
            Self::BotRenamed => EventClass::Presentation,
            // Who may use a Bot decides what work a reader may do, so a
            // reader that does not know it must stop.
            Self::BotAccessChanged
            | Self::BotDeleted
            | Self::PageTransferred
            | Self::PageArchived => EventClass::Authority,
            // Memory decides nothing about access or work either: a reader
            // that does not know an entry or an answer skips it and reads on.
            Self::MemoryAdded | Self::MemoryRemoved | Self::MemoryAnswered => {
                EventClass::Presentation
            }
            // A summary decides nothing about access or work: a reader that
            // does not know it reads the original Messages and reads on.
            Self::ChatCompacted | Self::InvitationChanged => EventClass::Presentation,
            // A plan decides nothing about access or work either: a reader
            // that does not know it shows no progress and reads on.
            // The install's report only states what the page shows, so a
            // reader that does not know it skips the report and keeps the
            // installation it already read.
            Self::RunPlanned | Self::PluginReported => EventClass::Presentation,
            // A Vault event decides nothing about access or work on its own:
            // a reader that does not know it shows no card and reads on.
            Self::VaultRequested
            | Self::VaultSaved
            | Self::VaultAnswered
            | Self::VaultDeclined
            | Self::VaultRemoved
            | Self::VaultUsed
            | Self::VaultUpdated => EventClass::Presentation,
            // Expiry ends a wait without deciding authority: a reader that
            // does not know it keeps the old card and reads on.
            Self::ApprovalExpired | Self::CredentialExpired => EventClass::Presentation,
            // Who holds a screen's keyboard and mouse is the Space's live
            // state, not authority the record replays: a reader that does not
            // know a control change reads on.
            Self::ScreenControl => EventClass::Presentation,
            // Why a run stood aside decides nothing about access or work: the
            // Space keeps the wait in its live state, and a reader that does
            // not know the kind reads on.
            Self::RunWaiting => EventClass::Presentation,
            // The end of a wait is live state too: the run's status follows
            // the work it does, and a reader that does not know the kind keeps
            // the wait it read and reads on.
            Self::RunResumed => EventClass::Presentation,
            // A Question is conversation content. Its state is rebuilt by the
            // Space, so a reader that does not know these kinds reads on.
            Self::QuestionRequested | Self::QuestionDecided | Self::QuestionExpired => {
                EventClass::Presentation
            }
            Self::StandingWorkAdded
            | Self::StandingWorkUpdated
            | Self::StandingWorkRemoved
            | Self::StandingWorkFired
            | Self::StandingWorkFingerprint
            | Self::StandingWorkAutoPaused
            | Self::StandingWorkStopped => EventClass::Presentation,
            // Steps and actions decide which work may run again and what a
            // budget counted: a reader that does not know them must stop.
            Self::RunContext
            | Self::RunAccess
            | Self::RunStep
            | Self::ActionStarted
            | Self::ActionFinished
            | Self::RunReply
            | Self::RunSteered
            | Self::ApprovalRequested
            | Self::ApprovalDecided
            | Self::RuleAdded
            | Self::RuleRemoved
            | Self::SkillAdded
            | Self::SkillRemoved
            | Self::BotSkillEnabled
            | Self::BotSkillDisabled
            | Self::McpServerAdded
            | Self::McpServerUpdated
            | Self::McpServerRemoved
            | Self::BotMcpEnabled
            | Self::BotMcpDisabled
            | Self::PluginInstalled
            | Self::PluginRemoved
            | Self::PluginEnabled
            | Self::PluginDisabled => EventClass::Authority,
            Self::UserJoined
            | Self::UserRemoved
            | Self::UserUpdated
            | Self::UserTransferred
            | Self::SpaceUpdated
            | Self::SpaceQuotasUpdated
            | Self::ProviderAdded
            | Self::ProviderModelsUpdated
            | Self::ProviderKeyReplaced
            | Self::ProviderRemoved
            | Self::BotCreated
            | Self::BotMoved
            | Self::BotUpdated
            | Self::ComputerCreated
            | Self::ComputerUpdated
            | Self::ComputerRenamed
            | Self::ComputerDeleted
            | Self::ChatCreated
            | Self::GroupCreated
            | Self::GroupMemberAdded
            | Self::GroupMemberRemoved
            | Self::GroupDeleted
            | Self::GroupGrantSet
            | Self::GroupGrantRevoked
            | Self::GroupBotSubscriptionSet
            | Self::GroupBoardSet
            | Self::BoardCreated
            | Self::BoardUpdated
            | Self::BoardDeleted
            | Self::TaskCreated
            | Self::TaskUpdated
            | Self::TaskStateChanged => EventClass::Authority,
            Self::GroupStateChanged => EventClass::Presentation,
            Self::NotificationMuted => EventClass::Presentation,
            // How a Message behaves decides no right to read or act: a reader
            // that does not know the preference keeps the default and reads on.
            Self::UserInFlightMode => EventClass::Presentation,
            // Which Bot a User opens first decides no right either: it is a
            // pointer into Bots the User already owns, and a reader that does
            // not know it keeps the order it already had.
            Self::UserPrimaryBotSet => EventClass::Presentation,
        }
    }
}

impl FromStr for EventKind {
    type Err = UnknownEventKind;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "neha.user.joined" => Ok(Self::UserJoined),
            "neha.user.removed" => Ok(Self::UserRemoved),
            "neha.user.updated" => Ok(Self::UserUpdated),
            "neha.user.transferred" => Ok(Self::UserTransferred),
            "neha.invitation.changed" => Ok(Self::InvitationChanged),
            "neha.space.updated" => Ok(Self::SpaceUpdated),
            "neha.space.quotas_updated" => Ok(Self::SpaceQuotasUpdated),
            "neha.provider.added" => Ok(Self::ProviderAdded),
            "neha.provider.models_updated" => Ok(Self::ProviderModelsUpdated),
            "neha.provider.key_replaced" => Ok(Self::ProviderKeyReplaced),
            "neha.provider.removed" => Ok(Self::ProviderRemoved),
            "neha.bot.created" => Ok(Self::BotCreated),
            "neha.bot.moved" => Ok(Self::BotMoved),
            "neha.bot.updated" => Ok(Self::BotUpdated),
            "neha.bot.renamed" => Ok(Self::BotRenamed),
            "neha.bot.access.changed" => Ok(Self::BotAccessChanged),
            "neha.bot.deleted" => Ok(Self::BotDeleted),
            "neha.computer.created" => Ok(Self::ComputerCreated),
            "neha.computer.updated" => Ok(Self::ComputerUpdated),
            "neha.computer.renamed" => Ok(Self::ComputerRenamed),
            "neha.computer.deleted" => Ok(Self::ComputerDeleted),
            "neha.chat.created" => Ok(Self::ChatCreated),
            "neha.group.created" => Ok(Self::GroupCreated),
            "neha.group.member_added" => Ok(Self::GroupMemberAdded),
            "neha.group.member_removed" => Ok(Self::GroupMemberRemoved),
            "neha.group.deleted" => Ok(Self::GroupDeleted),
            "neha.group.grant_set" => Ok(Self::GroupGrantSet),
            "neha.group.grant_revoked" => Ok(Self::GroupGrantRevoked),
            "neha.group.bot_subscription_set" => Ok(Self::GroupBotSubscriptionSet),
            "neha.group.state_changed" => Ok(Self::GroupStateChanged),
            "neha.group.board_set" => Ok(Self::GroupBoardSet),
            "neha.task.created" => Ok(Self::TaskCreated),
            "neha.task.updated" => Ok(Self::TaskUpdated),
            "neha.task.state_changed" => Ok(Self::TaskStateChanged),
            "neha.board.created" => Ok(Self::BoardCreated),
            "neha.board.updated" => Ok(Self::BoardUpdated),
            "neha.board.deleted" => Ok(Self::BoardDeleted),
            "neha.message.added" => Ok(Self::MessageAdded),
            "neha.file.added" => Ok(Self::FileAdded),
            "neha.page.created" => Ok(Self::PageCreated),
            "neha.page.saved" => Ok(Self::PageSaved),
            "neha.page.renamed" => Ok(Self::PageRenamed),
            "neha.page.access.changed" => Ok(Self::PageAccessChanged),
            "neha.page.deleted" => Ok(Self::PageDeleted),
            "neha.page.transferred" => Ok(Self::PageTransferred),
            "neha.page.archived" => Ok(Self::PageArchived),
            "neha.run.queued" => Ok(Self::RunQueued),
            "neha.run.started" => Ok(Self::RunStarted),
            "neha.run.context" => Ok(Self::RunContext),
            "neha.run.access" => Ok(Self::RunAccess),
            "neha.run.finished" => Ok(Self::RunFinished),
            "neha.run.step" => Ok(Self::RunStep),
            "neha.action.started" => Ok(Self::ActionStarted),
            "neha.action.finished" => Ok(Self::ActionFinished),
            "neha.run.reply" => Ok(Self::RunReply),
            "neha.run.steered" => Ok(Self::RunSteered),
            "neha.approval.requested" => Ok(Self::ApprovalRequested),
            "neha.approval.decided" => Ok(Self::ApprovalDecided),
            "neha.approval.expired" => Ok(Self::ApprovalExpired),
            "neha.rule.added" => Ok(Self::RuleAdded),
            "neha.rule.removed" => Ok(Self::RuleRemoved),
            "neha.skill.added" => Ok(Self::SkillAdded),
            "neha.skill.removed" => Ok(Self::SkillRemoved),
            "neha.bot.skill.enabled" => Ok(Self::BotSkillEnabled),
            "neha.bot.skill.disabled" => Ok(Self::BotSkillDisabled),
            "neha.mcp.server.added" => Ok(Self::McpServerAdded),
            "neha.mcp.server.updated" => Ok(Self::McpServerUpdated),
            "neha.mcp.server.removed" => Ok(Self::McpServerRemoved),
            "neha.bot.mcp.enabled" => Ok(Self::BotMcpEnabled),
            "neha.bot.mcp.disabled" => Ok(Self::BotMcpDisabled),
            "neha.plugin.installed" => Ok(Self::PluginInstalled),
            "neha.plugin.removed" => Ok(Self::PluginRemoved),
            "neha.plugin.enabled" => Ok(Self::PluginEnabled),
            "neha.plugin.disabled" => Ok(Self::PluginDisabled),
            "neha.plugin.reported" => Ok(Self::PluginReported),
            "neha.memory.added" => Ok(Self::MemoryAdded),
            "neha.memory.removed" => Ok(Self::MemoryRemoved),
            "neha.memory.answered" => Ok(Self::MemoryAnswered),
            "neha.chat.compacted" => Ok(Self::ChatCompacted),
            "neha.run.planned" => Ok(Self::RunPlanned),
            "neha.vault.requested" => Ok(Self::VaultRequested),
            "neha.vault.saved" => Ok(Self::VaultSaved),
            "neha.vault.answered" => Ok(Self::VaultAnswered),
            "neha.vault.declined" => Ok(Self::VaultDeclined),
            "neha.credential.expired" => Ok(Self::CredentialExpired),
            "neha.vault.removed" => Ok(Self::VaultRemoved),
            "neha.vault.used" => Ok(Self::VaultUsed),
            "neha.vault.updated" => Ok(Self::VaultUpdated),
            "neha.computer.control" => Ok(Self::ScreenControl),
            "neha.run.waiting" => Ok(Self::RunWaiting),
            "neha.run.resumed" => Ok(Self::RunResumed),
            "neha.question.requested" => Ok(Self::QuestionRequested),
            "neha.question.decided" => Ok(Self::QuestionDecided),
            "neha.question.expired" => Ok(Self::QuestionExpired),
            "neha.standing_work.added" => Ok(Self::StandingWorkAdded),
            "neha.standing_work.updated" => Ok(Self::StandingWorkUpdated),
            "neha.standing_work.removed" => Ok(Self::StandingWorkRemoved),
            "neha.standing_work.fired" => Ok(Self::StandingWorkFired),
            "neha.standing_work.fingerprint" => Ok(Self::StandingWorkFingerprint),
            "neha.standing_work.auto_paused" => Ok(Self::StandingWorkAutoPaused),
            "neha.standing_work.stopped" => Ok(Self::StandingWorkStopped),
            "neha.notification.muted" => Ok(Self::NotificationMuted),
            "neha.user.in_flight_mode" => Ok(Self::UserInFlightMode),
            "neha.user.primary_bot_set" => Ok(Self::UserPrimaryBotSet),
            _ => Err(UnknownEventKind(text.to_owned())),
        }
    }
}

/// An event name this version does not know.
#[derive(Debug, thiserror::Error)]
#[error("unknown event kind: {0}")]
pub struct UnknownEventKind(pub String);

/// An event before the record assigns its sequence number and time.
#[derive(Clone, Debug, PartialEq)]
pub struct EventDraft {
    /// The kind.
    pub kind: EventKind,
    /// The kind's version.
    pub version: u16,
    /// Who wrote it.
    pub author: Author,
    /// The User a Bot acts for, when the author is a Bot.
    pub acting: Option<Id>,
    /// The data of its kind.
    pub data: serde_json::Value,
}

impl EventDraft {
    /// Builds a draft of the first version of a kind.
    #[must_use]
    pub fn new(kind: EventKind, author: Author, data: serde_json::Value) -> Self {
        Self {
            kind,
            version: 1,
            author,
            acting: None,
            data,
        }
    }

    /// Records the User a Bot acts for.
    #[must_use]
    pub fn acting(mut self, user: Id) -> Self {
        self.acting = Some(user);
        self
    }
}

/// A recorded event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct Event {
    /// The cursor of the event.
    pub seq: Seq,
    /// The kind.
    pub kind: EventKind,
    /// The kind's version.
    pub version: u16,
    /// When the Space recorded it.
    pub at: Timestamp,
    /// Who wrote it.
    pub author: Author,
    /// The User a Bot acts for, when the author is a Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting: Option<Id>,
    /// The command that wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Id>,
    /// The data of its kind.
    #[ts(type = "Record<string, unknown>")]
    pub data: serde_json::Value,
}

#[cfg(test)]
mod tests;

/// The data each event kind carries.
#[derive(Clone, Debug, PartialEq)]
pub enum EventData {
    /// A User joined the Space.
    UserJoined(UserJoined),
    /// A User left the Space.
    UserRemoved(UserRemoved),
    /// A User's role changed.
    UserUpdated(UserUpdated),
    /// The Owner transferred the Space.
    UserTransferred(UserTransferred),
    /// An Admin changed the pending invitation.
    InvitationChanged(InvitationChanged),
    /// An Admin changed the Space's settings.
    SpaceUpdated(SpaceUpdated),
    /// An Admin changed the Space's Desktop quotas.
    SpaceQuotasUpdated(SpaceQuotasUpdated),
    /// A Provider was connected.
    ProviderAdded(ProviderAdded),
    /// A Provider's Models were refreshed.
    ProviderModelsUpdated(ProviderModelsUpdated),
    /// A Provider's API key was replaced.
    ProviderKeyReplaced(ProviderKeyReplaced),
    /// A Provider and its Models were removed.
    ProviderRemoved(ProviderRemoved),
    /// A Bot was created.
    BotCreated(BotCreated),
    /// A Bot moved to another Computer.
    BotMoved(BotMoved),
    /// A Bot's owner changed its file access.
    BotUpdated(BotUpdated),
    /// A Bot's owner renamed it.
    BotRenamed(BotRenamed),
    /// A Bot's owner changed who else may use it.
    BotAccessChanged(BotAccessChanged),
    /// A Bot was deleted.
    BotDeleted(BotDeleted),
    /// A Computer was created.
    ComputerCreated(ComputerCreated),
    /// A Computer's owner changed its sharing.
    ComputerUpdated(ComputerUpdated),
    /// A Desktop's owner renamed it.
    ComputerRenamed(ComputerRenamed),
    /// A Desktop was deleted.
    ComputerDeleted(ComputerDeleted),
    /// A Chat was created.
    ChatCreated(ChatCreated),
    /// A Group was created.
    GroupCreated(GroupCreated),
    /// A User or Bot joined a Group.
    GroupMemberAdded(GroupMemberAdded),
    /// A User or Bot left a Group.
    GroupMemberRemoved(GroupMemberRemoved),
    /// A Group was deleted.
    GroupDeleted(GroupDeleted),
    /// A Group's role for a principal was set.
    GroupGrantSet(GroupGrantSet),
    /// A Group's role for a principal was revoked.
    GroupGrantRevoked(GroupGrantRevoked),
    /// A Bot's subscription in a Group changed.
    GroupBotSubscriptionSet(GroupBotSubscriptionSet),
    /// A Group's aggregate state changed.
    GroupStateChanged(GroupStateChanged),
    /// A Group chose its Board.
    GroupBoardSet(GroupBoardSet),
    /// A Task was created.
    TaskCreated(TaskCreated),
    /// A Task's attributes changed.
    TaskUpdated(TaskUpdated),
    /// A Task changed state.
    TaskStateChanged(TaskStateChanged),
    /// A Board was created.
    BoardCreated(BoardCreated),
    /// A Board's attributes changed.
    BoardUpdated(BoardUpdated),
    /// A Board was deleted.
    BoardDeleted(BoardDeleted),
    /// A Message was added.
    MessageAdded(MessageAdded),
    /// A File was added.
    FileAdded(FileAdded),
    /// A Bot created a Page.
    PageCreated(PageCreated),
    /// A Bot saved a Page.
    PageSaved(PageSaved),
    /// A Page's owner renamed it.
    PageRenamed(PageRenamed),
    /// A Page's owner changed who may read it.
    PageAccessChanged(PageAccessChanged),
    /// A Page's owner deleted it.
    PageDeleted(PageDeleted),
    /// A Page became the Space Owner's read-only archive.
    PageTransferred(PageTransferred),
    /// A Page became a read-only archive after its author Bot left.
    PageArchived(PageArchived),
    /// A run entered its Bot's queue.
    RunQueued(RunQueued),
    /// A run started.
    RunStarted(RunStarted),
    /// The directory a run works in.
    RunContext(RunContext),
    /// The file access a run's actions carry.
    RunAccess(RunAccess),
    /// A run finished.
    RunFinished(RunFinished),
    /// A run completed a step.
    RunStep(RunStep),
    /// A run started an action.
    ActionStarted(ActionStarted),
    /// A run finished an action.
    ActionFinished(ActionFinished),
    /// The Model's reply for one step.
    RunReply(RunReply),
    /// A User Message joined a working Run.
    RunSteered(RunSteered),
    /// A run waits for an approval.
    ApprovalRequested(Box<ApprovalRequested>),
    /// The acting User answered an approval.
    ApprovalDecided(ApprovalDecided),
    /// An unattended run's approval expired.
    ApprovalExpired(ApprovalExpired),
    /// A lasting rule was added.
    RuleAdded(RuleAdded),
    /// A lasting rule was removed.
    RuleRemoved(RuleRemoved),
    SkillAdded(SkillAdded),
    SkillRemoved(SkillRemoved),
    BotSkillEnabled(BotSkillEnabled),
    BotSkillDisabled(BotSkillDisabled),
    /// An MCP server was connected.
    McpServerAdded(McpServerAdded),
    /// An MCP server changed.
    McpServerUpdated(McpServerUpdated),
    /// An MCP server was disconnected.
    McpServerRemoved(McpServerRemoved),
    /// A Bot may use an MCP server.
    BotMcpEnabled(BotMcpEnabled),
    /// A Bot may no longer use an MCP server.
    BotMcpDisabled(BotMcpDisabled),
    /// A package was installed, with what it brought.
    PluginInstalled(PluginInstalled),
    /// A package was removed.
    PluginRemoved(PluginRemoved),
    /// The Space offers a package.
    PluginEnabled(PluginEnabled),
    /// The Space no longer offers a package.
    PluginDisabled(PluginDisabled),
    /// What a package's install skipped, one line each.
    PluginReported(PluginReported),
    /// A memory entry was added.
    MemoryAdded(MemoryAdded),
    /// A memory entry was removed.
    MemoryRemoved(MemoryRemoved),
    /// A memory tool call answered its Bot.
    MemoryAnswered(MemoryAnswered),
    /// A Bot compacted a span of a Chat's Messages into a summary.
    ChatCompacted(Compacted),
    /// A Bot replaced the plan of one run.
    RunPlanned(RunPlanned),
    /// A Bot asked the acting User for a Vault entry.
    VaultRequested(VaultRequested),
    /// The acting User saved a Vault entry.
    VaultSaved(VaultSaved),
    /// A Vault tool call answered its Bot.
    VaultAnswered(VaultAnswered),
    /// The acting User declined a Vault request.
    VaultDeclined(VaultDeclined),
    /// An unattended run's credential request expired.
    CredentialExpired(CredentialExpired),
    /// A Vault entry was removed.
    VaultRemoved(VaultRemoved),
    /// A Bot used a Vault entry in a Computer action.
    VaultUsed(VaultUsed),
    /// The acting User changed a Vault entry's metadata.
    VaultUpdated(VaultUpdated),
    /// A User's control of a screen changed.
    ScreenControl(ScreenControl),
    /// A run stood aside for a User's screen control or takeover request.
    RunWaiting(RunWaiting),
    /// A run that stood aside resumed its work.
    RunResumed(RunResumed),
    /// A Bot asked the acting User a Question.
    QuestionRequested(QuestionRequested),
    /// The acting User answered or skipped a Question.
    QuestionDecided(QuestionDecided),
    /// An unattended run's Question expired.
    QuestionExpired(QuestionExpired),
    /// A User created Standing Work.
    StandingWorkAdded(StandingWorkAdded),
    /// A User changed Standing Work.
    StandingWorkUpdated(StandingWorkUpdate),
    /// A User removed Standing Work.
    StandingWorkRemoved(StandingWorkRemoved),
    /// A Standing Work reached one of its scheduled times.
    StandingWorkFired(StandingWorkFired),
    /// A Watcher recorded an output fingerprint.
    StandingWorkFingerprint(StandingWorkFingerprint),
    /// Standing Work paused itself after consecutive failed runs.
    StandingWorkAutoPaused(StandingWorkAutoPaused),
    /// A Standing Work stopped because its Bot owner left.
    StandingWorkStopped(StandingWorkStopped),
    /// A User changed a notification mute.
    NotificationMuted(NotificationMuted),
    /// A User changed how a Message behaves while a Run works.
    UserInFlightMode(UserInFlightMode),
    /// A User changed the Bot they open first.
    UserPrimaryBotSet(UserPrimaryBotSet),
}

/// The first version of every event kind.
pub const KIND_VERSION: u16 = 1;

/// The version of the owner's answer that allows a Bot full access.
///
/// Full access takes the machine user's own rights, so the record keeps the
/// answer that widened it: a record written before this version replays as
/// granted, and the owner turns full access on again with an explicit answer.
pub const FULL_ACCESS_CONSENT_VERSION: u16 = 1;

impl EventKind {
    /// Returns the version of this kind this build writes.
    #[must_use]
    pub const fn supported_version(self) -> u16 {
        KIND_VERSION
    }

    /// Decodes and validates a kind's data.
    pub fn decode(self, data: &serde_json::Value) -> Result<EventData, EventDataError> {
        let decoded = match self {
            Self::UserJoined => EventData::UserJoined(decode(data)?),
            Self::UserRemoved => EventData::UserRemoved(decode(data)?),
            Self::UserUpdated => {
                let data: UserUpdated = decode(data)?;
                data.validate()?;
                EventData::UserUpdated(data)
            }
            Self::UserTransferred => EventData::UserTransferred(decode(data)?),
            Self::InvitationChanged => EventData::InvitationChanged(decode(data)?),
            Self::SpaceUpdated => EventData::SpaceUpdated(decode(data)?),
            Self::SpaceQuotasUpdated => EventData::SpaceQuotasUpdated(decode(data)?),
            Self::ProviderAdded => EventData::ProviderAdded(decode(data)?),
            Self::ProviderModelsUpdated => EventData::ProviderModelsUpdated(decode(data)?),
            Self::ProviderKeyReplaced => EventData::ProviderKeyReplaced(decode(data)?),
            Self::ProviderRemoved => EventData::ProviderRemoved(decode(data)?),
            Self::BotCreated => EventData::BotCreated(decode(data)?),
            Self::BotMoved => EventData::BotMoved(decode(data)?),
            Self::BotUpdated => EventData::BotUpdated(decode(data)?),
            Self::BotRenamed => EventData::BotRenamed(decode(data)?),
            Self::BotAccessChanged => {
                let data: BotAccessChanged = decode(data)?;
                data.validate()?;
                EventData::BotAccessChanged(data)
            }
            Self::BotDeleted => EventData::BotDeleted(decode(data)?),
            Self::ComputerCreated => EventData::ComputerCreated(decode(data)?),
            Self::ComputerUpdated => EventData::ComputerUpdated(decode(data)?),
            Self::ComputerRenamed => EventData::ComputerRenamed(decode(data)?),
            Self::ComputerDeleted => EventData::ComputerDeleted(decode(data)?),
            Self::ChatCreated => EventData::ChatCreated(decode(data)?),
            Self::GroupCreated => EventData::GroupCreated(decode(data)?),
            Self::GroupMemberAdded => EventData::GroupMemberAdded(decode(data)?),
            Self::GroupMemberRemoved => EventData::GroupMemberRemoved(decode(data)?),
            Self::GroupDeleted => EventData::GroupDeleted(decode(data)?),
            Self::GroupGrantSet => {
                let data: GroupGrantSet = decode(data)?;
                data.validate()?;
                EventData::GroupGrantSet(data)
            }
            Self::GroupGrantRevoked => {
                let data: GroupGrantRevoked = decode(data)?;
                data.validate()?;
                EventData::GroupGrantRevoked(data)
            }
            Self::GroupBotSubscriptionSet => EventData::GroupBotSubscriptionSet(decode(data)?),
            Self::GroupStateChanged => EventData::GroupStateChanged(decode(data)?),
            Self::GroupBoardSet => EventData::GroupBoardSet(decode(data)?),
            Self::TaskCreated => EventData::TaskCreated(decode(data)?),
            Self::TaskUpdated => EventData::TaskUpdated(decode(data)?),
            Self::TaskStateChanged => EventData::TaskStateChanged(decode(data)?),
            Self::BoardCreated => EventData::BoardCreated(decode(data)?),
            Self::BoardUpdated => EventData::BoardUpdated(decode(data)?),
            Self::BoardDeleted => EventData::BoardDeleted(decode(data)?),
            Self::MessageAdded => {
                let data: MessageAdded = decode(data)?;
                data.validate()?;
                EventData::MessageAdded(data)
            }
            Self::FileAdded => {
                let data: FileAdded = decode(data)?;
                data.validate()?;

                EventData::FileAdded(data)
            }
            Self::PageCreated => {
                let data: PageCreated = decode(data)?;
                data.validate()?;
                EventData::PageCreated(data)
            }
            Self::PageSaved => {
                let data: PageSaved = decode(data)?;
                data.validate()?;
                EventData::PageSaved(data)
            }
            Self::PageRenamed => {
                let data: PageRenamed = decode(data)?;
                data.validate()?;
                EventData::PageRenamed(data)
            }
            Self::PageAccessChanged => {
                let data: PageAccessChanged = decode(data)?;
                data.validate()?;
                EventData::PageAccessChanged(data)
            }
            Self::PageDeleted => {
                let data: PageDeleted = decode(data)?;
                data.validate()?;
                EventData::PageDeleted(data)
            }
            Self::PageTransferred => EventData::PageTransferred(decode(data)?),
            Self::PageArchived => EventData::PageArchived(decode(data)?),
            Self::RunQueued => EventData::RunQueued(decode(data)?),
            Self::RunStarted => EventData::RunStarted(decode(data)?),
            Self::RunContext => EventData::RunContext(decode(data)?),
            Self::RunAccess => EventData::RunAccess(decode(data)?),
            Self::RunFinished => {
                let data: RunFinished = decode(data)?;
                // Waiting is where a run stands while it asks, not how it
                // ends: a reader that saw it as an end would resume nothing.
                if matches!(data.status, RunStatus::Queued | RunStatus::Waiting) {
                    return Err(EventDataError::Data(
                        "a finished run cannot be queued or waiting".to_owned(),
                    ));
                }

                EventData::RunFinished(data)
            }
            Self::RunStep => {
                let data: RunStep = decode(data)?;
                data.validate()?;

                EventData::RunStep(data)
            }
            Self::ActionStarted => {
                let data: ActionStarted = decode(data)?;
                data.validate()?;

                EventData::ActionStarted(data)
            }
            Self::ActionFinished => EventData::ActionFinished(decode(data)?),
            Self::RunReply => EventData::RunReply(decode(data)?),
            Self::RunSteered => EventData::RunSteered(decode(data)?),
            Self::ApprovalRequested => {
                EventData::ApprovalRequested(Box::new(decode_approval_requested(data)?))
            }
            Self::ApprovalDecided => EventData::ApprovalDecided(decode(data)?),
            Self::ApprovalExpired => EventData::ApprovalExpired(decode(data)?),
            Self::RuleAdded => EventData::RuleAdded(decode(data)?),
            Self::RuleRemoved => EventData::RuleRemoved(decode(data)?),
            Self::SkillAdded => {
                let data: SkillAdded = decode(data)?;
                data.validate()?;
                EventData::SkillAdded(data)
            }
            Self::SkillRemoved => EventData::SkillRemoved(decode(data)?),
            Self::BotSkillEnabled => EventData::BotSkillEnabled(decode(data)?),
            Self::BotSkillDisabled => EventData::BotSkillDisabled(decode(data)?),
            Self::McpServerAdded => EventData::McpServerAdded(mcp::decode_added(data)?),
            Self::McpServerUpdated => EventData::McpServerUpdated(decode(data)?),
            Self::McpServerRemoved => EventData::McpServerRemoved(decode(data)?),
            Self::BotMcpEnabled => EventData::BotMcpEnabled(decode(data)?),
            Self::BotMcpDisabled => EventData::BotMcpDisabled(decode(data)?),
            Self::PluginInstalled => {
                let data: PluginInstalled = decode(data)?;
                data.validate()?;
                EventData::PluginInstalled(data)
            }
            Self::PluginReported => {
                let data: PluginReported = decode(data)?;
                data.validate()?;
                EventData::PluginReported(data)
            }
            Self::PluginRemoved => EventData::PluginRemoved(decode(data)?),
            Self::PluginEnabled => EventData::PluginEnabled(decode(data)?),
            Self::PluginDisabled => EventData::PluginDisabled(decode(data)?),
            Self::MemoryAdded => {
                let data: MemoryAdded = decode(data)?;
                data.validate()?;

                EventData::MemoryAdded(data)
            }
            Self::MemoryRemoved => EventData::MemoryRemoved(decode(data)?),
            Self::MemoryAnswered => {
                let data: MemoryAnswered = decode(data)?;
                data.validate()?;

                EventData::MemoryAnswered(data)
            }
            Self::ChatCompacted => EventData::ChatCompacted(decode(data)?),
            Self::RunPlanned => {
                let data: RunPlanned = decode(data)?;
                data.validate()?;

                EventData::RunPlanned(data)
            }
            Self::VaultRequested => {
                let data: VaultRequested = decode(data)?;
                data.validate()?;

                EventData::VaultRequested(data)
            }
            Self::VaultSaved => {
                let data: VaultSaved = decode(data)?;
                data.validate()?;

                EventData::VaultSaved(data)
            }
            Self::VaultAnswered => {
                let data: VaultAnswered = decode(data)?;
                data.validate()?;

                EventData::VaultAnswered(data)
            }
            Self::VaultDeclined => EventData::VaultDeclined(decode(data)?),
            Self::CredentialExpired => EventData::CredentialExpired(decode(data)?),
            Self::VaultRemoved => EventData::VaultRemoved(decode(data)?),
            Self::VaultUsed => EventData::VaultUsed(decode(data)?),
            Self::VaultUpdated => {
                let data: VaultUpdated = decode(data)?;
                data.validate()?;

                EventData::VaultUpdated(data)
            }
            Self::ScreenControl => EventData::ScreenControl(decode(data)?),
            Self::RunWaiting => {
                let data: RunWaiting = decode(data)?;
                data.validate()?;

                EventData::RunWaiting(data)
            }
            Self::RunResumed => {
                let data: RunResumed = decode(data)?;
                data.validate()?;

                EventData::RunResumed(data)
            }
            Self::QuestionRequested => {
                let data: QuestionRequested = decode(data)?;
                data.validate()?;

                EventData::QuestionRequested(data)
            }
            Self::QuestionDecided => {
                let data: QuestionDecided = decode(data)?;
                data.validate()?;

                EventData::QuestionDecided(data)
            }
            Self::QuestionExpired => EventData::QuestionExpired(decode(data)?),
            Self::StandingWorkAdded => {
                let data: StandingWorkAdded = decode(data)?;
                data.validate()?;
                EventData::StandingWorkAdded(data)
            }
            Self::StandingWorkUpdated => {
                let data: StandingWorkUpdate = decode(data)?;
                data.validate()?;
                EventData::StandingWorkUpdated(data)
            }
            Self::StandingWorkRemoved => EventData::StandingWorkRemoved(decode(data)?),
            Self::StandingWorkFired => {
                let data: StandingWorkFired = decode(data)?;
                data.validate()?;
                EventData::StandingWorkFired(data)
            }
            Self::StandingWorkFingerprint => {
                let data: StandingWorkFingerprint = decode(data)?;
                data.validate()?;
                EventData::StandingWorkFingerprint(data)
            }
            Self::StandingWorkAutoPaused => EventData::StandingWorkAutoPaused(decode(data)?),
            Self::StandingWorkStopped => EventData::StandingWorkStopped(decode(data)?),
            Self::NotificationMuted => EventData::NotificationMuted(decode(data)?),
            Self::UserInFlightMode => EventData::UserInFlightMode(decode(data)?),
            Self::UserPrimaryBotSet => EventData::UserPrimaryBotSet(decode(data)?),
        };

        Ok(decoded)
    }

    /// Checks that the author and acting User fit the kind.
    pub fn validate_author(self, author: Author, acting: Option<Id>) -> Result<(), EventDataError> {
        match self {
            Self::UserJoined
            | Self::UserRemoved
            | Self::UserUpdated
            | Self::UserTransferred
            | Self::InvitationChanged
            | Self::SpaceUpdated
            | Self::SpaceQuotasUpdated
            | Self::ProviderAdded
            | Self::ProviderModelsUpdated
            | Self::ProviderKeyReplaced
            | Self::ProviderRemoved
            | Self::BotCreated
            | Self::BotMoved
            | Self::BotUpdated
            | Self::BotRenamed
            | Self::BotAccessChanged
            | Self::BotDeleted
            | Self::ComputerCreated
            | Self::ComputerUpdated
            | Self::ComputerRenamed
            | Self::ComputerDeleted
            | Self::ChatCreated
            | Self::GroupCreated
            | Self::GroupMemberAdded
            | Self::GroupMemberRemoved
            | Self::GroupDeleted
            | Self::GroupGrantSet
            | Self::GroupGrantRevoked
            | Self::GroupBotSubscriptionSet
            | Self::GroupBoardSet
            | Self::BoardCreated
            | Self::BoardUpdated
            | Self::BoardDeleted
            | Self::SkillAdded
            | Self::SkillRemoved
            | Self::BotSkillEnabled
            | Self::BotSkillDisabled
            | Self::McpServerAdded
            | Self::McpServerUpdated
            | Self::McpServerRemoved
            | Self::BotMcpEnabled
            | Self::BotMcpDisabled
            | Self::PluginInstalled
            | Self::PluginRemoved
            | Self::PluginEnabled
            | Self::PluginDisabled
            | Self::PluginReported
            | Self::ScreenControl => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::GroupStateChanged => {}
            Self::TaskCreated | Self::TaskUpdated | Self::TaskStateChanged => {
                if !matches!(
                    (author, acting),
                    (Author::User(_), None) | (Author::Bot(_), Some(_))
                ) {
                    return Err(EventDataError::Author);
                }
            }
            Self::NotificationMuted => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::UserInFlightMode => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::UserPrimaryBotSet => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::StandingWorkAdded | Self::StandingWorkUpdated | Self::StandingWorkRemoved => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            Self::StandingWorkFired
            | Self::StandingWorkFingerprint
            | Self::StandingWorkAutoPaused => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            Self::MessageAdded | Self::FileAdded => match (author, acting) {
                (Author::User(_), None) | (Author::Bot(_), Some(_)) => {}
                _ => return Err(EventDataError::Author),
            },
            Self::PageCreated | Self::PageSaved => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            Self::PageRenamed
            | Self::PageAccessChanged
            | Self::PageDeleted
            | Self::PageTransferred
            | Self::PageArchived => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::RunQueued
            | Self::RunStarted
            | Self::RunContext
            | Self::RunAccess
            | Self::RunFinished
            | Self::RunStep
            | Self::ActionStarted
            | Self::ActionFinished
            | Self::RunReply
            | Self::ApprovalRequested
            | Self::QuestionRequested
            | Self::ApprovalExpired
            | Self::CredentialExpired
            | Self::QuestionExpired => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            // A steer is the User's own input, not the Bot's: the Run it
            // names belongs to the User it acts for, and no other author may
            // bind a Message to it.
            Self::RunSteered => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            // The Bot writes the wait it stood aside with; the User who
            // answered writes the answer.
            Self::RunWaiting => match (author, acting) {
                (Author::Bot(_), Some(_)) | (Author::User(_), Some(_)) => {}
                _ => return Err(EventDataError::Author),
            },
            // The resume is the run's own transition: the Bot writes it for
            // the User it acts for, whoever ended the wait.
            Self::RunResumed => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            Self::ApprovalDecided | Self::QuestionDecided | Self::RuleAdded | Self::RuleRemoved => {
                if !matches!(author, Author::User(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            // A memory write and a memory answer are record operations the
            // Bot runs: they are authored by the Bot with the User it acts
            // for. A plan write is one too.
            Self::MemoryAdded | Self::MemoryAnswered | Self::RunPlanned => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            // A removal is authored by the User who removes the entry; the
            // Bot authors it, acting for that User, when it removes a note.
            Self::MemoryRemoved => match (author, acting) {
                (Author::User(_), None) => {}
                (Author::User(user), Some(acting)) if user == acting => {}
                (Author::Bot(_), Some(_)) => {}
                _ => return Err(EventDataError::Author),
            },
            // A compaction is the Bot's record operation, acting for a User.
            Self::ChatCompacted => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            // A Vault request, answer, and use are the Bot's record
            // operations, acting for the User whose card asks.
            Self::VaultRequested | Self::VaultAnswered | Self::VaultUsed => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            // Saving and declining are the acting User's answers.
            Self::VaultSaved | Self::VaultDeclined => {
                if !matches!(author, Author::User(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            // A removal is authored by the User who removes the entry; the
            // Bot authors it, acting for that User, when it removes one.
            Self::VaultRemoved => match (author, acting) {
                (Author::User(_), None) => {}
                (Author::User(user), Some(acting)) if user == acting => {}
                (Author::Bot(_), Some(_)) => {}
                _ => return Err(EventDataError::Author),
            },
            // An update is the acting User's change to their own entry.
            Self::VaultUpdated => match (author, acting) {
                (Author::User(_), None) => {}
                (Author::User(user), Some(acting)) if user == acting => {}
                _ => return Err(EventDataError::Author),
            },
            // The deleting Bot writes the notice while acting for the creator.
            Self::StandingWorkStopped => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
        }

        Ok(())
    }
}

fn decode<T: serde::de::DeserializeOwned>(data: &serde_json::Value) -> Result<T, EventDataError> {
    serde_json::from_value(data.clone()).map_err(|error| EventDataError::Data(error.to_string()))
}

impl EventDraft {
    /// Checks the kind, version, author, and data before the record holds it.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.version != self.kind.supported_version() {
            return Err(EventDataError::Version(self.version));
        }
        self.kind.validate_author(self.author, self.acting)?;
        self.kind.decode(&self.data)?;
        match self.kind {
            EventKind::NotificationMuted => {
                let data: NotificationMuted = decode(&self.data)?;
                if self.author != Author::User(data.user) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::UserInFlightMode => {
                let data: UserInFlightMode = decode(&self.data)?;
                if self.author != Author::User(data.user) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::UserRemoved => {
                let data: UserRemoved = decode(&self.data)?;
                if self.author != Author::User(data.user) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::UserPrimaryBotSet => {
                let data: UserPrimaryBotSet = decode(&self.data)?;
                if self.author != Author::User(data.user) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::PageTransferred => {
                let data: PageTransferred = decode(&self.data)?;
                if self.author != Author::User(data.from) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::PageArchived => {
                let data: PageArchived = decode(&self.data)?;
                if self.author != Author::User(data.archived_by) {
                    return Err(EventDataError::Author);
                }
            }
            _ => {}
        }

        Ok(())
    }
}

/// An event does not fit the schema of its kind.
#[derive(Debug, thiserror::Error)]
pub enum EventDataError {
    /// The kind's data does not match its schema.
    #[error("event data does not match its kind: {0}")]
    Data(String),
    /// The author or acting User does not fit the kind.
    #[error("the event's author does not fit its kind")]
    Author,
    /// The version is not one this build writes.
    #[error("event version {0} is not supported")]
    Version(u16),
}

/// The data of `neha.user.joined`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserJoined {
    /// The display name.
    pub display_name: String,
    /// Whether the account is the Admin.
    pub is_admin: bool,
}

/// The data of `neha.user.removed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserRemoved {
    /// The User who left.
    pub user: Id,
    /// The Space Owner who receives shared Pages and succeeds to owned Groups.
    pub owner: Id,
}

impl UserJoined {
    /// Returns the role this join records.
    ///
    /// The first User is the Space's Owner; every other User is a Member. The
    /// record wrote a boolean before roles existed, so a later role change
    /// arrives as a `neha.user.updated` event.
    #[must_use]
    pub const fn role(&self) -> crate::role::Role {
        if self.is_admin {
            crate::role::Role::Owner
        } else {
            crate::role::Role::Member
        }
    }
}

/// The data of `neha.user.updated`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserUpdated {
    /// The User whose role changed.
    pub user: Id,
    /// The role it now holds.
    pub role: crate::role::Role,
}

impl UserUpdated {
    /// Checks the data fits the kind.
    ///
    /// Ownership moves only through `neha.user.transferred`, so a role change
    /// never names the Owner role.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.role == crate::role::Role::Owner {
            return Err(EventDataError::Data(
                "ownership moves only by transfer".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The data of `neha.user.transferred`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserTransferred {
    /// The User who receives the Space.
    pub to: Id,
}

/// The data of `neha.invitation.changed`.
///
/// The event says the pending invitation moved; the invitation itself stays
/// out of the record, so no secret or digest reaches an event.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct InvitationChanged {}

/// The data of `neha.space.updated`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceUpdated {
    /// Whether a User who joins receives their first Bot.
    pub welcome_bot: bool,
    /// Whether all Standing Work is paused by the Space's administrator.
    #[serde(default)]
    pub standing_work_paused: bool,
}

/// The data of `neha.space.quotas_updated`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceQuotasUpdated {
    /// How many Desktops one User may hold.
    pub desktops_per_user: u32,
    /// How many Desktops the whole Space may hold.
    pub desktops_per_space: u32,
}

/// The data of `neha.provider.added`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderAdded {
    /// The Provider identifier.
    pub provider: Id,
    /// The catalog vendor this Provider came from.
    #[serde(default)]
    pub vendor: Option<String>,
    /// A catalog vendor whose metadata this custom Provider's Models inherit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// How the Provider learned its Models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_mode: Option<crate::surface::ProviderDiscoveryMode>,
    /// The protocol it speaks.
    pub protocol: String,
    /// Its base address.
    pub base_url: String,
    /// The Models it offers.
    pub models: Vec<ModelData>,
    /// The default Model.
    #[serde(default)]
    pub default_model: Option<Id>,
    /// The Space's default thinking level.
    #[serde(default)]
    pub thinking: Option<crate::surface::ThinkingLevel>,
}

/// One Model a Provider offers.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ModelData {
    /// The Model identifier.
    pub id: Id,
    /// The name the Provider expects.
    pub name: String,
    /// The context window in tokens.
    pub context_limit: u32,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether it reads images.
    pub reads_images: bool,
    /// Whether it can think before it answers.
    #[serde(default)]
    pub thinks: bool,
    /// Whether it can call tools.
    #[serde(default = "model_tools_default")]
    pub tools: bool,
    /// The value each thinking level sends to the Provider API.
    ///
    /// Absent means the record was written before a Model carried a mapping;
    /// `thinking_levels` below then says how it reads.
    #[serde(default)]
    pub thinking: Option<crate::surface::Thinking>,
    /// The thinking levels it supports; empty means every level.
    ///
    /// This is a record written before a Model carried a mapping; a replay
    /// materializes `thinking` from it.
    #[serde(default)]
    pub thinking_levels: Vec<crate::surface::ThinkingLevel>,
    /// Where the Model's values came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::surface::ModelSource>,
    /// The fields an Admin stated instead of inheriting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<crate::surface::ModelOverrides>,
    /// The human-readable name the metadata gives, when it differs from `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// The lifecycle status the metadata names, such as `deprecated`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The day the metadata says the Model was released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    /// Whether at least one capability used the conservative fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_unavailable: Option<bool>,
    /// Where each field came from, when the record knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_sources: Option<crate::surface::ModelFieldSources>,
}

/// Models recorded before tools were a capability could call them.
const fn model_tools_default() -> bool {
    true
}

/// The data of `neha.provider.models_updated`.
///
/// A refresh replaces the Models the Provider offers. Choosing the Space's
/// default Model also names the Provider's whole current list, so every Model
/// keeps its identity and the projection holds one default.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderModelsUpdated {
    /// The Provider.
    pub provider: Id,
    /// The Models it now offers.
    pub models: Vec<ModelData>,
    /// The Model the Space uses by default now.
    #[serde(default)]
    pub default_model: Option<Id>,
}

/// The data of `neha.provider.key_replaced`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderKeyReplaced {
    /// The Provider whose key was replaced.
    pub provider: Id,
}

/// The data of `neha.provider.removed`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderRemoved {
    /// The Provider that was removed.
    pub provider: Id,
}

/// The data of `neha.bot.created`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotCreated {
    /// The Bot identifier.
    pub bot: Id,
    /// The User who owns it.
    pub owner: Id,
    /// Its name.
    pub name: String,
    /// Its Computer.
    pub computer: Id,
    /// Its Chat with the owner.
    pub chat: Id,
    /// Its thinking level; absent uses the Space's default.
    #[serde(default)]
    pub thinking: Option<crate::surface::ThinkingLevel>,
    /// Its Model; absent uses the Space's default.
    #[serde(default)]
    pub model: Option<Id>,
    /// The picture the User chose, if any; absent leaves it to the client.
    /// The skip keeps the generated reader type optional for old records; this
    /// event only decodes on the Space side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<crate::surface::BotPicture>,
    /// How it answers unaddressed Group Messages.
    #[serde(default)]
    pub response_mode: crate::surface::BotResponseMode,
    /// Whether its owner lets it manage the owner's Bots and Groups.
    ///
    /// A record written before the capability reads as off.
    #[serde(default)]
    pub manage_bots: bool,
}

/// The data of `neha.bot.moved`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotMoved {
    /// The Bot that moved.
    pub bot: Id,
    /// The Computer it worked on.
    pub from: Id,
    /// The Computer it works on now.
    pub to: Id,
}

/// The data of `neha.bot.updated`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotUpdated {
    /// The Bot.
    pub bot: Id,
    /// Whether it may write outside its Workspace fence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access: Option<bool>,
    /// The version of the owner's answer that allows full access.
    ///
    /// Absent in a record written before the answer was versioned; such a
    /// record replays as granted, and only a new explicit answer turns full
    /// access on again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access_version: Option<u16>,
    /// The complete list of extra folders it may write.
    ///
    /// `Some(empty)` removes every grant; `None` leaves them unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<Vec<String>>,
    /// The Model it uses; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Id>,
    /// Its thinking level; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<crate::surface::ThinkingLevel>,
    /// Whether it goes back to the Space's default Model.
    ///
    /// A record written before the field replays false, so an old update
    /// never clears a Model the owner chose.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_model: bool,
    /// Whether it goes back to the Space's default thinking level.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_thinking: bool,
    /// The Group response mode; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_mode: Option<crate::surface::BotResponseMode>,
    /// Whether its owner lets it manage the owner's Bots and Groups.
    ///
    /// Absent leaves the capability unchanged, so an old update never turns it
    /// on or off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manage_bots: Option<bool>,
}

/// The data of `neha.bot.renamed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotRenamed {
    /// The Bot.
    pub bot: Id,
    /// Its new name.
    pub name: String,
}

/// Who may use a Bot besides its owner.
///
/// The owner always may. Sharing widens the users who may open a Chat with it
/// and use it; it never lets another User change the Bot or read the owner's
/// Chats.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BotAccess {
    /// Only its owner.
    #[default]
    OwnerOnly,
    /// Every User of the Space.
    Everyone,
    /// The named Users, besides the owner.
    Named {
        /// The User identifiers.
        users: Vec<Id>,
    },
}

impl BotAccess {
    /// Returns whether `user` may use a Bot its `owner` owns.
    #[must_use]
    pub fn allows(&self, owner: Id, user: Id) -> bool {
        if user == owner {
            return true;
        }
        match self {
            Self::OwnerOnly => false,
            Self::Everyone => true,
            Self::Named { users } => users.contains(&user),
        }
    }

    /// Returns the Users a named access lists, and no User for the other modes.
    #[must_use]
    pub fn named(&self) -> &[Id] {
        match self {
            Self::Named { users } => users,
            Self::OwnerOnly | Self::Everyone => &[],
        }
    }
}

/// The data of `neha.bot.access.changed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotAccessChanged {
    /// The Bot.
    pub bot: Id,
    /// Who else may use it.
    pub access: BotAccess,
}

impl BotAccessChanged {
    /// Checks the access fits what a Bot may record.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if let BotAccess::Named { users } = &self.access {
            if users.is_empty() {
                return Err(EventDataError::Data(
                    "a named Bot access lists at least one User".to_owned(),
                ));
            }
            let mut seen = std::collections::HashSet::new();
            if users.iter().any(|user| !seen.insert(*user)) {
                return Err(EventDataError::Data(
                    "a named Bot access lists each User once".to_owned(),
                ));
            }
        }

        Ok(())
    }
}

/// The data of `neha.bot.deleted`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotDeleted {
    /// The deleted Bot.
    pub bot: Id,
    /// The owner who deleted it.
    pub deleted_by: Id,
    /// The Groups that held the Bot before deletion.
    pub groups: Vec<Id>,
}

/// What a Computer is: the machine Neha runs on, or the Space itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputerKind {
    /// The machine the User runs Neha on.
    Local,
    /// A Computer the Space runs itself.
    Hosted,
}

impl ComputerKind {
    /// Returns the canonical recorded name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Hosted => "hosted",
        }
    }

    /// Reads a recorded name.
    ///
    /// Records written before the names settled say `real` and `managed`; a
    /// reading build maps them to the current names instead of failing, so an
    /// old record still replays. Anything else is an error: a reader must not
    /// guess what an unknown kind means.
    #[must_use]
    pub fn parse(kind: &str) -> Option<Self> {
        match kind {
            "local" | "real" => Some(Self::Local),
            "hosted" | "managed" => Some(Self::Hosted),
            _ => None,
        }
    }
}

impl Serialize for ComputerKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ComputerKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let kind = String::deserialize(deserializer)?;
        Self::parse(&kind)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown Computer kind `{kind}`")))
    }
}

/// Whether more than one Bot may use a Computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ComputerSharing {
    /// More than one Bot MAY use this Computer.
    Shared,
    /// One Bot uses this Computer.
    Exclusive,
}

/// The data of `neha.computer.created`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerCreated {
    /// The Computer identifier.
    pub computer: Id,
    /// The User who owns it.
    pub owner: Id,
    /// The kind of Computer.
    pub kind: ComputerKind,
    /// The Computer's workspace directory.
    pub workspace: String,
    /// Its name for its owner.
    #[serde(default)]
    pub name: String,
    /// Who may use it.
    ///
    /// Absent in a record written before sharing was recorded. Such a record
    /// replays as exclusive for a Hosted Computer and shared for a Local one.
    #[serde(default)]
    pub sharing: Option<ComputerSharing>,
    /// Whether it is its owner's Space Computer.
    #[serde(default)]
    pub space: bool,
}

/// The data of `neha.computer.updated`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerUpdated {
    /// The Computer.
    pub computer: Id,
    /// Who may use it now.
    pub sharing: ComputerSharing,
}

/// The data of `neha.computer.renamed`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerRenamed {
    /// The Desktop.
    pub computer: Id,
    /// Its name for its owner.
    pub name: String,
}

/// The data of `neha.computer.deleted`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerDeleted {
    /// The Desktop.
    pub computer: Id,
}

/// The object a User's notification mute covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotificationScope {
    /// Every notification in the Space.
    Space,
    /// Every notification in one Group.
    Group { group: Id },
    /// Every notification from one Bot.
    Bot { bot: Id },
}

// Serde's internally tagged unit variant ignores unrecognised fields. That
// would turn a malformed local scope into a Space-wide mute, so validate the
// exact object shape here while keeping the published tagged wire form.
impl<'de> Deserialize<'de> for NotificationScope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error as _;

        let value = serde_json::Value::deserialize(deserializer)?;
        let object = value
            .as_object()
            .ok_or_else(|| D::Error::custom("a mute scope is an object"))?;
        match object.get("kind").and_then(serde_json::Value::as_str) {
            Some("space") if object.len() == 1 => Ok(Self::Space),
            Some("group") if object.len() == 2 => {
                let group =
                    serde_json::from_value(object["group"].clone()).map_err(D::Error::custom)?;
                Ok(Self::Group { group })
            }
            Some("bot") if object.len() == 2 => {
                let bot =
                    serde_json::from_value(object["bot"].clone()).map_err(D::Error::custom)?;
                Ok(Self::Bot { bot })
            }
            _ => Err(D::Error::custom(
                "a mute scope has unknown or missing fields",
            )),
        }
    }
}

/// The data of `neha.notification.muted`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct NotificationMuted {
    /// The User whose preference changed.
    pub user: Id,
    /// The object the preference covers.
    pub scope: NotificationScope,
    /// Whether matching notifications are muted.
    pub muted: bool,
}

/// The data of `neha.user.in_flight_mode`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserInFlightMode {
    /// The User whose preference changed.
    pub user: Id,
    /// How the next Message behaves while its Bot's Run is working.
    pub in_flight_mode: InFlightMode,
}

/// The data of `neha.user.primary_bot_set`.
///
/// The pointer is the User's own: it can name only a Bot the User owns, and a
/// Space that already ran its first-Bot offer keeps the event even after the
/// Bot is gone. That is what stops a deleted Bot from coming back.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserPrimaryBotSet {
    /// The User whose entry point changed.
    pub user: Id,
    /// The Bot the User chose, or none.
    pub bot: Option<Id>,
}

/// The data of `neha.chat.created`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ChatCreated {
    /// The Chat identifier.
    pub chat: Id,
    /// The User who owns it.
    pub owner: Id,
    /// The Bot the Chat is with.
    pub bot: Id,
}

/// The chain projection of a Bot Message that hands work to another Bot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    /// The Message that started the root request.
    pub root: Id,
    /// How many handoffs have happened, starting at one.
    pub hop: u8,
    /// The Bots on the chain, including the source and target.
    pub path: Vec<Id>,
    /// The send command that makes this Message idempotent.
    pub command: Id,
}

/// The record's hard ceiling on one handoff chain.
pub const MAX_HANDOFF_HOPS: u8 = 32;

/// The data of `neha.message.added`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct MessageAdded {
    /// The Message identifier.
    pub message: Id,
    /// The Chat it belongs to.
    pub chat: Id,
    /// Its text.
    pub text: String,
    /// The File it carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Id>,
    /// The run it belongs to.
    #[serde(default)]
    pub run: Option<Id>,
    /// Every run this Message started, for a Message addressed to several Bots.
    #[serde(default)]
    pub runs: Vec<Id>,
    /// The User or Bot members the Message explicitly addresses.
    #[serde(default)]
    pub mentions: Vec<Id>,
    /// Whether the structured address names every Bot.
    #[serde(default)]
    pub all_bots: bool,
    /// The Message this one replies to, within the same Conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Id>,
    /// The Card it carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<CardData>,
    /// The handoff chain, when this Bot Message requests another Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<Handoff>,
}

impl MessageAdded {
    /// Checks the Card a Message carries fits what a Space accepts.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if let Some(card) = &self.card {
            card.validate()?;
        }
        if let Some(handoff) = &self.handoff
            && (!(1..=MAX_HANDOFF_HOPS).contains(&handoff.hop)
                || handoff.path.len() != usize::from(handoff.hop) + 1)
        {
            return Err(EventDataError::Data(
                "a handoff has one to thirty-two hops and names every Bot on its path".to_owned(),
            ));
        }
        if self.handoff.is_some() && (self.run.is_none() || self.runs.len() != 1 || self.all_bots) {
            return Err(EventDataError::Data(
                "a handoff names its source Run and one target Run".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The kind of Card an MCP tool's app makes.
pub const APP_CARD_KIND: &str = "app";

/// The kind of Card that asks the acting User a Question.
pub const QUESTION_CARD_KIND: &str = "question";

/// The kind of Card that shows a Task.
pub const TASK_CARD_KIND: &str = "task";

/// The largest JSON a Card carries for its input or its result.
pub const MAX_CARD_VALUE_BYTES: usize = 64 * 1024;

/// The largest Content Security Policy a Card carries.
pub const MAX_CARD_CSP_BYTES: usize = 2 * 1024;

/// A Card a Message shows after its text.
///
/// A Card's kind picks the fields it takes: an `app` Card names the File that
/// holds its HTML and carries the tool's input and result, while a kind this
/// build does not know keeps its fields as bounded opaque data, so a client
/// shows a placeholder and a reader still replays the record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct CardData {
    /// The Card's kind.
    pub kind: String,
    /// The File that holds an `app` Card's HTML.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Id>,
    /// The tool arguments an `app` Card shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "unknown")]
    pub input: Option<serde_json::Value>,
    /// The tool result an `app` Card shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "unknown")]
    pub result: Option<serde_json::Value>,
    /// The Content Security Policy a client applies to an `app` Card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csp: Option<String>,
    /// The Question a `question` Card asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<Id>,
    /// The Task a `task` Card shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<Id>,
}

impl CardData {
    /// Checks the fields a Card's kind takes before the record holds them.
    ///
    /// An `app` Card must name the File that holds its HTML. A kind this build
    /// does not know is kept as opaque bounded data, so a reader replays a Card
    /// a newer Space wrote instead of reporting the whole record corrupt.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.kind == APP_CARD_KIND && self.file.is_none() {
            return Err(EventDataError::Data(
                "an app Card must carry the File that holds its HTML".to_owned(),
            ));
        }
        if self.kind == PAGE_CARD_KIND {
            if self.file.is_some() || self.result.is_some() || self.csp.is_some() {
                return Err(EventDataError::Data(
                    "a page Card carries only its Page reference".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "a page Card must carry its Page reference".to_owned(),
                ));
            };
            let reference: PageCardReference =
                serde_json::from_value(input.clone()).map_err(|_| {
                    EventDataError::Data(
                        "a page Card's input must name its Page and version".to_owned(),
                    )
                })?;
            if reference.version == 0 {
                return Err(EventDataError::Data(
                    "a page Card's version must be positive".to_owned(),
                ));
            }
        }
        if self.kind == QUESTION_CARD_KIND {
            if self.file.is_some() || self.result.is_some() || self.csp.is_some() {
                return Err(EventDataError::Data(
                    "a question Card carries only its Question and input".to_owned(),
                ));
            }
            if self.question.is_none() {
                return Err(EventDataError::Data(
                    "a question Card must name its Question".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "a question Card must carry its input".to_owned(),
                ));
            };
            let input: QuestionInput = serde_json::from_value(input.clone())
                .map_err(|error| EventDataError::Data(error.to_string()))?;
            input.validate()?;
        } else if self.kind == TASK_CARD_KIND {
            if self.file.is_some()
                || self.result.is_some()
                || self.csp.is_some()
                || self.question.is_some()
            {
                return Err(EventDataError::Data(
                    "a task Card carries only its Task reference".to_owned(),
                ));
            }
            if self.task.is_none() {
                return Err(EventDataError::Data(
                    "a task Card must name its Task".to_owned(),
                ));
            }
        } else if self.question.is_some() {
            return Err(EventDataError::Data(
                "only a question Card names a Question".to_owned(),
            ));
        }
        for (what, value) in [("input", &self.input), ("result", &self.result)] {
            let Some(value) = value else {
                continue;
            };
            if !matches!(
                value,
                serde_json::Value::Object(_)
                    | serde_json::Value::Array(_)
                    | serde_json::Value::Null
            ) {
                return Err(EventDataError::Data(format!(
                    "a Card's {what} must be an object, an array, or null"
                )));
            }
            let length = serde_json::to_vec(value)
                .map_err(|error| EventDataError::Data(error.to_string()))?
                .len();
            if length > MAX_CARD_VALUE_BYTES {
                return Err(EventDataError::Data(format!(
                    "a Card's {what} must be at most {} KiB",
                    MAX_CARD_VALUE_BYTES / 1024
                )));
            }
        }
        if let Some(csp) = &self.csp
            && (csp.len() > MAX_CARD_CSP_BYTES
                || !csp
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() || byte == b' '))
        {
            return Err(EventDataError::Data(format!(
                "a Card's policy must be at most {} KiB of printable ASCII",
                MAX_CARD_CSP_BYTES / 1024
            )));
        }

        Ok(())
    }
}

/// The largest name a File carries.
pub const MAX_FILE_NAME_BYTES: usize = 255;

/// The largest media type a File carries.
const MAX_MEDIA_TYPE_BYTES: usize = 127;

/// The data of `neha.file.added`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct FileAdded {
    /// The File identifier.
    pub file: Id,
    /// The Chat it belongs to.
    pub chat: Id,
    /// Its name, which is never a path.
    pub name: String,
    /// Its media type.
    pub media_type: String,
    /// Its size in bytes.
    pub size: u64,
    /// Its lowercase hex SHA-256.
    pub sha256: String,
}

/// A File does not fit the bounds a Space accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    /// The name is empty, too long, or a path.
    #[error("a File name must be 1 to 255 bytes and must not be a path")]
    Name,
    /// The media type is empty, too long, or not printable ASCII.
    #[error("a File's media type must be 1 to 127 bytes of printable ASCII")]
    MediaType,
    /// The size is over the largest File a Space accepts.
    #[error("a File must be at most 32 MiB")]
    Size,
    /// The digest is not a lowercase hex SHA-256.
    #[error("a File's sha256 must be 64 lowercase hexadecimal digits")]
    Digest,
}

impl From<FileError> for EventDataError {
    fn from(error: FileError) -> Self {
        Self::Data(error.to_string())
    }
}

impl FileAdded {
    /// Checks the name of a File before the Space holds its bytes.
    pub fn check_name(name: &str) -> Result<(), FileError> {
        if name.is_empty()
            || name.len() > MAX_FILE_NAME_BYTES
            || name.contains(['/', '\\', '\0'])
            || name == "."
            || name == ".."
        {
            return Err(FileError::Name);
        }

        Ok(())
    }

    /// Checks the media type of a File before the Space holds its bytes.
    pub fn check_media_type(media_type: &str) -> Result<(), FileError> {
        if media_type.is_empty()
            || media_type.len() > MAX_MEDIA_TYPE_BYTES
            || !media_type
                .bytes()
                .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        {
            return Err(FileError::MediaType);
        }

        Ok(())
    }

    /// Checks that the File fits the bounds every Space accepts.
    pub fn validate(&self) -> Result<(), FileError> {
        Self::check_name(&self.name)?;
        Self::check_media_type(&self.media_type)?;
        if self.size > MAX_FILE_BYTES {
            return Err(FileError::Size);
        }
        if !is_sha256(&self.sha256) {
            return Err(FileError::Digest);
        }

        Ok(())
    }
}

/// How a User Message behaves while the Bot's Run is in flight.
///
/// A steer joins the working Run at its next step; a queue starts a new Run
/// behind the Bot's active Runs. A User's preference applies unless the send
/// names its own mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum InFlightMode {
    /// The Message joins the working Run at its next step.
    #[default]
    Steer,
    /// The Message starts a new Run behind the Bot's active Runs.
    Queue,
}

impl InFlightMode {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Queue => "queue",
        }
    }

    /// Reads a wire name.
    #[must_use]
    pub fn parse(mode: &str) -> Option<Self> {
        match mode {
            "steer" => Some(Self::Steer),
            "queue" => Some(Self::Queue),
            _ => None,
        }
    }
}

/// What a lasting rule does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RuleEffect {
    /// Ask before a matching action.
    Ask,
    /// Allow matching actions without asking.
    Allow,
}

/// The data of `neha.rule.added`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RuleAdded {
    /// The rule.
    pub rule: Id,
    /// The Bot it constrains.
    pub bot: Id,
    /// The User who made it.
    pub user: Id,
    /// What matching actions do.
    pub effect: RuleEffect,
    /// The tool name.
    pub tool: String,
    /// The shell command prefix a matching shell action starts with.
    #[serde(default)]
    pub command_prefix: Option<String>,
    /// The path prefix a matching file action's path starts with.
    #[serde(default)]
    pub path_prefix: Option<String>,
    /// The MCP server whose tool a matching call names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The skill whose script a matching `run_skill_script` action runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// The script a matching `run_skill_script` action runs, within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// Whether the answer to a first screen use wrote this rule.
    ///
    /// Only such a rule covers a screen action. A rule that merely shares a
    /// screen tool's name, such as an MCP server's tool, is not one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub screen: bool,
    /// The Local Computer whose owner granted this app-control rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub app_computer: Option<Id>,
}

/// The data of `neha.rule.removed`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RuleRemoved {
    /// The rule.
    pub rule: Id,
    /// The Bot it constrained.
    pub bot: Id,
    /// The User who removed it; the Bot's owner may remove another User's
    /// rule, so this is not necessarily the rule's maker.
    pub user: Id,
}

/// The largest body a skill's `SKILL.md` carries, without its frontmatter.
pub const MAX_SKILL_BODY_BYTES: usize = 64 * 1024;

/// The libraries that hold skills.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum SkillLibrary {
    /// The Space's library, which every Bot's owner may enable for their Bot.
    Space,
    /// One Bot's own library.
    Bot,
}

/// A script a skill carries, stored in the File store by digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillScript {
    /// The script's file name within the skill, one path component.
    pub name: String,
    /// The digest of its bytes in the File store.
    pub sha256: String,
}

/// The data of `neha.skill.added`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillAdded {
    /// The skill.
    pub skill: Id,
    /// The library that holds it.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<Id>,
    /// Its name, as the Agent Skills frontmatter spells it.
    pub name: String,
    /// What it does and when to use it.
    pub description: String,
    /// The body of its `SKILL.md`, without the frontmatter.
    pub body: String,
    /// The scripts it carries.
    #[serde(default)]
    pub scripts: Vec<SkillScript>,
    /// The package that brought it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<Id>,
}

impl SkillAdded {
    /// Whether the name is one the Agent Skills frontmatter allows.
    #[must_use]
    pub fn valid_name(name: &str) -> bool {
        let bytes = name.as_bytes();
        (1..=64).contains(&bytes.len())
            && bytes[0] != b'-'
            && bytes[bytes.len() - 1] != b'-'
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
    }

    /// Checks the data against what a skill may hold.
    pub fn validate(&self) -> Result<(), EventDataError> {
        match self.library {
            SkillLibrary::Space if self.bot.is_some() => {
                return Err(EventDataError::Data(
                    "a skill in the Space's library belongs to no Bot".to_owned(),
                ));
            }
            SkillLibrary::Bot if self.bot.is_none() => {
                return Err(EventDataError::Data(
                    "a skill in a Bot's library names its Bot".to_owned(),
                ));
            }
            _ => {}
        }
        if !Self::valid_name(&self.name) {
            return Err(EventDataError::Data(
                "a skill name is 1 to 64 lowercase letters, digits, or hyphens, and does not \
                 begin or end with a hyphen"
                    .to_owned(),
            ));
        }
        if self.description.trim().is_empty() || self.description.chars().count() > 1024 {
            return Err(EventDataError::Data(
                "a skill description has 1 to 1024 characters".to_owned(),
            ));
        }
        if self.body.len() > MAX_SKILL_BODY_BYTES {
            return Err(EventDataError::Data(format!(
                "a skill body is at most {MAX_SKILL_BODY_BYTES} bytes"
            )));
        }
        let mut seen = std::collections::HashSet::new();
        for script in &self.scripts {
            if !valid_script_name(&script.name) {
                return Err(EventDataError::Data(
                    "a script name is one path component of letters, digits, dots, or hyphens"
                        .to_owned(),
                ));
            }
            if !is_sha256(&script.sha256) {
                return Err(EventDataError::Data(
                    "a script is named by the digest of its bytes".to_owned(),
                ));
            }
            if !seen.insert(&script.name) {
                return Err(EventDataError::Data(
                    "a skill carries one script under each name".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

/// Whether a script's file name is one a Computer writes safely.
#[must_use]
pub fn valid_script_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains(['/', '\\'])
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' || ch == '_')
}

/// The data of `neha.skill.removed`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillRemoved {
    /// The skill.
    pub skill: Id,
    /// The library the skill left, when the writer knew it.
    ///
    /// The payload names no person, so the event stream uses this to decide
    /// whether every member may see the removal: only a Space skill's
    /// removal is every member's. A record written before this field has
    /// none and stays its author's.
    #[serde(default)]
    pub library: Option<SkillLibrary>,
}

/// The data of `neha.bot.skill.enabled`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotSkillEnabled {
    /// The Bot.
    pub bot: Id,
    /// The skill it may use.
    pub skill: Id,
}

/// The data of `neha.bot.skill.disabled`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotSkillDisabled {
    /// The Bot.
    pub bot: Id,
    /// The skill it no longer uses.
    pub skill: Id,
}

/// The most bytes a package's name, version, and source may carry.
pub const MAX_PLUGIN_SOURCE_BYTES: usize = 4096;
/// The most bytes a package's exact source identity may carry.
pub const MAX_PLUGIN_SOURCE_IDENTITY_BYTES: usize = 2048;
/// The most skipped lines the record keeps for one package.
pub const MAX_PLUGIN_SKIPPED_LINES: usize = 32;
/// The most bytes one skipped line of a package may carry.
pub const MAX_PLUGIN_SKIPPED_LINE_BYTES: usize = 512;
/// The most bytes every skipped line of one package may carry together.
pub const MAX_PLUGIN_SKIPPED_BYTES: usize = 16 * 1024;

/// The data of `neha.plugin.installed`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginInstalled {
    /// The package.
    pub plugin: Id,
    /// Its name from `plugin.json`.
    pub name: String,
    /// Its version from `plugin.json`, when it names one.
    #[serde(default)]
    pub version: Option<String>,
    /// The digest of the package's bytes.
    pub digest: String,
    /// The commit the package was fetched at, when it came from a repository.
    #[serde(default)]
    pub commit: Option<String>,
    /// The source it came from.
    pub source: String,
    /// The exact index, repository, or directory identity it came from.
    ///
    /// A record written before this field has no identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_identity: Option<String>,
    /// The MCP servers it brought.
    #[serde(default)]
    pub servers: Vec<Id>,
    /// The skills it brought into the Space's library.
    #[serde(default)]
    pub skills: Vec<Id>,
}

impl PluginInstalled {
    /// Checks the fields a record reader relies on.
    pub fn validate(&self) -> Result<(), EventDataError> {
        let valid = |text: &str, limit: usize| {
            !text.is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
        };

        if !valid(&self.name, 64) {
            return Err(EventDataError::Data("a package names a name".to_owned()));
        }
        if self.digest.len() != 64 || !self.digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(EventDataError::Data(
                "a package digest is a sha256 hex string".to_owned(),
            ));
        }
        if self.version.as_ref().is_some_and(|text| !valid(text, 128)) {
            return Err(EventDataError::Data(
                "a package version is short text".to_owned(),
            ));
        }
        if self.commit.as_ref().is_some_and(|text| !valid(text, 128)) {
            return Err(EventDataError::Data(
                "a package commit is short text".to_owned(),
            ));
        }
        if !valid(&self.source, MAX_PLUGIN_SOURCE_BYTES) {
            return Err(EventDataError::Data(
                "a package names its source".to_owned(),
            ));
        }
        if self
            .source_identity
            .as_ref()
            .is_some_and(|text| !valid(text, MAX_PLUGIN_SOURCE_IDENTITY_BYTES))
        {
            return Err(EventDataError::Data(
                "a package source identity is short text".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The data of `neha.plugin.reported`.
///
/// The install's own report of the parts it skipped, one line each. It is a
/// kind of its own rather than a field of `neha.plugin.installed`, so a record
/// written by a build that knows only the first version of that event still
/// reads: the report is an added event, not a changed one.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginReported {
    /// The package.
    pub plugin: Id,
    /// The parts the install skipped, one line each.
    pub skipped: Vec<String>,
}

impl PluginReported {
    /// Checks the fields a record reader relies on.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.skipped.len() > MAX_PLUGIN_SKIPPED_LINES {
            return Err(EventDataError::Data(
                "a package reports at most 32 skipped parts".to_owned(),
            ));
        }
        let mut skipped_bytes = 0;
        for line in &self.skipped {
            if line.is_empty()
                || line.len() > MAX_PLUGIN_SKIPPED_LINE_BYTES
                || line.chars().any(char::is_control)
            {
                return Err(EventDataError::Data(
                    "a skipped part is one short line of text".to_owned(),
                ));
            }
            skipped_bytes += line.len();
        }
        if skipped_bytes > MAX_PLUGIN_SKIPPED_BYTES {
            return Err(EventDataError::Data(
                "a package reports at most 16 KiB of skipped parts".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The data of `neha.plugin.removed`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginRemoved {
    /// The package.
    pub plugin: Id,
}

/// The data of `neha.plugin.enabled`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginEnabled {
    /// The package.
    pub plugin: Id,
}

/// The data of `neha.plugin.disabled`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginDisabled {
    /// The package.
    pub plugin: Id,
}

/// The data of `neha.chat.compacted`.
///
/// One span of a Chat's Messages, replaced in the Model's projection by a
/// summary. The record keeps every original Message; `up_to_seq` is the
/// cursor of the last Message the summary covers, and only a later compaction
/// may advance it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct Compacted {
    /// The Chat the span belongs to.
    pub chat: Id,
    /// The Group Thread the span belongs to; absent for a Chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub thread: Option<Id>,
    /// The Bot that wrote the summary.
    pub bot: Id,
    /// The cursor of the last Message the summary covers.
    pub up_to_seq: Seq,
    /// The summary the Model reads in place of the span.
    pub summary: String,
}

/// The data of `neha.memory.added`.
///
/// One entry of a Bot's memory: an id, a kind, a scope, the author whose
/// words made it (a User for a `rule`, the Bot for a `note`), the User the Bot
/// acted for, the Message, run, or command that wrote it, its text, and the
/// entries it replaces.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct MemoryAdded {
    /// The entry.
    pub memory: Id,
    /// The Bot whose memory holds it.
    pub bot: Id,
    /// Its kind.
    pub kind: MemoryKind,
    /// Where it applies.
    pub scope: MemoryScope,
    /// The Chat or Group it applies in; absent for an owner entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<Id>,
    /// The entry's author: the User whose words gave a `rule`, or the Bot for
    /// a `note`.
    pub author: Id,
    /// Whether the author is the Bot.
    pub author_bot: bool,
    /// The User the Bot acted for when it wrote the entry.
    pub acting: Id,
    /// The Message, run, or command that wrote it.
    pub source: Id,
    /// What kind of thing wrote it.
    pub source_kind: MemorySourceKind,
    /// Its text.
    pub text: String,
    /// The entries this write replaces; they stop applying.
    #[serde(default)]
    pub replaces: Vec<Id>,
}

impl MemoryAdded {
    /// Checks the parts of one entry that its fields alone decide.
    ///
    /// The projection checks the rest: that the Bot exists, that a replacement
    /// target is one the acting User may remove, and that no entry repeats.
    pub fn validate(&self) -> Result<(), EventDataError> {
        match self.scope {
            MemoryScope::Owner => {
                if self.scope_id.is_some() {
                    return Err(EventDataError::Data(
                        "an owner entry names no Chat or Group".to_owned(),
                    ));
                }
            }
            MemoryScope::User | MemoryScope::Group => {
                if self.scope_id.is_none() {
                    return Err(EventDataError::Data(
                        "a user or group entry names its Chat or Group".to_owned(),
                    ));
                }
            }
        }

        // A rule is the User's words and a note is the Bot's own: the author
        // each entry records follows from its kind.
        if self.author_bot {
            if self.kind != MemoryKind::Note || self.author != self.bot {
                return Err(EventDataError::Data(
                    "a note is authored by the Bot that keeps it".to_owned(),
                ));
            }
        } else if self.kind != MemoryKind::Rule || self.author != self.acting {
            return Err(EventDataError::Data(
                "a rule is authored by the User whose words gave it".to_owned(),
            ));
        }

        let mut seen = std::collections::HashSet::new();
        for replaced in &self.replaces {
            if !seen.insert(replaced) {
                return Err(EventDataError::Data(
                    "a write names a replaced entry once".to_owned(),
                ));
            }
        }

        Ok(())
    }
}

/// The data of `neha.memory.removed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct MemoryRemoved {
    /// The entry.
    pub memory: Id,
}

/// The data of `neha.memory.answered`.
///
/// The exact answer one memory tool call gave its Bot: its run, step, and
/// call, and the text the Model read. The answer covers a no-op, a refusal,
/// and an error alike, so a replay returns it instead of running the call
/// again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct MemoryAnswered {
    /// The run.
    pub run: Id,
    /// The step the call belongs to.
    pub step: u32,
    /// The call's identifier, the one its tool result answers under.
    pub call: String,
    /// The exact text the Model read.
    pub answer: String,
}

impl MemoryAnswered {
    /// Checks the parts of one answer that its fields alone decide.
    ///
    /// A call identifier is never blank: the loop gives a blank provider
    /// identifier its own stable one before the record holds the call, and the
    /// projection answers under that same identifier.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.call.trim().is_empty() {
            return Err(EventDataError::Data(
                "a memory answer names its call".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The content one `ask_user` call asks the acting User.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct QuestionInput {
    /// The Question the User reads.
    pub text: String,
    /// The choices the User may pick, when the Question offers any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    /// Optional detail shown with the Question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl QuestionInput {
    /// Checks the user-visible bounds of one Question.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.text.trim().is_empty() || self.text.chars().count() > 2000 {
            return Err(EventDataError::Data(
                "a Question has 1 to 2000 characters".to_owned(),
            ));
        }
        if let Some(options) = &self.options
            && (!(2..=6).contains(&options.len())
                || options
                    .iter()
                    .any(|option| option.trim().is_empty() || option.chars().count() > 80))
        {
            return Err(EventDataError::Data(
                "a Question has 2 to 6 options of 1 to 80 characters each".to_owned(),
            ));
        }
        if self
            .detail
            .as_ref()
            .is_some_and(|detail| detail.chars().count() > 4000)
        {
            return Err(EventDataError::Data(
                "a Question's detail has at most 4000 characters".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The acting User's answer to a Question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum QuestionDecision {
    /// The User answered in their own words or picked an option.
    Answered {
        /// The answer text; an option's text when only an option was picked.
        text: String,
        /// The zero-based option index, when the User picked one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        option: Option<usize>,
    },
    /// The User skipped the Question.
    Skipped,
}

impl QuestionDecision {
    /// Checks the parts of an answer its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if let Self::Answered { text, .. } = self
            && text.trim().is_empty()
        {
            return Err(EventDataError::Data(
                "a Question answer has text".to_owned(),
            ));
        }

        Ok(())
    }

    /// Returns the exact text the Model reads, or `None` for a skip.
    #[must_use]
    pub fn output(&self) -> Option<&str> {
        match self {
            Self::Answered { text, .. } => Some(text),
            Self::Skipped => None,
        }
    }
}

/// The data of `neha.question.requested`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct QuestionRequested {
    /// The Question.
    pub question: Id,
    /// The Bot Message that carries the Question's Card.
    pub message: Id,
    /// The run that waits for the answer.
    pub run: Id,
    /// The Chat the card appears in.
    pub chat: Id,
    /// The Bot that asks.
    pub bot: Id,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The step the request belongs to.
    pub step: u32,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The tool-call identifier.
    pub call: String,
    /// What the User reads and may answer.
    pub input: QuestionInput,
    /// When an unattended run's Question expires; absent for an attended run.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
}

impl QuestionRequested {
    /// Checks the parts of one request that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        self.input.validate()?;
        if self.step == 0 {
            return Err(EventDataError::Data(
                "a Question starts at step 1 or later".to_owned(),
            ));
        }
        if self.call.trim().is_empty() {
            return Err(EventDataError::Data("a Question names its call".to_owned()));
        }

        Ok(())
    }
}

/// The data of `neha.question.decided`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct QuestionDecided {
    /// The Question that was answered or skipped.
    pub question: Id,
    /// The run that waited for it.
    pub run: Id,
    /// The User who answered.
    pub user: Id,
    /// The User Message that carries the answer; absent when the User skipped.
    pub message: Option<Id>,
    /// The answer.
    pub decision: QuestionDecision,
}

impl QuestionDecided {
    /// Checks the parts of one answer that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        self.decision.validate()?;
        if self.message.is_some() != matches!(self.decision, QuestionDecision::Answered { .. }) {
            return Err(EventDataError::Data(
                "an answered Question names its answer Message; a skipped one names none"
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

/// The data of `neha.question.expired`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct QuestionExpired {
    /// The Question that expired.
    pub question: Id,
    /// The run that waited for it.
    pub run: Id,
}

impl From<vault::VaultError> for EventDataError {
    fn from(error: vault::VaultError) -> Self {
        Self::Data(error.to_string())
    }
}
