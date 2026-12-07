//! The kinds of event the record carries and their wire names.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::UnknownEventKind;

/// Declares the event kinds once: the enum, its wire names, and the parser.
///
/// A new kind is one row below; the variant, `as_str`, and `FromStr` all
/// follow from it, so the three cannot drift apart.
macro_rules! event_kinds {
    (
        $(#[$enum_doc:meta])*
        {
            $(
                $(#[$variant_doc:meta])*
                $variant:ident => $wire:literal,
            )*
        }
    ) => {
        $(#[$enum_doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
        #[ts(export_to = "record.ts")]
        pub enum EventKind {
            $(
                $(#[$variant_doc])*
                #[serde(rename = $wire)]
                $variant,
            )*
        }

        impl EventKind {
            /// Returns the wire name.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)*
                }
            }

            /// Every kind this version knows, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];
        }

        impl FromStr for EventKind {
            type Err = UnknownEventKind;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                if let Some(kind) = Self::legacy_name(text) {
                    return Ok(kind);
                }
                match text {
                    $($wire => Ok(Self::$variant),)*
                    _ => Err(UnknownEventKind(text.to_owned())),
                }
            }
        }
    };
}

event_kinds! {
    /// The kinds of event the record carries.
    {
        /// A User joined the Space.
        UserJoined => "neha.user.joined",
        /// A User left the Space and its local resources were disposed.
        UserRemoved => "neha.user.removed",
        /// A User's role changed.
        UserUpdated => "neha.user.updated",
        /// The Owner transferred the Space to another User.
        UserTransferred => "neha.user.transferred",
        /// An Admin changed which invitation can admit a User. It carries no
        /// secret: authorized clients refresh the pending invitation from it.
        SpaceInvitationChanged => "neha.space_invitation.changed",
        /// An Admin changed the Space's settings.
        SpaceUpdated => "neha.space.updated",
        /// An Admin changed the Space's Hosted Computer quotas.
        SpaceQuotasUpdated => "neha.space.quotas_updated",
        /// The Admin connected a Provider.
        ProviderAdded => "neha.provider.added",
        /// The Admin refreshed a Provider's Models or chose their default.
        ProviderModelsUpdated => "neha.provider.models_updated",
        /// The Admin replaced a Provider's API key.
        ProviderKeyReplaced => "neha.provider.key_replaced",
        /// The Admin removed a Provider and its Models.
        ProviderRemoved => "neha.provider.removed",
        /// A Bot was created.
        BotCreated => "neha.bot.created",
        /// A Bot moved to another Computer.
        BotMoved => "neha.bot.moved",
        /// A Bot's owner changed its file access.
        BotUpdated => "neha.bot.updated",
        /// A Bot's owner renamed it.
        BotRenamed => "neha.bot.renamed",
        /// A Bot's owner changed who else may use it.
        BotAccessChanged => "neha.bot.access.changed",
        /// A Bot was deleted.
        BotDeleted => "neha.bot.deleted",
        /// A Computer was created.
        ComputerCreated => "neha.computer.created",
        /// A Computer's owner changed its sharing.
        ComputerUpdated => "neha.computer.updated",
        /// A Hosted Computer's owner renamed it.
        ComputerRenamed => "neha.computer.renamed",
        /// A Hosted Computer was deleted.
        ComputerDeleted => "neha.computer.deleted",
        /// A Chat was created.
        ChatCreated => "neha.chat.created",
        /// A Group was created.
        GroupCreated => "neha.group.created",
        /// A User or Bot joined a Group.
        GroupMemberAdded => "neha.group.member_added",
        /// A User or Bot left a Group.
        GroupMemberRemoved => "neha.group.member_removed",
        /// A Group was deleted.
        GroupDeleted => "neha.group.deleted",
        /// A Group's role for a User, Bot, or everyone was set.
        GroupGrantSet => "neha.group.grant_set",
        /// A Group's role for a User, Bot, or everyone was revoked.
        GroupGrantRevoked => "neha.group.grant_revoked",
        /// A Bot's subscription in a Group changed.
        GroupBotSubscriptionSet => "neha.group.bot_subscription_set",
        /// A Group's aggregate state changed without exposing a Run.
        GroupStateChanged => "neha.group.state_changed",
        /// A Group chose the Board its Tasks use.
        GroupBoardSet => "neha.group.board_set",
        /// A Task was created.
        TaskCreated => "neha.task.created",
        /// A Task's labels, assignee, or dependencies changed.
        TaskUpdated => "neha.task.updated",
        /// A Task entered another lifecycle state.
        TaskStateChanged => "neha.task.state_changed",
        /// A Board was created.
        BoardCreated => "neha.board.created",
        /// A Board's name, claimants, or labels changed.
        BoardUpdated => "neha.board.updated",
        /// A Board was deleted.
        BoardDeleted => "neha.board.deleted",
        /// A Message was added to a Chat or Group.
        MessageAdded => "neha.message.added",
        /// A File was added to a Chat or Group.
        FileAdded => "neha.file.added",
        /// A Bot created a Page in a Chat.
        PageCreated => "neha.page.created",
        /// A Bot saved a Page in a Chat.
        PageSaved => "neha.page.saved",
        /// A Page's owner renamed it.
        PageRenamed => "neha.page.renamed",
        /// A Page's owner changed who may read it.
        PageAccessChanged => "neha.page.access.changed",
        /// A Page's owner deleted it.
        PageDeleted => "neha.page.deleted",
        /// A Page's ownership moved to the Space Owner as a read-only archive.
        PageTransferred => "neha.page.transferred",
        /// A Page outlived its author Bot as another User's read-only archive.
        PageArchived => "neha.page.archived",
        /// A run entered its Bot's queue.
        RunQueued => "neha.run.queued",
        /// A run started.
        RunStarted => "neha.run.started",
        /// The directory a run works in.
        RunContext => "neha.run.context",
        /// The file access a run's actions carry, fixed when it starts.
        RunAccess => "neha.run.access",
        /// A run finished.
        RunFinished => "neha.run.finished",
        /// A run completed one step.
        RunStep => "neha.run.step",
        /// A run started one action.
        ActionStarted => "neha.action.started",
        /// A run finished one action.
        ActionFinished => "neha.action.finished",
        /// The Model's reply for one step, with the calls it asked to run.
        RunReply => "neha.run.reply",
        /// A User Message joined the Run that was already working.
        RunSteered => "neha.run.steered",
        /// One Subagent tool call's exact answer.
        SubagentAnswered => "neha.subagent.answered",
        /// A run waits for the acting User to allow or deny an action.
        ApprovalRequested => "neha.approval.requested",
        /// The acting User answered an approval.
        ApprovalDecided => "neha.approval.decided",
        /// An unattended run's approval expired without an answer.
        ApprovalExpired => "neha.approval.expired",
        /// A lasting rule about what a Bot may do without asking.
        ApprovalRuleAdded => "neha.rule.added",
        /// A lasting rule was removed.
        ApprovalRuleRemoved => "neha.rule.removed",
        /// A skill entered a library.
        SkillAdded => "neha.skill.added",
        /// A skill's contents changed without leaving its library.
        SkillUpdated => "neha.skill.updated",
        /// A skill left its library.
        SkillRemoved => "neha.skill.removed",
        /// A Bot may use a skill.
        BotSkillEnabled => "neha.bot.skill.enabled",
        /// A Bot no longer uses a skill.
        BotSkillDisabled => "neha.bot.skill.disabled",
        /// An MCP server was connected.
        McpServerAdded => "neha.mcp.server.added",
        /// An MCP server's address or credential changed.
        McpServerUpdated => "neha.mcp.server.updated",
        /// An MCP server was disconnected.
        McpServerRemoved => "neha.mcp.server.removed",
        /// A Bot may call an MCP server's tools.
        BotMcpEnabled => "neha.bot.mcp.enabled",
        /// A Bot may no longer call an MCP server's tools.
        BotMcpDisabled => "neha.bot.mcp.disabled",
        /// A package was installed.
        PluginInstalled => "neha.plugin.installed",
        /// An installed package was replaced in place.
        PluginUpdated => "neha.plugin.updated",
        /// A package was removed.
        PluginRemoved => "neha.plugin.removed",
        /// The Space offers a package.
        PluginEnabled => "neha.plugin.enabled",
        /// The Space no longer offers a package.
        PluginDisabled => "neha.plugin.disabled",
        /// What a package's install skipped, one line each.
        PluginReported => "neha.plugin.reported",
        /// A Bot learned a memory entry.
        MemoryAdded => "neha.memory.added",
        /// A Bot's memory entry was removed.
        MemoryRemoved => "neha.memory.removed",
        /// A memory tool call answered its Bot.
        MemoryAnswered => "neha.memory.answered",
        /// A Bot compacted a span of a Chat's Messages into a summary.
        ChatCompacted => "neha.chat.compacted",
        /// A Bot replaced the plan of one run.
        RunPlanned => "neha.run.planned",
        /// A Bot asked the acting User for a Vault entry.
        VaultRequested => "neha.vault.requested",
        /// The acting User saved a Vault entry.
        VaultSaved => "neha.vault.saved",
        /// A Vault tool call answered its Bot.
        VaultAnswered => "neha.vault.answered",
        /// The acting User declined a Vault request.
        VaultDeclined => "neha.vault.declined",
        /// An unattended run's credential request expired without an answer.
        CredentialExpired => "neha.credential.expired",
        /// A Vault entry was removed.
        VaultRemoved => "neha.vault.removed",
        /// A Bot used a Vault entry in a Computer action.
        VaultUsed => "neha.vault.used",
        /// The acting User changed a Vault entry's metadata.
        VaultUpdated => "neha.vault.updated",
        /// A User took control of a screen, gave it back, or lost it.
        ScreenControl => "neha.computer.control",
        /// A run stood aside for a User's screen control or Control request.
        RunWaiting => "neha.run.waiting",
        /// A run that stood aside resumed its work.
        RunResumed => "neha.run.resumed",
        /// A Bot asked the acting User a Question.
        QuestionRequested => "neha.question.requested",
        /// The acting User answered or skipped a Question.
        QuestionDecided => "neha.question.decided",
        /// An unattended run's Question expired without an answer.
        QuestionExpired => "neha.question.expired",
        /// A User created an Automation.
        AutomationAdded => "neha.automation.added",
        /// A User changed an Automation.
        AutomationUpdated => "neha.automation.updated",
        /// A User removed an Automation.
        AutomationRemoved => "neha.automation.removed",
        /// An Automation reached one of its scheduled times.
        AutomationFired => "neha.automation.fired",
        /// A Watcher recorded the output fingerprint it checked.
        AutomationFingerprint => "neha.automation.fingerprint",
        /// Automation paused itself after consecutive failed runs.
        AutomationAutoPaused => "neha.automation.auto_paused",
        /// A Member's Automation stopped because its Bot owner left.
        AutomationStopped => "neha.automation.stopped",
        /// A User changed a notification mute.
        NotificationMuted => "neha.notification.muted",
        /// A User changed how a Message behaves while its Bot's Run works.
        UserInFlightMode => "neha.user.in_flight_mode",
        /// A User chose the Bot that is their default entry point.
        UserPrimaryBotSet => "neha.user.primary_bot_set",
    }
}

impl EventKind {
    /// Reads a kind under the name a record written before the vocabulary
    /// settled on Automation used.
    ///
    /// The record keeps its events, so a reading build maps the old name to
    /// the same event instead of failing the replay. The mapped kinds are
    /// Presentation events, which a reader that predates them skips anyway.
    fn legacy_name(text: &str) -> Option<Self> {
        match text {
            "neha.standing_work.added" => Some(Self::AutomationAdded),
            "neha.standing_work.updated" => Some(Self::AutomationUpdated),
            "neha.standing_work.removed" => Some(Self::AutomationRemoved),
            "neha.standing_work.fired" => Some(Self::AutomationFired),
            "neha.standing_work.fingerprint" => Some(Self::AutomationFingerprint),
            "neha.standing_work.auto_paused" => Some(Self::AutomationAutoPaused),
            "neha.standing_work.stopped" => Some(Self::AutomationStopped),
            "neha.invitation.changed" => Some(Self::SpaceInvitationChanged),
            _ => None,
        }
    }
}
