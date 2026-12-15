//! Space management tool schemas, calls, and approval classification.

use neha::id::Id;
use neha::record::{
    ApprovalScope, ComputerSharing, GroupBotSubscription, GroupMemberRef, GroupPrincipal,
    GroupRole, MAX_BOARD_CANVAS_BYTES, MAX_DESCRIPTION_CHARS,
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
/// Reads one readable Board's Canvas, Tasks, and recent Library items.
pub const SPACE_READ_BOARD: &str = "space_read_board";
/// Reads one Task Thread tail or one Library Page body from a readable Board.
pub const SPACE_READ_CONTEXT: &str = "space_read_context";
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
/// Changes a Group's name or discovery description.
pub const SPACE_UPDATE_GROUP: &str = "space_update_group";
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
/// Appends to or replaces a Board's Canvas, or creates a Task on one Board.
pub const SPACE_ROUTE_TO_BOARD: &str = "space_route_to_board";
/// Reports this Space's name, external origin, and supported Computer kinds.
pub const SPACE_INFO: &str = "space_info";
/// Claims a Local Computer with its pairing code, optionally naming it.
pub const SPACE_ADD_COMPUTER: &str = "space_add_computer";
/// Creates an SSH Computer from a Vault credential.
pub const SPACE_ADD_SSH_COMPUTER: &str = "space_add_ssh_computer";
/// Grants a Bot access to one of the acting User's Computers.
pub const SPACE_GRANT_COMPUTER: &str = "space_grant_computer";
/// Removes a Bot's access to one of the acting User's Computers.
pub const SPACE_UNGRANT_COMPUTER: &str = "space_ungrant_computer";
/// Moves a Bot to another Home Computer.
pub const SPACE_MOVE_BOT: &str = "space_move_bot";

/// Every Space management tool, in offer order.
///
/// A Run's declared tool list is append-only: a new tool joins the end of the
/// family, so adding one never reorders a schema the Model already read.
pub const SPACE_MANAGEMENT_NAMES: [&str; 27] = [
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
    SPACE_UPDATE_GROUP,
    SPACE_READ_CONTEXT,
    SPACE_INFO,
    SPACE_ADD_COMPUTER,
    SPACE_ADD_SSH_COMPUTER,
    SPACE_GRANT_COMPUTER,
    SPACE_UNGRANT_COMPUTER,
    SPACE_MOVE_BOT,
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
            | SPACE_READ_CONTEXT
            | SPACE_LIST_CAPABILITIES
            | SPACE_INFO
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
            Self::ReadContext(_) => SPACE_READ_CONTEXT,
            Self::ListCapabilities => SPACE_LIST_CAPABILITIES,
            Self::Info => SPACE_INFO,
            Self::CreateBot(_) => SPACE_CREATE_BOT,
            Self::UpdateBot(_) => SPACE_UPDATE_BOT,
            Self::DeleteBot { .. } => SPACE_DELETE_BOT,
            Self::CreateGroup(_) => SPACE_CREATE_GROUP,
            Self::UpdateGroup(_) => SPACE_UPDATE_GROUP,
            Self::AddGroupMember(_) => SPACE_ADD_GROUP_MEMBER,
            Self::RemoveGroupMember(_) => SPACE_REMOVE_GROUP_MEMBER,
            Self::SetGroupGrant(_) => SPACE_SET_GROUP_GRANT,
            Self::RevokeGroupGrant(_) => SPACE_REVOKE_GROUP_GRANT,
            Self::SubscribeGroupBot(_) => SPACE_SUBSCRIBE_GROUP_BOT,
            Self::CreateBoard(_) => SPACE_CREATE_BOARD,
            Self::UpdateBoard(_) => SPACE_UPDATE_BOARD,
            Self::DeleteBoard { .. } => SPACE_DELETE_BOARD,
            Self::RouteToBoard(_) => SPACE_ROUTE_TO_BOARD,
            Self::AddComputer(_) => SPACE_ADD_COMPUTER,
            Self::AddSshComputer(_) => SPACE_ADD_SSH_COMPUTER,
            Self::GrantComputer(_) => SPACE_GRANT_COMPUTER,
            Self::UngrantComputer(_) => SPACE_UNGRANT_COMPUTER,
            Self::MoveBot(_) => SPACE_MOVE_BOT,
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
                | Self::ReadContext(_)
                | Self::ListCapabilities
                | Self::Info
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
            Self::GrantComputer(arguments) | Self::UngrantComputer(arguments) => {
                vec![arguments.bot]
            }
            Self::MoveBot(arguments) => vec![arguments.bot],
            Self::ListBots
            | Self::ListComputers
            | Self::ListGroups
            | Self::ListBoards
            | Self::ReadBoard(_)
            | Self::ReadContext(_)
            | Self::ListCapabilities
            | Self::Info
            | Self::CreateBot(_)
            | Self::UpdateGroup(_)
            | Self::DeleteBoard { .. }
            | Self::AddComputer(_)
            | Self::AddSshComputer(_) => Vec::new(),
        }
    }
}

