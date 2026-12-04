//! The command surface's wire vocabulary.
//!
//! A client opens one WebSocket, sends `hello`, then commands and
//! subscriptions. Each command is accepted, committed to the record, and
//! confirmed with its result. Events follow the cursor of the record.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::ErrorCode;
use crate::id::Id;
use crate::record::{
    Author, BotAccess, ComputerSharing, Event, GroupBotSubscription, GroupMemberRef,
    GroupPrincipal, GroupRole, InFlightMode, PageAccess, QuestionDecision, RuleEffect,
    SkillLibrary,
};
use crate::seq::Seq;
use crate::time::Timestamp;
use crate::vault::{VaultBots, VaultKind};

/// The protocol version this build speaks.
pub const PROTOCOL_VERSION: u16 = 20;

/// The largest frame a client or the Space accepts.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// The capability a caller names to receive the memory event kinds.
pub const MEMORY_CAPABILITY: &str = "memory";

/// The capability a caller names to receive the compaction event kind.
pub const COMPACTION_CAPABILITY: &str = "compaction";

/// The capability a caller names to receive the plan event kind.
pub const PLAN_CAPABILITY: &str = "plan";

/// The capability a caller names to receive a package install's report.
pub const PACKAGE_REPORT_CAPABILITY: &str = "package_report";

/// The capability a caller names to read a Model's thinking mapping in
/// Provider event payloads and the `off` thinking level.
///
/// A caller that does not name it receives the shape written before those
/// existed: a Provider event carries no mapping on its Model entries, and a
/// Bot set to `off` arrives as the level clear an older vocabulary knows.
pub const THINKING_CAPABILITY: &str = "thinking";

/// The capability a caller names to read the Model metadata added with the
/// catalog-first configuration: a Model's source, sparse overrides, display
/// name, lifecycle status, and release date.
///
/// A caller that does not name it receives the Provider event shape written
/// before those fields existed. The recorded event keeps them either way.
pub const MODEL_METADATA_CAPABILITY: &str = "model_metadata";

/// The capability a caller names to read the fallback and per-field provenance
/// added after the first Model metadata shape.
pub const MODEL_METADATA_FIELDS_CAPABILITY: &str = "model_metadata_fields";

/// The capability a caller names to read the picture a Bot was created with.
///
/// A caller that does not name it receives the create shape written before the
/// field existed: the event's `picture` key is removed for that reader alone.
/// The recorded event keeps it either way.
pub const BOT_PICTURE_CAPABILITY: &str = "bot_picture";
pub const BOT_RESPONSE_CAPABILITY: &str = "bot_response";
/// The capability a caller names to read a Bot's Space management flag in
/// Bot event payloads.
pub const BOT_MANAGEMENT_CAPABILITY: &str = "bot_management";
/// The capability a caller names to receive the Vault event kinds.
pub const VAULT_CAPABILITY: &str = "vault";

/// The capability a caller names to receive the Vault update event kind.
///
/// A capability admits only the kinds it was published with, so the update kind
/// has its own: a client written before an entry could be edited keeps reading
/// the six `vault` kinds and skips an update it does not know.
pub const VAULT_UPDATE_CAPABILITY: &str = "vault_update";

/// The capability a caller names to receive the screen control event kinds:
/// who holds a screen, why a run stands aside for it, and when it works again.
pub const SCREEN_CAPABILITY: &str = "screen";

/// A client that reloads Computer views when live channel observations change.
pub const COMPUTER_CHANGES_CAPABILITY: &str = "computer_changes";

/// The capability a caller names to receive the Page event kinds.
pub const PAGE_CAPABILITY: &str = "page";

/// The capability a caller names to receive Question event kinds.
pub const QUESTION_CAPABILITY: &str = "question";

/// The capability a caller names to receive Approval and credential expiry.
pub const EXPIRY_CAPABILITY: &str = "expiry";

/// The capability a caller names to change its notification mutes.
pub const NOTIFICATION_MUTE_CAPABILITY: &str = "notification_mute";

/// The capability a caller names to receive the in-flight-mode preference
/// event.
pub const IN_FLIGHT_MODE_CAPABILITY: &str = "in_flight_mode";

/// The capability a caller names to receive the Primary Bot event.
pub const PRIMARY_BOT_CAPABILITY: &str = "primary_bot";

/// The capability a caller names to report its active desktop lease.
pub const PRESENCE_CAPABILITY: &str = "presence";

/// The capability a caller names to read Standing Work events.
pub const STANDING_WORK_CAPABILITY: &str = "standing_work";

/// Returns the capability a caller must name to read one event kind the
/// protocol version does not already carry.
///
/// A kind this function does not name is one every caller of the current
/// protocol version reads; the memory, compaction, plan, package-report, vault,
/// vault-update, screen, page, Question, expiry, and Standing Work kinds are the
/// later Presentation kinds a capability admits.
#[must_use]
pub const fn event_capability(kind: crate::record::EventKind) -> Option<&'static str> {
    match kind {
        crate::record::EventKind::MemoryAdded
        | crate::record::EventKind::MemoryRemoved
        | crate::record::EventKind::MemoryAnswered => Some(MEMORY_CAPABILITY),
        crate::record::EventKind::ChatCompacted => Some(COMPACTION_CAPABILITY),
        crate::record::EventKind::RunPlanned => Some(PLAN_CAPABILITY),
        crate::record::EventKind::PluginReported => Some(PACKAGE_REPORT_CAPABILITY),
        crate::record::EventKind::VaultRequested
        | crate::record::EventKind::VaultSaved
        | crate::record::EventKind::VaultAnswered
        | crate::record::EventKind::VaultDeclined
        | crate::record::EventKind::VaultRemoved
        | crate::record::EventKind::VaultUsed => Some(VAULT_CAPABILITY),
        crate::record::EventKind::VaultUpdated => Some(VAULT_UPDATE_CAPABILITY),
        crate::record::EventKind::ScreenControl
        | crate::record::EventKind::RunWaiting
        | crate::record::EventKind::RunResumed => Some(SCREEN_CAPABILITY),
        crate::record::EventKind::PageCreated
        | crate::record::EventKind::PageSaved
        | crate::record::EventKind::PageRenamed
        | crate::record::EventKind::PageAccessChanged
        | crate::record::EventKind::PageDeleted => Some(PAGE_CAPABILITY),
        crate::record::EventKind::QuestionRequested
        | crate::record::EventKind::QuestionDecided
        | crate::record::EventKind::QuestionExpired => Some(QUESTION_CAPABILITY),
        crate::record::EventKind::NotificationMuted => Some(NOTIFICATION_MUTE_CAPABILITY),
        crate::record::EventKind::UserInFlightMode => Some(IN_FLIGHT_MODE_CAPABILITY),
        crate::record::EventKind::UserPrimaryBotSet => Some(PRIMARY_BOT_CAPABILITY),
        crate::record::EventKind::ApprovalExpired | crate::record::EventKind::CredentialExpired => {
            Some(EXPIRY_CAPABILITY)
        }
        crate::record::EventKind::StandingWorkAdded
        | crate::record::EventKind::StandingWorkUpdated
        | crate::record::EventKind::StandingWorkRemoved
        | crate::record::EventKind::StandingWorkFired
        | crate::record::EventKind::StandingWorkFingerprint
        | crate::record::EventKind::StandingWorkAutoPaused => Some(STANDING_WORK_CAPABILITY),
        _ => None,
    }
}

