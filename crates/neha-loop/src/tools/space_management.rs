//! Space management tool schemas, calls, and approval classification.

use neha::id::Id;
use neha::record::{
    ApprovalScope, GroupBotSubscription, GroupMemberRef, GroupPrincipal, GroupRole,
    MAX_BOARD_CANVAS_BYTES, MAX_BOARD_CANVAS_DOC_NAME_BYTES, MAX_BOARD_CANVAS_DOCS,
};
use neha::surface::{BotComputer, ThinkingLevel};
use serde::Deserialize;
use serde_json::{Value, json};

use super::ToolSpec;

/// Lists the Bots the acting User owns.
pub const SPACE_LIST_BOTS: &str = "space_list_bots";
/// Lists the Computers the acting User owns.
pub const SPACE_LIST_COMPUTERS: &str = "space_list_computers";
/// Lists the Groups the acting User may read.
pub const SPACE_LIST_GROUPS: &str = "space_list_groups";
/// Lists the active and archived Boards the acting User may read.
pub const SPACE_LIST_BOARDS: &str = "space_list_boards";
/// Reads one readable Board's Canvas summary, Tasks, and recent Outputs.
pub const SPACE_READ_BOARD: &str = "space_read_board";
/// Lists the Models, Skills, and MCP servers available to this Run.
pub const SPACE_LIST_CAPABILITIES: &str = "space_list_capabilities";
/// Creates a Bot on the owner's Space Computer.
pub const SPACE_CREATE_BOT: &str = "space_create_bot";
/// Changes a Bot's name, Model, or thinking level.
pub const SPACE_UPDATE_BOT: &str = "space_update_bot";
/// Deletes one of the acting User's Bots.
pub const SPACE_DELETE_BOT: &str = "space_delete_bot";
/// Creates a Group.
pub const SPACE_CREATE_GROUP: &str = "space_create_group";
/// Adds a User or Bot to a Group.
pub const SPACE_ADD_GROUP_MEMBER: &str = "space_add_group_member";
/// Removes a User or Bot from a Group.
pub const SPACE_REMOVE_GROUP_MEMBER: &str = "space_remove_group_member";
/// Sets a Group principal's role.
pub const SPACE_SET_GROUP_GRANT: &str = "space_set_group_grant";
/// Revokes a Group principal's role.
pub const SPACE_REVOKE_GROUP_GRANT: &str = "space_revoke_group_grant";
/// Changes how a Bot answers new Group Threads.
pub const SPACE_SUBSCRIBE_GROUP_BOT: &str = "space_subscribe_group_bot";
/// Creates a solo or shared Board.
pub const SPACE_CREATE_BOARD: &str = "space_create_board";
/// Changes a Board's name, claimants, Grants, or archive state.
pub const SPACE_UPDATE_BOARD: &str = "space_update_board";
/// Deletes a Board the acting User owns.
pub const SPACE_DELETE_BOARD: &str = "space_delete_board";
/// Appends or replaces a Canvas document, or creates a Task, on one Board.
pub const SPACE_ROUTE_TO_BOARD: &str = "space_route_to_board";

/// Every Space management tool, in offer order.
///
/// The Board tools follow the original family: a Run's declared tool list is
/// append-only, so adding them never reorders a schema the Model already read.
pub const SPACE_MANAGEMENT_NAMES: [&str; 19] = [
    SPACE_LIST_BOTS,
    SPACE_LIST_COMPUTERS,
    SPACE_LIST_GROUPS,
    SPACE_LIST_CAPABILITIES,
    SPACE_CREATE_BOT,
    SPACE_UPDATE_BOT,
    SPACE_DELETE_BOT,
    SPACE_CREATE_GROUP,
    SPACE_ADD_GROUP_MEMBER,
    SPACE_REMOVE_GROUP_MEMBER,
    SPACE_SET_GROUP_GRANT,
    SPACE_REVOKE_GROUP_GRANT,
    SPACE_SUBSCRIBE_GROUP_BOT,
    SPACE_CREATE_BOARD,
    SPACE_UPDATE_BOARD,
    SPACE_DELETE_BOARD,
    SPACE_ROUTE_TO_BOARD,
    SPACE_LIST_BOARDS,
    SPACE_READ_BOARD,
];

/// Returns whether a name belongs to the Space management tool family.
#[must_use]
pub fn is_space_management(name: &str) -> bool {
    SPACE_MANAGEMENT_NAMES.contains(&name)
}

/// Returns whether a Space management tool only reads metadata.
#[must_use]
pub fn is_space_management_read(name: &str) -> bool {
    matches!(
        name,
        SPACE_LIST_BOTS
            | SPACE_LIST_COMPUTERS
            | SPACE_LIST_GROUPS
            | SPACE_LIST_BOARDS
            | SPACE_READ_BOARD
            | SPACE_LIST_CAPABILITIES
    )
}

/// How a Space management write is gated before its command runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceManagementRisk {
    /// The call runs unless an explicit Ask rule names its tool.
    Allow,
    /// The call asks; a lasting Allow rule covers it when the action is one a
    /// User may allow for later calls.
    Ask,
}