/// Returns whether a Space management call runs or asks.
///
/// A read runs. A write an attending User asked for runs when it is reversible
/// everyday organization: creating a Bot, Group, or solo Board, subscribing a
/// Group Bot, renaming or re-leveling a Bot, renaming a Group, moving a Bot of
/// the acting User in or out of a Group, archiving or renaming a Board, or
/// routing a note or Task to a Board. An unattended Run asks before every
/// write, and the boundaries a lasting answer must never cover — deletion,
/// instructions, a Group or Board Grant, a human member — ask whatever the Run
/// and the rules say.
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
        | SpaceManagementCall::UpdateGroup(_)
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
/// person is one of these. Claiming a Computer, creating an SSH Computer,
/// granting Computer access, and moving a Bot's Home Computer are boundary
/// actions too: every one of them asks the User on a card, unattended or not.
#[must_use]
pub fn space_management_always_asks(call: &SpaceManagementCall) -> bool {
    if space_management_tool_always_asks(call.name()) {
        return true;
    }
    match call {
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

/// Returns whether every invocation of one Space management tool asks once.
///
/// These tools have no routine call a lasting Allow rule could cover, so an
/// Allow rule naming one is refused and never offered as a lasting scope.
#[must_use]
pub fn space_management_tool_always_asks(name: &str) -> bool {
    matches!(
        name,
        SPACE_DELETE_BOT
            | SPACE_DELETE_BOARD
            | SPACE_SET_GROUP_GRANT
            | SPACE_REVOKE_GROUP_GRANT
            | SPACE_ADD_COMPUTER
            | SPACE_ADD_SSH_COMPUTER
            | SPACE_GRANT_COMPUTER
            | SPACE_UNGRANT_COMPUTER
            | SPACE_MOVE_BOT
    )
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
    /// Reads one readable Board's Canvas, Tasks, and recent Library items.
    ReadBoard(ReadBoardArguments),
    /// Reads one Task Thread tail or one Library Page body.
    ReadContext(ReadContextArguments),
    /// Lists the Models, Skills, and MCP servers available to this Run.
    ListCapabilities,
    /// Reports this Space's name, external origin, and supported Computers.
    Info,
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
    /// Changes a Group's name or discovery description.
    UpdateGroup(UpdateGroupArguments),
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
    /// Updates a Board's Canvas or adds a Task to one Board.
    RouteToBoard(RouteToBoardArguments),
    /// Claims a paired Local Computer.
    AddComputer(AddComputerArguments),
    /// Creates an SSH Computer from a Vault credential.
    AddSshComputer(AddSshComputerArguments),
    /// Grants a Bot access to one of the acting User's Computers.
    GrantComputer(ComputerGrantArguments),
    /// Removes a Bot's access to one of the acting User's Computers.
    UngrantComputer(ComputerGrantArguments),
    /// Moves a Bot to another Home Computer.
    MoveBot(MoveBotArguments),
}

/// The arguments of `space_add_computer`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AddComputerArguments {
    /// The 8-character pairing code the Local Computer showed.
    pub code: String,
    /// The Computer's name; absent keeps the machine's own name.
    #[serde(default)]
    pub name: Option<String>,
}

/// The arguments of `space_add_ssh_computer`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct AddSshComputerArguments {
    /// The Computer's name for its owner.
    pub name: String,
    /// The name of a Vault `ssh` entry this Run may use.
    pub credential: String,
    /// The host to dial; absent uses the Vault entry's host.
    #[serde(default)]
    pub host: Option<String>,
    /// The TCP port; absent uses the Vault entry's port, then 22.
    #[serde(default)]
    pub port: Option<u16>,
    /// The account that signs in; absent uses the Vault entry's username.
    #[serde(default)]
    pub username: Option<String>,
    /// The default remote directory; absent uses the login directory.
    #[serde(default)]
    pub workspace: Option<String>,
    /// Who may use it; absent shares it.
    #[serde(default = "shared_computer")]
    pub sharing: ComputerSharing,
    /// Whether the Space refuses every action that runs or writes there.
    #[serde(default)]
    pub read_only: bool,
}

/// Returns the default sharing of a new Computer.
fn shared_computer() -> ComputerSharing {
    ComputerSharing::Shared
}

/// The arguments of one Computer Grant write.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ComputerGrantArguments {
    /// The Computer.
    pub computer: Id,
    /// The Bot.
    pub bot: Id,
}

/// The arguments of `space_move_bot`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct MoveBotArguments {
    /// The Bot to move.
    pub bot: Id,
    /// The Computer that becomes its Home Computer.
    pub computer: Id,
}

/// The arguments of `space_create_bot`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBotArguments {
    /// The new Bot's name.
    pub name: String,
    /// A one-line description of what it does.
    #[serde(default)]
    pub description: Option<String>,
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
    /// A one-line description of what the Group is for.
    #[serde(default)]
    pub description: Option<String>,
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