/// A frame a client sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    /// Opens the session and states the protocol version.
    Hello {
        /// The protocol version the client speaks.
        version: u16,
        /// Optional capabilities the client understands.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
        /// The session's IANA time zone; an unknown name is ignored.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        time_zone: Option<String>,
        /// The client build identity, for diagnostics only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release: Option<String>,
    },
    /// Runs one command.
    Command {
        /// The client's identifier for the command.
        id: Id,
        /// The command.
        command: CommandCall,
    },
    /// Reads the record after a cursor.
    Subscribe {
        /// The client's identifier for the subscription.
        id: Id,
        /// The cursor to resume from; the beginning when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<Seq>,
        /// The page size the client asks for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
}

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
    /// Sets the Bot the caller opens first, or clears the choice.
    UserPrimaryBotSet {
        /// The Bot the caller owns, or none to clear the choice.
        bot: Option<Id>,
    },
    /// Reports this desktop session's active conversation lease.
    PresenceReport {
        /// Whether the client is visible and focused.
        active: bool,
        /// The Conversation currently in view, when active.
        conversation: Option<Id>,
    },
    /// Lists the Standing Work the caller may manage for one Bot.
    StandingWorkList {
        /// The Bot whose Standing Work to list.
        bot: Id,
    },
    /// Changes a Standing Work. Only its creator or the Bot owner may.
    StandingWorkUpdate(crate::record::StandingWorkUpdate),
    /// Removes a Standing Work. Only its creator or the Bot owner may.
    StandingWorkRemove {
        /// The Standing Work to remove.
        work: Id,
    },
    /// Runs a Standing Work once now, under the usual firing limits.
    StandingWorkRun {
        /// The Standing Work to run.
        work: Id,
    },
    /// Lists a Standing Work's recent firings, newest first.
    StandingWorkHistory {
        /// The Standing Work whose history to read.
        work: Id,
        /// The maximum number of firings; absent means 20 and the cap is 20.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    /// Connects a Provider to the Space.
    ProviderAdd(ProviderAdd),
    /// Connects a known vendor whose preset comes from the catalog.
    ProviderConnect(ProviderConnect),
    /// Discovers the Models a Provider offers now.
    ProviderRefresh {
        /// The Provider to refresh.
        provider: Id,
    },
    /// Replaces a Provider's API key.
    ProviderUpdate(ProviderUpdate),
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
    /// Replaces the values a manual Model sends for its thinking levels.
    ///
    /// Only an Admin changes one, and only for a Model of a manual Provider: a
    /// catalog vendor's Models keep the values their catalog entry derives.
    ModelThinkingSet {
        /// The Model to change.
        model: Id,
        /// One entry per accepted level, or absent to reset the Model.
        ///
        /// A reset restores the defaults of the Model's protocol for a Model
        /// that has a mapping, and leaves a Model that has none untouched.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        levels: Option<Vec<ThinkingLevelInput>>,
    },
    /// States fields of one Model, leaving every other field inherited.
    ModelSet(ModelSet),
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
    /// Adds a real Computer the User just paired.
    ComputerAdd {
        /// The pairing code the machine showed.
        code: String,
    },
    /// Lists the caller's Computers.
    ComputerList,
    /// Creates a Hosted Computer.
    ComputerCreate(ComputerCreate),
    /// Changes who may use a Computer.
    ComputerUpdate(ComputerUpdate),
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
    /// Approves a CLI's device code as the signed-in User.
    DeviceApprove {
        /// The device code the CLI showed.
        code: String,
    },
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
    /// Lists the caller's Chats.
    ChatList,
    /// Lists the caller's Chats and Groups.
    ConversationList,
    /// Creates a Group.
    GroupCreate(GroupCreate),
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
    /// Lists a Group's Threads, most recently active first.
    GroupThreadsList {
        /// The Group.
        group: Id,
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
    /// Deletes a Group the caller owns.
    GroupDelete {
        /// The Group.
        group: Id,
    },
    /// Creates a Task in a Group, with a new root Message.
    TaskCreate {
        /// The Group.
        group: Id,
        /// The Task's first Message.
        text: String,
        /// A named Bot, when the Task names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assignee: Option<Id>,
        /// The labels a Board matches.
        #[serde(default)]
        tags: Vec<String>,
        /// Tasks that must complete first.
        #[serde(default)]
        needs: Vec<Id>,
    },
    /// Turns an existing root Message into a Task.
    TaskPromote {
        /// The root Message.
        message: Id,
        /// A named Bot, when the Task names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        assignee: Option<Id>,
        /// The labels a Board matches.
        #[serde(default)]
        tags: Vec<String>,
        /// Tasks that must complete first.
        #[serde(default)]
        needs: Vec<Id>,
    },
    /// Changes a Task's assignee, labels, or dependencies.
    TaskUpdate {
        /// The Task.
        task: Id,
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
    /// Lists Tasks in a Group or Board.
    TaskList {
        /// The Group, when the list is its Board.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<Id>,
        /// The Board, when a Board owns the list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<Id>,
    },
    /// Shows one Task.
    TaskShow {
        /// The Task.
        task: Id,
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
    /// Creates a Board.
    BoardCreate {
        /// Its name.
        name: String,
        /// The Bots that may claim its Tasks.
        #[serde(default)]
        claimants: Vec<Id>,
        /// The labels its Tasks match.
        #[serde(default)]
        tags: Vec<String>,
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
    },
    /// Deletes a Board.
    BoardDelete {
        /// The Board.
        board: Id,
    },
    /// Lists the caller's Boards.
    BoardList,
    /// Shows one Board.
    BoardShow {
        /// The Board.
        board: Id,
    },
    /// Chooses the Board a Group's Tasks use.
    GroupBoardSet {
        /// The Group.
        group: Id,
        /// The Board, or none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        board: Option<Id>,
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
    },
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
    /// Reads a Chat's Messages.
    ChatRead {
        /// The Chat.
        chat: Id,
        /// Starts after this cursor.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<Seq>,
    },
    /// Reads a Chat's or Group's Messages.
    ConversationRead {
        /// The Conversation.
        conversation: Id,
        /// Starts after this cursor.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<Seq>,
        /// Only this Thread's root and replies, when named.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        thread: Option<Id>,
    },
    /// Searches the record the caller can read.
    ///
    /// The answer groups the newest matches by kind; `older` widens each
    /// group to older matches.
    Search(Search),
    /// Sends a Message to a Chat.
    MessageSend(MessageSend),
    /// Shows one run.
    RunShow {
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
    },
    /// Answers or skips a Question.
    QuestionDecide {
        /// The Question.
        question: Id,
        /// The acting User's answer.
        decision: QuestionDecision,
    },
    /// Lists the Questions of one Conversation the caller can read, with their state.
    QuestionList {
        /// The Chat or Group.
        conversation: Id,
    },
    /// Answers a run's takeover request.
    TakeoverDecide {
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
    /// Connects an MCP server.
    McpAdd(McpAdd),
    /// Lists the MCP servers the caller may see.
    McpList,
    /// Lists the tools one visible MCP server offers with the caller's credential.
    McpTools {
        /// The server whose tools to read.
        server: Id,
    },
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
    /// Installs an Agent Plugins package from an allowed source.
    PluginInstall {
        /// The source: a repository URL pinned to a commit, or a directory.
        source: String,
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
    /// Answers a pending credential request with a value for the Vault.
    VaultSubmit {
        /// The request.
        request: Id,
        /// The value; the Space seals it and never records it.
        #[ts(type = "string")]
        value: VaultSecret,
    },
    /// Declines a pending credential request.
    VaultDecline {
        /// The request.
        request: Id,
    },
    /// Changes one of the caller's Vault entries' label, hint, or Bots.
    VaultUpdate(VaultUpdate),
    /// Replaces one of the caller's Vault entries' value.
    VaultReplace {
        /// The entry.
        entry: Id,
        /// The value; the Space seals it and never records it.
        #[ts(type = "string")]
        value: VaultSecret,
    },
    /// Lists the Space's Users and their roles.
    UserList,
    /// Makes an invitation link that admits one new User as a Member.
    InvitationCreate,
    /// Makes an invitation link that admits one new User as a Member and
    /// carries the given label, which the pending list shows.
    InvitationCreateLabeled {
        /// A short label naming who the invitation is for, which the pending
        /// list shows. It carries nothing the link needs.
        label: String,
    },
    /// Lists the invitations that still admit one User.
    InvitationList,
    /// Revokes a pending invitation.
    InvitationRevoke {
        /// The invitation.
        invitation: Id,
    },
    /// Starts an Authenticator for the caller. The Space answers the seed
    /// once: as the URI a QR code carries, and as text to type.
    AuthenticatorStart,
    /// Confirms the caller's waiting seed with one code, which turns the
    /// Authenticator on.
    AuthenticatorConfirm {
        /// A code the caller's Authenticator shows.
        code: String,
    },
    /// Removes the caller's Authenticator with one code.
    AuthenticatorRemove {
        /// A code the caller's Authenticator shows.
        code: String,
    },
    /// Removes another User's Authenticator, so that User can sign in with
    /// the password alone and add a new one. Only the Space Owner or an Admin may.
    AuthenticatorReset {
        /// The User whose Authenticator to remove.
        user: Id,
    },
    /// Reads the Space's settings.
    SpaceSettings,
    /// Changes the Space's settings. Only the Space Owner or an Admin may.
    SpaceUpdate {
        /// Whether a User who joins receives their first Bot.
        welcome_bot: bool,
        /// Whether all Standing Work is paused; absent preserves false for old clients.
        #[serde(default)]
        standing_work_paused: bool,
    },
    /// Changes the Space's Desktop quotas. Only the Space Owner or an Admin
    /// may.
    SpaceQuotasUpdate {
        /// How many Desktops one User may hold.
        desktops_per_user: u32,
        /// How many Desktops the whole Space may hold.
        desktops_per_space: u32,
    },
    /// Changes a User's role.
    UserSetRole {
        /// The User.
        user: Id,
        /// The role it takes: an Admin or a Member.
        role: crate::role::Role,
    },
    /// Transfers the Space to another User.
    UserTransfer {
        /// The User who becomes the Owner.
        user: Id,
    },
    /// Lists the clients signed in as the caller.
    SessionList,
    /// Ends one of the caller's sessions.
    SessionRevoke {
        /// The session.
        session: Id,
    },
    /// Ends every session of the caller.
    SessionRevokeAll,
    /// Changes the caller's password.
    PasswordChange {
        /// The password the caller signed in with.
        current: String,
        /// The password that replaces it.
        new: String,
    },
}

/// A Vault value a command carries.
///
/// The bytes are the User's secret, and a command is formatted for logs, panic
/// messages, and error traces, so [`Debug`] never prints them. The wire shape
/// stays the plain string: a Space reads the bytes through [`as_str`] and
/// consumes them through [`into_inner`].
///
/// [`Debug`]: std::fmt::Debug
/// [`as_str`]: VaultSecret::as_str
/// [`into_inner`]: VaultSecret::into_inner
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VaultSecret(String);

impl VaultSecret {
    /// Returns the value's bytes.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the value, consuming the wrapper.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl From<String> for VaultSecret {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl std::fmt::Debug for VaultSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("VaultSecret(..)")
    }
}

/// The parameters of `vault_set`.
///
/// The value is sealed in the Space's store and never recorded; the metadata is
/// what the record keeps and what the client presents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultSet {
    /// The kind of entry to save; only `secret` has an exit in this build.
    pub kind: VaultKind,
    /// The name a tool names.
    pub name: String,
    /// The text the User reads for it.
    pub label: String,
    /// When a Bot should use it.
    pub hint: String,
    /// The value, which the Space seals and never records.
    #[ts(type = "string")]
    pub value: VaultSecret,
}

/// The parameters of `vault_update`.
///
/// Only the named fields change; an absent field keeps the recorded value. The
/// Space refuses a request that names none of them, so the command either makes
/// a change or fails. The entry's kind and name never change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct VaultUpdate {
    /// The entry to change.
    pub entry: Id,
    /// The new label; absent keeps the recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The new hint; absent keeps the recorded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The Bots that may use it; absent keeps the recorded list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bots: Option<VaultBots>,
}

/// The parameters of `mcp_add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpAdd {
    /// The name the tool names and a User's commands use.
    pub name: String,
    /// The address the server speaks Streamable HTTP at.
    ///
    /// Empty (or absent) names no new server: it attaches the Space's
    /// credential to the existing stdio server of this name, which a package
    /// brought, and which only the Admin may do.
    #[serde(default)]
    pub url: String,
    /// Where the credential touches the record.
    pub scope: crate::record::McpScope,
    /// The credential, which the Space stores encrypted. Absent connects the
    /// server without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Probe the server without registering it or storing a credential.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub probe_only: bool,
}

/// The parameters of `mcp_sign_in_start`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct McpSignInStart {
    /// An existing server to attach a credential to; `None` registers
    /// `name`/`url` after the sign-in finishes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<Id>,
    /// The name a new server takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The address a new server speaks Streamable HTTP at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Where the credential belongs when the server is new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<crate::record::McpScope>,
    /// The loopback redirect base a command line owns, when the flow should
    /// finish there rather than in the Space's browser callback.
    ///
    /// The Space appends the discovered issuer's key and `/callback` to this
    /// base, so the command line's receiver must accept any callback path. The
    /// base is plain HTTP on a loopback address with an explicit port, such as
    /// `http://127.0.0.1:4711`; any path the caller writes is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
}

/// The parameters of `skill_add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillAdd {
    /// The library that holds the skill.
    pub library: SkillLibrary,
    /// The Bot whose library holds it, when it is a Bot's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<Id>,
    /// The text of its `SKILL.md`, frontmatter included.
    pub document: String,
    /// The scripts it carries, each under its file name.
    #[serde(default)]
    pub scripts: Vec<SkillAddScript>,
}

/// A script a `skill_add` command carries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillAddScript {
    /// The script's file name within the skill, one path component.
    pub name: String,
    /// The script's bytes.
    pub content: String,
}

/// The parameters of `skill_update`.
///
/// The skill keeps its identity, name, library, Bot, package, references, and
/// assets. An absent script list keeps the recorded scripts; an empty list
/// removes them; a non-empty list replaces them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct SkillUpdate {
    /// The custom skill to change.
    pub skill: Id,
    /// The description that replaces the recorded one.
    pub description: String,
    /// The body that replaces the recorded one, without frontmatter.
    pub body: String,
    /// The replacement scripts; absent keeps the recorded list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scripts: Option<Vec<SkillAddScript>>,
}

