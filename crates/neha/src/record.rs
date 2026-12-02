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
use crate::usage::Usage;
use crate::vault::{self, VaultBots, VaultKind};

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
    /// A Group's aggregate state changed without exposing a Run.
    #[serde(rename = "neha.group.state_changed")]
    GroupStateChanged,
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
    /// A User changed a notification mute.
    #[serde(rename = "neha.notification.muted")]
    NotificationMuted,
}

impl EventKind {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserJoined => "neha.user.joined",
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
            Self::GroupStateChanged => "neha.group.state_changed",
            Self::MessageAdded => "neha.message.added",
            Self::FileAdded => "neha.file.added",
            Self::PageCreated => "neha.page.created",
            Self::PageSaved => "neha.page.saved",
            Self::PageRenamed => "neha.page.renamed",
            Self::PageAccessChanged => "neha.page.access.changed",
            Self::PageDeleted => "neha.page.deleted",
            Self::RunQueued => "neha.run.queued",
            Self::RunStarted => "neha.run.started",
            Self::RunContext => "neha.run.context",
            Self::RunAccess => "neha.run.access",
            Self::RunFinished => "neha.run.finished",
            Self::RunStep => "neha.run.step",
            Self::ActionStarted => "neha.action.started",
            Self::ActionFinished => "neha.action.finished",
            Self::RunReply => "neha.run.reply",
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
            Self::NotificationMuted => "neha.notification.muted",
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
            Self::BotAccessChanged | Self::BotDeleted => EventClass::Authority,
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
            // Steps and actions decide which work may run again and what a
            // budget counted: a reader that does not know them must stop.
            Self::RunContext
            | Self::RunAccess
            | Self::RunStep
            | Self::ActionStarted
            | Self::ActionFinished
            | Self::RunReply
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
            | Self::GroupDeleted => EventClass::Authority,
            Self::GroupStateChanged => EventClass::Presentation,
            Self::NotificationMuted => EventClass::Presentation,
        }
    }
}

impl FromStr for EventKind {
    type Err = UnknownEventKind;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "neha.user.joined" => Ok(Self::UserJoined),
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
            "neha.group.state_changed" => Ok(Self::GroupStateChanged),
            "neha.message.added" => Ok(Self::MessageAdded),
            "neha.file.added" => Ok(Self::FileAdded),
            "neha.page.created" => Ok(Self::PageCreated),
            "neha.page.saved" => Ok(Self::PageSaved),
            "neha.page.renamed" => Ok(Self::PageRenamed),
            "neha.page.access.changed" => Ok(Self::PageAccessChanged),
            "neha.page.deleted" => Ok(Self::PageDeleted),
            "neha.run.queued" => Ok(Self::RunQueued),
            "neha.run.started" => Ok(Self::RunStarted),
            "neha.run.context" => Ok(Self::RunContext),
            "neha.run.access" => Ok(Self::RunAccess),
            "neha.run.finished" => Ok(Self::RunFinished),
            "neha.run.step" => Ok(Self::RunStep),
            "neha.action.started" => Ok(Self::ActionStarted),
            "neha.action.finished" => Ok(Self::ActionFinished),
            "neha.run.reply" => Ok(Self::RunReply),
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
            "neha.notification.muted" => Ok(Self::NotificationMuted),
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
mod tests {
    use super::{
        APP_CARD_KIND, ActionFinished, ActionStatus, Author, BotAccess, BotAccessChanged, BotMoved,
        BotRenamed, BotUpdated, CardData, Compacted, ComputerKind, ComputerSharing,
        ComputerUpdated, EventData, EventDataError, EventDraft, EventKind, FileAdded, FileError,
        GroupMemberRef, Handoff, MAX_CARD_CSP_BYTES, MAX_CARD_VALUE_BYTES, MAX_MCP_ARG_BYTES,
        MAX_MCP_ARGS, MAX_MCP_ARGS_BYTES, MAX_MCP_COMMAND_BYTES, MAX_MCP_ENV,
        MAX_MCP_ENV_VALUE_BYTES, MAX_PAGE_BYTES, MAX_PAGE_TITLE_BYTES, MAX_PLAN_ENTRIES,
        MAX_PLAN_TITLE_BYTES, MAX_PLUGIN_SKIPPED_LINE_BYTES, MAX_PLUGIN_SKIPPED_LINES,
        MAX_RESUME_INSTRUCTION_BYTES, MAX_TAKEOVER_TEXT_BYTES, McpScope, McpServerAdded,
        McpTransport, MemoryAdded, MemoryAnswered, MemoryRemoved, MessageAdded, PAGE_CARD_KIND,
        PageCardReference, PageCreated, PageSaved, PlanEntry, PlanState, PluginReported,
        QuestionDecided, QuestionDecision, QuestionInput, QuestionRequested, RunAccess, RunPlanned,
        RunQueued, RunResumeReason, RunResumed, RunStep, RunWaitReason, RunWaiting, ScreenControl,
        ScreenControlAction, SkillAdded, SkillLibrary, SkillScript, SkippedCall, TakeoverAnswer,
        VaultAnswered, VaultDeclined, VaultKind, VaultRemoved, VaultRequested, VaultSaved,
        VaultUpdated, VaultUsed, check_page_title,
    };
    use crate::event::EventClass;
    use crate::file::MAX_FILE_BYTES;
    use crate::id::Id;
    use crate::memory::{MemoryKind, MemoryScope, MemorySourceKind};
    use crate::time::Timestamp;
    use crate::vault::VaultBots;

    #[test]
    fn a_package_report_is_bounded() {
        let mut data = PluginReported {
            plugin: Id::new(),
            skipped: Vec::new(),
        };
        assert!(data.validate().is_ok());

        data.skipped = vec!["x".repeat(MAX_PLUGIN_SKIPPED_LINE_BYTES + 1)];
        assert!(data.validate().is_err());
        data.skipped = (0..=MAX_PLUGIN_SKIPPED_LINES)
            .map(|index| format!("skipped part {index}"))
            .collect();
        assert!(data.validate().is_err());
        data.skipped = vec!["a\ncontrol character".to_owned()];
        assert!(data.validate().is_err());
    }

    #[test]
    fn a_notification_mute_is_written_only_by_the_user_it_names() {
        let user = Id::new();
        let draft = EventDraft::new(
            EventKind::NotificationMuted,
            Author::User(user),
            serde_json::json!({
                "user": user,
                "scope": {"kind": "space"},
                "muted": true,
            }),
        );
        draft.validate().unwrap();
        let mut other = draft.clone();
        other.author = Author::User(Id::new());
        assert!(other.validate().is_err());
        let mut bot = draft.clone();
        bot.author = Author::Bot(Id::new());
        bot.acting = Some(user);
        assert!(bot.validate().is_err());
        for scope in [
            serde_json::json!({"kind": "space", "group": Id::new()}),
            serde_json::json!({"kind": "group", "group": Id::new(), "extra": 1}),
            serde_json::json!({"kind": "bot", "bot": Id::new(), "extra": 1}),
        ] {
            let mut unknown = draft.clone();
            unknown.data["scope"] = scope;
            assert!(unknown.validate().is_err());
        }
    }

    #[test]
    fn a_credential_holds_only_what_a_bearer_token_takes() {
        for token in [
            "a",
            "abc",
            "token-1",
            "a.b_c~d+e/f==",
            "A1",
            "x=",
            "x==",
            "x===",
        ] {
            assert!(McpServerAdded::valid_credential(token), "{token}");
        }
        // The token alphabet comes first; padding only ends a token.
        for token in [
            "",
            "=",
            "==",
            "===",
            "a=b",
            "two words",
            "quote\"inside",
            "back\\slash",
            "line\nbreak",
            "###",
        ] {
            assert!(!McpServerAdded::valid_credential(token), "{token}");
        }
    }

    #[test]
    fn a_server_url_names_an_address_this_space_may_call() {
        for url in [
            "https://example.com/mcp",
            "https://example.com/mcp?key=1",
            "https://mcp.example.com:8443",
            "https://[2001:db8::1]/mcp",
            "http://localhost:8080/mcp",
            "http://127.0.0.1/mcp",
            "http://[::1]:9000/mcp",
            "https://single",
        ] {
            assert!(McpServerAdded::valid_url(url), "{url}");
        }
        for url in [
            "",
            "ftp://example.com/mcp",
            "https://",
            "https://user:token@example.com/mcp",
            "https://example.com/mcp#fragment",
            "https://example.com/mcp\\path",
            "http://example.com/mcp",
            "http://localhost:0/mcp",
            "http://localhost:port/mcp",
            "https://exa mple.com/mcp",
            "https://-example.com/mcp",
            "https://example..com/mcp",
        ] {
            assert!(!McpServerAdded::valid_url(url), "{url}");
        }
    }

    #[test]
    fn a_stdio_server_round_trips_and_an_http_record_still_decodes() {
        let server = Id::new();
        let by = Id::new();
        let stdio = McpServerAdded {
            server,
            name: "docs".to_owned(),
            url: None,
            command: Some("./bin/server".to_owned()),
            args: vec!["--data".to_owned(), "${PLUGIN_DATA}/docs".to_owned()],
            env: [("CONFIG".to_owned(), "${PLUGIN_ROOT}/config.json".to_owned())]
                .into_iter()
                .collect(),
            cwd: Some("work".to_owned()),
            data_cwd: true,
            scope: McpScope::Space,
            user: None,
            by,
            plugin: None,
            headers: std::collections::BTreeMap::new(),
        };
        stdio.validate().unwrap();
        assert_eq!(stdio.transport().unwrap(), McpTransport::Stdio);
        // A view names the transport the way `mcp_list` answers it.
        assert_eq!(
            serde_json::to_value(McpTransport::Stdio).unwrap(),
            serde_json::json!("stdio")
        );
        assert_eq!(
            serde_json::to_value(McpTransport::StreamableHttp).unwrap(),
            serde_json::json!("streamable-http")
        );
        assert_eq!(stdio.stdio().unwrap().cwd.as_deref(), Some("work"));
        assert!(stdio.stdio().unwrap().data_cwd);

        let value = serde_json::to_value(&stdio).unwrap();
        assert!(value.get("url").is_none(), "a stdio server carries no url");
        assert_eq!(value["command"], serde_json::json!("./bin/server"));
        assert_eq!(value["data_cwd"], serde_json::json!(true));
        assert_eq!(
            EventKind::McpServerAdded.decode(&value).unwrap(),
            EventData::McpServerAdded(stdio.clone())
        );

        // A record written before stdio servers were supported still decodes
        // and validates: its `url` is the one transport.
        let old = serde_json::json!({
            "server": server,
            "name": "docs",
            "url": "https://example.com/mcp",
            "scope": "space",
            "by": by,
        });
        let EventData::McpServerAdded(old) = EventKind::McpServerAdded.decode(&old).unwrap() else {
            panic!("the data is a server addition");
        };
        assert_eq!(old.url.as_deref(), Some("https://example.com/mcp"));
        assert_eq!(old.command, None);
        assert!(old.args.is_empty());
        assert!(old.env.is_empty());
        assert_eq!(old.cwd, None);
        assert!(!old.data_cwd);
        assert_eq!(old.transport().unwrap(), McpTransport::StreamableHttp);

        // A record that names no working directory works in the plugin root.
        let root = serde_json::json!({
            "server": Id::new(),
            "name": "docs",
            "command": "npx",
            "scope": "space",
            "by": by,
        });
        let EventData::McpServerAdded(root) = EventKind::McpServerAdded.decode(&root).unwrap()
        else {
            panic!("the data is a server addition");
        };
        let stdio = root.stdio().unwrap();
        assert_eq!(stdio.cwd, None);
        assert!(!stdio.data_cwd);
    }

    #[test]
    fn a_server_names_exactly_one_transport() {
        let server = Id::new();
        let by = Id::new();
        for fields in [
            // Neither a `url` nor a `command`.
            serde_json::json!({}),
            // Both at once.
            serde_json::json!({"url": "https://example.com/mcp", "command": "npx"}),
            // The fields of the other transport.
            serde_json::json!({"url": "https://example.com/mcp", "args": ["--data"]}),
            serde_json::json!({"url": "https://example.com/mcp", "env": {"A": "b"}}),
            serde_json::json!({"url": "https://example.com/mcp", "cwd": "work"}),
            serde_json::json!({"url": "https://example.com/mcp", "data_cwd": true}),
            serde_json::json!({"command": "npx", "headers": {"X-Tenant": "public"}}),
        ] {
            let mut value = serde_json::json!({
                "server": server,
                "name": "docs",
                "scope": "space",
                "by": by,
            });
            for (field, configured) in fields.as_object().unwrap() {
                value[field] = configured.clone();
            }
            assert!(
                EventKind::McpServerAdded.decode(&value).is_err(),
                "{fields} must name one transport"
            );
        }
    }

    #[test]
    fn a_symbolic_working_directory_may_keep_placeholders_and_parents() {
        let by = Id::new();
        let server = |cwd: &str, data_cwd: bool| McpServerAdded {
            server: Id::new(),
            name: "docs".to_owned(),
            url: None,
            command: Some("npx".to_owned()),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: Some(cwd.to_owned()),
            data_cwd,
            scope: McpScope::Space,
            user: None,
            by,
            plugin: None,
            headers: std::collections::BTreeMap::new(),
        };

        // The record keeps the package's symbolic expression: an install and a
        // launch expand the two placeholders against the real roots, and only
        // that expansion says what a `..` removes. A `..` after a placeholder
        // may remove a component of the root the placeholder stands for, whose
        // component count the text does not carry, so it stays for the install
        // and the launch to judge.
        for cwd in [
            "work",
            "a/../b",
            "a/${PLUGIN_ROOT}/../b",
            "cache${PLUGIN_DATA}",
            "${PLUGIN_ROOT}/../../work",
            "${PLUGIN_DATA}/a/${PLUGIN_ROOT}/../../..",
            "./work",
            "a/./b",
            "a/..",
        ] {
            server(cwd, true)
                .validate()
                .unwrap_or_else(|error| panic!("`{cwd}` is a symbolic working directory: {error}"));
        }
    }

    #[test]
    fn a_stdio_command_is_one_executable_token() {
        let by = Id::new();
        let server = |command: &str| McpServerAdded {
            server: Id::new(),
            name: "docs".to_owned(),
            url: None,
            command: Some(command.to_owned()),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: None,
            data_cwd: false,
            scope: McpScope::Space,
            user: None,
            by,
            plugin: None,
            headers: std::collections::BTreeMap::new(),
        };
        for command in [
            "npx",
            "python3.12",
            "my-tool",
            "tool_x",
            "./bin/server",
            "./server",
        ] {
            server(command)
                .validate()
                .unwrap_or_else(|error| panic!("`{command}` is a command token: {error}"));
        }
        for command in [
            "",
            "bin/server",
            "/bin/server",
            "./",
            "./bin//server",
            "./bin/../server",
            "./../server",
            ".hidden",
            "..",
            "a b",
            "npx;rm -rf /",
            "npx&&cat",
            "npx|cat",
            "$SHELL",
            "a\\b",
        ] {
            assert!(
                server(command).validate().is_err(),
                "`{command}` must not name a command"
            );
        }
    }

    #[test]
    fn a_stdio_server_is_bounded() {
        let by = Id::new();
        let stdio = || McpServerAdded {
            server: Id::new(),
            name: "docs".to_owned(),
            url: None,
            command: Some("npx".to_owned()),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            cwd: None,
            data_cwd: false,
            scope: McpScope::Space,
            user: None,
            by,
            plugin: None,
            headers: std::collections::BTreeMap::new(),
        };
        let mut edge = stdio();
        edge.command = Some("a".repeat(MAX_MCP_COMMAND_BYTES));
        edge.args = vec!["a".repeat(MAX_MCP_ARG_BYTES); MAX_MCP_ARGS_BYTES / MAX_MCP_ARG_BYTES];
        edge.validate().unwrap();

        let cases = [
            ("a command above its bound", {
                let mut server = stdio();
                server.command = Some("a".repeat(MAX_MCP_COMMAND_BYTES + 1));
                server
            }),
            ("arguments above their count", {
                let mut server = stdio();
                server.args = vec!["a".to_owned(); MAX_MCP_ARGS + 1];
                server
            }),
            ("an argument above its bound", {
                let mut server = stdio();
                server.args = vec!["a".repeat(MAX_MCP_ARG_BYTES + 1)];
                server
            }),
            ("arguments above their total", {
                let mut server = stdio();
                server.args =
                    vec!["a".repeat(MAX_MCP_ARG_BYTES); MAX_MCP_ARGS_BYTES / MAX_MCP_ARG_BYTES + 1];
                server
            }),
            ("an environment above its count", {
                let mut server = stdio();
                for index in 0..=MAX_MCP_ENV {
                    server.env.insert(format!("A{index}"), "b".to_owned());
                }
                server
            }),
            ("an environment value above its bound", {
                let mut server = stdio();
                server
                    .env
                    .insert("A".to_owned(), "a".repeat(MAX_MCP_ENV_VALUE_BYTES + 1));
                server
            }),
            ("an environment above its total", {
                let mut server = stdio();
                for index in 0..MAX_MCP_ENV {
                    server
                        .env
                        .insert(format!("A{index}"), "a".repeat(MAX_MCP_ENV_VALUE_BYTES));
                }
                server
            }),
            ("an environment name that is not one", {
                let mut server = stdio();
                server.env.insert("A-B".to_owned(), "b".to_owned());
                server
            }),
            ("a working directory that leaves its root", {
                let mut server = stdio();
                server.cwd = Some("../work".to_owned());
                server
            }),
            ("a working directory that pops above its root", {
                let mut server = stdio();
                server.cwd = Some("a/../../b".to_owned());
                server
            }),
            ("a working directory that is not relative", {
                let mut server = stdio();
                server.cwd = Some("/work".to_owned());
                server
            }),
            ("a working directory with a path separator", {
                let mut server = stdio();
                server.cwd = Some("a\\b".to_owned());
                server
            }),
            ("a working directory with a control character", {
                let mut server = stdio();
                server.cwd = Some("a\u{0}b".to_owned());
                server
            }),
            (
                "a working directory with a separator after a placeholder",
                {
                    let mut server = stdio();
                    server.cwd = Some("${PLUGIN_ROOT}/after:bad".to_owned());
                    server
                },
            ),
        ];
        for (reason, server) in cases {
            assert!(server.validate().is_err(), "{reason} is refused");
        }
    }

    #[test]
    fn wire_names_round_trip() {
        let kinds = [
            EventKind::UserJoined,
            EventKind::UserUpdated,
            EventKind::UserTransferred,
            EventKind::InvitationChanged,
            EventKind::SpaceUpdated,
            EventKind::SpaceQuotasUpdated,
            EventKind::ProviderAdded,
            EventKind::ProviderModelsUpdated,
            EventKind::ProviderKeyReplaced,
            EventKind::ProviderRemoved,
            EventKind::BotCreated,
            EventKind::BotMoved,
            EventKind::BotUpdated,
            EventKind::BotRenamed,
            EventKind::BotAccessChanged,
            EventKind::ComputerCreated,
            EventKind::ComputerUpdated,
            EventKind::ComputerRenamed,
            EventKind::ComputerDeleted,
            EventKind::ChatCreated,
            EventKind::MessageAdded,
            EventKind::FileAdded,
            EventKind::RunQueued,
            EventKind::RunStarted,
            EventKind::RunAccess,
            EventKind::RunFinished,
            EventKind::RunStep,
            EventKind::ActionStarted,
            EventKind::ActionFinished,
            EventKind::RunReply,
            EventKind::ApprovalRequested,
            EventKind::ApprovalDecided,
            EventKind::RuleAdded,
            EventKind::RuleRemoved,
            EventKind::SkillAdded,
            EventKind::SkillRemoved,
            EventKind::BotSkillEnabled,
            EventKind::BotSkillDisabled,
            EventKind::McpServerAdded,
            EventKind::McpServerUpdated,
            EventKind::McpServerRemoved,
            EventKind::BotMcpEnabled,
            EventKind::BotMcpDisabled,
            EventKind::PluginInstalled,
            EventKind::PluginRemoved,
            EventKind::PluginEnabled,
            EventKind::PluginDisabled,
            EventKind::MemoryAdded,
            EventKind::MemoryRemoved,
            EventKind::MemoryAnswered,
            EventKind::ChatCompacted,
            EventKind::VaultRequested,
            EventKind::VaultSaved,
            EventKind::VaultAnswered,
            EventKind::VaultDeclined,
            EventKind::VaultRemoved,
            EventKind::VaultUsed,
            EventKind::VaultUpdated,
            EventKind::ScreenControl,
            EventKind::RunWaiting,
            EventKind::RunResumed,
        ];

        for kind in kinds {
            assert_eq!(kind.as_str().parse::<EventKind>().unwrap(), kind);
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
        }
    }