/// The arguments of `space_update_group`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateGroupArguments {
    /// The Group to change.
    pub group: Id,
    /// Its new name.
    #[serde(default)]
    pub name: Option<String>,
    /// Its new one-line description.
    #[serde(default)]
    pub description: Option<String>,
    /// Whether the description goes back to none.
    #[serde(default)]
    pub clear_description: bool,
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
    /// Its new one-line description.
    #[serde(default)]
    pub description: Option<String>,
    /// Whether it goes back to having no description.
    #[serde(default)]
    pub clear_description: bool,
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
    /// Whether the answer includes the Canvas body; absent includes it, and
    /// false keeps only the Board, Task, and Library metadata.
    #[serde(default)]
    pub include_canvas: Option<bool>,
}

/// The arguments of `space_read_context`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReadContextArguments {
    /// The readable Board that owns the Thread or Page.
    pub board: Id,
    /// The Task Thread to read; exactly one of `thread` and `page` is named.
    #[serde(default)]
    pub thread: Option<Id>,
    /// The Library Page to read; exactly one of `thread` and `page` is named.
    #[serde(default)]
    pub page: Option<Id>,
    /// How many recent Thread Messages to read; defaults to 20, at most 50.
    #[serde(default)]
    pub tail: Option<u32>,
    /// Read Messages older than this cursor.
    #[serde(default)]
    pub before_seq: Option<i64>,
}

/// The arguments of `space_create_board`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBoardArguments {
    /// The Board's name.
    pub name: String,
    /// A one-line description of what the Board is for.
    #[serde(default)]
    pub description: Option<String>,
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
    /// Initial Canvas Markdown.
    #[serde(default)]
    pub canvas: Option<String>,
    /// Initial Tasks, in creation order.
    #[serde(default)]
    pub tasks: Vec<BoardTaskArguments>,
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
    /// Its new one-line description.
    #[serde(default)]
    pub description: Option<String>,
    /// Whether the description goes back to none.
    #[serde(default)]
    pub clear_description: bool,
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
    /// Canvas Markdown to append to or replace on the Board.
    #[serde(default)]
    pub canvas: Option<BoardCanvasWriteArguments>,
    /// A Task to create.
    #[serde(default)]
    pub task: Option<BoardTaskArguments>,
}

/// One Canvas write a routing call makes.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct BoardCanvasWriteArguments {
    /// The Markdown to append or to save as the Canvas.
    pub content: String,
    /// Whether the text is appended to the current Canvas or replaces it.
    #[serde(default)]
    pub mode: BoardCanvasMode,
    /// The revision the caller read; a replacement needs it.
    #[serde(default)]
    pub expected_revision: Option<u64>,
}