impl SpaceManagementCall {
    /// Returns the tool name this call runs.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::ListBots => SPACE_LIST_BOTS,
            Self::ListComputers => SPACE_LIST_COMPUTERS,
            Self::ListGroups => SPACE_LIST_GROUPS,
            Self::ListBoards => SPACE_LIST_BOARDS,
            Self::ReadBoard(_) => SPACE_READ_BOARD,
            Self::ListCapabilities => SPACE_LIST_CAPABILITIES,
            Self::CreateBot(_) => SPACE_CREATE_BOT,
            Self::UpdateBot(_) => SPACE_UPDATE_BOT,
            Self::DeleteBot { .. } => SPACE_DELETE_BOT,
            Self::CreateGroup(_) => SPACE_CREATE_GROUP,
            Self::AddGroupMember(_) => SPACE_ADD_GROUP_MEMBER,
            Self::RemoveGroupMember(_) => SPACE_REMOVE_GROUP_MEMBER,
            Self::SetGroupGrant(_) => SPACE_SET_GROUP_GRANT,
            Self::RevokeGroupGrant(_) => SPACE_REVOKE_GROUP_GRANT,
            Self::SubscribeGroupBot(_) => SPACE_SUBSCRIBE_GROUP_BOT,
            Self::CreateBoard(_) => SPACE_CREATE_BOARD,
            Self::UpdateBoard(_) => SPACE_UPDATE_BOARD,
            Self::DeleteBoard { .. } => SPACE_DELETE_BOARD,
            Self::RouteToBoard(_) => SPACE_ROUTE_TO_BOARD,
        }
    }

    /// Returns whether this call only reads metadata.
    #[must_use]
    pub fn is_read(&self) -> bool {
        matches!(
            self,
            Self::ListBots
                | Self::ListComputers
                | Self::ListGroups
                | Self::ListBoards
                | Self::ReadBoard(_)
                | Self::ListCapabilities
        )
    }

    /// Returns every Bot this call names.
    ///
    /// Auto review and a routine Group member write may only judge Bots the
    /// Acting User owns: a shared Bot is usable, yet its owner answers for it.
    /// Board claimants and Task assignees are Bots this call points at, so
    /// they belong here too.
    #[must_use]
    pub fn named_bots(&self) -> Vec<Id> {
        match self {
            Self::UpdateBot(arguments) => vec![arguments.bot],
            Self::DeleteBot { bot } => vec![*bot],
            Self::CreateGroup(arguments) => arguments.bots.clone(),
            Self::AddGroupMember(arguments) | Self::RemoveGroupMember(arguments) => {
                match arguments.member {
                    GroupMemberRef::Bot { id } => vec![id],
                    GroupMemberRef::User { .. } => Vec::new(),
                }
            }
            Self::SubscribeGroupBot(arguments) => vec![arguments.bot],
            Self::CreateBoard(arguments) => {
                let mut bots = arguments.bots.clone();
                bots.extend(arguments.claimants.iter().copied());
                bots.extend(arguments.tasks.iter().filter_map(|task| task.assignee));
                bots
            }
            Self::UpdateBoard(arguments) => {
                let mut bots = arguments
                    .claimants
                    .iter()
                    .flatten()
                    .copied()
                    .collect::<Vec<_>>();
                for grant in &arguments.grants {
                    if let GroupPrincipal::Bot { id } = grant.principal {
                        bots.push(id);
                    }
                }
                for principal in &arguments.revoke_grants {
                    if let GroupPrincipal::Bot { id } = principal {
                        bots.push(*id);
                    }
                }
                bots
            }
            Self::RouteToBoard(arguments) => arguments
                .task
                .iter()
                .filter_map(|task| task.assignee)
                .collect(),
            Self::SetGroupGrant(arguments) => match arguments.principal {
                GroupPrincipal::Bot { id } => vec![id],
                GroupPrincipal::User { .. } | GroupPrincipal::Everyone => Vec::new(),
            },
            Self::RevokeGroupGrant(arguments) => match arguments.principal {
                GroupPrincipal::Bot { id } => vec![id],
                GroupPrincipal::User { .. } | GroupPrincipal::Everyone => Vec::new(),
            },
            Self::ListBots
            | Self::ListComputers
            | Self::ListGroups
            | Self::ListBoards
            | Self::ReadBoard(_)
            | Self::ListCapabilities
            | Self::CreateBot(_)
            | Self::DeleteBoard { .. } => Vec::new(),
        }
    }
}

/// Returns whether a Space management call runs or asks.
///
/// A read runs. A write an attending User asked for runs when it is reversible
/// everyday organization: creating a Bot, Group, or solo Board, subscribing a
/// Group Bot, renaming or re-leveling a Bot, moving a Bot of the acting User in
/// or out of a Group, archiving or renaming a Board, or routing a note or Task
/// to a Board. An unattended Run asks before every write, and the boundaries a
/// lasting answer must never cover — deletion, instructions, a Group or Board
/// Grant, a human member — ask whatever the Run and the rules say.
///
/// The call is the decoded one the write will run, so a representation the
/// parser refuses can never be classified as a different action here.
#[must_use]
pub fn space_management_risk(
    call: &SpaceManagementCall,
    attended: bool,
    all_named_bots_owned: bool,
) -> SpaceManagementRisk {
    if call.is_read() {
        return SpaceManagementRisk::Allow;
    }
    if !attended || space_management_always_asks(call) {
        return SpaceManagementRisk::Ask;
    }
    match call {
        SpaceManagementCall::CreateBot(_)
        | SpaceManagementCall::UpdateBot(_)
        | SpaceManagementCall::CreateGroup(_)
        | SpaceManagementCall::CreateBoard(_)
        | SpaceManagementCall::UpdateBoard(_)
        | SpaceManagementCall::RouteToBoard(_)
        | SpaceManagementCall::SubscribeGroupBot(_) => SpaceManagementRisk::Allow,
        SpaceManagementCall::AddGroupMember(_) | SpaceManagementCall::RemoveGroupMember(_)
            if all_named_bots_owned =>
        {
            SpaceManagementRisk::Allow
        }
        _ => SpaceManagementRisk::Ask,
    }
}

/// Returns whether a call asks no matter which rules or lasting answers exist.
///
/// These actions change a durable boundary: they delete a Bot or Board, rewrite
/// a Bot's instructions, change a Group or Board Grant, or add a human to a
/// Group or Board. An Always allow is never offered for them, and a rule never
/// covers them. A Board create or update whose arguments add a Grant or a
/// person is one of these.
#[must_use]
pub fn space_management_always_asks(call: &SpaceManagementCall) -> bool {
    match call {
        SpaceManagementCall::DeleteBot { .. }
        | SpaceManagementCall::DeleteBoard { .. }
        | SpaceManagementCall::SetGroupGrant(_)
        | SpaceManagementCall::RevokeGroupGrant(_) => true,
        SpaceManagementCall::UpdateBot(arguments) => {
            arguments.instructions.is_some() || arguments.clear_instructions
        }
        SpaceManagementCall::AddGroupMember(arguments)
        | SpaceManagementCall::RemoveGroupMember(arguments) => {
            matches!(arguments.member, GroupMemberRef::User { .. })
        }
        SpaceManagementCall::CreateGroup(arguments) => {
            // A Group with people or public writes Group Grants, the same
            // boundary as adding a member one at a time.
            !arguments.users.is_empty() || arguments.public
        }
        SpaceManagementCall::CreateBoard(arguments) => {
            !arguments.users.is_empty()
                || !arguments.bots.is_empty()
                || !arguments.claimants.is_empty()
                || arguments.tasks.iter().any(|task| task.assignee.is_some())
                || arguments.public
        }
        SpaceManagementCall::UpdateBoard(arguments) => {
            !arguments.grants.is_empty() || !arguments.revoke_grants.is_empty()
        }
        _ => false,
    }
}

/// Returns whether an Allow rule may cover a Space management write.
///
/// A boundary action never takes its answer from a rule, and a Bot update of
/// the Model or thinking level always asks even when other updates could last:
/// an Always allow given for a rename must not let an unattended Run swap in a
/// more expensive Model. A tool-wide rule for a Board write covers only its
/// routine invocations: a create or update that changes a Grant always asks.
/// An Ask rule still applies to every write, because it only tightens.
#[must_use]
pub fn space_management_rule_may_cover(call: &SpaceManagementCall) -> bool {
    if space_management_always_asks(call) {
        return false;
    }
    if let SpaceManagementCall::UpdateBot(arguments) = call
        && (arguments.model.is_some() || arguments.thinking.is_some())
    {
        return false;
    }
    true
}

/// Returns the lasting scope a management Approval may offer.
///
/// Deletion, Model or thinking changes, instructions, Group or Board grants,
/// and adding or removing a human always ask once. Every other write may become
/// a tool-wide Allow rule. Read calls never ask and have no scope.
#[must_use]
pub fn space_management_lasting_scope(call: &SpaceManagementCall) -> Option<ApprovalScope> {
    if call.is_read() || space_management_always_asks(call) {
        return None;
    }
    if let SpaceManagementCall::UpdateBot(arguments) = call
        && (arguments.model.is_some()
            || arguments.thinking.is_some()
            || arguments.instructions.is_some()
            || arguments.clear_instructions)
    {
        return None;
    }
    Some(ApprovalScope::Tool {
        tool: call.name().to_owned(),
    })
}

