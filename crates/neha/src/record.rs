//! Record events.
//!
//! Every change to a Space enters the record as an event. An event carries a
//! global sequence number, the actor that wrote it, and the data of the kind
//! it names.

use ts_rs::TS;

use serde::{Deserialize, Serialize};

use crate::event::EventClass;
use crate::file::{MAX_FILE_BYTES, is_sha256};
use crate::id::Id;
use crate::memory::{MemoryKind, MemoryScope, MemorySourceKind};
use crate::seq::Seq;
use crate::surface::StoredWebSearchConfig;
use crate::time::Timestamp;
use crate::vault;

mod data {
    mod approvals;
    mod automation;
    mod board;
    mod group;
    mod question;
    mod run;
    mod summon;
    mod thread;
    mod vault;

    pub(crate) use approvals::decode_approval_requested;
    pub use approvals::{
        ApprovalApp, ApprovalDecided, ApprovalExpired, ApprovalReason, ApprovalRequested,
        ApprovalScope, Caution, MAX_OUTGOING_DRAFT_BODY_BYTES, MAX_OUTGOING_DRAFT_LINK_BYTES,
        MAX_OUTGOING_DRAFT_SUBJECT_BYTES, MAX_OUTGOING_DRAFT_TO_BYTES, OUTGOING_DRAFT_FIELDS,
        OutgoingDraft, OutgoingDraftBinding, OutgoingDraftKind, OutgoingDraftSpec,
        OutgoingDraftValues, PROTECTED_OUTGOING_DRAFT_KEYS, PinnedMcpUrlApproval,
        apply_outgoing_draft_override,
    };
    pub use automation::{
        AutomationAdded, AutomationAutoPaused, AutomationDaily, AutomationFingerprint,
        AutomationFired, AutomationMonthly, AutomationOutcome, AutomationRemoved,
        AutomationSchedule, AutomationSkipReason, AutomationStopped, AutomationTrigger,
        AutomationUpdate, AutomationWatch, AutomationWebhook, AutomationWeekday, AutomationWeekly,
        AutomationWorkdays, MAX_AUTOMATION_NAME_BYTES, MAX_AUTOMATION_PROMPT_BYTES,
        MIN_AUTOMATION_INTERVAL_SECONDS, WebhookAuthMode, parse_automation_time,
    };
    pub use board::{
        BoardArchived, BoardCanvasSaved, BoardCreated, BoardDeleted, BoardGrantRevoked,
        BoardGrantSet, BoardUpdated, MAX_BOARD_CANVAS_BYTES, MAX_TASK_REASON_CHARS,
        MAX_TASK_TITLE_CHARS, TaskCreated, TaskState, TaskStateChanged, TaskTransitionSource,
        TaskUpdated, fallback_task_card_title, validate_task_reason, validate_task_title,
    };
    pub use group::{
        GroupArchived, GroupBoardSet, GroupBotSubscription, GroupBotSubscriptionSet,
        GroupCanvasSaved, GroupCreated, GroupDeleted, GroupGrantRevoked, GroupGrantSet,
        GroupMemberAdded, GroupMemberRef, GroupMemberRemoved, GroupPrincipal, GroupRole,
        GroupStateChanged, GroupUpdated, MAX_GROUP_CANVAS_BYTES,
    };
    pub use question::{
        QuestionAnswer, QuestionDecided, QuestionDecision, QuestionExpired, QuestionField,
        QuestionFieldAnswer, QuestionFieldKind, QuestionInput, QuestionRequested,
    };
    pub use run::{
        ActionFinished, ActionRefusalReason, ActionStarted, ActionStatus, ControlAnswer,
        MAX_CONTROL_REQUEST_TEXT_BYTES, MAX_PLAN_ENTRIES, MAX_PLAN_NOTE_CHARS,
        MAX_PLAN_TITLE_BYTES, MAX_RESUME_INSTRUCTION_BYTES, PlanEntry, PlanState, PlanUpdated,
        RecordedCall, RunAccess, RunComputerAccess, RunContext, RunFinished, RunOrigin, RunPlanned,
        RunQueued, RunReply, RunResumeReason, RunResumed, RunStarted, RunStatus, RunSteered,
        RunStep, RunStopCause, RunWaitReason, RunWaiting, ScreenControl, ScreenControlAction,
        ShellOutput, SkippedCall, SubagentAnswered,
    };
    pub use summon::{
        MAX_SUMMON_REASON_CHARS, MAX_SUMMON_TARGETS, SummonAdded, SummonDismissed, SummonKind,
        validate_summon_reason,
    };
    pub use thread::{ThreadArchiveSource, ThreadArchived};
    pub use vault::{
        CredentialExpired, VaultAnswered, VaultDeclined, VaultRemoved, VaultRequestGranted,
        VaultRequested, VaultSaved, VaultUpdated, VaultUsed,
    };
}

use data::decode_approval_requested;
pub use data::{
    ActionFinished, ActionRefusalReason, ActionStarted, ActionStatus, ApprovalApp, ApprovalDecided,
    ApprovalExpired, ApprovalReason, ApprovalRequested, ApprovalScope, AutomationAdded,
    AutomationAutoPaused, AutomationDaily, AutomationFingerprint, AutomationFired,
    AutomationMonthly, AutomationOutcome, AutomationRemoved, AutomationSchedule,
    AutomationSkipReason, AutomationStopped, AutomationTrigger, AutomationUpdate, AutomationWatch,
    AutomationWebhook, AutomationWeekday, AutomationWeekly, AutomationWorkdays, BoardArchived,
    BoardCanvasSaved, BoardCreated, BoardDeleted, BoardGrantRevoked, BoardGrantSet, BoardUpdated,
    Caution, ControlAnswer, CredentialExpired, GroupArchived, GroupBoardSet, GroupBotSubscription,
    GroupBotSubscriptionSet, GroupCanvasSaved, GroupCreated, GroupDeleted, GroupGrantRevoked,
    GroupGrantSet, GroupMemberAdded, GroupMemberRef, GroupMemberRemoved, GroupPrincipal, GroupRole,
    GroupStateChanged, GroupUpdated, MAX_AUTOMATION_NAME_BYTES, MAX_AUTOMATION_PROMPT_BYTES,
    MAX_BOARD_CANVAS_BYTES, MAX_CONTROL_REQUEST_TEXT_BYTES, MAX_GROUP_CANVAS_BYTES,
    MAX_OUTGOING_DRAFT_BODY_BYTES, MAX_OUTGOING_DRAFT_LINK_BYTES, MAX_OUTGOING_DRAFT_SUBJECT_BYTES,
    MAX_OUTGOING_DRAFT_TO_BYTES, MAX_PLAN_ENTRIES, MAX_PLAN_NOTE_CHARS, MAX_PLAN_TITLE_BYTES,
    MAX_RESUME_INSTRUCTION_BYTES, MAX_SUMMON_REASON_CHARS, MAX_SUMMON_TARGETS,
    MAX_TASK_REASON_CHARS, MAX_TASK_TITLE_CHARS, MIN_AUTOMATION_INTERVAL_SECONDS,
    OUTGOING_DRAFT_FIELDS, OutgoingDraft, OutgoingDraftBinding, OutgoingDraftKind,
    OutgoingDraftSpec, OutgoingDraftValues, PROTECTED_OUTGOING_DRAFT_KEYS, PinnedMcpUrlApproval,
    PlanEntry, PlanState, PlanUpdated, QuestionAnswer, QuestionDecided, QuestionDecision,
    QuestionExpired, QuestionField, QuestionFieldAnswer, QuestionFieldKind, QuestionInput,
    QuestionRequested, RecordedCall, RunAccess, RunComputerAccess, RunContext, RunFinished,
    RunOrigin, RunPlanned, RunQueued, RunReply, RunResumeReason, RunResumed, RunStarted, RunStatus,
    RunSteered, RunStep, RunStopCause, RunWaitReason, RunWaiting, ScreenControl,
    ScreenControlAction, ShellOutput, SkippedCall, SubagentAnswered, SummonAdded, SummonDismissed,
    SummonKind, TaskCreated, TaskState, TaskStateChanged, TaskTransitionSource, TaskUpdated,
    ThreadArchiveSource, ThreadArchived, VaultAnswered, VaultDeclined, VaultRemoved,
    VaultRequestGranted, VaultRequested, VaultSaved, VaultUpdated, VaultUsed, WebhookAuthMode,
    apply_outgoing_draft_override, fallback_task_card_title, parse_automation_time,
    validate_summon_reason, validate_task_reason, validate_task_title,
};

#[path = "record/data/mcp.rs"]
mod mcp;
pub use mcp::{
    BotMcpDisabled, BotMcpEnabled, MAX_MCP_ARG_BYTES, MAX_MCP_ARGS, MAX_MCP_ARGS_BYTES,
    MAX_MCP_COMMAND_BYTES, MAX_MCP_CWD_BYTES, MAX_MCP_ENV, MAX_MCP_ENV_BYTES,
    MAX_MCP_ENV_NAME_BYTES, MAX_MCP_ENV_VALUE_BYTES, MAX_MCP_NAME_BYTES, MAX_OAUTH_CLIENT_ID_BYTES,
    MAX_OAUTH_CLIENT_SCOPES_BYTES, McpOAuthClientCleared, McpOAuthClientSet, McpScope,
    McpServerAdded, McpServerAuthRequired, McpServerRemoved, McpServerUpdated, McpTransport,
    OAuthTokenAuthMethod, StdioServer, normalize_relative, normalize_stdio_command,
    symbolic_working_directory_stays_inside, valid_mcp_env_name, valid_oauth_client_id,
    valid_oauth_scopes,
};

#[path = "record/data/page.rs"]
mod page;
pub use page::{
    MAX_PAGE_BYTES, MAX_PAGE_PEOPLE, MAX_PAGE_TITLE_BYTES, PAGE_CARD_KIND, PAGE_MEDIA_TYPE,
    PageAccess, PageAccessChanged, PageArchived, PageCardReference, PageCreated, PageDeleted,
    PageError, PagePublicLinkEnabled, PagePublicLinkRevoked, PageRenamed, PageSaved,
    PageTransferred, check_page_title,
};

#[path = "record/data/card.rs"]
mod card;
pub use card::{
    ACTION_CARD_KIND, ActionCardInput, ActionTarget, BOT_TEMPLATE_CARD_KIND, BoardOpen,
    BotTemplateCardMode, BotTemplateCardReference, GroupOpen, INVITATION_CARD_KIND,
    InvitationCardReference, MAX_ACTION_DESCRIPTION_CHARS, MAX_ACTION_LABEL_CHARS,
    MAX_ACTION_PLUGIN_CHARS, MAX_INVITATION_LABEL_CHARS, MAX_LANDING_TITLE_CHARS,
    MAX_SKILL_SAVE_DESCRIPTION_CHARS, MAX_SKILL_SAVE_SCRIPT_NAMES, MAX_SKILL_SAVE_STEP_CHARS,
    MAX_SKILL_SAVE_SUMMARY_STEPS, MAX_SKILL_SAVE_TITLE_CHARS, PluginsTab, SKILL_SAVE_CARD_KIND,
    SettingsSection, SkillSaveCardReference, SkillSaveCardState, SkillSaveReason, TASK_CARD_KIND,
    TaskCardReference,
};

#[path = "record/data/task_status_card.rs"]
mod task_status_card;
pub use task_status_card::{
    MAX_TASK_DETAIL_COMPLETED, MAX_TASK_DETAIL_FAILURE_REASON_CHARS, MAX_TASK_DETAIL_ITEM_CHARS,
    MAX_TASK_DETAIL_LINK_LABEL_CHARS, MAX_TASK_DETAIL_LINK_URL_CHARS, MAX_TASK_DETAIL_NEXT_STEPS,
    MAX_TASK_LIST_ITEMS, MAX_TASK_LIST_TITLE_CHARS, MAX_TASK_LIST_TOTAL_COUNT,
    MAX_TASK_STATUS_NOTE_CHARS, MIN_TASK_LIST_ITEMS, TASK_DETAIL_CARD_KIND, TASK_LIST_CARD_KIND,
    TaskDetailCardInput, TaskDetailCompletedItem, TaskDetailFailure, TaskDetailLink,
    TaskDetailNextStep, TaskDetailNextStepOwner, TaskListCardInput, TaskListCardItem,
    TaskListCardItemKind, check_strict_text, validate_task_status_link_url,
};

#[path = "record/data/bot_template.rs"]
mod bot_template;
pub use bot_template::{BotTemplateLinkError, BotTemplateLinkPublished, BotTemplateLinkRevoked};

#[path = "record/data/view_card.rs"]
mod view_card;
pub use view_card::{
    MAX_VIEW_CARD_ACTIONS, MAX_VIEW_CARD_BYTES, MAX_VIEW_CARD_DEPTH,
    MAX_VIEW_CARD_DETAIL_LABEL_CHARS, MAX_VIEW_CARD_IMAGES, MAX_VIEW_CARD_LABEL_CHARS,
    MAX_VIEW_CARD_NODES, MAX_VIEW_CARD_NOTE_CHARS, MAX_VIEW_CARD_PROMPT_CHARS,
    MAX_VIEW_CARD_ROW_ITEMS, MAX_VIEW_CARD_SUBTITLE_CHARS, MAX_VIEW_CARD_TABS,
    MAX_VIEW_CARD_TEXT_CHARS, MAX_VIEW_CARD_TITLE_CHARS, MAX_VIEW_CARD_URL_CHARS,
    MAX_VIEW_CARD_VALUE_CHARS, MIN_VIEW_CARD_ROW_ITEMS, MIN_VIEW_CARD_TABS, VIEW_CARD_KIND,
    ViewCardAction, ViewCardBadgeTone, ViewCardInput, ViewCardMeterTone, ViewCardNode, ViewCardTab,
    ViewCardTone, clean_display_text, is_bidi_or_zero_width, validate_external_url,
};