/// The parameters of `provider_add`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderAdd {
    /// The provider protocol spoken.
    pub protocol: ProviderProtocol,
    /// The base address of the provider.
    pub base_url: String,
    /// The API key, which the Space stores encrypted.
    pub api_key: String,
    /// The Models this Provider offers, empty only when discovery is asked.
    ///
    /// A client written before sparse declarations existed sends this list and
    /// every value in it is read as the Admin's explicit choice.
    #[serde(default)]
    pub models: Vec<ModelSpec>,
    /// The Models a current client declares, with only the fields the Admin
    /// states. It is mutually exclusive with `models` and `discover`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<ModelDeclaration>,
    /// The Model the Space uses by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// The Space's default thinking level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// A catalog vendor, when the Models should come from the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// A catalog vendor whose metadata a custom endpoint's Models inherit.
    ///
    /// The Provider stays custom: its Models come from the endpoint, but each
    /// Model name is looked up in this vendor's catalog entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// Ask the Provider for its Models instead of naming them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discover: bool,
    /// The discovered Models to add, by name; empty adds every discovered one.
    ///
    /// Only meaningful with `discover`; a name the endpoint does not offer is
    /// refused rather than silently dropped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected_models: Vec<String>,
}

/// The parameters of `provider_connect`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderConnect {
    /// The catalog vendor id, such as `openai`.
    pub vendor: String,
    /// The API key, which the Space stores encrypted.
    pub api_key: String,
    /// A base address that overrides the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// A protocol that overrides the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<ProviderProtocol>,
    /// The Space's default thinking level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
}

/// The parameters of `provider_update`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderUpdate {
    /// The Provider whose key is replaced.
    pub provider: Id,
    /// The API key, which the Space stores encrypted.
    pub api_key: String,
}

/// The parameters of `provider_preview`.
///
/// The command resolves what a connection would write and stores nothing, not
/// even the API key. A discovery preview uses the key for the one `/models`
/// request only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ProviderPreview {
    /// The endpoint's base address.
    pub base_url: String,
    /// The protocol the endpoint speaks.
    pub protocol: ProviderProtocol,
    /// The API key, used only when `discover` asks the endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// A catalog vendor whose metadata the Models inherit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_vendor: Option<String>,
    /// The Models the Admin names, when discovery is not asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelDeclaration>,
    /// Ask the endpoint for its Model list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discover: bool,
}

/// The parameters of `model_set`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelSet {
    /// The Model to change.
    pub model: Id,
    /// The fields the Admin states. An absent field keeps inheriting.
    pub overrides: ModelOverrides,
}

/// A provider protocol the Space can speak.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    /// OpenAI Chat Completions.
    ChatCompletions,
    /// OpenAI Responses.
    #[serde(rename = "openai_responses")]
    OpenAiResponses,
    /// Anthropic Messages.
    #[serde(rename = "anthropic_messages")]
    AnthropicMessages,
}

/// How much thought a Model should give a reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ThinkingLevel {
    /// The Bot asks for no reasoning control; the Provider decides.
    Off,
    /// Fastest and cheapest.
    Minimal,
    /// A little more thought.
    Low,
    /// The usual balance.
    Medium,
    /// More thought, more time, more cost.
    High,
    /// The most thought the Model offers.
    Max,
}

impl ThinkingLevel {
    /// Every level, cheapest first.
    pub const ALL: [Self; 6] = [
        Self::Off,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Max,
    ];
}

/// The value one thinking level sends to the Provider API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(untagged)]
pub enum ThinkingApi {
    /// A textual reasoning-effort value, such as `xhigh`.
    Text(String),
    /// An extended-thinking budget in tokens, for Anthropic Messages.
    Tokens(u32),
}

/// One thinking level a Model offers and the value its Provider API receives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ThinkingOption {
    /// The level the Bot may choose.
    pub level: ThinkingLevel,
    /// The value the Provider API receives for it.
    ///
    /// `null` sends no reasoning control at all.
    #[serde(default)]
    pub api: Option<ThinkingApi>,
}

/// The thinking levels a Model offers, each with the value it sends.
///
/// A level that is absent from the list is one the Model does not accept. The
/// list always serializes its `api` field, so an accepted level with a `null`
/// value reads differently from a missing level.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct Thinking {
    /// One entry per thinking level the Model accepts.
    pub levels: Vec<ThinkingOption>,
}

impl Thinking {
    /// The default mapping of every built-in protocol.
    ///
    /// This is the one table a built-in adapter reads: a Bot's level resolves
    /// to the value beside it, and `null` sends no reasoning control.
    #[must_use]
    pub fn defaults(protocol: ProviderProtocol) -> Self {
        let levels = match protocol {
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => vec![
                ThinkingOption {
                    level: ThinkingLevel::Off,
                    api: None,
                },
                ThinkingOption {
                    level: ThinkingLevel::Minimal,
                    api: Some(ThinkingApi::Text("minimal".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::Low,
                    api: Some(ThinkingApi::Text("low".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::Medium,
                    api: Some(ThinkingApi::Text("medium".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::High,
                    api: Some(ThinkingApi::Text("high".to_owned())),
                },
                ThinkingOption {
                    level: ThinkingLevel::Max,
                    api: Some(ThinkingApi::Text("max".to_owned())),
                },
            ],
            ProviderProtocol::AnthropicMessages => vec![
                ThinkingOption {
                    level: ThinkingLevel::Off,
                    api: None,
                },
                ThinkingOption {
                    level: ThinkingLevel::Minimal,
                    api: Some(ThinkingApi::Tokens(1024)),
                },
                ThinkingOption {
                    level: ThinkingLevel::Low,
                    api: Some(ThinkingApi::Tokens(2048)),
                },
                ThinkingOption {
                    level: ThinkingLevel::Medium,
                    api: Some(ThinkingApi::Tokens(4096)),
                },
                ThinkingOption {
                    level: ThinkingLevel::High,
                    api: Some(ThinkingApi::Tokens(8192)),
                },
                ThinkingOption {
                    level: ThinkingLevel::Max,
                    api: Some(ThinkingApi::Tokens(16384)),
                },
            ],
        };

        Self { levels }
    }

    /// Returns the mapping restricted to the levels named, in this order.
    ///
    /// A level this mapping does not offer is dropped; a duplicated level
    /// appears once.
    #[must_use]
    pub fn restrict(&self, levels: &[ThinkingLevel]) -> Self {
        Self {
            levels: self
                .levels
                .iter()
                .filter(|option| levels.contains(&option.level))
                .cloned()
                .collect(),
        }
    }

    /// Returns the entry this mapping holds for a level.
    #[must_use]
    pub fn option(&self, level: ThinkingLevel) -> Option<&ThinkingOption> {
        self.levels.iter().find(|option| option.level == level)
    }

    /// Returns the value the Provider API receives for a level.
    ///
    /// The outer `None` means this mapping does not offer the level. The inner
    /// `None` means it offers the level and sends no reasoning control.
    #[must_use]
    pub fn api_for(&self, level: ThinkingLevel) -> Option<Option<&ThinkingApi>> {
        self.option(level).map(|option| option.api.as_ref())
    }

    /// Returns the levels this mapping offers, cheapest first.
    ///
    /// The levels a Bot may choose are exactly these: a level the mapping does
    /// not offer is one the Model does not accept.
    #[must_use]
    pub fn levels(&self) -> Vec<ThinkingLevel> {
        let mut levels: Vec<ThinkingLevel> =
            self.levels.iter().map(|option| option.level).collect();
        levels.sort_unstable();
        levels.dedup();
        levels
    }

    /// Returns whether the mapping offers a level.
    #[must_use]
    pub fn accepts(&self, level: ThinkingLevel) -> bool {
        self.option(level).is_some()
    }

    /// Returns whether the mapping makes the Model a thinking Model.
    #[must_use]
    pub fn is_thinking(&self) -> bool {
        self.levels
            .iter()
            .any(|option| option.level != ThinkingLevel::Off)
    }
}

/// A Model as the Admin declares it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelSpec {
    /// The model name the provider expects.
    pub name: String,
    /// The context window in tokens.
    pub context_limit: u32,
    /// The largest output in tokens.
    pub max_output: u32,
    /// Whether the Model reads images.
    pub reads_images: bool,
    /// Whether the Model can think before it answers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub thinks: bool,
    /// Whether the Model can call tools.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub tools: bool,
    /// The value each thinking level sends to the Provider API.
    ///
    /// An absent mapping keeps the legacy `thinking_levels` reading below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<Thinking>,
    /// The thinking levels the Model supports; empty means every level.
    ///
    /// This is the field a client written before `thinking` sends; the Space
    /// materializes it against its protocol's default values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thinking_levels: Vec<ThinkingLevel>,
}

/// One Model's sparse override of the values it otherwise inherits.
///
/// An absent field inherits the catalog, the endpoint's discovery answer, or
/// the conservative default, in that order. An explicit value is the Admin's
/// decision and survives a Provider refresh.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelOverrides {
    /// The context window in tokens, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_limit: Option<u32>,
    /// The largest reply in tokens, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    /// Whether the Model reads images, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads_images: Option<bool>,
    /// Whether the Model calls tools, when the Admin states it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    /// The Model's thinking levels, when the Admin states them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingOverride>,
}

impl ModelOverrides {
    /// Returns whether the Admin stated no field.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.context_limit.is_none()
            && self.max_output.is_none()
            && self.reads_images.is_none()
            && self.tools.is_none()
            && self.thinking.is_none()
    }
}

/// Where each resolved Model field came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ModelFieldSources {
    /// `custom`, `catalog`, `discovered`, `fallback`, or `legacy`.
    pub context_limit: String,
    /// See `context_limit`.
    pub max_output: String,
    /// See `context_limit`.
    pub reads_images: String,
    /// See `context_limit`.
    pub tools: String,
    /// See `context_limit`.
    pub thinking: String,
}

/// What an Admin states about a Model's thinking levels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ThinkingOverride {
    /// The Model does not think.
    Disabled,
    /// The complete mapping the Provider API receives for each level.
    Mapping(Thinking),
}

/// The fields one Model reset may clear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ModelOverrideField {
    /// The context window.
    ContextLimit,
    /// The largest reply.
    MaxOutput,
    /// Whether the Model reads images.
    ReadsImages,
    /// Whether the Model calls tools.
    Tools,
    /// The thinking levels.
    Thinking,
}

/// Where the values of one Model came from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelSource {
    /// The catalog entry the Model was resolved from.
    Catalog {
        /// The catalog vendor.
        vendor: String,
        /// The catalog Model id.
        model: String,
    },
    /// The endpoint's `/models` answer.
    Discovered,
    /// The conservative values of a Model no metadata names.
    Fallback,
    /// A record written before sources existed. Its values stay custom until
    /// an Admin resets a field.
    Legacy,
}

/// How a Provider learns its Model list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum ProviderDiscoveryMode {
    /// The catalog vendor's Models.
    Catalog,
    /// The endpoint's `/models` answer.
    Discover,
    /// The Models the Admin named.
    Named,
}

/// One Model a new client declares when it connects a Provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ModelDeclaration {
    /// The model name the Provider expects.
    pub name: String,
    /// The fields the Admin states; the rest inherit.
    #[serde(default, skip_serializing_if = "ModelOverrides::is_empty")]
    pub overrides: ModelOverrides,
}

/// The default for capabilities every Model had before they were recorded.
fn default_true() -> bool {
    true
}

/// Whether a capability keeps its broad default on the wire.
fn is_true(value: &bool) -> bool {
    *value
}

/// One thinking level an Admin sets for a manual Model.
///
/// The API value stays a string on the wire, so a client needs no knowledge of
/// the Provider's protocol: the Space reads it as a textual effort value on an
/// OpenAI protocol and as a token budget on Anthropic Messages.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct ThinkingLevelInput {
    /// The level the Bot may choose.
    pub level: ThinkingLevel,
    /// The value the Provider API receives; empty sends no reasoning control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
}