/// What one Space management tool call asks for.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub enum SpaceManagementCall {
    /// Lists the acting User's Bots without their Chats or private Memory.
    ListBots,
    /// Lists the acting User's Computers.
    ListComputers,
    /// Lists the Groups the acting User may read.
    ListGroups,
    /// Lists the active and archived Boards the acting User may read.
    ListBoards,
    /// Reads one readable Board's Canvas summary, Tasks, and recent Outputs.
    ReadBoard(ReadBoardArguments),
    /// Lists the Models, Skills, and MCP servers available to this Run.
    ListCapabilities,
    /// Creates a Bot with management off on the owner's Space Computer.
    CreateBot(CreateBotArguments),
    /// Changes a Bot's name, Model, or thinking level.
    UpdateBot(UpdateBotArguments),
    /// Deletes a Bot other than the one running the call.
    DeleteBot {
        /// The Bot to delete.
        bot: Id,
    },
    /// Creates a Group with its initial membership.
    CreateGroup(CreateGroupArguments),
    /// Adds a User or Bot to a Group.
    AddGroupMember(GroupMemberArguments),
    /// Removes a User or Bot from a Group.
    RemoveGroupMember(GroupMemberArguments),
    /// Sets a Group principal's role.
    SetGroupGrant(GroupGrantArguments),
    /// Revokes a Group principal's role.
    RevokeGroupGrant(GroupGrantRevokeArguments),
    /// Changes a Bot's Group subscription.
    SubscribeGroupBot(GroupSubscriptionArguments),
    /// Creates a new Board's Grants, Canvas, and first Tasks.
    CreateBoard(CreateBoardArguments),
    /// Changes one Board's name, claimants, Grants, or archive state.
    UpdateBoard(UpdateBoardArguments),
    /// Deletes a Board the acting User owns.
    DeleteBoard {
        /// The Board to delete.
        board: Id,
    },
    /// Adds a document or Task to one Board.
    RouteToBoard(RouteToBoardArguments),
}

/// The arguments of `space_create_bot`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBotArguments {
    /// The new Bot's name.
    pub name: String,
    /// The Model it uses; absent uses the Space default.
    #[serde(default)]
    pub model: Option<Id>,
    /// Its thinking level; absent uses the Space default.
    #[serde(default)]
    pub thinking: Option<ThinkingLevel>,
    /// The Computer to start on; absent uses the owner's Space Computer.
    #[serde(default)]
    pub computer: Option<BotComputer>,
}

/// The arguments of `space_create_group`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateGroupArguments {
    /// The Group's name.
    pub name: String,
    /// The initial User members.
    #[serde(default)]
    pub users: Vec<Id>,
    /// The initial Bot members.
    #[serde(default)]
    pub bots: Vec<Id>,
    /// Whether every User may read it.
    #[serde(default)]
    pub public: bool,
}

/// The arguments of `space_update_bot`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBotArguments {
    /// The owned Bot to change.
    pub bot: Id,
    /// Its new name.
    #[serde(default)]
    pub name: Option<String>,
    /// Its new Model.
    #[serde(default)]
    pub model: Option<Id>,
    /// Its new thinking level.
    #[serde(default)]
    pub thinking: Option<ThinkingLevel>,
    /// Its new instructions.
    #[serde(default)]
    pub instructions: Option<String>,
    /// Whether it goes back to having no instructions.
    #[serde(default)]
    pub clear_instructions: bool,
}

/// The arguments of a Group member write.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupMemberArguments {
    /// The Group to change.
    pub group: Id,
    /// The User or Bot to add or remove.
    pub member: GroupMemberRef,
}

/// The arguments of a Group grant write.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupGrantArguments {
    /// The Group to change.
    pub group: Id,
    /// The User, Bot, or Everyone principal.
    pub principal: GroupPrincipal,
    /// The role it holds.
    pub role: GroupRole,
}

/// The arguments of a Group grant revocation.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupGrantRevokeArguments {
    /// The Group to change.
    pub group: Id,
    /// The principal to revoke.
    pub principal: GroupPrincipal,
}

/// The arguments of a Group Bot subscription write.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupSubscriptionArguments {
    /// The Group to change.
    pub group: Id,
    /// The Bot whose subscription changes.
    pub bot: Id,
    /// Its new subscription.
    pub subscription: GroupBotSubscription,
}

/// The arguments of `space_read_board`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReadBoardArguments {
    /// The Board to read.
    pub board: Id,
}

/// The arguments of `space_create_board`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBoardArguments {
    /// The Board's name.
    pub name: String,
    /// Other Users granted Post, which makes the Board shared.
    #[serde(default)]
    pub users: Vec<Id>,
    /// Bots granted Post.
    #[serde(default)]
    pub bots: Vec<Id>,
    /// Bots that may claim the Board's Tasks; each also becomes a Board Bot.
    #[serde(default)]
    pub claimants: Vec<Id>,
    /// The labels the Board's unassigned Tasks match.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Whether every User in the Space may read the Board.
    #[serde(default)]
    pub public: bool,
    /// Initial Canvas documents.
    #[serde(default)]
    pub canvas: Vec<BoardDocumentArguments>,
    /// Initial Tasks, in creation order.
    #[serde(default)]
    pub tasks: Vec<BoardTaskArguments>,
}

/// One named Markdown document for a new Board.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct BoardDocumentArguments {
    /// The document name.
    pub doc: String,
    /// Its Markdown.
    pub content: String,
}

/// One Task for a Board.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct BoardTaskArguments {
    /// The Task's first Message.
    pub text: String,
    /// A Board Bot that works it; absent leaves it to the claimants.
    #[serde(default)]
    pub assignee: Option<Id>,
    /// The labels the Board matches.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Tasks that must complete first.
    #[serde(default)]
    pub needs: Vec<Id>,
}

/// The arguments of `space_update_board`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBoardArguments {
    /// The Board to change.
    pub board: Id,
    /// Its new name.
    #[serde(default)]
    pub name: Option<String>,
    /// Its new claimants.
    #[serde(default)]
    pub claimants: Option<Vec<Id>>,
    /// Its new labels.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// Grants to set or change.
    #[serde(default)]
    pub grants: Vec<BoardGrantArguments>,
    /// Principals whose Grant the update removes.
    #[serde(default)]
    pub revoke_grants: Vec<GroupPrincipal>,
    /// True to archive the Board, false to restore it.
    #[serde(default)]
    pub archived: Option<bool>,
}

/// One Board Grant a call sets.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct BoardGrantArguments {
    /// The User, Bot, or Everyone principal.
    pub principal: GroupPrincipal,
    /// The role it holds.
    pub role: GroupRole,
}

/// The arguments of `space_route_to_board`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RouteToBoardArguments {
    /// The Board to add to.
    pub board: Id,
    /// A Canvas document to append to or replace.
    #[serde(default)]
    pub canvas: Option<BoardCanvasWriteArguments>,
    /// A Task to create.
    #[serde(default)]
    pub task: Option<BoardTaskArguments>,
}