#[path = "record/data/widget_card.rs"]
mod widget_card;
pub use widget_card::{
    DEFAULT_WIDGET_HEIGHT, MAX_WIDGET_DESCRIPTION_CHARS, MAX_WIDGET_HEIGHT, MAX_WIDGET_HTML_BYTES,
    MAX_WIDGET_LIBS, MAX_WIDGET_TITLE_CHARS, MIN_WIDGET_HEIGHT, PromoteWidgetResult,
    WIDGET_CARD_KIND, WIDGET_MIME_TYPE, WidgetCardInput, WidgetLib, WidgetTheme,
    is_widget_media_type, validate_widget_html,
};

mod kinds;
pub use kinds::{EventData, EventKind};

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

impl EventKind {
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
            | Self::PageArchived
            // A public link lets anyone with it read a Page: a reader that
            // does not know the link cannot know who may read, so it must stop.
            | Self::PagePublicLinkEnabled
            | Self::PagePublicLinkRevoked
            // A template link lets anyone with it read a Bot template: a
            // reader that does not know the link cannot know who may read, so
            // it must stop.
            | Self::BotTemplateLinkPublished
            | Self::BotTemplateLinkRevoked => EventClass::Authority,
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
            Self::RunPlanned | Self::PlanUpdated | Self::PluginReported => {
                EventClass::Presentation
            }
            // A preconfigured sign-in client changes only how a person signs
            // in: a reader that does not know it offers dynamic registration
            // and reads on, and it grants no access by itself.
            Self::McpOAuthClientSet | Self::McpOAuthClientCleared => EventClass::Presentation,
            // A lazy-auth declaration changes only whether a client shows the
            // sign-in hint and discovers tools early: a reader that does not
            // know it keeps the server and reads on.
            Self::McpServerAuthRequired => EventClass::Presentation,
            // A Vault event decides nothing about access or work on its own:
            // a reader that does not know it shows no card and reads on.
            Self::VaultRequested
            | Self::VaultSaved
            | Self::VaultAnswered
            | Self::VaultDeclined
            | Self::VaultRemoved
            | Self::VaultUsed
            | Self::VaultUpdated
            | Self::VaultRequestGranted => EventClass::Presentation,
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
            Self::AutomationAdded
            | Self::AutomationUpdated
            | Self::AutomationRemoved
            | Self::AutomationFired
            | Self::AutomationFingerprint
            | Self::AutomationAutoPaused
            | Self::AutomationStopped => EventClass::Presentation,
            // Steps and actions decide which work may run again and what a
            // budget counted: a reader that does not know them must stop.
            Self::RunContext
            | Self::RunAccess
            | Self::RunStep
            | Self::ActionStarted
            | Self::ActionFinished
            | Self::RunReply
            | Self::RunSteered
            | Self::SubagentAnswered
            | Self::ApprovalRequested
            | Self::ApprovalDecided
            | Self::RuleAdded
            | Self::RuleRemoved
            | Self::SkillAdded
            | Self::SkillUpdated
            | Self::SkillRemoved
            | Self::BotSkillEnabled
            | Self::BotSkillDisabled
            | Self::McpServerAdded
            | Self::McpServerUpdated
            | Self::McpServerRemoved
            | Self::BotMcpEnabled
            | Self::BotMcpDisabled
            | Self::PluginInstalled
            | Self::PluginUpdated
            | Self::PluginRemoved
            | Self::PluginEnabled
            | Self::PluginDisabled => EventClass::Authority,
            Self::UserJoined
            | Self::UserRemoved
            | Self::UserUpdated
            | Self::UserTransferred
            | Self::SpaceUpdated
            | Self::SpaceQuotasUpdated
            | Self::SpaceLimitsUpdated
            | Self::ProviderAdded
            | Self::ProviderUpdated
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
            | Self::ComputerGrantAdded
            | Self::ComputerGrantRemoved
            | Self::ChatCreated
            | Self::GroupCreated
            | Self::GroupMemberAdded
            | Self::GroupMemberRemoved
            | Self::GroupArchived
            | Self::GroupDeleted
            | Self::GroupGrantSet
            | Self::GroupGrantRevoked
            | Self::GroupBotSubscriptionSet
            | Self::GroupBoardSet
            | Self::GroupCanvasSaved
            | Self::ThreadArchived
            | Self::GroupUpdated
            | Self::BoardCreated
            | Self::BoardUpdated
            | Self::BoardGrantSet
            | Self::BoardGrantRevoked
            | Self::BoardArchived
            | Self::BoardCanvasSaved
            | Self::BoardDeleted
            | Self::FileDeleted
            | Self::TaskCreated
            | Self::TaskUpdated
            | Self::TaskStateChanged => EventClass::Authority,
            // The review Model is a Space setting: a reader that does not
            // know the choice would show the wrong reviewer and must stop.
            Self::SpaceReviewModel => EventClass::Authority,
            Self::GroupStateChanged => EventClass::Presentation,
            // Execution policy grants or withdraws the owner's permission to
            // run actions natively on a Local Computer. A reader that does not
            // know it must stop rather than assume the machine's policy.
            Self::LocalExecutionPolicySet => EventClass::Authority,
            // An application grant or foreground policy grants or withdraws
            // the owner's permission to observe and operate one application on
            // a Local Computer. A reader that does not know it must stop
            // rather than assume the application was allowed.
            Self::ComputerAppGrantSet
            | Self::ComputerAppGrantRevoked
            | Self::ComputerAppForegroundPolicySet => EventClass::Authority,
            Self::NotificationMuted | Self::SummonAdded | Self::SummonDismissed => {
                EventClass::Presentation
            }
            // How a Message behaves decides no right to read or act: a reader
            // that does not know the preference keeps the default and reads on.
            Self::UserInFlightMode => EventClass::Presentation,
            // How much a User lets a Bot do without asking decides no right
            // either: a reader that does not know the preference keeps the
            // default and asks as it always did.
            Self::UserApprovalMode => EventClass::Presentation,
            // A personal web search configuration decides no right either: a
            // reader that does not know it keeps the default and reads on.
            Self::UserWebSearchSet => EventClass::Presentation,
            // Which Bot a User opens first decides no right either: it is a
            // pointer into Bots the User already owns, and a reader that does
            // not know it keeps the order it already had.
            Self::UserPrimaryBotSet => EventClass::Presentation,
            // Approval exceptions decide only how a Bot asks their User:
            // a reader that does not know them keeps the default and reads on.
            Self::ApprovalExceptionAdded
            | Self::ApprovalExceptionRemoved
            | Self::ApprovalExceptionToggled => EventClass::Presentation,
            // Experimental (Labs) toggles opt Users or Spaces into additive
            // features; an older reader skips them safely and keeps defaults.
            Self::LabsFlagSet => EventClass::Presentation,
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