    #[test]
    fn message_and_run_events_are_presentation() {
        assert_eq!(EventKind::MessageAdded.class(), EventClass::Presentation);
        assert_eq!(EventKind::FileAdded.class(), EventClass::Presentation);
        assert_eq!(EventKind::RunQueued.class(), EventClass::Presentation);
        assert_eq!(EventKind::RunStarted.class(), EventClass::Presentation);
        assert_eq!(EventKind::RunFinished.class(), EventClass::Presentation);
        assert_eq!(EventKind::BotRenamed.class(), EventClass::Presentation);
        assert_eq!(EventKind::RunWaiting.class(), EventClass::Presentation);
        assert_eq!(EventKind::RunResumed.class(), EventClass::Presentation);
        assert_eq!(EventKind::RunAccess.class(), EventClass::Authority);
        assert_eq!(EventKind::RunStep.class(), EventClass::Authority);
        assert_eq!(EventKind::ActionStarted.class(), EventClass::Authority);
        assert_eq!(EventKind::ActionFinished.class(), EventClass::Authority);
        assert_eq!(EventKind::BotCreated.class(), EventClass::Authority);
        assert_eq!(EventKind::BotMoved.class(), EventClass::Authority);
        assert_eq!(EventKind::BotAccessChanged.class(), EventClass::Authority);
        assert_eq!(EventKind::RunReply.class(), EventClass::Authority);
        assert_eq!(EventKind::UserJoined.class(), EventClass::Authority);
        assert_eq!(EventKind::UserUpdated.class(), EventClass::Authority);
        assert_eq!(EventKind::UserTransferred.class(), EventClass::Authority);
        assert_eq!(EventKind::SpaceUpdated.class(), EventClass::Authority);
        assert_eq!(EventKind::SpaceQuotasUpdated.class(), EventClass::Authority);
        assert_eq!(
            EventKind::InvitationChanged.class(),
            EventClass::Presentation
        );
        assert_eq!(EventKind::ApprovalRequested.class(), EventClass::Authority);
        assert_eq!(EventKind::ApprovalDecided.class(), EventClass::Authority);
        assert_eq!(EventKind::RuleAdded.class(), EventClass::Authority);
        assert_eq!(EventKind::RuleRemoved.class(), EventClass::Authority);
        assert_eq!(EventKind::SkillAdded.class(), EventClass::Authority);
        assert_eq!(EventKind::SkillRemoved.class(), EventClass::Authority);
        assert_eq!(EventKind::BotSkillEnabled.class(), EventClass::Authority);
        assert_eq!(EventKind::BotSkillDisabled.class(), EventClass::Authority);
        assert_eq!(EventKind::MemoryAdded.class(), EventClass::Presentation);
        assert_eq!(EventKind::MemoryRemoved.class(), EventClass::Presentation);
        assert_eq!(EventKind::MemoryAnswered.class(), EventClass::Presentation);
        assert_eq!(EventKind::ChatCompacted.class(), EventClass::Presentation);
        // The install's report only states what the page shows, so a reader
        // that does not know it skips it and keeps the installation it read.
        assert_eq!(EventKind::PluginReported.class(), EventClass::Presentation);
        for kind in [
            EventKind::VaultRequested,
            EventKind::VaultSaved,
            EventKind::VaultAnswered,
            EventKind::VaultDeclined,
            EventKind::VaultRemoved,
            EventKind::VaultUsed,
            EventKind::VaultUpdated,
        ] {
            assert_eq!(kind.class(), EventClass::Presentation);
        }
    }
    #[test]
    fn a_skill_round_trips_and_rejects_what_it_cannot_hold() {
        let data = SkillAdded {
            skill: Id::new(),
            library: SkillLibrary::Space,
            bot: None,
            name: "weekly-report".to_owned(),
            description: "Write the weekly status report.".to_owned(),
            body: "1. Collect the docs.\n2. Summarize.".to_owned(),
            scripts: vec![SkillScript {
                name: "collect.sh".to_owned(),
                sha256: "a".repeat(64),
            }],
            plugin: None,
        };
        let value = serde_json::to_value(&data).unwrap();
        assert_eq!(
            EventKind::SkillAdded.decode(&value).unwrap(),
            EventData::SkillAdded(data.clone())
        );
        let mut space_with_bot = value.clone();
        space_with_bot["bot"] = serde_json::json!(Id::new());
        assert!(EventKind::SkillAdded.decode(&space_with_bot).is_err());
        let mut bad_name = value.clone();
        bad_name["name"] = serde_json::json!("Weekly Report");
        assert!(EventKind::SkillAdded.decode(&bad_name).is_err());
        let mut bad_script = value.clone();
        bad_script["scripts"] = serde_json::json!([{"name": "../x.sh", "sha256": "a".repeat(64)}]);
        assert!(EventKind::SkillAdded.decode(&bad_script).is_err());
        let mut old_rule = serde_json::json!({
            "rule": Id::new(), "bot": Id::new(), "user": Id::new(),
            "effect": "allow", "tool": "shell", "command_prefix": "ls"
        });
        let EventData::RuleAdded(rule) = EventKind::RuleAdded.decode(&old_rule).unwrap() else {
            unreachable!("the data is a rule");
        };
        assert_eq!((rule.skill, rule.script), (None, None));
        old_rule["skill"] = serde_json::json!(Id::new());
        old_rule["script"] = serde_json::json!("collect.sh");
        let EventData::RuleAdded(rule) = EventKind::RuleAdded.decode(&old_rule).unwrap() else {
            unreachable!("the data is a rule");
        };
        assert!(rule.skill.is_some());
        assert_eq!(rule.script.as_deref(), Some("collect.sh"));
    }

    #[test]
    fn a_shared_change_carries_its_scope_and_an_old_one_still_decodes() {
        let server = Id::new();
        let by = Id::new();
        // A record written before the scope field has none: it still decodes,
        // and the stream keeps it the author's.
        let old = serde_json::json!({
            "server": server,
            "url": null,
            "credential": true,
            "by": by,
        });
        let EventData::McpServerUpdated(updated) =
            EventKind::McpServerUpdated.decode(&old).unwrap()
        else {
            panic!("the data is a server update");
        };
        assert_eq!(updated.scope, None);
        for (scope, expected) in [("space", McpScope::Space), ("user", McpScope::User)] {
            let mut value = old.clone();
            value["scope"] = serde_json::json!(scope);
            let EventData::McpServerUpdated(updated) =
                EventKind::McpServerUpdated.decode(&value).unwrap()
            else {
                panic!("the data is a server update");
            };
            assert_eq!(updated.scope, Some(expected));
        }
        let mut unknown = old.clone();
        unknown["scope"] = serde_json::json!("somewhere");
        assert!(EventKind::McpServerUpdated.decode(&unknown).is_err());

        let removed = serde_json::json!({"server": server});
        let EventData::McpServerRemoved(removal) =
            EventKind::McpServerRemoved.decode(&removed).unwrap()
        else {
            panic!("the data is a server removal");
        };
        assert_eq!(removal.scope, None);
        let mut shared = removed.clone();
        shared["scope"] = serde_json::json!("space");
        let EventData::McpServerRemoved(removal) =
            EventKind::McpServerRemoved.decode(&shared).unwrap()
        else {
            panic!("the data is a server removal");
        };
        assert_eq!(removal.scope, Some(McpScope::Space));

        let skill = Id::new();
        let old_removal = serde_json::json!({"skill": skill});
        let EventData::SkillRemoved(removal) =
            EventKind::SkillRemoved.decode(&old_removal).unwrap()
        else {
            panic!("the data is a skill removal");
        };
        assert_eq!(removal.library, None);
        for (library, expected) in [("space", SkillLibrary::Space), ("bot", SkillLibrary::Bot)] {
            let mut value = old_removal.clone();
            value["library"] = serde_json::json!(library);
            let EventData::SkillRemoved(removal) = EventKind::SkillRemoved.decode(&value).unwrap()
            else {
                panic!("the data is a skill removal");
            };
            assert_eq!(removal.library, Some(expected));
        }
    }

    #[test]
    fn a_run_queued_round_trips() {
        let data = RunQueued {
            run: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            command: Id::new(),
            message: Id::new(),
            settles_command: true,
            allow_silent: false,
        };
        let value = serde_json::json!({
            "run": data.run,
            "chat": data.chat,
            "bot": data.bot,
            "command": data.command,
            "message": data.message,
        });

        assert_eq!(
            EventKind::RunQueued.decode(&value).unwrap(),
            EventData::RunQueued(data)
        );

        let mut unknown = value.clone();
        unknown["position"] = serde_json::json!(1);
        assert!(EventKind::RunQueued.decode(&unknown).is_err());
    }

    #[test]
    fn a_handoff_stops_at_four_hops() {
        let run = Id::new();
        let target = Id::new();
        let path = (0..5).map(|_| Id::new()).collect::<Vec<_>>();
        let message = MessageAdded {
            message: Id::new(),
            chat: Id::new(),
            text: "continue".to_owned(),
            file: None,
            run: Some(run),
            runs: vec![target],
            mentions: vec![target],
            all_bots: false,
            reply_to: None,
            card: None,
            handoff: Some(Handoff {
                root: Id::new(),
                hop: 4,
                path,
                command: Id::new(),
            }),
        };
        assert!(message.validate().is_ok());
        let mut fifth = message;
        let handoff = fifth.handoff.as_mut().unwrap();
        handoff.hop = 5;
        handoff.path.push(Id::new());
        assert!(fifth.validate().is_err());
    }

    #[test]
    fn group_members_and_events_keep_their_wire_shape() {
        let user = Id::new();
        let bot = Id::new();
        let member = GroupMemberRef::Bot { id: bot };
        assert_eq!(
            serde_json::to_value(member).unwrap(),
            serde_json::json!({"kind": "bot", "id": bot})
        );
        assert_eq!(
            serde_json::from_value::<GroupMemberRef>(serde_json::json!({
                "kind": "user", "id": user
            }))
            .unwrap(),
            GroupMemberRef::User { id: user }
        );
        for kind in [
            EventKind::GroupCreated,
            EventKind::GroupMemberAdded,
            EventKind::GroupMemberRemoved,
        ] {
            assert_eq!(kind.class(), EventClass::Authority);
        }
    }

    #[test]
    fn an_old_message_and_run_decode_without_group_fields() {
        let message = EventKind::MessageAdded
            .decode(&serde_json::json!({
                "message": Id::new(),
                "chat": Id::new(),
                "text": "hello",
                "run": null,
            }))
            .unwrap();
        let EventData::MessageAdded(message) = message else {
            panic!("the old Message still decodes");
        };
        assert!(message.runs.is_empty());
        assert!(message.mentions.is_empty());
        assert!(!message.all_bots);
        assert_eq!(message.reply_to, None);

        let queued = EventKind::RunQueued
            .decode(&serde_json::json!({
                "run": Id::new(),
                "chat": Id::new(),
                "bot": Id::new(),
                "command": Id::new(),
                "message": Id::new(),
            }))
            .unwrap();
        let EventData::RunQueued(queued) = queued else {
            panic!("the old queued Run still decodes");
        };
        assert!(queued.settles_command);
    }

    #[test]
    fn a_queued_run_takes_the_authors_a_started_run_takes() {
        let user = Author::User(Id::new());
        let bot = Author::Bot(Id::new());
        for kind in [
            EventKind::RunQueued,
            EventKind::RunStarted,
            EventKind::RunAccess,
        ] {
            assert!(kind.validate_author(bot, Some(Id::new())).is_ok());
            assert!(kind.validate_author(user, None).is_err());
            assert!(kind.validate_author(user, Some(Id::new())).is_err());
            assert!(kind.validate_author(bot, None).is_err());
        }
    }

    #[test]
    fn a_run_access_round_trips() {
        let run = Id::new();
        let value = serde_json::json!({
            "run": run,
            "full_access": false,
            "grants": ["/data/shared", "/var/tmp/notes"],
            "cwd_writable": true,
        });

        let EventData::RunAccess(access) = EventKind::RunAccess.decode(&value).unwrap() else {
            panic!("a run's access decodes to its data");
        };
        assert_eq!(
            access,
            RunAccess {
                run,
                full_access: false,
                grants: vec!["/data/shared".to_owned(), "/var/tmp/notes".to_owned()],
                cwd_writable: true,
            }
        );

        let mut unknown = value;
        unknown["write_roots"] = serde_json::json!(["/data/shared"]);
        assert!(
            EventKind::RunAccess.decode(&unknown).is_err(),
            "an access event carries exactly the pinned permission"
        );
    }

    #[test]
    fn a_finished_action_round_trips_its_picture() {
        let image = "ab".repeat(32);
        let run = Id::new();
        let step = 2;
        let action = Id::new();
        let value = serde_json::json!({
            "run": run,
            "step": step,
            "action": action,
            "tool": "screenshot",
            "status": "succeeded",
            "output": "screenshot 1280x800 (4096 bytes)",
            "truncated": false,
            "omitted_bytes": 0,
            "error": null,
            "image": image.clone(),
        });

        assert_eq!(
            EventKind::ActionFinished.decode(&value).unwrap(),
            EventData::ActionFinished(ActionFinished {
                run,
                step,
                action,
                tool: "screenshot".to_owned(),
                server: None,
                status: ActionStatus::Succeeded,
                output: "screenshot 1280x800 (4096 bytes)".to_owned(),
                truncated: false,
                omitted_bytes: 0,
                error: None,
                image: Some(image.clone()),
                observation_required: false,
            })
        );

        // A record written before an action could make a picture has no field.
        let mut older = value;
        older["image"] = serde_json::Value::Null;
        assert_eq!(
            EventKind::ActionFinished.decode(&older).unwrap(),
            EventData::ActionFinished(ActionFinished {
                run,
                step,
                action,
                tool: "screenshot".to_owned(),
                server: None,
                status: ActionStatus::Succeeded,
                output: "screenshot 1280x800 (4096 bytes)".to_owned(),
                truncated: false,
                omitted_bytes: 0,
                error: None,
                image: None,
                observation_required: false,
            })
        );
        let mut absent = older;
        absent.as_object_mut().unwrap().remove("image");
        let EventData::ActionFinished(data) = EventKind::ActionFinished.decode(&absent).unwrap()
        else {
            panic!("a finished action decodes to its data");
        };
        assert_eq!(data.image, None);
        assert!(!data.observation_required, "an old record owes nothing");

        // A refusal records the requirement it leaves; the field is the only
        // source a restart reads.
        let mut refused = absent;
        refused["observation_required"] = serde_json::json!(true);
        let EventData::ActionFinished(data) = EventKind::ActionFinished.decode(&refused).unwrap()
        else {
            panic!("a refused action decodes to its data");
        };
        assert!(data.observation_required);
    }

    #[test]
    fn a_bot_moved_round_trips() {
        let data = BotMoved {
            bot: Id::new(),
            from: Id::new(),
            to: Id::new(),
        };
        let value = serde_json::json!({
            "bot": data.bot,
            "from": data.from,
            "to": data.to,
        });

        assert_eq!(
            EventKind::BotMoved.decode(&value).unwrap(),
            EventData::BotMoved(data.clone())
        );
        assert_eq!(
            serde_json::from_value::<BotMoved>(value.clone()).unwrap(),
            data
        );

        let mut unknown = value;
        unknown["computer"] = serde_json::json!(Id::new());
        assert!(
            EventKind::BotMoved.decode(&unknown).is_err(),
            "a move names exactly its Bot and two Computers"
        );
    }

    #[test]
    fn a_bot_moved_takes_a_user_author() {
        let user = Author::User(Id::new());
        let bot = Author::Bot(Id::new());
        assert!(EventKind::BotMoved.validate_author(user, None).is_ok());
        assert!(EventKind::BotMoved.validate_author(bot, None).is_err());
        assert!(
            EventKind::BotMoved
                .validate_author(user, Some(Id::new()))
                .is_err()
        );
    }

    #[test]
    fn a_bot_renamed_round_trips() {
        let data = BotRenamed {
            bot: Id::new(),
            name: "Scout".to_owned(),
        };
        let value = serde_json::json!({"bot": data.bot, "name": "Scout"});

        assert_eq!(
            EventKind::BotRenamed.decode(&value).unwrap(),
            EventData::BotRenamed(data.clone())
        );
        assert_eq!(
            serde_json::from_value::<BotRenamed>(value.clone()).unwrap(),
            data
        );

        let mut unknown = value;
        unknown["computer"] = serde_json::json!(Id::new());
        assert!(
            EventKind::BotRenamed.decode(&unknown).is_err(),
            "a rename names exactly its Bot and new name"
        );
    }

    #[test]
    fn a_bot_renamed_takes_a_user_author() {
        let user = Author::User(Id::new());
        let bot = Author::Bot(Id::new());
        assert!(EventKind::BotRenamed.validate_author(user, None).is_ok());
        assert!(EventKind::BotRenamed.validate_author(bot, None).is_err());
        assert!(
            EventKind::BotRenamed
                .validate_author(user, Some(Id::new()))
                .is_err()
        );
    }

    #[test]
    fn a_bot_access_change_round_trips() {
        let bot = Id::new();
        let user = Id::new();
        let data = BotAccessChanged {
            bot,
            access: BotAccess::Named { users: vec![user] },
        };
        let value = serde_json::json!({
            "bot": bot,
            "access": {"kind": "named", "users": [user]},
        });
        assert_eq!(
            EventKind::BotAccessChanged.decode(&value).unwrap(),
            EventData::BotAccessChanged(data.clone())
        );
        assert_eq!(
            serde_json::from_value::<BotAccessChanged>(value.clone()).unwrap(),
            data
        );

        let mut unknown = value;
        unknown["computer"] = serde_json::json!(Id::new());
        assert!(
            EventKind::BotAccessChanged.decode(&unknown).is_err(),
            "an access change names exactly its Bot and access"
        );
    }

    #[test]
    fn a_bot_access_change_needs_users_when_named() {
        let bot = Id::new();
        let user = Id::new();
        let empty = serde_json::json!({"bot": bot, "access": {"kind": "named", "users": []}});
        assert!(EventKind::BotAccessChanged.decode(&empty).is_err());

        let repeated = serde_json::json!({
            "bot": bot,
            "access": {"kind": "named", "users": [user, user]},
        });
        assert!(EventKind::BotAccessChanged.decode(&repeated).is_err());
        assert!(
            EventKind::BotAccessChanged
                .decode(&serde_json::json!({
                    "bot": bot,
                    "access": {"kind": "owner_only"},
                }))
                .is_ok()
        );
    }

    #[test]
    fn bot_access_lets_the_owner_and_the_names_it_lists() {
        let owner = Id::new();
        let named = Id::new();
        let other = Id::new();
        assert!(BotAccess::OwnerOnly.allows(owner, owner));
        assert!(!BotAccess::OwnerOnly.allows(owner, other));
        assert!(BotAccess::Everyone.allows(owner, other));
        let access = BotAccess::Named { users: vec![named] };
        assert!(access.allows(owner, named));
        assert!(!access.allows(owner, other));
        assert_eq!(access.named(), &[named]);
        assert!(BotAccess::Everyone.named().is_empty());
    }

    #[test]
    fn a_bot_access_change_takes_a_user_author() {
        let user = Author::User(Id::new());
        let bot = Author::Bot(Id::new());
        assert!(
            EventKind::BotAccessChanged
                .validate_author(user, None)
                .is_ok()
        );
        assert!(
            EventKind::BotAccessChanged
                .validate_author(bot, None)
                .is_err()
        );
        assert!(
            EventKind::BotAccessChanged
                .validate_author(user, Some(Id::new()))
                .is_err()
        );
    }

    #[test]
    fn a_bot_update_reset_is_additive() {
        let bot = Id::new();
        // An update written before the reset fields names neither: it must
        // replay as not resetting anything.
        let old = serde_json::json!({"bot": bot, "model": null});
        let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&old).unwrap() else {
            panic!("bot_update decodes to its data");
        };
        assert!(!update.reset_model);
        assert!(!update.reset_thinking);

        let reset = serde_json::json!({"bot": bot, "reset_model": true, "reset_thinking": true});
        let EventData::BotUpdated(update) = EventKind::BotUpdated.decode(&reset).unwrap() else {
            panic!("bot_update decodes to its data");
        };
        assert!(update.reset_model);
        assert!(update.reset_thinking);
        assert_eq!(serde_json::from_value::<BotUpdated>(reset).unwrap(), update);
    }

    #[test]
    fn a_finished_run_is_not_queued() {
        let run = Id::new();
        let queued = serde_json::json!({"run": run, "status": "queued"});
        assert!(EventKind::RunFinished.decode(&queued).is_err());
        let waiting = serde_json::json!({"run": run, "status": "waiting"});
        assert!(
            EventKind::RunFinished.decode(&waiting).is_err(),
            "a finished run cannot be waiting"
        );

        for status in ["running", "succeeded", "failed", "cancelled"] {
            let data = serde_json::json!({"run": run, "status": status});
            assert!(
                EventKind::RunFinished.decode(&data).is_ok(),
                "{status} is a status a finished run may carry"
            );
        }
    }

    #[test]
    fn an_old_model_data_is_still_tool_capable() {
        let provider = Id::new();
        let model = Id::new();
        let value = serde_json::json!({
            "provider": provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9000/v1",
            "models": [{
                "id": model,
                "name": "old-model",
                "context_limit": 8192,
                "max_output": 1024,
                "reads_images": false,
            }],
        });
        let EventData::ProviderAdded(data) = EventKind::ProviderAdded.decode(&value).unwrap()
        else {
            panic!("expected a Provider");
        };
        assert_eq!(data.vendor, None);
        assert!(data.models[0].tools, "old Models could call tools");
        assert!(data.models[0].thinking_levels.is_empty());

        let updated = serde_json::json!({
            "provider": provider,
            "models": [{
                "id": model,
                "name": "new-model",
                "context_limit": 128000,
                "max_output": 8192,
                "reads_images": true,
                "thinks": true,
                "tools": false,
                "thinking_levels": ["low", "high"],
            }],
            "default_model": model,
        });
        let EventData::ProviderModelsUpdated(data) =
            EventKind::ProviderModelsUpdated.decode(&updated).unwrap()
        else {
            panic!("expected refreshed Models");
        };
        assert_eq!(data.provider, provider);
        assert_eq!(data.default_model, Some(model));
        assert!(!data.models[0].tools);
        assert_eq!(data.models[0].thinking_levels.len(), 2);
    }

