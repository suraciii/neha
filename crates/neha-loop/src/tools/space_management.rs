//! Space management tool schemas, calls, and approval classification.

use neha::id::Id;
use neha::record::{
    ApprovalScope, ComputerSharing, GroupBotSubscription, GroupMemberRef, GroupPrincipal,
    GroupRole, MAX_BOARD_CANVAS_BYTES, MAX_DESCRIPTION_CHARS, MAX_GROUP_CANVAS_BYTES, TaskState,
};
use neha::surface::{BotComputer, ThinkingLevel};
use serde::Deserialize;
use serde_json::{Value, json};

use super::ToolSpec;
use super::task::{
    check_draft_or_ready, normalize_task_title, task_backlog_state_schema, task_title_schema,
};

pub use neha::tool::{SPACE_ADD_GROUP_MEMBER, SPACE_READ_CONTEXT};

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
/// Lists the Models, Skills, MCP servers, installed Plugins, and uninstalled
/// official Plugins available to this Run.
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
/// Summarizes what waits for the acting User and their recent Task outcomes.
pub const SPACE_ATTENTION_SUMMARY: &str = "space_attention_summary";
/// Lists the active members of the Space without any contact details.
pub const SPACE_LIST_MEMBERS: &str = "space_list_members";
/// Creates a restricted Space invitation link and shows it as a Card.
pub const SPACE_CREATE_INVITATION: &str = "space_create_invitation";
/// Updates the acting User's own Local Computer to this Space's version.
pub const SPACE_UPDATE_COMPUTER: &str = "space_update_computer";
/// Installs a remote Streamable HTTP MCP server from its URL for a Bot.
pub const SPACE_INSTALL_MCP_URL: &str = "space_install_mcp_url";

/// Every Space management tool, in offer order.
///
/// A Run's declared tool list is append-only: a new tool joins the end of the
/// family, so adding one never reorders a schema the Model already read.
pub const SPACE_MANAGEMENT_NAMES: [&str; 32] = [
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
    SPACE_ATTENTION_SUMMARY,
    SPACE_LIST_MEMBERS,
    SPACE_CREATE_INVITATION,
    SPACE_UPDATE_COMPUTER,
    SPACE_INSTALL_MCP_URL,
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
            | SPACE_ATTENTION_SUMMARY
            | SPACE_LIST_MEMBERS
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
            Self::AttentionSummary => SPACE_ATTENTION_SUMMARY,
            Self::ListMembers => SPACE_LIST_MEMBERS,
            Self::CreateInvitation(_) => SPACE_CREATE_INVITATION,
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
            Self::UpdateComputer(_) => SPACE_UPDATE_COMPUTER,
            Self::InstallMcpUrl(_) => SPACE_INSTALL_MCP_URL,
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
                | Self::AttentionSummary
                | Self::ListMembers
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
            Self::InstallMcpUrl(arguments) => arguments.bot.into_iter().collect(),
            Self::ListBots
            | Self::ListComputers
            | Self::ListGroups
            | Self::ListBoards
            | Self::ReadBoard(_)
            | Self::ReadContext(_)
            | Self::ListCapabilities
            | Self::Info
            | Self::AttentionSummary
            | Self::ListMembers
            | Self::CreateInvitation(_)
            | Self::CreateBot(_)
            | Self::UpdateGroup(_)
            | Self::DeleteBoard { .. }
            | Self::AddComputer(_)
            | Self::AddSshComputer(_)
            | Self::UpdateComputer(_) => Vec::new(),
        }
    }
}

/// The contextual facts a Space management approval boundary reads.
///
/// The decoded call alone does not say whether a new Bot or a binding lands on
/// the owner's own machine that will ask before it runs anything, or whether
/// the Run is a clean conversation a person is watching. Callers derive these
/// facts from the Space state; the approval functions below are the one place
/// that turns them into a boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpaceManagementApproval {
    /// Whether the Run has its Acting User present.
    pub attended: bool,
    /// Whether the call runs in a private Chat rather than a Group or Board.
    pub private_chat: bool,
    /// Whether the Run read content from outside the Space's own machines.
    pub external_taint: bool,
    /// Whether every Bot the call names belongs to the acting User.
    pub all_named_bots_owned: bool,
    /// Whether the Computer the call names belongs to the acting User; true
    /// when the call names no Computer.
    pub all_named_computers_owned: bool,
    /// Whether the target Computer runs its owner's Bots without asking: an
    /// owned Local Computer whose execution policy is Allow.
    pub target_executes_without_asking: bool,
    /// Whether the target Local Computer is set to update automatically.
    pub target_updates_automatically: bool,
    /// Whether this call sets the initial instructions of a Bot the Run
    /// created, which still has none.
    pub new_bot_initial_instructions: bool,
    /// Whether creating or updating a Bot with Plugins or Skills asks for one
    /// confirmation card that no lasting Allow rule can cover.
    ///
    /// The caller derives this from the Space state: a new Bot that only binds
    /// already-installed, enabled, no-script, no-MCP components in a clean
    /// attended private Chat is not a capability change; installing an official
    /// Plugin, enabling a component with an MCP server or script, changing
    /// capabilities outside that Chat, and every update that changes
    /// capabilities are.
    pub capability_change_requires_confirmation: bool,
}

impl SpaceManagementApproval {
    /// Returns the facts of a clean, attended private Chat whose named Bots and
    /// Computers all belong to the acting User.
    #[must_use]
    pub fn clean_private() -> Self {
        Self {
            attended: true,
            private_chat: true,
            all_named_bots_owned: true,
            all_named_computers_owned: true,
            ..Self::default()
        }
    }

    /// Returns whether the Run is attended, in a private Chat, and externally
    /// clean.
    #[must_use]
    pub fn clean_attended_private_chat(&self) -> bool {
        self.attended && self.private_chat && !self.external_taint
    }
}

/// Returns whether binding a Bot to a Computer takes the owner's clean
/// private-Chat shortcut: both objects belong to the acting User and the
/// target will still ask before it runs anything.
fn binding_shortcut(approval: SpaceManagementApproval) -> bool {
    approval.clean_attended_private_chat()
        && approval.all_named_bots_owned
        && approval.all_named_computers_owned
        && !approval.target_executes_without_asking
}

/// Returns whether updating a Local Computer takes its owner's standing
/// consent: the owner is watching a private Chat of their own, the Run read
/// nothing from outside, the Computer is theirs, and it is set to update
/// automatically. Nothing else lets a Computer be updated without a card: an
/// unattended Run, external content, a shared container, or someone else's
/// machine asks even when the policy says Auto.
fn update_shortcut(approval: SpaceManagementApproval) -> bool {
    approval.clean_attended_private_chat()
        && approval.all_named_computers_owned
        && approval.target_updates_automatically
}