/// The parameters of `bot_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotCreate {
    /// The Bot's name.
    pub name: String,
    /// Where the Bot works.
    ///
    /// An absent value means the owner's Space Computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<BotComputer>,
    /// The Bot's thinking level; absent uses the Space's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// The Bot's Model; absent uses the Space's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Id>,
    /// The picture the User chose, if any.
    ///
    /// An absent picture gets one from the Space, which persists a colour and
    /// a d20 result with the Bot. A picture set here is kept with the Bot; a
    /// picture recorded before the dice engine derives its result from the
    /// name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<BotPicture>,
}

/// A Bot's picture: one of the product's shapes and colours, and the d20
/// result it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotPicture {
    /// The body shape. Kept for pictures recorded before the dice engine; the
    /// dice silhouette does not use it.
    pub shape: BotPictureShape,
    /// The body colour.
    pub colour: BotPictureColour,
    /// The d20 result, 1 through 20. Absent on pictures recorded before the
    /// dice engine; the client derives one from the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<u8>,
}

/// The body shapes a Bot's picture may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum BotPictureShape {
    Arch,
    Bean,
    Blob,
    Capsule,
    Cloud,
    Clover,
    Crystal,
    Cylinder,
    Dome,
    Egg,
    Flower,
    Gem,
    Heart,
    Hex,
    House,
    Leaf,
    Pebble,
    Pumpkin,
    Shield,
    Sparkle,
    Square,
    Squircle,
    Star,
    Tablet,
    Teardrop,
    Wedge,
}

/// The colours a Bot's picture may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "lowercase")]
pub enum BotPictureColour {
    Black,
    Blue,
    Brown,
    Cyan,
    Gray,
    Green,
    Magenta,
    Orange,
    Red,
    Violet,
    Yellow,
}

/// The parameters of `computer_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerCreate {
    /// The Computer's name for its owner.
    pub name: String,
    /// Who may use it.
    pub sharing: ComputerSharing,
}

/// The parameters of `computer_update`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct ComputerUpdate {
    /// The Computer to change.
    pub computer: Id,
    /// Who may use it now.
    pub sharing: ComputerSharing,
}

/// The parameters of `bot_update`.
///
/// An update changes access one way: it replaces the grant list, or adds one
/// grant, or removes one grant, and may set full access alongside. The Space
/// applies a grant change to its current projection, so two owners' commands
/// that arrive together cannot lose one another's change. An update may also
/// rename the Bot; the Space records a rename as its own event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotUpdate {
    /// The Bot to change.
    pub bot: Id,
    /// Its new name.
    ///
    /// The Space trims it and refuses an empty name; absent leaves the name
    /// unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether it may write outside its Workspace fence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access: Option<bool>,
    /// The version of the owner's answer that allows full access.
    ///
    /// A request that turns full access on must carry the version this build
    /// states: a client written before the answer was versioned never sends
    /// it, so it cannot widen a Bot's access by asking for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_access_consent: Option<u16>,
    /// The complete list of extra folders it may write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<Vec<String>>,
    /// One folder to add to the grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_add: Option<String>,
    /// One folder to take away from the grants the Bot has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant_remove: Option<String>,
    /// The Model the Bot uses; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Id>,
    /// The Bot's thinking level; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingLevel>,
    /// Whether it goes back to the Space's default Model.
    ///
    /// The Space refuses a reset together with a Model: a request either
    /// chooses one or restores the default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_model: bool,
    /// Whether it goes back to the Space's default thinking level.
    ///
    /// The Space refuses a reset together with a level.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_thinking: bool,
    /// The Group response mode; absent leaves it unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_mode: Option<BotResponseMode>,
    /// Whether the Bot may manage its owner's Bots and Groups.
    ///
    /// Only the owner changes this capability. A Bot's Space management tools
    /// never carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manage_bots: Option<bool>,
}

/// How a Bot answers unaddressed Group Messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum BotResponseMode {
    /// Only an explicit Bot address or Bot request starts a Run.
    #[default]
    Mentions,
    /// Every unaddressed Group Message also starts a Run.
    All,
}

/// The parameters of `bot_sharing`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct BotSharing {
    /// The Bot to share.
    pub bot: Id,
    /// Who else may use it.
    pub access: BotAccess,
}

/// The Computer a `bot_create` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BotComputer {
    /// The owner's paired Local Computer.
    Local,
    /// A new exclusive Hosted Computer.
    Hosted,
    /// One Computer the caller already owns.
    Id(Id),
}

impl Serialize for BotComputer {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Local => serializer.serialize_str("local"),
            Self::Hosted => serializer.serialize_str("hosted"),
            Self::Id(id) => id.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for BotComputer {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        match value.as_str() {
            "local" => Ok(Self::Local),
            "hosted" => Ok(Self::Hosted),
            _ => value
                .parse::<Id>()
                .map(Self::Id)
                .map_err(serde::de::Error::custom),
        }
    }
}

/// The parameters of `message_send`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct MessageSend {
    /// The Chat to post in.
    pub chat: Id,
    /// The Message text, empty only when the Message carries a File.
    pub text: String,
    /// The File the Message carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Id>,
    /// The directory this run works in; absent means the Bot's Workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Whether the User authorizes writing in that directory for this run
    /// alone.
    ///
    /// A request that names a directory must carry `true`: a Client written
    /// before the marker existed never sends it, so the Space refuses the
    /// request instead of recording a directory as a write root the User did
    /// not name for writing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd_writable: Option<bool>,
    /// The User or Bot members this Message explicitly addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<Id>,
    /// Whether the structured address names every Bot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_bots: bool,
    /// The Message this one replies to, within the same Conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Id>,
    /// How this Message behaves while its Bot's Run is working.
    ///
    /// Absent reads the caller's recorded preference, which is `steer` until
    /// the caller changes it. The override applies to this send alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_flight_mode: Option<InFlightMode>,
}

/// The parameters of `group_create`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct GroupCreate {
    /// The Group's name.
    pub name: String,
    /// The initial User members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<Id>,
    /// The initial Bot members.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bots: Vec<Id>,
    /// Whether every User in the Space may read it.
    #[serde(default)]
    #[ts(as = "Option<bool>")]
    #[ts(optional)]
    pub public: bool,
}

/// One Run a Message queued or resumed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DispatchTarget {
    /// A new Run queued behind the Bot's active Run.
    Queued {
        /// The Bot that works the Run.
        bot: Id,
        /// The Run.
        run: Id,
        /// The Run's place in the Bot's queue.
        position: u32,
        /// The normalized working directory, when the Run named one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    /// A Message steered a Run that was already active.
    Steered {
        /// The Bot that works the Run.
        bot: Id,
        /// The steered Run.
        run: Id,
    },
    /// A Message answered the Bot's open Question and resumed its Run.
    Answered {
        /// The Bot that asked.
        bot: Id,
        /// The resumed Run.
        run: Id,
        /// The answered Question.
        question: Id,
    },
    /// A Message arrived after the Bot's Question expired and resumed its Run.
    Expired {
        /// The Bot that asked.
        bot: Id,
        /// The resumed Run.
        run: Id,
        /// The expired Question.
        question: Id,
    },
}

impl DispatchTarget {
    /// The Bot that works the target Run.
    #[must_use]
    pub fn bot(&self) -> Id {
        match self {
            Self::Queued { bot, .. }
            | Self::Steered { bot, .. }
            | Self::Answered { bot, .. }
            | Self::Expired { bot, .. } => *bot,
        }
    }

    /// The target Run.
    #[must_use]
    pub fn run(&self) -> Id {
        match self {
            Self::Queued { run, .. }
            | Self::Steered { run, .. }
            | Self::Answered { run, .. }
            | Self::Expired { run, .. } => *run,
        }
    }
}

/// The immutable result of a Message send.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(deny_unknown_fields)]
pub struct MessageSendResult {
    /// The recorded Message.
    pub message: Id,
    /// The Account that sent the Message.
    pub sender: Id,
    /// Every Run the Message queued or resumed.
    pub targets: Vec<DispatchTarget>,
}

/// The parameters of `search`.
///
/// A search reads only what the caller can read: the caller's own Chats, the
/// Groups the caller belongs to, and the Bots the caller may use. Another
/// User's Chats, the Vault, and a Bot's memory are never read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct Search {
    /// The words to look for.
    pub query: String,
    /// Only this Chat's or Group's Messages and Files, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<Id>,
    /// Only this Bot's Chat, and the Bot itself, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<Id>,
    /// Only Messages that carry a File.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub file: bool,
    /// Only what the record holds at or after this time, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    /// Only what the record holds at or before this time, when named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
    /// Widens each kind to older matches.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub older: bool,
}

/// The kind of thing a search matched.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(rename_all = "snake_case")]
pub enum SearchKind {
    /// A Message, matched by its text.
    Message,
    /// A File, matched by its name.
    File,
    /// A Bot, matched by its name.
    Bot,
    /// A Group, matched by its name.
    Group,
}

/// One match, and the place to open it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchResult {
    /// The Message, File, Bot, or Group that matched.
    pub id: Id,
    /// The Chat or Group the result opens in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Id>,
    /// The Message to open at, when the result is a Message or a File.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Id>,
    /// The name of a File, Bot, or Group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What the record says around the words that matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// Who wrote it, when a User or a Bot did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<Author>,
    /// The User a Bot acted for, when a Bot wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting: Option<Id>,
    /// When the record holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Timestamp>,
}

/// The matches of one kind, newest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchGroup {
    /// What the group holds.
    pub kind: SearchKind,
    /// The matches of this kind, newest first.
    pub results: Vec<SearchResult>,
    /// Whether older matches of this kind exist beyond `results`.
    pub more: bool,
}

/// The answer to `search`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct SearchResults {
    /// The matches the search found, one group per kind, newest first.
    ///
    /// A kind the search matched nothing of has no group.
    pub groups: Vec<SearchGroup>,
}