    #[test]
    fn an_unknown_kind_is_rejected() {
        assert!("neha.future.thing".parse::<EventKind>().is_err());
    }

    #[test]
    fn draft_keeps_the_acting_user() {
        let user = crate::id::Id::new();
        let draft = EventDraft::new(
            EventKind::MessageAdded,
            super::Author::Bot(crate::id::Id::new()),
            serde_json::json!({}),
        )
        .acting(user);

        assert_eq!(draft.acting, Some(user));
    }

    fn file(name: &str, media_type: &str, size: u64, sha256: &str) -> FileAdded {
        FileAdded {
            file: Id::new(),
            chat: Id::new(),
            name: name.to_owned(),
            media_type: media_type.to_owned(),
            size,
            sha256: sha256.to_owned(),
        }
    }

    #[test]
    fn a_file_added_round_trips() {
        let data = file("report.csv", "text/csv", 2048, &"ab".repeat(32));
        let value = serde_json::to_value(&data).unwrap();

        assert_eq!(
            EventKind::FileAdded.decode(&value).unwrap(),
            EventData::FileAdded(data)
        );

        let mut unknown = value.clone();
        unknown["path"] = serde_json::json!("/tmp/report.csv");
        assert!(EventKind::FileAdded.decode(&unknown).is_err());
    }

    #[test]
    fn a_file_keeps_the_bounds_a_space_accepts() {
        let digest = "ab".repeat(32);
        let edge = file(&"a".repeat(255), &"m".repeat(127), MAX_FILE_BYTES, &digest);
        assert_eq!(edge.validate(), Ok(()));

        let long_name = file(&"a".repeat(256), "text/plain", 1, &digest);
        assert_eq!(long_name.validate(), Err(FileError::Name));
        for name in ["", "a/b", "a\\b", "a\0b", ".", ".."] {
            assert_eq!(
                file(name, "text/plain", 1, &digest).validate(),
                Err(FileError::Name)
            );
        }

        let long_type = file("a.txt", &"m".repeat(128), 1, &digest);
        assert_eq!(long_type.validate(), Err(FileError::MediaType));
        for media_type in ["", "text/plain\n", "tëxt/plain"] {
            assert_eq!(
                file("a.txt", media_type, 1, &digest).validate(),
                Err(FileError::MediaType)
            );
        }

        let large = file(
            "a.bin",
            "application/octet-stream",
            MAX_FILE_BYTES + 1,
            &digest,
        );
        assert_eq!(large.validate(), Err(FileError::Size));

        for sha256 in ["ab".repeat(31), "AB".repeat(32), "not a digest".to_owned()] {
            assert_eq!(
                file("a.txt", "text/plain", 1, &sha256).validate(),
                Err(FileError::Digest)
            );
        }
    }

    #[test]
    fn a_file_out_of_bounds_never_reaches_the_record() {
        let draft = EventDraft::new(
            EventKind::FileAdded,
            Author::User(Id::new()),
            serde_json::to_value(file("../secret", "text/plain", 1, &"ab".repeat(32))).unwrap(),
        );

        assert!(draft.validate().is_err());
    }

    #[test]
    fn a_file_event_takes_the_authors_a_message_takes() {
        let user = Author::User(Id::new());
        let bot = Author::Bot(Id::new());
        for kind in [EventKind::MessageAdded, EventKind::FileAdded] {
            assert!(kind.validate_author(user, None).is_ok());
            assert!(kind.validate_author(bot, Some(Id::new())).is_ok());
            assert!(kind.validate_author(user, Some(Id::new())).is_err());
            assert!(kind.validate_author(bot, None).is_err());
        }
    }

    #[test]
    fn a_message_may_carry_a_file() {
        let chat = Id::new();
        let file = Id::new();
        let carried = serde_json::json!({"message": Id::new(), "chat": chat, "text": "see attached", "file": file});
        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&carried).unwrap()
        else {
            panic!("expected a Message");
        };
        assert_eq!(data.file, Some(file));