    /// Uses a specific supported version of the kind's payload.
    #[must_use]
    pub fn at_version(mut self, version: u16) -> Self {
        self.version = version;
        self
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

/// The first version of every event kind.
pub const KIND_VERSION: u16 = 1;

/// The version of the owner's answer that allows a Bot full access.
///
/// Full access takes the machine user's own rights, so the record keeps the
/// answer that widened it: a record written before this version replays as
/// granted, and the owner turns full access on again with an explicit answer.
pub const FULL_ACCESS_CONSENT_VERSION: u16 = 1;

impl EventKind {
    /// Returns the maximum version of this kind this build reads and writes.
    #[must_use]
    pub const fn supported_version(self) -> u16 {
        match self {
            // Version 3 adds the safety metadata on a skill's scripts
            // (`external_read`, `always_ask`, `read_only`, `outgoing_draft`). A
            // reader that predates it refuses the event instead of silently
            // dropping the metadata and running a script without its approval
            // gate or its read-only hint.
            Self::SkillAdded | Self::SkillUpdated => 3,
            // Version 2 adds the package's MCP outgoing-draft declarations
            // (or its forced-approval marker). A reader that predates them
            // refuses the event instead of silently running the tool without
            // its draft gate; the MCP server events it accompanies carry the
            // same version so no component lands alone.
            // Version 3 adds the Bot credential marker to an MCP server
            // update. A reader that predates it refuses the event instead of
            // failing to decode its payload.
            Self::PluginInstalled | Self::PluginUpdated | Self::McpServerAdded => 2,
            Self::McpServerUpdated => 3,
            // Version 2 added the app Card's server and sandbox permissions.
            // Version 3 adds the app context a Message carries for its Run. A
            // reader that predates either refuses the event as a newer version
            // instead of reporting its payload corrupt.
            // Version 4 adds the Automation a Message came from.
            // Version 5 adds the ordered `files` list for a Message carrying
            // several Files; `file` stays the first of them.
            // Version 6 adds the external chat channel that delivered a User
            // Message. A reader that predates it refuses the event instead of
            // silently dropping the attribution. All supported online readers
            // understand the field; old events still decode without it.
            Self::MessageAdded => 6,
            // Version 2 carries the editable outgoing draft of an approval
            // that sends externally; a reader that predates it refuses the
            // event instead of silently dropping the User's edits.
            Self::ApprovalRequested => 2,
            // Version 3 marks a first-use answer from an owner wake, which
            // settles the Bot's Local first-use consent. A reader that
            // predates it refuses the event instead of replaying the
            // historical one-Run scope; writers wait for schema 75.
            Self::ApprovalDecided => 3,
            // Version 2 added the schema-shaped fields to the three Vault
            // events: a template, a custom schema, non-secret values, a card's
            // defaults, and the one-off run an entry belongs to. A reader that
            // predates them refuses the event instead of decoding it wrong.
            Self::VaultRequested | Self::VaultSaved | Self::VaultUpdated => 2,
            // Version 2 adds whether configuration chose the Run's working
            // directory. A reader that predates it refuses the event instead
            // of failing to decode its payload.
            Self::RunContext => 2,
            // Version 2 adds the Hosted Computer's desktop resolution and
            // version 3 a Local Computer's update policy. A reader that
            // predates either refuses the event instead of hydrating the
            // standard tier or asking over the setting the Space holds.
            Self::ComputerUpdated => 3,
            // Version 2 adds a `workdays` trigger to an Automation schedule and
            // version 3 a `webhook` trigger. A reader that predates either
            // refuses the event instead of failing to decode its payload.
            Self::AutomationAdded | Self::AutomationUpdated => 3,
            // Version 2 adds `TaskState::Draft` and readable Task `title` /
            // `clear_title`. Writers stay on version 1 until
            // `UNIFIED_GROUP_TASK_SCHEMA_VERSION` contracts.
            // Version 3 adds `TaskState::Paused`; writers wait for
            // `PAUSED_TASK_SCHEMA_VERSION`.
            Self::TaskCreated | Self::TaskUpdated => 2,
            Self::TaskStateChanged => 3,
            // Version 2 adds `RunFinished.stop_cause`; writers wait for
            // `PAUSED_TASK_SCHEMA_VERSION`.
            Self::RunFinished => 2,
            // Version 2 marks an explicit owner Computer Grant (and revoke)
            // that settles (or clears) Local first-use consent for that Bot.
            // Pairing auto-grants and mixed-version rollouts keep version 1
            // until `BACKGROUND_PROCESS_ORIGIN_RUN_SCHEMA_VERSION` contracts.
            Self::ComputerGrantAdded | Self::ComputerGrantRemoved => 2,
            _ => KIND_VERSION,
        }
    }

    /// Checks that a version may carry this payload.
    ///
    /// Writers and readers share this check so a record cannot be accepted at
    /// append time and then fail an older or newer reader's schema.
    pub fn check_version(
        self,
        version: u16,
        data: &serde_json::Value,
    ) -> Result<(), EventDataError> {
        if version == 0 {
            return Err(EventDataError::Data(
                "an event version starts at 1".to_owned(),
            ));
        }
        if version > self.supported_version() {
            return Err(EventDataError::Version(version));
        }
        if self == Self::SkillAdded
            && version == 1
            && data.as_object().is_some_and(|added| {
                added.contains_key("references") || added.contains_key("assets")
            })
        {
            return Err(EventDataError::Data(
                "a skill with references or assets requires version 2".to_owned(),
            ));
        }
        if matches!(self, Self::SkillAdded | Self::SkillUpdated)
            && version < 3
            && data
                .as_object()
                .and_then(|event| event.get("scripts"))
                .and_then(serde_json::Value::as_array)
                .is_some_and(|scripts| {
                    scripts.iter().any(|script| {
                        script.get("external_read").is_some()
                            || script.get("always_ask").is_some()
                            || script.get("read_only").is_some()
                            || script.get("outgoing_draft").is_some()
                    })
                })
        {
            return Err(EventDataError::Data(
                "a skill whose scripts carry safety metadata requires version 3".to_owned(),
            ));
        }
        if matches!(self, Self::PluginInstalled | Self::PluginUpdated)
            && version < 2
            && data.as_object().is_some_and(|plugin| {
                plugin
                    .get("mcp_outgoing_drafts")
                    .is_some_and(|drafts| !drafts.is_null())
                    || plugin
                        .get("mcp_outgoing_drafts_forced")
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
            })
        {
            return Err(EventDataError::Data(
                "a package with MCP outgoing drafts requires version 2".to_owned(),
            ));
        }
        if matches!(
            self,
            Self::VaultRequested | Self::VaultSaved | Self::VaultUpdated
        ) && version < 2
        {
            let added = match self {
                Self::VaultRequested => {
                    ["template", "schema", "defaults", "ephemeral_only"].as_slice()
                }
                Self::VaultSaved => ["template", "schema", "values", "ephemeral_run"].as_slice(),
                Self::VaultUpdated => ["values"].as_slice(),
                _ => [].as_slice(),
            };
            if let Some(data) = data.as_object() {
                if let Some(key) = added.iter().find(|key| data.contains_key(**key)) {
                    return Err(EventDataError::Data(format!(
                        "a Vault event with {key} requires version 2"
                    )));
                }
                if matches!(self, Self::VaultSaved | Self::VaultUpdated)
                    && data.get("hint").and_then(serde_json::Value::as_str) == Some("")
                {
                    return Err(EventDataError::Data(
                        "a Vault event with an empty hint requires version 2".to_owned(),
                    ));
                }
            }
        }
        if self == Self::ComputerUpdated
            && version < 2
            && data
                .as_object()
                .is_some_and(|updated| updated.contains_key("screen_geometry"))
        {
            return Err(EventDataError::Data(
                "a Computer update with a screen geometry requires version 2".to_owned(),
            ));
        }
        if self == Self::ComputerUpdated
            && version < 3
            && data
                .as_object()
                .is_some_and(|updated| updated.contains_key("update_policy"))
        {
            return Err(EventDataError::Data(
                "a Computer update with an update policy requires version 3".to_owned(),
            ));
        }
        if matches!(self, Self::AutomationAdded | Self::AutomationUpdated)
            && version < 2
            && data
                .as_object()
                .and_then(|event| event.get("trigger"))
                .and_then(serde_json::Value::as_object)
                .is_some_and(|trigger| trigger.contains_key("workdays"))
        {
            return Err(EventDataError::Data(
                "an Automation with workdays requires version 2".to_owned(),
            ));
        }
        if matches!(self, Self::AutomationAdded | Self::AutomationUpdated)
            && version < 3
            && data
                .as_object()
                .and_then(|event| event.get("trigger"))
                .and_then(serde_json::Value::as_object)
                .and_then(|trigger| trigger.get("kind"))
                .and_then(serde_json::Value::as_str)
                == Some("webhook")
        {
            return Err(EventDataError::Data(
                "an Automation with a webhook trigger requires version 3".to_owned(),
            ));
        }
        if self == Self::TaskCreated
            && version < 2
            && data.as_object().is_some_and(|created| {
                created.contains_key("title")
                    || created.get("state").and_then(serde_json::Value::as_str) == Some("draft")
            })
        {
            return Err(EventDataError::Data(
                "a Task created as draft or with a title requires version 2".to_owned(),
            ));
        }
        if self == Self::TaskUpdated
            && version < 2
            && data.as_object().is_some_and(|updated| {
                updated.contains_key("title") || updated.contains_key("clear_title")
            })
        {
            return Err(EventDataError::Data(
                "a Task update with title or clear_title requires version 2".to_owned(),
            ));
        }
        if self == Self::TaskStateChanged
            && version < 2
            && data
                .as_object()
                .and_then(|changed| changed.get("state"))
                .and_then(serde_json::Value::as_str)
                == Some("draft")
        {
            return Err(EventDataError::Data(
                "a Task state change to draft requires version 2".to_owned(),
            ));
        }
        if self == Self::MessageAdded {
            let message = data.as_object();
            if version < 6 && message.is_some_and(|event| event.contains_key("source_channel")) {
                return Err(EventDataError::Data(
                    "a Message from an external chat channel requires version 6".to_owned(),
                ));
            }
            if version < 5 && message.is_some_and(|event| event.contains_key("files")) {
                return Err(EventDataError::Data(
                    "a Message with several Files requires version 5".to_owned(),
                ));
            }
            if version < 4 && message.is_some_and(|event| event.contains_key("automation")) {
                return Err(EventDataError::Data(
                    "a Message with an Automation attribution requires version 4".to_owned(),
                ));
            }
            if version < 3 && message.is_some_and(|event| event.contains_key("app_context")) {
                return Err(EventDataError::Data(
                    "a Message with an app context requires version 3".to_owned(),
                ));
            }
            if version == 1
                && message
                    .and_then(|event| event.get("card"))
                    .and_then(serde_json::Value::as_object)
                    .is_some_and(|card| {
                        card.contains_key("server") || card.contains_key("permissions")
                    })
            {
                return Err(EventDataError::Data(
                    "an app Card that names its server or permissions requires version 2"
                        .to_owned(),
                ));
            }
        }
        if matches!(self, Self::ApprovalRequested | Self::ApprovalDecided)
            && version < 2
            && data
                .as_object()
                .and_then(|object| object.get("outgoing_draft"))
                .is_some_and(|draft| !draft.is_null())
        {
            return Err(EventDataError::Data(
                "an outgoing draft approval requires event version 2".to_owned(),
            ));
        }
        if self == Self::RunContext
            && version < 2
            && data
                .as_object()
                .is_some_and(|event| event.contains_key("configured"))
        {
            return Err(EventDataError::Data(
                "a RunContext with a configured directory requires version 2".to_owned(),
            ));
        }
        if self == Self::McpServerUpdated
            && version < 3
            && data
                .as_object()
                .and_then(|event| event.get("bot"))
                .is_some_and(|bot| !bot.is_null())
        {
            return Err(EventDataError::Version(3));
        }
        Ok(())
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
            Self::SpaceLimitsUpdated => {
                let data: SpaceLimitsUpdated = decode(data)?;
                data.validate()?;
                EventData::SpaceLimitsUpdated(data)
            }
            Self::SpaceReviewModel => EventData::SpaceReviewModel(decode(data)?),
            Self::ProviderAdded => EventData::ProviderAdded(decode(data)?),
            Self::ProviderModelsUpdated => EventData::ProviderModelsUpdated(decode(data)?),
            Self::ProviderUpdated => EventData::ProviderUpdated(decode(data)?),
            Self::ProviderKeyReplaced => EventData::ProviderKeyReplaced(decode(data)?),
            Self::ProviderRemoved => EventData::ProviderRemoved(decode(data)?),
            Self::BotCreated => {
                let data: BotCreated = decode(data)?;
                data.validate()?;
                EventData::BotCreated(data)
            }
            Self::BotMoved => EventData::BotMoved(decode(data)?),
            Self::BotUpdated => {
                let data: BotUpdated = decode(data)?;
                data.validate()?;
                EventData::BotUpdated(data)
            }
            Self::BotRenamed => EventData::BotRenamed(decode(data)?),
            Self::BotAccessChanged => {
                let data: BotAccessChanged = decode(data)?;
                data.validate()?;
                EventData::BotAccessChanged(data)
            }
            Self::BotDeleted => EventData::BotDeleted(decode(data)?),
            Self::ComputerCreated => EventData::ComputerCreated(decode(data)?),
            Self::ComputerUpdated => {
                let data: ComputerUpdated = decode(data)?;
                data.validate()?;
                EventData::ComputerUpdated(data)
            }
            Self::ComputerRenamed => EventData::ComputerRenamed(decode(data)?),
            Self::ComputerDeleted => EventData::ComputerDeleted(decode(data)?),
            Self::ComputerGrantAdded => EventData::ComputerGrantAdded(decode(data)?),
            Self::ComputerGrantRemoved => EventData::ComputerGrantRemoved(decode(data)?),
            Self::LocalExecutionPolicySet => EventData::LocalExecutionPolicySet(decode(data)?),
            Self::ComputerAppGrantSet => {
                let data: ComputerAppGrantSet = decode(data)?;
                data.validate()?;
                EventData::ComputerAppGrantSet(data)
            }
            Self::ComputerAppGrantRevoked => {
                let data: ComputerAppGrantRevoked = decode(data)?;
                data.validate()?;
                EventData::ComputerAppGrantRevoked(data)
            }
            Self::ComputerAppForegroundPolicySet => {
                EventData::ComputerAppForegroundPolicySet(decode(data)?)
            }
            Self::ChatCreated => EventData::ChatCreated(decode(data)?),
            Self::GroupCreated => {
                let data: GroupCreated = decode(data)?;
                data.validate()?;
                EventData::GroupCreated(data)
            }
            Self::GroupMemberAdded => EventData::GroupMemberAdded(decode(data)?),
            Self::GroupMemberRemoved => EventData::GroupMemberRemoved(decode(data)?),
            Self::GroupArchived => EventData::GroupArchived(decode(data)?),
            Self::GroupDeleted => EventData::GroupDeleted(decode(data)?),
            Self::GroupUpdated => {
                let data: GroupUpdated = decode(data)?;
                data.validate()?;
                EventData::GroupUpdated(data)
            }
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
            Self::GroupCanvasSaved => {
                let data: GroupCanvasSaved = decode(data)?;
                data.validate()?;
                EventData::GroupCanvasSaved(data)
            }
            Self::ThreadArchived => EventData::ThreadArchived(decode(data)?),
            Self::TaskCreated => {
                let data: TaskCreated = decode(data)?;
                data.validate()?;
                EventData::TaskCreated(data)
            }
            Self::TaskUpdated => {
                let data: TaskUpdated = decode(data)?;
                data.validate()?;
                EventData::TaskUpdated(data)
            }
            Self::TaskStateChanged => {
                let data: TaskStateChanged = decode(data)?;
                data.validate()?;
                EventData::TaskStateChanged(data)
            }
            Self::BoardCreated => {
                let data: BoardCreated = decode(data)?;
                data.validate()?;
                EventData::BoardCreated(data)
            }
            Self::BoardUpdated => {
                let data: BoardUpdated = decode(data)?;
                data.validate()?;
                EventData::BoardUpdated(data)
            }
            Self::BoardGrantSet => {
                let data: BoardGrantSet = decode(data)?;
                data.validate()?;
                EventData::BoardGrantSet(data)
            }
            Self::BoardGrantRevoked => EventData::BoardGrantRevoked(decode(data)?),
            Self::BoardArchived => EventData::BoardArchived(decode(data)?),
            Self::BoardCanvasSaved => {
                let data: BoardCanvasSaved = decode(data)?;
                data.validate()?;
                EventData::BoardCanvasSaved(data)
            }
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
            Self::FileDeleted => EventData::FileDeleted(decode(data)?),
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
            Self::PagePublicLinkEnabled => {
                let data: PagePublicLinkEnabled = decode(data)?;
                data.validate()?;
                EventData::PagePublicLinkEnabled(data)
            }
            Self::PagePublicLinkRevoked => {
                let data: PagePublicLinkRevoked = decode(data)?;
                data.validate()?;
                EventData::PagePublicLinkRevoked(data)
            }
            Self::BotTemplateLinkPublished => {
                let data: BotTemplateLinkPublished = decode(data)?;
                data.validate()?;
                EventData::BotTemplateLinkPublished(data)
            }
            Self::BotTemplateLinkRevoked => {
                let data: BotTemplateLinkRevoked = decode(data)?;
                data.validate()?;
                EventData::BotTemplateLinkRevoked(data)
            }
            Self::RunQueued => EventData::RunQueued(decode(data)?),
            Self::RunStarted => EventData::RunStarted(decode(data)?),
            Self::RunContext => {
                let data: RunContext = decode(data)?;
                data.validate()?;
                EventData::RunContext(data)
            }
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
            Self::SubagentAnswered => EventData::SubagentAnswered(decode(data)?),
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
            Self::SkillUpdated => {
                let data: SkillUpdated = decode(data)?;
                data.validate()?;
                EventData::SkillUpdated(data)
            }
            Self::SkillRemoved => EventData::SkillRemoved(decode(data)?),
            Self::BotSkillEnabled => EventData::BotSkillEnabled(decode(data)?),
            Self::BotSkillDisabled => EventData::BotSkillDisabled(decode(data)?),
            Self::McpServerAdded => EventData::McpServerAdded(mcp::decode_added(data)?),
            Self::McpServerUpdated => {
                let data: McpServerUpdated = decode(data)?;
                data.validate()?;
                EventData::McpServerUpdated(data)
            }
            Self::McpServerRemoved => EventData::McpServerRemoved(decode(data)?),
            Self::McpServerAuthRequired => EventData::McpServerAuthRequired(decode(data)?),
            Self::McpOAuthClientSet => {
                let data: McpOAuthClientSet = decode(data)?;
                data.validate()?;
                EventData::McpOAuthClientSet(data)
            }
            Self::McpOAuthClientCleared => {
                let data: McpOAuthClientCleared = decode(data)?;
                data.validate()?;
                EventData::McpOAuthClientCleared(data)
            }
            Self::BotMcpEnabled => EventData::BotMcpEnabled(decode(data)?),
            Self::BotMcpDisabled => EventData::BotMcpDisabled(decode(data)?),
            Self::PluginInstalled => {
                let data: PluginInstalled = decode(data)?;
                data.validate()?;
                EventData::PluginInstalled(data)
            }
            Self::PluginUpdated => {
                let data: PluginUpdated = decode(data)?;
                data.validate()?;
                EventData::PluginUpdated(data)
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
            Self::PlanUpdated => {
                let data: PlanUpdated = decode(data)?;
                data.validate()?;

                EventData::PlanUpdated(data)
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
            Self::VaultRequestGranted => {
                let data: VaultRequestGranted = decode(data)?;
                data.validate()?;

                EventData::VaultRequestGranted(data)
            }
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
            Self::AutomationAdded => {
                let data: AutomationAdded = decode(data)?;
                data.validate()?;
                EventData::AutomationAdded(data)
            }
            Self::AutomationUpdated => {
                let data: AutomationUpdate = decode(data)?;
                data.validate()?;
                EventData::AutomationUpdated(data)
            }
            Self::AutomationRemoved => EventData::AutomationRemoved(decode(data)?),
            Self::AutomationFired => {
                let data: AutomationFired = decode(data)?;
                data.validate()?;
                EventData::AutomationFired(data)
            }
            Self::AutomationFingerprint => {
                let data: AutomationFingerprint = decode(data)?;
                data.validate()?;
                EventData::AutomationFingerprint(data)
            }
            Self::AutomationAutoPaused => EventData::AutomationAutoPaused(decode(data)?),
            Self::AutomationStopped => EventData::AutomationStopped(decode(data)?),
            Self::NotificationMuted => EventData::NotificationMuted(decode(data)?),
            Self::SummonAdded => {
                let data: SummonAdded = decode(data)?;
                data.validate()?;
                EventData::SummonAdded(data)
            }
            Self::SummonDismissed => {
                let data: SummonDismissed = decode(data)?;
                data.validate()?;
                EventData::SummonDismissed(data)
            }
            Self::UserInFlightMode => EventData::UserInFlightMode(decode(data)?),
            Self::UserApprovalMode => EventData::UserApprovalMode(decode(data)?),
            Self::UserWebSearchSet => EventData::UserWebSearchSet(decode(data)?),
            Self::UserPrimaryBotSet => EventData::UserPrimaryBotSet(decode(data)?),
            Self::ApprovalExceptionAdded => {
                let data: ApprovalExceptionAdded = decode(data)?;
                data.validate()?;
                EventData::ApprovalExceptionAdded(data)
            }
            Self::ApprovalExceptionRemoved => {
                let data: ApprovalExceptionRemoved = decode(data)?;
                data.validate()?;
                EventData::ApprovalExceptionRemoved(data)
            }
            Self::ApprovalExceptionToggled => {
                let data: ApprovalExceptionToggled = decode(data)?;
                data.validate()?;
                EventData::ApprovalExceptionToggled(data)
            }
            Self::LabsFlagSet => {
                let data: LabsFlagSet = decode(data)?;
                data.validate()?;
                EventData::LabsFlagSet(data)
            }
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
            | Self::SpaceLimitsUpdated
            | Self::SpaceReviewModel
            | Self::ProviderAdded
            | Self::ProviderUpdated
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
            | Self::ComputerGrantAdded
            | Self::ComputerGrantRemoved
            | Self::LocalExecutionPolicySet
            | Self::ComputerAppGrantSet
            | Self::ComputerAppGrantRevoked
            | Self::ComputerAppForegroundPolicySet
            | Self::ChatCreated
            | Self::GroupCreated
            | Self::GroupMemberAdded
            | Self::GroupMemberRemoved
            | Self::GroupArchived
            | Self::ThreadArchived
            | Self::GroupDeleted
            | Self::GroupGrantSet
            | Self::GroupGrantRevoked
            | Self::GroupBotSubscriptionSet
            | Self::GroupBoardSet
            | Self::GroupUpdated
            | Self::BoardCreated
            | Self::BoardUpdated
            | Self::BoardGrantSet
            | Self::BoardGrantRevoked
            | Self::BoardArchived
            | Self::BoardDeleted
            | Self::FileDeleted
            | Self::SkillAdded
            | Self::SkillUpdated
            | Self::SkillRemoved
            | Self::BotSkillEnabled
            | Self::BotSkillDisabled
            | Self::McpServerAdded
            | Self::McpServerUpdated
            | Self::McpServerRemoved
            | Self::McpServerAuthRequired
            | Self::McpOAuthClientSet
            | Self::McpOAuthClientCleared
            | Self::BotMcpEnabled
            | Self::BotMcpDisabled
            | Self::PluginInstalled
            | Self::PluginUpdated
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
            // A Canvas save is written by a person's command as the User, or
            // by a Group Bot's tool as the Bot on the acting User's behalf.
            Self::GroupCanvasSaved | Self::BoardCanvasSaved => {
                if !matches!(
                    (author, acting),
                    (Author::User(_), None) | (Author::Bot(_), Some(_))
                ) {
                    return Err(EventDataError::Author);
                }
            }
            Self::TaskCreated | Self::TaskUpdated | Self::TaskStateChanged => {
                if !matches!(
                    (author, acting),
                    (Author::User(_), None) | (Author::Bot(_), Some(_))
                ) {
                    return Err(EventDataError::Author);
                }
            }
            Self::NotificationMuted | Self::SummonDismissed => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::UserInFlightMode => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::UserApprovalMode => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::UserWebSearchSet => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::UserPrimaryBotSet => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::ApprovalExceptionAdded
            | Self::ApprovalExceptionRemoved
            | Self::ApprovalExceptionToggled
            | Self::LabsFlagSet => {
                if !matches!(author, Author::User(_)) || acting.is_some() {
                    return Err(EventDataError::Author);
                }
            }
            Self::AutomationAdded | Self::AutomationUpdated | Self::AutomationRemoved => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            Self::AutomationFired | Self::AutomationFingerprint | Self::AutomationAutoPaused => {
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
            | Self::PageArchived
            | Self::PagePublicLinkEnabled
            | Self::PagePublicLinkRevoked
            | Self::BotTemplateLinkPublished
            | Self::BotTemplateLinkRevoked => {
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
            | Self::SubagentAnswered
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
            Self::MemoryAdded | Self::MemoryAnswered | Self::RunPlanned | Self::SummonAdded => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
            // A work progress write is the Bot's record operation acting for
            // the User, while a clear is the User's own act.
            Self::PlanUpdated => match author {
                Author::Bot(_) if acting.is_some() => {}
                Author::User(_) if acting.is_none() => {}
                _ => return Err(EventDataError::Author),
            },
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
            Self::VaultSaved | Self::VaultDeclined | Self::VaultRequestGranted => {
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
            Self::AutomationStopped => {
                if !matches!(author, Author::Bot(_)) || acting.is_none() {
                    return Err(EventDataError::Author);
                }
            }
        }

        Ok(())
    }
}

fn decode<T: serde::de::DeserializeOwned>(data: &serde_json::Value) -> Result<T, EventDataError> {
    T::deserialize(data).map_err(|error| EventDataError::Data(error.to_string()))
}

impl EventDraft {
    /// Checks the kind, version, author, and data before the record holds it.
    pub fn validate(&self) -> Result<(), EventDataError> {
        self.kind.check_version(self.version, &self.data)?;
        // Version gates for newly added values are writer-side: an N-1 build
        // wrote them at version 1 before this build assigned them version 2/3,
        // and those records must stay readable. New writers must use the
        // version that names the value.
        if self.kind == EventKind::TaskStateChanged
            && self.version < 3
            && self.data.get("state").and_then(serde_json::Value::as_str) == Some("paused")
        {
            return Err(EventDataError::Data(
                "a Task state change to paused requires version 3".to_owned(),
            ));
        }
        if self.kind == EventKind::RunFinished
            && self.version < 2
            && self
                .data
                .get("stop_cause")
                .is_some_and(|cause| !cause.is_null())
        {
            return Err(EventDataError::Data(
                "a Run stopped by a User requires version 2".to_owned(),
            ));
        }
        self.kind.validate_author(self.author, self.acting)?;
        self.kind.decode(&self.data)?;
        match self.kind {
            EventKind::ProviderAdded => {
                let data: ProviderAdded = decode(&self.data)?;
                if let Some(owner) = data.owner
                    && (self.author != Author::User(owner) || data.default_model.is_some())
                {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::ProviderModelsUpdated => {
                let data: ProviderModelsUpdated = decode(&self.data)?;
                if let Some(owner) = data.owner
                    && (self.author != Author::User(owner) || data.default_model.is_some())
                {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::ProviderKeyReplaced => {
                let data: ProviderKeyReplaced = decode(&self.data)?;
                if let Some(owner) = data.owner
                    && self.author != Author::User(owner)
                {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::ProviderRemoved => {
                let data: ProviderRemoved = decode(&self.data)?;
                if let Some(owner) = data.owner
                    && self.author != Author::User(owner)
                {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::NotificationMuted => {
                let data: NotificationMuted = decode(&self.data)?;
                if self.author != Author::User(data.user) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::SummonDismissed => {
                let data: SummonDismissed = decode(&self.data)?;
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
            EventKind::UserApprovalMode => {
                let data: UserApprovalMode = decode(&self.data)?;
                if self.author != Author::User(data.user) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::UserWebSearchSet => {
                let data: UserWebSearchSet = decode(&self.data)?;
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
            EventKind::ApprovalExceptionAdded => {
                let data: ApprovalExceptionAdded = decode(&self.data)?;
                if self.author != Author::User(data.user) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::ApprovalExceptionRemoved => {
                let data: ApprovalExceptionRemoved = decode(&self.data)?;
                if self.author != Author::User(data.user) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::ApprovalExceptionToggled => {
                let data: ApprovalExceptionToggled = decode(&self.data)?;
                if self.author != Author::User(data.user) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::LabsFlagSet => {
                let data: LabsFlagSet = decode(&self.data)?;
                match data.scope {
                    crate::flags::LabsScope::User => {
                        if data.user.map(Author::User) != Some(self.author) {
                            return Err(EventDataError::Author);
                        }
                    }
                    crate::flags::LabsScope::Space => {
                        if data.user.is_some() {
                            return Err(EventDataError::Data(
                                "a Space-scoped Labs event must not name a user".to_owned(),
                            ));
                        }
                    }
                }
            }
            // An OAuth client change is the configuring account's own act: no
            // other author may write "by" on its behalf.
            EventKind::McpOAuthClientSet => {
                let data: McpOAuthClientSet = decode(&self.data)?;
                if self.author != Author::User(data.by) {
                    return Err(EventDataError::Author);
                }
            }
            EventKind::McpOAuthClientCleared => {
                let data: McpOAuthClientCleared = decode(&self.data)?;
                if self.author != Author::User(data.by) {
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
            EventKind::PlanUpdated => {
                let data: PlanUpdated = decode(&self.data)?;
                match self.author {
                    Author::Bot(_) if data.run.is_some() => {}
                    Author::User(_) if data.run.is_none() => {}
                    _ => return Err(EventDataError::Author),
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct InvitationChanged {}

/// The data of `neha.space.updated`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceUpdated {
    /// Whether a User who joins receives their first Bot.
    ///
    /// Retired: a joining User always receives their Primary Bot. Historical
    /// records that omitted the field default to on.
    #[serde(default = "default_true")]
    pub welcome_bot: bool,
    /// Whether all Automation is paused by the Space's administrator.
    #[serde(default, alias = "standing_work_paused")]
    pub automations_paused: bool,
    /// Whether Members may connect Personal Providers in this Space.
    ///
    /// Absent in records written before Personal Providers existed, which
    /// defaults to enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_personal_providers: Option<bool>,
    /// The Space's web search configuration, when this update changed it.
    ///
    /// Absent keeps the stored configuration. The API key is never part of
    /// the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search: Option<StoredWebSearchConfig>,
}

/// The default for a retired flag that always read as on.
const fn default_true() -> bool {
    true
}

/// The data of `neha.space.quotas_updated`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceQuotasUpdated {
    /// How many Hosted Computers one User may hold.
    #[serde(alias = "desktops_per_user")]
    pub hosted_computers_per_user: u32,
    /// How many Hosted Computers the whole Space may hold.
    #[serde(alias = "desktops_per_space")]
    pub hosted_computers_per_space: u32,
}

/// The data of `neha.space.limits_updated`.
///
/// Each field is the Space's resulting override for that limit; `None` means
/// the Space inherits the configured baseline. Every field `None` clears all
/// Space-level custom limits.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceLimitsUpdated {
    /// The Space's override for `max_concurrent_runs_per_bot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_runs_per_bot: Option<u32>,
    /// The Space's override for `max_concurrent_subagents`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_subagents: Option<u32>,
    /// The Space's override for `automations_concurrent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automations_concurrent: Option<u32>,
}

impl SpaceLimitsUpdated {
    /// Returns whether this event clears every Space-level override.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.max_concurrent_runs_per_bot.is_none()
            && self.max_concurrent_subagents.is_none()
            && self.automations_concurrent.is_none()
    }

    /// Returns the stored override this event leaves behind.
    #[must_use]
    pub const fn to_override(&self) -> crate::config::SpaceLimitsOverride {
        crate::config::SpaceLimitsOverride {
            max_concurrent_runs_per_bot: self.max_concurrent_runs_per_bot,
            max_concurrent_subagents: self.max_concurrent_subagents,
            automations_concurrent: self.automations_concurrent,
        }
    }

    /// Checks each named limit fits its hard range.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if !self.to_override().is_in_range() {
            return Err(EventDataError::Data(
                "Space concurrency limits must be within their allowed ranges".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The data of `neha.space.review_model`.
///
/// `None` clears the Space's explicit choice, so Auto review follows the
/// Space's default resolution again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SpaceReviewModel {
    /// The Model Auto review calls, or `None` to follow the default resolution.
    #[serde(default)]
    pub model: Option<Id>,
}

/// The data of `neha.provider.added`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderAdded {
    /// The Provider identifier.
    pub provider: Id,
    /// The User who owns this Provider when it is a Personal Provider.
    ///
    /// Absent means a Space Provider administered for every Member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Id>,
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
    /// The resolved per-million-token pricing in micro-USD, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<crate::usage::ModelPricing>,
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderModelsUpdated {
    /// The Provider.
    pub provider: Id,
    /// The User who owns this Provider when it is a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Id>,
    /// The Models it now offers.
    pub models: Vec<ModelData>,
    /// The Model the Space uses by default now.
    #[serde(default)]
    pub default_model: Option<Id>,
}

/// The data of `neha.provider.updated`.
///
/// Each absent field stays as it was. An empty name or metadata vendor clears
/// it; `none` is not a state a Provider's own fields can hold.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderUpdated {
    /// The Provider that changed.
    pub provider: Id,
    /// The User who owns this Provider when it is a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Id>,
    /// The friendly name; an empty string clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether the Provider is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The base address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// The protocol it speaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// A catalog vendor whose metadata its Models inherit; empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
}

/// The data of `neha.provider.key_replaced`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderKeyReplaced {
    /// The Provider whose key was replaced.
    pub provider: Id,
    /// The User who owns this Provider when it is a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Id>,
}

/// The data of `neha.provider.removed`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ProviderRemoved {
    /// The Provider that was removed.
    pub provider: Id,
    /// The User who owns this Provider when it is a Personal Provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Id>,
}

/// The largest instructions text a Bot may hold, in UTF-8 bytes.
pub const MAX_INSTRUCTIONS_BYTES: usize = 4 * 1024;

/// The largest discovery description a Bot, Board, or Group may hold, in characters.
///
/// A description is one short line another Bot or a client reads before it
/// decides what to open. It is an index, not a document: the full truth stays
/// behind a permission-checked pull.
pub const MAX_DESCRIPTION_CHARS: usize = 280;

/// The data of `neha.bot.created`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::surface::BotPicture::deserialize_persisted_option"
    )]
    pub picture: Option<crate::surface::BotPicture>,
    /// How it answers unaddressed Group Messages.
    #[serde(default)]
    pub response_mode: crate::surface::BotResponseMode,
    /// The retired per-Bot management flag, kept for historical records.
    ///
    /// It no longer grants Space management, which follows the owner's Primary
    /// Bot. A record written before the field reads as false.
    #[serde(default)]
    pub manage_bots: bool,
    /// The lasting instructions its owner gave it; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// A one-line description of what it does; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The starter prompts shown on the new Bot's empty Chat; absent means none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub starter_prompts: Vec<String>,
    /// The folder name it locks inside its Computer's Workspace; absent for a
    /// Bot recorded before names were locked, which keeps using its own id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_dir: Option<String>,
    /// The retired per-Bot working folder, kept for historical records.
    ///
    /// Current writes never emit this field; old `neha.bot.created` records
    /// that carried it still decode cleanly on replay and ignore it.
    #[serde(default, skip_serializing, rename = "working_dir")]
    #[ts(skip)]
    _working_dir: RetiredField,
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

/// A retired field kept only to allow `#[serde(deny_unknown_fields)]` event
/// records to replay historical payloads cleanly while ignoring its value and
/// comparing equal across re-serialization.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RetiredField;

impl<'de> Deserialize<'de> for RetiredField {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let _ = serde::de::IgnoredAny::deserialize(deserializer)?;
        Ok(Self)
    }
}

/// The data of `neha.bot.updated`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotUpdated {
    /// The Bot.
    pub bot: Id,
    /// The Computer whose access this update changes.
    ///
    /// Absent names the Bot's Home Computer, which is how every record written
    /// before a Bot could use a second Computer replays. A granted Computer's
    /// access lives in its own entry and never leaks into the Home Computer's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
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
    /// The complete list of extra folders it may read but not write.
    ///
    /// A read-only grant is how an owner answers a Bot's request to read one
    /// directory without widening what it may change. `Some(empty)` removes
    /// every read-only grant; `None` leaves them unchanged, and a record
    /// written before the field existed replays with none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_grants: Option<Vec<String>>,
    /// Its new picture; absent leaves it unchanged.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::surface::BotPicture::deserialize_persisted_option"
    )]
    pub picture: Option<crate::surface::BotPicture>,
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
    /// The retired per-Bot management flag, kept for historical records.
    ///
    /// It no longer grants Space management, which follows the owner's Primary
    /// Bot. Absent leaves the stored field unchanged, so an old update still
    /// replays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manage_bots: Option<bool>,
    /// Its new instructions; absent leaves them unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Whether it goes back to having no instructions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_instructions: bool,
    /// Its new one-line description; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether it goes back to having no description.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_description: bool,
    /// Retired coding-agent CLI login bridges from historical records.
    ///
    /// Current writes never emit this field; old `neha.bot.updated` records
    /// that carried it still decode cleanly on replay and ignore it.
    #[serde(default, skip_serializing, rename = "cli_bridges")]
    #[ts(skip)]
    legacy_cli_bridges: RetiredField,
    /// The retired per-Bot working folder, kept for historical records.
    ///
    /// Current writes never emit this field; old `neha.bot.updated` records
    /// that carried it still decode cleanly on replay and ignore it.
    #[serde(default, skip_serializing, rename = "working_dir")]
    #[ts(skip)]
    _working_dir: RetiredField,
    /// The retired clear flag for the per-Bot working folder, kept for
    /// historical records and ignored on replay.
    #[serde(default, skip_serializing, rename = "clear_working_dir")]
    #[ts(skip)]
    _clear_working_dir: RetiredField,
}

impl BotCreated {
    /// Checks the instructions and description a creation carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_instructions(self.instructions.as_deref(), false)?;
        validate_description(self.description.as_deref(), false)?;
        crate::template::validate_starter_prompts(&self.starter_prompts)?;
        if let Some(workspace_dir) = &self.workspace_dir
            && !crate::folder::is_safe_bot_folder_name(workspace_dir)
        {
            return Err(EventDataError::Data(
                "a Bot's workspace folder name is not safe".to_owned(),
            ));
        }
        Ok(())
    }
}

impl BotUpdated {
    /// Checks the instructions and description an update sets or clears.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_instructions(self.instructions.as_deref(), self.clear_instructions)?;
        validate_description(self.description.as_deref(), self.clear_description)?;
        Ok(())
    }
}

/// Checks one optional instructions field.
fn validate_instructions(instructions: Option<&str>, clear: bool) -> Result<(), EventDataError> {
    if clear && instructions.is_some() {
        return Err(EventDataError::Data(
            "a Bot update sets or clears its instructions, not both".to_owned(),
        ));
    }
    let Some(text) = instructions else {
        return Ok(());
    };
    if text.trim().is_empty() {
        return Err(EventDataError::Data(
            "a Bot's instructions cannot be empty; clear them instead".to_owned(),
        ));
    }
    if text.len() > MAX_INSTRUCTIONS_BYTES {
        return Err(EventDataError::Data(format!(
            "a Bot's instructions hold at most {MAX_INSTRUCTIONS_BYTES} bytes"
        )));
    }
    Ok(())
}

/// Checks one optional discovery description.
///
/// A description is one line of ordinary text. It never carries a newline or
/// another control character because peers read it in a one-line index, and an
/// empty string would index nothing at all: clearing goes through the entity's
/// own `clear_description` flag.
pub fn validate_description(description: Option<&str>, clear: bool) -> Result<(), EventDataError> {
    if clear && description.is_some() {
        return Err(EventDataError::Data(
            "an update sets or clears its description, not both".to_owned(),
        ));
    }
    let Some(text) = description else {
        return Ok(());
    };
    if text.trim().is_empty() {
        return Err(EventDataError::Data(
            "a description cannot be empty; clear it instead".to_owned(),
        ));
    }
    if text.chars().any(|character| {
        character.is_control() || character == '\u{2028}' || character == '\u{2029}'
    }) {
        return Err(EventDataError::Data(
            "a description is one line without control characters".to_owned(),
        ));
    }
    if text.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(EventDataError::Data(format!(
            "a description holds at most {MAX_DESCRIPTION_CHARS} characters"
        )));
    }
    Ok(())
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

    /// Drops named Users who are no longer in the Space's roster.
    ///
    /// Replay and reads of older projection rows use this to keep a departed
    /// User's identifier out of the access view. The remaining Users keep their
    /// recorded order, and a list with nobody left becomes owner-only. Event
    /// validation is unchanged: this normalizes projected state, not wire data.
    #[must_use]
    pub fn normalized(self, is_member: impl Fn(Id) -> bool) -> Self {
        match self {
            Self::Named { mut users } => {
                users.retain(|user| is_member(*user));
                if users.is_empty() {
                    Self::OwnerOnly
                } else {
                    Self::Named { users }
                }
            }
            other => other,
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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

/// What a Computer is: the machine Neha runs on, the Space itself, or a host
/// the Space dials over SSH.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputerKind {
    /// The machine the User runs Neha on.
    Local,
    /// A Computer the Space runs itself.
    Hosted,
    /// A Computer the Space dials over SSH.
    ///
    /// The host runs no Neha: the Space reaches it with an SSH connection.
    Ssh,
}

impl ComputerKind {
    /// Returns the canonical recorded name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Hosted => "hosted",
            Self::Ssh => "ssh",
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
            "ssh" => Some(Self::Ssh),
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

/// Whether the Space may update a Local Computer without asking its owner.
///
/// The policy is the owner's standing choice for their own machine. `Ask`
/// shows an approval card before every update; `Auto` lets the Space update
/// the machine while it is idle. A record written before the choice existed
/// carries none and reads as `Ask`, so an upgrade never widens what the Space
/// may do to a machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ComputerUpdatePolicy {
    /// Every update asks the owner first.
    #[default]
    Ask,
    /// The Space updates the machine when it is idle.
    Auto,
}

/// The resolution a Hosted Computer's Bot desktops run at.
///
/// Only these two tiers are allowed. A record written before the setting
/// existed reads the standard 1280×800 tier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ScreenGeometry {
    /// The standard 1280×800 desktop.
    #[default]
    Standard,
    /// The HD 1920×1080 desktop.
    Hd,
}

impl ScreenGeometry {
    /// Returns the desktop size in pixels.
    #[must_use]
    pub const fn pixels(self) -> (u16, u16) {
        match self {
            Self::Standard => (1280, 800),
            Self::Hd => (1920, 1080),
        }
    }
}

impl ComputerSharing {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Exclusive => "exclusive",
        }
    }
}

/// One platform's observation of a desktop permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "state.ts")]
pub struct PlatformPermission {
    /// Platform-defined name, such as `screen_recording`.
    pub kind: String,
    /// `unknown` until the platform can report a state.
    pub state: String,
}

/// Which credential signs in to an SSH Computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum SshAuthKind {
    /// A private key, with an optional passphrase.
    PrivateKey,
    /// A password.
    Password,
}

/// An SSH Computer's recorded connection settings. It carries no secret.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Eq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SshComputerConfig {
    /// The host as recorded: a domain name or an IP address.
    pub host: String,
    /// The TCP port, 1 through 65535.
    pub port: u16,
    /// The account that signs in: 1 through 128 bytes, without whitespace or
    /// control characters.
    pub username: String,
    /// The server's host key fingerprint in OpenSSH form,
    /// `SHA256:<base64-without-padding>`.
    pub host_key_fingerprint: String,
    /// Which credential signs in.
    pub auth_kind: SshAuthKind,
    /// Whether the Space refuses every action that runs or writes there.
    #[serde(default)]
    pub read_only: bool,
}

/// The data of `neha.computer.created`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
    /// The connection settings of an SSH Computer; absent for other kinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshComputerConfig>,
}

/// The data of `neha.computer.updated`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerUpdated {
    /// The Computer.
    pub computer: Id,
    /// Who may use it now.
    pub sharing: ComputerSharing,
    /// The SSH connection settings after the change; absent leaves them
    /// unchanged or names a Computer of another kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshComputerConfig>,
    /// The working directory after the change; a Local Computer's
    /// Computer-level workspace, or an SSH Computer's default remote
    /// directory. Absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The retired default working folder, kept for historical records.
    ///
    /// Current writes never emit this field; old `neha.computer.updated`
    /// records that carried it still decode cleanly on replay and ignore it.
    #[serde(default, skip_serializing, rename = "default_working_dir")]
    #[ts(skip)]
    _default_working_dir: RetiredField,
    /// The retired clear flag for the default working folder, kept for
    /// historical records and ignored on replay.
    #[serde(default, skip_serializing, rename = "clear_default_working_dir")]
    #[ts(skip)]
    _clear_default_working_dir: RetiredField,
    /// The Hosted Computer's desktop resolution after the change; absent
    /// leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_geometry: Option<ScreenGeometry>,
    /// The Local Computer's update policy after the change; absent leaves it
    /// unchanged. Only a Local Computer may set one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_policy: Option<ComputerUpdatePolicy>,
}

impl ComputerUpdated {
    /// Checks the working directory an update sets.
    ///
    /// The value stays unchecked here: an SSH Computer clears its default
    /// remote directory with an empty string, and a Local Computer's directory
    /// is validated by the Space and the machine that owns it.
    pub fn validate(&self) -> Result<(), EventDataError> {
        Ok(())
    }
}

/// The data of `neha.computer.renamed`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerRenamed {
    /// The Desktop.
    pub computer: Id,
    /// Its name for its owner.
    pub name: String,
}

/// The data of `neha.computer.deleted`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerDeleted {
    /// The Desktop.
    pub computer: Id,
}

/// The data of `neha.computer.grant.added`.
///
/// A Computer's owner lets one of their Bots run actions on that Computer in
/// addition to the Bot's Home Computer. Only the owner of both may record
/// one, and the grant applies only while the Bot acts for that owner in their
/// own private Chat.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerGrantAdded {
    /// The Computer the Bot may use.
    pub computer: Id,
    /// The Bot that may use it.
    pub bot: Id,
}

/// The data of `neha.computer.grant.removed`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerGrantRemoved {
    /// The Computer the Bot may no longer use.
    pub computer: Id,
    /// The Bot that may no longer use it.
    pub bot: Id,
}

/// The longest canonical application id an application policy event records.
pub const MAX_APP_ID_CHARS: usize = 256;

/// The longest application name an application policy event records.
pub const MAX_APP_NAME_CHARS: usize = 256;

/// The data of `neha.computer.app_grant_set`.
///
/// The owner of a Local Computer allows one application on that machine to be
/// observed and operated by their Bots. A later set for the same application
/// replaces its grant, including whether it may come to the foreground.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerAppGrantSet {
    /// The Local Computer the grant applies to.
    pub computer: Id,
    /// The application's canonical id.
    pub app_id: String,
    /// The application's name for its owner.
    pub app_name: String,
    /// Whether the grant also allows bringing the application to the foreground.
    pub allow_foreground: bool,
}

impl ComputerAppGrantSet {
    /// Checks that the application id and name are present and bounded.
    pub fn validate(&self) -> Result<(), EventDataError> {
        check_app_id(&self.app_id)?;
        check_app_name(&self.app_name)
    }
}

/// The data of `neha.computer.app_grant_revoked`.
///
/// The owner of a Local Computer withdraws one application's grant. Revoking
/// an application with no grant changes nothing.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerAppGrantRevoked {
    /// The Local Computer the grant was for.
    pub computer: Id,
    /// The application's canonical id.
    pub app_id: String,
}

impl ComputerAppGrantRevoked {
    /// Checks that the application id is present and bounded.
    pub fn validate(&self) -> Result<(), EventDataError> {
        check_app_id(&self.app_id)
    }
}

/// The data of `neha.computer.foreground_policy_set`.
///
/// The owner of a Local Computer chooses whether bringing an application to
/// the foreground asks first. A record written before this kind existed has no
/// event: its policy reads as asking first.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ComputerAppForegroundPolicySet {
    /// The Local Computer whose foreground policy changed.
    pub computer: Id,
    /// Whether bringing an application to the foreground asks first.
    pub require_foreground_consent: bool,
}

/// Checks that an application policy event names one bounded application.
fn check_app_id(app_id: &str) -> Result<(), EventDataError> {
    if app_id.trim().is_empty()
        || app_id.chars().count() > MAX_APP_ID_CHARS
        || app_id.chars().any(char::is_control)
    {
        return Err(EventDataError::Data(format!(
            "an application id must be 1 to {MAX_APP_ID_CHARS} characters without control characters"
        )));
    }
    Ok(())
}

/// Checks that an application policy event names its application readably.
fn check_app_name(app_name: &str) -> Result<(), EventDataError> {
    if app_name.trim().is_empty()
        || app_name.chars().count() > MAX_APP_NAME_CHARS
        || app_name.chars().any(char::is_control)
    {
        return Err(EventDataError::Data(format!(
            "an application name must be 1 to {MAX_APP_NAME_CHARS} characters without control characters"
        )));
    }
    Ok(())
}

/// The data of `neha.computer.execution_policy`.
///
/// Only the owner of a Local Computer records one, and it applies to every
/// Bot that acts for that owner on that machine. A record written before this
/// kind existed has no event: its policy reads as Allow when the owner allowed
/// the machine for all their Bots, and AskFirst otherwise.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct LocalExecutionPolicySet {
    /// The Local Computer whose policy changed.
    pub computer: Id,
    /// The policy the owner chose.
    pub policy: LocalExecutionPolicy,
}

/// How much an owner lets their Bots do natively on one Local Computer.
///
/// A Local Computer runs actions as the machine's own user; the policy is the
/// owner's standing consent for that machine. It is orthogonal to the User's
/// approval mode: the policy says whether the machine's actions ask at all,
/// the mode says how the boundaries that always ask are answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum LocalExecutionPolicy {
    /// The owner's Bots run routine commands and read or write files directly
    /// on this machine while the owner is watching a private conversation of
    /// their own, whatever the Run read; Auto review checks a later change
    /// after external content.
    Allow,
    /// The first use asks once; a lasting answer turns the policy into Allow.
    /// A newly paired remote Local Computer starts here.
    AskFirst,
    /// Reads run directly; every execution and write asks first.
    AskEvery,
    /// Legacy only: a record written while the Paused policy existed still
    /// carries `"disabled"`.
    ///
    /// The variant stays so those records load, and every reader folds it
    /// through [`Self::effective`] to [`Self::AskEvery`]. It is hidden from the
    /// wire type and no current command writes it.
    #[doc(hidden)]
    #[ts(skip)]
    Disabled,
}