/// A frame the Space sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    /// A readable Computer's live view changed. Re-read it through an authorized command.
    ComputerChanged {
        /// The Computer whose channel or permission observations changed.
        computer: Id,
    },
    /// Answers `hello`.
    Hello {
        /// The protocol version the Space speaks.
        version: u16,
        /// Capabilities the Space offers.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
        /// The client build identity the Space serves, when its entry point
        /// names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release: Option<String>,
    },
    /// The Space accepted a command and will run it.
    Accepted {
        /// The client's command identifier.
        id: Id,
    },
    /// The record holds the command's events.
    Committed {
        /// The client's command identifier.
        id: Id,
        /// The cursor of the command's last event.
        seq: Seq,
    },
    /// The command's work is done.
    Confirmed {
        /// The client's command identifier.
        id: Id,
        /// The command's result.
        #[ts(type = "unknown")]
        result: serde_json::Value,
    },
    /// A command failed.
    Error {
        /// The client's command identifier, when the failure has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<Id>,
        /// The stable error code.
        code: ErrorCode,
        /// A message for the caller.
        message: String,
    },
    /// The record advanced.
    Event {
        /// The event.
        event: Event,
    },
    /// A page of the record for a subscription.
    Snapshot {
        /// The cursor after the page.
        cursor: Seq,
        /// The events in order.
        events: Vec<Event>,
    },
    /// The connection is alive; the cursor only moves.
    Heartbeat {
        /// The cursor the Space has reached.
        cursor: Seq,
    },
    /// The client's request was not understood.
    ProtocolError {
        /// What the client should do differently.
        message: String,
        /// The stable error code, when the failure names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<ErrorCode>,
        /// The client build identity the Space serves, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        release: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::{
        BotComputer, BotCreate, BotPicture, BotPictureColour, BotPictureShape, BotUpdate,
        COMPACTION_CAPABILITY, ClientFrame, CommandCall, MEMORY_CAPABILITY, McpAdd, McpSignInStart,
        MessageSend, ModelSpec, PACKAGE_REPORT_CAPABILITY, PLAN_CAPABILITY, PROTOCOL_VERSION,
        ProviderAdd, ProviderConnect, ProviderProtocol, SCREEN_CAPABILITY,
        STANDING_WORK_CAPABILITY, ServerFrame, Thinking, ThinkingApi, ThinkingLevel,
        ThinkingLevelInput, ThinkingOption, VAULT_CAPABILITY, VAULT_UPDATE_CAPABILITY, VaultSecret,
        VaultSet, VaultUpdate, event_capability,
    };
    use crate::error::ErrorCode;
    use crate::id::Id;
    use crate::record::{Author, EventKind};
    use crate::seq::Seq;
    use crate::time::Timestamp;

    /// The unlabelled create stays on the wire exactly as an older client
    /// sends it, so a Space upgraded past the labeled command still reads it,
    /// and a command recorded before the upgrade keeps its fingerprint.
    #[test]
    fn an_unlabelled_invitation_create_keeps_its_legacy_wire_form() {
        let json = serde_json::to_vec(&CommandCall::InvitationCreate).unwrap();
        assert_eq!(json, br#"{"name":"invitation_create"}"#);
        let legacy: CommandCall = serde_json::from_str(r#"{"name":"invitation_create"}"#).unwrap();
        assert_eq!(legacy, CommandCall::InvitationCreate);
    }

    #[test]
    fn a_command_frame_round_trips() {
        let frame = ClientFrame::Command {
            id: Id::new(),
            command: CommandCall::BotCreate(BotCreate {
                name: "Scout".to_owned(),
                computer: None,

                thinking: None,
                model: None,
                picture: None,
            }),
        };

        let text = serde_json::to_string(&frame).unwrap();
        assert_eq!(serde_json::from_str::<ClientFrame>(&text).unwrap(), frame);
    }

    #[test]
    fn computer_commands_round_trip() {
        let add = CommandCall::ComputerAdd {
            code: "ABCD2345".to_owned(),
        };
        let text = serde_json::to_string(&add).unwrap();
        assert!(text.contains("\"name\":\"computer_add\""));
        assert!(text.contains("\"code\":\"ABCD2345\""));
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), add);

        let list = CommandCall::ComputerList;
        let text = serde_json::to_string(&list).unwrap();
        assert_eq!(text, "{\"name\":\"computer_list\"}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);
    }

    #[test]
    fn bot_create_keeps_its_old_shape_without_a_computer() {
        let command = CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: None,

            thinking: None,
            model: None,
            picture: None,
        });
        let text = serde_json::to_string(&command).unwrap();
        assert!(
            !text.contains("\"computer\""),
            "an absent Computer is omitted"
        );

        let old: CommandCall =
            serde_json::from_str("{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\"}}")
                .unwrap();
        assert_eq!(old, command);
    }

    #[test]
    fn bot_move_round_trips() {
        let (bot, computer) = (Id::new(), Id::new());
        let command = CommandCall::BotMove { bot, computer };
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"name\":\"bot_move\""), "{text}");
        assert!(text.contains(&format!("\"bot\":\"{bot}\"")), "{text}");
        assert!(
            text.contains(&format!("\"computer\":\"{computer}\"")),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }

    #[test]
    fn bot_create_carries_a_local_or_hosted_choice() {
        for (choice, wire) in [
            (BotComputer::Local, "local"),
            (BotComputer::Hosted, "hosted"),
        ] {
            let command = CommandCall::BotCreate(BotCreate {
                name: "Scout".to_owned(),
                computer: Some(choice),

                thinking: None,
                model: None,
                picture: None,
            });
            let text = serde_json::to_string(&command).unwrap();
            assert!(text.contains(&format!("\"computer\":\"{wire}\"")), "{text}");
            assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
        }

        let unknown: Result<CommandCall, _> = serde_json::from_str(
            "{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\",\"computer\":\"mainframe\"}}",
        );
        assert!(unknown.is_err(), "an unknown choice is refused");
    }

    #[test]
    fn bot_create_carries_a_computer_id() {
        let computer = Id::new();
        let command = CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: Some(BotComputer::Id(computer)),

            thinking: None,
            model: None,
            picture: None,
        });
        let text = serde_json::to_string(&command).unwrap();
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }

    #[test]
    fn bot_create_carries_a_picture_and_an_old_create_still_decodes() {
        let command = CommandCall::BotCreate(BotCreate {
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: Some(BotPicture {
                shape: BotPictureShape::Sparkle,
                colour: BotPictureColour::Violet,
                value: Some(20),
            }),
        });
        let text = serde_json::to_string(&command).unwrap();
        assert!(
            text.contains("\"picture\":{\"shape\":\"sparkle\",\"colour\":\"violet\",\"value\":20}"),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);

        let old: CommandCall =
            serde_json::from_str("{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\"}}")
                .unwrap();
        let CommandCall::BotCreate(old) = old else {
            panic!("bot_create decodes to its parameters");
        };
        assert!(old.picture.is_none());

        let old_picture: BotPicture =
            serde_json::from_str("{\"shape\":\"sparkle\",\"colour\":\"violet\"}").unwrap();
        assert_eq!(
            old_picture.value, None,
            "a picture recorded before the d20 has no result"
        );

        let unknown: Result<CommandCall, _> = serde_json::from_str(
            "{\"name\":\"bot_create\",\"args\":{\"name\":\"Scout\",\"picture\":{\"shape\":\"dodecahedron\",\"colour\":\"violet\"}}}",
        );
        assert!(unknown.is_err(), "an unknown shape is refused");
    }

    #[test]
    fn a_computer_reset_round_trips() {
        let computer = Id::new();
        let command = CommandCall::ComputerReset { computer };
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"computer_reset\""));
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }

    #[test]
    fn a_device_approval_round_trips() {
        let command = CommandCall::DeviceApprove {
            code: "ABCD2345".to_owned(),
        };
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"device_approve\""));
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }

    #[test]
    fn a_computer_revocation_round_trips() {
        let computer = Id::new();
        let command = CommandCall::ComputerRevoke { computer };
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"computer_revoke\""));
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }

    #[test]
    fn a_control_release_round_trips() {
        let bot = Id::new();
        let command = CommandCall::ControlRelease { bot };
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"name\":\"control_release\""), "{text}");
        assert!(text.contains(&format!("\"bot\":\"{bot}\"")), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }

    #[test]
    fn provider_add_carries_its_models() {
        let command = CommandCall::ProviderAdd(ProviderAdd {
            selected_models: Vec::new(),
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:9000/v1".to_owned(),
            api_key: "secret".to_owned(),
            models: vec![ModelSpec {
                name: "test-model".to_owned(),
                context_limit: 128_000,
                max_output: 8_192,
                reads_images: false,
                thinks: false,
                tools: true,
                thinking: None,
                thinking_levels: Vec::new(),
            }],
            declarations: Vec::new(),
            metadata_vendor: None,
            default_model: Some("test-model".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
        });

        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"name\":\"provider_add\""));
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }

    #[test]
    fn provider_connect_names_its_vendor_and_overrides() {
        let command = CommandCall::ProviderConnect(ProviderConnect {
            vendor: "openai".to_owned(),
            api_key: "secret".to_owned(),
            base_url: Some("http://127.0.0.1:9000/v1".to_owned()),
            protocol: Some(ProviderProtocol::OpenAiResponses),
            thinking: Some(ThinkingLevel::High),
        });
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"name\":\"provider_connect\""), "{text}");
        assert!(text.contains("\"vendor\":\"openai\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);

        let list = CommandCall::CatalogList;
        assert_eq!(
            serde_json::from_str::<CommandCall>("{\"name\":\"catalog_list\"}").unwrap(),
            list
        );
    }

    #[test]
    fn bot_update_carries_a_model_and_thinking() {
        let (bot, model) = (Id::new(), Id::new());
        let update = CommandCall::BotUpdate(BotUpdate {
            bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            model: Some(model),
            thinking: Some(ThinkingLevel::Low),
            response_mode: None,
            manage_bots: None,
        });
        let text = serde_json::to_string(&update).unwrap();
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), update);
        let old: CommandCall = serde_json::from_str(&format!(
            "{{\"name\":\"bot_update\",\"args\":{{\"bot\":\"{bot}\"}}}}"
        ))
        .unwrap();
        assert_eq!(
            old,
            CommandCall::BotUpdate(BotUpdate {
                bot,
                name: None,
                reset_model: false,
                reset_thinking: false,
                full_access: None,
                full_access_consent: None,
                grants: None,
                grant_add: None,
                grant_remove: None,
                model: None,
                thinking: None,
                response_mode: None,
                manage_bots: None,
            })
        );
    }

    #[test]
    fn a_bot_update_can_reset_a_choice() {
        let bot = Id::new();
        let reset = CommandCall::BotUpdate(BotUpdate {
            bot,
            name: None,
            reset_model: true,
            reset_thinking: true,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            model: None,
            thinking: None,
            response_mode: None,
            manage_bots: None,
        });
        let text = serde_json::to_string(&reset).unwrap();
        assert!(text.contains("\"reset_model\":true"), "{text}");
        assert!(text.contains("\"reset_thinking\":true"), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), reset);

        // An update written before the flags sends neither: they read false,
        // so such a client never clears a choice.
        let old: CommandCall = serde_json::from_str(&format!(
            "{{\"name\":\"bot_update\",\"args\":{{\"bot\":\"{bot}\",\"model\":\"{}\"}}}}",
            Id::new()
        ))
        .unwrap();
        let CommandCall::BotUpdate(old) = old else {
            panic!("bot_update decodes to its parameters");
        };
        assert!(!old.reset_model);
        assert!(!old.reset_thinking);
    }

    #[test]
    fn a_bot_update_names_its_new_name_when_it_has_one() {
        let bot = Id::new();
        let named = CommandCall::BotUpdate(BotUpdate {
            bot,
            name: Some("Scout".to_owned()),
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            model: None,
            thinking: None,
            response_mode: None,
            manage_bots: None,
        });
        let text = serde_json::to_string(&named).unwrap();
        assert!(text.contains("\"name\":\"Scout\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), named);

        // A client written before the name field sends the old shape: an
        // absent name leaves the Bot's name unchanged.
        let old: CommandCall = serde_json::from_str(&format!(
            "{{\"name\":\"bot_update\",\"args\":{{\"bot\":\"{bot}\"}}}}"
        ))
        .unwrap();
        assert_eq!(
            old,
            CommandCall::BotUpdate(BotUpdate {
                bot,
                name: None,
                reset_model: false,
                reset_thinking: false,
                full_access: None,
                full_access_consent: None,
                grants: None,
                grant_add: None,
                grant_remove: None,
                model: None,
                thinking: None,
                response_mode: None,
                manage_bots: None,
            })
        );
    }

    #[test]
    fn model_default_round_trips() {
        let command = CommandCall::ModelDefault { model: Id::new() };
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"name\":\"model_default\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
    }

    #[test]
    fn a_model_thinking_mapping_round_trips() {
        let mapping = Thinking {
            levels: vec![
                ThinkingOption {
                    level: ThinkingLevel::Off,
                    api: None,
                },
                ThinkingOption {
                    level: ThinkingLevel::High,
                    api: Some(ThinkingApi::Text("xhigh".to_owned())),
                },
            ],
        };
        let text = serde_json::to_string(&mapping).unwrap();
        assert_eq!(
            text, r#"{"levels":[{"level":"off","api":null},{"level":"high","api":"xhigh"}]}"#,
            "an accepted level keeps its null value"
        );
        assert_eq!(serde_json::from_str::<Thinking>(&text).unwrap(), mapping);

        let tokens = Thinking {
            levels: vec![ThinkingOption {
                level: ThinkingLevel::Low,
                api: Some(ThinkingApi::Tokens(2048)),
            }],
        };
        let text = serde_json::to_string(&tokens).unwrap();
        assert_eq!(
            text, r#"{"levels":[{"level":"low","api":2048}]}"#,
            "a token budget is a number, not a string"
        );
        assert_eq!(serde_json::from_str::<Thinking>(&text).unwrap(), tokens);
    }

    #[test]
    fn the_default_mapping_names_the_value_each_level_sends() {
        let openai = Thinking::defaults(ProviderProtocol::ChatCompletions);
        assert_eq!(
            openai.api_for(ThinkingLevel::High),
            Some(Some(&ThinkingApi::Text("high".to_owned())))
        );
        assert_eq!(openai.api_for(ThinkingLevel::Off), Some(None));
        assert_eq!(
            openai.api_for(ThinkingLevel::Max),
            Some(Some(&ThinkingApi::Text("max".to_owned())))
        );
        assert_eq!(openai.levels(), ThinkingLevel::ALL.to_vec());
        assert!(openai.is_thinking());

        let responses = Thinking::defaults(ProviderProtocol::OpenAiResponses);
        assert_eq!(responses.levels(), openai.levels());
        assert_eq!(
            responses.api_for(ThinkingLevel::Low),
            Some(Some(&ThinkingApi::Text("low".to_owned())))
        );

        let anthropic = Thinking::defaults(ProviderProtocol::AnthropicMessages);
        assert_eq!(
            anthropic.api_for(ThinkingLevel::Minimal),
            Some(Some(&ThinkingApi::Tokens(1024)))
        );
        assert_eq!(
            anthropic.api_for(ThinkingLevel::Max),
            Some(Some(&ThinkingApi::Tokens(16384)))
        );
        assert_eq!(anthropic.api_for(ThinkingLevel::Off), Some(None));

        let restricted = anthropic.restrict(&[ThinkingLevel::Off, ThinkingLevel::High]);
        assert_eq!(
            restricted.levels(),
            vec![ThinkingLevel::Off, ThinkingLevel::High]
        );
        assert_eq!(
            restricted.api_for(ThinkingLevel::Low),
            None,
            "a level outside the restriction is not offered"
        );
    }

    #[test]
    fn model_thinking_set_round_trips_and_resets_by_omission() {
        let model = Id::new();
        let command = CommandCall::ModelThinkingSet {
            model,
            levels: Some(vec![
                ThinkingLevelInput {
                    level: ThinkingLevel::Off,
                    api: None,
                },
                ThinkingLevelInput {
                    level: ThinkingLevel::High,
                    api: Some("xhigh".to_owned()),
                },
            ]),
        };
        let text = serde_json::to_string(&command).unwrap();
        assert!(text.contains("\"name\":\"model_thinking_set\""), "{text}");
        assert!(text.contains("\"level\":\"high\""), "{text}");
        assert!(text.contains("\"api\":\"xhigh\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);

        // An omitted list resets the Model.
        let reset: CommandCall = serde_json::from_str(&format!(
            "{{\"name\":\"model_thinking_set\",\"args\":{{\"model\":\"{model}\"}}}}"
        ))
        .unwrap();
        assert_eq!(
            reset,
            CommandCall::ModelThinkingSet {
                model,
                levels: None
            }
        );
        let text = serde_json::to_string(&CommandCall::ModelThinkingSet {
            model,
            levels: None,
        })
        .unwrap();
        assert!(
            !text.contains("levels"),
            "a reset omits the level list: {text}"
        );
    }

    #[test]
    fn provider_protocols_and_thinking_levels_round_trip() {
        for (protocol, wire) in [
            (ProviderProtocol::ChatCompletions, "chat_completions"),
            (ProviderProtocol::OpenAiResponses, "openai_responses"),
            (ProviderProtocol::AnthropicMessages, "anthropic_messages"),
        ] {
            assert_eq!(
                serde_json::to_value(protocol).unwrap(),
                serde_json::json!(wire)
            );
        }
        for (level, wire) in [
            (ThinkingLevel::Off, "off"),
            (ThinkingLevel::Minimal, "minimal"),
            (ThinkingLevel::Low, "low"),
            (ThinkingLevel::Medium, "medium"),
            (ThinkingLevel::High, "high"),
            (ThinkingLevel::Max, "max"),
        ] {
            assert_eq!(
                serde_json::to_value(level).unwrap(),
                serde_json::json!(wire)
            );
        }

        let old: ProviderAdd = serde_json::from_value(serde_json::json!({
            "protocol": "chat_completions",
            "base_url": "http://127.0.0.1:9000/v1",
            "api_key": "secret",
            "models": [{
                "name": "test-model",
                "context_limit": 128000,
                "max_output": 8192,
                "reads_images": false
            }]
        }))
        .unwrap();
        assert!(!old.models[0].thinks);
        assert_eq!(old.thinking, None);
        let old_bot: BotCreate =
            serde_json::from_value(serde_json::json!({"name": "Scout"})).unwrap();
        assert_eq!(old_bot.thinking, None);
    }

    #[test]
    fn index_commands_round_trip() {
        let index = "https://packages.example.com".to_owned();
        let browse = CommandCall::PluginBrowse { refresh: true };
        assert_eq!(
            serde_json::to_string(&browse).unwrap(),
            "{\"name\":\"plugin_browse\",\"args\":{\"refresh\":true}}"
        );
        assert_eq!(
            serde_json::from_str::<CommandCall>(
                "{\"name\":\"plugin_browse\",\"args\":{\"refresh\":true}}"
            )
            .unwrap(),
            browse
        );

        let preview = CommandCall::PluginPreviewIndex {
            index: index.clone(),
            name: "reports".to_owned(),
        };
        let text = serde_json::to_string(&preview).unwrap();
        assert!(text.contains("\"name\":\"plugin_preview_index\""), "{text}");
        assert!(
            text.contains("\"index\":\"https://packages.example.com\""),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), preview);

        let install = CommandCall::PluginInstallIndex {
            index: index.clone(),
            name: "reports".to_owned(),
            expected_digest: "a".repeat(64),
            expected_source: "https://packages.example.com/packages/reports.tar.gz".to_owned(),
        };
        let text = serde_json::to_string(&install).unwrap();
        assert!(text.contains("\"name\":\"plugin_install_index\""), "{text}");
        assert!(
            text.contains(&format!("\"expected_digest\":\"{}\"", "a".repeat(64))),
            "{text}"
        );
        assert!(
            text.contains(
                "\"expected_source\":\"https://packages.example.com/packages/reports.tar.gz\""
            ),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), install);
    }

    #[test]
    fn a_message_send_round_trips() {
        let chat = Id::new();
        let plain = CommandCall::MessageSend(MessageSend {
            chat,
            text: "hello".to_owned(),
            file: None,
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
        });
        let text = serde_json::to_string(&plain).unwrap();
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), plain);
        assert!(
            !text.contains("\"file\""),
            "a Message without a File omits it"
        );
        assert!(
            !text.contains("cwd_writable"),
            "a Message without a directory omits its authorization"
        );

        let file = CommandCall::MessageSend(MessageSend {
            chat,
            text: String::new(),
            file: Some(Id::new()),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
        });
        let text = serde_json::to_string(&file).unwrap();
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), file);

        // A request that names a directory can say it authorizes writing there.
        let directory = CommandCall::MessageSend(MessageSend {
            chat,
            text: "work".to_owned(),
            file: None,
            cwd: Some("/data/project".to_owned()),
            cwd_writable: Some(true),
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
        });
        let text = serde_json::to_string(&directory).unwrap();
        assert_eq!(
            serde_json::from_str::<CommandCall>(&text).unwrap(),
            directory
        );
        assert!(text.contains("\"cwd_writable\":true"));
        // A request from a Client written before the field existed decodes with
        // no authorization, so the Space can refuse it as an old form.
        let old = serde_json::json!({
            "name": "message_send",
            "args": {
                "chat": chat,
                "text": "work",
                "cwd": "/data/project",
            },
        });
        let CommandCall::MessageSend(sent) = serde_json::from_value(old).unwrap() else {
            panic!("the old form still decodes as a Message");
        };
        assert_eq!(sent.cwd_writable, None);
        assert!(sent.mentions.is_empty());
        assert!(!sent.all_bots);
        assert_eq!(sent.reply_to, None);

        let addressed = CommandCall::MessageSend(MessageSend {
            chat,
            text: "@all".to_owned(),
            file: None,
            cwd: None,
            cwd_writable: None,
            mentions: vec![Id::new()],
            all_bots: true,
            reply_to: Some(Id::new()),
            in_flight_mode: None,
        });
        let text = serde_json::to_string(&addressed).unwrap();
        assert_eq!(
            serde_json::from_str::<CommandCall>(&text).unwrap(),
            addressed
        );
    }

    #[test]
    fn frames_are_tagged_by_type() {
        let frame = ServerFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: Vec::new(),
            release: None,
        };
        assert_eq!(
            serde_json::to_string(&frame).unwrap(),
            format!(r#"{{"type":"hello","version":{PROTOCOL_VERSION}}}"#)
        );

        let hello = ClientFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: Vec::new(),
            time_zone: None,
            release: Some("client-1".to_owned()),
        };
        assert_eq!(
            serde_json::to_string(&hello).unwrap(),
            format!(r#"{{"type":"hello","version":{PROTOCOL_VERSION},"release":"client-1"}}"#)
        );

        let greeting = ServerFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: Vec::new(),
            release: Some("space-1".to_owned()),
        };
        assert_eq!(
            serde_json::to_string(&greeting).unwrap(),
            format!(r#"{{"type":"hello","version":{PROTOCOL_VERSION},"release":"space-1"}}"#)
        );

        let rejection = ServerFrame::ProtocolError {
            message: "update the client".to_owned(),
            code: Some(ErrorCode::UnsupportedVersion),
            release: Some("space-1".to_owned()),
        };
        assert_eq!(
            serde_json::to_string(&rejection).unwrap(),
            r#"{"type":"protocol_error","message":"update the client","code":"unsupported_version","release":"space-1"}"#
        );

        let error = ServerFrame::Error {
            id: None,
            code: ErrorCode::Unauthorized,
            message: "sign in".to_owned(),
        };
        let text = serde_json::to_string(&error).unwrap();
        assert!(text.contains("\"type\":\"error\""));
        assert!(text.contains("\"code\":\"unauthorized\""));
    }

    #[test]
    fn old_hello_and_protocol_error_frames_still_decode() {
        let client: ClientFrame = serde_json::from_str(r#"{"type":"hello","version":19}"#).unwrap();
        assert_eq!(
            client,
            ClientFrame::Hello {
                version: 19,
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            }
        );

        let server: ServerFrame = serde_json::from_str(r#"{"type":"hello","version":19}"#).unwrap();
        assert_eq!(
            server,
            ServerFrame::Hello {
                version: 19,
                capabilities: Vec::new(),
                release: None,
            }
        );

        let error: ServerFrame = serde_json::from_str(
            r#"{"type":"protocol_error","message":"the first frame must be hello"}"#,
        )
        .unwrap();
        assert_eq!(
            error,
            ServerFrame::ProtocolError {
                message: "the first frame must be hello".to_owned(),
                code: None,
                release: None,
            }
        );
    }

    #[test]
    fn an_event_frame_carries_a_record_event() {
        let event = crate::record::Event {
            seq: Seq::from_i64(7).unwrap(),
            kind: EventKind::MessageAdded,
            version: 1,
            at: Timestamp::from_microseconds(1).unwrap(),
            author: Author::User(Id::new()),
            acting: None,
            command: Some(Id::new()),
            data: serde_json::json!({"text": "hi"}),
        };
        let frame = ServerFrame::Event {
            event: event.clone(),
        };
        let text = serde_json::to_string(&frame).unwrap();

        assert!(text.contains("\"type\":\"event\""));
        assert!(text.contains("\"kind\":\"neha.message.added\""));
    }
    #[test]
    fn approval_commands_round_trip() {
        let list = CommandCall::ApprovalList { chat: None };
        let text = serde_json::to_string(&list).unwrap();
        assert_eq!(text, "{\"name\":\"approval_list\",\"args\":{}}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

        let chat = Id::new();
        let list = CommandCall::ApprovalList { chat: Some(chat) };
        let text = serde_json::to_string(&list).unwrap();
        assert!(text.contains(&format!("\"chat\":\"{chat}\"")), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

        let approval = Id::new();
        let decide = CommandCall::ApprovalDecide {
            approval,
            allow: true,
            lasting: false,
        };
        let text = serde_json::to_string(&decide).unwrap();
        assert!(text.contains("\"name\":\"approval_decide\""), "{text}");
        assert!(text.contains("\"allow\":true"), "{text}");
        assert!(text.contains("\"lasting\":false"), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), decide);
    }

    #[test]
    fn question_decide_round_trips_its_tagged_decision() {
        let question = Id::new();
        for decision in [
            crate::record::QuestionDecision::Answered {
                text: "Use staging".to_owned(),
                option: None,
            },
            crate::record::QuestionDecision::Answered {
                text: "Staging".to_owned(),
                option: Some(0),
            },
            crate::record::QuestionDecision::Skipped,
        ] {
            let command = CommandCall::QuestionDecide { question, decision };
            let text = serde_json::to_string(&command).unwrap();
            assert!(text.contains("\"name\":\"question_decide\""), "{text}");
            assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), command);
        }
    }

    #[test]
    fn standing_work_commands_and_capability_round_trip() {
        let work = Id::new();
        let command = CommandCall::StandingWorkUpdate(crate::record::StandingWorkUpdate {
            work,
            name: Some("daily".to_owned()),
            trigger: None,
            prompt: None,
            paused: Some(true),
        });
        let value = serde_json::to_value(&command).unwrap();
        assert_eq!(value["name"], "standing_work_update");
        assert_eq!(value["args"]["work"], work.to_string());
        assert_eq!(
            serde_json::from_value::<CommandCall>(value).unwrap(),
            command
        );
        for kind in [
            crate::record::EventKind::StandingWorkAdded,
            crate::record::EventKind::StandingWorkUpdated,
            crate::record::EventKind::StandingWorkRemoved,
            crate::record::EventKind::StandingWorkFired,
            crate::record::EventKind::StandingWorkFingerprint,
            crate::record::EventKind::StandingWorkAutoPaused,
        ] {
            assert_eq!(event_capability(kind), Some(STANDING_WORK_CAPABILITY));
        }
    }

    #[test]
    fn question_list_round_trips_its_conversation() {
        let list = CommandCall::QuestionList {
            conversation: Id::new(),
        };
        let text = serde_json::to_string(&list).unwrap();
        assert!(
            text.starts_with("{\"name\":\"question_list\",\"args\":{\"conversation\":"),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);
    }

    #[test]
    fn rule_commands_round_trip() {
        let list = CommandCall::RuleList { bot: None };
        let text = serde_json::to_string(&list).unwrap();
        assert_eq!(text, "{\"name\":\"rule_list\",\"args\":{}}");

        let add = CommandCall::RuleAdd {
            bot: Id::new(),
            effect: crate::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: Some("git".to_owned()),
            path_prefix: None,
            server: None,
            skill: None,
            script: None,
        };
        let text = serde_json::to_string(&add).unwrap();
        assert!(text.contains("\"name\":\"rule_add\""), "{text}");
        assert!(text.contains("\"effect\":\"ask\""), "{text}");
        assert!(!text.contains("path_prefix"), "an absent prefix is omitted");
        assert!(!text.contains("script"), "an absent script is omitted");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), add);

        let script = CommandCall::RuleAdd {
            bot: Id::new(),
            effect: crate::record::RuleEffect::Allow,
            tool: "run_skill_script".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: Some("weekly-report".to_owned()),
            script: Some("collect.sh".to_owned()),
            server: None,
        };
        let text = serde_json::to_string(&script).unwrap();
        assert!(text.contains("\"skill\":\"weekly-report\""), "{text}");
        assert!(text.contains("\"script\":\"collect.sh\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), script);

        let remove = CommandCall::RuleRemove { rule: Id::new() };
        let text = serde_json::to_string(&remove).unwrap();
        assert!(text.contains("\"name\":\"rule_remove\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), remove);
    }

    #[test]
    fn mcp_add_defaults_to_registration_and_can_request_a_probe() {
        let legacy: McpAdd = serde_json::from_str(
            r#"{"name":"docs","url":"https://mcp.example.com/mcp","scope":"space"}"#,
        )
        .unwrap();
        assert!(
            !legacy.probe_only,
            "an older client still registers the server"
        );
        let text = serde_json::to_string(&CommandCall::McpAdd(legacy)).unwrap();
        assert!(!text.contains("probe_only"), "{text}");

        let probe: McpAdd = serde_json::from_str(
            r#"{"name":"docs","url":"https://mcp.example.com/mcp","scope":"space","probe_only":true}"#,
        )
        .unwrap();
        assert!(probe.probe_only);
        let text = serde_json::to_string(&CommandCall::McpAdd(probe)).unwrap();
        assert!(text.contains("\"probe_only\":true"), "{text}");
    }

    #[test]
    fn mcp_sign_in_commands_round_trip() {
        let server = Id::new();
        let connect = CommandCall::McpConnect {
            server,
            credential: Some("token".to_owned()),
        };
        let text = serde_json::to_string(&connect).unwrap();
        assert!(text.contains("\"name\":\"mcp_connect\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), connect);

        // A connect without a credential decodes for the Space to refuse.
        let bare: CommandCall = serde_json::from_str(&format!(
            "{{\"name\":\"mcp_connect\",\"args\":{{\"server\":\"{server}\"}}}}"
        ))
        .unwrap();
        assert_eq!(
            bare,
            CommandCall::McpConnect {
                server,
                credential: None,
            }
        );

        let start = CommandCall::McpSignInStart(McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some("http://127.0.0.1:9000/mcp".to_owned()),
            scope: None,
            redirect_uri: None,
        });
        let text = serde_json::to_string(&start).unwrap();
        assert!(text.contains("\"name\":\"mcp_sign_in_start\""), "{text}");
        assert!(!text.contains("\"scope\""), "an absent scope is omitted");
        assert!(
            !text.contains("redirect_uri"),
            "an absent redirect is omitted"
        );
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), start);

        // A command line that receives the callback itself names its loopback
        // redirect.
        let loopback = CommandCall::McpSignInStart(McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some("http://127.0.0.1:9000/mcp".to_owned()),
            scope: None,
            redirect_uri: Some("http://127.0.0.1:4711/api/mcp/signin/callback".to_owned()),
        });
        let text = serde_json::to_string(&loopback).unwrap();
        assert!(
            text.contains("\"redirect_uri\":\"http://127.0.0.1:4711/api/mcp/signin/callback\""),
            "{text}"
        );
        assert_eq!(
            serde_json::from_str::<CommandCall>(&text).unwrap(),
            loopback
        );

        let sign_in = Id::new();
        let status = CommandCall::McpSignInStatus { sign_in };
        let text = serde_json::to_string(&status).unwrap();
        assert!(text.contains("\"name\":\"mcp_sign_in_status\""), "{text}");
        assert!(
            text.contains(&format!("\"sign_in\":\"{sign_in}\"")),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), status);

        let finish = CommandCall::McpSignInFinish {
            sign_in,
            code: "the-code".to_owned(),
            state: "the-state".to_owned(),
            path: Some("/an-issuer-key/callback".to_owned()),
            iss: Some("https://auth.example.com".to_owned()),
        };
        let text = serde_json::to_string(&finish).unwrap();
        assert!(text.contains("\"name\":\"mcp_sign_in_finish\""), "{text}");
        assert!(text.contains("\"code\":\"the-code\""), "{text}");
        assert!(text.contains("\"state\":\"the-state\""), "{text}");
        assert!(
            text.contains("\"path\":\"/an-issuer-key/callback\""),
            "{text}"
        );
        assert!(
            text.contains("\"iss\":\"https://auth.example.com\""),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), finish);

        // An authorization server that omits RFC 9207's `iss`, and a caller
        // that names no path, still decode for the Space to refuse.
        let bare: CommandCall = serde_json::from_str(&format!(
            "{{\"name\":\"mcp_sign_in_finish\",\"args\":{{\"sign_in\":\"{sign_in}\",\
             \"code\":\"the-code\",\"state\":\"the-state\"}}}}"
        ))
        .unwrap();
        assert_eq!(
            bare,
            CommandCall::McpSignInFinish {
                sign_in,
                code: "the-code".to_owned(),
                state: "the-state".to_owned(),
                path: None,
                iss: None,
            }
        );
    }

    #[test]
    fn memory_commands_round_trip() {
        let bot = Id::new();
        let list = CommandCall::MemoryList { bot };
        let text = serde_json::to_string(&list).unwrap();
        assert!(text.contains("\"name\":\"memory_list\""), "{text}");
        assert!(text.contains(&format!("\"bot\":\"{bot}\"")), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

        let memory = Id::new();
        let remove = CommandCall::MemoryRemove { bot, memory };
        let text = serde_json::to_string(&remove).unwrap();
        assert!(text.contains("\"name\":\"memory_remove\""), "{text}");
        assert!(text.contains(&format!("\"bot\":\"{bot}\"")), "{text}");
        assert!(text.contains(&format!("\"memory\":\"{memory}\"")), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), remove);
    }

    #[test]
    fn vault_commands_round_trip() {
        let list = CommandCall::VaultList { chat: None };
        let text = serde_json::to_string(&list).unwrap();
        assert_eq!(text, "{\"name\":\"vault_list\",\"args\":{}}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

        // The Chat form reads every request of that Chat, answered or not.
        let chat = Id::new();
        let list = CommandCall::VaultList { chat: Some(chat) };
        let text = serde_json::to_string(&list).unwrap();
        assert!(text.contains(&format!("\"chat\":\"{chat}\"")), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), list);

        let set = CommandCall::VaultSet(VaultSet {
            kind: crate::vault::VaultKind::Secret,
            name: "site-api-key".to_owned(),
            label: "Site API key".to_owned(),
            hint: "For the site's API".to_owned(),
            value: "sk-live-4f2c".to_owned().into(),
        });
        let text = serde_json::to_string(&set).unwrap();
        assert!(text.contains("\"name\":\"vault_set\""), "{text}");
        assert!(text.contains("\"kind\":\"secret\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), set);

        let entry = Id::new();
        let remove = CommandCall::VaultRemove { entry };
        let text = serde_json::to_string(&remove).unwrap();
        assert!(text.contains("\"name\":\"vault_remove\""), "{text}");
        assert!(text.contains(&format!("\"entry\":\"{entry}\"")), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), remove);

        let request = Id::new();
        let submit = CommandCall::VaultSubmit {
            request,
            value: "sk-live-4f2c".to_owned().into(),
        };
        let text = serde_json::to_string(&submit).unwrap();
        assert!(text.contains("\"name\":\"vault_submit\""), "{text}");
        assert!(
            text.contains(&format!("\"request\":\"{request}\"")),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), submit);

        let decline = CommandCall::VaultDecline { request };
        let text = serde_json::to_string(&decline).unwrap();
        assert!(text.contains("\"name\":\"vault_decline\""), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), decline);

        // An update names one field and keeps the rest recorded.
        let update = CommandCall::VaultUpdate(VaultUpdate {
            entry,
            label: Some("Production key".to_owned()),
            hint: None,
            bots: None,
        });
        let text = serde_json::to_string(&update).unwrap();
        assert!(text.contains("\"name\":\"vault_update\""), "{text}");
        assert!(text.contains("\"label\":\"Production key\""), "{text}");
        assert!(!text.contains("\"hint\""), "an absent field is omitted");
        assert!(!text.contains("\"bots\""), "an absent field is omitted");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), update);

        for bots in [
            crate::vault::VaultBots::All,
            crate::vault::VaultBots::Chosen(vec![Id::new()]),
        ] {
            let update = CommandCall::VaultUpdate(VaultUpdate {
                entry,
                label: None,
                hint: Some("Use it for deploys".to_owned()),
                bots: Some(bots),
            });
            let text = serde_json::to_string(&update).unwrap();
            assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), update);
        }
        // An update that names no field still parses; the Space refuses it
        // with an invalid-argument error instead of changing nothing silently.
        let empty: CommandCall = serde_json::from_str(&format!(
            "{{\"name\":\"vault_update\",\"args\":{{\"entry\":\"{entry}\"}}}}"
        ))
        .unwrap();
        assert_eq!(
            empty,
            CommandCall::VaultUpdate(VaultUpdate {
                entry,
                label: None,
                hint: None,
                bots: None,
            })
        );

        let replace = CommandCall::VaultReplace {
            entry,
            value: "sk-live-9b31".to_owned().into(),
        };
        let text = serde_json::to_string(&replace).unwrap();
        assert!(text.contains("\"name\":\"vault_replace\""), "{text}");
        assert!(text.contains(&format!("\"entry\":\"{entry}\"")), "{text}");
        assert_eq!(serde_json::from_str::<CommandCall>(&text).unwrap(), replace);

        // The parameters are strict: a field the command does not name is
        // refused instead of silently ignored.
        let unknown = serde_json::from_str::<VaultSet>(
            "{\"kind\":\"secret\",\"name\":\"key\",\"label\":\"Key\",\"hint\":\"Use it\",\
             \"value\":\"v\",\"bots\":\"all\"}",
        );
        assert!(unknown.is_err(), "a Vault set carries exactly its fields");
        let unknown = serde_json::from_str::<VaultUpdate>(&format!(
            "{{\"entry\":\"{entry}\",\"label\":\"Key\",\"value\":\"v\"}}"
        ));
        assert!(
            unknown.is_err(),
            "a Vault update carries exactly its fields"
        );
    }

    #[test]
    fn a_vault_value_never_prints_but_keeps_its_wire_shape() {
        // The sentinel appears in no other field, so a formatted command that
        // holds it is printing the value.
        let sentinel = "sk-sentinel/4f2c+9b31=";
        // A path that formats a command could also hold an encoded copy of the
        // bytes; none of the standard spellings may appear either.
        let encoded = [
            "c2stc2VudGluZWwvNGYyYys5YjMxPQ==",
            "c2stc2VudGluZWwvNGYyYys5YjMxPQ",
            "sk-sentinel%2F4f2c%2B9b31%3D",
        ];
        let request = Id::new();
        let entry = Id::new();
        let set = CommandCall::VaultSet(VaultSet {
            kind: crate::vault::VaultKind::Secret,
            name: "site-api-key".to_owned(),
            label: "Site API key".to_owned(),
            hint: "For the site's API".to_owned(),
            value: sentinel.to_owned().into(),
        });
        let submit = CommandCall::VaultSubmit {
            request,
            value: sentinel.to_owned().into(),
        };
        let replace = CommandCall::VaultReplace {
            entry,
            value: sentinel.to_owned().into(),
        };

        // The wire keeps the value: the Space seals it and a replay answers
        // with the result the record holds.
        for command in [&set, &submit, &replace] {
            let wire = serde_json::to_string(command).unwrap();
            assert!(wire.contains(sentinel), "{wire}");
            assert_eq!(
                &serde_json::from_str::<CommandCall>(&wire).unwrap(),
                command
            );
        }

        // Debug prints the wrapper's placeholder, never its bytes.
        let value = VaultSecret::from(sentinel.to_owned());
        assert_eq!(value.as_str(), sentinel);
        assert_eq!(value.clone().into_inner(), sentinel);
        for text in [
            format!("{value:?}"),
            format!("{set:?}"),
            format!("{submit:?}"),
            format!("{replace:?}"),
        ] {
            assert!(!text.contains(sentinel), "{text}");
            for form in encoded {
                assert!(!text.contains(form), "{text}");
            }
        }
        assert!(
            format!("{submit:?}").contains("VaultSecret(..)"),
            "a formatted command says what it withholds"
        );
    }

    #[test]
    fn the_vault_capability_admits_the_vault_kinds() {
        for kind in [
            crate::record::EventKind::VaultRequested,
            crate::record::EventKind::VaultSaved,
            crate::record::EventKind::VaultAnswered,
            crate::record::EventKind::VaultDeclined,
            crate::record::EventKind::VaultRemoved,
            crate::record::EventKind::VaultUsed,
        ] {
            assert_eq!(event_capability(kind), Some(VAULT_CAPABILITY));
        }
        // A capability admits only the kinds it was published with: the update
        // kind needs its own, so a client that reads the six never misses it.
        assert_eq!(
            event_capability(crate::record::EventKind::VaultUpdated),
            Some(VAULT_UPDATE_CAPABILITY)
        );
    }

    #[test]
    fn the_memory_capability_admits_the_memory_kinds() {
        let memory_kinds = [
            crate::record::EventKind::MemoryAdded,
            crate::record::EventKind::MemoryRemoved,
            crate::record::EventKind::MemoryAnswered,
        ];
        for kind in memory_kinds {
            assert_eq!(event_capability(kind), Some(MEMORY_CAPABILITY));
        }
        assert_eq!(
            event_capability(crate::record::EventKind::ChatCompacted),
            Some(COMPACTION_CAPABILITY)
        );
        assert_eq!(
            event_capability(crate::record::EventKind::RunPlanned),
            Some(PLAN_CAPABILITY)
        );
        assert_eq!(
            event_capability(crate::record::EventKind::PluginReported),
            Some(PACKAGE_REPORT_CAPABILITY)
        );
        for kind in [
            crate::record::EventKind::ScreenControl,
            crate::record::EventKind::RunWaiting,
            crate::record::EventKind::RunResumed,
        ] {
            assert_eq!(event_capability(kind), Some(SCREEN_CAPABILITY));
        }
        for kind in [
            crate::record::EventKind::MessageAdded,
            crate::record::EventKind::RunReply,
        ] {
            assert_eq!(
                event_capability(kind),
                None,
                "an older kind needs no capability"
            );
        }
    }
}