        // A record written before a Message could carry a Card still decodes.
        let plain = serde_json::json!({"message": Id::new(), "chat": chat, "text": "hi"});
        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&plain).unwrap() else {
            panic!("expected a Message");
        };
        assert_eq!(data.file, None);
        assert_eq!(data.card, None);
    }

    fn app_card(file: Id) -> serde_json::Value {
        serde_json::json!({
            "kind": "app",
            "file": file,
            "input": {"query": "hi"},
            "result": {"content": [{"type": "text", "text": "the answer"}]},
            "csp": "default-src 'none'; connect-src https://example.com",
        })
    }

    #[test]
    fn a_message_may_carry_an_app_card() {
        let chat = Id::new();
        let file = Id::new();
        let value = serde_json::json!({
            "message": Id::new(),
            "chat": chat,
            "text": "",
            "card": app_card(file),
        });

        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&value).unwrap() else {
            panic!("expected a Message");
        };
        let card = data.card.as_ref().expect("the Message carries its Card");
        assert_eq!(card.kind, APP_CARD_KIND);
        assert_eq!(card.file, Some(file));
        assert_eq!(card.input, Some(serde_json::json!({"query": "hi"})));
        assert_eq!(
            card.result,
            Some(serde_json::json!({"content": [{"type": "text", "text": "the answer"}]}))
        );
        assert!(card.csp.is_some());
        // A Card of a kind this build does not know still decodes with its
        // fields, so a newer Space's Card replays instead of corrupting the
        // record; a client shows a placeholder.
        let unknown = serde_json::json!({
            "message": Id::new(),
            "chat": chat,
            "text": "",
            "card": {
                "kind": "future",
                "file": Id::new(),
                "input": {"query": "hi"},
                "result": [1, 2],
                "csp": "default-src 'none'",
            },
        });
        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&unknown).unwrap()
        else {
            panic!("expected a Message");
        };
        let card = data.card.as_ref().expect("the Message carries its Card");
        assert_eq!(card.kind, "future");
        assert_eq!(card.input, Some(serde_json::json!({"query": "hi"})));
    }

    #[test]
    fn a_message_may_carry_a_page_card_without_content() {
        let chat = Id::new();
        let page = Id::new();
        let value = serde_json::json!({
            "message": Id::new(),
            "chat": chat,
            "text": "",
            "card": {
                "kind": "page",
                "input": {"page": page, "version": 2},
            },
        });

        let EventData::MessageAdded(data) = EventKind::MessageAdded.decode(&value).unwrap() else {
            panic!("expected a Message");
        };
        let card = data.card.as_ref().expect("the Message carries its Card");
        assert_eq!(card.kind, PAGE_CARD_KIND);
        assert_eq!(card.file, None);
        assert_eq!(
            serde_json::from_value::<PageCardReference>(card.input.clone().unwrap()).unwrap(),
            PageCardReference { page, version: 2 }
        );
        assert!(
            CardData {
                kind: PAGE_CARD_KIND.to_owned(),
                file: None,
                input: Some(serde_json::json!({"page": page})),
                result: None,
                csp: None,
                question: None,
            }
            .validate()
            .is_err(),
            "a Page Card names a version"
        );
        assert!(
            CardData {
                kind: PAGE_CARD_KIND.to_owned(),
                file: Some(Id::new()),
                input: Some(serde_json::json!({"page": page, "version": 1})),
                result: None,
                csp: None,
                question: None,
            }
            .validate()
            .is_err(),
            "a Page Card is not a File Card"
        );
    }

    #[test]
    fn a_page_holds_a_bounded_version() {
        let page = Id::new();
        let saved = PageSaved {
            page,
            version: 1,
            media_type: "text/html".to_owned(),
            size: 5,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_owned(),
        };
        assert!(saved.validate().is_ok());
        assert!(
            PageCreated {
                page,
                owner: Id::new(),
                bot: Id::new(),
                source_chat: Id::new(),
                title: "Q3".to_owned(),
            }
            .validate()
            .is_ok()
        );
        assert!(check_page_title(" ").is_err());
        assert!(check_page_title(&"a".repeat(MAX_PAGE_TITLE_BYTES + 1)).is_err());
        let mut empty = saved.clone();
        empty.size = 0;
        assert!(empty.validate().is_err());
        let mut large = saved.clone();
        large.size = MAX_PAGE_BYTES + 1;
        assert!(large.validate().is_err());
        assert_eq!(
            EventKind::PageSaved.class(),
            EventClass::Presentation,
            "an older reader skips Page content and reads on"
        );
        assert_eq!(
            crate::surface::event_capability(EventKind::PageSaved),
            Some(crate::surface::PAGE_CAPABILITY),
            "a Page event reaches only a caller that declares the Page capability"
        );
        assert_eq!(
            EventKind::PageSaved.as_str(),
            "neha.page.saved",
            "the Page kind keeps its wire name"
        );
    }

    #[test]
    fn a_card_keeps_the_bounds_a_space_accepts() {
        let file = Id::new();
        let decoded = |card: serde_json::Value| {
            EventKind::MessageAdded.decode(&serde_json::json!({
                "message": Id::new(),
                "chat": Id::new(),
                "text": "",
                "card": card,
            }))
        };

        let fit = CardData {
            kind: APP_CARD_KIND.to_owned(),
            file: Some(file),
            input: Some(serde_json::json!([1, 2])),
            result: Some(serde_json::Value::Null),
            csp: Some("default-src 'none'".to_owned()),
            question: None,
        };
        assert!(fit.validate().is_ok());

        // An app Card names the File that holds its HTML.
        let mut no_file = fit.clone();
        no_file.file = None;
        assert!(no_file.validate().is_err());

        // A kind this build does not know keeps its fields as bounded opaque
        // data, so a newer Space's Card replays instead of a reader reporting
        // the record corrupt. The same bounds apply to those fields.
        let future = serde_json::json!({
            "kind": "future",
            "file": file,
            "input": {"query": "hi"},
            "result": [1, 2],
            "csp": "default-src 'none'",
        });
        let EventData::MessageAdded(data) = decoded(future).unwrap() else {
            panic!("expected a Message");
        };
        let card = data.card.as_ref().expect("the Message carries its Card");
        assert_eq!(card.kind, "future");
        assert_eq!(card.file, Some(file));
        assert_eq!(card.csp.as_deref(), Some("default-src 'none'"));
        assert!(
            decoded(serde_json::json!({"kind": "future", "input": "text"})).is_err(),
            "a Card's input is an object, an array, or null whatever its kind"
        );
        assert!(
            decoded(serde_json::json!({
                "kind": "future",
                "result": {"padding": "a".repeat(MAX_CARD_VALUE_BYTES)},
            }))
            .is_err(),
            "an unknown kind's payload is bounded"
        );
        assert!(
            decoded(serde_json::json!({
                "kind": "future",
                "csp": "a".repeat(MAX_CARD_CSP_BYTES + 1),
            }))
            .is_err(),
            "an unknown kind's policy is bounded"
        );

        // An input or result is an object, an array, or null.
        for value in [
            serde_json::json!("text"),
            serde_json::json!(1),
            serde_json::json!(true),
        ] {
            let mut card = fit.clone();
            card.input = Some(value.clone());
            assert!(card.validate().is_err(), "{value}");
            let mut card = fit.clone();
            card.result = Some(value);
            assert!(card.validate().is_err());
        }

        // A value over the bound is refused.
        let large = serde_json::json!({"padding": "a".repeat(MAX_CARD_VALUE_BYTES)});
        let mut card = fit.clone();
        card.result = Some(large.clone());
        assert!(card.validate().is_err());
        assert!(
            decoded(serde_json::json!({
                "kind": "app",
                "file": file,
                "result": large,
            }))
            .is_err()
        );

        // A policy is printable ASCII within the bound.
        for csp in [
            "a\nb".to_owned(),
            "é".to_owned(),
            "a".repeat(MAX_CARD_CSP_BYTES + 1),
        ] {
            let mut card = fit.clone();
            card.csp = Some(csp.clone());
            assert!(card.validate().is_err(), "{csp:?}");
        }
        let mut edge = fit.clone();
        edge.csp = Some("a".repeat(MAX_CARD_CSP_BYTES));
        assert!(edge.validate().is_ok());

        // An unknown field on the card itself is refused.
        let mut extra = app_card(file);
        extra["text"] = serde_json::json!("no");
        assert!(decoded(extra).is_err());
    }

    fn computer_created_data(kind: &str) -> serde_json::Value {
        serde_json::json!({
            "computer": Id::new(),
            "owner": Id::new(),
            "kind": kind,
            "workspace": "/tmp/workspace",
        })
    }

    #[test]
    fn a_computer_kind_reads_its_old_names_and_writes_the_new_ones() {
        for (recorded, expected) in [
            ("local", ComputerKind::Local),
            ("real", ComputerKind::Local),
            ("hosted", ComputerKind::Hosted),
            ("managed", ComputerKind::Hosted),
        ] {
            let decoded = EventKind::ComputerCreated
                .decode(&computer_created_data(recorded))
                .unwrap();
            let EventData::ComputerCreated(created) = decoded else {
                panic!("a ComputerCreated event decodes to its data")
            };
            assert_eq!(created.kind, expected, "{recorded} reads as {expected:?}");
        }

        assert_eq!(
            serde_json::to_value(ComputerKind::Local).unwrap(),
            serde_json::json!("local"),
            "new events write canonical names"
        );
        assert_eq!(
            serde_json::to_value(ComputerKind::Hosted).unwrap(),
            serde_json::json!("hosted")
        );
    }

    #[test]
    fn a_computer_sharing_change_round_trips() {
        let computer = Id::new();
        let data = ComputerUpdated {
            computer,
            sharing: ComputerSharing::Shared,
        };
        let value = serde_json::json!({"computer": computer, "sharing": "shared"});
        assert_eq!(
            EventKind::ComputerUpdated.decode(&value).unwrap(),
            EventData::ComputerUpdated(data)
        );
        assert_eq!(
            serde_json::to_value(ComputerSharing::Exclusive).unwrap(),
            serde_json::json!("exclusive")
        );
        assert!(
            EventKind::ComputerUpdated
                .validate_author(Author::User(Id::new()), None)
                .is_ok()
        );
        assert!(
            EventKind::ComputerUpdated
                .validate_author(Author::Bot(Id::new()), None)
                .is_err()
        );
    }

    #[test]
    fn a_computer_created_before_sharing_replays_without_it() {
        let decoded = EventKind::ComputerCreated
            .decode(&computer_created_data("hosted"))
            .unwrap();
        let EventData::ComputerCreated(created) = decoded else {
            panic!("a ComputerCreated event decodes to its data");
        };
        assert_eq!(created.sharing, None);
        assert!(!created.space);
        assert!(created.name.is_empty());
    }

    #[test]
    fn an_unknown_computer_kind_is_refused() {
        let error = EventKind::ComputerCreated
            .decode(&computer_created_data("mainframe"))
            .unwrap_err();

        assert!(matches!(error, EventDataError::Data(_)), "{error}");
    }
    #[test]
    fn a_run_reply_round_trips() {
        let run = Id::new();
        let value = serde_json::json!({
            "run": run,
            "step": 2,
            "content": "Let me look",
            "calls": [
                {
                    "call": "call-2-0",
                    "tool": "shell",
                    "arguments": {"command": "pwd"},
                    "refused": null,
                },
            ],
            "usage": {
                "uncached_input": 11,
                "cache_read": 2,
                "cache_write": 0,
                "output": 5,
                "reasoning": 0,
            },
        });

        let EventData::RunReply(reply) = EventKind::RunReply.decode(&value).unwrap() else {
            panic!("a reply decodes to its data");
        };
        assert_eq!(reply.run, run);
        assert_eq!(reply.step, 2);
        assert_eq!(reply.content.as_deref(), Some("Let me look"));
        assert_eq!(reply.calls.len(), 1);
        assert_eq!(reply.calls[0].call, "call-2-0");
        assert_eq!(reply.calls[0].tool, "shell");
        assert!(reply.usage.is_some());

        let mut unknown = value;
        unknown["text"] = serde_json::json!("no");
        assert!(EventKind::RunReply.decode(&unknown).is_err());
    }

    #[test]
    fn an_approval_requested_round_trips() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "shell",
            "arguments": {"command": "pwd"},
            "summary": "Run pwd",
            "reason": "first_use_local",
            "ambiguous": false,
            "lasting_scope": null,
            "cautions": ["not_undoable"],
        });

        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.approval, ids[0]);
        assert_eq!(requested.computer, ids[6]);
        assert_eq!(requested.action, ids[5]);
        assert_eq!(requested.index, 0);
        assert_eq!(requested.step, 1);
        assert_eq!(requested.cautions, vec![super::Caution::NotUndoable]);
        assert_eq!(requested.lasting_scope, None);
        assert_eq!(requested.call, "call-1-0");
        assert_eq!(requested.tool, "shell");
        assert_eq!(requested.summary, "Run pwd");
        assert_eq!(requested.reason, super::ApprovalReason::FirstUseLocal);
        assert!(!requested.ambiguous);
        assert_eq!(requested.rule, None);

        let mut unknown = value;
        unknown["group"] = serde_json::json!(Id::new());
        assert!(EventKind::ApprovalRequested.decode(&unknown).is_err());
    }

    #[test]
    fn an_old_no_becomes_the_not_undoable_caution() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "shell",
            "arguments": {"command": "pwd"},
            "summary": "Run pwd",
            "reason": "first_use_local",
            "ambiguous": false,
            "lasting_scope": null,
            "undoable": "no",
        });

        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.cautions, vec![super::Caution::NotUndoable]);
    }

    #[test]
    fn an_old_unknown_carries_no_caution() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let mut value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "read_file",
            "arguments": {"path": "notes.txt"},
            "summary": "Read notes.txt",
            "reason": "rule",
            "ambiguous": false,
            "lasting_scope": null,
            "undoable": "unknown",
        });

        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.cautions, Vec::new());

        // A record from before either vocabulary carries none.
        value.as_object_mut().unwrap().remove("undoable");
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&value).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.cautions, Vec::new());
    }

    #[test]
    fn an_approval_that_crosses_the_caution_vocabularies_is_refused() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let value = serde_json::json!({
            "approval": ids[0],
            "run": ids[1],
            "bot": ids[2],
            "computer": ids[6],
            "chat": ids[3],
            "acting": ids[4],
            "action": ids[5],
            "index": 0,
            "step": 1,
            "call": "call-1-0",
            "tool": "shell",
            "arguments": {"command": "pwd"},
            "summary": "Run pwd",
            "reason": "first_use_local",
            "ambiguous": false,
            "lasting_scope": null,
            "cautions": ["not_undoable"],
        });

        // The version-12 key carries a list; a string under it is not a
        // record this build wrote.
        let mut string_cautions = value.clone();
        string_cautions["cautions"] = serde_json::json!("unknown");
        assert!(
            EventKind::ApprovalRequested
                .decode(&string_cautions)
                .is_err()
        );

        // The version-11 key carries a string; a list under it is not one
        // either, even when every value is a caution.
        let mut list_undoable = value.clone();
        list_undoable.as_object_mut().unwrap().remove("cautions");
        list_undoable["undoable"] = serde_json::json!(["shares_data"]);
        assert!(EventKind::ApprovalRequested.decode(&list_undoable).is_err());

        // A record states one vocabulary, not both.
        let mut both = value.clone();
        both["undoable"] = serde_json::json!("no");
        assert!(EventKind::ApprovalRequested.decode(&both).is_err());

        // A caution this build does not know is refused, not silently dropped.
        let mut unknown = value.clone();
        unknown["cautions"] = serde_json::json!(["someday"]);
        assert!(EventKind::ApprovalRequested.decode(&unknown).is_err());

        // A lone null names no caution, which is the answer the old reader
        // gave a record that states none.
        let mut null_cautions = value.clone();
        null_cautions["cautions"] = serde_json::Value::Null;
        let EventData::ApprovalRequested(requested) =
            EventKind::ApprovalRequested.decode(&null_cautions).unwrap()
        else {
            panic!("an approval request decodes to its data");
        };
        assert_eq!(requested.cautions, Vec::new());

        // Naming both keys is refused even when one of them is null, because
        // the record still names a vocabulary it does not use.
        let mut both_with_null = value.clone();
        both_with_null["undoable"] = serde_json::Value::Null;
        assert!(
            EventKind::ApprovalRequested
                .decode(&both_with_null)
                .is_err()
        );
    }

    #[test]
    fn a_version_eleven_scope_sentence_reads_back_into_its_range() {
        let ids: Vec<Id> = (0..7).map(|_| Id::new()).collect();
        let record = |scope: serde_json::Value| {
            serde_json::json!({
                "approval": ids[0],
                "run": ids[1],
                "bot": ids[2],
                "computer": ids[6],
                "chat": ids[3],
                "acting": ids[4],
                "action": ids[5],
                "index": 0,
                "step": 1,
                "call": "call-1-0",
                "tool": "shell",
                "arguments": {"command": "git status"},
                "summary": "shell: git status",
                "reason": "rule",
                "lasting_scope": scope,
                "undoable": "no",
            })
        };
        let scope = |said: serde_json::Value| {
            let EventData::ApprovalRequested(requested) =
                EventKind::ApprovalRequested.decode(&record(said)).unwrap()
            else {
                panic!("an approval request decodes to its data");
            };
            requested.lasting_scope
        };

        // The Space wrote these sentences from the range itself; a reading
        // build reads them back into the same range.
        assert_eq!(
            scope(serde_json::json!("shell commands starting with \"git\"")),
            Some(super::ApprovalScope::Shell {
                prefix: "git".to_owned()
            })
        );
        assert_eq!(
            scope(serde_json::json!("files under \"logs \"")),
            Some(super::ApprovalScope::Files {
                path: "logs ".to_owned()
            })
        );
        assert_eq!(
            scope(serde_json::json!("files in the Workspace root")),
            Some(super::ApprovalScope::Root {})
        );
        assert_eq!(
            scope(serde_json::json!("all shell actions")),
            Some(super::ApprovalScope::Tool {
                tool: "shell".to_owned()
            })
        );
        assert_eq!(
            scope(serde_json::json!("the script run.sh of skill notes")),
            Some(super::ApprovalScope::Script {
                skill: "notes".to_owned(),
                script: "run.sh".to_owned(),
            })
        );
        assert_eq!(
            scope(serde_json::json!("this tool of docs")),
            Some(super::ApprovalScope::Server {
                server: "docs".to_owned()
            })
        );
        assert_eq!(
            scope(serde_json::json!("writes under /tmp")),
            Some(super::ApprovalScope::Grant {
                folder: "/tmp".to_owned()
            })
        );

        // A nonempty range keeps its exact text, a trailing space included.
        assert_eq!(
            scope(serde_json::json!("writes under /tmp ")),
            Some(super::ApprovalScope::Grant {
                folder: "/tmp ".to_owned()
            })
        );

        // A sentence this build did not write is kept as the Space wrote it,
        // so an old record never loses the reach it authorized.
        assert_eq!(
            scope(serde_json::json!("reads go under /work")),
            Some(super::ApprovalScope::Legacy(
                "reads go under /work".to_owned()
            ))
        );

        // A version-11 record spelled "no lasting rule" as an empty string; it
        // names no range, so it offers no lasting answer.
        assert_eq!(scope(serde_json::json!("")), None);
        assert_eq!(scope(serde_json::json!({"legacy": ""})), None);
    }

    #[test]
    fn an_approval_decided_round_trips() {
        let (approval, run, user, rule) = (Id::new(), Id::new(), Id::new(), Id::new());
        let value = serde_json::json!({
            "approval": approval,
            "run": run,
            "allow": true,
            "lasting": true,
            "user": user,
            "rule": rule,
        });

        let EventData::ApprovalDecided(decided) =
            EventKind::ApprovalDecided.decode(&value).unwrap()
        else {
            panic!("a decision decodes to its data");
        };
        assert_eq!(decided.approval, approval);
        assert_eq!(decided.run, run);
        assert!(decided.allow);
        assert!(decided.lasting);
        assert_eq!(decided.user, user);
        assert_eq!(decided.rule, Some(rule));
    }

    #[test]
    fn a_rule_added_and_removed_round_trip() {
        let (rule, bot, user) = (Id::new(), Id::new(), Id::new());
        let added = serde_json::json!({
            "rule": rule,
            "bot": bot,
            "user": user,
            "effect": "allow",
            "tool": "shell",
            "command_prefix": "git",
        });
        let EventData::RuleAdded(data) = EventKind::RuleAdded.decode(&added).unwrap() else {
            panic!("a rule decodes to its data");
        };
        assert_eq!(data.rule, rule);
        assert_eq!(data.bot, bot);
        assert_eq!(data.user, user);
        assert_eq!(data.effect, super::RuleEffect::Allow);
        assert_eq!(data.tool, "shell");
        assert_eq!(data.command_prefix.as_deref(), Some("git"));
        assert_eq!(data.path_prefix, None);

        let removed = serde_json::json!({"rule": rule, "bot": bot, "user": user});
        let EventData::RuleRemoved(data) = EventKind::RuleRemoved.decode(&removed).unwrap() else {
            panic!("a removed rule decodes to its data");
        };
        assert_eq!((data.rule, data.bot, data.user), (rule, bot, user));
    }

    #[test]
    fn a_reply_and_an_approval_take_a_bot_author() {
        let user = Author::User(Id::new());
        let bot = Author::Bot(Id::new());
        for kind in [EventKind::RunReply, EventKind::ApprovalRequested] {
            assert!(kind.validate_author(bot, Some(Id::new())).is_ok());
            assert!(kind.validate_author(user, None).is_err());
            assert!(kind.validate_author(user, Some(Id::new())).is_err());
            assert!(kind.validate_author(bot, None).is_err());
        }
    }

    #[test]
    fn a_decision_and_a_rule_take_their_user_as_acting() {
        let owner = Id::new();
        let user = Author::User(owner);
        let bot = Author::Bot(Id::new());
        for kind in [
            EventKind::ApprovalDecided,
            EventKind::RuleAdded,
            EventKind::RuleRemoved,
        ] {
            assert!(kind.validate_author(user, Some(owner)).is_ok());
            assert!(kind.validate_author(user, None).is_err());
            assert!(kind.validate_author(bot, Some(owner)).is_err());
        }
    }

    #[test]
    fn a_skill_takes_a_user_author_who_acts_for_nobody() {
        let user = Author::User(Id::new());
        let bot = Author::Bot(Id::new());
        for kind in [
            EventKind::SkillAdded,
            EventKind::SkillRemoved,
            EventKind::BotSkillEnabled,
            EventKind::BotSkillDisabled,
        ] {
            assert!(kind.validate_author(user, None).is_ok());
            assert!(kind.validate_author(user, Some(Id::new())).is_err());
            assert!(kind.validate_author(bot, None).is_err());
        }
    }

    fn memory_added(kind: MemoryKind, scope: MemoryScope, author_bot: bool) -> MemoryAdded {
        let bot = Id::new();
        let acting = Id::new();
        MemoryAdded {
            memory: Id::new(),
            bot,
            kind,
            scope,
            scope_id: match scope {
                MemoryScope::Owner => None,
                MemoryScope::User | MemoryScope::Group => Some(Id::new()),
            },
            author: if author_bot { bot } else { acting },
            author_bot,
            acting,
            source: Id::new(),
            source_kind: MemorySourceKind::Run,
            text: "the deploy notes live in eng/deploy.md".to_owned(),
            replaces: Vec::new(),
        }
    }

    #[test]
    fn a_memory_added_round_trips() {
        let mut data = memory_added(MemoryKind::Rule, MemoryScope::User, false);
        data.replaces = vec![Id::new()];
        let value = serde_json::json!({
            "memory": data.memory,
            "bot": data.bot,
            "kind": "rule",
            "scope": "user",
            "scope_id": data.scope_id,
            "author": data.author,
            "author_bot": false,
            "acting": data.acting,
            "source": data.source,
            "source_kind": "run",
            "text": data.text,
            "replaces": data.replaces,
        });

        assert_eq!(
            EventKind::MemoryAdded.decode(&value).unwrap(),
            EventData::MemoryAdded(data.clone())
        );
        assert_eq!(
            serde_json::from_value::<MemoryAdded>(value.clone()).unwrap(),
            data
        );

        let mut unknown = value;
        unknown["weight"] = serde_json::json!(1);
        assert!(
            EventKind::MemoryAdded.decode(&unknown).is_err(),
            "an entry carries exactly its fields"
        );
    }

    #[test]
    fn a_memory_entry_names_the_scope_it_applies_in() {
        // An owner entry applies in every Chat, so it names none.
        let mut owner = memory_added(MemoryKind::Rule, MemoryScope::Owner, false);
        owner.scope_id = Some(Id::new());
        assert!(owner.validate().is_err());

        // A user entry names the Chat it was written in.
        let mut user = memory_added(MemoryKind::Note, MemoryScope::User, true);
        user.scope_id = None;
        assert!(user.validate().is_err());
    }

    #[test]
    fn a_memory_entrys_author_follows_its_kind() {
        // A rule is the User's words and a note is the Bot's.
        let mut rule = memory_added(MemoryKind::Rule, MemoryScope::Owner, false);
        rule.author_bot = true;
        assert!(rule.validate().is_err());

        let mut note = memory_added(MemoryKind::Note, MemoryScope::Owner, true);
        note.author_bot = false;
        assert!(note.validate().is_err());
    }

    #[test]
    fn a_memory_write_replaces_an_entry_once() {
        let mut data = memory_added(MemoryKind::Note, MemoryScope::Owner, true);
        let target = Id::new();
        data.replaces = vec![target, target];
        assert!(data.validate().is_err());
    }

    #[test]
    fn a_memory_removed_round_trips() {
        let memory = Id::new();
        let value = serde_json::json!({"memory": memory});

        assert_eq!(
            EventKind::MemoryRemoved.decode(&value).unwrap(),
            EventData::MemoryRemoved(MemoryRemoved { memory })
        );

        let mut unknown = value;
        unknown["bot"] = serde_json::json!(Id::new());
        assert!(EventKind::MemoryRemoved.decode(&unknown).is_err());
    }

    #[test]
    fn a_memory_answered_round_trips() {
        let data = MemoryAnswered {
            run: Id::new(),
            step: 2,
            call: "call-1".to_owned(),
            answer: "{\"removed\": []}".to_owned(),
        };
        let value = serde_json::json!({
            "run": data.run,
            "step": data.step,
            "call": data.call,
            "answer": data.answer,
        });

        assert_eq!(
            EventKind::MemoryAnswered.decode(&value).unwrap(),
            EventData::MemoryAnswered(data)
        );

        let mut unknown = value;
        unknown["bot"] = serde_json::json!(Id::new());
        assert!(EventKind::MemoryAnswered.decode(&unknown).is_err());
    }

    #[test]
    fn a_plan_write_round_trips() {
        let data = RunPlanned {
            run: Id::new(),
            step: 2,
            call: "call-1".to_owned(),
            entries: vec![
                PlanEntry {
                    title: "Read the receipts".to_owned(),
                    state: PlanState::Done,
                },
                PlanEntry {
                    title: "Buy the pass".to_owned(),
                    state: PlanState::Doing,
                },
            ],
        };
        let value = serde_json::json!({
            "run": data.run,
            "step": data.step,
            "call": data.call,
            "entries": [
                {"title": "Read the receipts", "state": "done"},
                {"title": "Buy the pass", "state": "doing"},
            ],
        });

        assert_eq!(
            EventKind::RunPlanned.decode(&value).unwrap(),
            EventData::RunPlanned(data.clone())
        );
        assert_eq!(
            serde_json::from_value::<RunPlanned>(value.clone()).unwrap(),
            data
        );
        assert_eq!(EventKind::RunPlanned.as_str(), "neha.run.planned");
        assert_eq!(
            EventKind::RunPlanned.class(),
            EventClass::Presentation,
            "a reader that does not know the kind skips it"
        );

        // An empty list is a legal clear.
        let cleared = serde_json::json!({
            "run": Id::new(),
            "step": 1,
            "call": "call-1",
            "entries": [],
        });
        assert!(EventKind::RunPlanned.decode(&cleared).is_ok());
    }

    #[test]
    fn a_run_wait_round_trips_and_names_why_it_stood_aside() {
        let run = Id::new();
        let request_id = Id::new();
        let request = serde_json::json!({
            "run": run,
            "reason": "takeover",
            "text": "Sign in to the bank, then tell me.",
            "request": request_id,
        });
        let data = RunWaiting {
            run,
            reason: RunWaitReason::Takeover,
            text: Some("Sign in to the bank, then tell me.".to_owned()),
            answer: None,
            request: Some(request_id),
            skipped: Vec::new(),
            decision: None,
        };

        assert_eq!(
            EventKind::RunWaiting.decode(&request).unwrap(),
            EventData::RunWaiting(data.clone())
        );
        assert_eq!(
            serde_json::from_value::<RunWaiting>(request.clone()).unwrap(),
            data
        );
        assert_eq!(EventKind::RunWaiting.as_str(), "neha.run.waiting");
        assert_eq!(
            EventKind::RunWaiting.class(),
            EventClass::Presentation,
            "the Space keeps the wait; a reader that does not know the kind reads on"
        );
        assert_eq!(
            EventKind::RunWaiting.as_str().parse::<EventKind>().unwrap(),
            EventKind::RunWaiting
        );

        // A wait for control carries no request text, and a takeover request
        // is answered Not now or accepted, which keeps it answerable until
        // the User's claim takes the screen.
        let control = serde_json::json!({"run": run, "reason": "control"});
        assert_eq!(
            EventKind::RunWaiting.decode(&control).unwrap(),
            EventData::RunWaiting(RunWaiting {
                run,
                reason: RunWaitReason::Control,
                text: None,
                answer: None,
                request: None,
                skipped: Vec::new(),
                decision: None,
            })
        );
        let answered = serde_json::json!({
            "run": run,
            "reason": "takeover",
            "text": "Sign in, then tell me.",
            "answer": "not_now",
            "request": request_id,
        });
        assert_eq!(
            EventKind::RunWaiting.decode(&answered).unwrap(),
            EventData::RunWaiting(RunWaiting {
                run,
                reason: RunWaitReason::Takeover,
                text: Some("Sign in, then tell me.".to_owned()),
                answer: Some(TakeoverAnswer::NotNow),
                request: Some(request_id),
                skipped: Vec::new(),
                decision: None,
            })
        );
        let accepted = serde_json::json!({
            "run": run,
            "reason": "takeover",
            "text": "Sign in, then tell me.",
            "answer": "take_control",
            "request": request_id,
        });
        assert_eq!(
            EventKind::RunWaiting.decode(&accepted).unwrap(),
            EventData::RunWaiting(RunWaiting {
                run,
                reason: RunWaitReason::Takeover,
                text: Some("Sign in, then tell me.".to_owned()),
                answer: Some(TakeoverAnswer::TakeControl),
                request: Some(request_id),
                skipped: Vec::new(),
                decision: None,
            })
        );
        // A record written before requests had an identity still reads: the
        // request field is absent, not required.
        assert!(
            EventKind::RunWaiting
                .decode(&serde_json::json!({
                    "run": run,
                    "reason": "takeover",
                    "text": "Sign in, then tell me.",
                }))
                .is_ok()
        );
        // A takeover request must say what the User should do, and its text is
        // bounded like every other string the record keeps.
        assert!(
            EventKind::RunWaiting
                .decode(&serde_json::json!({"run": run, "reason": "takeover"}))
                .is_err()
        );
        assert!(
            EventKind::RunWaiting
                .decode(&serde_json::json!({
                    "run": run,
                    "reason": "takeover",
                    "text": "x".repeat(MAX_TAKEOVER_TEXT_BYTES + 1),
                }))
                .is_err()
        );
        assert!(
            EventKind::RunWaiting
                .decode(&serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "text": "take it",
                }))
                .is_err()
        );
        assert!(
            EventKind::RunWaiting
                .decode(&serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "answer": "not_now",
                }))
                .is_err()
        );
        // A wait's data names no field the schema does not know.
        assert!(
            EventKind::RunWaiting
                .decode(&serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "since": 1,
                }))
                .is_err()
        );
    }

    #[test]
    fn a_resumed_run_round_trips_with_its_reason_and_sentence() {
        let run = Id::new();
        let value = serde_json::json!({
            "run": run,
            "reason": "takeover_declined",
            "instruction": "The User cannot take over now; continue without them.",
        });
        let data = RunResumed {
            run,
            reason: RunResumeReason::TakeoverDeclined,
            instruction: "The User cannot take over now; continue without them.".to_owned(),
        };

        assert_eq!(
            EventKind::RunResumed.decode(&value).unwrap(),
            EventData::RunResumed(data.clone())
        );
        assert_eq!(serde_json::from_value::<RunResumed>(value).unwrap(), data);
        assert_eq!(EventKind::RunResumed.as_str(), "neha.run.resumed");
        assert_eq!(
            EventKind::RunResumed.class(),
            EventClass::Presentation,
            "the wait is live state; a reader that does not know the kind reads on"
        );
        assert_eq!(
            EventKind::RunResumed.as_str().parse::<EventKind>().unwrap(),
            EventKind::RunResumed
        );
        // The reason is one of the three a resume has, the sentence is
        // required, and it is bounded like every other string the record keeps.
        for reason in ["control", "takeover_declined", "takeover_accepted"] {
            assert!(
                EventKind::RunResumed
                    .decode(&serde_json::json!({
                        "run": run,
                        "reason": reason,
                        "instruction": "look again",
                    }))
                    .is_ok()
            );
        }
        assert!(
            EventKind::RunResumed
                .decode(&serde_json::json!({
                    "run": run,
                    "reason": "timeout",
                    "instruction": "look again",
                }))
                .is_err()
        );
        assert!(
            EventKind::RunResumed
                .decode(&serde_json::json!({"run": run, "reason": "control"}))
                .is_err()
        );
        assert!(
            EventKind::RunResumed
                .decode(&serde_json::json!({
                    "run": run,
                    "reason": "control",
                    "instruction": "x".repeat(MAX_RESUME_INSTRUCTION_BYTES + 1),
                }))
                .is_err()
        );
        // The resume is the run's own event: the Bot writes it acting for the
        // User, and a User's own event is not one.
        assert!(
            EventKind::RunResumed
                .validate_author(Author::Bot(Id::new()), Some(run))
                .is_ok()
        );
        assert!(
            EventKind::RunResumed
                .validate_author(Author::User(run), None)
                .is_err()
        );
    }

    #[test]
    fn a_step_keeps_the_calls_it_did_not_run() {
        let run = Id::new();
        let skipped = SkippedCall {
            call: "call-1".to_owned(),
            text: "the screen was handed to the User, so it did not run".to_owned(),
            index: Some(0),
        };
        let value = serde_json::json!({
            "run": run,
            "step": 1,
            "tool_calls": 1,
            "skipped": [{"call": "call-1", "text": skipped.text, "index": 0}],
        });
        assert_eq!(
            EventKind::RunStep.decode(&value).unwrap(),
            EventData::RunStep(RunStep {
                run,
                step: 1,
                usage: None,
                tool_calls: 1,
                skipped: vec![skipped],
            })
        );
        // A step written before a call could be skipped reads with none, and
        // a skip without a call or a text is refused.
        assert_eq!(
            EventKind::RunStep
                .decode(&serde_json::json!({"run": run, "step": 1, "tool_calls": 0}))
                .unwrap(),
            EventData::RunStep(RunStep {
                run,
                step: 1,
                usage: None,
                tool_calls: 0,
                skipped: Vec::new(),
            })
        );
        assert!(
            EventKind::RunStep
                .decode(&serde_json::json!({
                    "run": run,
                    "step": 1,
                    "tool_calls": 1,
                    "skipped": [{"call": "", "text": "x"}],
                }))
                .is_err()
        );
    }

    #[test]
    fn an_action_start_keeps_the_calls_already_skipped() {
        let run = Id::new();
        let action = Id::new();
        let skipped = SkippedCall {
            call: "call-1".to_owned(),
            text: "the screen was handed to the User, so it did not run".to_owned(),
            index: Some(0),
        };
        let value = serde_json::json!({
            "run": run,
            "step": 1,
            "action": action,
            "tool": "screenshot",
            "arguments": {},
            "skipped": [{"call": "call-1", "text": skipped.text, "index": 0}],
        });
        let EventData::ActionStarted(data) = EventKind::ActionStarted.decode(&value).unwrap()
        else {
            panic!("an action start decodes as one");
        };
        assert_eq!(data.skipped, vec![skipped]);
        // A start written before skips were checkpointed reads with none, and
        // a skip without a text is refused.
        let EventData::ActionStarted(older) = EventKind::ActionStarted
            .decode(&serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "screenshot",
                "arguments": {},
            }))
            .unwrap()
        else {
            panic!("an action start decodes as one");
        };
        assert!(older.skipped.is_empty());
        assert!(
            EventKind::ActionStarted
                .decode(&serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "screenshot",
                    "arguments": {},
                    "skipped": [{"call": "call-1", "text": ""}],
                }))
                .is_err()
        );
    }

    #[test]
    fn a_screen_control_event_names_who_held_the_screen() {
        let bot = Id::new();
        let controller = Id::new();
        let value = serde_json::json!({
            "session": "session-1",
            "bot": bot,
            "controller": controller,
            "action": "claimed",
        });
        let data = ScreenControl {
            session: "session-1".to_owned(),
            bot,
            controller,
            action: ScreenControlAction::Claimed,
        };

        assert_eq!(
            EventKind::ScreenControl.decode(&value).unwrap(),
            EventData::ScreenControl(data.clone())
        );
        assert_eq!(
            serde_json::from_value::<ScreenControl>(value.clone()).unwrap(),
            data
        );
        assert_eq!(EventKind::ScreenControl.as_str(), "neha.computer.control");
        assert_eq!(
            EventKind::ScreenControl.class(),
            EventClass::Presentation,
            "the live screens hold the control; a reader that does not know the kind skips it"
        );
        assert_eq!(
            EventKind::ScreenControl
                .as_str()
                .parse::<EventKind>()
                .unwrap(),
            EventKind::ScreenControl
        );

        // A move ends the control of the screen the Bot leaves, and an old
        // record still reads as the change it recorded.
        assert_eq!(
            EventKind::ScreenControl
                .decode(&serde_json::json!({
                    "session": "session-1",
                    "bot": bot,
                    "controller": controller,
                    "action": "moved",
                }))
                .unwrap(),
            EventData::ScreenControl(ScreenControl {
                action: ScreenControlAction::Moved,
                ..data.clone()
            })
        );
        assert_eq!(
            serde_json::from_value::<ScreenControl>(value.clone()).unwrap(),
            data,
            "a record written before the move action still reads"
        );
        // The action is one of the four a control change has.
        assert!(
            EventKind::ScreenControl
                .decode(&serde_json::json!({
                    "session": "session-1",
                    "bot": bot,
                    "controller": controller,
                    "action": "assumed",
                }))
                .is_err()
        );
        // The event carries no field the schema does not name.
        let mut unknown = value;
        unknown["keysym"] = serde_json::json!(97);
        assert!(EventKind::ScreenControl.decode(&unknown).is_err());
        // A Bot controls nothing: a control change is a User's event.
        assert!(
            EventKind::ScreenControl
                .validate_author(Author::Bot(bot), Some(controller))
                .is_err()
        );
        assert!(
            EventKind::ScreenControl
                .validate_author(Author::User(controller), None)
                .is_ok()
        );
    }

    #[test]
    fn a_plan_write_rejects_what_its_schema_forbids() {
        let value = |entries: serde_json::Value| {
            serde_json::json!({
                "run": Id::new(),
                "step": 1,
                "call": "call-1",
                "entries": entries,
            })
        };
        // An unknown state, an unknown field, or no title is refused.
        assert!(
            EventKind::RunPlanned
                .decode(&value(
                    serde_json::json!([{"title": "x", "state": "blocked"}])
                ))
                .is_err()
        );
        assert!(
            EventKind::RunPlanned
                .decode(&value(
                    serde_json::json!([{"title": "x", "state": "done", "id": "y"}])
                ))
                .is_err()
        );
        assert!(
            EventKind::RunPlanned
                .decode(&value(serde_json::json!([{"state": "done"}])))
                .is_err()
        );
        assert!(
            EventKind::RunPlanned
                .decode(&value(
                    serde_json::json!([{"title": "   ", "state": "done"}])
                ))
                .is_err(),
            "a title holds a line of work"
        );
        let long = "x".repeat(MAX_PLAN_TITLE_BYTES + 1);
        assert!(
            EventKind::RunPlanned
                .decode(&value(
                    serde_json::json!([{"title": long, "state": "done"}])
                ))
                .is_err()
        );
        let too_many: Vec<serde_json::Value> = (0..MAX_PLAN_ENTRIES + 1)
            .map(|index| serde_json::json!({"title": format!("line {index}"), "state": "pending"}))
            .collect();
        assert!(
            EventKind::RunPlanned
                .decode(&value(serde_json::Value::Array(too_many)))
                .is_err()
        );

        // A plan write names its call.
        let blank = serde_json::json!({
            "run": Id::new(),
            "step": 1,
            "call": "  ",
            "entries": [],
        });
        assert!(EventKind::RunPlanned.decode(&blank).is_err());
    }

    #[test]
    fn a_plan_write_is_the_bots_record_operation() {
        let bot = Id::new();
        let user = Id::new();
        assert!(
            EventKind::RunPlanned
                .validate_author(Author::Bot(bot), Some(user))
                .is_ok()
        );
        assert!(
            EventKind::RunPlanned
                .validate_author(Author::Bot(bot), None)
                .is_err(),
            "the acting User is named"
        );
        assert!(
            EventKind::RunPlanned
                .validate_author(Author::User(user), None)
                .is_err(),
            "a User does not write the Bot's plan"
        );
    }

    #[test]
    fn a_memory_answer_rejects_a_blank_call() {
        let value = serde_json::json!({
            "run": Id::new(),
            "step": 1,
            "call": "   ",
            "answer": "{}",
        });

        assert!(
            EventKind::MemoryAnswered.decode(&value).is_err(),
            "a blank call names no tool result"
        );
    }

    #[test]
    fn a_chat_compacted_round_trips() {
        let data = Compacted {
            chat: Id::new(),
            bot: Id::new(),
            up_to_seq: crate::seq::Seq::from_i64(7).unwrap(),
            summary: "The deploy notes live in eng/deploy.md.".to_owned(),
        };
        let value = serde_json::json!({
            "chat": data.chat,
            "bot": data.bot,
            "up_to_seq": data.up_to_seq,
            "summary": data.summary,
        });

        assert_eq!(
            EventKind::ChatCompacted.decode(&value).unwrap(),
            EventData::ChatCompacted(data.clone())
        );
        assert_eq!(
            serde_json::from_value::<Compacted>(value.clone()).unwrap(),
            data
        );

        let mut unknown = value;
        unknown["messages"] = serde_json::json!([]);
        assert!(
            EventKind::ChatCompacted.decode(&unknown).is_err(),
            "a compaction carries exactly its fields"
        );
    }

    #[test]
    fn a_compaction_takes_a_bot_author_and_its_acting_user() {
        let bot = Author::Bot(Id::new());
        let user = Author::User(Id::new());
        assert!(
            EventKind::ChatCompacted
                .validate_author(bot, Some(Id::new()))
                .is_ok()
        );
        assert!(EventKind::ChatCompacted.validate_author(bot, None).is_err());
        assert!(
            EventKind::ChatCompacted
                .validate_author(user, Some(Id::new()))
                .is_err()
        );
    }

    #[test]
    fn memory_events_take_their_authors() {
        let bot = Author::Bot(Id::new());
        let user = Author::User(Id::new());
        let acting = Id::new();

        // A write is the Bot's record operation, acting for a User.
        assert!(
            EventKind::MemoryAdded
                .validate_author(bot, Some(acting))
                .is_ok()
        );
        assert!(EventKind::MemoryAdded.validate_author(bot, None).is_err());
        assert!(
            EventKind::MemoryAdded
                .validate_author(user, Some(acting))
                .is_err()
        );
        // An answer is the Bot's record operation too, acting for a User.
        assert!(
            EventKind::MemoryAnswered
                .validate_author(bot, Some(acting))
                .is_ok()
        );
        assert!(
            EventKind::MemoryAnswered
                .validate_author(bot, None)
                .is_err()
        );
        assert!(
            EventKind::MemoryAnswered
                .validate_author(user, Some(acting))
                .is_err()
        );

        // A removal is the removing User's, or the Bot's when it removes a
        // note for that User.
        assert!(EventKind::MemoryRemoved.validate_author(user, None).is_ok());
        assert!(
            EventKind::MemoryRemoved
                .validate_author(user, Some(acting))
                .is_err(),
            "a User removal's acting User is the User"
        );
        let removing = Author::User(acting);
        assert!(
            EventKind::MemoryRemoved
                .validate_author(removing, Some(acting))
                .is_ok()
        );
        assert!(
            EventKind::MemoryRemoved
                .validate_author(bot, Some(acting))
                .is_ok()
        );
        assert!(EventKind::MemoryRemoved.validate_author(bot, None).is_err());
    }

    #[test]
    fn an_older_provider_event_keeps_its_legacy_thinking_levels() {
        use crate::surface::ThinkingLevel;

        let provider = Id::new();
        let model = Id::new();
        let models = serde_json::json!([{
            "id": model,
            "name": "legacy",
            "context_limit": 1000,
            "max_output": 100,
            "reads_images": false,
            "thinks": true,
            "thinking_levels": ["low", "high"],
        }]);

        // A Provider event written before a Model carried a mapping still
        // decodes; the level list is the only thinking information it has.
        let data = serde_json::json!({
            "provider": provider,
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9000/v1",
            "models": models.clone(),
        });
        let EventData::ProviderAdded(added) = EventKind::ProviderAdded.decode(&data).unwrap()
        else {
            panic!("the event decodes as ProviderAdded");
        };
        assert_eq!(added.models[0].thinking, None);
        assert_eq!(
            added.models[0].thinking_levels,
            vec![ThinkingLevel::Low, ThinkingLevel::High]
        );

        let data = serde_json::json!({
            "provider": provider,
            "models": models,
        });
        let EventData::ProviderModelsUpdated(updated) =
            EventKind::ProviderModelsUpdated.decode(&data).unwrap()
        else {
            panic!("the event decodes as ProviderModelsUpdated");
        };
        assert_eq!(updated.models[0].thinking, None);
        assert_eq!(
            updated.models[0].thinking_levels,
            vec![ThinkingLevel::Low, ThinkingLevel::High]
        );
    }
    fn vault_requested() -> VaultRequested {
        VaultRequested {
            request: Id::new(),
            run: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            step: 1,
            index: 0,
            call: "call-1-0".to_owned(),
            kind: VaultKind::Secret,
            name: "site-api-key".to_owned(),
            label: "Site API key".to_owned(),
            purpose: "Call the site's API".to_owned(),
            replace: None,
            expires_at: None,
        }
    }

    fn vault_saved() -> VaultSaved {
        VaultSaved {
            entry: Id::new(),
            owner: Id::new(),
            kind: VaultKind::Secret,
            name: "site-api-key".to_owned(),
            label: "Site API key".to_owned(),
            hint: "For the site's API".to_owned(),
            bots: VaultBots::All,
            request: None,
            replaced: None,
            sealed: Some(Id::new()),
        }
    }

    fn vault_updated() -> VaultUpdated {
        VaultUpdated {
            entry: Id::new(),
            owner: Id::new(),
            label: "Site API key".to_owned(),
            hint: "For the site's API".to_owned(),
            bots: VaultBots::All,
            value_replaced: false,
            sealed: None,
        }
    }

    #[test]
    fn vault_events_round_trip() {
        let mut requested = vault_requested();
        requested.replace = Some(Id::new());
        assert_eq!(
            EventKind::VaultRequested
                .decode(&serde_json::to_value(&requested).unwrap())
                .unwrap(),
            EventData::VaultRequested(requested.clone())
        );

        let bot = Id::new();
        let mut saved = vault_saved();
        saved.bots = VaultBots::Chosen(vec![bot]);
        saved.request = Some(Id::new());
        saved.replaced = Some(Id::new());
        assert_eq!(
            EventKind::VaultSaved
                .decode(&serde_json::to_value(&saved).unwrap())
                .unwrap(),
            EventData::VaultSaved(saved.clone())
        );
        // A Save names the sealed generation it activates; a record written
        // before generations existed names none and has no imported value.
        assert_eq!(
            serde_json::to_value(&saved).unwrap()["sealed"],
            serde_json::to_value(saved.sealed.unwrap()).unwrap()
        );
        let mut legacy = serde_json::to_value(&saved).unwrap();
        legacy.as_object_mut().unwrap().remove("sealed");
        let EventData::VaultSaved(legacy) = EventKind::VaultSaved.decode(&legacy).unwrap() else {
            panic!("a saved entry decodes to its data");
        };
        let mut expected = saved.clone();
        expected.sealed = None;
        assert_eq!(legacy, expected);
        // A Bot list is `all` or a list of ids, which the client reads the same
        // way the record spells it.
        assert_eq!(
            serde_json::to_value(VaultBots::All).unwrap(),
            serde_json::json!("all")
        );
        assert_eq!(
            serde_json::to_value(&saved.bots).unwrap(),
            serde_json::json!({"chosen": [bot]})
        );

        let answered = VaultAnswered {
            run: Id::new(),
            step: 2,
            call: "call-2-0".to_owned(),
            answer: "Saved the Vault entry \"site-api-key\".".to_owned(),
        };
        assert_eq!(
            EventKind::VaultAnswered
                .decode(&serde_json::to_value(&answered).unwrap())
                .unwrap(),
            EventData::VaultAnswered(answered.clone())
        );

        let declined = VaultDeclined {
            request: Id::new(),
            run: Id::new(),
            user: Id::new(),
        };
        assert_eq!(
            EventKind::VaultDeclined
                .decode(&serde_json::to_value(&declined).unwrap())
                .unwrap(),
            EventData::VaultDeclined(declined.clone())
        );

        let removed = VaultRemoved { entry: Id::new() };
        assert_eq!(
            EventKind::VaultRemoved
                .decode(&serde_json::to_value(&removed).unwrap())
                .unwrap(),
            EventData::VaultRemoved(removed.clone())
        );

        let used = VaultUsed {
            entry: Id::new(),
            bot: Id::new(),
            computer: Id::new(),
        };
        assert_eq!(
            EventKind::VaultUsed
                .decode(&serde_json::to_value(&used).unwrap())
                .unwrap(),
            EventData::VaultUsed(used.clone())
        );

        // A metadata edit names no bytes, so it names no generation and the
        // wire spells none.
        let mut updated = vault_updated();
        updated.bots = VaultBots::Chosen(vec![bot]);
        assert_eq!(
            EventKind::VaultUpdated
                .decode(&serde_json::to_value(&updated).unwrap())
                .unwrap(),
            EventData::VaultUpdated(updated.clone())
        );
        assert!(
            !serde_json::to_value(&updated)
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("sealed"),
            "a metadata edit names no generation"
        );

        // A replacement names the generation the record makes active.
        let mut replaced = vault_updated();
        replaced.bots = VaultBots::Chosen(vec![bot]);
        replaced.value_replaced = true;
        replaced.sealed = Some(Id::new());
        assert_eq!(
            EventKind::VaultUpdated
                .decode(&serde_json::to_value(&replaced).unwrap())
                .unwrap(),
            EventData::VaultUpdated(replaced.clone())
        );
        assert!(
            serde_json::to_value(&replaced)
                .unwrap()
                .get("sealed")
                .is_some(),
            "a replacement spells its generation"
        );
    }

    #[test]
    fn a_vault_event_carries_exactly_its_fields() {
        let events = [
            (
                EventKind::VaultRequested,
                serde_json::to_value(vault_requested()).unwrap(),
            ),
            (
                EventKind::VaultSaved,
                serde_json::to_value(vault_saved()).unwrap(),
            ),
            (
                EventKind::VaultAnswered,
                serde_json::json!({
                    "run": Id::new(),
                    "step": 1,
                    "call": "call-1-0",
                    "answer": "{}",
                }),
            ),
            (
                EventKind::VaultDeclined,
                serde_json::json!({"request": Id::new(), "run": Id::new(), "user": Id::new()}),
            ),
            (
                EventKind::VaultRemoved,
                serde_json::json!({"entry": Id::new()}),
            ),
            (
                EventKind::VaultUsed,
                serde_json::json!({
                    "entry": Id::new(),
                    "bot": Id::new(),
                    "computer": Id::new(),
                }),
            ),
            (
                EventKind::VaultUpdated,
                serde_json::to_value(vault_updated()).unwrap(),
            ),
        ];
        for (kind, mut value) in events {
            // The value is sealed in the Space's store: no Vault event may
            // carry it, and a field the record does not know is refused.
            value["value"] = serde_json::json!("sk-live-never-in-the-record");
            assert!(kind.decode(&value).is_err(), "{kind:?} carries its fields");
        }
    }

    #[test]
    fn a_vault_event_is_validated_where_it_decodes() {
        let requested = serde_json::to_value(vault_requested()).unwrap();
        for (field, refused) in [
            ("kind", serde_json::json!("login")),
            ("name", serde_json::json!("Site API key")),
            ("label", serde_json::json!("")),
            ("purpose", serde_json::json!("\n")),
            ("step", serde_json::json!(0)),
            ("call", serde_json::json!("   ")),
        ] {
            let mut value = requested.clone();
            value[field] = refused;
            assert!(
                EventKind::VaultRequested.decode(&value).is_err(),
                "{field} is checked"
            );
        }

        let saved = serde_json::to_value(vault_saved()).unwrap();
        for (field, refused) in [
            ("kind", serde_json::json!("card")),
            ("name", serde_json::json!("api_key")),
            ("label", serde_json::json!(" ")),
            ("hint", serde_json::json!("")),
            ("bots", serde_json::json!({"chosen": []})),
        ] {
            let mut value = saved.clone();
            value[field] = refused;
            assert!(
                EventKind::VaultSaved.decode(&value).is_err(),
                "{field} is checked"
            );
        }

        let answered = serde_json::json!({
            "run": Id::new(),
            "step": 1,
            "call": "   ",
            "answer": "{}",
        });
        assert!(EventKind::VaultAnswered.decode(&answered).is_err());

        let updated = serde_json::to_value(vault_updated()).unwrap();
        for (field, refused) in [
            ("label", serde_json::json!("")),
            ("hint", serde_json::json!("two\nlines")),
        ] {
            let mut value = updated.clone();
            value[field] = refused;
            assert!(
                EventKind::VaultUpdated.decode(&value).is_err(),
                "{field} is checked"
            );
        }
        let bot = Id::new();
        let mut duplicate = updated;
        duplicate["bots"] = serde_json::json!({"chosen": [bot, bot]});
        assert!(EventKind::VaultUpdated.decode(&duplicate).is_err());

        // A replacement names the generation it makes active, and a metadata
        // edit names no bytes, so neither may disagree with its flag.
        let metadata = serde_json::to_value(vault_updated()).unwrap();
        let mut replacement = metadata.clone();
        replacement["value_replaced"] = serde_json::json!(true);
        assert!(
            EventKind::VaultUpdated.decode(&replacement).is_err(),
            "a replacement names its sealed generation"
        );
        let mut named = metadata;
        named["sealed"] = serde_json::json!(Id::new());
        assert!(
            EventKind::VaultUpdated.decode(&named).is_err(),
            "a metadata edit names no sealed generation"
        );
    }

    #[test]
    fn vault_events_take_their_authors() {
        let bot = Author::Bot(Id::new());
        let user = Author::User(Id::new());
        let acting = Id::new();

        // A request, an answer, and a use are the Bot's record operations,
        // acting for a User.
        for kind in [
            EventKind::VaultRequested,
            EventKind::VaultAnswered,
            EventKind::VaultUsed,
        ] {
            assert!(kind.validate_author(bot, Some(acting)).is_ok(), "{kind:?}");
            assert!(kind.validate_author(bot, None).is_err(), "{kind:?}");
            assert!(
                kind.validate_author(user, Some(acting)).is_err(),
                "{kind:?}"
            );
        }
        // Saving and declining are the acting User's answers.
        for kind in [EventKind::VaultSaved, EventKind::VaultDeclined] {
            assert!(kind.validate_author(user, Some(acting)).is_ok(), "{kind:?}");
            assert!(kind.validate_author(user, None).is_err(), "{kind:?}");
            assert!(kind.validate_author(bot, Some(acting)).is_err(), "{kind:?}");
        }

        // A removal is the removing User's, or the Bot's when it removes one
        // for that User.
        assert!(EventKind::VaultRemoved.validate_author(user, None).is_ok());
        let removing = Author::User(acting);
        assert!(
            EventKind::VaultRemoved
                .validate_author(removing, Some(acting))
                .is_ok()
        );
        assert!(
            EventKind::VaultRemoved
                .validate_author(user, Some(acting))
                .is_err(),
            "a User removal's acting User is the User"
        );
        assert!(
            EventKind::VaultRemoved
                .validate_author(bot, Some(acting))
                .is_ok()
        );
        assert!(EventKind::VaultRemoved.validate_author(bot, None).is_err());

        // An update is the User's own change to an entry they own.
        assert!(EventKind::VaultUpdated.validate_author(user, None).is_ok());
        let updating = Author::User(acting);
        assert!(
            EventKind::VaultUpdated
                .validate_author(updating, Some(acting))
                .is_ok()
        );
        assert!(
            EventKind::VaultUpdated
                .validate_author(user, Some(acting))
                .is_err(),
            "an update's acting User is the User"
        );
        assert!(
            EventKind::VaultUpdated
                .validate_author(bot, Some(acting))
                .is_err()
        );
        assert!(EventKind::VaultUpdated.validate_author(bot, None).is_err());
    }

    #[test]
    fn question_input_enforces_its_character_and_option_bounds() {
        let valid = QuestionInput {
            text: "Which environment?".to_owned(),
            options: Some(vec!["Staging".to_owned(), "Production".to_owned()]),
            detail: Some("Pick the one this run should change.".to_owned()),
        };
        assert!(valid.validate().is_ok());
        for invalid in [
            QuestionInput {
                text: String::new(),
                options: None,
                detail: None,
            },
            QuestionInput {
                text: "x".repeat(2001),
                options: None,
                detail: None,
            },
            QuestionInput {
                text: "Pick one".to_owned(),
                options: Some(vec!["only one".to_owned()]),
                detail: None,
            },
            QuestionInput {
                text: "Pick one".to_owned(),
                options: Some((0..7).map(|_| "option".to_owned()).collect()),
                detail: None,
            },
            QuestionInput {
                text: "Pick one".to_owned(),
                options: Some(vec!["x".repeat(81), "ok".to_owned()]),
                detail: None,
            },
            QuestionInput {
                text: "Pick one".to_owned(),
                options: None,
                detail: Some("x".repeat(4001)),
            },
        ] {
            assert!(invalid.validate().is_err());
        }
        let boundary = QuestionInput {
            text: "x".repeat(2000),
            options: Some(vec!["x".repeat(80); 6]),
            detail: Some("x".repeat(4000)),
        };
        assert!(boundary.validate().is_ok());
    }

    #[test]
    fn question_events_round_trip_and_take_their_authors() {
        let requested = QuestionRequested {
            question: Id::new(),
            message: Id::new(),
            run: Id::new(),
            chat: Id::new(),
            bot: Id::new(),
            acting: Id::new(),
            step: 1,
            index: 0,
            call: "call-1-0".to_owned(),
            input: QuestionInput {
                text: "Continue?".to_owned(),
                options: Some(vec!["Yes".to_owned(), "No".to_owned()]),
                detail: None,
            },
            expires_at: Some(Timestamp::from_microseconds(1_764_112_704_123_456).unwrap()),
        };
        let value = serde_json::to_value(&requested).unwrap();
        assert_eq!(
            EventKind::QuestionRequested.decode(&value).unwrap(),
            EventData::QuestionRequested(requested.clone())
        );
        let decided = QuestionDecided {
            question: requested.question,
            run: requested.run,
            user: requested.acting,
            message: Some(Id::new()),
            decision: QuestionDecision::Answered {
                text: "Yes".to_owned(),
                option: Some(0),
            },
        };
        assert_eq!(
            EventKind::QuestionDecided
                .decode(&serde_json::to_value(&decided).unwrap())
                .unwrap(),
            EventData::QuestionDecided(decided)
        );
        assert!(
            serde_json::from_value::<QuestionDecision>(serde_json::json!({
                "kind": "answered",
                "text": "Yes",
                "extra": true,
            }))
            .is_err()
        );
        let bot = Author::Bot(requested.bot);
        let user = Author::User(requested.acting);
        for kind in [EventKind::QuestionRequested, EventKind::QuestionExpired] {
            assert!(kind.validate_author(bot, Some(requested.acting)).is_ok());
            assert!(kind.validate_author(bot, None).is_err());
            assert!(kind.validate_author(user, Some(requested.acting)).is_err());
        }
        assert!(
            EventKind::QuestionDecided
                .validate_author(user, Some(requested.acting))
                .is_ok()
        );
        assert!(
            EventKind::QuestionDecided
                .validate_author(bot, Some(requested.acting))
                .is_err()
        );
        for kind in [
            EventKind::QuestionRequested,
            EventKind::QuestionDecided,
            EventKind::QuestionExpired,
        ] {
            assert_eq!(kind.class(), EventClass::Presentation);
            assert_eq!(
                crate::surface::event_capability(kind),
                Some(crate::surface::QUESTION_CAPABILITY)
            );
        }
    }
}