/// One Canvas document a routing call writes.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct BoardCanvasWriteArguments {
    /// The document name.
    pub doc: String,
    /// The Markdown to append or to save as the document.
    pub content: String,
    /// Whether the text is appended to the current document or replaces it.
    #[serde(default)]
    pub mode: BoardCanvasMode,
    /// The revision the caller read; a replaced document needs it.
    #[serde(default)]
    pub expected_revision: Option<u64>,
}

/// How a routing call treats the document it names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardCanvasMode {
    /// Save the content as the whole document.
    #[default]
    Replace,
    /// Add the content after the document's current Markdown.
    Append,
}

/// Returns the management tool schemas offered to an authorized Run.
#[must_use]
pub fn space_management_specs() -> Vec<ToolSpec> {
    let bot = || json!({"type": "string", "format": "uuid", "description": "The Bot identifier."});
    let group =
        || json!({"type": "string", "format": "uuid", "description": "The Group identifier."});
    let board =
        || json!({"type": "string", "format": "uuid", "description": "The Board identifier."});
    let model =
        || json!({"type": "string", "format": "uuid", "description": "The Model identifier."});
    let member = || {
        json!({
            "description": "A User or Bot member.",
            "oneOf": [
                {"type": "object", "properties": {"kind": {"const": "user"}, "id": {"type": "string", "format": "uuid"}}, "required": ["kind", "id"], "additionalProperties": false},
                {"type": "object", "properties": {"kind": {"const": "bot"}, "id": {"type": "string", "format": "uuid"}}, "required": ["kind", "id"], "additionalProperties": false}
            ]
        })
    };
    let principal = || {
        json!({
            "description": "A User, Bot, or Everyone principal.",
            "oneOf": [
                {"type": "object", "properties": {"kind": {"const": "user"}, "id": {"type": "string", "format": "uuid"}}, "required": ["kind", "id"], "additionalProperties": false},
                {"type": "object", "properties": {"kind": {"const": "bot"}, "id": {"type": "string", "format": "uuid"}}, "required": ["kind", "id"], "additionalProperties": false},
                {"type": "object", "properties": {"kind": {"const": "everyone"}}, "required": ["kind"], "additionalProperties": false}
            ]
        })
    };
    vec![
        ToolSpec {
            name: SPACE_LIST_BOTS.to_owned(),
            description: "List metadata for the Bots you own. This never reads their Chat Messages or private Memory."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_LIST_COMPUTERS.to_owned(),
            description: "List the Computers you own and whether each is online.".to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_LIST_GROUPS.to_owned(),
            description: "List the Groups you may read, with their members and Bot subscriptions. This never reads Group Messages."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },


        ToolSpec {
            name: SPACE_LIST_CAPABILITIES.to_owned(),
            description: "List the Models, Skills, and MCP servers available to this Run."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_CREATE_BOT.to_owned(),
            description: "Create a Bot you own on your Space Computer, or on a Computer you name. The new Bot cannot manage Bots or Groups until its owner enables that capability."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "model": model(),
                    "thinking": {"type": "string", "enum": ["off", "minimal", "low", "medium", "high", "max"]},
                    "computer": {
                        "description": "local, hosted, or the id of a Computer you own; absent uses your Space Computer.",
                        "oneOf": [
                            {"const": "local"},
                            {"const": "hosted"},
                            {"type": "string", "format": "uuid"}
                        ]
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_UPDATE_BOT.to_owned(),
            description: "Change a Bot you own: its name, Model, thinking level, or instructions. This cannot change sharing, file access, Computer, Skills, MCP servers, or management capability."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "bot": bot(),
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "model": model(),
                    "thinking": {"type": "string", "enum": ["off", "minimal", "low", "medium", "high", "max"]},
                    "instructions": {"type": "string", "maxLength": 4096},
                    "clear_instructions": {"type": "boolean"}
                },
                "required": ["bot"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_DELETE_BOT.to_owned(),
            description: "Delete a Bot you own. The Bot running this call cannot delete itself."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {"bot": bot()}, "required": ["bot"], "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_CREATE_GROUP.to_owned(),
            description: "Create a Group with initial User and Bot members. Every User may read it when public is true."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "users": {"type": "array", "items": {"type": "string", "format": "uuid"}},
                    "bots": {"type": "array", "items": bot()},
                    "public": {"type": "boolean"}
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_ADD_GROUP_MEMBER.to_owned(),
            description: "Add a User or Bot you may use to a Group you manage.".to_owned(),
            parameters: json!({"type": "object", "properties": {"group": group(), "member": member()}, "required": ["group", "member"], "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_REMOVE_GROUP_MEMBER.to_owned(),
            description: "Remove a User or Bot from a Group you manage.".to_owned(),
            parameters: json!({"type": "object", "properties": {"group": group(), "member": member()}, "required": ["group", "member"], "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_SET_GROUP_GRANT.to_owned(),
            description: "Set a User, Bot, or Everyone role in a Group you manage. Bots hold Post; Everyone holds Read or Post."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {"group": group(), "principal": principal(), "role": {"type": "string", "enum": ["read", "post", "manage"]}}, "required": ["group", "principal", "role"], "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_REVOKE_GROUP_GRANT.to_owned(),
            description: "Revoke a User, Bot, or Everyone role in a Group you manage.".to_owned(),
            parameters: json!({"type": "object", "properties": {"group": group(), "principal": principal()}, "required": ["group", "principal"], "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_SUBSCRIBE_GROUP_BOT.to_owned(),
            description: "Set whether a Bot in a Group you manage answers only mentions or every new Thread."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {"group": group(), "bot": bot(), "subscription": {"type": "string", "enum": ["mentions", "new_threads"]}}, "required": ["group", "bot", "subscription"], "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_CREATE_BOARD.to_owned(),
            description: "Create a Board with optional initial Canvas documents and Tasks. A solo Board runs unasked in an attended Chat; naming Users, Bots, claimants, or public asks once."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "users": {"type": "array", "items": {"type": "string", "format": "uuid"}},
                    "bots": {"type": "array", "items": bot()},
                    "claimants": {"type": "array", "items": bot()},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "public": {"type": "boolean"},
                    "canvas": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "doc": {"type": "string", "minLength": 1, "maxLength": 64},
                                "content": {"type": "string", "maxLength": 65536}
                            },
                            "required": ["doc", "content"],
                            "additionalProperties": false
                        }
                    },
                    "tasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "text": {"type": "string", "minLength": 1},
                                "assignee": bot(),
                                "tags": {"type": "array", "items": {"type": "string"}}
                            },
                            "required": ["text"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_UPDATE_BOARD.to_owned(),
            description: "Change a Board you manage: name, claimants, labels, Grants, or archive state. Grant changes always ask once; a name or archive change runs unasked in an attended Chat."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "board": board(),
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "claimants": {"type": "array", "items": bot()},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "grants": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {"principal": principal(), "role": {"type": "string", "enum": ["read", "post", "manage"]}},
                            "required": ["principal", "role"],
                            "additionalProperties": false
                        }
                    },
                    "revoke_grants": {"type": "array", "items": principal()},
                    "archived": {"type": "boolean"}
                },
                "required": ["board"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_DELETE_BOARD.to_owned(),
            description: "Delete a Board you own. This always asks once and can never be covered by a lasting allow."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {"board": board()}, "required": ["board"], "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_ROUTE_TO_BOARD.to_owned(),
            description: "Add to a Board: append to or replace one Canvas document, or create a Task. Use it to file a note or a piece of work from another conversation."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "board": board(),
                    "canvas": {
                        "type": "object",
                        "properties": {
                            "doc": {"type": "string", "minLength": 1, "maxLength": 64},
                            "content": {"type": "string", "maxLength": 65536},
                            "mode": {"type": "string", "enum": ["append", "replace"]},
                            "expected_revision": {"type": "integer", "minimum": 0}
                        },
                        "required": ["doc", "content"],
                        "additionalProperties": false
                    },
                    "task": {
                        "type": "object",
                        "properties": {
                            "text": {"type": "string", "minLength": 1},
                            "assignee": bot(),
                            "tags": {"type": "array", "items": {"type": "string"}},
                            "needs": {"type": "array", "items": {"type": "string", "format": "uuid"}}
                        },
                        "required": ["text"],
                        "additionalProperties": false
                    }
                },
                "required": ["board"],
                "additionalProperties": false
            }),
        },        ToolSpec {
            name: SPACE_LIST_BOARDS.to_owned(),
            description: "List the active and archived Boards you can read: id, name, archive state, Task counts by state with blocked, claimants, and Canvas document count. This never reads private Chats or Memory."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },        ToolSpec {
            name: SPACE_READ_BOARD.to_owned(),
            description: "Read one Board you can read: its Canvas document names and revisions, its Tasks, and its recent Outputs. This never reads private Chats or Memory."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"board": board()},
                "required": ["board"],
                "additionalProperties": false
            }),
        },
    ]
}