/// One File as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct FileSummary {
    /// The File.
    pub id: Id,
    /// The Chat it belongs to.
    pub chat: Id,
    /// Its name.
    pub name: String,
    /// Its media type.
    pub media_type: String,
    /// Its size in bytes.
    pub size: u64,
    /// Its lowercase hex SHA-256.
    pub sha256: String,
    /// Who sent it.
    pub author: Author,
    /// The User a Bot acted for, when a Bot sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting: Option<Id>,
    /// When the record holds it.
    pub at: Timestamp,
    /// The cursor of the event that recorded it.
    pub seq: Seq,
}

/// One Page as a client reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PageView {
    /// The Page.
    pub id: Id,
    /// The Chat the Page came from.
    pub chat: Id,
    /// The User who owns it and controls its sharing.
    pub owner: Id,
    /// The Bot that authored it.
    pub bot: Id,
    /// Its current title.
    pub title: String,
    /// Who may read it besides the owner.
    pub access: PageAccess,
    /// Whether ownership moved here after the previous owner left the Space.
    #[serde(default)]
    pub read_only: bool,
    /// Its current content version.
    pub current_version: u32,
    /// The current version's media type.
    pub media_type: String,
    /// The current version's size in bytes.
    pub size: u64,
    /// The current version's lowercase hex SHA-256.
    pub sha256: String,
    /// When the record first held it.
    pub created: Timestamp,
    /// When its current version was saved or it was renamed.
    pub updated: Timestamp,
    /// The cursor of the latest event that changed it.
    pub seq: Seq,
}

/// One Page as a Library row reads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PageSummary {
    /// The Page.
    pub id: Id,
    /// The Chat the Page came from.
    pub chat: Id,
    /// Its current title.
    pub title: String,
    /// Its current content version.
    pub current_version: u32,
    /// The User who owns it.
    pub owner: Id,
    /// The Bot that authored it.
    pub bot: Id,
    /// Who may read it besides the owner.
    pub access: PageAccess,
    /// Whether the viewer is not its owner.
    pub shared: bool,
    /// When its current version was saved or it was renamed.
    pub updated: Timestamp,
}

/// One Bot's Library: the Pages it hosts and the Files it delivered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export_to = "surface.ts")]
pub struct PageLibraryView {
    /// The Bot whose Library this is.
    pub bot: Id,
    /// The Pages the caller may read.
    pub pages: Vec<PageSummary>,
    /// The Files the Bot delivered in Chats the caller may read.
    pub files: Vec<FileSummary>,
}
