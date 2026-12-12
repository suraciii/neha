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
pub const SPACE_MANAGEMENT_NAMES: [&str; 19] = [
    SPACE_LIST_BOTS,
    SPACE_LIST_COMPUTERS,
    SPACE_LIST_GROUPS,
    SPACE_LIST_BOARDS,
    SPACE_READ_BOARD,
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

/// Returns whether a Space management call runs or asks.
///
/// A read runs. A write an attending User asked for runs when it is reversible
/// everyday organization: creating a Bot, Group, or solo Board, subscribing a
/// Group Bot, renaming or re-leveling a Bot, moving a Bot of the acting User in
/// or out of a Group, archiving or renaming a Board, or routing a note or Task
/// to a Board. An unattended Run asks before every write, and the boundaries a
/// lasting answer must never cover — deletion, instructions, a Group or Board
/// Grant, a human member — ask whatever the Run and the rules say.
#[must_use]
pub fn space_management_risk(
    tool: &str,
    arguments: &Value,
    attended: bool,
    all_named_bots_owned: bool,
) -> SpaceManagementRisk {
    if is_space_management_read(tool) {
        return SpaceManagementRisk::Allow;
    }
    if !attended || space_management_always_asks(tool, arguments) {
        return SpaceManagementRisk::Ask;
    }
    match tool {
        SPACE_CREATE_BOT
        | SPACE_CREATE_GROUP
        | SPACE_CREATE_BOARD
        | SPACE_UPDATE_BOARD
        | SPACE_ROUTE_TO_BOARD
        | SPACE_SUBSCRIBE_GROUP_BOT => SpaceManagementRisk::Allow,
        SPACE_UPDATE_BOT => SpaceManagementRisk::Allow,
        SPACE_ADD_GROUP_MEMBER | SPACE_REMOVE_GROUP_MEMBER if all_named_bots_owned => {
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
pub fn space_management_always_asks(tool: &str, arguments: &Value) -> bool {
    match tool {
        SPACE_DELETE_BOT
        | SPACE_DELETE_BOARD
        | SPACE_SET_GROUP_GRANT
        | SPACE_REVOKE_GROUP_GRANT => true,
        SPACE_UPDATE_BOT => updates_instructions(arguments),
        SPACE_ADD_GROUP_MEMBER | SPACE_REMOVE_GROUP_MEMBER => member_is_user(arguments),
        SPACE_CREATE_BOARD => board_create_shares(arguments),
        SPACE_UPDATE_BOARD => board_update_changes_grants(arguments),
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
pub fn space_management_rule_may_cover(tool: &str, arguments: &Value) -> bool {
    if space_management_always_asks(tool, arguments) {
        return false;
    }
    if tool == SPACE_UPDATE_BOT
        && ["model", "thinking"]
            .into_iter()
            .any(|field| arguments.get(field).is_some_and(|value| !value.is_null()))
    {
        return false;
    }
    true
}

/// Returns whether a Bot update sets or clears its lasting instructions.
fn updates_instructions(arguments: &Value) -> bool {
    arguments
        .get("instructions")
        .is_some_and(|value| !value.is_null())
        || arguments.get("clear_instructions").and_then(Value::as_bool) == Some(true)
}

/// Returns whether a Group member write names a human.
fn member_is_user(arguments: &Value) -> bool {
    arguments
        .get("member")
        .and_then(|member| member.get("kind"))
        .and_then(Value::as_str)
        == Some("user")
}

/// Returns whether an argument names a non-empty list.
fn names_any(arguments: &Value, field: &str) -> bool {
    arguments
        .get(field)
        .and_then(Value::as_array)
        .is_some_and(|values| !values.is_empty())
}

/// Returns whether a Board create widens who can reach it.
///
/// A solo Board is the creator's alone. Naming Users, Bots, or claimants, or
/// making it public, writes a Grant — the same boundary a Group member write
/// is — so it asks once whatever a rule says.
fn board_create_shares(arguments: &Value) -> bool {
    names_any(arguments, "users")
        || names_any(arguments, "bots")
        || names_any(arguments, "claimants")
        || arguments.get("public").and_then(Value::as_bool) == Some(true)
}

/// Returns whether a Board update sets or revokes a Grant.
///
/// A Board's Grants are its whole permission authority, so a write that adds,
/// changes, or removes one asks once and never lasts.
fn board_update_changes_grants(arguments: &Value) -> bool {
    names_any(arguments, "grants") || names_any(arguments, "revoke_grants")
}

/// Returns the lasting scope a management Approval may offer.
///
/// Deletion, Model or thinking changes, instructions, Group or Board grants,
/// and adding or removing a human always ask once. Every other write may become
/// a tool-wide Allow rule. Read calls never ask and have no scope.
#[must_use]
pub fn space_management_lasting_scope(tool: &str, arguments: &Value) -> Option<ApprovalScope> {
    if !is_space_management(tool)
        || is_space_management_read(tool)
        || space_management_always_asks(tool, arguments)
    {
        return None;
    }
    let sensitive = tool == SPACE_UPDATE_BOT
        && (["model", "thinking", "instructions"]
            .into_iter()
            .any(|field| arguments.get(field).is_some_and(|value| !value.is_null()))
            || arguments.get("clear_instructions").and_then(Value::as_bool) == Some(true));
    if sensitive {
        return None;
    }
    Some(ApprovalScope::Tool {
        tool: tool.to_owned(),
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
            name: SPACE_LIST_BOARDS.to_owned(),
            description: "List the active and archived Boards you can read: id, name, archive state, Task counts by state with blocked, claimants, and Canvas document count. This never reads private Chats or Memory."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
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
        },
    ]
}

/// Parses one Space management call under its tool's strict schema.
pub fn parse(name: &str, arguments: &str) -> Result<SpaceManagementCall, String> {
    let call = match name {
        SPACE_LIST_BOTS
        | SPACE_LIST_COMPUTERS
        | SPACE_LIST_GROUPS
        | SPACE_LIST_BOARDS
        | SPACE_LIST_CAPABILITIES => {
            serde_json::from_str::<super::EmptyArguments>(arguments)
                .map_err(|error| error.to_string())?;
            return match name {
                SPACE_LIST_BOTS => Ok(SpaceManagementCall::ListBots),
                SPACE_LIST_COMPUTERS => Ok(SpaceManagementCall::ListComputers),
                SPACE_LIST_GROUPS => Ok(SpaceManagementCall::ListGroups),
                SPACE_LIST_BOARDS => Ok(SpaceManagementCall::ListBoards),
                _ => Ok(SpaceManagementCall::ListCapabilities),
            };
        }
        SPACE_READ_BOARD => SpaceManagementCall::ReadBoard(parse_arguments(arguments)?),
        SPACE_CREATE_BOT => SpaceManagementCall::CreateBot(parse_arguments(arguments)?),
        SPACE_UPDATE_BOT => SpaceManagementCall::UpdateBot(parse_arguments(arguments)?),
        SPACE_DELETE_BOT => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Arguments {
                bot: Id,
            }
            SpaceManagementCall::DeleteBot {
                bot: parse_arguments::<Arguments>(arguments)?.bot,
            }
        }
        SPACE_CREATE_GROUP => SpaceManagementCall::CreateGroup(parse_arguments(arguments)?),
        SPACE_ADD_GROUP_MEMBER => SpaceManagementCall::AddGroupMember(parse_arguments(arguments)?),
        SPACE_REMOVE_GROUP_MEMBER => {
            SpaceManagementCall::RemoveGroupMember(parse_arguments(arguments)?)
        }
        SPACE_SET_GROUP_GRANT => SpaceManagementCall::SetGroupGrant(parse_arguments(arguments)?),
        SPACE_REVOKE_GROUP_GRANT => {
            SpaceManagementCall::RevokeGroupGrant(parse_arguments(arguments)?)
        }
        SPACE_SUBSCRIBE_GROUP_BOT => {
            SpaceManagementCall::SubscribeGroupBot(parse_arguments(arguments)?)
        }
        SPACE_CREATE_BOARD => SpaceManagementCall::CreateBoard(parse_arguments(arguments)?),
        SPACE_UPDATE_BOARD => SpaceManagementCall::UpdateBoard(parse_arguments(arguments)?),
        SPACE_DELETE_BOARD => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Arguments {
                board: Id,
            }
            SpaceManagementCall::DeleteBoard {
                board: parse_arguments::<Arguments>(arguments)?.board,
            }
        }
        SPACE_ROUTE_TO_BOARD => SpaceManagementCall::RouteToBoard(parse_arguments(arguments)?),
        _ => return Err(format!("unknown Space management tool {name}")),
    };
    match &call {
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
    Ok(call)
}

/// Returns whether one create names the same Canvas document twice.
fn duplicates_board_document(documents: &[BoardDocumentArguments]) -> bool {
    let mut names = std::collections::HashSet::new();
    documents
        .iter()
        .any(|document| !names.insert(document.doc.trim().to_lowercase()))
}

fn parse_arguments<T: for<'de> Deserialize<'de>>(arguments: &str) -> Result<T, String> {
    serde_json::from_str(arguments).map_err(|error| error.to_string())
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
        let args = json!({"bot": Id::new(), "name": "Scout"});
        assert!(space_management_lasting_scope(SPACE_UPDATE_BOT, &args).is_some());
        assert!(space_management_lasting_scope(SPACE_DELETE_BOT, &args).is_none());
        assert!(space_management_lasting_scope(SPACE_LIST_BOTS, &json!({})).is_none());
        assert!(
            space_management_lasting_scope(
                SPACE_UPDATE_BOT,
                &json!({"bot": Id::new(), "model": Id::new()})
            )
            .is_none()
        );
        assert!(
            space_management_lasting_scope(
                SPACE_UPDATE_BOT,
                &json!({"bot": Id::new(), "thinking":"high"})
            )
            .is_none()
        );
        assert!(
            space_management_lasting_scope(
                SPACE_UPDATE_BOT,
                &json!({"bot": Id::new(), "instructions": "Keep answers short."})
            )
            .is_none(),
            "instructions always ask, even with a tool-wide Allow"
        );
        assert!(
            space_management_lasting_scope(
                SPACE_UPDATE_BOT,
                &json!({"bot": Id::new(), "clear_instructions": true})
            )
            .is_none()
        );
    }

    #[test]
    fn management_calls_parse_into_their_space_variant() {
        let bot = Id::new();
        assert!(matches!(
            super::super::parse(SPACE_CREATE_BOT, r#"{"name":"Scout"}"#).unwrap(),
            super::super::Call::Space(super::super::SpaceCall::SpaceManagement(
                SpaceManagementCall::CreateBot(_)
            ))
        ));
        assert!(matches!(
            super::super::parse(
                SPACE_UPDATE_BOT,
                &json!({"bot": bot, "name": "Pathfinder"}).to_string()
            )
            .unwrap(),
            super::super::Call::Space(super::super::SpaceCall::SpaceManagement(
                SpaceManagementCall::UpdateBot(_)
            ))
        ));
        assert!(matches!(
            super::super::parse(SPACE_LIST_BOTS, "{}").unwrap(),
            super::super::Call::Space(super::super::SpaceCall::SpaceManagement(
                SpaceManagementCall::ListBots
            ))
        ));
        assert!(is_space_management_read(SPACE_LIST_BOTS));
        assert!(!is_space_management_read(SPACE_CREATE_BOT));
    }

    #[test]
    fn board_calls_parse_into_their_space_variant() {
        let board = Id::new();
        let bot = Id::new();
        assert!(matches!(
            super::super::parse(SPACE_LIST_BOARDS, "{}").unwrap(),
            super::super::Call::Space(super::super::SpaceCall::SpaceManagement(
                SpaceManagementCall::ListBoards
            ))
        ));
        assert!(matches!(
            super::super::parse(SPACE_READ_BOARD, &json!({"board": board}).to_string()).unwrap(),
            super::super::Call::Space(super::super::SpaceCall::SpaceManagement(
                SpaceManagementCall::ReadBoard(_)
            ))
        ));
        let create = json!({
            "name": "Launch",
            "canvas": [{"doc": "Spec", "content": "# Spec"}],
            "tasks": [{"text": "Ship it", "assignee": bot, "tags": ["build"]}],
        });
        assert!(matches!(
            super::super::parse(SPACE_CREATE_BOARD, &create.to_string()).unwrap(),
            super::super::Call::Space(super::super::SpaceCall::SpaceManagement(
                SpaceManagementCall::CreateBoard(_)
            ))
        ));
        // A create names at most 16 documents, and a document is named.
        assert!(super::super::parse(SPACE_CREATE_BOARD, r#"{"name":"X","canvas":[]}"#).is_ok());
        assert!(super::super::parse(SPACE_CREATE_BOARD, r#"{"name":" "}"#).is_err());
        assert!(
            super::super::parse(
                SPACE_CREATE_BOARD,
                &json!({"name": "X", "canvas": [{"doc": " ", "content": ""}]}).to_string()
            )
            .is_err()
        );
        assert!(
            super::super::parse(
                SPACE_CREATE_BOARD,
                &json!({"name": "X", "canvas": [{"doc": "Spec", "content": "a"}, {"doc": " spec ", "content": "b"}]})
                    .to_string()
            )
            .is_err(),
            "a Canvas names each document once"
        );
        assert!(
            super::super::parse(
                SPACE_CREATE_BOARD,
                &json!({"name": "X", "tasks": [{"text": "first"}]}).to_string()
            )
            .is_ok()
        );
        assert!(
            super::super::parse(
                SPACE_CREATE_BOARD,
                &json!({"name": "X", "tasks": [{"text": "first", "needs": [board]}]}).to_string()
            )
            .is_err(),
            "an initial Task cannot need a Task that does not exist yet"
        );
        assert!(
            super::super::parse(SPACE_UPDATE_BOARD, &json!({"board": board}).to_string()).is_err(),
            "an update needs a change"
        );
        assert!(
            super::super::parse(
                SPACE_UPDATE_BOARD,
                &json!({"board": board, "name": " "}).to_string()
            )
            .is_err(),
            "a Board name is bounded"
        );
        assert!(
            super::super::parse(
                SPACE_CREATE_BOARD,
                &json!({"name": "X", "canvas": [{"doc": "Bad\u{0}Name", "content": ""}]})
                    .to_string()
            )
            .is_err(),
            "a Canvas document name has no control characters"
        );
        let route_task = json!({"board": board, "task": {"text": "Do it"}});
        assert!(matches!(
            super::super::parse(SPACE_ROUTE_TO_BOARD, &route_task.to_string()).unwrap(),
            super::super::Call::Space(super::super::SpaceCall::SpaceManagement(
                SpaceManagementCall::RouteToBoard(_)
            ))
        ));
        assert!(
            super::super::parse(
                SPACE_ROUTE_TO_BOARD,
                &json!({"board": board, "task": {"text": "x"}, "canvas": {"doc": "d", "content": "c"}})
                    .to_string()
            )
            .is_err(),
            "a route names a document or a Task, not both"
        );
        assert!(
            super::super::parse(
                SPACE_ROUTE_TO_BOARD,
                &json!({"board": board, "canvas": {"doc": " ", "content": "c"}}).to_string()
            )
            .is_err()
        );
        assert!(
            super::super::parse(
                SPACE_ROUTE_TO_BOARD,
                &json!({"board": board, "canvas": {"doc": "Notes", "content": "bad\u{0}text"}})
                    .to_string()
            )
            .is_err(),
            "Canvas Markdown has no NUL"
        );
        assert!(
            super::super::parse(SPACE_DELETE_BOARD, &json!({"board": board}).to_string()).is_ok()
        );
        assert!(super::super::parse(SPACE_DELETE_BOARD, "{}").is_err());
        assert!(is_space_management_read(SPACE_LIST_BOARDS));
        assert!(is_space_management_read(SPACE_READ_BOARD));
        assert!(!is_space_management_read(SPACE_ROUTE_TO_BOARD));
    }

    #[test]
    fn management_writes_are_classified_by_risk() {
        let bot = Id::new();
        let user = Id::new();
        let group = Id::new();
        let board = Id::new();
        let user_member = json!({"group": group, "member": {"kind": "user", "id": user}});
        let own_bot_member = json!({"group": group, "member": {"kind": "bot", "id": bot}});
        let create = json!({"name": "Scout"});
        let update_name = json!({"bot": bot, "name": "Pathfinder"});
        let update_instructions = json!({"bot": bot, "instructions": "Keep it short."});
        let update_clear = json!({"bot": bot, "clear_instructions": true});
        let grant = json!({"group": group, "principal": {"kind": "everyone"}, "role": "read"});
        let delete = json!({"bot": bot});
        let create_board = json!({"name": "Launch"});
        let create_shared_board = json!({"name": "Launch", "users": [user]});
        let update_board = json!({"board": board, "name": "Launch"});
        let archive_board = json!({"board": board, "archived": true});
        let board_grant = json!({
            "board": board,
            "grants": [{"principal": {"kind": "user", "id": user}, "role": "post"}],
        });
        let revoke_board_grant = json!({
            "board": board,
            "revoke_grants": [{"kind": "everyone"}],
        });
        let route_note = json!({
            "board": board,
            "canvas": {"doc": "Notes", "content": "a thought", "mode": "append"},
        });
        let route_task = json!({"board": board, "task": {"text": "Do it"}});
        let delete_board = json!({"board": board});

        let risk = |tool: &str, arguments: &Value, attended: bool, owned: bool| {
            space_management_risk(tool, arguments, attended, owned)
        };

        // Attended everyday organization runs; the boundaries still ask.
        for (tool, arguments) in [
            (SPACE_CREATE_BOT, &create),
            (SPACE_CREATE_GROUP, &json!({"name": "Team"})),
            (
                SPACE_SUBSCRIBE_GROUP_BOT,
                &json!({"group": group, "bot": bot, "subscription": "new_threads"}),
            ),
            (SPACE_UPDATE_BOT, &update_name),
            (SPACE_UPDATE_BOT, &json!({"bot": bot, "model": Id::new()})),
            (SPACE_UPDATE_BOT, &json!({"bot": bot, "thinking": "high"})),
            (SPACE_ADD_GROUP_MEMBER, &own_bot_member),
            (SPACE_REMOVE_GROUP_MEMBER, &own_bot_member),
            (SPACE_CREATE_BOARD, &create_board),
            (SPACE_UPDATE_BOARD, &update_board),
            (SPACE_UPDATE_BOARD, &archive_board),
            (SPACE_ROUTE_TO_BOARD, &route_note),
            (SPACE_ROUTE_TO_BOARD, &route_task),
        ] {
            assert_eq!(
                risk(tool, arguments, true, true),
                SpaceManagementRisk::Allow,
                "{tool} {arguments}"
            );
        }
        for (tool, arguments) in [
            (SPACE_UPDATE_BOT, &update_instructions),
            (SPACE_UPDATE_BOT, &update_clear),
            (SPACE_ADD_GROUP_MEMBER, &user_member),
            (SPACE_REMOVE_GROUP_MEMBER, &user_member),
            (SPACE_SET_GROUP_GRANT, &grant),
            (SPACE_REVOKE_GROUP_GRANT, &grant),
            (SPACE_DELETE_BOT, &delete),
            (SPACE_CREATE_BOARD, &create_shared_board),
            (SPACE_UPDATE_BOARD, &board_grant),
            (SPACE_UPDATE_BOARD, &revoke_board_grant),
            (SPACE_DELETE_BOARD, &delete_board),
        ] {
            assert_eq!(
                risk(tool, arguments, true, true),
                SpaceManagementRisk::Ask,
                "{tool} {arguments}"
            );
            assert!(
                space_management_always_asks(tool, arguments),
                "{tool} is a boundary a rule never covers"
            );
            assert!(
                space_management_lasting_scope(tool, arguments).is_none(),
                "{tool} offers no Always allow"
            );
        }
        // A Board create that names any Bot, claimant, or public shares it.
        for arguments in [
            json!({"name": "Launch", "bots": [bot]}),
            json!({"name": "Launch", "claimants": [bot]}),
            json!({"name": "Launch", "public": true}),
        ] {
            assert!(space_management_always_asks(SPACE_CREATE_BOARD, &arguments));
        }
        // A member write naming somebody else's Bot asks but may last.
        assert_eq!(
            risk(SPACE_ADD_GROUP_MEMBER, &own_bot_member, true, false),
            SpaceManagementRisk::Ask
        );
        assert!(!space_management_always_asks(
            SPACE_ADD_GROUP_MEMBER,
            &own_bot_member
        ));
        // An unattended Run asks before every write.
        for (tool, arguments) in [
            (SPACE_CREATE_BOT, &create),
            (SPACE_CREATE_GROUP, &json!({"name": "Team"})),
            (
                SPACE_SUBSCRIBE_GROUP_BOT,
                &json!({"group": group, "bot": bot, "subscription": "mentions"}),
            ),
            (SPACE_UPDATE_BOT, &update_name),
            (SPACE_CREATE_BOARD, &create_board),
            (SPACE_UPDATE_BOARD, &update_board),
            (SPACE_ROUTE_TO_BOARD, &route_note),
            (SPACE_ADD_GROUP_MEMBER, &own_bot_member),
        ] {
            assert_eq!(
                risk(tool, arguments, false, true),
                SpaceManagementRisk::Ask,
                "{tool}"
            );
        }
        // Reads never ask.
        for tool in [
            SPACE_LIST_BOTS,
            SPACE_LIST_COMPUTERS,
            SPACE_LIST_GROUPS,
            SPACE_LIST_BOARDS,
            SPACE_READ_BOARD,
            SPACE_LIST_CAPABILITIES,
        ] {
            assert_eq!(
                risk(tool, &json!({"board": board}), false, false),
                SpaceManagementRisk::Allow
            );
            assert!(!space_management_always_asks(
                tool,
                &json!({"board": board})
            ));
        }

        // A rule covers everyday organization, never a Model, thinking, or
        // instructions change, and never a boundary action.
        for (tool, arguments) in [
            (SPACE_UPDATE_BOT, &update_name),
            (SPACE_CREATE_BOT, &create),
            (SPACE_ADD_GROUP_MEMBER, &own_bot_member),
            (SPACE_CREATE_BOARD, &create_board),
            (SPACE_UPDATE_BOARD, &update_board),
            (SPACE_UPDATE_BOARD, &archive_board),
            (SPACE_ROUTE_TO_BOARD, &route_note),
            (SPACE_ROUTE_TO_BOARD, &route_task),
        ] {
            assert!(space_management_rule_may_cover(tool, arguments), "{tool}");
        }
        for (tool, arguments) in [
            (SPACE_UPDATE_BOT, &json!({"bot": bot, "model": Id::new()})),
            (SPACE_UPDATE_BOT, &json!({"bot": bot, "thinking": "max"})),
            (SPACE_UPDATE_BOT, &update_instructions),
            (SPACE_DELETE_BOT, &delete),
            (SPACE_SET_GROUP_GRANT, &grant),
            (SPACE_ADD_GROUP_MEMBER, &user_member),
            (SPACE_CREATE_BOARD, &create_shared_board),
            (SPACE_UPDATE_BOARD, &board_grant),
            (SPACE_UPDATE_BOARD, &revoke_board_grant),
            (SPACE_DELETE_BOARD, &delete_board),
        ] {
            assert!(
                !space_management_rule_may_cover(tool, arguments),
                "{tool} {arguments}"
            );
        }
    }
}