/// Returns whether a call is a lasting boundary by its own arguments alone.
///
/// This ignores the clean private-Chat shortcut a Grant, Move, or new Bot's
/// initial instructions may take: those come from [`SpaceManagementApproval`].
fn boundary_call_always_asks(call: &SpaceManagementCall) -> bool {
    if space_management_tool_always_asks(call.name()) {
        return true;
    }
    match call {
        SpaceManagementCall::UpdateBot(arguments) => {
            arguments.instructions.is_some()
                || arguments.clear_instructions
                || update_changes_capabilities(arguments)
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
/// In a clean, attended private Chat the acting User's own Bot may be bound to
/// their own Computer without a card when that target will ask before it runs
/// anything. A new Bot or binding that lands on an Allow Local Computer asks
/// once, so creating a Bot never silently gives it unattended execution.
/// Creating a Bot with initial instructions takes that shortcut only in the
/// same clean private Chat; outside it those instructions are a hard boundary.
///
/// The call is the decoded one the write will run, so a representation the
/// parser refuses can never be classified as a different action here.
#[must_use]
pub fn space_management_risk(
    call: &SpaceManagementCall,
    approval: SpaceManagementApproval,
) -> SpaceManagementRisk {
    if call.is_read() {
        return SpaceManagementRisk::Allow;
    }
    if !approval.attended || space_management_always_asks(call, approval) {
        return SpaceManagementRisk::Ask;
    }
    match call {
        SpaceManagementCall::CreateBot(_) => {
            if !approval.all_named_computers_owned || approval.target_executes_without_asking {
                SpaceManagementRisk::Ask
            } else {
                SpaceManagementRisk::Allow
            }
        }
        SpaceManagementCall::UpdateBot(_)
        | SpaceManagementCall::UpdateGroup(_)
        | SpaceManagementCall::CreateBoard(_)
        | SpaceManagementCall::UpdateBoard(_)
        | SpaceManagementCall::RouteToBoard(_)
        | SpaceManagementCall::SubscribeGroupBot(_) => SpaceManagementRisk::Allow,
        SpaceManagementCall::CreateGroup(_) if approval.all_named_bots_owned => {
            SpaceManagementRisk::Allow
        }
        SpaceManagementCall::UpdateComputer(_) => SpaceManagementRisk::Allow,
        SpaceManagementCall::GrantComputer(_) | SpaceManagementCall::MoveBot(_)
            if binding_shortcut(approval) =>
        {
            SpaceManagementRisk::Allow
        }
        SpaceManagementCall::AddGroupMember(_) | SpaceManagementCall::RemoveGroupMember(_)
            if approval.all_named_bots_owned =>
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
/// and removing a Bot's access to a Computer are boundary actions too: every
/// one of them asks the User on a card, unattended or not.
///
/// In a clean, attended private Chat a few boundaries take their scope from
/// [`SpaceManagementApproval`]: granting or moving the acting User's own Bot
/// onto their own Computer that will ask before it runs anything is routine,
/// while a target set to Allow keeps its one non-persistable confirmation
/// card; and a newly created Bot's first instructions are its initial setting,
/// just like the CreateBot call's `instructions`, so they run without a card
/// only in that Chat and only onto an owned Computer that will still ask.
/// Outside that Chat, creating a Bot with initial instructions is a hard
/// boundary. Creating any Bot onto a Computer that already runs the owner's
/// Bots directly, or that belongs to someone else, keeps its one confirmation
/// card whatever the context. Everything else keeps the card whatever the
/// context says.
#[must_use]
pub fn space_management_always_asks(
    call: &SpaceManagementCall,
    approval: SpaceManagementApproval,
) -> bool {
    match call {
        SpaceManagementCall::UpdateComputer(_) => return !update_shortcut(approval),
        SpaceManagementCall::GrantComputer(_) | SpaceManagementCall::MoveBot(_) => {
            return !binding_shortcut(approval);
        }
        SpaceManagementCall::CreateBot(arguments) => {
            return approval.capability_change_requires_confirmation
                || approval.target_executes_without_asking
                || !approval.all_named_computers_owned
                || (arguments.instructions.is_some() && !approval.clean_attended_private_chat());
        }
        SpaceManagementCall::UpdateBot(arguments) => {
            if approval.capability_change_requires_confirmation
                || update_changes_capabilities(arguments)
            {
                return true;
            }
            let instruction_change =
                arguments.instructions.is_some() || arguments.clear_instructions;
            let initial = approval.new_bot_initial_instructions
                && arguments.instructions.is_some()
                && !arguments.clear_instructions;
            if instruction_change {
                return !(approval.clean_attended_private_chat() && initial);
            }
        }
        _ => {}
    }
    boundary_call_always_asks(call)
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
            | SPACE_UNGRANT_COMPUTER
            | SPACE_CREATE_INVITATION
            | SPACE_INSTALL_MCP_URL
    )
}

/// Returns whether an Allow rule may ever cover a Space management tool.
///
/// These tools have no routine call a lasting Allow rule may answer: a
/// boundary tool asks on its own, and binding a Bot to a Computer is never
/// covered by a rule even on the clean private-Chat path that needs no card.
/// An Ask rule naming one still tightens the action.
#[must_use]
pub fn space_management_tool_never_covered(name: &str) -> bool {
    space_management_tool_always_asks(name)
        || matches!(
            name,
            SPACE_GRANT_COMPUTER | SPACE_MOVE_BOT | SPACE_UPDATE_COMPUTER
        )
}

/// Returns whether an Allow rule may cover a Space management write.
///
/// A boundary action never takes its answer from a rule, and a Bot update of
/// the Model or thinking level always asks even when other updates could last:
/// an Always allow given for a rename must not let an unattended Run swap in a
/// more expensive Model. Binding a Bot to a Computer is never covered by a
/// rule, even on the clean private-Chat path that needs no card, so a rule can
/// never silently put a Bot on an Allow Computer. A Bot's instructions are
/// never covered either, including a new Bot's initial setting. A tool-wide
/// rule for a Board write covers only its routine invocations: a create or
/// update that changes a Grant always asks. An Ask rule still applies to every
/// write, because it only tightens.
#[must_use]
pub fn space_management_rule_may_cover(
    call: &SpaceManagementCall,
    approval: SpaceManagementApproval,
) -> bool {
    if space_management_always_asks(call, approval) {
        return false;
    }
    match call {
        SpaceManagementCall::CreateBot(arguments)
            if arguments.instructions.is_some() || create_changes_capabilities(arguments) =>
        {
            false
        }
        SpaceManagementCall::UpdateBot(arguments)
            if arguments.model.is_some()
                || arguments.thinking.is_some()
                || arguments.instructions.is_some()
                || arguments.clear_instructions
                || update_changes_capabilities(arguments) =>
        {
            false
        }
        SpaceManagementCall::GrantComputer(_)
        | SpaceManagementCall::UngrantComputer(_)
        | SpaceManagementCall::MoveBot(_)
        | SpaceManagementCall::UpdateComputer(_) => false,
        _ => true,
    }
}

/// Returns whether a call's lasting answer changes a Computer's policy rather
/// than writing an Allow rule.
///
/// Such an answer is offered on an attended, untainted card even though the
/// call is a boundary no rule may cover: the owner's "update this Computer
/// automatically from now on" is the one standing consent the card exists
/// to collect.
#[must_use]
pub fn space_management_lasting_policy(call: &SpaceManagementCall) -> bool {
    matches!(call, SpaceManagementCall::UpdateComputer(_))
}

/// Returns the lasting scope a management Approval may offer.
///
/// Deletion, Model or thinking changes, instructions, Group or Board grants,
/// adding or removing a human, and granting, moving, or removing a Computer
/// binding always ask once or offer only a one-shot card. Every other write
/// may become a tool-wide Allow rule. Creating a Bot with initial instructions
/// offers no lasting answer either, so the card that previews those
/// instructions cannot become standing consent. Read calls never ask and have
/// no scope.
#[must_use]
pub fn space_management_lasting_scope(call: &SpaceManagementCall) -> Option<ApprovalScope> {
    if let SpaceManagementCall::UpdateComputer(arguments) = call {
        return Some(ApprovalScope::ComputerUpdate {
            computer: arguments.computer,
        });
    }
    if call.is_read() || boundary_call_always_asks(call) {
        return None;
    }
    if let SpaceManagementCall::CreateBot(arguments) = call
        && (arguments.instructions.is_some() || create_changes_capabilities(arguments))
    {
        return None;
    }
    if matches!(
        call,
        SpaceManagementCall::GrantComputer(_) | SpaceManagementCall::MoveBot(_)
    ) {
        return None;
    }
    if let SpaceManagementCall::UpdateBot(arguments) = call
        && (arguments.model.is_some()
            || arguments.thinking.is_some()
            || arguments.instructions.is_some()
            || arguments.clear_instructions
            || update_changes_capabilities(arguments))
    {
        return None;
    }
    Some(ApprovalScope::Tool {
        tool: call.name().to_owned(),
    })
}

/// Returns whether a Bot create asks for any Plugin or Skill change.
fn create_changes_capabilities(arguments: &CreateBotArguments) -> bool {
    !arguments.plugins.is_empty() || !arguments.skills.is_empty()
}

/// Returns whether a Bot update asks for any Plugin or Skill change.
fn update_changes_capabilities(arguments: &UpdateBotArguments) -> bool {
    !arguments.enable_plugins.is_empty()
        || !arguments.disable_plugins.is_empty()
        || !arguments.enable_skills.is_empty()
        || !arguments.disable_skills.is_empty()
}

/// The most names one capability list accepts.
pub const MAX_CAPABILITY_NAMES: usize = 20;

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
    /// Lists the Models, Skills, MCP servers, installed Plugins, and uninstalled
    /// official Plugins available to this Run.
    ListCapabilities,
    /// Reports this Space's name, external origin, and supported Computers.
    Info,
    /// Summarizes the acting User's waiting requests and recent Task outcomes.
    AttentionSummary,
    /// Lists the active members of the Space without contact details.
    ListMembers,
    /// Creates a restricted Space invitation link and shows it as a Card.
    CreateInvitation(CreateInvitationArguments),
    /// Creates a Bot with management off and optional Plugins and Skills.
    CreateBot(CreateBotArguments),
    /// Changes a Bot's fields, or enables or disables its Plugins and Skills.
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
    /// Updates the acting User's own Local Computer.
    UpdateComputer(UpdateComputerArguments),
    /// Installs a remote Streamable HTTP MCP server from its URL for a Bot.
    InstallMcpUrl(InstallMcpUrlArgs),
}

/// The arguments of `space_install_mcp_url`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct InstallMcpUrlArgs {
    /// The remote Streamable HTTP MCP server URL.
    pub url: String,
    /// An optional Plugin slug override when the discovered name collides or
    /// needs clarifying.
    #[serde(default)]
    pub name: Option<String>,
    /// The owned Bot to enable the Plugin for; absent uses this Primary Bot.
    #[serde(default)]
    pub bot: Option<Id>,
}

/// The arguments of `space_update_computer`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateComputerArguments {
    /// The Local Computer to update. It takes no version or download URL:
    /// the Computer always moves to the version this Space runs.
    pub computer: Id,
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

/// The arguments of `space_create_invitation`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateInvitationArguments {
    /// The kind of container the invitation lands its recipient in.
    #[serde(default)]
    pub landing_kind: Option<String>,
    /// The Board or Group the invitation lands its recipient in together with `landing_kind`.
    #[serde(default)]
    pub landing_id: Option<Id>,
    /// The optional note naming the invitation's intended recipient.
    #[serde(default)]
    pub label: Option<String>,
    /// How many Accounts the invitation may admit; omitted means one, at most ten.
    #[serde(default)]
    pub max_uses: Option<u32>,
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
    /// Lasting instructions for the new Bot; absent creates one with none.
    #[serde(default)]
    pub instructions: Option<String>,
    /// The Model it uses; absent uses the Space default.
    #[serde(default)]
    pub model: Option<Id>,
    /// Its thinking level; absent uses the Space default.
    #[serde(default)]
    pub thinking: Option<ThinkingLevel>,
    /// The Computer to start on; absent uses the owner's Space Computer.
    #[serde(default)]
    pub computer: Option<BotComputer>,
    /// Installed Plugins, by name or identifier, to enable for the new Bot;
    /// an Admin may name an uninstalled official built-in Plugin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
    /// Skills available to the acting User, by name or identifier, to enable
    /// for the new Bot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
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
    /// Optional initial Markdown Canvas content for the Group.
    #[serde(default)]
    pub canvas: Option<String>,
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
    /// True to archive the Group, false to restore it.
    #[serde(default)]
    pub archived: Option<bool>,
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
    /// Installed Plugins, by name or identifier, to enable for the Bot; an
    /// Admin may name an uninstalled official built-in Plugin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enable_plugins: Vec<String>,
    /// Plugins to stop enabling for the Bot; the Space keeps each package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disable_plugins: Vec<String>,
    /// Skills to enable for the Bot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enable_skills: Vec<String>,
    /// Skills to disable for the Bot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disable_skills: Vec<String>,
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

/// One Task for a Board or Group.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct BoardTaskArguments {
    /// Optional concise readable Task title.
    #[serde(default)]
    pub title: Option<String>,
    /// The Task's first Message.
    pub text: String,
    /// Initial backlog state (`draft` or `ready`), defaulting to `ready`.
    #[serde(default)]
    pub state: Option<TaskState>,
    /// When `state == draft`, queue an immediate alignment Run on the new Thread.
    #[serde(default)]
    pub start_run: bool,
    /// A Board or Group Bot that works it; absent leaves it to Board claimants.
    #[serde(default)]
    pub assignee: Option<Id>,
    /// The labels the Board matches.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Tasks that must complete first.
    #[serde(default)]
    pub needs: Vec<Id>,
    /// Optional File ids from the current Conversation to attach to the Task's root Message.
    #[serde(default)]
    pub file_ids: Vec<Id>,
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
    let name_list = |description: &str| {
        json!({
            "type": "array",
            "maxItems": MAX_CAPABILITY_NAMES,
            "items": {"type": "string", "minLength": 1},
            "description": description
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
            description: "List the Groups you may read: id, name, description, archive state, members, Bot subscriptions, Task counts by state, and whether each Group has a Canvas. This never reads Group Messages or Canvas bodies."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },


        ToolSpec {
            name: SPACE_LIST_CAPABILITIES.to_owned(),
            description: "List the Models, Skills, and MCP servers available to this Run, installed Plugins (with their Skills, MCP servers, and connection state), and uninstalled official Plugins the User can install."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_CREATE_BOT.to_owned(),
            description: "Create a Bot you own on a Computer you name, with its name, one-line description, instructions, and optional Plugins and Skills in one call. An Admin naming an uninstalled official Plugin installs and binds it after one card. Call space_list_capabilities first. Primary Bot only."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": description(),
                    "instructions": {"type": "string", "maxLength": 4096},
                    "model": model(),
                    "thinking": {"type": "string", "enum": ["off", "minimal", "low", "medium", "high", "max"]},
                    "computer": {
                        "description": "local, hosted, or the id of a Computer you own; absent uses your Space Computer.",
                        "oneOf": [
                            {"const": "local"},
                            {"const": "hosted"},
                            {"type": "string", "format": "uuid"}
                        ]
                    },
                    "plugins": name_list("Installed Plugin names or ids to enable for the new Bot; an Admin may name an uninstalled official built-in Plugin to install and enable it in this approved call."),
                    "skills": name_list("Skill names or ids to enable for the new Bot.")
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_UPDATE_BOT.to_owned(),
            description: "Change a Bot you own: name, description, Model, thinking, instructions, or its Plugins and Skills. Plugin or Skill changes always ask once and never become a lasting allow; an Admin can install an uninstalled official Plugin in that card. Cannot change sharing, file access, or Computer."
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
                    "clear_instructions": {"type": "boolean"},
                    "enable_plugins": name_list("Installed Plugin names or ids to enable for this Bot; an Admin may name an uninstalled official built-in Plugin to install and enable it in this approved call."),
                    "disable_plugins": name_list("Plugin names or ids to stop enabling for this Bot; the Space keeps each package installed and enabled."),
                    "enable_skills": name_list("Skill names or ids to enable for this Bot."),
                    "disable_skills": name_list("Skill names or ids to disable for this Bot.")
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
            description: "Create a Group with initial User/Bot members, optional description, and optional initial Canvas. Every User may read it when public is true."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": description(),
                    "users": {"type": "array", "items": {"type": "string", "format": "uuid"}},
                    "bots": {"type": "array", "items": bot()},
                    "public": {"type": "boolean"},
                    "canvas": {"type": "string", "maxLength": MAX_GROUP_CANVAS_BYTES}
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
                                "title": task_title_schema(),
                                "text": {"type": "string", "minLength": 1},
                                "state": task_backlog_state_schema(),
                                "start_run": {"type": "boolean"},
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
            description: "Add to a Board or Group: append/replace its Canvas, or create a Task (optional title, state=\"draft\"/\"ready\", start_run). Creating a Task from Chat posts a clickable Task Card back."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "board": {
                        "type": "string",
                        "format": "uuid",
                        "description": "The target Board or Group identifier."
                    },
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
                            "title": task_title_schema(),
                            "text": {"type": "string", "minLength": 1},
                            "state": task_backlog_state_schema(),
                            "start_run": {
                                "type": "boolean",
                                "description": "When state=\"draft\", queue an immediate alignment Run on the new Thread without claiming."
                            },
                            "assignee": bot(),
                            "tags": {"type": "array", "items": {"type": "string"}},
                            "needs": {"type": "array", "items": {"type": "string", "format": "uuid"}},
                            "file_ids": {
                                "type": "array",
                                "maxItems": neha::record::MAX_MESSAGE_FILES,
                                "items": {"type": "string", "format": "uuid"},
                                "description": "Optional File ids from this Chat to attach to the new Task's root Message."
                            }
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
            description: "Read one Board or Group you can read: its description, its Canvas unless include_canvas is false, its Tasks, and its recent Library Pages and Files. This never reads private Chats or Memory."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "board": {
                        "type": "string",
                        "format": "uuid",
                        "description": "The readable Board or Group identifier."
                    },
                    "include_canvas": {
                        "type": "boolean",
                        "description": "Set false to omit the Canvas body and keep the Board/Group, Task, and Library metadata."
                    }
                },
                "required": ["board"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_UPDATE_GROUP.to_owned(),
            description: "Change a Group you manage: its name, one-line description, or archive state. These routine changes run unasked in an attended Chat."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "group": group(),
                    "name": {"type": "string", "minLength": 1, "maxLength": 80},
                    "description": description(),
                    "clear_description": clear_description(),
                    "archived": {"type": "boolean"}
                },
                "required": ["group"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_READ_CONTEXT.to_owned(),
            description: "Read one Thread's recent Messages or one Library Page's body from a Board or Group you can read. Name exactly one of thread or page. This never reads private Chats, Memory, or a Page you cannot read."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "board": {
                        "type": "string",
                        "format": "uuid",
                        "description": "The readable Board or Group identifier."
                    },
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
            description: "Grant one of your Bots access to one of your Local or SSH Computers. Usually asks once and never becomes a lasting allow; binding your own Bot to your own Computer that still asks before running needs no card in a clean attended 1:1 Chat."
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
            description: "Move one of your Bots to another of your Computers as its Home Computer. Usually asks once and never becomes a lasting allow; moving your own Bot to your own Computer that still asks before running needs no card in a clean attended 1:1 Chat."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"bot": bot(), "computer": {"type": "string", "format": "uuid"}},
                "required": ["bot", "computer"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_ATTENTION_SUMMARY.to_owned(),
            description: "Summarize waiting requests (Approvals, Questions, credentials, Control), idle/failed in-progress Tasks (no active Run or background process, oldest first), and recent Task outcomes. Read-only; never exposes another User's work or Vault values."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_LIST_MEMBERS.to_owned(),
            description: "List the active members of this Space with their id, display name, and role. Read-only; this never exposes emails, usernames, passwords, devices, or operator details."
                .to_owned(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolSpec {
            name: SPACE_CREATE_INVITATION.to_owned(),
            description: "Create a restricted Space invitation link in a Hosted Space, optionally landing the invited member in a Board or Group you manage or on a Bot you own. The link is never returned here; the User copies it from the invitation card. This always asks once and can never be covered by a lasting allow."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "landing_kind": {
                        "type": "string",
                        "enum": ["board", "group", "bot"],
                        "description": "The kind of target the invitation lands its recipient on; name landing_id with it."
                    },
                    "landing_id": {
                        "type": "string",
                        "format": "uuid",
                        "description": "The Board, Group, or Bot the invitation lands its recipient on; name landing_kind with it."
                    },
                    "label": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 64,
                        "description": "An optional note naming the intended recipient."
                    },
                    "max_uses": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 10,
                        "description": "How many Accounts the invitation may admit; defaults to 1."
                    }
                },
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_UPDATE_COMPUTER.to_owned(),
            description: "Update acting User's Local Computer by id. Current Desktop auto-restarts; old Desktop or admin-only folder needs menu bar/tray Restart to Update. Never run Neha-Setup-*.exe/.dmg/.pkg via shell/PowerShell or kill Neha.exe; never invent UI menus or claim re-login. Auto may skip in clean owner Chat."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {"computer": {"type": "string", "format": "uuid"}},
                "required": ["computer"],
                "additionalProperties": false
            }),
        },
        ToolSpec {
            name: SPACE_INSTALL_MCP_URL.to_owned(),
            description: "Install a remote Streamable HTTP MCP server as a Plugin and connect it to your Bot (Admin only). Check space_list_capabilities first; use space_update_bot for official Plugins. Each change requires one-time approval. No headers, repositories or code."
                .to_owned(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "maxLength": 512,
                        "description": "Remote Streamable HTTP MCP server URL (https://, no query or fragment)."
                    },
                    "name": {
                        "type": "string",
                        "description": "Optional plugin slug override when the discovered name collides or needs clarifying."
                    },
                    "bot": {
                        "type": "string",
                        "format": "uuid",
                        "description": "Optional owned Bot id to enable the plugin for after installation; defaults to this Primary Bot."
                    }
                },
                "required": ["url"],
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
    let mut call = match name {
        SPACE_LIST_BOTS
        | SPACE_LIST_COMPUTERS
        | SPACE_LIST_GROUPS
        | SPACE_LIST_BOARDS
        | SPACE_LIST_CAPABILITIES
        | SPACE_INFO
        | SPACE_ATTENTION_SUMMARY
        | SPACE_LIST_MEMBERS => {
            parse_value::<super::EmptyArguments>(arguments)?;
            return Ok(match name {
                SPACE_LIST_BOTS => SpaceManagementCall::ListBots,
                SPACE_LIST_COMPUTERS => SpaceManagementCall::ListComputers,
                SPACE_LIST_GROUPS => SpaceManagementCall::ListGroups,
                SPACE_LIST_BOARDS => SpaceManagementCall::ListBoards,
                SPACE_LIST_CAPABILITIES => SpaceManagementCall::ListCapabilities,
                SPACE_ATTENTION_SUMMARY => SpaceManagementCall::AttentionSummary,
                SPACE_LIST_MEMBERS => SpaceManagementCall::ListMembers,
                _ => SpaceManagementCall::Info,
            });
        }
        SPACE_CREATE_INVITATION => SpaceManagementCall::CreateInvitation(parse_value(arguments)?),
        SPACE_UPDATE_COMPUTER => SpaceManagementCall::UpdateComputer(parse_value(arguments)?),
        SPACE_INSTALL_MCP_URL => SpaceManagementCall::InstallMcpUrl(parse_value(arguments)?),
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
    normalize_management_call(&mut call)?;
    validate_management_call(&call)?;
    Ok(call)
}

/// Trims and deduplicates the Plugin and Skill names a Bot call asks for.
fn normalize_management_call(call: &mut SpaceManagementCall) -> Result<(), String> {
    match call {
        SpaceManagementCall::CreateBot(arguments) => {
            arguments.plugins = normalize_capability_names(&arguments.plugins, "plugins")?;
            arguments.skills = normalize_capability_names(&arguments.skills, "skills")?;
        }
        SpaceManagementCall::UpdateBot(arguments) => {
            arguments.enable_plugins =
                normalize_capability_names(&arguments.enable_plugins, "enable_plugins")?;
            arguments.disable_plugins =
                normalize_capability_names(&arguments.disable_plugins, "disable_plugins")?;
            arguments.enable_skills =
                normalize_capability_names(&arguments.enable_skills, "enable_skills")?;
            arguments.disable_skills =
                normalize_capability_names(&arguments.disable_skills, "disable_skills")?;
        }
        SpaceManagementCall::CreateBoard(arguments) => {
            for task in &mut arguments.tasks {
                task.title = normalize_task_title(task.title.take())?;
                if let Some(state) = task.state {
                    check_draft_or_ready(state)?;
                }
                if task.start_run && task.state != Some(TaskState::Draft) {
                    return Err("start_run is only valid when state is \"draft\"".to_owned());
                }
                if task.start_run && task.assignee.is_none() {
                    return Err("start_run requires an assignee".to_owned());
                }
            }
        }
        SpaceManagementCall::RouteToBoard(arguments) => {
            if let Some(task) = &mut arguments.task {
                task.title = normalize_task_title(task.title.take())?;
                if let Some(state) = task.state {
                    check_draft_or_ready(state)?;
                }
                if task.start_run && task.state != Some(TaskState::Draft) {
                    return Err("start_run is only valid when state is \"draft\"".to_owned());
                }
                if task.start_run && task.assignee.is_none() {
                    return Err("start_run requires an assignee".to_owned());
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Trims, deduplicates, and bounds one requested Plugin or Skill name list.
///
/// The tool parser and the Space command share this one rule, so a name a tool
/// accepted is exactly the name the command sees.
pub fn normalize_capability_names(raw: &[String], field: &str) -> Result<Vec<String>, String> {
    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::with_capacity(raw.len());
    for value in raw {
        let name = value.trim();
        if name.is_empty() {
            return Err(format!("{field} accepts non-empty names only"));
        }
        if name.chars().any(char::is_control) {
            return Err(format!("{field} names carry no control characters"));
        }
        if seen.insert(name.to_owned()) {
            names.push(name.to_owned());
        }
    }
    if names.len() > MAX_CAPABILITY_NAMES {
        return Err(format!(
            "{field} accepts at most {MAX_CAPABILITY_NAMES} names"
        ));
    }
    Ok(names)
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
                && !arguments.clear_instructions
                && !update_changes_capabilities(arguments) =>
        {
            return Err("a Bot update needs a change".to_owned());
        }
        SpaceManagementCall::UpdateBot(arguments)
            if arguments.instructions.is_some() && arguments.clear_instructions =>
        {
            return Err("a Bot update sets or clears its instructions, not both".to_owned());
        }
        SpaceManagementCall::CreateGroup(arguments)
            if arguments.canvas.as_ref().is_some_and(|content| {
                content.len() > MAX_GROUP_CANVAS_BYTES || content.contains('\0')
            }) =>
        {
            return Err("a Group Canvas holds at most 64 KiB of Markdown without NUL".to_owned());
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
        SpaceManagementCall::CreateBoard(arguments)
            if arguments
                .tasks
                .iter()
                .any(|task| task.file_ids.len() > neha::record::MAX_MESSAGE_FILES) =>
        {
            return Err(format!(
                "a Task accepts at most {} file_ids",
                neha::record::MAX_MESSAGE_FILES
            ));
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
                && !arguments.clear_description
                && arguments.archived.is_none() =>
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
        SpaceManagementCall::CreateInvitation(arguments) => {
            match (&arguments.landing_kind, arguments.landing_id) {
                (None, None) => {}
                (Some(kind), Some(_)) => {
                    if !matches!(kind.as_str(), "board" | "group" | "bot") {
                        return Err("an invitation landing kind is board, group, or bot".to_owned());
                    }
                }
                _ => {
                    return Err(
                        "landing_kind and landing_id are named together or not at all".to_owned(),
                    );
                }
            }
            if let Some(label) = &arguments.label {
                let trimmed = label.trim();
                if trimmed.is_empty()
                    || trimmed.chars().count() > neha::record::MAX_INVITATION_LABEL_CHARS
                    || label.chars().any(char::is_control)
                {
                    return Err(format!(
                        "an invitation label is 1 to {} characters without control characters",
                        neha::record::MAX_INVITATION_LABEL_CHARS
                    ));
                }
            }
            if let Some(max_uses) = arguments.max_uses
                && !(1..=10).contains(&max_uses)
            {
                return Err("an invitation admits between 1 and 10 uses".to_owned());
            }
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
        SpaceManagementCall::RouteToBoard(arguments)
            if arguments
                .task
                .as_ref()
                .is_some_and(|task| task.file_ids.len() > neha::record::MAX_MESSAGE_FILES) =>
        {
            return Err(format!(
                "a Task accepts at most {} file_ids",
                neha::record::MAX_MESSAGE_FILES
            ));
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
        SpaceManagementCall::InstallMcpUrl(arguments) => {
            if !neha::record::McpServerAdded::valid_conversation_url(&arguments.url) {
                return Err(
                    "an MCP URL must be a remote HTTPS Streamable HTTP endpoint with no query, fragment, or credentials"
                        .to_owned(),
                );
            }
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

    /// A clean, attended private Chat whose named objects the acting User owns.
    fn clean_private() -> SpaceManagementApproval {
        SpaceManagementApproval::clean_private()
    }

    /// An unattended Run in a private Chat whose named objects are owned.
    fn unattended() -> SpaceManagementApproval {
        SpaceManagementApproval {
            attended: false,
            ..SpaceManagementApproval::clean_private()
        }
    }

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
                SPACE_CREATE_BOT,
                r#"{"name":"Scout","instructions":"Keep answers short."}"#
            )
            .is_ok(),
            "space_create_bot accepts initial instructions"
        );
        let create_bot = specs
            .iter()
            .find(|tool| tool.name == SPACE_CREATE_BOT)
            .expect("the create Bot tool has a schema");
        assert_eq!(
            create_bot.parameters["properties"]["instructions"]["type"],
            "string"
        );
        assert_eq!(
            create_bot.parameters["properties"]["instructions"]["maxLength"],
            4096
        );
        assert!(
            create_bot.description.contains("instructions")
                && create_bot.description.contains("description")
                && create_bot.description.contains("name")
                && create_bot.description.contains("Computer"),
            "the description steers one call with every field: {}",
            create_bot.description
        );
        assert!(!create_bot.description.contains("manage_bots"));
        assert!(!create_bot.description.contains("manages Bots"));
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
        assert!(space_management_always_asks(&shared, clean_private()));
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
                SPACE_ATTENTION_SUMMARY,
                SPACE_LIST_MEMBERS,
                SPACE_CREATE_INVITATION,
                SPACE_UPDATE_COMPUTER,
                SPACE_INSTALL_MCP_URL,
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
                SPACE_UNGRANT_COMPUTER,
                json!({"computer": computer, "bot": bot}),
            ),
        ] {
            let decoded = call(name, arguments);
            assert_eq!(decoded.name(), name);
            assert!(!decoded.is_read());
            assert_eq!(
                space_management_risk(&decoded, clean_private()),
                SpaceManagementRisk::Ask,
                "{name} asks in an attended Chat"
            );
            assert_eq!(
                space_management_risk(&decoded, unattended()),
                SpaceManagementRisk::Ask,
                "{name} asks unattended"
            );
            assert!(
                space_management_always_asks(&decoded, clean_private()),
                "{name}"
            );
            assert!(space_management_lasting_scope(&decoded).is_none(), "{name}");
            assert!(
                !space_management_rule_may_cover(&decoded, clean_private()),
                "{name} is never covered by a rule"
            );
        }
        // Binding a Bot to an owned Computer whose own gate still asks runs
        // without a card in a clean private Chat; a target already set to
        // Allow keeps one confirmation card that offers no lasting answer.
        for (name, arguments) in [
            (
                SPACE_GRANT_COMPUTER,
                json!({"computer": computer, "bot": bot}),
            ),
            (SPACE_MOVE_BOT, json!({"bot": bot, "computer": computer})),
        ] {
            let decoded = call(name, arguments);
            assert_eq!(
                space_management_risk(&decoded, clean_private()),
                SpaceManagementRisk::Allow,
                "{name} runs without a card onto a Computer that will ask"
            );
            assert!(!space_management_always_asks(&decoded, clean_private()));
            assert!(space_management_lasting_scope(&decoded).is_none(), "{name}");
            assert!(!space_management_rule_may_cover(&decoded, clean_private()));
            let allowing = SpaceManagementApproval {
                target_executes_without_asking: true,
                ..SpaceManagementApproval::clean_private()
            };
            assert_eq!(
                space_management_risk(&decoded, allowing),
                SpaceManagementRisk::Ask,
                "{name} onto an Allow Local Computer asks once"
            );
            assert!(space_management_always_asks(&decoded, allowing));
            assert!(!space_management_rule_may_cover(&decoded, allowing));
            assert_eq!(
                space_management_risk(&decoded, unattended()),
                SpaceManagementRisk::Ask
            );
            assert!(space_management_always_asks(&decoded, unattended()));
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
                space_management_risk(&decoded, clean_private()),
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
                space_management_risk(&decoded, clean_private()),
                SpaceManagementRisk::Ask,
                "{name} {arguments}"
            );
            assert!(
                space_management_always_asks(&decoded, clean_private()),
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
            assert!(space_management_always_asks(
                &call(SPACE_CREATE_BOARD, arguments),
                clean_private()
            ));
        }
        // A member write naming somebody else's Bot asks but may last.
        let own_bot_member = call(
            SPACE_ADD_GROUP_MEMBER,
            json!({"group": group, "member": {"kind": "bot", "id": bot}}),
        );
        let not_owning_bot = SpaceManagementApproval {
            all_named_bots_owned: false,
            ..clean_private()
        };
        assert_eq!(
            space_management_risk(&own_bot_member, not_owning_bot),
            SpaceManagementRisk::Ask
        );
        assert!(!space_management_always_asks(
            &own_bot_member,
            not_owning_bot
        ));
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
                space_management_risk(&call(name, arguments), unattended()),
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
                space_management_risk(&decoded, SpaceManagementApproval::default()),
                SpaceManagementRisk::Allow
            );
            assert!(!space_management_always_asks(
                &decoded,
                SpaceManagementApproval::default()
            ));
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
                space_management_rule_may_cover(&call(name, arguments), clean_private()),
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
            (
                SPACE_CREATE_BOT,
                json!({"name": "Scout", "instructions": "Watch disk usage."}),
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
                !space_management_rule_may_cover(&call(name, arguments.clone()), clean_private()),
                "{name} {arguments}"
            );
        }
    }

    #[test]
    fn new_bot_initial_instructions_and_computer_bindings_follow_the_target_boundary() {
        let bot = Id::new();
        let computer = Id::new();
        let call = |name: &str, arguments: Value| space_management_call(name, &arguments).unwrap();
        let create_plain = call(
            SPACE_CREATE_BOT,
            json!({"name": "Bob", "computer": computer}),
        );
        let create_with_instructions = call(
            SPACE_CREATE_BOT,
            json!({"name": "Bob", "computer": computer, "instructions": "Watch disk usage."}),
        );
        let initial_update = call(
            SPACE_UPDATE_BOT,
            json!({"bot": bot, "instructions": "Watch disk usage."}),
        );
        let grant = call(
            SPACE_GRANT_COMPUTER,
            json!({"computer": computer, "bot": bot}),
        );
        let ungrant = call(
            SPACE_UNGRANT_COMPUTER,
            json!({"computer": computer, "bot": bot}),
        );
        let move_bot = call(SPACE_MOVE_BOT, json!({"bot": bot, "computer": computer}));
        let clean = clean_private();
        let allowing = SpaceManagementApproval {
            target_executes_without_asking: true,
            ..clean
        };
        let foreign_computer = SpaceManagementApproval {
            all_named_computers_owned: false,
            ..clean
        };
        let foreign_bot = SpaceManagementApproval {
            all_named_bots_owned: false,
            ..clean
        };
        let tainted = SpaceManagementApproval {
            external_taint: true,
            ..clean
        };
        let group = SpaceManagementApproval {
            private_chat: false,
            ..clean
        };
        let initial = SpaceManagementApproval {
            new_bot_initial_instructions: true,
            ..clean
        };

        // A new Bot or a binding onto a Computer that still asks runs without
        // a card in a clean private Chat. A plain create offers a lasting
        // scope, while a create with initial instructions previews a hard
        // boundary the User must answer once.
        for call in [&create_plain, &create_with_instructions, &grant, &move_bot] {
            assert_eq!(
                space_management_risk(call, clean),
                SpaceManagementRisk::Allow,
                "{}",
                call.name()
            );
            assert!(
                !space_management_always_asks(call, clean),
                "{}",
                call.name()
            );
        }
        assert!(space_management_rule_may_cover(&create_plain, clean));
        assert!(space_management_lasting_scope(&create_plain).is_some());
        assert!(!space_management_rule_may_cover(
            &create_with_instructions,
            clean
        ));
        assert!(space_management_lasting_scope(&create_with_instructions).is_none());
        assert!(!space_management_rule_may_cover(&grant, clean));
        assert!(!space_management_rule_may_cover(&move_bot, clean));
        assert!(space_management_lasting_scope(&grant).is_none());
        assert!(space_management_lasting_scope(&move_bot).is_none());

        // Both ends belong to the acting User; another User's object keeps the
        // card and never becomes routine.
        for call in [&create_plain, &create_with_instructions, &grant, &move_bot] {
            assert!(space_management_always_asks(call, foreign_computer));
            assert_eq!(
                space_management_risk(call, foreign_computer),
                SpaceManagementRisk::Ask
            );
        }
        // A foreign or unknown target is a hard boundary in every context,
        // including a Group or a tainted Run.
        for call in [&create_plain, &create_with_instructions] {
            for context in [
                foreign_computer,
                SpaceManagementApproval {
                    private_chat: false,
                    ..foreign_computer
                },
                SpaceManagementApproval {
                    external_taint: true,
                    ..foreign_computer
                },
                SpaceManagementApproval {
                    attended: false,
                    ..foreign_computer
                },
            ] {
                assert!(
                    space_management_always_asks(call, context),
                    "a foreign or unknown Computer always asks"
                );
                assert!(!space_management_rule_may_cover(call, context));
                assert_eq!(
                    space_management_risk(call, context),
                    SpaceManagementRisk::Ask
                );
            }
        }
        for call in [&grant, &move_bot] {
            assert!(space_management_always_asks(call, foreign_bot));
            assert_eq!(
                space_management_risk(call, foreign_bot),
                SpaceManagementRisk::Ask
            );
        }

        // A target already set to Allow keeps one confirmation card and never
        // a lasting answer or rule.
        for call in [&create_plain, &create_with_instructions, &grant, &move_bot] {
            assert_eq!(
                space_management_risk(call, allowing),
                SpaceManagementRisk::Ask,
                "{}",
                call.name()
            );
            assert!(
                space_management_always_asks(call, allowing),
                "{}",
                call.name()
            );
            assert!(!space_management_rule_may_cover(call, allowing));
        }
        // Creating a Bot onto an Allow target stays the same hard boundary
        // outside a clean private Chat; Auto review never skips it.
        for context in [
            SpaceManagementApproval {
                external_taint: true,
                ..allowing
            },
            SpaceManagementApproval {
                private_chat: false,
                ..allowing
            },
            SpaceManagementApproval {
                attended: false,
                ..allowing
            },
        ] {
            for call in [&create_plain, &create_with_instructions] {
                assert!(
                    space_management_always_asks(call, context),
                    "creating a Bot onto an Allow Local Computer always asks"
                );
                assert_eq!(
                    space_management_risk(call, context),
                    SpaceManagementRisk::Ask
                );
            }
        }
        assert!(space_management_lasting_scope(&grant).is_none());
        assert!(space_management_lasting_scope(&move_bot).is_none());

        // A tainted Run, a Group, or an unattended Run never takes the
        // shortcut for a binding or an initial instruction change.
        for call in [&grant, &move_bot, &initial_update] {
            for context in [tainted, group, unattended()] {
                assert!(
                    space_management_always_asks(call, context),
                    "{}",
                    call.name()
                );
                assert_eq!(
                    space_management_risk(call, context),
                    SpaceManagementRisk::Ask
                );
            }
        }
        // A plain create is routine organization outside a clean private Chat,
        // so a tool-wide Allow rule may cover it; the Run still raises its card
        // there through the Chat and taint gates. A create with initial
        // instructions is a hard boundary outside that Chat, never covered by
        // a rule and never offering a lasting answer.
        assert!(!space_management_always_asks(&create_plain, tainted));
        assert!(!space_management_always_asks(&create_plain, group));
        assert!(space_management_rule_may_cover(&create_plain, tainted));
        assert!(space_management_rule_may_cover(&create_plain, group));
        assert!(space_management_lasting_scope(&create_plain).is_some());
        assert_eq!(
            space_management_risk(&create_plain, tainted),
            SpaceManagementRisk::Allow
        );
        assert_eq!(
            space_management_risk(&create_plain, unattended()),
            SpaceManagementRisk::Ask
        );
        for context in [group, tainted, unattended()] {
            assert!(
                space_management_always_asks(&create_with_instructions, context),
                "a create with initial instructions asks outside a clean Chat"
            );
            assert!(!space_management_rule_may_cover(
                &create_with_instructions,
                context
            ));
            assert!(space_management_lasting_scope(&create_with_instructions).is_none());
            assert_eq!(
                space_management_risk(&create_with_instructions, context),
                SpaceManagementRisk::Ask
            );
        }

        // A new Bot's first instructions are its initial setting only while
        // the Bot is new, has none, and the call does not clear them.
        assert_eq!(
            space_management_risk(&initial_update, initial),
            SpaceManagementRisk::Allow
        );
        assert!(!space_management_always_asks(&initial_update, initial));
        assert!(!space_management_rule_may_cover(&initial_update, initial));
        assert!(space_management_lasting_scope(&initial_update).is_none());
        assert!(space_management_always_asks(&initial_update, clean));
        assert_eq!(
            space_management_risk(&initial_update, clean),
            SpaceManagementRisk::Ask
        );
        let clearing = call(
            SPACE_UPDATE_BOT,
            json!({"bot": bot, "clear_instructions": true}),
        );
        assert!(space_management_always_asks(&clearing, initial));
        assert_eq!(
            space_management_risk(&clearing, initial),
            SpaceManagementRisk::Ask
        );
        // Removing access only tightens, so it keeps its card.
        assert!(space_management_always_asks(&ungrant, clean));
        assert_eq!(
            space_management_risk(&ungrant, clean),
            SpaceManagementRisk::Ask
        );
        assert!(!space_management_rule_may_cover(&ungrant, clean));
        assert!(space_management_lasting_scope(&ungrant).is_none());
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
        assert!(!space_management_always_asks(
            &call,
            SpaceManagementApproval::default()
        ));
        assert_eq!(
            space_management_risk(&call, SpaceManagementApproval::default()),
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

    #[test]
    fn space_attention_summary_is_a_read_that_never_asks() {
        let call = parse(SPACE_ATTENTION_SUMMARY, "{}").expect("the summary takes an empty object");
        assert_eq!(call, SpaceManagementCall::AttentionSummary);
        assert_eq!(call.name(), SPACE_ATTENTION_SUMMARY);
        assert!(call.is_read());
        assert!(call.named_bots().is_empty());
        assert!(is_space_management_read(SPACE_ATTENTION_SUMMARY));
        assert!(!space_management_always_asks(
            &call,
            SpaceManagementApproval::default()
        ));
        assert_eq!(
            space_management_risk(&call, SpaceManagementApproval::default()),
            SpaceManagementRisk::Allow
        );
        assert!(space_management_lasting_scope(&call).is_none());
        assert!(
            parse(SPACE_ATTENTION_SUMMARY, r#"{"query":"waiting"}"#).is_err(),
            "the tool takes no arguments"
        );
        let spec = space_management_specs()
            .into_iter()
            .find(|spec| spec.name == SPACE_ATTENTION_SUMMARY)
            .expect("the attention summary tool has a schema");
        assert_eq!(spec.parameters["properties"], json!({}));
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(spec.parameters.get("required"), None);
        assert!(spec.description.contains("Read-only"));
    }

    #[test]
    fn space_list_members_is_a_read_and_create_invite_always_asks() {
        let call = parse(SPACE_LIST_MEMBERS, "{}").expect("list members takes an empty object");
        assert_eq!(call, SpaceManagementCall::ListMembers);
        assert_eq!(call.name(), SPACE_LIST_MEMBERS);
        assert!(call.is_read());
        assert!(is_space_management_read(SPACE_LIST_MEMBERS));
        assert!(call.named_bots().is_empty());
        assert_eq!(
            space_management_risk(&call, SpaceManagementApproval::default()),
            SpaceManagementRisk::Allow
        );
        assert!(!space_management_always_asks(
            &call,
            SpaceManagementApproval::default()
        ));
        assert!(space_management_lasting_scope(&call).is_none());
        assert!(
            parse(SPACE_LIST_MEMBERS, r#"{"email":"a@b.c"}"#).is_err(),
            "the list tool takes no arguments"
        );
        let spec = space_management_specs()
            .into_iter()
            .find(|spec| spec.name == SPACE_LIST_MEMBERS)
            .expect("the list members tool has a schema");
        assert_eq!(spec.parameters["properties"], json!({}));
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(spec.parameters.get("required"), None);
        assert!(spec.description.contains("Read-only"));

        let board = Id::new();
        for (arguments, valid) in [
            (json!({}), true),
            (json!({"max_uses": 10}), true),
            (
                json!({"landing_kind": "board", "landing_id": board, "label": " For Li "}),
                true,
            ),
            (
                json!({"landing_kind": "bot", "landing_id": board, "label": " For Li "}),
                true,
            ),
            (json!({"max_uses": 0}), false),
            (json!({"max_uses": 11}), false),
            (json!({"landing_kind": "board"}), false),
            (json!({"landing_id": board}), false),
            (json!({"landing_kind": "chat", "landing_id": board}), false),
            (json!({"label": "   "}), false),
            (json!({"label": "a".repeat(65)}), false),
            (json!({"label": "a\nb"}), false),
            (json!({"url": "https://example.com"}), false),
            (json!({"token": "secret"}), false),
        ] {
            assert_eq!(
                space_management_call(SPACE_CREATE_INVITATION, &arguments).is_ok(),
                valid,
                "space_create_invitation {arguments}"
            );
        }
        let invite = space_management_call(
            SPACE_CREATE_INVITATION,
            &json!({"landing_kind": "board", "landing_id": board, "max_uses": 2}),
        )
        .unwrap();
        assert_eq!(invite.name(), SPACE_CREATE_INVITATION);
        assert!(!invite.is_read());
        assert!(invite.named_bots().is_empty());
        assert!(space_management_tool_always_asks(SPACE_CREATE_INVITATION));
        assert!(space_management_tool_never_covered(SPACE_CREATE_INVITATION));
        for approval in [
            clean_private(),
            unattended(),
            SpaceManagementApproval {
                external_taint: true,
                ..clean_private()
            },
        ] {
            assert_eq!(
                space_management_risk(&invite, approval),
                SpaceManagementRisk::Ask,
                "space_create_invitation cannot be skipped by context"
            );
            assert!(space_management_always_asks(&invite, approval));
            assert!(!space_management_rule_may_cover(&invite, approval));
        }
        assert!(space_management_lasting_scope(&invite).is_none());
        let spec = space_management_specs()
            .into_iter()
            .find(|spec| spec.name == SPACE_CREATE_INVITATION)
            .expect("the create invite tool has a schema");
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(
            spec.parameters["properties"]["landing_kind"]["enum"],
            json!(["board", "group", "bot"])
        );
        assert_eq!(spec.parameters["properties"]["max_uses"]["maximum"], 10);
    }

    #[test]
    fn install_mcp_url_parses_strictly_and_always_asks() {
        let bot = Id::new();
        let url = "https://mcp.example.com/mcp";
        let call = parse(
            SPACE_INSTALL_MCP_URL,
            &json!({"url": url, "name": "alpha", "bot": bot}).to_string(),
        )
        .unwrap();
        assert_eq!(
            call,
            SpaceManagementCall::InstallMcpUrl(InstallMcpUrlArgs {
                url: url.to_owned(),
                name: Some("alpha".to_owned()),
                bot: Some(bot),
            })
        );
        assert_eq!(call.name(), SPACE_INSTALL_MCP_URL);
        assert!(!call.is_read());
        assert_eq!(call.named_bots(), vec![bot]);
        assert!(space_management_tool_always_asks(SPACE_INSTALL_MCP_URL));
        assert!(space_management_tool_never_covered(SPACE_INSTALL_MCP_URL));
        for approval in [
            clean_private(),
            unattended(),
            SpaceManagementApproval {
                external_taint: true,
                ..clean_private()
            },
        ] {
            assert_eq!(
                space_management_risk(&call, approval),
                SpaceManagementRisk::Ask,
                "space_install_mcp_url cannot be skipped by context"
            );
            assert!(space_management_always_asks(&call, approval));
            assert!(!space_management_rule_may_cover(&call, approval));
        }
        assert!(space_management_lasting_scope(&call).is_none());

        let minimal = parse(SPACE_INSTALL_MCP_URL, &json!({"url": url}).to_string()).unwrap();
        assert_eq!(
            minimal,
            SpaceManagementCall::InstallMcpUrl(InstallMcpUrlArgs {
                url: url.to_owned(),
                name: None,
                bot: None,
            })
        );
        assert!(minimal.named_bots().is_empty());
        assert!(
            parse(
                SPACE_INSTALL_MCP_URL,
                &json!({"url": url, "headers": {"Authorization": "secret"}}).to_string()
            )
            .is_err(),
            "space_install_mcp_url takes no custom headers"
        );
        assert!(
            parse(
                SPACE_INSTALL_MCP_URL,
                r#"{"url":"http://mcp.example.com/mcp"}"#
            )
            .is_err(),
            "a remote MCP URL must use HTTPS"
        );
        assert!(parse(SPACE_INSTALL_MCP_URL, r#"{"url":"not a url"}"#).is_err());

        let spec = space_management_specs()
            .into_iter()
            .find(|spec| spec.name == SPACE_INSTALL_MCP_URL)
            .expect("the install MCP URL tool has a schema");
        assert_eq!(spec.parameters["required"], json!(["url"]));
        assert_eq!(spec.parameters["additionalProperties"], false);
        let description = spec.description.to_lowercase();
        for term in ["plugin", "mcp", "connect", "install"] {
            assert!(
                description.contains(term),
                "the description steers discovery by {term}: {}",
                spec.description
            );
        }
    }

    #[test]
    fn bot_capability_arguments_are_normalized_and_bounded() {
        let bot = Id::new();
        let call = space_management_call(
            SPACE_CREATE_BOT,
            &json!({
                "name": "Bob",
                "plugins": [" coding ", "coding", "office"],
                "skills": [" helper ", "helper"],
            }),
        )
        .unwrap();
        let SpaceManagementCall::CreateBot(arguments) = call else {
            panic!("space_create_bot decodes as CreateBot");
        };
        assert_eq!(arguments.plugins, vec!["coding", "office"]);
        assert_eq!(arguments.skills, vec!["helper"]);

        // A call without capability arguments serializes as it did before the
        // fields existed, so its recorded tool fingerprint stays stable.
        let plain = space_management_call(SPACE_CREATE_BOT, &json!({"name": "Bob"})).unwrap();
        let value = serde_json::to_value(&plain).unwrap();
        let create = value["CreateBot"].as_object().unwrap();
        assert!(create.get("plugins").is_none(), "{value}");
        assert!(create.get("skills").is_none(), "{value}");

        // Changing only capabilities is a valid Bot update.
        let update = space_management_call(
            SPACE_UPDATE_BOT,
            &json!({
                "bot": bot,
                "disable_plugins": ["coding"],
                "enable_skills": ["helper"],
            }),
        )
        .unwrap();
        let SpaceManagementCall::UpdateBot(arguments) = update else {
            panic!("space_update_bot decodes as UpdateBot");
        };
        assert_eq!(arguments.disable_plugins, vec!["coding"]);
        assert_eq!(arguments.enable_skills, vec!["helper"]);

        let many_plugins = (0..=MAX_CAPABILITY_NAMES)
            .map(|index| format!("p{index}"))
            .collect::<Vec<_>>();
        for arguments in [
            json!({"name": "Bob", "plugins": [""]}),
            json!({"name": "Bob", "plugins": ["bad\nname"]}),
            json!({"name": "Bob", "skills": ["  "]}),
            json!({"name": "Bob", "plugins": ["bad\0name"]}),
            json!({"name": "Bob", "plugins": many_plugins}),
        ] {
            assert!(
                space_management_call(SPACE_CREATE_BOT, &arguments).is_err(),
                "space_create_bot refuses {arguments}"
            );
        }
        assert!(
            space_management_call(
                SPACE_CREATE_BOT,
                &json!({"name": "Bob", "plugins": ["coding", " coding ", "Coding"]}),
            )
            .is_ok(),
            "trimming and deduplication happen before the bound is counted"
        );
    }

    #[test]
    fn bot_capability_changes_follow_the_confirmation_boundary() {
        let bot = Id::new();
        let computer = Id::new();
        let call = |name: &str, arguments: Value| space_management_call(name, &arguments).unwrap();
        let create = call(
            SPACE_CREATE_BOT,
            json!({"name": "Bob", "computer": computer, "plugins": ["coding"]}),
        );
        let update = call(
            SPACE_UPDATE_BOT,
            json!({"bot": bot, "enable_plugins": ["coding"]}),
        );
        let clean = clean_private();
        let capability = SpaceManagementApproval {
            capability_change_requires_confirmation: true,
            ..clean
        };

        // A safe binding in a clean attended private Chat runs without a card.
        assert_eq!(
            space_management_risk(&create, clean),
            SpaceManagementRisk::Allow
        );
        assert!(!space_management_always_asks(&create, clean));
        assert!(!space_management_rule_may_cover(&create, clean));
        assert!(space_management_lasting_scope(&create).is_none());

        // A capability change always asks once and offers no lasting answer.
        assert_eq!(
            space_management_risk(&create, capability),
            SpaceManagementRisk::Ask
        );
        assert!(space_management_always_asks(&create, capability));
        assert!(!space_management_rule_may_cover(&create, capability));

        // Updating an existing Bot's capabilities always asks, even in a clean
        // attended private Chat with no state-derived flag.
        assert_eq!(
            space_management_risk(&update, clean),
            SpaceManagementRisk::Ask
        );
        assert!(space_management_always_asks(&update, clean));
        assert!(!space_management_rule_may_cover(&update, clean));
        assert!(space_management_lasting_scope(&update).is_none());

        for context in [
            SpaceManagementApproval {
                attended: false,
                ..clean
            },
            SpaceManagementApproval {
                private_chat: false,
                ..clean
            },
            SpaceManagementApproval {
                external_taint: true,
                ..clean
            },
            SpaceManagementApproval {
                target_executes_without_asking: true,
                ..clean
            },
        ] {
            assert!(
                space_management_always_asks(
                    &create,
                    SpaceManagementApproval {
                        capability_change_requires_confirmation: true,
                        ..context
                    }
                ),
                "a capability binding outside the clean private Chat always asks"
            );
        }
    }

    #[test]
    fn space_update_computer_runs_unasked_only_under_the_owners_standing_consent() {
        let computer = Id::new();
        assert!(parse(SPACE_UPDATE_COMPUTER, r#"{"url":"https://evil"}"#).is_err());
        let call = parse(
            SPACE_UPDATE_COMPUTER,
            &json!({"computer": computer}).to_string(),
        )
        .unwrap();
        assert_eq!(
            call,
            SpaceManagementCall::UpdateComputer(UpdateComputerArguments { computer })
        );
        assert_eq!(call.name(), SPACE_UPDATE_COMPUTER);
        assert!(!call.is_read());
        assert!(call.named_bots().is_empty());
        assert!(space_management_tool_never_covered(SPACE_UPDATE_COMPUTER));
        assert!(!space_management_tool_always_asks(SPACE_UPDATE_COMPUTER));
        assert_eq!(
            space_management_lasting_scope(&call),
            Some(ApprovalScope::ComputerUpdate { computer })
        );
        assert!(space_management_lasting_policy(&call));
        assert_eq!(
            space_management_specs()
                .into_iter()
                .find(|spec| spec.name == SPACE_UPDATE_COMPUTER)
                .expect("the update tool has a schema")
                .parameters["required"],
            json!(["computer"])
        );

        let consent = SpaceManagementApproval {
            target_updates_automatically: true,
            ..clean_private()
        };
        assert_eq!(
            space_management_risk(&call, consent),
            SpaceManagementRisk::Allow
        );
        assert!(!space_management_always_asks(&call, consent));
        assert!(!space_management_rule_may_cover(&call, consent));
        for approval in [
            clean_private(),
            SpaceManagementApproval {
                attended: false,
                ..consent
            },
            SpaceManagementApproval {
                private_chat: false,
                ..consent
            },
            SpaceManagementApproval {
                external_taint: true,
                ..consent
            },
            SpaceManagementApproval {
                all_named_computers_owned: false,
                ..consent
            },
        ] {
            assert!(space_management_always_asks(&call, approval));
            assert!(!space_management_rule_may_cover(&call, approval));
        }
    }

    #[test]
    fn computer_binding_descriptions_state_the_clean_private_chat_shortcut() {
        for name in [SPACE_GRANT_COMPUTER, SPACE_MOVE_BOT] {
            let spec = space_management_specs()
                .into_iter()
                .find(|spec| spec.name == name)
                .expect("the binding tool has a schema");
            assert!(
                spec.description.contains("Usually asks once")
                    && spec.description.contains("never becomes a lasting allow")
                    && spec.description.contains("still asks before running")
                    && spec
                        .description
                        .contains("needs no card in a clean attended 1:1 Chat"),
                "{name} states the clean attended 1:1 Chat shortcut: {}",
                spec.description
            );
            assert!(
                !spec.description.contains("always asks once"),
                "{name} drops the stale always-asks claim: {}",
                spec.description
            );
        }
    }
}