impl LocalExecutionPolicy {
    /// Returns the policy a machine actually runs under.
    ///
    /// Pausing was removed from the product. A historical `Disabled` record
    /// maps to `AskEvery` so an old record never widens a machine's consent:
    /// the owner gets a card before every execution or write instead.
    #[must_use]
    pub const fn effective(self) -> Self {
        match self {
            Self::Disabled => Self::AskEvery,
            policy => policy,
        }
    }

    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::AskFirst => "ask_first",
            Self::AskEvery => "ask_every",
            Self::Disabled => "disabled",
        }
    }

    /// Reads a wire name.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "allow" => Some(Self::Allow),
            "ask_first" => Some(Self::AskFirst),
            "ask_every" => Some(Self::AskEvery),
            _ => None,
        }
    }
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
    /// Every notification in one standalone Board.
    Board { board: Id },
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
            Some("board") if object.len() == 2 => {
                let board =
                    serde_json::from_value(value["board"].clone()).map_err(D::Error::custom)?;
                Ok(Self::Board { board })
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserInFlightMode {
    /// The User whose preference changed.
    pub user: Id,
    /// How the next Message behaves while its Bot's Run is working.
    pub in_flight_mode: InFlightMode,
}

/// The data of `neha.user.approval_mode`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserApprovalMode {
    /// The User whose preference changed.
    pub user: Id,
    /// How often this User's Bots ask before acting.
    pub approval_mode: ApprovalMode,
}