/// Where a run is: waiting, working, or how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// The run waits for its Bot to finish the work before it.
    Queued,
    /// The run is still working.
    Running,
    /// The run waits for the acting User: to allow or deny an action, to answer
    /// a Question or credential request, to hold the screen, or to answer a
    /// takeover request.
    Waiting,
    /// The run produced a reply.
    Succeeded,
    /// The run failed.
    Failed,
    /// The acting User stopped the run, so it did no more work.
    Cancelled,
}

/// The data each event kind carries.
#[derive(Clone, Debug, PartialEq)]
pub enum EventData {
    /// A User joined the Space.
    UserJoined(UserJoined),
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
    /// A Group's aggregate state changed.
    GroupStateChanged(GroupStateChanged),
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
    /// A User changed a notification mute.
    NotificationMuted(NotificationMuted),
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
            Self::GroupStateChanged => EventData::GroupStateChanged(decode(data)?),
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
            Self::McpServerAdded => {
                let data: McpServerAdded = decode(data)?;
                data.validate()?;
                EventData::McpServerAdded(data)
            }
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
            Self::NotificationMuted => EventData::NotificationMuted(decode(data)?),
        };

        Ok(decoded)
    }

    /// Checks that the author and acting User fit the kind.
    pub fn validate_author(self, author: Author, acting: Option<Id>) -> Result<(), EventDataError> {
        match self {
            Self::UserJoined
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
            Self::NotificationMuted => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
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
            Self::PageRenamed | Self::PageAccessChanged | Self::PageDeleted => {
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
        }

        Ok(())
    }
}