/// Parses one Space management call under its tool's strict schema.
///
/// The arguments MUST be a JSON object whose nested tool arguments are objects
/// too. Serde's struct decoder would also accept a positional array for these
/// structs; allowing one would let the approval gate read one action and the
/// command run another, so the public entry refuses every other shape.
pub fn parse(name: &str, arguments: &str) -> Result<SpaceManagementCall, String> {
    let value: Value = serde_json::from_str(arguments).map_err(|error| error.to_string())?;
    space_management_call(name, &value)
}

/// Parses one already-decoded Space management call, strictly.
///
/// The approval, rule, summary, and command paths all read this same typed
/// call, so classification and execution can never disagree about a value.
pub fn space_management_call(name: &str, arguments: &Value) -> Result<SpaceManagementCall, String> {
    if !arguments.is_object() {
        return Err("Space management arguments must be a JSON object".to_owned());
    }
    check_argument_shapes(name, arguments)?;
    let call = match name {
        SPACE_LIST_BOTS
        | SPACE_LIST_COMPUTERS
        | SPACE_LIST_GROUPS
        | SPACE_LIST_BOARDS
        | SPACE_LIST_CAPABILITIES => {
            parse_value::<super::EmptyArguments>(arguments)?;
            return Ok(match name {
                SPACE_LIST_BOTS => SpaceManagementCall::ListBots,
                SPACE_LIST_COMPUTERS => SpaceManagementCall::ListComputers,
                SPACE_LIST_GROUPS => SpaceManagementCall::ListGroups,
                SPACE_LIST_BOARDS => SpaceManagementCall::ListBoards,
                _ => SpaceManagementCall::ListCapabilities,
            });
        }
        SPACE_READ_BOARD => SpaceManagementCall::ReadBoard(parse_value(arguments)?),
        SPACE_CREATE_BOT => SpaceManagementCall::CreateBot(parse_value(arguments)?),
        SPACE_UPDATE_BOT => SpaceManagementCall::UpdateBot(parse_value(arguments)?),
        SPACE_DELETE_BOT => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Arguments {
                bot: Id,
            }
            SpaceManagementCall::DeleteBot {
                bot: parse_value::<Arguments>(arguments)?.bot,
            }
        }
        SPACE_CREATE_GROUP => SpaceManagementCall::CreateGroup(parse_value(arguments)?),
        SPACE_ADD_GROUP_MEMBER => SpaceManagementCall::AddGroupMember(parse_value(arguments)?),
        SPACE_REMOVE_GROUP_MEMBER => {
            SpaceManagementCall::RemoveGroupMember(parse_value(arguments)?)
        }
        SPACE_SET_GROUP_GRANT => SpaceManagementCall::SetGroupGrant(parse_value(arguments)?),
        SPACE_REVOKE_GROUP_GRANT => SpaceManagementCall::RevokeGroupGrant(parse_value(arguments)?),
        SPACE_SUBSCRIBE_GROUP_BOT => {
            SpaceManagementCall::SubscribeGroupBot(parse_value(arguments)?)
        }
        SPACE_CREATE_BOARD => SpaceManagementCall::CreateBoard(parse_value(arguments)?),
        SPACE_UPDATE_BOARD => SpaceManagementCall::UpdateBoard(parse_value(arguments)?),
        SPACE_DELETE_BOARD => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Arguments {
                board: Id,
            }
            SpaceManagementCall::DeleteBoard {
                board: parse_value::<Arguments>(arguments)?.board,
            }
        }
        SPACE_ROUTE_TO_BOARD => SpaceManagementCall::RouteToBoard(parse_value(arguments)?),
        _ => return Err(format!("unknown Space management tool {name}")),
    };
    validate_management_call(&call)?;
    Ok(call)
}

/// Refuses a nested argument Serde would otherwise accept in another shape.
fn check_argument_shapes(name: &str, arguments: &Value) -> Result<(), String> {
    match name {
        SPACE_ADD_GROUP_MEMBER | SPACE_REMOVE_GROUP_MEMBER => {
            require_object_field(arguments, "member")
        }
        SPACE_SET_GROUP_GRANT | SPACE_REVOKE_GROUP_GRANT => {
            require_object_field(arguments, "principal")
        }
        SPACE_CREATE_BOARD => {
            require_object_items(arguments, "canvas", None)?;
            require_object_items(arguments, "tasks", None)
        }
        SPACE_UPDATE_BOARD => {
            require_object_items(arguments, "grants", Some("principal"))?;
            require_object_items(arguments, "revoke_grants", None)
        }
        SPACE_ROUTE_TO_BOARD => {
            require_object_field(arguments, "canvas")?;
            require_object_field(arguments, "task")
        }
        _ => Ok(()),
    }
}

/// Refuses one named field that is present but is not a JSON object.
fn require_object_field(arguments: &Value, field: &str) -> Result<(), String> {
    match arguments.get(field) {
        None | Some(Value::Null) | Some(Value::Object(_)) => Ok(()),
        Some(_) => Err(format!("{field} must be a JSON object")),
    }
}

/// Refuses one named array whose entries are not JSON objects.
fn require_object_items(
    arguments: &Value,
    field: &str,
    nested: Option<&str>,
) -> Result<(), String> {
    let Some(value) = arguments.get(field) else {
        return Ok(());
    };
    let Value::Array(items) = value else {
        return Err(format!("{field} must be a JSON array"));
    };
    for item in items {
        if !item.is_object() {
            return Err(format!("each {field} entry must be a JSON object"));
        }
        if let Some(nested) = nested {
            require_object_field(item, nested)?;
        }
    }
    Ok(())
}