/// The data of `neha.user.web_search_set`.
///
/// The API key is never part of the event: it lives sealed in the Space's
/// secret store, and the record carries only the non-secret configuration.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserWebSearchSet {
    /// The User whose preference changed.
    pub user: Id,
    /// The web search configuration the User chose.
    pub web_search: StoredWebSearchConfig,
}

/// The data of `neha.user.primary_bot_set`.
///
/// The pointer is the User's own: it can name only a Bot the User owns, and a
/// Space that already ran its first-Bot offer keeps the event even after the
/// Bot is gone. That is what stops a deleted Bot from coming back.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct UserPrimaryBotSet {
    /// The User whose entry point changed.
    pub user: Id,
    /// The Bot the User chose, or none.
    pub bot: Option<Id>,
}

/// The built-in approval exception that asks before payments.
///
/// It is on by default and stays available even when a record has no row for
/// it: only turning it off stores a row.
pub const BUILTIN_PAYMENTS_EXCEPTION_ID: &str = "builtin:payments";

/// The most custom approval exceptions one User may store.
pub const MAX_APPROVAL_EXCEPTIONS: usize = 20;

/// The longest plain-language approval exception text, in Unicode characters.
pub const MAX_APPROVAL_EXCEPTION_TEXT_CHARS: usize = 200;