fn decode<T: serde::de::DeserializeOwned>(data: &serde_json::Value) -> Result<T, EventDataError> {
    serde_json::from_value(data.clone()).map_err(|error| EventDataError::Data(error.to_string()))
}

/// Decodes `neha.approval.requested`.
///
/// The cautions list replaced `undoable` in schema version 12, and
/// `ApprovalRequestedWire` reads both keys. A wire shape cannot tell a null key
/// from an absent one, so the vocabulary is checked on the raw object first:
/// a record that names both keys is not a record either vocabulary wrote. A
/// lone null names no caution, which is the answer the old reader gave.
fn decode_approval_requested(
    data: &serde_json::Value,
) -> Result<ApprovalRequested, EventDataError> {
    if let Some(object) = data.as_object() {
        let named: Vec<&str> = ["cautions", "undoable"]
            .into_iter()
            .filter(|key| object.contains_key(*key))
            .collect();
        if named.len() > 1 {
            return Err(EventDataError::Data(
                "an approval record names both cautions and undoable, not one vocabulary"
                    .to_owned(),
            ));
        }
    }
    decode(data)
}

impl EventDraft {
    /// Checks the kind, version, author, and data before the record holds it.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.version != self.kind.supported_version() {
            return Err(EventDataError::Version(self.version));
        }
        self.kind.validate_author(self.author, self.acting)?;
        self.kind.decode(&self.data)?;
        if self.kind == EventKind::NotificationMuted {
            let data: NotificationMuted = decode(&self.data)?;
            if self.author != Author::User(data.user) {
                return Err(EventDataError::Author);
            }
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

/// A User or Bot member of a Group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupMemberRef {
    /// A User member.
    User { id: Id },
    /// A Bot member.
    Bot { id: Id },
}

impl GroupMemberRef {
    /// Returns the member id whichever kind it names.
    #[must_use]
    pub const fn id(self) -> Id {
        match self {
            Self::User { id } | Self::Bot { id } => id,
        }
    }
}

/// The data of `neha.group.created`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupCreated {
    /// The Group identifier.
    pub group: Id,
    /// The User who owns the Group.
    pub owner: Id,
    /// The Group's name.
    pub name: String,
}

/// The data of `neha.group.member_added`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupMemberAdded {
    /// The Group.
    pub group: Id,
    /// The User or Bot that joined.
    pub member: GroupMemberRef,
    /// The User who added the member.
    pub added_by: Id,
}

/// The data of `neha.group.member_removed`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupMemberRemoved {
    /// The Group.
    pub group: Id,
    /// The User or Bot that left.
    pub member: GroupMemberRef,
    /// The User who removed the member.
    pub removed_by: Id,
}

/// The data of `neha.group.deleted`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupDeleted {
    /// The deleted Group.
    pub group: Id,
    /// The Group Owner who deleted it.
    pub deleted_by: Id,
    /// The User members who could read it before deletion.
    pub members: Vec<Id>,
}

/// The data of the wire-only `neha.group.state_changed` projection.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupStateChanged {
    /// The Group whose aggregate state changed.
    pub group: Id,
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
            && (!(1..=4).contains(&handoff.hop)
                || handoff.path.len() != usize::from(handoff.hop) + 1)
        {
            return Err(EventDataError::Data(
                "a handoff has one to four hops and names every Bot on its path".to_owned(),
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

/// The kind of Card that opens a Page.
pub const PAGE_CARD_KIND: &str = "page";

/// The kind of Card that asks the acting User a Question.
pub const QUESTION_CARD_KIND: &str = "question";

/// The Page and version a `page` Card names in its input.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageCardReference {
    /// The Page.
    pub page: Id,
    /// The version the Message showed.
    pub version: u32,
}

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

/// The largest title a Page may carry.
pub const MAX_PAGE_TITLE_BYTES: usize = 200;

/// The largest HTML document a Page version may carry.
pub const MAX_PAGE_BYTES: u64 = 2 * 1024 * 1024;

/// The most people one Page may be shared with.
pub const MAX_PAGE_PEOPLE: usize = 100;

/// The media type of every Page version.
pub const PAGE_MEDIA_TYPE: &str = "text/html";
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

/// A Page does not fit the bounds a Space accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PageError {
    /// The title is empty, too long, or has a control character.
    #[error("a Page title must be 1 to 200 bytes with no control characters")]
    Title,
    /// The version is not a positive number.
    #[error("a Page version must be positive")]
    Version,
    /// The document is empty or over the largest Page a Space accepts.
    #[error("a Page must be between 1 byte and 2 MiB")]
    Size,
    /// The media type is not the HTML Page type.
    #[error("a Page version must be text/html")]
    MediaType,
    /// The digest is not a lowercase hex SHA-256.
    #[error("a Page's sha256 must be 64 lowercase hexadecimal digits")]
    Digest,
    /// The people named do not make a usable sharing list.
    #[error("a Page may be shared with 1 to 100 distinct people")]
    People,
}

impl From<PageError> for EventDataError {
    fn from(error: PageError) -> Self {
        Self::Data(error.to_string())
    }
}

/// Checks a Page title before a Space keeps it.
pub fn check_page_title(title: &str) -> Result<(), PageError> {
    if title.trim().is_empty()
        || title.len() > MAX_PAGE_TITLE_BYTES
        || title.chars().any(char::is_control)
    {
        return Err(PageError::Title);
    }

    Ok(())
}

/// Who may read a Page, besides its owner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PageAccess {
    /// Only the owner may read it.
    #[default]
    OwnerOnly,
    /// The owner and the named Users may read it.
    People {
        /// The Users the owner named.
        users: Vec<Id>,
    },
    /// Every member of the Space may read it.
    Space,
}

impl PageAccess {
    /// Whether this access lets one account read the Page.
    #[must_use]
    pub fn allows(&self, owner: Id, account: Id) -> bool {
        if owner == account {
            return true;
        }
        match self {
            Self::OwnerOnly => false,
            Self::People { users } => users.contains(&account),
            Self::Space => true,
        }
    }

    /// Checks the bounds of a sharing list.
    pub fn validate(&self) -> Result<(), PageError> {
        let Self::People { users } = self else {
            return Ok(());
        };
        if users.is_empty() || users.len() > MAX_PAGE_PEOPLE {
            return Err(PageError::People);
        }
        let mut unique = std::collections::HashSet::with_capacity(users.len());
        if users.iter().any(|person| !unique.insert(*person)) {
            return Err(PageError::People);
        }

        Ok(())
    }
}

/// The data of `neha.page.created`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageCreated {
    /// The Page identifier.
    pub page: Id,
    /// The User who owns it and controls its sharing.
    pub owner: Id,
    /// The Bot that authored it.
    pub bot: Id,
    /// The Chat it came from.
    pub source_chat: Id,
    /// Its initial title.
    pub title: String,
}

impl PageCreated {
    /// Checks the fields a Page's creation carries.
    pub fn validate(&self) -> Result<(), PageError> {
        check_page_title(&self.title)
    }
}

/// The data of `neha.page.saved`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageSaved {
    /// The Page identifier.
    pub page: Id,
    /// The content version this save appends.
    pub version: u32,
    /// The lowercase hex SHA-256 of the HTML.
    pub sha256: String,
    /// The HTML size in bytes.
    pub size: u64,
    /// Its media type, which is `text/html`.
    pub media_type: String,
}

impl PageSaved {
    /// Checks the fields every Page version carries.
    pub fn validate(&self) -> Result<(), PageError> {
        if self.version == 0 {
            return Err(PageError::Version);
        }
        if self.size == 0 || self.size > MAX_PAGE_BYTES {
            return Err(PageError::Size);
        }
        if self.media_type != PAGE_MEDIA_TYPE {
            return Err(PageError::MediaType);
        }
        if !is_sha256(&self.sha256) {
            return Err(PageError::Digest);
        }

        Ok(())
    }
}

/// The data of `neha.page.renamed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageRenamed {
    /// The Page.
    pub page: Id,
    /// Its new title.
    pub title: String,
}

impl PageRenamed {
    /// Checks the title a rename writes.
    pub fn validate(&self) -> Result<(), PageError> {
        check_page_title(&self.title)
    }
}

/// The data of `neha.page.access.changed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageAccessChanged {
    /// The Page.
    pub page: Id,
    /// The access the Page had before this change.
    pub previous: PageAccess,
    /// The access it has now.
    pub access: PageAccess,
}

impl PageAccessChanged {
    /// Checks the bounds of a Page's access list.
    pub fn validate(&self) -> Result<(), PageError> {
        self.previous.validate()?;
        self.access.validate()
    }
}

/// The data of `neha.page.deleted`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PageDeleted {
    /// The Page.
    pub page: Id,
    /// The access the Page had when it was deleted.
    pub access: PageAccess,
}

impl PageDeleted {
    /// Checks the sharing list a deletion carries.
    pub fn validate(&self) -> Result<(), PageError> {
        self.access.validate()
    }
}

/// The data of `neha.run.queued`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunQueued {
    /// The run.
    pub run: Id,
    /// The Chat it works in.
    pub chat: Id,
    /// The Bot that works it.
    pub bot: Id,
    /// The command that queued it.
    pub command: Id,
    /// The Message that started it.
    pub message: Id,
    /// Whether this Run's completion settles the command that queued it.
    #[serde(default = "default_true")]
    pub settles_command: bool,
    /// Whether an empty final reply is a silent success.
    #[serde(default)]
    pub allow_silent: bool,
}

/// The default for record fields written before command snapshots existed.
const fn default_true() -> bool {
    true
}

/// The data of `neha.run.started`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunStarted {
    /// The run.
    pub run: Id,
    /// The Chat.
    pub chat: Id,
    /// The Bot.
    pub bot: Id,
    /// The command that started it.
    pub command: Id,
    /// The Message that started it.
    pub message: Id,
}

/// How a Bot's action ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ActionStatus {
    /// The action did what it was asked.
    Succeeded,
    /// The action returned an error.
    Failed,
    /// The action ran past its time limit and was killed.
    TimedOut,
    /// The action's result never returned.
    Unknown,
}

/// One tool call a step did not run, and the text the Model read in place of
/// its result.
///
/// A run that resumes after a User held its screen does not run the Computer
/// calls the reply made before the handoff: the screen changed under them, so
/// the Bot observes it again before it acts. The step still completes, and
/// this record keeps what the Model was told, so a replay reads the same
/// conversation without inventing an action that never ran.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SkippedCall {
    /// The identifier the call's tool result answers under.
    pub call: String,
    /// What the Model reads in place of the result.
    pub text: String,
    /// The call's position among the step's calls, from zero.
    ///
    /// A replay reads a skip at its position, so two Model-supplied calls that
    /// share an identifier stay distinguishable. A record written before skips
    /// named positions has none, and a replay falls back to the identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
}

impl SkippedCall {
    /// Returns whether this skip answers the call at one position.
    ///
    /// The position is the record's own ordinal, never a call identifier the
    /// Model chose: duplicate identifiers must not let one skip stand in for
    /// another call. A record written before skips named positions matches by
    /// identifier.
    #[must_use]
    pub fn answers(&self, index: u32, call: &str) -> bool {
        match self.index {
            Some(position) => position == index,
            None => self.call == call,
        }
    }
}

/// The data of `neha.run.step`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunStep {
    /// The run.
    pub run: Id,
    /// The step number, starting at one.
    pub step: u32,
    /// The usage the Model reported.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// How many tool calls the step requested.
    pub tool_calls: u32,
    /// The calls the step did not run; see [`SkippedCall`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCall>,
}

impl RunStep {
    /// Checks the parts of a step that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_skips(&self.skipped)?;

        Ok(())
    }
}

/// Checks the calls one step recorded as skipped before this point.
fn validate_skips(skipped: &[SkippedCall]) -> Result<(), EventDataError> {
    for skipped in skipped {
        if skipped.call.trim().is_empty() {
            return Err(EventDataError::Data(
                "a skipped call names its call".to_owned(),
            ));
        }
        if skipped.text.trim().is_empty() {
            return Err(EventDataError::Data(
                "a skipped call says what the Model reads".to_owned(),
            ));
        }
    }

    Ok(())
}

/// The data of `neha.action.started`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ActionStarted {
    /// The run.
    pub run: Id,
    /// The step.
    pub step: u32,
    /// The action.
    pub action: Id,
    /// The tool's name.
    pub tool: String,
    /// The tool's arguments. A refused call keeps them malformed, so the value
    /// is not always an object.
    #[serde(default)]
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// The MCP server the action called, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The skill the action runs, when it is a `run_skill_script` action.
    ///
    /// This is the identity the Space dispatched, resolved before the action
    /// started: it is absent for a call that never runs, and a record written
    /// before it existed has none either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// The digest of the script's bytes the action ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_sha256: Option<String>,
    /// The calls of the step already recorded as skipped before this action
    /// started.
    ///
    /// A step that skips a call before it runs a later call records the skips
    /// here, so a restart between the later call and the step's completion
    /// still reads every call's result at its position. The list is everything
    /// skipped so far; the step's own record replaces it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCall>,
    /// The observation the reply that asked this action was decided from: the
    /// handoff generation of the run's last picture when its Model request
    /// began.
    ///
    /// It is carried here so a restart replays the same staleness refusal. A
    /// screenshot the reply itself took does not move it, and a record written
    /// before the field existed has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
}

impl ActionStarted {
    /// Checks the parts of a start that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_skips(&self.skipped)
    }
}

/// The data of `neha.action.finished`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ActionFinished {
    /// The run.
    pub run: Id,
    /// The step.
    pub step: u32,
    /// The action.
    pub action: Id,
    /// The tool's name: the server's original name when it belongs to one.
    pub tool: String,
    /// The MCP server the action called, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// How it ended.
    pub status: ActionStatus,
    /// The text the Model reads.
    pub output: String,
    /// Whether the output dropped bytes.
    #[serde(default)]
    pub truncated: bool,
    /// How many bytes the output dropped.
    #[serde(default)]
    pub omitted_bytes: u64,
    /// The failure, when it failed.
    #[serde(default)]
    pub error: Option<String>,
    /// The SHA-256 of the picture the action made, when it made one.
    ///
    /// The picture's bytes live in the Space's Blob store under this digest.
    /// A record written before an action could make a picture has none.
    #[serde(default)]
    pub image: Option<String>,
    /// Whether the run still owes a fresh screenshot after this action.
    ///
    /// The Space sets this when dispatch refuses a screen input whose screen
    /// changed hands: asking the Model again is not a look at the screen, so
    /// every later screen input of the run waits until a successful built-in
    /// screenshot and a new decision bind it. A record written before the
    /// field existed never owes one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub observation_required: bool,
}

/// The data of `neha.run.context`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunContext {
    /// The run.
    pub run: Id,
    /// The directory it works in.
    pub working_dir: String,
    /// Whether the User named that directory for this run, which makes it a
    /// write root for this run alone.
    ///
    /// Absent in a record written before the marker existed: such a run cannot
    /// be restored, because starting it here would widen the old record into a
    /// write root the record never authorized.
    #[serde(default)]
    pub writable: bool,
}

/// The data of `neha.run.access`.
///
/// The Space writes it with `neha.run.started`: the access the Bot's owner had
/// granted when the run began is the access every action of that run carries,
/// and a later change to the Bot applies to the next run.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunAccess {
    /// The run.
    pub run: Id,
    /// Whether full access was on when the run started.
    pub full_access: bool,
    /// The folders the owner had granted when the run started.
    pub grants: Vec<String>,
    /// Whether the run's directory was recorded as a write root for it.
    ///
    /// Absent in a record written before the marker existed: a run with a
    /// directory and no marker cannot be restored. A run with no directory
    /// never needs it.
    #[serde(default)]
    pub cwd_writable: bool,
}

/// The data of `neha.run.finished`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunFinished {
    /// The run.
    pub run: Id,
    /// How it ended.
    pub status: RunStatus,
    /// The Bot's reply Message.
    #[serde(default)]
    pub reply: Option<Id>,
    /// The usage the Model reported.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// The failure.
    #[serde(default)]
    pub error: Option<String>,
}

/// One tool call the Model asked for in one step.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RecordedCall {
    /// The tool-call identifier the provider expects in the result.
    pub call: String,
    /// The tool's name: the server's original name when it belongs to one.
    pub tool: String,
    /// The MCP server the call names, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The name the Model used for this call, when the record names the tool
    /// by its server and original name.
    ///
    /// The loop's history and a replay read the name the Model saw, so a
    /// record whose server no longer offers the tool still resumes with the
    /// same conversation. An older record has none, and the Space forms the
    /// name it would have offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    /// The arguments the tool runs with; a refused call keeps them malformed.
    #[ts(type = "unknown")]
    pub arguments: serde_json::Value,
    /// Why the loop refused the call before anything ran; `None` when it can run.
    #[serde(default)]
    pub refused: Option<String>,
}

/// The data of `neha.run.reply`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunReply {
    /// The run.
    pub run: Id,
    /// The step number, starting at one.
    pub step: u32,
    /// What the Model said, when it said anything.
    #[serde(default)]
    pub content: Option<String>,
    /// The calls the step asked to run.
    pub calls: Vec<RecordedCall>,
    /// The usage the Model reported for the reply.
    #[serde(default)]
    pub usage: Option<Usage>,
    /// The observation the Model decided from: the handoff generation of the
    /// run's last picture when this reply's request began.
    ///
    /// Every screen-input action of the reply is judged against it, so a
    /// screenshot the same reply takes does not count as the look the decision
    /// was made from. Absent when the run had no picture, and in a record
    /// written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
}

/// The largest number of entries one plan holds.
pub const MAX_PLAN_ENTRIES: usize = 32;

/// The largest title one plan entry holds, in UTF-8 bytes.
pub const MAX_PLAN_TITLE_BYTES: usize = 200;

/// The state of one plan entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum PlanState {
    /// The line has not started.
    Pending,
    /// The line is being worked on.
    Doing,
    /// The line is finished.
    Done,
}

/// One entry of a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PlanEntry {
    /// The line's title, as the Bot wrote it.
    pub title: String,
    /// Its state.
    pub state: PlanState,
}

impl PlanEntry {
    /// Checks the parts of one entry that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.title.trim().is_empty() {
            return Err(EventDataError::Data(
                "a plan entry needs a title".to_owned(),
            ));
        }
        if self.title.len() > MAX_PLAN_TITLE_BYTES {
            return Err(EventDataError::Data(format!(
                "a plan entry's title is larger than {MAX_PLAN_TITLE_BYTES} bytes"
            )));
        }

        Ok(())
    }
}

