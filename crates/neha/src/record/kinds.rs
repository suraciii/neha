//! The kinds of event the record carries and their wire names.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::UnknownEventKind;

/// Declares the event kinds once: the kind enum, its payloads, the wire names,
/// and the parser.
///
/// A new kind is one row below. The variant, its payload, `as_str`, `FromStr`,
/// and the TypeScript union all follow from it, so none of them can drift
/// apart. The payload enum's adjacent `kind`/`data` tag is the shape the
/// client reads once a `RecordEvent` is narrowed by kind.
macro_rules! event_kinds {
    (
        $(#[$enum_doc:meta])*
        {
            $(
                $(#[$variant_doc:meta])*
                $variant:ident($payload:ty) => $wire:literal $(| $alias:literal)*,
            )*
        }
    ) => {
        $(#[$enum_doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
        #[ts(export_to = "record.ts")]
        pub enum EventKind {
            $(
                $(#[$variant_doc])*
                #[serde(rename = $wire $(, alias = $alias)*)]
                $variant,
            )*
        }

        /// The data each event kind carries.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
        #[ts(export_to = "record.ts")]
        #[serde(tag = "kind", content = "data")]
        #[allow(clippy::large_enum_variant)]
        pub enum EventData {
            $(
                $(#[$variant_doc])*
                #[serde(rename = $wire $(, alias = $alias)*)]
                $variant($payload),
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

            /// Every wire name this kind accepts: its canonical name first,
            /// followed by any legacy aliases kept for historical record reads.
            #[must_use]
            pub const fn wire_names(self) -> &'static [&'static str] {
                match self {
                    $(Self::$variant => &[$wire $(, $alias)*],)*
                }
            }

            /// Every kind this version knows, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)*];
        }

        impl FromStr for EventKind {
            type Err = UnknownEventKind;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                match text {
                    $($wire $(| $alias)* => Ok(Self::$variant),)*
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
        UserJoined(super::UserJoined) => "neha.user.joined",
        /// A User left the Space and its local resources were disposed.
        UserRemoved(super::UserRemoved) => "neha.user.removed",
        /// A User's role changed.
        UserUpdated(super::UserUpdated) => "neha.user.updated",
        /// The Owner transferred the Space to another User.
        UserTransferred(super::UserTransferred) => "neha.user.transferred",
        /// An Admin changed which invitation can admit a User. It carries no
        /// secret: authorized clients refresh the pending invitation from it.
        InvitationChanged(super::InvitationChanged) => "neha.invitation.changed",
        /// An Admin changed the Space's settings.
        SpaceUpdated(super::SpaceUpdated) => "neha.space.updated",
        /// An Admin changed the Space's Desktop quotas.
        SpaceQuotasUpdated(super::SpaceQuotasUpdated) => "neha.space.quotas_updated",
        /// An Admin changed the Space's concurrency limits or cleared its overrides.
        SpaceLimitsUpdated(super::SpaceLimitsUpdated) => "neha.space.limits_updated",
        /// An Admin chose the Model Auto review calls, or cleared the choice.
        SpaceReviewModel(super::SpaceReviewModel) => "neha.space.review_model",
        /// The Admin connected a Provider.
        ProviderAdded(super::ProviderAdded) => "neha.provider.added",
        /// The Admin refreshed a Provider's Models or chose their default.
        ProviderModelsUpdated(super::ProviderModelsUpdated) => "neha.provider.models_updated",
        /// The Admin changed a Provider's name, address, protocol, metadata
        /// vendor, or enabled state.
        ProviderUpdated(super::ProviderUpdated) => "neha.provider.updated",
        /// The Admin replaced a Provider's API key.
        ProviderKeyReplaced(super::ProviderKeyReplaced) => "neha.provider.key_replaced",
        /// The Admin removed a Provider and its Models.
        ProviderRemoved(super::ProviderRemoved) => "neha.provider.removed",
        /// A Bot was created.
        BotCreated(super::BotCreated) => "neha.bot.created",
        /// A Bot moved to another Computer.
        BotMoved(super::BotMoved) => "neha.bot.moved",
        /// A Bot's owner changed its file access.
        BotUpdated(super::BotUpdated) => "neha.bot.updated",
        /// A Bot's owner renamed it.
        BotRenamed(super::BotRenamed) => "neha.bot.renamed",
        /// A Bot's owner changed who else may use it.
        BotAccessChanged(super::BotAccessChanged) => "neha.bot.access.changed",
        /// A Bot was deleted.
        BotDeleted(super::BotDeleted) => "neha.bot.deleted",
        /// A Bot's owner published its public template link.
        BotTemplateLinkPublished(super::BotTemplateLinkPublished) => "neha.bot.template_link_published",
        /// A Bot's owner revoked its public template link.
        BotTemplateLinkRevoked(super::BotTemplateLinkRevoked) => "neha.bot.template_link_revoked",
        /// A Computer was created.
        ComputerCreated(super::ComputerCreated) => "neha.computer.created",
        /// A Computer's owner changed its sharing.
        ComputerUpdated(super::ComputerUpdated) => "neha.computer.updated",
        /// A Desktop's owner renamed it.
        ComputerRenamed(super::ComputerRenamed) => "neha.computer.renamed",
        /// A Desktop was deleted.
        ComputerDeleted(super::ComputerDeleted) => "neha.computer.deleted",
        /// A Computer's owner let one of their Bots use it beside its Home
        /// Computer.
        ComputerGrantAdded(super::ComputerGrantAdded) => "neha.computer.grant.added",
        /// A Computer's owner revoked that grant.
        ComputerGrantRemoved(super::ComputerGrantRemoved) => "neha.computer.grant.removed",
        /// A Local Computer's owner chose how much their Bots may do natively
        /// on that machine.
        LocalExecutionPolicySet(super::LocalExecutionPolicySet) => "neha.computer.execution_policy",
        /// A Local Computer's owner allowed one application on that machine.
        ComputerAppGrantSet(super::ComputerAppGrantSet) => "neha.computer.app_grant_set",
        /// A Local Computer's owner withdrew one application's grant.
        ComputerAppGrantRevoked(super::ComputerAppGrantRevoked) => "neha.computer.app_grant_revoked",
        /// A Local Computer's owner chose whether bringing an application to
        /// the foreground asks first.
        ComputerAppForegroundPolicySet(super::ComputerAppForegroundPolicySet) => "neha.computer.foreground_policy_set",
        /// A Chat was created.
        ChatCreated(super::ChatCreated) => "neha.chat.created",
        /// A Group was created.
        GroupCreated(super::GroupCreated) => "neha.group.created",
        /// A Group's Owner changed its name or discovery description.
        GroupUpdated(super::GroupUpdated) => "neha.group.updated",
        /// A User or Bot joined a Group.
        GroupMemberAdded(super::GroupMemberAdded) => "neha.group.member_added",
        /// A User or Bot left a Group.
        GroupMemberRemoved(super::GroupMemberRemoved) => "neha.group.member_removed",
        /// A Group was archived or restored.
        GroupArchived(super::GroupArchived) => "neha.group.archived",
        /// A Group was deleted.
        GroupDeleted(super::GroupDeleted) => "neha.group.deleted",
        /// A Group's role for a User, Bot, or everyone was set.
        GroupGrantSet(super::GroupGrantSet) => "neha.group.grant_set",
        /// A Group's role for a User, Bot, or everyone was revoked.
        GroupGrantRevoked(super::GroupGrantRevoked) => "neha.group.grant_revoked",
        /// A Bot's subscription in a Group changed.
        GroupBotSubscriptionSet(super::GroupBotSubscriptionSet) => "neha.group.bot_subscription_set",
        /// A Group's aggregate state changed without exposing a Run.
        GroupStateChanged(super::GroupStateChanged) => "neha.group.state_changed",
        /// A Group chose the Board its Tasks use.
        GroupBoardSet(super::GroupBoardSet) => "neha.group.board_set",
        /// A Group saved its shared Markdown Canvas.
        GroupCanvasSaved(super::GroupCanvasSaved) => "neha.group.canvas_saved",
        /// A Thread was archived or restored.
        ThreadArchived(super::ThreadArchived) => "neha.thread.archived",
        /// A Task was created.
        TaskCreated(super::TaskCreated) => "neha.task.created",
        /// A Task's labels, assignee, or dependencies changed.
        TaskUpdated(super::TaskUpdated) => "neha.task.updated",
        /// A Task entered another lifecycle state.
        TaskStateChanged(super::TaskStateChanged) => "neha.task.state_changed",
        /// A Board was created.
        BoardCreated(super::BoardCreated) => "neha.board.created",
        /// A Board's name, claimants, or labels changed.
        BoardUpdated(super::BoardUpdated) => "neha.board.updated",
        /// A Board granted a role to a User, Bot, or everyone.
        BoardGrantSet(super::BoardGrantSet) => "neha.board.grant_set",
        /// A Board revoked a Grant.
        BoardGrantRevoked(super::BoardGrantRevoked) => "neha.board.grant_revoked",
        /// A Board was archived or restored.
        BoardArchived(super::BoardArchived) => "neha.board.archived",
        /// A Board writer saved the Board's Canvas.
        BoardCanvasSaved(super::BoardCanvasSaved) => "neha.board.canvas_saved",
        /// A Board was deleted.
        BoardDeleted(super::BoardDeleted) => "neha.board.deleted",
        /// A Message was added to a Chat or Group.
        MessageAdded(super::MessageAdded) => "neha.message.added",
        /// A File was added to a Chat, Group, or Board.
        FileAdded(super::FileAdded) => "neha.file.added",
        /// A File was removed from a Board's Library.
        FileDeleted(super::FileDeleted) => "neha.file.deleted",
        /// A Bot created a Page in a Chat.
        PageCreated(super::PageCreated) => "neha.page.created",
        /// A Bot saved a Page in a Chat.
        PageSaved(super::PageSaved) => "neha.page.saved",
        /// A Page's owner renamed it.
        PageRenamed(super::PageRenamed) => "neha.page.renamed",
        /// A Page's owner changed who may read it.
        PageAccessChanged(super::PageAccessChanged) => "neha.page.access.changed",
        /// A Page's owner deleted it.
        PageDeleted(super::PageDeleted) => "neha.page.deleted",
        /// A Page's ownership moved to the Space Owner as a read-only archive.
        PageTransferred(super::PageTransferred) => "neha.page.transferred",
        /// A Page outlived its author Bot as another User's read-only archive.
        PageArchived(super::PageArchived) => "neha.page.archived",
        /// A Page's owner enabled a public read-only link.
        PagePublicLinkEnabled(super::PagePublicLinkEnabled) => "neha.page.public_link_enabled",
        /// A Page's owner revoked the Page's public link.
        PagePublicLinkRevoked(super::PagePublicLinkRevoked) => "neha.page.public_link_revoked",
        /// A run entered its Bot's queue.
        RunQueued(super::RunQueued) => "neha.run.queued",
        /// A run started.
        RunStarted(super::RunStarted) => "neha.run.started",
        /// The directory a run works in.
        RunContext(super::RunContext) => "neha.run.context",
        /// The file access a run's actions carry, fixed when it starts.
        RunAccess(super::RunAccess) => "neha.run.access",
        /// A run finished.
        RunFinished(super::RunFinished) => "neha.run.finished",
        /// A run completed one step.
        RunStep(super::RunStep) => "neha.run.step",
        /// A run started one action.
        ActionStarted(super::ActionStarted) => "neha.action.started",
        /// A run finished one action.
        ActionFinished(super::ActionFinished) => "neha.action.finished",
        /// The Model's reply for one step, with the calls it asked to run.
        RunReply(super::RunReply) => "neha.run.reply",
        /// A User Message joined the Run that was already working.
        RunSteered(super::RunSteered) => "neha.run.steered",
        /// One Subagent tool call's exact answer.
        SubagentAnswered(super::SubagentAnswered) => "neha.subagent.answered",
        /// A run waits for the acting User to allow or deny an action.
        ApprovalRequested(Box<super::ApprovalRequested>) => "neha.approval.requested",
        /// The acting User answered an approval.
        ApprovalDecided(super::ApprovalDecided) => "neha.approval.decided",
        /// An unattended run's approval expired without an answer.
        ApprovalExpired(super::ApprovalExpired) => "neha.approval.expired",
        /// A lasting rule about what a Bot may do without asking.
        RuleAdded(super::RuleAdded) => "neha.rule.added",
        /// A lasting rule was removed.
        RuleRemoved(super::RuleRemoved) => "neha.rule.removed",
        /// A skill entered a library.
        SkillAdded(super::SkillAdded) => "neha.skill.added",
        /// A skill's contents changed without leaving its library.
        SkillUpdated(super::SkillUpdated) => "neha.skill.updated",
        /// A skill left its library.
        SkillRemoved(super::SkillRemoved) => "neha.skill.removed",
        /// A Bot may use a skill.
        BotSkillEnabled(super::BotSkillEnabled) => "neha.bot.skill.enabled",
        /// A Bot no longer uses a skill.
        BotSkillDisabled(super::BotSkillDisabled) => "neha.bot.skill.disabled",
        /// An MCP server was connected.
        McpServerAdded(super::McpServerAdded) => "neha.mcp.server.added",
        /// An MCP server's address or credential changed.
        McpServerUpdated(super::McpServerUpdated) => "neha.mcp.server.updated",
        /// An MCP server was disconnected.
        McpServerRemoved(super::McpServerRemoved) => "neha.mcp.server.removed",
        /// A server's package declared that its tools need a sign-in.
        McpServerAuthRequired(super::McpServerAuthRequired) => "neha.mcp.server.auth_required",
        /// An Admin preconfigured the OAuth client a server signs in with.
        McpOAuthClientSet(super::McpOAuthClientSet) => "neha.mcp.oauth_client.set",
        /// An Admin removed a server's preconfigured OAuth client.
        McpOAuthClientCleared(super::McpOAuthClientCleared) => "neha.mcp.oauth_client.cleared",
        /// A Bot may call an MCP server's tools.
        BotMcpEnabled(super::BotMcpEnabled) => "neha.bot.mcp.enabled",
        /// A Bot may no longer call an MCP server's tools.
        BotMcpDisabled(super::BotMcpDisabled) => "neha.bot.mcp.disabled",
        /// A package was installed.
        PluginInstalled(super::PluginInstalled) => "neha.plugin.installed",
        /// An installed package was replaced in place.
        PluginUpdated(super::PluginUpdated) => "neha.plugin.updated",
        /// A package was removed.
        PluginRemoved(super::PluginRemoved) => "neha.plugin.removed",
        /// The Space offers a package.
        PluginEnabled(super::PluginEnabled) => "neha.plugin.enabled",
        /// The Space no longer offers a package.
        PluginDisabled(super::PluginDisabled) => "neha.plugin.disabled",
        /// What a package's install skipped, one line each.
        PluginReported(super::PluginReported) => "neha.plugin.reported",
        /// A Bot learned a memory entry.
        MemoryAdded(super::MemoryAdded) => "neha.memory.added",
        /// A Bot's memory entry was removed.
        MemoryRemoved(super::MemoryRemoved) => "neha.memory.removed",
        /// A memory tool call answered its Bot.
        MemoryAnswered(super::MemoryAnswered) => "neha.memory.answered",
        /// A Bot compacted a span of a Chat's Messages into a summary.
        ChatCompacted(super::Compacted) => "neha.chat.compacted",
        /// A Bot replaced the plan of one run.
        RunPlanned(super::RunPlanned) => "neha.run.planned",
        /// A Bot or User replaced the work progress of one work surface.
        PlanUpdated(super::PlanUpdated) => "neha.work_plan.updated",
        /// A Bot asked the acting User for a Vault entry.
        VaultRequested(super::VaultRequested) => "neha.vault.requested",
        /// The acting User saved a Vault entry.
        VaultSaved(super::VaultSaved) => "neha.vault.saved",
        /// A Vault tool call answered its Bot.
        VaultAnswered(super::VaultAnswered) => "neha.vault.answered",
        /// The acting User declined a Vault request.
        VaultDeclined(super::VaultDeclined) => "neha.vault.declined",
        /// An unattended run's credential request expired without an answer.
        CredentialExpired(super::CredentialExpired) => "neha.credential.expired",
        /// A Vault entry was removed.
        VaultRemoved(super::VaultRemoved) => "neha.vault.removed",
        /// A Bot used a Vault entry in a Computer action.
        VaultUsed(super::VaultUsed) => "neha.vault.used",
        /// The acting User changed a Vault entry's metadata.
        VaultUpdated(super::VaultUpdated) => "neha.vault.updated",
        /// The acting User answered a credential request with an entry they
        /// already hold.
        VaultRequestGranted(super::VaultRequestGranted) => "neha.vault.request_granted",
        /// A User took control of a screen, gave it back, or lost it.
        ScreenControl(super::ScreenControl) => "neha.computer.control",
        /// A run stood aside for a User's screen control or takeover request.
        RunWaiting(super::RunWaiting) => "neha.run.waiting",
        /// A run that stood aside resumed its work.
        RunResumed(super::RunResumed) => "neha.run.resumed",
        /// A Bot asked the acting User a Question.
        QuestionRequested(super::QuestionRequested) => "neha.question.requested",
        /// The acting User answered or skipped a Question.
        QuestionDecided(super::QuestionDecided) => "neha.question.decided",
        /// An unattended run's Question expired without an answer.
        QuestionExpired(super::QuestionExpired) => "neha.question.expired",
        /// A User created Automation.
        AutomationAdded(super::AutomationAdded) => "neha.automation.added" | "neha.standing_work.added",
        /// A User changed Automation.
        AutomationUpdated(super::AutomationUpdate) => "neha.automation.updated" | "neha.standing_work.updated",
        /// A User removed Automation.
        AutomationRemoved(super::AutomationRemoved) => "neha.automation.removed" | "neha.standing_work.removed",
        /// An Automation reached one of its scheduled times.
        AutomationFired(super::AutomationFired) => "neha.automation.fired" | "neha.standing_work.fired",
        /// A Watcher recorded the output fingerprint it checked.
        AutomationFingerprint(super::AutomationFingerprint) => "neha.automation.fingerprint" | "neha.standing_work.fingerprint",
        /// Automation paused itself after consecutive failed runs.
        AutomationAutoPaused(super::AutomationAutoPaused) => "neha.automation.auto_paused" | "neha.standing_work.auto_paused",
        /// A Member's Automation stopped because its Bot owner left.
        AutomationStopped(super::AutomationStopped) => "neha.automation.stopped" | "neha.standing_work.stopped",
        /// A User changed a notification mute.
        NotificationMuted(super::NotificationMuted) => "neha.notification.muted",
        /// A Bot attached a soft summon to its final Message.
        SummonAdded(super::SummonAdded) => "neha.summon.added",
        /// A User dismissed a summon or blocked Task for themselves.
        SummonDismissed(super::SummonDismissed) => "neha.summon.dismissed",
        /// A User changed how a Message behaves while its Bot's Run works.
        UserInFlightMode(super::UserInFlightMode) => "neha.user.in_flight_mode",
        /// A User changed how often a Bot asks before acting.
        UserApprovalMode(super::UserApprovalMode) => "neha.user.approval_mode",
        /// A User changed their personal web search configuration.
        UserWebSearchSet(super::UserWebSearchSet) => "neha.user.web_search_set",
        /// A User chose the Bot that is their default entry point.
        UserPrimaryBotSet(super::UserPrimaryBotSet) => "neha.user.primary_bot_set",
        /// A User added a plain-language approval exception.
        ApprovalExceptionAdded(super::ApprovalExceptionAdded) => "neha.approval_exception.added",
        /// A User removed a plain-language approval exception.
        ApprovalExceptionRemoved(super::ApprovalExceptionRemoved) => "neha.approval_exception.removed",
        /// A User turned a plain-language approval exception on or off.
        ApprovalExceptionToggled(super::ApprovalExceptionToggled) => "neha.approval_exception.toggled",
        /// A User or Space Admin toggled or reset an experimental (Labs) feature flag.
        LabsFlagSet(super::LabsFlagSet) => "neha.labs.set",
    }
}