/// The data of `neha.approval_exception.added`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ApprovalExceptionAdded {
    /// The User whose exception changed.
    pub user: Id,
    /// The custom exception identifier.
    pub id: String,
    /// Whether matching actions ask first or need not ask in Auto review.
    pub effect: RuleEffect,
    /// The User's plain-language rule.
    pub text: String,
    /// Whether the exception is enabled when written.
    pub enabled: bool,
    /// When the User added it, in microseconds since the Unix epoch.
    pub created_at: i64,
}

impl ApprovalExceptionAdded {
    /// Checks the identifier and text a custom exception carries.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.id.is_empty() {
            return Err(EventDataError::Data(
                "an approval exception needs an identifier".to_owned(),
            ));
        }
        if self.id == BUILTIN_PAYMENTS_EXCEPTION_ID {
            return Err(EventDataError::Data(
                "the built-in payment exception is not added".to_owned(),
            ));
        }
        let chars = self.text.chars().count();
        if self.text.trim().is_empty() || chars > MAX_APPROVAL_EXCEPTION_TEXT_CHARS {
            return Err(EventDataError::Data(format!(
                "an approval exception text is 1 to {MAX_APPROVAL_EXCEPTION_TEXT_CHARS} characters"
            )));
        }
        Ok(())
    }
}

/// The data of `neha.approval_exception.removed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ApprovalExceptionRemoved {
    /// The User whose exception changed.
    pub user: Id,
    /// The exception identifier that was removed.
    pub id: String,
}

impl ApprovalExceptionRemoved {
    /// Checks that the exception names an identifier.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.id.is_empty() {
            return Err(EventDataError::Data(
                "an approval exception needs an identifier".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The data of `neha.approval_exception.toggled`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct ApprovalExceptionToggled {
    /// The User whose exception changed.
    pub user: Id,
    /// The exception identifier that was toggled.
    pub id: String,
    /// Whether the exception is now enabled.
    pub enabled: bool,
}

impl ApprovalExceptionToggled {
    /// Checks that the exception names an identifier.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.id.is_empty() {
            return Err(EventDataError::Data(
                "an approval exception needs an identifier".to_owned(),
            ));
        }
        Ok(())
    }
}

/// The data of `neha.labs.set`.
///
/// Records a User-scoped or Space-scoped experimental feature override, or a
/// reset (`enabled: None`) back to the deployment base rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct LabsFlagSet {
    /// Whether this override applies to one User or the whole Space.
    pub scope: crate::flags::LabsScope,
    /// The target User when `scope == LabsScope::User`; absent for Space scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub user: Option<Id>,
    /// Canonical `snake_case` flag key (retired keys stay replay-tolerant).
    pub key: String,
    /// `Some(true)` = opt in, `Some(false)` = explicit opt out, `None` = reset
    /// to inherit the deployment base rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub enabled: Option<bool>,
}

impl LabsFlagSet {
    /// Validates the key syntax and scope/user pairing without rejecting
    /// retired flag keys that no longer appear in [`crate::flags::FeatureFlag::ALL`].
    pub fn validate(&self) -> Result<(), EventDataError> {
        if !crate::flags::is_valid_flag_key(&self.key) {
            return Err(EventDataError::Data(
                "a Labs event needs a valid snake_case flag key".to_owned(),
            ));
        }
        match (self.scope, self.user) {
            (crate::flags::LabsScope::User, Some(_)) | (crate::flags::LabsScope::Space, None) => {
                Ok(())
            }
            (crate::flags::LabsScope::User, None) => Err(EventDataError::Data(
                "a User-scoped Labs event must name its user".to_owned(),
            )),
            (crate::flags::LabsScope::Space, Some(_)) => Err(EventDataError::Data(
                "a Space-scoped Labs event must not name a user".to_owned(),
            )),
        }
    }
}

/// The data of `neha.chat.created`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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

/// The Automation that produced a Message.
///
/// The name is the Automation's name when the Message was written: a later
/// rename or deletion changes no Message already in the record, so history
/// keeps its attribution.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct AutomationRef {
    /// The Automation identifier.
    pub id: Id,
    /// The Automation's name at the time.
    pub name: String,
}

/// The external chat channel that delivered a User Message into the Space.
///
/// The value names the platform kind only: no external account identifier,
/// Bot token, connection identifier, or protocol detail is ever recorded, so
/// the attribution outlives the connection and any later cleanup of the
/// channel tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum MessageSourceChannel {
    /// WeChat through Tencent's ClawBot.
    Weixin,
    /// Telegram through the Bot API.
    Telegram,
}

/// The data of `neha.message.added`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
    /// Every File it carries, in order; the first is [`Self::file`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Id>,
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
    /// The interactive apps' latest state to carry into the Runs this Message
    /// starts or steers. It is Model context, never Chat text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_context: Vec<AppContextEntry>,
    /// The handoff chain, when this Bot Message requests another Bot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<Handoff>,
    /// The Automation that produced this Message, when one did. It is written
    /// once, so the attribution outlives the Automation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation: Option<AutomationRef>,
    /// The external chat channel that delivered this User Message, when one
    /// did. It is decided by the server from the authenticated channel
    /// connection, never from client input, and Bot Messages never carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_channel: Option<MessageSourceChannel>,
}