/// The data of `neha.run.planned`.
///
/// A Bot replaced the whole plan of one run. The entries are the list as the
/// call wrote it, so each event replays the list instead of a change to it,
/// and the projection keeps the newest event of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunPlanned {
    /// The run.
    pub run: Id,
    /// The step the call belongs to.
    pub step: u32,
    /// The call's identifier, the one its tool result answers under.
    pub call: String,
    /// The whole list; an empty list clears the plan.
    pub entries: Vec<PlanEntry>,
}

impl RunPlanned {
    /// Checks the parts of one plan write that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.call.trim().is_empty() {
            return Err(EventDataError::Data(
                "a plan write names its call".to_owned(),
            ));
        }
        if self.entries.len() > MAX_PLAN_ENTRIES {
            return Err(EventDataError::Data(format!(
                "a plan holds at most {MAX_PLAN_ENTRIES} entries"
            )));
        }
        for entry in &self.entries {
            entry.validate()?;
        }

        Ok(())
    }
}

/// How a screen's control changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ScreenControlAction {
    /// A User took the keyboard and mouse.
    Claimed,
    /// A User gave them back.
    Released,
    /// The User did not come back inside the grace, so the screen returned to
    /// its Bots.
    Expired,
    /// The Bot moved to another Computer, which ended the control of the
    /// screen it left.
    Moved,
}

/// The data of `neha.computer.control`.
///
/// The record keeps who held a screen and why they stopped: the Space is the
/// authority while the screen is watched, and this event is what a reader
/// replays to know who was there. It records no key or click.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ScreenControl {
    /// The screen session the viewer held, as the Space named it.
    pub session: String,
    /// The Bot whose screen it was.
    pub bot: Id,
    /// The User whose keyboard and mouse it was.
    pub controller: Id,
    /// How the control changed.
    pub action: ScreenControlAction,
}

/// Why a run stood aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunWaitReason {
    /// A User holds the screen's keyboard and mouse.
    Control,
    /// The Bot asked the User to take control.
    Takeover,
}

/// What the acting User answered a takeover request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum TakeoverAnswer {
    /// The User takes the screen; the run waits for it to be given back.
    TakeControl,
    /// The User cannot take over; the run continues without them.
    NotNow,
}

/// The largest takeover request text, in UTF-8 bytes.
pub const MAX_TAKEOVER_TEXT_BYTES: usize = 1000;

/// The data of `neha.run.waiting`.
///
/// A run stands aside between two actions: its screen is held by a User, or
/// it asked the User to take control. The event names the run's current wait,
/// and an answer records what the User said about it. No action is recorded by
/// this event, so a resumed run continues from the record's last action.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunWaiting {
    /// The run that stands aside.
    pub run: Id,
    /// Why it stands aside.
    pub reason: RunWaitReason,
    /// For a takeover request: what the User should do, in one sentence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// What the acting User answered, when they answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<TakeoverAnswer>,
    /// For a takeover request: its identity, which an answer names.
    ///
    /// A request keeps one identity until it is answered. A record written
    /// before requests had one has none, and its wait is answered by the run
    /// alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Id>,
    /// The calls of the step already recorded as skipped before this wait.
    ///
    /// A step that waits after skipping a call records the skips here, so the
    /// resume reads every call's result at its position.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCall>,
    /// The observation the waiting reply was decided from: the handoff
    /// generation of the run's last picture when its Model request began.
    ///
    /// The wait is where a run parks that reply, so its resume rechecks the
    /// screen against the same binding. A wait a User's answer records, and a
    /// record written before the field existed, carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
}

impl RunWaiting {
    /// Checks the parts of a wait that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        match self.reason {
            RunWaitReason::Control => {
                if self.text.is_some() {
                    return Err(EventDataError::Data(
                        "a wait for control carries no request text".to_owned(),
                    ));
                }
                if self.answer == Some(TakeoverAnswer::NotNow) {
                    return Err(EventDataError::Data(
                        "only a takeover request is answered Not now".to_owned(),
                    ));
                }
            }
            RunWaitReason::Takeover => {
                let Some(text) = &self.text else {
                    return Err(EventDataError::Data(
                        "a takeover request says what the User should do".to_owned(),
                    ));
                };
                if text.trim().is_empty() {
                    return Err(EventDataError::Data(
                        "a takeover request needs what the User should do".to_owned(),
                    ));
                }
                if text.len() > MAX_TAKEOVER_TEXT_BYTES {
                    return Err(EventDataError::Data(format!(
                        "a takeover request is larger than {MAX_TAKEOVER_TEXT_BYTES} bytes"
                    )));
                }
            }
        }
        validate_skips(&self.skipped)
    }
}

/// Why a run that stood aside resumed its work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunResumeReason {
    /// A User gave a screen back, or the Space restarted with no one holding it.
    Control,
    /// The acting User answered the takeover request Not now.
    TakeoverDeclined,
    /// The User who accepted a takeover request gave that screen back.
    TakeoverAccepted,
}

/// The largest sentence a resumed run reads on its first request.
pub const MAX_RESUME_INSTRUCTION_BYTES: usize = 2000;

/// The data of `neha.run.resumed`.
///
/// A run that stood aside is marked ready to continue, and the event keeps the
/// sentence its first request reads: the User is done with the screen and it
/// looks again, or the User could not take over. A record without the event
/// keeps the wait, so a restart knows which runs still wait for a User.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RunResumed {
    /// The run.
    pub run: Id,
    /// Why the wait ended.
    pub reason: RunResumeReason,
    /// The sentence the run's first request reads.
    pub instruction: String,
}

impl RunResumed {
    /// Checks the parts of a resume that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.instruction.trim().is_empty() {
            return Err(EventDataError::Data(
                "a resumed run reads one sentence".to_owned(),
            ));
        }
        if self.instruction.len() > MAX_RESUME_INSTRUCTION_BYTES {
            return Err(EventDataError::Data(format!(
                "a resume sentence is larger than {MAX_RESUME_INSTRUCTION_BYTES} bytes"
            )));
        }

        Ok(())
    }
}

/// Why a run asks its acting User for an approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ApprovalReason {
    /// The first use of a Local Computer by this Bot for this User.
    FirstUseLocal,
    /// The first use of a screen by this Bot for this User.
    FirstScreenUse,
    /// A lasting rule asks first.
    Rule,
    /// The action writes outside the folders the owner granted.
    Grant,
    /// The first run of a skill's script by this Bot for this User.
    FirstScriptRun,
    /// The first call of an MCP server's tool by this Bot for this User.
    FirstMcpCall,
}

/// A caution the User reads before allowing an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum Caution {
    /// The action cannot be undone.
    NotUndoable,
    /// The action changes sign-in or security settings.
    ChangesSecurity,
    /// The action shares data outside this Chat.
    SharesData,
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

/// What an "Always allow" would cover.
///
/// The Space names the range from the rule it would write; the reader words it
/// in its own language, so the range is data rather than a sentence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ApprovalScope {
    /// Shell commands that start with one word.
    Shell {
        /// The first word of the command.
        prefix: String,
    },
    /// Files under one directory.
    Files {
        /// The directory, as the Space recorded it.
        path: String,
    },
    /// Files in the Workspace root.
    Root {},
    /// Every action of one built-in tool.
    Tool {
        /// The tool's name.
        tool: String,
    },
    /// One script of one skill.
    Script {
        /// The skill's name.
        skill: String,
        /// The script's file name.
        script: String,
    },
    /// One tool of one MCP server.
    Server {
        /// The server's name.
        server: String,
    },
    /// Every action on one Bot's screen.
    Screen {},
    /// The folder a grant answer writes in.
    Grant {
        /// The folder, as the Space recorded it.
        folder: String,
    },
    /// A range a record written before schema version 12 stated as a sentence
    /// this build does not recognize. It is shown verbatim, never guessed at.
    Legacy(String),
}

/// Reads a recorded lasting scope in either vocabulary.
///
/// Schema version 12 writes the range as an object. A version-11 record writes
/// it as one English sentence, which the Space itself built from the range; the
/// sentence forms this build wrote are read back into the range, and a sentence
/// it does not recognize is kept verbatim rather than dropped, so an old
/// record's authorized reach is never guessed at or lost.
fn read_scope<'de, D>(deserializer: D) -> Result<Option<ApprovalScope>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as _;

    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(said) => Ok(nonempty_scope(old_scope(&said))),
        value => {
            let scope = serde_json::from_value::<ApprovalScope>(value).map_err(D::Error::custom)?;
            Ok(nonempty_scope(scope))
        }
    }
}

/// Drops a range that states nothing.
///
/// A version-11 record spelled "no lasting rule" as an empty string, and a
/// reader that kept it would name an empty reach and offer a lasting answer
/// that covers nothing. Any nonempty text is kept exactly, trailing space and
/// all, because it names the reach the answer would authorize.
fn nonempty_scope(scope: ApprovalScope) -> Option<ApprovalScope> {
    match &scope {
        ApprovalScope::Legacy(text) if text.is_empty() => None,
        _ => Some(scope),
    }
}

/// Reads a version-11 scope sentence into the range it named.
fn old_scope(said: &str) -> ApprovalScope {
    if said == "files in the Workspace root" {
        return ApprovalScope::Root {};
    }
    if said == "every action on this Bot's screen" {
        return ApprovalScope::Screen {};
    }
    if let Some(inner) = said
        .strip_prefix("shell commands starting with \"")
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return ApprovalScope::Shell {
            prefix: inner.to_owned(),
        };
    }
    if let Some(inner) = said
        .strip_prefix("files under \"")
        .and_then(|rest| rest.strip_suffix('"'))
    {
        return ApprovalScope::Files {
            path: inner.to_owned(),
        };
    }
    if let Some(inner) = said
        .strip_prefix("all ")
        .and_then(|rest| rest.strip_suffix(" actions"))
    {
        return ApprovalScope::Tool {
            tool: inner.to_owned(),
        };
    }
    if let Some(inner) = said.strip_prefix("the script ")
        && let Some((script, skill)) = inner.split_once(" of skill ")
    {
        return ApprovalScope::Script {
            skill: skill.to_owned(),
            script: script.to_owned(),
        };
    }
    if let Some(inner) = said.strip_prefix("this tool of ") {
        return ApprovalScope::Server {
            server: inner.to_owned(),
        };
    }
    if let Some(inner) = said.strip_prefix("writes under ") {
        return ApprovalScope::Grant {
            folder: inner.to_owned(),
        };
    }
    ApprovalScope::Legacy(said.to_owned())
}

/// The data of `neha.approval.requested`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(try_from = "ApprovalRequestedWire")]
pub struct ApprovalRequested {
    /// The approval.
    pub approval: Id,
    /// The run that waits.
    pub run: Id,
    /// The Bot.
    pub bot: Id,
    /// The Computer the run works on; a first use counts per machine.
    pub computer: Id,
    /// The Chat.
    pub chat: Id,
    /// The User the Bot acts for; they answer.
    pub acting: Id,
    /// The action that waits.
    pub action: Id,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The step.
    pub step: u32,
    /// The tool-call identifier.
    pub call: String,
    /// The tool's name.
    pub tool: String,
    /// The arguments the action will run with.
    #[ts(type = "Record<string, unknown>")]
    pub arguments: serde_json::Value,
    /// A short text the User reads.
    pub summary: String,
    /// Why this run asks.
    pub reason: ApprovalReason,
    /// Whether a command form defeated the rules and forced the ask (the
    /// reason is then `rule`, but no rule actually matched).
    #[serde(default)]
    pub ambiguous: bool,
    /// The rule that asked, when a rule did.
    #[serde(default)]
    pub rule: Option<Id>,
    /// What an "Always allow" would allow.
    #[serde(default, deserialize_with = "read_scope")]
    pub lasting_scope: Option<ApprovalScope>,
    /// The directory the run works in, when it named one.
    #[serde(default)]
    pub cwd: Option<String>,
    /// The MCP server the action calls, when its tool belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The skill the action runs when its tool is `run_skill_script`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    /// The digest of the skill's script the card was made for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_sha256: Option<String>,
    /// The folder a grant answer covers, when the reason is a grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_folder: Option<String>,
    /// The cautions the User reads before allowing the action.
    ///
    /// A record written before the cautions list carries the caution its
    /// `undoable` value meant, or none; `ApprovalRequestedWire` reads both
    /// vocabularies and names the two keys apart.
    pub cautions: Vec<Caution>,
    /// The calls of the step already recorded as skipped before this wait.
    ///
    /// A step that waits after skipping a call records the skips with the
    /// card, so the resumed step reads every call's result at its position.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<SkippedCall>,
    /// Whether the waiting reply was made before a User held the screen.
    ///
    /// The resumed step does not run the Computer calls such a reply asked
    /// for, and it records them as calls the run skipped.
    #[serde(default)]
    pub handoff: bool,
    /// The observation the waiting reply was decided from: the handoff
    /// generation of the run's last picture when its Model request began.
    ///
    /// The card parks the reply, so its resume rechecks the screen against the
    /// same binding. Absent when the run had no picture, and in a record
    /// written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
}

/// The wire shape of `neha.approval.requested`.
///
/// Schema version 12 writes `cautions` as a list. A record written before it
/// carries `undoable` as the string `no` or `unknown` instead. The two keys
/// are named separately here so `TryFrom` can refuse a record that crosses
/// their shapes: a `cautions` string or an `undoable` list is a record this
/// build never wrote, not a shape to read something out of.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApprovalRequestedWire {
    /// The approval.
    pub approval: Id,
    /// The run that waits.
    pub run: Id,
    /// The Bot.
    pub bot: Id,
    /// The Computer the run works on.
    pub computer: Id,
    /// The Chat.
    pub chat: Id,
    /// The User the Bot acts for.
    pub acting: Id,
    /// The action that waits.
    pub action: Id,
    /// The call's position among the step's calls, from zero.
    pub index: u32,
    /// The step.
    pub step: u32,
    /// The tool-call identifier.
    pub call: String,
    /// The tool's name.
    pub tool: String,
    /// The arguments the action will run with.
    pub arguments: serde_json::Value,
    /// A short text a User reads.
    pub summary: String,
    /// Why this run asks.
    pub reason: ApprovalReason,
    /// Whether a command form defeated the rules and forced the ask.
    #[serde(default)]
    pub ambiguous: bool,
    /// The rule that asked, when a rule did.
    #[serde(default)]
    pub rule: Option<Id>,
    /// What an "Always allow" would allow.
    #[serde(default, deserialize_with = "read_scope")]
    pub lasting_scope: Option<ApprovalScope>,
    /// The directory the run works in, when it named one.
    #[serde(default)]
    pub cwd: Option<String>,
    /// The MCP server the action calls, when its tool belongs to one.
    #[serde(default)]
    pub server: Option<Id>,
    /// The skill the action runs when its tool is `run_skill_script`.
    #[serde(default)]
    pub skill: Option<Id>,
    /// The script's file name within that skill.
    #[serde(default)]
    pub script: Option<String>,
    /// The digest of the skill's script the card was made for.
    #[serde(default)]
    pub script_sha256: Option<String>,
    /// The folder a grant answer covers, when the reason is a grant.
    #[serde(default)]
    pub grant_folder: Option<String>,
    /// The calls of the step already recorded as skipped before this wait.
    #[serde(default)]
    pub skipped: Vec<SkippedCall>,
    /// Whether the waiting reply was made before a User held the screen.
    #[serde(default)]
    pub handoff: bool,
    /// The observation the waiting reply was decided from: the handoff
    /// generation of the run's last picture when its Model request began.
    ///
    /// The card parks the reply, so its resume rechecks the screen against the
    /// same binding. Absent when the run had no picture, and in a record
    /// written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<u64>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default)]
    pub expires_at: Option<Timestamp>,
    /// The cautions this record wrote, in the version-12 vocabulary.
    #[serde(default)]
    pub cautions: Option<Vec<Caution>>,
    /// The undoability a record written before version 12 stated.
    #[serde(default)]
    pub undoable: Option<LegacyUndoability>,
}

/// The `undoable` values a record written before schema version 12 carries.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LegacyUndoability {
    /// The action cannot be undone.
    No,
    /// The build declined to judge the action.
    Unknown,
}

impl TryFrom<ApprovalRequestedWire> for ApprovalRequested {
    type Error = String;

    fn try_from(wire: ApprovalRequestedWire) -> Result<Self, Self::Error> {
        let cautions = match (wire.cautions, wire.undoable) {
            (Some(_), Some(_)) => {
                return Err(
                    "an approval record names both cautions and undoable, not one vocabulary"
                        .into(),
                );
            }
            (Some(cautions), None) => cautions,
            (None, Some(LegacyUndoability::No)) => vec![Caution::NotUndoable],
            (None, Some(LegacyUndoability::Unknown)) | (None, None) => Vec::new(),
        };
        Ok(Self {
            approval: wire.approval,
            run: wire.run,
            bot: wire.bot,
            computer: wire.computer,
            chat: wire.chat,
            acting: wire.acting,
            action: wire.action,
            index: wire.index,
            step: wire.step,
            call: wire.call,
            tool: wire.tool,
            arguments: wire.arguments,
            summary: wire.summary,
            reason: wire.reason,
            ambiguous: wire.ambiguous,
            rule: wire.rule,
            lasting_scope: wire.lasting_scope,
            cwd: wire.cwd,
            server: wire.server,
            skill: wire.skill,
            script: wire.script,
            script_sha256: wire.script_sha256,
            grant_folder: wire.grant_folder,
            skipped: wire.skipped,
            handoff: wire.handoff,
            decision: wire.decision,
            expires_at: wire.expires_at,
            cautions,
        })
    }
}

/// The data of `neha.approval.expired`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ApprovalExpired {
    /// The approval that expired.
    pub approval: Id,
    /// The run that waited for it.
    pub run: Id,
}

/// The data of `neha.approval.decided`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ApprovalDecided {
    /// The approval.
    pub approval: Id,
    /// The run that waited.
    pub run: Id,
    /// Whether the User allowed it.
    pub allow: bool,
    /// Whether this also makes a lasting rule.
    pub lasting: bool,
    /// The User who answered.
    pub user: Id,
    /// The rule the answer added, when it added one rule.
    ///
    /// A lasting answer to the first screen use adds one Allow rule for every
    /// screen tool and names none of them here.
    #[serde(default)]
    pub rule: Option<Id>,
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

/// Where an MCP server's credential and tools belong.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum McpScope {
    /// The Admin connected it for the whole Space.
    Space,
    /// A User connected it with their own credential.
    User,
}

/// The longest name an MCP server may take.
///
/// A tool's model-facing name is `mcp__<server>__<tool>`, and the Model's tool
/// names are at most 64 characters.
pub const MAX_MCP_NAME_BYTES: usize = 32;

/// The most bytes a stdio server's `command` token may take.
pub const MAX_MCP_COMMAND_BYTES: usize = 1024;
/// The most arguments a stdio server may name.
pub const MAX_MCP_ARGS: usize = 128;
/// The most bytes one argument of a stdio server may take.
pub const MAX_MCP_ARG_BYTES: usize = 4096;
/// The most bytes all arguments of a stdio server together may take.
pub const MAX_MCP_ARGS_BYTES: usize = 16 * 1024;
/// The most environment variables a stdio server may configure.
pub const MAX_MCP_ENV: usize = 64;
/// The most bytes one environment variable's name may take.
pub const MAX_MCP_ENV_NAME_BYTES: usize = 128;
/// The most bytes one environment variable's value may take.
pub const MAX_MCP_ENV_VALUE_BYTES: usize = 4096;
/// The most bytes all environment variables of a stdio server together may take.
pub const MAX_MCP_ENV_BYTES: usize = 64 * 1024;
/// The most bytes a stdio server's working directory may take.
pub const MAX_MCP_CWD_BYTES: usize = 4096;

/// How a Space reaches an MCP server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "kebab-case")]
pub enum McpTransport {
    /// MCP Streamable HTTP: a server that runs elsewhere and is reached over
    /// the network.
    StreamableHttp,
    /// MCP over stdio: a subprocess the Space launches on its own machine.
    Stdio,
}

/// A stdio MCP server's launch configuration, as the record holds it.
///
/// The record keeps the package's symbolic form: `${PLUGIN_ROOT}` and
/// `${PLUGIN_DATA}` in `args`, `env`, and `cwd` stand for the plugin root and
/// its data directory when the Space launches the process. `command` and `cwd`
/// are relative to a root the package chose, so they stay meaningful when the
/// home moves; a `cwd` keeps every `..` its expression needs, because only an
/// install or a launch knows the real roots and can decide what a `..` removes.
/// Nothing is launched from this type alone: the install resolves the directory
/// against the roots it publishes, and a launch resolves the two roots again and
/// checks the resolved directory against the root it names.
#[derive(Clone, Debug, PartialEq, Eq, TS)]
#[ts(export_to = "record.ts")]
pub struct StdioServer {
    /// The executable: a bare name the platform resolves, or a path beginning
    /// with `./` under the plugin root.
    pub command: String,
    /// The arguments, as the package wrote them.
    pub args: Vec<String>,
    /// The environment variables the package configures, as it wrote them.
    pub env: std::collections::BTreeMap<String, String>,
    /// The symbolic working directory under its root, `/`-separated; it may
    /// hold the two recognized placeholders and `..` components, and `None`
    /// names the root itself.
    pub cwd: Option<String>,
    /// Whether the working directory hangs from the plugin data directory
    /// rather than the plugin root.
    pub data_cwd: bool,
}