/// How a routing call treats the Board's Canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardCanvasMode {
    /// Save the content as the whole Canvas.
    #[default]
    Replace,
    /// Add the content after the Canvas's current Markdown.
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
    let description = || {
        json!({
            "type": "string",
            "minLength": 1,
            "maxLength": MAX_DESCRIPTION_CHARS,
            "description": "One sentence on what this is for, so peers can pick it from a list without reading inside."
        })
    };
    let clear_description = || {
        json!({
            "type": "boolean",
            "description": "Set true to remove the description; do not send description with it."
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
            description: "Create a Bot you own on your Space Computer, or on a Computer you name. Give it a one-line description of what it is for, so other Bots know when to hand work to it. The new Bot cannot manage Bots or Groups until its owner enables that capability."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": description(),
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
            description: "Change a Bot you own: its name, one-line description, Model, thinking level, or instructions. This cannot change sharing, file access, Computer, Skills, MCP servers, or management capability."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "bot": bot(),
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": description(),
                    "clear_description": clear_description(),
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
            description: "Create a Group with initial User and Bot members, and give it a one-line description of what it is for. Every User may read it when public is true."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": description(),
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
            description: "Create a Board with a one-line description of what it is for and an optional initial Canvas and Tasks. A solo Board runs unasked in an attended Chat; naming Users, Bots, claimants, or public asks once."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": description(),
                    "users": {"type": "array", "items": {"type": "string", "format": "uuid"}},
                    "bots": {"type": "array", "items": bot()},
                    "claimants": {"type": "array", "items": bot()},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "public": {"type": "boolean"},
                    "canvas": {"type": "string", "maxLength": 65536},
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
            description: "Change a Board you manage: name, one-line description, claimants, labels, Grants, or archive state. Grant changes always ask once; a name, description, or archive change runs unasked in an attended Chat."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "board": board(),
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": description(),
                    "clear_description": clear_description(),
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
            description: "Add to a Board: append to or replace the Board's Canvas, or create a Task. Use it to file a note or a piece of work from another conversation."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "board": board(),
                    "canvas": {
                        "type": "object",
                        "properties": {
                            "content": {"type": "string", "maxLength": 65536},
                            "mode": {"type": "string", "enum": ["append", "replace"]},
                            "expected_revision": {"type": "integer", "minimum": 0}
                        },
                        "required": ["content"],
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
        ToolSpec {
            name: SPACE_LIST_BOARDS.to_owned(),
            description: "List the active and archived Boards you can read: id, name, one-line description, archive state, Task counts by state with blocked, claimants, and whether each Board has a Canvas. This never reads private Chats or Memory."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_READ_BOARD.to_owned(),
            description: "Read one Board you can read: its description, its Canvas unless include_canvas is false, its Tasks, and its recent Library Pages and Files. This never reads private Chats or Memory."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "board": board(),
                    "include_canvas": {
                        "type": "boolean",
                        "description": "Set false to omit the Canvas body and keep the Board, Task, and Library metadata."
                    }
                },
                "required": ["board"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_UPDATE_GROUP.to_owned(),
            description: "Change a Group you manage: its name or one-line description. These routine metadata changes run unasked in an attended Chat."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "group": group(),
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": description(),
                    "clear_description": clear_description()
                },
                "required": ["group"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_READ_CONTEXT.to_owned(),
            description: "Read one Task Thread's recent Messages or one Library Page's body from a Board you can read. Name exactly one of thread or page. This never reads private Chats, Memory, or a Page you cannot read."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "board": board(),
                    "thread": {
                        "type": "string",
                        "description": "The Task Thread to read, when reading a Thread."
                    },
                    "page": {
                        "type": "string",
                        "description": "The Library Page to read, when reading a Page body."
                    },
                    "tail": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "description": "How many recent Thread Messages to read; defaults to 20."
                    },
                    "before_seq": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Read Thread Messages older than this Message cursor."
                    }
                },
                "required": ["board"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_INFO.to_owned(),
            description: "Report this Space's name, external origin, and which Computer types it supports. This is read-only and never exposes credentials."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_ADD_COMPUTER.to_owned(),
            description: "Claim a paired Local Computer with its 8-character pairing code, optionally naming it. This always asks once and can never be covered by a lasting allow."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "code": {"type": "string", "minLength": 1, "maxLength": 32, "description": "The pairing code the Local Computer showed."},
                    "name": {"type": "string", "minLength": 1, "maxLength": 64, "description": "The Computer's name; omit to keep the machine's own name."}
                },
                "required": ["code"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_ADD_SSH_COMPUTER.to_owned(),
            description: "Create an SSH Computer from a Vault ssh credential, pinning the host key the Space probes before asking. Omit host, port, or username to use the credential's own values. This always asks once."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 64},
                    "credential": {"type": "string", "minLength": 1, "description": "The name of a Vault ssh entry this Run may use."},
                    "host": {"type": "string", "minLength": 1, "description": "The host to dial; omit to use the Vault entry's host."},
                    "port": {"type": "integer", "minimum": 1, "maximum": 65535, "description": "The TCP port; omit to use the Vault entry's port, then 22."},
                    "username": {"type": "string", "minLength": 1, "description": "The account that signs in; omit to use the Vault entry's username."},
                    "workspace": {"type": "string", "maxLength": 4096, "description": "The default remote directory; omit to use the login directory."},
                    "sharing": {"type": "string", "enum": ["shared", "exclusive"], "description": "Who may use it; defaults to shared."},
                    "read_only": {"type": "boolean", "description": "Refuse every action that runs or writes there."}
                },
                "required": ["name", "credential"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_GRANT_COMPUTER.to_owned(),
            description: "Grant one of your Bots access to one of your Local or SSH Computers. This always asks once and can never be covered by a lasting allow."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"computer": {"type": "string", "format": "uuid"}, "bot": bot()},
                "required": ["computer", "bot"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_UNGRANT_COMPUTER.to_owned(),
            description: "Remove one of your Bots' access to one of your Computers. This always asks once and can never be covered by a lasting allow."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"computer": {"type": "string", "format": "uuid"}, "bot": bot()},
                "required": ["computer", "bot"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_MOVE_BOT.to_owned(),
            description: "Move one of your Bots to another of your Computers as its Home Computer. This always asks once and can never be covered by a lasting allow."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"bot": bot(), "computer": {"type": "string", "format": "uuid"}},
                "required": ["bot", "computer"],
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
        | SPACE_LIST_CAPABILITIES
        | SPACE_INFO => {
            parse_value::<super::EmptyArguments>(arguments)?;
            return Ok(match name {
                SPACE_LIST_BOTS => SpaceManagementCall::ListBots,
                SPACE_LIST_COMPUTERS => SpaceManagementCall::ListComputers,
                SPACE_LIST_GROUPS => SpaceManagementCall::ListGroups,
                SPACE_LIST_BOARDS => SpaceManagementCall::ListBoards,
                SPACE_LIST_CAPABILITIES => SpaceManagementCall::ListCapabilities,
                _ => SpaceManagementCall::Info,
            });
        }
        SPACE_READ_BOARD => SpaceManagementCall::ReadBoard(parse_value(arguments)?),
        SPACE_READ_CONTEXT => SpaceManagementCall::ReadContext(parse_value(arguments)?),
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
        SPACE_UPDATE_GROUP => SpaceManagementCall::UpdateGroup(parse_value(arguments)?),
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
        SPACE_ADD_COMPUTER => SpaceManagementCall::AddComputer(parse_value(arguments)?),
        SPACE_ADD_SSH_COMPUTER => SpaceManagementCall::AddSshComputer(parse_value(arguments)?),
        SPACE_GRANT_COMPUTER => SpaceManagementCall::GrantComputer(parse_value(arguments)?),
        SPACE_UNGRANT_COMPUTER => SpaceManagementCall::UngrantComputer(parse_value(arguments)?),
        SPACE_MOVE_BOT => SpaceManagementCall::MoveBot(parse_value(arguments)?),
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
        SPACE_CREATE_BOARD => require_object_items(arguments, "tasks", None),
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
    // A description is validated before the approval card and before any
    // composed step runs: a Board update may grant first and set fields later,
    // so a bad description must never leave a committed Grant behind.
    let (description, clear) = match call {
        SpaceManagementCall::CreateBot(arguments) => (arguments.description.as_deref(), false),
        SpaceManagementCall::UpdateBot(arguments) => (
            arguments.description.as_deref(),
            arguments.clear_description,
        ),
        SpaceManagementCall::CreateGroup(arguments) => (arguments.description.as_deref(), false),
        SpaceManagementCall::UpdateGroup(arguments) => (
            arguments.description.as_deref(),
            arguments.clear_description,
        ),
        SpaceManagementCall::CreateBoard(arguments) => (arguments.description.as_deref(), false),
        SpaceManagementCall::UpdateBoard(arguments) => (
            arguments.description.as_deref(),
            arguments.clear_description,
        ),
        _ => (None, false),
    };
    if description.is_some() || clear {
        neha::record::validate_description(description.map(str::trim), clear)
            .map_err(|error| error.to_string())?;
    }
    match call {
        SpaceManagementCall::CreateBot(arguments) if arguments.name.trim().is_empty() => {
            return Err("a Bot needs a name".to_owned());
        }
        SpaceManagementCall::UpdateBot(arguments)
            if arguments.name.is_none()
                && arguments.description.is_none()
                && !arguments.clear_description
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
            if arguments.canvas.as_ref().is_some_and(|content| {
                content.len() > MAX_BOARD_CANVAS_BYTES || content.contains('\0')
            }) =>
        {
            return Err("a Board Canvas holds at most 64 KiB of Markdown without NUL".to_owned());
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
                && arguments.description.is_none()
                && !arguments.clear_description
                && arguments.claimants.is_none()
                && arguments.tags.is_none()
                && arguments.grants.is_empty()
                && arguments.revoke_grants.is_empty()
                && arguments.archived.is_none() =>
        {
            return Err("a Board update needs a change".to_owned());
        }
        SpaceManagementCall::UpdateGroup(arguments)
            if arguments.name.is_none()
                && arguments.description.is_none()
                && !arguments.clear_description =>
        {
            return Err("a Group update needs a change".to_owned());
        }
        SpaceManagementCall::UpdateGroup(arguments)
            if arguments.name.as_ref().is_some_and(|name| {
                name.trim().is_empty() || name.len() > 80 || name.chars().any(char::is_control)
            }) =>
        {
            return Err("a Group name is 1 to 80 bytes without control characters".to_owned());
        }
        SpaceManagementCall::RouteToBoard(arguments)
            if arguments.canvas.is_some() == arguments.task.is_some() =>
        {
            return Err("a Board route names either Canvas content or one Task".to_owned());
        }
        SpaceManagementCall::RouteToBoard(arguments)
            if arguments.canvas.as_ref().is_some_and(|canvas| {
                canvas.content.len() > MAX_BOARD_CANVAS_BYTES || canvas.content.contains('\0')
            }) || arguments
                .task
                .as_ref()
                .is_some_and(|task| task.text.trim().is_empty()) =>
        {
            return Err(
                "a Board Canvas needs bounded Markdown without NUL, and a Task needs text"
                    .to_owned(),
            );
        }
        SpaceManagementCall::ReadContext(arguments) => {
            match (arguments.thread, arguments.page) {
                (Some(_), Some(_)) | (None, None) => {
                    return Err(
                        "space_read_context reads exactly one Thread or one Page".to_owned()
                    );
                }
                (None, Some(_)) if arguments.tail.is_some() => {
                    return Err("a Thread tail applies only to a Thread read".to_owned());
                }
                (None, Some(_)) if arguments.before_seq.is_some() => {
                    return Err("a Thread cursor applies only to a Thread read".to_owned());
                }
                _ => {}
            }
            if let Some(tail) = arguments.tail
                && !(1..=50).contains(&tail)
            {
                return Err("a Thread tail holds 1 to 50 Messages".to_owned());
            }
            if let Some(before_seq) = arguments.before_seq
                && before_seq < 1
            {
                return Err("a Thread cursor is a positive Message cursor".to_owned());
            }
        }
        SpaceManagementCall::AddComputer(arguments) => {
            if arguments.code.trim().is_empty() {
                return Err("a Local Computer pairing code is required".to_owned());
            }
            validate_computer_name(arguments.name.as_deref())?;
        }
        SpaceManagementCall::AddSshComputer(arguments) => {
            if arguments.name.trim().is_empty() {
                return Err("a Computer needs a name".to_owned());
            }
            if arguments.name.trim().chars().count() > 64 {
                return Err("a Computer name is at most 64 characters".to_owned());
            }
            neha::vault::check_name(&arguments.credential)
                .map_err(|_| "credential must name a Vault entry".to_owned())?;
            if arguments
                .host
                .as_deref()
                .is_some_and(|host| host.trim().is_empty())
            {
                return Err("host cannot be empty".to_owned());
            }
            if arguments
                .username
                .as_deref()
                .is_some_and(|username| username.trim().is_empty())
            {
                return Err("username cannot be empty".to_owned());
            }
            if arguments.port == Some(0) {
                return Err("the port must be between 1 and 65535".to_owned());
            }
        }
        _ => {}
    }
    Ok(())
}

/// Checks an optional Computer name the same way a rename does.
fn validate_computer_name(name: Option<&str>) -> Result<(), String> {
    let Some(name) = name else {
        return Ok(());
    };
    let name = name.trim();
    if name.is_empty() {
        return Err("a Computer needs a name".to_owned());
    }
    if name.chars().count() > 64 {
        return Err("a Computer name is at most 64 characters".to_owned());
    }
    Ok(())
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
        assert!(parse(SPACE_INFO, r#"{}"#).is_ok());
        assert!(
            parse(SPACE_INFO, r#"{"origin":"https://space.example.com"}"#).is_err(),
            "space_info takes no arguments"
        );
        assert!(
            parse(
                SPACE_LIST_BOTS,
                r#"{"bot":"00000000-0000-0000-0000-000000000001"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn description_fields_are_offered_and_count_as_a_change() {
        let bot = Id::new();
        let board = Id::new();
        let group = Id::new();
        let specs = space_management_specs();
        let spec = |name: &str| {
            specs
                .iter()
                .find(|spec| spec.name == name)
                .unwrap_or_else(|| panic!("{name} has a schema"))
        };
        for name in [
            SPACE_CREATE_BOT,
            SPACE_UPDATE_BOT,
            SPACE_CREATE_BOARD,
            SPACE_UPDATE_BOARD,
            SPACE_CREATE_GROUP,
            SPACE_UPDATE_GROUP,
        ] {
            let field = &spec(name).parameters["properties"]["description"];
            assert_eq!(field["type"], "string", "{name} takes a description");
            assert_eq!(field["maxLength"], MAX_DESCRIPTION_CHARS, "{name}");
            assert!(
                field["description"]
                    .as_str()
                    .is_some_and(|text| text.contains("One sentence")),
                "{name} steers the Model to write one: {}",
                spec(name).parameters
            );
            assert_eq!(
                spec(name).parameters["additionalProperties"],
                false,
                "{name} stays strict"
            );
            assert!(
                spec(name).description.contains("description"),
                "{name} names the field in its own guidance"
            );
        }
        for name in [SPACE_UPDATE_BOT, SPACE_UPDATE_BOARD, SPACE_UPDATE_GROUP] {
            assert_eq!(
                spec(name).parameters["properties"]["clear_description"]["type"],
                "boolean",
                "{name} can clear the description"
            );
        }
        assert_eq!(
            spec(SPACE_READ_BOARD).parameters["properties"]["include_canvas"]["type"],
            "boolean"
        );

        // A description alone is a change; setting and clearing it together
        // is refused before any approval can read the call.
        for (name, arguments) in [
            (
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "description": "Scout"}),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "description": "Launch"}),
            ),
            (
                SPACE_UPDATE_GROUP,
                json!({"group": group, "description": "Team"}),
            ),
            (
                SPACE_UPDATE_GROUP,
                json!({"group": group, "clear_description": true}),
            ),
        ] {
            assert!(
                space_management_call(name, &arguments).is_ok(),
                "{name} refused {arguments}"
            );
        }
        for (name, arguments) in [
            (SPACE_UPDATE_GROUP, json!({"group": group})),
            (SPACE_UPDATE_GROUP, json!({"group": group, "name": "  "})),
            (
                SPACE_UPDATE_GROUP,
                json!({"group": group, "description": "x", "clear_description": true}),
            ),
            (
                SPACE_UPDATE_BOT,
                json!({"bot": bot, "description": "x", "clear_description": true}),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "description": "x", "clear_description": true}),
            ),
        ] {
            assert!(
                space_management_call(name, &arguments).is_err(),
                "{name} accepted {arguments}"
            );
        }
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
                SPACE_UPDATE_GROUP,
                json!({"group": Id::new(), "name": "Team"})
            ))
            .is_some(),
            "renaming a managed Group may last"
        );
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
                json!({"board": board, "canvas": ["body"]}),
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
            (SPACE_INFO, json!({})),
            (SPACE_CREATE_BOT, json!({"name": "Scout"})),
            (SPACE_UPDATE_BOT, json!({"bot": bot, "name": "Pathfinder"})),
            (SPACE_DELETE_BOT, json!({"bot": bot})),
            (SPACE_CREATE_GROUP, json!({"name": "Team"})),
            (
                SPACE_UPDATE_GROUP,
                json!({"group": group, "name": "Team 2"}),
            ),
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
        // A Run's declared tool list is append-only: the Board tools and the
        // Group update follow the original family, so a schema a Model already
        // read never moves.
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
                SPACE_UPDATE_GROUP,
                SPACE_READ_CONTEXT,
                SPACE_INFO,
                SPACE_ADD_COMPUTER,
                SPACE_ADD_SSH_COMPUTER,
                SPACE_GRANT_COMPUTER,
                SPACE_UNGRANT_COMPUTER,
                SPACE_MOVE_BOT,
            ]
        );
    }

    #[test]
    fn onboarding_tools_always_ask_and_default_their_arguments() {
        let computer = Id::new();
        let bot = Id::new();
        let call = |name: &str, arguments: Value| space_management_call(name, &arguments).unwrap();
        let ssh = call(
            SPACE_ADD_SSH_COMPUTER,
            json!({"name": "Build Box", "credential": "prod-bastion"}),
        );
        let SpaceManagementCall::AddSshComputer(arguments) = &ssh else {
            panic!("the SSH create is an AddSshComputer call");
        };
        assert_eq!(arguments.host, None);
        assert_eq!(arguments.port, None);
        assert_eq!(arguments.username, None);
        assert_eq!(arguments.workspace, None);
        assert_eq!(arguments.sharing, ComputerSharing::Shared);
        assert!(!arguments.read_only);
        let explicit = call(
            SPACE_ADD_SSH_COMPUTER,
            json!({
                "name": "Build Box",
                "credential": "prod-bastion",
                "host": "build.example.com",
                "port": 2222,
                "username": "deploy",
                "workspace": "/srv/work",
                "sharing": "exclusive",
                "read_only": true,
            }),
        );
        let SpaceManagementCall::AddSshComputer(arguments) = explicit else {
            panic!("the SSH create is an AddSshComputer call");
        };
        assert_eq!(arguments.host.as_deref(), Some("build.example.com"));
        assert_eq!(arguments.port, Some(2222));
        assert_eq!(arguments.username.as_deref(), Some("deploy"));
        assert_eq!(arguments.workspace.as_deref(), Some("/srv/work"));
        assert_eq!(arguments.sharing, ComputerSharing::Exclusive);
        assert!(arguments.read_only);
        assert_eq!(
            call(SPACE_ADD_COMPUTER, json!({"code": "ABCD2345"})),
            SpaceManagementCall::AddComputer(AddComputerArguments {
                code: "ABCD2345".to_owned(),
                name: None,
            })
        );
        for (name, arguments) in [
            (SPACE_ADD_COMPUTER, json!({})),
            (SPACE_ADD_COMPUTER, json!({"code": "   "})),
            (
                SPACE_ADD_COMPUTER,
                json!({"code": "ABCD2345", "name": "  "}),
            ),
            (
                SPACE_ADD_COMPUTER,
                json!({"code": "ABCD2345", "name": "x".repeat(65)}),
            ),
            (
                SPACE_ADD_COMPUTER,
                json!({"code": "ABCD2345", "extra": true}),
            ),
            (SPACE_ADD_SSH_COMPUTER, json!({"name": "Box"})),
            (
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Box", "credential": "Bad Name"}),
            ),
            (
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": " ", "credential": "prod"}),
            ),
            (
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Box", "credential": "prod", "port": 0}),
            ),
            (
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Box", "credential": "prod", "host": " "}),
            ),
            (
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Box", "credential": "prod", "username": " "}),
            ),
            (
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Box", "credential": "prod", "sharing": "private"}),
            ),
            (
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Box", "credential": "prod", "read_only": "yes"}),
            ),
            (
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Box", "credential": "prod", "unexpected": 1}),
            ),
            (SPACE_GRANT_COMPUTER, json!({"computer": computer})),
            (SPACE_UNGRANT_COMPUTER, json!({"bot": bot})),
            (
                SPACE_GRANT_COMPUTER,
                json!({"computer": computer, "bot": bot, "extra": true}),
            ),
            (SPACE_MOVE_BOT, json!({"bot": bot})),
            (SPACE_MOVE_BOT, json!({"computer": computer})),
            (
                SPACE_MOVE_BOT,
                json!({"bot": bot, "computer": computer, "extra": true}),
            ),
        ] {
            assert!(
                space_management_call(name, &arguments).is_err(),
                "{name} accepted {arguments}"
            );
        }
        for (name, arguments) in [
            (SPACE_ADD_COMPUTER, json!({"code": "ABCD2345"})),
            (
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Box", "credential": "prod"}),
            ),
            (
                SPACE_GRANT_COMPUTER,
                json!({"computer": computer, "bot": bot}),
            ),
            (
                SPACE_UNGRANT_COMPUTER,
                json!({"computer": computer, "bot": bot}),
            ),
            (SPACE_MOVE_BOT, json!({"bot": bot, "computer": computer})),
        ] {
            let decoded = call(name, arguments);
            assert_eq!(decoded.name(), name);
            assert!(!decoded.is_read());
            assert_eq!(
                space_management_risk(&decoded, true, true),
                SpaceManagementRisk::Ask,
                "{name} asks in an attended Chat"
            );
            assert_eq!(
                space_management_risk(&decoded, false, true),
                SpaceManagementRisk::Ask,
                "{name} asks unattended"
            );
            assert!(space_management_always_asks(&decoded), "{name}");
            assert!(space_management_lasting_scope(&decoded).is_none(), "{name}");
            assert!(
                !space_management_rule_may_cover(&decoded),
                "{name} is never covered by a rule"
            );
        }
        for (name, arguments) in [
            (
                SPACE_GRANT_COMPUTER,
                json!({"computer": computer, "bot": bot}),
            ),
            (
                SPACE_UNGRANT_COMPUTER,
                json!({"computer": computer, "bot": bot}),
            ),
            (SPACE_MOVE_BOT, json!({"bot": bot, "computer": computer})),
        ] {
            assert_eq!(call(name, arguments).named_bots(), vec![bot], "{name}");
        }
        assert!(
            call(SPACE_ADD_COMPUTER, json!({"code": "ABCD2345"}))
                .named_bots()
                .is_empty()
        );
        assert!(
            call(
                SPACE_ADD_SSH_COMPUTER,
                json!({"name": "Box", "credential": "prod"})
            )
            .named_bots()
            .is_empty()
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
                SPACE_UPDATE_GROUP,
                json!({"group": group, "description": "Runs releases"}),
            ),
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
                json!({"board": board, "canvas": {"content": "a thought", "mode": "append"}}),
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
                SPACE_UPDATE_GROUP,
                json!({"group": group, "name": "Team 2"}),
            ),
            (
                SPACE_UPDATE_BOARD,
                json!({"board": board, "name": "Launch"}),
            ),
            (
                SPACE_ROUTE_TO_BOARD,
                json!({"board": board, "canvas": {"content": "a thought", "mode": "append"}}),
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
            (SPACE_INFO, json!({})),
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
                SPACE_UPDATE_GROUP,
                json!({"group": group, "name": "Team 2"}),
            ),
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
                json!({"board": board, "canvas": {"content": "a thought", "mode": "append"}}),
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

    #[test]
    fn read_context_names_exactly_one_thread_or_page() {
        let board = Id::new();
        let thread = Id::new();
        let page = Id::new();
        let parse_call = |arguments: Value| parse(SPACE_READ_CONTEXT, &arguments.to_string());
        assert!(parse_call(json!({"board": board, "thread": thread})).is_ok());
        assert!(parse_call(json!({"board": board, "page": page})).is_ok());
        assert!(
            parse_call(json!({"board": board, "thread": thread, "tail": 5})).is_ok(),
            "a Thread read carries a tail"
        );
        assert!(
            parse_call(json!({"board": board, "thread": thread, "before_seq": 7})).is_ok(),
            "a Thread read carries a cursor"
        );
        for refused in [
            json!({"board": board}),
            json!({"board": board, "thread": thread, "page": page}),
            json!({"board": board, "page": page, "tail": 5}),
            json!({"board": board, "page": page, "before_seq": 7}),
            json!({"board": board, "thread": thread, "tail": 0}),
            json!({"board": board, "thread": thread, "tail": 51}),
        ] {
            assert!(parse_call(refused.clone()).is_err(), "{refused}");
        }
        let call = space_management_call(
            SPACE_READ_CONTEXT,
            &json!({"board": board, "thread": thread}),
        )
        .unwrap();
        assert!(call.is_read());
        assert_eq!(call.name(), SPACE_READ_CONTEXT);
        assert!(call.named_bots().is_empty());
        assert!(is_space_management_read(SPACE_READ_CONTEXT));
        let spec = space_management_specs()
            .into_iter()
            .find(|spec| spec.name == SPACE_READ_CONTEXT)
            .expect("the read context tool has a schema");
        assert_eq!(spec.parameters["required"], json!(["board"]));
        for field in ["thread", "page", "tail"] {
            assert!(
                spec.parameters["properties"].get(field).is_some(),
                "{field} is offered"
            );
        }
    }

    #[test]
    fn space_info_is_a_read_that_never_asks() {
        let call = parse(SPACE_INFO, "{}").expect("space_info takes an empty object");
        assert_eq!(call, SpaceManagementCall::Info);
        assert_eq!(call.name(), SPACE_INFO);
        assert!(call.is_read());
        assert!(call.named_bots().is_empty());
        assert!(is_space_management_read(SPACE_INFO));
        assert!(!space_management_always_asks(&call));
        assert_eq!(
            space_management_risk(&call, false, false),
            SpaceManagementRisk::Allow
        );
        assert!(space_management_lasting_scope(&call).is_none());
        let spec = space_management_specs()
            .into_iter()
            .find(|spec| spec.name == SPACE_INFO)
            .expect("the space_info tool has a schema");
        assert_eq!(spec.parameters["properties"], json!({}));
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(spec.parameters.get("required"), None);
        assert!(spec.description.contains("read-only"));
    }
}