impl MessageAdded {
    /// Checks the Card a Message carries fits what a Space accepts.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.files.len() > MAX_MESSAGE_FILES {
            return Err(EventDataError::Data(format!(
                "a Message carries at most {MAX_MESSAGE_FILES} Files"
            )));
        }
        if self
            .files
            .iter()
            .enumerate()
            .any(|(index, file)| self.files[..index].contains(file))
        {
            return Err(EventDataError::Data(
                "a Message lists a File once".to_owned(),
            ));
        }
        if let Some(file) = self.file
            && !self.files.is_empty()
            && self.files[0] != file
        {
            return Err(EventDataError::Data(
                "a Message's file is its first listed File".to_owned(),
            ));
        }
        if let Some(card) = &self.card {
            card.validate()?;
        }
        validate_app_context(&self.app_context)?;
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

/// The most Files one Message carries.
pub const MAX_MESSAGE_FILES: usize = 10;

/// Returns the canonical ordered File list of a Message.
///
/// `files` is deduplicated in order; when it is empty the legacy `file` is the
/// whole list; when `file` names a File absent from `files` it is placed first
/// because `file` is always the first File. Writers store the result in
/// both fields, with `file` set to its first element, so a reader that predates
/// `files` still sees the first attachment.
#[must_use]
pub fn canonical_message_files(file: Option<Id>, files: &[Id]) -> Vec<Id> {
    let mut canonical = Vec::with_capacity(files.len() + usize::from(file.is_some()));
    for id in files {
        if !canonical.contains(id) {
            canonical.push(*id);
        }
    }
    if let Some(file) = file
        && !canonical.contains(&file)
    {
        canonical.insert(0, file);
    }
    canonical
}

/// The kind of Card an MCP tool's app makes.
pub const APP_CARD_KIND: &str = "app";

/// The kind of Card that asks the acting User a Question.
pub const QUESTION_CARD_KIND: &str = "question";

/// The largest JSON a Card carries for its input or its result.
pub const MAX_CARD_VALUE_BYTES: usize = 64 * 1024;

/// The largest Content Security Policy a Card carries.
pub const MAX_CARD_CSP_BYTES: usize = 6 * 1024;

/// The most permissions one `app` Card carries.
pub const MAX_CARD_PERMISSIONS: usize = 8;

/// The permission an app Card may carry to write the clipboard.
pub const APP_CARD_PERMISSION_CLIPBOARD_WRITE: &str = "clipboard-write";

/// The most app-context entries one Message send carries.
pub const MAX_APP_CONTEXT_ENTRIES: usize = 4;

/// The most bytes one app-context entry carries.
pub const MAX_APP_CONTEXT_ENTRY_BYTES: usize = 4 * 1024;

/// The most bytes all app-context entries carry together.
pub const MAX_APP_CONTEXT_BYTES: usize = 16 * 1024;

/// The state an interactive app asked the host to keep for the next turn.
///
/// The text enters the Model's context for the Run the Message starts; it never
/// enters the Chat's visible text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct AppContextEntry {
    /// The Message whose app Card the state came from.
    pub message: Id,
    /// The text the app asked the host to keep.
    pub text: String,
}

impl AppContextEntry {
    /// Checks one entry fits the bounds a Space accepts.
    pub fn validate(&self) -> Result<(), EventDataError> {
        if self.text.contains('\0') {
            return Err(EventDataError::Data(
                "an app context cannot contain NUL".to_owned(),
            ));
        }
        if self.text.trim().is_empty() {
            return Err(EventDataError::Data(
                "an app context entry cannot be empty".to_owned(),
            ));
        }
        if self.text.len() > MAX_APP_CONTEXT_ENTRY_BYTES {
            return Err(EventDataError::Data(format!(
                "an app context entry must be at most {} KiB",
                MAX_APP_CONTEXT_ENTRY_BYTES / 1024
            )));
        }

        Ok(())
    }
}

/// Checks one Run-scoped app context's entries fit the bounds a Space keeps.
pub fn validate_app_context(entries: &[AppContextEntry]) -> Result<(), EventDataError> {
    if entries.len() > MAX_APP_CONTEXT_ENTRIES {
        return Err(EventDataError::Data(format!(
            "a Run carries at most {MAX_APP_CONTEXT_ENTRIES} app context entries"
        )));
    }
    let mut total: usize = 0;
    let mut seen = std::collections::HashSet::with_capacity(entries.len());
    for entry in entries {
        entry.validate()?;
        if !seen.insert(entry.message) {
            return Err(EventDataError::Data(
                "a Run names one app context Message once".to_owned(),
            ));
        }
        total = total.saturating_add(entry.text.len());
    }
    if total > MAX_APP_CONTEXT_BYTES {
        return Err(EventDataError::Data(format!(
            "a Run's app context must be at most {} KiB",
            MAX_APP_CONTEXT_BYTES / 1024
        )));
    }

    Ok(())
}

/// A Card a Message shows after its text.
///
/// A Card's kind picks the fields it takes: an `app` Card names the File that
/// holds its HTML and carries the tool's input and result, while a kind this
/// build does not know keeps its fields as bounded opaque data, so a client
/// shows a placeholder and a reader still replays the record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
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
    /// The MCP server that made the `app` Card, when the Space recorded one.
    ///
    /// A Card without it is a historical Card: the client shows it but cannot
    /// relay the app's calls to a server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The sandbox permissions the server's resource declared for an `app`.
    ///
    /// Only permissions this build knows are recorded; a reader that does not
    /// know one ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Vec<String>>,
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
        // Only an app Card names the server that made it or the sandbox
        // permissions it declared. An unknown kind stays opaque bounded data,
        // but it takes no app-only field either: a future kind that needs one
        // can bump the record's version with it.
        if self.kind != APP_CARD_KIND && (self.server.is_some() || self.permissions.is_some()) {
            return Err(EventDataError::Data(
                "only an app Card names its MCP server or permissions".to_owned(),
            ));
        }
        if let Some(permissions) = &self.permissions {
            if permissions.len() > MAX_CARD_PERMISSIONS {
                return Err(EventDataError::Data(format!(
                    "a Card carries at most {MAX_CARD_PERMISSIONS} permissions"
                )));
            }
            let mut seen = std::collections::HashSet::with_capacity(permissions.len());
            for permission in permissions {
                if permission.is_empty()
                    || permission.len() > 64
                    || !permission
                        .bytes()
                        .all(|byte| byte.is_ascii_graphic() || byte == b' ')
                {
                    return Err(EventDataError::Data(
                        "a Card's permission is at most 64 bytes of printable ASCII".to_owned(),
                    ));
                }
                if !seen.insert(permission) {
                    return Err(EventDataError::Data(
                        "a Card's permissions do not repeat".to_owned(),
                    ));
                }
                if self.kind == APP_CARD_KIND
                    && permission.as_str() != APP_CARD_PERMISSION_CLIPBOARD_WRITE
                {
                    return Err(EventDataError::Data(
                        "an app Card carries only a permission this Space supports".to_owned(),
                    ));
                }
            }
        }
        if self.kind == INVITATION_CARD_KIND {
            if self.file.is_some()
                || self.result.is_some()
                || self.csp.is_some()
                || self.question.is_some()
            {
                return Err(EventDataError::Data(
                    "an invitation Card carries only its input".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "an invitation Card must carry its input".to_owned(),
                ));
            };
            InvitationCardReference::from_json_value(input)?;
        } else if self.kind == ACTION_CARD_KIND {
            if self.file.is_some()
                || self.result.is_some()
                || self.csp.is_some()
                || self.question.is_some()
            {
                return Err(EventDataError::Data(
                    "an action Card carries only its input".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "an action Card must carry its input".to_owned(),
                ));
            };
            ActionCardInput::from_json_value(input)?;
        } else if self.kind == VIEW_CARD_KIND {
            if self.file.is_some()
                || self.result.is_some()
                || self.csp.is_some()
                || self.question.is_some()
            {
                return Err(EventDataError::Data(
                    "a view Card carries only its input".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "a view Card must carry its input".to_owned(),
                ));
            };
            ViewCardInput::from_json_value(input)?;
        } else if self.kind == WIDGET_CARD_KIND {
            if self.result.is_some() || self.csp.is_some() || self.question.is_some() {
                return Err(EventDataError::Data(
                    "a widget Card carries only its HTML File and metadata input".to_owned(),
                ));
            }
            if self.file.is_none() {
                return Err(EventDataError::Data(
                    "a widget Card must carry the File that holds its HTML".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "a widget Card must carry its input".to_owned(),
                ));
            };
            WidgetCardInput::from_json_value(input)?;
        } else if self.kind == BOT_TEMPLATE_CARD_KIND {
            if self.file.is_some()
                || self.result.is_some()
                || self.csp.is_some()
                || self.question.is_some()
            {
                return Err(EventDataError::Data(
                    "a bot_template Card carries only its input".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "a bot_template Card must carry its input".to_owned(),
                ));
            };
            BotTemplateCardReference::from_json_value(input)?;
        } else if self.kind == SKILL_SAVE_CARD_KIND {
            if self.file.is_some()
                || self.result.is_some()
                || self.csp.is_some()
                || self.question.is_some()
            {
                return Err(EventDataError::Data(
                    "a skill_save Card carries only its input".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "a skill_save Card must carry its input".to_owned(),
                ));
            };
            SkillSaveCardReference::from_json_value(input)?;
        } else if self.kind == TASK_CARD_KIND {
            if self.file.is_some()
                || self.result.is_some()
                || self.csp.is_some()
                || self.question.is_some()
            {
                return Err(EventDataError::Data(
                    "a task Card carries only its input".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "a task Card must carry its input".to_owned(),
                ));
            };
            TaskCardReference::from_json_value(input)?;
        } else if self.kind == TASK_LIST_CARD_KIND {
            if self.file.is_some()
                || self.result.is_some()
                || self.csp.is_some()
                || self.question.is_some()
            {
                return Err(EventDataError::Data(
                    "a task_list Card carries only its input".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "a task_list Card must carry its input".to_owned(),
                ));
            };
            TaskListCardInput::from_json_value(input)?;
        } else if self.kind == TASK_DETAIL_CARD_KIND {
            if self.file.is_some()
                || self.result.is_some()
                || self.csp.is_some()
                || self.question.is_some()
            {
                return Err(EventDataError::Data(
                    "a task_detail Card carries only its input".to_owned(),
                ));
            }
            let Some(input) = &self.input else {
                return Err(EventDataError::Data(
                    "a task_detail Card must carry its input".to_owned(),
                ));
            };
            TaskDetailCardInput::from_json_value(input)?;
        } else if self.kind == PAGE_CARD_KIND {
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

/// The data of `neha.file.deleted`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct FileDeleted {
    /// The removed File identifier.
    pub file: Id,
    /// The Conversation (Board) it belonged to.
    pub chat: Id,
}

/// A File does not fit the bounds a Space accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    /// The name is empty, too long, or a path.
    #[error("a File name must be 1 to 255 bytes and must not be a path")]
    Name,
    /// The media type is empty, too long, or not one valid MIME value.
    #[error("a File's media type must be 1 to 127 bytes of valid MIME syntax")]
    MediaType,
    /// The size is over the largest File a Space accepts.
    #[error("a File must be at most 100 MB")]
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
            || media_type.contains(',')
            || !media_type
                .bytes()
                .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        {
            return Err(FileError::MediaType);
        }

        valid_media_type(media_type)
    }

    /// Checks that the File fits the bounds every Space accepts.
    ///
    /// Historical events predating strict upload MIME validation only checked
    /// the printable-ASCII length envelope, so record replay and Space import
    /// keep that envelope here while upload boundaries call
    /// [`Self::check_media_type`].
    pub fn validate(&self) -> Result<(), FileError> {
        Self::check_name(&self.name)?;
        if self.media_type.is_empty()
            || self.media_type.len() > MAX_MEDIA_TYPE_BYTES
            || !self
                .media_type
                .bytes()
                .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        {
            return Err(FileError::MediaType);
        }
        if self.size > MAX_FILE_BYTES {
            return Err(FileError::Size);
        }
        if !is_sha256(&self.sha256) {
            return Err(FileError::Digest);
        }

        Ok(())
    }
}

/// Validates one `type/subtype` and its RFC 9110 parameter list.
///
/// The field stays printable ASCII, with spaces as the only whitespace. A
/// parameter value is either a token or a quoted-string; commas are refused
/// even inside quotes so no consumer can reinterpret one recorded value as a
/// list of media types.
fn valid_media_type(media_type: &str) -> Result<(), FileError> {
    let bytes = media_type.as_bytes();
    let Some(slash) = bytes.iter().position(|byte| *byte == b'/') else {
        return Err(FileError::MediaType);
    };
    if !media_type_token(&bytes[..slash]) {
        return Err(FileError::MediaType);
    }
    let subtype_start = slash + 1;
    let mut cursor = subtype_start;
    while cursor < bytes.len() && media_type_tchar(bytes[cursor]) {
        cursor += 1;
    }
    if cursor == subtype_start {
        return Err(FileError::MediaType);
    }

    while cursor < bytes.len() {
        cursor = skip_media_type_spaces(bytes, cursor);
        if cursor == bytes.len() || bytes[cursor] != b';' {
            return Err(FileError::MediaType);
        }
        cursor += 1;
        cursor = skip_media_type_spaces(bytes, cursor);
        let name_start = cursor;
        while cursor < bytes.len() && media_type_tchar(bytes[cursor]) {
            cursor += 1;
        }
        if cursor == name_start || cursor == bytes.len() || bytes[cursor] != b'=' {
            return Err(FileError::MediaType);
        }
        cursor += 1;
        if cursor == bytes.len() {
            return Err(FileError::MediaType);
        }
        if bytes[cursor] == b'"' {
            cursor += 1;
            let mut closed = false;
            while cursor < bytes.len() {
                match bytes[cursor] {
                    b'"' => {
                        cursor += 1;
                        closed = true;
                        break;
                    }
                    b'\\' => {
                        cursor += 1;
                        if cursor == bytes.len()
                            || !(bytes[cursor].is_ascii_graphic() || bytes[cursor] == b' ')
                        {
                            return Err(FileError::MediaType);
                        }
                        cursor += 1;
                    }
                    byte if byte.is_ascii_graphic() || byte == b' ' => cursor += 1,
                    _ => return Err(FileError::MediaType),
                }
            }
            if !closed {
                return Err(FileError::MediaType);
            }
        } else {
            let value_start = cursor;
            while cursor < bytes.len() && media_type_tchar(bytes[cursor]) {
                cursor += 1;
            }
            if cursor == value_start {
                return Err(FileError::MediaType);
            }
        }
    }

    Ok(())
}