/// Checks the values that do not depend on a command's state.
fn validate_management_call(call: &SpaceManagementCall) -> Result<(), String> {
    match call {
        SpaceManagementCall::CreateBot(arguments) if arguments.name.trim().is_empty() => {
            return Err("a Bot needs a name".to_owned());
        }
        SpaceManagementCall::UpdateBot(arguments)
            if arguments.name.is_none()
                && arguments.model.is_none()
                && arguments.thinking.is_none()
                && arguments.instructions.is_none()
                && !arguments.clear_instructions =>
        {
            return Err("a Bot update needs a change".to_owned());
        }
        SpaceManagementCall::UpdateBot(arguments)
            if arguments.instructions.is_some() && arguments.clear_instructions =>
        {
            return Err("a Bot update sets or clears its instructions, not both".to_owned());
        }
        SpaceManagementCall::CreateBoard(arguments) if arguments.name.trim().is_empty() => {
            return Err("a Board needs a name".to_owned());
        }
        SpaceManagementCall::CreateBoard(arguments)
            if arguments.canvas.len() > MAX_BOARD_CANVAS_DOCS =>
        {
            return Err(format!(
                "a Board Canvas holds at most {MAX_BOARD_CANVAS_DOCS} documents"
            ));
        }
        SpaceManagementCall::CreateBoard(arguments)
            if arguments.canvas.iter().any(|doc| {
                doc.doc.trim().is_empty()
                    || doc.doc.trim().len() > MAX_BOARD_CANVAS_DOC_NAME_BYTES
                    || doc.doc.chars().any(char::is_control)
                    || doc.content.len() > MAX_BOARD_CANVAS_BYTES
                    || doc.content.contains('\0')
            }) =>
        {
            return Err(
                "a Board document needs a name of at most 64 bytes and at most 64 KiB of Markdown"
                    .to_owned(),
            );
        }
        SpaceManagementCall::CreateBoard(arguments)
            if arguments
                .tasks
                .iter()
                .any(|task| task.text.trim().is_empty()) =>
        {
            return Err("a Task needs text".to_owned());
        }
        SpaceManagementCall::CreateBoard(arguments)
            if duplicates_board_document(&arguments.canvas) =>
        {
            return Err("a Board Canvas names each document once".to_owned());
        }
        SpaceManagementCall::CreateBoard(arguments)
            if arguments.tasks.iter().any(|task| !task.needs.is_empty()) =>
        {
            return Err(
                "an initial Task cannot need a Task the same call creates; create the later Task with space_route_to_board"
                    .to_owned(),
            );
        }
        SpaceManagementCall::UpdateBoard(arguments)
            if arguments.name.as_ref().is_some_and(|name| {
                name.trim().is_empty() || name.len() > 80 || name.chars().any(char::is_control)
            }) =>
        {
            return Err("a Board name is 1 to 80 bytes without control characters".to_owned());
        }
        SpaceManagementCall::UpdateBoard(arguments)
            if arguments.name.is_none()
                && arguments.claimants.is_none()
                && arguments.tags.is_none()
                && arguments.grants.is_empty()
                && arguments.revoke_grants.is_empty()
                && arguments.archived.is_none() =>
        {
            return Err("a Board update needs a change".to_owned());
        }
        SpaceManagementCall::RouteToBoard(arguments)
            if arguments.canvas.is_some() == arguments.task.is_some() =>
        {
            return Err("a Board route names one Canvas document or one Task".to_owned());
        }
        SpaceManagementCall::RouteToBoard(arguments)
            if arguments.canvas.as_ref().is_some_and(|canvas| {
                canvas.doc.trim().is_empty()
                    || canvas.doc.trim().len() > MAX_BOARD_CANVAS_DOC_NAME_BYTES
                    || canvas.doc.chars().any(char::is_control)
                    || canvas.content.len() > MAX_BOARD_CANVAS_BYTES
                    || canvas.content.contains('\0')
            }) || arguments
                .task
                .as_ref()
                .is_some_and(|task| task.text.trim().is_empty()) =>
        {
            return Err(
                "a Board document needs a bounded name and Markdown, and a Task needs text"
                    .to_owned(),
            );
        }
        _ => {}
    }
    Ok(())
}

/// Returns whether one create names the same Canvas document twice.
fn duplicates_board_document(documents: &[BoardDocumentArguments]) -> bool {
    let mut names = std::collections::HashSet::new();
    documents
        .iter()
        .any(|document| !names.insert(document.doc.trim().to_lowercase()))
}