impl StdioServer {
    /// Checks the launch configuration against what the record holds, and
    /// answers the reason it cannot hold it.
    pub fn validate(&self) -> Result<(), String> {
        if normalize_stdio_command(&self.command).as_deref() != Some(self.command.as_str()) {
            return Err(format!(
                "a stdio server's command is a bare executable name, or a `./` path that stays \
                 in the plugin root, at most {MAX_MCP_COMMAND_BYTES} bytes"
            ));
        }
        if self.args.len() > MAX_MCP_ARGS {
            return Err(format!(
                "a stdio server takes at most {MAX_MCP_ARGS} arguments"
            ));
        }
        let mut args_bytes = 0;
        for argument in &self.args {
            if argument.contains('\0') || argument.len() > MAX_MCP_ARG_BYTES {
                return Err(format!(
                    "a stdio server's argument is text without a NUL, at most \
                     {MAX_MCP_ARG_BYTES} bytes"
                ));
            }
            args_bytes += argument.len();
        }
        if args_bytes > MAX_MCP_ARGS_BYTES {
            return Err(format!(
                "a stdio server's arguments take at most {MAX_MCP_ARGS_BYTES} bytes"
            ));
        }
        if self.env.len() > MAX_MCP_ENV {
            return Err(format!(
                "a stdio server configures at most {MAX_MCP_ENV} environment variables"
            ));
        }
        let mut env_bytes = 0;
        for (name, value) in &self.env {
            if !valid_mcp_env_name(name) || name.len() > MAX_MCP_ENV_NAME_BYTES {
                return Err(format!(
                    "a stdio server's environment variable name is \
                     `[A-Za-z_][A-Za-z0-9_]*`, at most {MAX_MCP_ENV_NAME_BYTES} bytes"
                ));
            }
            if value.contains('\0') || value.len() > MAX_MCP_ENV_VALUE_BYTES {
                return Err(format!(
                    "a stdio server's environment variable value is text without a NUL, at most \
                     {MAX_MCP_ENV_VALUE_BYTES} bytes"
                ));
            }
            env_bytes += name.len() + value.len();
        }
        if env_bytes > MAX_MCP_ENV_BYTES {
            return Err(format!(
                "a stdio server's environment takes at most {MAX_MCP_ENV_BYTES} bytes"
            ));
        }
        if let Some(cwd) = &self.cwd
            && !symbolic_working_directory_stays_inside(cwd)
        {
            return Err(format!(
                "a stdio server's working directory is a `/`-separated relative path that \
                 stays in the root its `data_cwd` bit names, at most {MAX_MCP_CWD_BYTES} bytes"
            ));
        }

        Ok(())
    }
}

/// The placeholders a launch expands in a symbolic working directory.
const SYMBOLIC_ROOT_PLACEHOLDERS: [&str; 2] = ["${PLUGIN_ROOT}", "${PLUGIN_DATA}"];

/// Whether a symbolic working directory is text the record can hold.
///
/// The record and the package loader keep the package's expression, not an
/// expanded result: it may hold the two recognized `${...}` placeholders and
/// `..` components, and only an expansion against the real plugin root and
/// plugin data directory says where it lands. The install expands it with the
/// roots it publishes and skips a directory that leaves the root its `data_cwd`
/// bit names; the launch expands it again with the roots it finds and refuses
/// the same escape. So this check is textual and conservative, and it is not the
/// containment decision. The path is `/`-separated and not absolute, its
/// components are plain text — no backslash, control character, or drive/stream
/// separator, because none is a path component on every platform the record may
/// reach — and a `..` that appears before any placeholder may not remove the
/// root itself: it names the root's parent wherever the root is. A `..` after a
/// placeholder may remove a component of the root the placeholder stands for,
/// and the text does not carry how many, so it stays for the install and the
/// launch to judge.
#[must_use]
pub fn symbolic_working_directory_stays_inside(cwd: &str) -> bool {
    if cwd.is_empty() || cwd.len() > MAX_MCP_CWD_BYTES || cwd.starts_with('/') {
        return false;
    }
    if cwd.chars().any(char::is_control) || cwd.contains('\\') {
        return false;
    }
    let mut depth = 0_usize;
    // Once a component holds a placeholder the record cannot know how many
    // components its expansion contributes, so a later `..` is left for the
    // install and the launch; the text checks still run over every component.
    let mut undecidable = false;
    for component in cwd.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if undecidable {
                    continue;
                }
                let Some(remaining) = depth.checked_sub(1) else {
                    return false;
                };
                depth = remaining;
            }
            component => {
                // A drive or stream separator is not one path component on
                // every platform the record may reach: check it on the whole
                // expression, including the part after a placeholder.
                if component.contains(':') {
                    return false;
                }
                if SYMBOLIC_ROOT_PLACEHOLDERS
                    .iter()
                    .any(|placeholder| component.contains(placeholder))
                {
                    undecidable = true;
                }
                depth += 1;
            }
        }
    }

    true
}

/// Normalizes a `/`-separated path relative to one root.
///
/// Answers the path's components with `.` components dropped and `..`
/// components applied, or `None` when the path is not plain text or a `..`
/// would leave the root. The empty answer names the root itself. A stored
/// command is one this function answers unchanged; a working directory keeps
/// its symbolic form, so it may hold placeholders and `..` components and is
/// checked by [`StdioServer::validate`] instead.
#[must_use]
pub fn normalize_relative(path: &str) -> Option<String> {
    if path.chars().any(char::is_control) || path.contains('\\') {
        return None;
    }
    let mut components: Vec<&str> = Vec::new();
    for component in path.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            // A drive or stream separator is not one path component: joining
            // it would name another root on some platform.
            component if component.contains(':') => return None,
            component => components.push(component),
        }
    }

    Some(components.join("/"))
}

/// Whether an environment variable may take this name: `[A-Za-z_][A-Za-z0-9_]*`.
#[must_use]
pub fn valid_mcp_env_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_alphabetic() || first == b'_' => {}
        _ => return false,
    }

    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Normalizes a stdio server's command token: a bare executable name, or a
/// path beginning with `./` that stays in the plugin root.
///
/// Answers the token in the one form the record holds, or `None` when it names
/// no executable token: a shell command line, a path without `./`, an escape
/// from the plugin root, or text that is not plain.
///
/// The package loader reads a command into this form, and the record accepts
/// only the form this function answers unchanged.
#[must_use]
pub fn normalize_stdio_command(command: &str) -> Option<String> {
    if command.is_empty()
        || command.len() > MAX_MCP_COMMAND_BYTES
        || command.chars().any(char::is_control)
    {
        return None;
    }
    if let Some(relative) = command.strip_prefix("./") {
        let relative = normalize_relative(relative)?;

        return (!relative.is_empty()).then(|| format!("./{relative}"));
    }
    // A bare executable name is one token the platform's search resolves. Any
    // other character is shell syntax or another path.
    let bare = command
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'));

    (bare && !command.starts_with('.')).then(|| command.to_owned())
}

/// The data of `neha.mcp.server.added`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct McpServerAdded {
    /// The server.
    pub server: Id,
    /// Its name, unique in the Space.
    pub name: String,
    /// The address it speaks Streamable HTTP at, when it is an HTTP server.
    ///
    /// A record written before stdio servers were supported always carries
    /// one; a stdio server carries none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The executable a stdio server launches, when it is a stdio server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// A stdio server's arguments, with `${PLUGIN_ROOT}` and `${PLUGIN_DATA}`
    /// left for the launch to expand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// A stdio server's environment, with the placeholders left for the launch
    /// to expand.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// A stdio server's working directory under its root, `/`-separated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Whether a stdio server's working directory hangs from the plugin data
    /// directory rather than the plugin root.
    #[serde(default)]
    pub data_cwd: bool,
    /// Where its credential belongs.
    pub scope: McpScope,
    /// The User it belongs to, when its scope is one User's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<Id>,
    /// The account that connected it.
    pub by: Id,
    /// The package that brought it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<Id>,
    /// The fixed headers the package configures, which are visible data.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub headers: std::collections::BTreeMap<String, String>,
}

impl McpServerAdded {
    /// Whether a token is one this Space stores as an MCP credential.
    ///
    /// The alphabet is the one a bearer token takes (RFC 6750 `b64token`), so
    /// a token cannot hide from a text search through JSON string escaping.
    #[must_use]
    pub fn valid_credential(token: &str) -> bool {
        let bytes = token.as_bytes();
        if bytes.is_empty() || bytes.len() > 8192 {
            return false;
        }
        // RFC 6750: one or more token-alphabet characters, then zero or more
        // trailing `=` padding characters.
        let body: &[u8] = match bytes.iter().rposition(|byte| *byte != b'=') {
            Some(last) => &bytes[..=last],
            None => return false,
        };
        body.iter().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
        })
    }

    /// Whether the name follows the Plugin naming rule.
    #[must_use]
    pub fn valid_name(name: &str) -> bool {
        let bytes = name.as_bytes();
        (1..=MAX_MCP_NAME_BYTES).contains(&bytes.len())
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
    }

    /// Whether the address is one a Space calls.
    ///
    /// A server runs elsewhere and is reached over HTTPS, or over HTTP only
    /// when the caller is the Space's own loopback.
    #[must_use]
    pub fn valid_url(url: &str) -> bool {
        if url.len() > 2048
            || url
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
            || url.contains('\\')
            || url.contains('#')
        {
            return false;
        }
        let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
            ("https", rest)
        } else if let Some(rest) = url.strip_prefix("http://") {
            ("http", rest)
        } else {
            return false;
        };
        // The authority ends where the path or the query begins.
        let authority = rest.split(['/', '?']).next().unwrap_or_default();
        // Userinfo would put a credential in the record.
        if authority.is_empty() || authority.contains('@') {
            return false;
        }
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            // A bracketed IPv6 host names its port after the closing bracket.
            let Some((host, rest)) = bracketed.split_once(']') else {
                return false;
            };
            let port = if rest.is_empty() {
                None
            } else if let Some(port) = rest.strip_prefix(':') {
                Some(port)
            } else {
                return false;
            };
            (format!("[{host}]"), port)
        } else if let Some((host, port)) = authority.rsplit_once(':') {
            (host.to_owned(), Some(port))
        } else {
            (authority.to_owned(), None)
        };
        if let Some(port) = port
            && (port.is_empty()
                || port.len() > 5
                || !port.bytes().all(|byte| byte.is_ascii_digit())
                || port.parse::<u16>().is_err()
                || port.parse::<u16>() == Ok(0))
        {
            return false;
        }
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned();
        let host = host.as_str();
        if host.is_empty() {
            return false;
        }
        let loopback = matches!(host, "localhost" | "127.0.0.1" | "::1");
        if scheme == "http" && !loopback {
            return false;
        }
        if host.contains(':') {
            return host.parse::<std::net::Ipv6Addr>().is_ok();
        }
        let labels: Vec<&str> = host.split('.').collect();
        labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
    }

    /// Returns how this Space reaches the server, or why its data names no one
    /// transport.
    ///
    /// A server is reached one way: a `url` over Streamable HTTP, or a
    /// `command` launched as a subprocess. The fields of the other transport
    /// stay empty.
    pub fn transport(&self) -> Result<McpTransport, EventDataError> {
        match (self.url.is_some(), self.command.is_some()) {
            (true, false) => {
                if !self.args.is_empty()
                    || !self.env.is_empty()
                    || self.cwd.is_some()
                    || self.data_cwd
                {
                    return Err(EventDataError::Data(
                        "an HTTP MCP server names one transport".to_owned(),
                    ));
                }
                Ok(McpTransport::StreamableHttp)
            }
            (false, true) => {
                if !self.headers.is_empty() {
                    return Err(EventDataError::Data(
                        "a stdio MCP server configures no HTTP headers".to_owned(),
                    ));
                }
                Ok(McpTransport::Stdio)
            }
            _ => Err(EventDataError::Data(
                "an MCP server names one transport: a `url`, or a `command`".to_owned(),
            )),
        }
    }

    /// The launch configuration, when this server is a stdio server.
    #[must_use]
    pub fn stdio(&self) -> Option<StdioServer> {
        self.command.as_ref().map(|command| StdioServer {
            command: command.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            cwd: self.cwd.clone(),
            data_cwd: self.data_cwd,
        })
    }

    /// Checks the data against what a server may hold.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if !Self::valid_name(&self.name) {
            return Err(EventDataError::Data(format!(
                "an MCP server name is 1 to {MAX_MCP_NAME_BYTES} letters, digits, or hyphens"
            )));
        }
        match self.transport()? {
            McpTransport::StreamableHttp => {
                if !self.url.as_deref().is_some_and(Self::valid_url) {
                    return Err(EventDataError::Data(
                        "an MCP server's address is https, or http on the Space's own loopback"
                            .to_owned(),
                    ));
                }
            }
            McpTransport::Stdio => match self.stdio() {
                Some(stdio) => stdio.validate().map_err(EventDataError::Data)?,
                None => {
                    return Err(EventDataError::Data(
                        "a stdio MCP server names its command".to_owned(),
                    ));
                }
            },
        }
        match self.scope {
            McpScope::Space if self.user.is_some() => {
                return Err(EventDataError::Data(
                    "a server the Space connected belongs to no User".to_owned(),
                ));
            }
            McpScope::User if self.user.is_none() => {
                return Err(EventDataError::Data(
                    "a server a User connected names its User".to_owned(),
                ));
            }
            _ => {}
        }

        Ok(())
    }
}

/// The data of `neha.mcp.server.updated`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct McpServerUpdated {
    /// The server.
    pub server: Id,
    /// Its new address, when the address changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Whether the update replaced its credential.
    pub credential: bool,
    /// The account that changed it.
    pub by: Id,
    /// Where the credential the update names belongs, when the writer knew it.
    ///
    /// The payload names no person, so the event stream uses this to decide
    /// whether every member may see the change: only a Space credential's
    /// change is every member's. A personal credential attached to a Space
    /// server records [`McpScope::User`], so the stream never broadcasts who
    /// attached it. The projection ignores this field: it describes the
    /// credential change, not the server's own scope. A record written before
    /// this field has none and stays its author's.
    #[serde(default)]
    pub scope: Option<McpScope>,
}

/// The data of `neha.mcp.server.removed`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct McpServerRemoved {
    /// The server.
    pub server: Id,
    /// Where the server's credential belonged, when the writer knew it.
    ///
    /// The payload names no person, so the event stream uses this to decide
    /// whether every member may see the removal: only a Space-wide server's
    /// removal is every member's. A record written before this field has none
    /// and stays its author's.
    #[serde(default)]
    pub scope: Option<McpScope>,
}

/// The data of `neha.bot.mcp.enabled`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotMcpEnabled {
    /// The Bot.
    pub bot: Id,
    /// The server whose tools it may call.
    pub server: Id,
}

/// The data of `neha.bot.mcp.disabled`.
#[derive(Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotMcpDisabled {
    /// The Bot.
    pub bot: Id,
    /// The server it may no longer call.
    pub server: Id,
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

/// The data of `neha.vault.requested`.
///
/// One credential request: a Bot asks the acting User for a Vault entry of a
/// kind, under a name, with a label and a purpose the card reads. The request
/// waits until the User saves the entry (a `neha.vault.saved` names the request)
/// or declines it. `replace` names the entry the request replaces when the
/// owner already holds one under the name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultRequested {
    /// The request.
    pub request: Id,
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
    /// The kind of entry the Bot asks for.
    pub kind: VaultKind,
    /// The name the entry takes.
    pub name: String,
    /// The text the card's title reads.
    pub label: String,
    /// Why the Bot asks, in words the User reads.
    pub purpose: String,
    /// The entry this request replaces, when the name is taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<Id>,
    /// When an unattended run's request expires; absent for an attended run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
}

impl VaultRequested {
    /// Checks the parts of one request that its fields alone decide.
    pub fn validate(&self) -> Result<(), EventDataError> {
        vault::check_kind_usable(self.kind)?;
        vault::check_name(&self.name)?;
        vault::check_label(&self.label)?;
        vault::check_hint(&self.purpose)?;
        if self.step == 0 {
            return Err(EventDataError::Data(
                "a Vault request starts at step 1 or later".to_owned(),
            ));
        }
        if self.call.trim().is_empty() {
            return Err(EventDataError::Data(
                "a Vault request names its call".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The data of `neha.vault.saved`.
///
/// One entry the acting User saved: its metadata, the request it answers when a
/// card asked for it, and the entry it replaces. The value is not here: the Space
/// seals it into SQLite, and `sealed` identifies the value generation the row
/// must match.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultSaved {
    /// The entry.
    pub entry: Id,
    /// The User whose Vault holds it.
    pub owner: Id,
    /// Its kind.
    pub kind: VaultKind,
    /// The name a tool names.
    pub name: String,
    /// The text the User read for it.
    pub label: String,
    /// When a Bot should use it.
    pub hint: String,
    /// The Bots that may use it.
    pub bots: VaultBots,
    /// The request it answers, when a card asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Id>,
    /// The entry it replaces, when it replaced one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<Id>,
    /// The sealed generation that holds the entry's value, when this write
    /// names one; absent on a record written before generations existed. Such an
    /// old record has no imported SQLite value and needs to be filled again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<Id>,
}

impl VaultSaved {
    /// Checks the parts of one entry that its fields alone decide.
    ///
    /// The projection checks the rest: that the owner exists, that a request it
    /// answers waits, and that no entry repeats.
    pub fn validate(&self) -> Result<(), EventDataError> {
        vault::check_kind_usable(self.kind)?;
        vault::check_name(&self.name)?;
        vault::check_label(&self.label)?;
        vault::check_hint(&self.hint)?;
        vault::check_bots(&self.bots)?;

        Ok(())
    }
}

/// The data of `neha.vault.answered`.
///
/// The exact answer one Vault tool call gave its Bot: its run, step, and call,
/// and the text the Model read. The answer covers a saved entry, a removed one,
/// an empty Vault, and a refusal alike, so a replay returns it instead of
/// running the call again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultAnswered {
    /// The run.
    pub run: Id,
    /// The step the call belongs to.
    pub step: u32,
    /// The call's identifier, the one its tool result answers under.
    pub call: String,
    /// The exact text the Model read.
    pub answer: String,
}

impl VaultAnswered {
    /// Checks the parts of one answer that its fields alone decide.
    ///
    /// A call identifier is never blank: the loop gives a blank provider
    /// identifier its own stable one before the record holds the call, and the
    /// projection answers under that same identifier.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.call.trim().is_empty() {
            return Err(EventDataError::Data(
                "a Vault answer names its call".to_owned(),
            ));
        }

        Ok(())
    }
}

/// The data of `neha.vault.declined`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultDeclined {
    /// The request the User declined.
    pub request: Id,
    /// The run that waited for it.
    pub run: Id,
    /// The User who declined.
    pub user: Id,
}

/// The data of `neha.credential.expired`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct CredentialExpired {
    /// The credential request that expired.
    pub request: Id,
    /// The run that waited for it.
    pub run: Id,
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

/// The data of `neha.vault.removed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultRemoved {
    /// The entry.
    pub entry: Id,
}

/// The data of `neha.vault.used`.
///
/// One Vault entry delivered in one Computer action. The record keeps one event
/// per entry per action, and never the value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultUsed {
    /// The entry.
    pub entry: Id,
    /// The Bot whose action used it.
    pub bot: Id,
    /// The Computer the action ran on.
    pub computer: Id,
}

/// The data of `neha.vault.updated`.
///
/// One change the acting User made to an entry they own: the label and hint the
/// User reads, and the Bots that may use it. `value_replaced` says whether the
/// same command replaced the sealed value; `sealed` names the generation that
/// holds it, so the committed record selects the entry's active SQLite row. The
/// value itself is never part of an event. The entry keeps its identifier, kind,
/// and name, so a Bot's environment variable keeps naming the same entry after
/// an edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultUpdated {
    /// The entry.
    pub entry: Id,
    /// The User whose Vault holds it.
    pub owner: Id,
    /// The text the User reads for it.
    pub label: String,
    /// When a Bot should use it.
    pub hint: String,
    /// The Bots that may use it.
    pub bots: VaultBots,
    /// Whether the same command replaced the entry's sealed value.
    pub value_replaced: bool,
    /// The sealed generation that holds the entry's value, when this update
    /// replaced it; absent for a metadata edit, which names no bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<Id>,
}

impl VaultUpdated {
    /// Checks the parts of one update that its fields alone decide.
    ///
    /// The projection checks the rest: that the owner exists, that the entry
    /// exists, and that the entry belongs to the owner the update names.
    pub fn validate(&self) -> Result<(), EventDataError> {
        vault::check_label(&self.label)?;
        vault::check_hint(&self.hint)?;
        vault::check_bots(&self.bots)?;
        match (self.value_replaced, self.sealed) {
            // A replacement names the generation it makes active; a metadata
            // edit names no bytes, so it names no generation either.
            (true, Some(_)) | (false, None) => {}
            (true, None) => {
                return Err(EventDataError::Data(
                    "a Vault value replacement names its sealed generation".to_owned(),
                ));
            }
            (false, Some(_)) => {
                return Err(EventDataError::Data(
                    "a Vault metadata edit names no sealed generation".to_owned(),
                ));
            }
        }

        Ok(())
    }
}

impl From<vault::VaultError> for EventDataError {
    fn from(error: vault::VaultError) -> Self {
        Self::Data(error.to_string())
    }
}