fn skip_media_type_spaces(bytes: &[u8], mut cursor: usize) -> usize {
    while bytes.get(cursor) == Some(&b' ') {
        cursor += 1;
    }
    cursor
}

fn media_type_token(token: &[u8]) -> bool {
    !token.is_empty() && token.iter().copied().all(media_type_tchar)
}

fn media_type_tchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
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

/// How often a User's Bots ask before acting.
///
/// A User's preference applies to every Bot that acts for them. Standard keeps
/// the recorded rules; NeverAsk drops routine confirmations but never the hard
/// boundaries a Bot cannot cross without the User. Auto keeps the Standard
/// boundaries and lets the configured review Model allow a routine external
/// write that clearly serves the request; without a review Model it behaves as
/// Standard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    /// Sandboxed and read-only actions run on their own; external writes and
    /// this machine's boundaries ask first.
    #[default]
    Standard,
    /// Routine confirmations are skipped; deletion, permission changes, and
    /// this machine's folder boundary still ask.
    NeverAsk,
    /// A configured review Model may allow a routine external write that
    /// serves the request; every hard boundary still asks.
    Auto,
}

impl ApprovalMode {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::NeverAsk => "never_ask",
            Self::Auto => "auto",
        }
    }

    /// Reads a wire name.
    #[must_use]
    pub fn parse(mode: &str) -> Option<Self> {
        match mode {
            "standard" => Some(Self::Standard),
            "never_ask" => Some(Self::NeverAsk),
            "auto" => Some(Self::Auto),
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

impl RuleEffect {
    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Allow => "allow",
        }
    }
}

/// The data of `neha.rule.added`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct RuleAdded {
    /// The rule.
    pub rule: Id,
    /// The Bot it constrains.
    pub bot: Id,
    /// The Computer whose actions this rule covers.
    ///
    /// Absent covers the Bot's Home Computer only, which is how a rule written
    /// before a Bot could use a second Computer replays. It never covers a
    /// granted Computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<Id>,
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
pub struct SkillScript {
    /// The script's file name within the skill, one path component.
    pub name: String,
    /// The digest of its bytes in the File store.
    pub sha256: String,
    /// Whether running this script reads content from outside the Computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external_read: bool,
    /// Whether every run of this script must ask the User, with no lasting
    /// allow rule.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_ask: bool,
    /// Whether every run of this script only reads and changes nothing, so it
    /// joins the external-taint read-only exemption and drops the Approval
    /// card's irreversible warning.
    ///
    /// The exemption applies only to a script installed from a manifest that
    /// declared `readOnly`, and only when the call's skill, script name, and
    /// `sha256` digest all match that declaration. A declared script runs
    /// without an extra card for external taint alone; the machine's own
    /// `Allow`/`Ask` policy, a first use, a first script run, and an explicit
    /// `Ask` rule still decide, and `alwaysAsk` or an outgoing draft still
    /// forces its card. It never relaxes a shell, write, or MCP tool.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// The editable outgoing draft this script sends, when it sends one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outgoing_draft: Option<OutgoingDraftSpec>,
}

/// Keeps safety metadata a script already had while its bytes stay unchanged.
///
/// A package update may refresh a script's manifest while reusing the exact
/// same bytes. Historical actions still point at that digest, so an update
/// must not silently remove `external_read`, `always_ask`, or an outgoing
/// draft gate from a script whose bytes did not change. Changes that add
/// protection or replace the script bytes apply normally.
///
/// `read_only` is deliberately not preserved, and that direction is
/// fail-closed: the incoming declaration is the only authority. Removing
/// `readOnly` from a manifest therefore removes the external-taint read-only
/// exemption even when the script's bytes stay the same, while re-declaring it
/// covers the new bytes. Preserving a stale `read_only` would keep an
/// exemption the manifest no longer claims.
pub fn preserve_script_safety_metadata(existing: &[SkillScript], incoming: &mut [SkillScript]) {
    for script in incoming {
        let Some(previous) = existing
            .iter()
            .find(|candidate| candidate.name == script.name && candidate.sha256 == script.sha256)
        else {
            continue;
        };
        script.external_read |= previous.external_read;
        script.always_ask |= previous.always_ask;
        if script.outgoing_draft.is_none() {
            script.outgoing_draft = previous.outgoing_draft.clone();
        }
    }
}

/// A reference or asset a skill carries, stored in the File store by digest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
pub struct SkillFile {
    /// The skill-relative path of the file.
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
    /// The reference documents it carries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<SkillFile>,
    /// The assets it carries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assets: Vec<SkillFile>,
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
            if let Some(draft) = &script.outgoing_draft {
                draft.validate_script().map_err(EventDataError::Data)?;
            }
            if !seen.insert(&script.name) {
                return Err(EventDataError::Data(
                    "a skill carries one script under each name".to_owned(),
                ));
            }
        }
        validate_skill_files(&self.references, "reference")?;
        validate_skill_files(&self.assets, "asset")?;
        Ok(())
    }
}

/// The data of `neha.skill.updated`.
///
/// The library, Bot, package, and author stay the ones the addition recorded;
/// this event replaces only the skill's document and files.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillUpdated {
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
    /// The reference documents it carries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<SkillFile>,
    /// The assets it carries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assets: Vec<SkillFile>,
    /// The package that brought it, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<Id>,
}

impl SkillUpdated {
    /// Checks the data against what a skill may hold.
    pub fn validate(&self) -> Result<(), EventDataError> {
        SkillAdded {
            skill: self.skill,
            library: self.library,
            bot: self.bot,
            name: self.name.clone(),
            description: self.description.clone(),
            body: self.body.clone(),
            scripts: self.scripts.clone(),
            references: self.references.clone(),
            assets: self.assets.clone(),
            plugin: self.plugin,
        }
        .validate()
    }
}

/// Checks the files under one of a skill's supplementary directories.
fn validate_skill_files(files: &[SkillFile], kind: &str) -> Result<(), EventDataError> {
    let mut seen = std::collections::HashSet::new();
    for file in files {
        if !valid_skill_file_path(&file.name) {
            return Err(EventDataError::Data(format!(
                "a skill {kind} name is a relative path inside its directory"
            )));
        }
        if !is_sha256(&file.sha256) {
            return Err(EventDataError::Data(format!(
                "a skill {kind} is named by the digest of its bytes"
            )));
        }
        if !seen.insert(&file.name) {
            return Err(EventDataError::Data(format!(
                "a skill carries one {kind} under each name"
            )));
        }
    }
    Ok(())
}

/// Whether a supplementary skill file names one normalized relative path.
#[must_use]
pub fn valid_skill_file_path(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 1024
        && normalize_relative(name).as_deref() == Some(name)
        && !name.starts_with('/')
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct BotSkillEnabled {
    /// The Bot.
    pub bot: Id,
    /// The skill it may use.
    pub skill: Id,
}

/// The data of `neha.bot.skill.disabled`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
pub const MAX_PLUGIN_SOURCE_IDENTITY_BYTES: usize = 8192;
/// The most skipped lines the record keeps for one package.
pub const MAX_PLUGIN_SKIPPED_LINES: usize = 32;
/// The most bytes one skipped line of a package may carry.
pub const MAX_PLUGIN_SKIPPED_LINE_BYTES: usize = 512;
/// The most bytes every skipped line of one package may carry together.
pub const MAX_PLUGIN_SKIPPED_BYTES: usize = 16 * 1024;

/// The data of `neha.plugin.installed`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
    /// MCP tools whose calls become editable outgoing drafts.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub mcp_outgoing_drafts: std::collections::BTreeMap<String, OutgoingDraftSpec>,
    /// The package declared MCP outgoing drafts that could not be trusted, so
    /// every MCP tool it brought keeps an ordinary forced approval.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mcp_outgoing_drafts_forced: bool,
}

impl PluginInstalled {
    /// Checks the fields a record reader relies on.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_plugin_metadata(
            &self.name,
            self.version.as_deref(),
            &self.digest,
            self.commit.as_deref(),
            &self.source,
            self.source_identity.as_deref(),
        )?;
        validate_plugin_outgoing_drafts(&self.mcp_outgoing_drafts, self.mcp_outgoing_drafts_forced)
    }
}

/// Checks the package metadata an installation and an update share.
fn validate_plugin_metadata(
    name: &str,
    version: Option<&str>,
    digest: &str,
    commit: Option<&str>,
    source: &str,
    source_identity: Option<&str>,
) -> Result<(), EventDataError> {
    let valid = |text: &str, limit: usize| {
        !text.is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
    };

    if !valid(name, 64) {
        return Err(EventDataError::Data("a package names a name".to_owned()));
    }
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(EventDataError::Data(
            "a package digest is a sha256 hex string".to_owned(),
        ));
    }
    if version.is_some_and(|text| !valid(text, 128)) {
        return Err(EventDataError::Data(
            "a package version is short text".to_owned(),
        ));
    }
    if commit.is_some_and(|text| !valid(text, 128)) {
        return Err(EventDataError::Data(
            "a package commit is short text".to_owned(),
        ));
    }
    if !valid(source, MAX_PLUGIN_SOURCE_BYTES) {
        return Err(EventDataError::Data(
            "a package names its source".to_owned(),
        ));
    }
    if source_identity.is_some_and(|text| !valid(text, MAX_PLUGIN_SOURCE_IDENTITY_BYTES)) {
        return Err(EventDataError::Data(
            "a package source identity is short text".to_owned(),
        ));
    }

    Ok(())
}

/// The data of `neha.plugin.updated`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginUpdated {
    /// The package, whose identity the update keeps.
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
    /// The stable origin identity used to decide whether the update may reuse
    /// component ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_identity: Option<String>,
    /// The MCP servers it brings now.
    #[serde(default)]
    pub servers: Vec<Id>,
    /// The skills it brings now.
    #[serde(default)]
    pub skills: Vec<Id>,
    /// MCP tools whose calls become editable outgoing drafts.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub mcp_outgoing_drafts: std::collections::BTreeMap<String, OutgoingDraftSpec>,
    /// The package declared MCP outgoing drafts that could not be trusted, so
    /// every MCP tool it brought keeps an ordinary forced approval.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mcp_outgoing_drafts_forced: bool,
}

impl PluginUpdated {
    /// Checks the fields a record reader relies on.
    pub fn validate(&self) -> Result<(), EventDataError> {
        validate_plugin_metadata(
            &self.name,
            self.version.as_deref(),
            &self.digest,
            self.commit.as_deref(),
            &self.source,
            self.source_identity.as_deref(),
        )?;
        validate_plugin_outgoing_drafts(&self.mcp_outgoing_drafts, self.mcp_outgoing_drafts_forced)
    }
}

/// Checks the MCP outgoing-draft declarations a package records.
fn validate_plugin_outgoing_drafts(
    drafts: &std::collections::BTreeMap<String, OutgoingDraftSpec>,
    forced: bool,
) -> Result<(), EventDataError> {
    let _ = forced;
    for (tool, spec) in drafts {
        if tool.is_empty()
            || tool.len() > 128
            || tool.chars().any(char::is_control)
            || spec.validate_mcp().is_err()
        {
            return Err(EventDataError::Data(
                "a package declares an invalid MCP outgoing draft".to_owned(),
            ));
        }
    }
    Ok(())
}

/// The data of `neha.plugin.reported`.
///
/// The install's own report of the parts it skipped, one line each. It is a
/// kind of its own rather than a field of `neha.plugin.installed`, so a record
/// written by a build that knows only the first version of that event still
/// reads: the report is an added event, not a changed one.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginRemoved {
    /// The package.
    pub plugin: Id,
}

/// The data of `neha.plugin.enabled`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
#[ts(export_to = "record.ts")]
#[serde(deny_unknown_fields)]
pub struct PluginEnabled {
    /// The package.
    pub plugin: Id,
}

/// The data of `neha.plugin.disabled`.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Deserialize, TS)]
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
            MemoryScope::User | MemoryScope::Group | MemoryScope::Board => {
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
/// The exact answer one Record tool call gave its Bot: its run, step, and
/// call, and the text the Model read. A Record call is a memory tool or a
/// read-only history or Group tool; the answer covers a no-op, a refusal, and
/// an error alike, so a replay returns it instead of running the call again.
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

impl From<vault::VaultError> for EventDataError {
    fn from(error: vault::VaultError) -> Self {
        Self::Data(error.to_string())
    }
}