fn parse_value<T: for<'de> Deserialize<'de>>(arguments: &Value) -> Result<T, String> {
    serde_json::from_value(arguments.clone()).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_specs_are_conditional_and_strict() {
        assert!(
            !super::super::specs()
                .iter()
                .any(|tool| is_space_management(&tool.name))
        );
        let specs = space_management_specs();
        assert_eq!(specs.len(), SPACE_MANAGEMENT_NAMES.len());
        assert_eq!(
            specs
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            SPACE_MANAGEMENT_NAMES
        );
        assert!(
            parse(
                SPACE_UPDATE_BOT,
                r#"{"bot":"00000000-0000-0000-0000-000000000001","manage_bots":true}"#
            )
            .is_err()
        );
        assert!(parse(SPACE_CREATE_BOT, r#"{"name":"Scout","computer":"hosted"}"#).is_ok());
        assert!(
            parse(
                SPACE_CREATE_BOT,
                r#"{"name":"Scout","computer":"elsewhere"}"#
            )
            .is_err()
        );
        assert!(parse(SPACE_CREATE_BOT, r#"{"name":"Scout","manage_bots":true}"#).is_err());
        assert!(
            parse(
                SPACE_LIST_BOTS,
                r#"{"bot":"00000000-0000-0000-0000-000000000001"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn only_destructive_or_sensitive_writes_ask_once() {
        let bot = Id::new();
        let call = |name: &str, arguments: Value| space_management_call(name, &arguments).unwrap();
        assert!(
            space_management_lasting_scope(&call(
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "name": "Scout"})
            ))
            .is_some()
        );
        assert!(
            space_management_lasting_scope(&call(SPACE_DELETE_BOT, json!({"bot": bot}))).is_none()
        );
        assert!(space_management_lasting_scope(&call(SPACE_LIST_BOTS, json!({}))).is_none());
        assert!(
            space_management_lasting_scope(&call(
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "model": Id::new()})
            ))
            .is_none()
        );
        assert!(
            space_management_lasting_scope(&call(
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "thinking": "high"})
            ))
            .is_none()
        );
        assert!(
            space_management_lasting_scope(&call(
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "instructions": "Keep answers short."})
            ))
            .is_none(),
            "instructions always ask, even with a tool-wide Allow"
        );
        assert!(
            space_management_lasting_scope(&call(
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "clear_instructions": true})
            ))
            .is_none()
        );
        // The lasting scope names the same tool the command runs.
        let Some(ApprovalScope::Tool { tool }) = space_management_lasting_scope(&call(
            SPACE_UPDATE_BOARD,
            json!({"board": Id::new(), "name": "Launch"}),
        )) else {
            panic!("a routine Board update offers a tool-wide scope");
        };
        assert_eq!(tool, SPACE_UPDATE_BOARD);
    }

    #[test]
    fn an_array_form_is_refused_before_it_can_be_classified() {
        let board = Id::new();
        let user = Id::new();
        // Serde's struct decoder accepts a positional array for a struct. The
        // strict entry refuses every non-object shape, so the approval gate and
        // the command can never read different values for one call.
        for name in SPACE_MANAGEMENT_NAMES {
            assert!(
                space_management_call(name, &json!([])).is_err(),
                "{name} accepted an empty array"
            );
            assert!(
                space_management_call(name, &json!([board, user, "read"])).is_err(),
                "{name} accepted a positional array"
            );
        }
        assert!(
            space_management_call(
                SPACE_CREATE_BOARD,
                &json!(["Launch", [user], [], [], [], false, [], []])
            )
            .is_err(),
            "a shared Board in array form is refused, never classified as solo"
        );
        // The object form still parses and stays a Grant write.
        let shared = space_management_call(
            SPACE_CREATE_BOARD,
            &json!({"name": "Launch", "users": [user]}),
        )
        .unwrap();
        assert!(space_management_always_asks(&shared));
        assert_eq!(shared.name(), SPACE_CREATE_BOARD);
        // A nested argument in another shape is refused too.
        for (name, arguments) in [
            (
                SPACE_ADD_GROUP_MEMBER,
                json!({"group": board, "member": [{"kind": "user", "id": user}]}),
            ),
            (
                SPACE_SET_GROUP_GRANT,
                json!({"group": board, "principal": ["user", user], "role": "read"}),
            ),
            (
                SPACE_CREATE_BOARD,
                json!({"name": "X", "canvas": [["Spec", "body"]]}),
            ),
            (
                SPACE_CREATE_BOARD,
                json!({"name": "X", "tasks": [["Do it"]]}),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "grants": [["user", user, "read"]]}),
            ),
            (
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "canvas": ["Notes", "body"]}),
            ),
        ] {
            assert!(
                space_management_call(name, &arguments).is_err(),
                "{name} accepted a nested value that is not an object: {arguments}"
            );
        }
        assert!(space_management_call(SPACE_CREATE_BOT, &json!(["Scout"])).is_err());
        assert!(space_management_call(SPACE_CREATE_BOT, &json!("Scout")).is_err());
    }

    #[test]
    fn a_call_lists_every_bot_it_names() {
        let bot = Id::new();
        let claimant = Id::new();
        let other = Id::new();
        let board = Id::new();
        let call = |name: &str, arguments: Value| space_management_call(name, &arguments).unwrap();
        let create = call(
            SPACE_CREATE_BOARD,
            json!({
                "name": "Launch",
                "bots": [bot],
                "claimants": [claimant],
                "tasks": [{"text": "Ship it", "assignee": claimant}],
            }),
        );
        assert_eq!(create.named_bots(), vec![bot, claimant, claimant]);
        let route = call(
            SPACE_ROUTE_TO_BOARD,
            json!({"board": board, "task": {"text": "Do it", "assignee": bot}}),
        );
        assert_eq!(route.named_bots(), vec![bot]);
        let update = call(
            SPACE_UPDATE_BOARD,
            json!({
                "board": board,
                "claimants": [claimant],
                "grants": [{"principal": {"kind": "bot", "id": other}, "role": "post"}],
            }),
        );
        assert_eq!(update.named_bots(), vec![claimant, other]);
        let group = call(
            SPACE_ADD_GROUP_MEMBER,
            json!({"group": board, "member": {"kind": "bot", "id": bot}}),
        );
        assert_eq!(group.named_bots(), vec![bot]);
        let set = call(
            SPACE_SET_GROUP_GRANT,
            json!({"group": board, "principal": {"kind": "bot", "id": other}, "role": "post"}),
        );
        assert_eq!(set.named_bots(), vec![other]);
        let revoke = call(
            SPACE_REVOKE_GROUP_GRANT,
            json!({"group": board, "principal": {"kind": "bot", "id": other}}),
        );
        assert_eq!(revoke.named_bots(), vec![other]);
    }

    #[test]
    fn every_old_management_tool_still_accepts_its_object_shape() {
        let bot = Id::new();
        let user = Id::new();
        let group = Id::new();
        for (name, arguments) in [
            (SPACE_LIST_BOTS, json!({})),
            (SPACE_LIST_COMPUTERS, json!({})),
            (SPACE_LIST_GROUPS, json!({})),
            (SPACE_LIST_CAPABILITIES, json!({})),
            (SPACE_CREATE_BOT, json!({"name": "Scout"})),
            (SPACE_UPDATE_BOT, json!({"bot": bot, "name": "Pathfinder"})),
            (SPACE_DELETE_BOT, json!({"bot": bot})),
            (SPACE_CREATE_GROUP, json!({"name": "Team"})),
            (
                SPACE_ADD_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "user", "id": user}}),
            ),
            (
                SPACE_REMOVE_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "bot", "id": bot}}),
            ),
            (
                SPACE_SET_GROUP_GRANT,
                json!({"group": group, "principal": {"kind": "everyone"}, "role": "read"}),
            ),
            (
                SPACE_REVOKE_GROUP_GRANT,
                json!({"group": group, "principal": {"kind": "everyone"}}),
            ),
            (
                SPACE_SUBSCRIBE_GROUP_BOT,
                json!({"group": group, "bot": bot, "subscription": "mentions"}),
            ),
        ] {
            assert!(
                space_management_call(name, &arguments).is_ok(),
                "{name} no longer accepts its object shape: {arguments}"
            );
        }
    }

    #[test]
    fn the_new_tools_keep_the_offered_prefix() {
        // A Run's declared tool list is append-only: the six Board tools follow
        // the original thirteen, so a schema a Model already read never moves.
        assert_eq!(
            SPACE_MANAGEMENT_NAMES,
            [
                SPACE_LIST_BOTS,
                SPACE_LIST_COMPUTERS,
                SPACE_LIST_GROUPS,
                SPACE_LIST_CAPABILITIES,
                SPACE_CREATE_BOT,
                SPACE_UPDATE_BOT,
                SPACE_DELETE_BOT,
                SPACE_CREATE_GROUP,
                SPACE_ADD_GROUP_MEMBER,
                SPACE_REMOVE_GROUP_MEMBER,
                SPACE_SET_GROUP_GRANT,
                SPACE_REVOKE_GROUP_GRANT,
                SPACE_SUBSCRIBE_GROUP_BOT,
                SPACE_CREATE_BOARD,
                SPACE_UPDATE_BOARD,
                SPACE_DELETE_BOARD,
                SPACE_ROUTE_TO_BOARD,
                SPACE_LIST_BOARDS,
                SPACE_READ_BOARD,
            ]
        );
    }

    #[test]
    fn management_writes_are_classified_by_risk() {
        let bot = Id::new();
        let user = Id::new();
        let group = Id::new();
        let board = Id::new();
        let call = |name: &str, arguments: Value| space_management_call(name, &arguments).unwrap();

        // Attended everyday organization runs; the boundaries still ask.
        for (name, arguments) in [
            (SPACE_CREATE_BOT, json!({"name": "Scout"})),
            (SPACE_CREATE_GROUP, json!({"name": "Team"})),
            (
                SPACE_SUBSCRIBE_GROUP_BOT,
                json!({"group": group, "bot": bot, "subscription": "new_threads"}),
            ),
            (SPACE_UPDATE_BOT, json!({"bot": bot, "name": "Pathfinder"})),
            (SPACE_UPDATE_BOT, json!({"bot": bot, "model": Id::new()})),
            (SPACE_UPDATE_BOT, json!({"bot": bot, "thinking": "high"})),
            (
                SPACE_ADD_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "bot", "id": bot}}),
            ),
            (
                SPACE_REMOVE_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "bot", "id": bot}}),
            ),
            (SPACE_CREATE_BOARD, json!({"name": "Launch"})),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "name": "Launch"}),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "archived": true}),
            ),
            (
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "canvas": {"doc": "Notes", "content": "a thought", "mode": "append"}}),
            ),
            (
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "task": {"text": "Do it"}}),
            ),
        ] {
            let decoded = call(name, arguments.clone());
            assert_eq!(
                space_management_risk(&decoded, true, true),
                SpaceManagementRisk::Allow,
                "{name} {arguments}"
            );
        }
        for (name, arguments) in [
            (
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "instructions": "Keep it short."}),
            ),
            (
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "clear_instructions": true}),
            ),
            (
                SPACE_ADD_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "user", "id": user}}),
            ),
            (
                SPACE_REMOVE_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "user", "id": user}}),
            ),
            (
                SPACE_SET_GROUP_GRANT,
                json!({"group": group, "principal": {"kind": "everyone"}, "role": "read"}),
            ),
            (
                SPACE_REVOKE_GROUP_GRANT,
                json!({"group": group, "principal": {"kind": "everyone"}}),
            ),
            (SPACE_CREATE_GROUP, json!({"name": "Team", "users": [user]})),
            (SPACE_CREATE_GROUP, json!({"name": "Team", "public": true})),
            (SPACE_DELETE_BOT, json!({"bot": bot})),
            (
                SPACE_CREATE_BOARD,
                json!({"name": "Launch", "users": [user]}),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({
                    "board": board,
                    "grants": [{"principal": {"kind": "user", "id": user}, "role": "post"}],
                }),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "revoke_grants": [{"kind": "everyone"}]}),
            ),
            (SPACE_DELETE_BOARD, json!({"board": board})),
        ] {
            let decoded = call(name, arguments.clone());
            assert_eq!(
                space_management_risk(&decoded, true, true),
                SpaceManagementRisk::Ask,
                "{name} {arguments}"
            );
            assert!(
                space_management_always_asks(&decoded),
                "{name} is a boundary a rule never covers"
            );
            assert!(
                space_management_lasting_scope(&decoded).is_none(),
                "{name} offers no Always allow"
            );
        }
        // A Board create that names any Bot, claimant, or public shares it.
        for arguments in [
            json!({"name": "Launch", "bots": [bot]}),
            json!({"name": "Launch", "claimants": [bot]}),
            json!({"name": "Launch", "public": true}),
            json!({"name": "Launch", "tasks": [{"text": "Ship it", "assignee": bot}]}),
        ] {
            assert!(space_management_always_asks(&call(
                SPACE_CREATE_BOARD,
                arguments
            )));
        }
        // A member write naming somebody else's Bot asks but may last.
        let own_bot_member = call(
            SPACE_ADD_GROUP_MEMBER,
            json!({"group": group, "member": {"kind": "bot", "id": bot}}),
        );
        assert_eq!(
            space_management_risk(&own_bot_member, true, false),
            SpaceManagementRisk::Ask
        );
        assert!(!space_management_always_asks(&own_bot_member));
        // An unattended Run asks before every write.
        for (name, arguments) in [
            (SPACE_CREATE_BOT, json!({"name": "Scout"})),
            (SPACE_CREATE_GROUP, json!({"name": "Team"})),
            (
                SPACE_SUBSCRIBE_GROUP_BOT,
                json!({"group": group, "bot": bot, "subscription": "mentions"}),
            ),
            (SPACE_UPDATE_BOT, json!({"bot": bot, "name": "Pathfinder"})),
            (SPACE_CREATE_BOARD, json!({"name": "Launch"})),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "name": "Launch"}),
            ),
            (
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "canvas": {"doc": "Notes", "content": "a thought", "mode": "append"}}),
            ),
            (
                SPACE_ADD_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "bot", "id": bot}}),
            ),
        ] {
            assert_eq!(
                space_management_risk(&call(name, arguments), false, true),
                SpaceManagementRisk::Ask,
                "{name}"
            );
        }
        // Reads never ask.
        for (name, arguments) in [
            (SPACE_LIST_BOTS, json!({})),
            (SPACE_LIST_COMPUTERS, json!({})),
            (SPACE_LIST_GROUPS, json!({})),
            (SPACE_LIST_CAPABILITIES, json!({})),
            (SPACE_LIST_BOARDS, json!({})),
            (SPACE_READ_BOARD, json!({"board": board})),
        ] {
            let decoded = call(name, arguments);
            assert_eq!(
                space_management_risk(&decoded, false, false),
                SpaceManagementRisk::Allow
            );
            assert!(!space_management_always_asks(&decoded));
        }

        // A rule covers everyday organization, never a Model, thinking, or
        // instructions change, and never a boundary action.
        for (name, arguments) in [
            (SPACE_UPDATE_BOT, json!({"bot": bot, "name": "Pathfinder"})),
            (SPACE_CREATE_BOT, json!({"name": "Scout"})),
            (SPACE_CREATE_GROUP, json!({"name": "Team"})),
            (
                SPACE_ADD_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "bot", "id": bot}}),
            ),
            (SPACE_CREATE_BOARD, json!({"name": "Launch"})),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "name": "Launch"}),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "archived": true}),
            ),
            (
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "canvas": {"doc": "Notes", "content": "a thought", "mode": "append"}}),
            ),
            (
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "task": {"text": "Do it"}}),
            ),
        ] {
            assert!(
                space_management_rule_may_cover(&call(name, arguments)),
                "{name}"
            );
        }
        for (name, arguments) in [
            (SPACE_UPDATE_BOT, json!({"bot": bot, "model": Id::new()})),
            (SPACE_UPDATE_BOT, json!({"bot": bot, "thinking": "max"})),
            (
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "instructions": "Keep it short."}),
            ),
            (SPACE_DELETE_BOT, json!({"bot": bot})),
            (
                SPACE_SET_GROUP_GRANT,
                json!({"group": group, "principal": {"kind": "everyone"}, "role": "read"}),
            ),
            (
                SPACE_ADD_GROUP_MEMBER,
                json!({"group": group, "member": {"kind": "user", "id": user}}),
            ),
            (
                SPACE_CREATE_BOARD,
                json!({"name": "Launch", "users": [user]}),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({
                    "board": board,
                    "grants": [{"principal": {"kind": "user", "id": user}, "role": "post"}],
                }),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "revoke_grants": [{"kind": "everyone"}]}),
            ),
            (SPACE_DELETE_BOARD, json!({"board": board})),
        ] {
            assert!(
                !space_management_rule_may_cover(&call(name, arguments.clone())),
                "{name} {arguments}"
            );
        }
    }
}
