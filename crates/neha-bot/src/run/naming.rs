//! Pure display-name rules shared by Run answers and Space management.
//!
//! A name only names an object the reader may see; anything else keeps its
//! identifier. These rules read Hot state and never lock, admit, or append.

use neha::id::Id;
use neha::record::{GroupMemberRef, GroupPrincipal};
use neha_loop::tools::{CreateInvitationArguments, SpaceManagementCall, UpdateBoardArguments};

use neha_record::state::{HasGrants, State};

/// Returns a member's stable display name for an Approval summary.
fn member_name(state: &State, acting: Id, member: GroupMemberRef) -> String {
    match member {
        GroupMemberRef::User { id } => state
            .users
            .get(&id)
            .map_or_else(|| id.to_string(), |user| user.display_name.clone()),
        // A Bot the acting User cannot use keeps its identifier: the card must
        // not name an object that User cannot read.
        GroupMemberRef::Bot { id } => state
            .bots
            .get(&id)
            .filter(|bot| bot.access.allows(bot.owner, acting))
            .map_or_else(|| id.to_string(), |bot| bot.name.clone()),
    }
}

/// Returns a principal's stable display name for an Approval summary.
fn principal_name(state: &State, acting: Id, principal: GroupPrincipal) -> String {
    match principal {
        GroupPrincipal::User { id } => member_name(state, acting, GroupMemberRef::User { id }),
        GroupPrincipal::Bot { id } => member_name(state, acting, GroupMemberRef::Bot { id }),
        GroupPrincipal::Everyone => "Everyone".to_owned(),
    }
}

/// Reads names for a management Approval without exposing private content.
///
/// A Bot or Group the acting User does not own or manage contributes no name:
/// the Approval must not tell a reader about an object it cannot see.
pub fn summary_names(
    state: &State,
    acting: Id,
    call: &SpaceManagementCall,
) -> (Option<String>, Option<String>) {
    match call {
        SpaceManagementCall::UpdateBot(arguments) => (
            state
                .owned_bot(arguments.bot, acting)
                .map(|bot| bot.name.clone()),
            None,
        ),
        SpaceManagementCall::DeleteBot { bot } => (
            state.owned_bot(*bot, acting).map(|bot| bot.name.clone()),
            None,
        ),
        SpaceManagementCall::AddGroupMember(arguments)
        | SpaceManagementCall::RemoveGroupMember(arguments) => {
            let Some(group) = managed_group(state, arguments.group, acting) else {
                return (None, None);
            };
            (
                Some(group.name.clone()),
                Some(member_name(state, acting, arguments.member)),
            )
        }
        SpaceManagementCall::SetGroupGrant(arguments) => {
            let Some(group) = managed_group(state, arguments.group, acting) else {
                return (None, None);
            };
            (
                Some(group.name.clone()),
                Some(principal_name(state, acting, arguments.principal)),
            )
        }
        SpaceManagementCall::RevokeGroupGrant(arguments) => {
            let Some(group) = managed_group(state, arguments.group, acting) else {
                return (None, None);
            };
            (
                Some(group.name.clone()),
                Some(principal_name(state, acting, arguments.principal)),
            )
        }
        SpaceManagementCall::SubscribeGroupBot(arguments) => {
            let Some(group) = managed_group(state, arguments.group, acting) else {
                return (None, None);
            };
            let bot = state
                .can_use_bot(arguments.bot, acting)
                .map(|bot| bot.name.clone());
            (Some(group.name.clone()), bot)
        }
        SpaceManagementCall::UpdateBoard(arguments) => board_summary(
            state,
            acting,
            arguments.board,
            first_board_principal(arguments),
        ),
        SpaceManagementCall::UpdateGroup(arguments) => (
            managed_group(state, arguments.group, acting).map(|group| group.name.clone()),
            None,
        ),
        SpaceManagementCall::DeleteBoard { board } => board_summary(state, acting, *board, None),
        SpaceManagementCall::RouteToBoard(arguments) => {
            let (name, target) = board_summary(state, acting, arguments.board, None);
            if name.is_some() {
                (name, target)
            } else {
                (
                    state
                        .groups
                        .get(&arguments.board)
                        .filter(|group| group.grants().can_read(acting))
                        .map(|group| group.name.clone()),
                    None,
                )
            }
        }
        SpaceManagementCall::GrantComputer(arguments)
        | SpaceManagementCall::UngrantComputer(arguments) => (
            owned_computer_name(state, acting, arguments.computer),
            state
                .owned_bot(arguments.bot, acting)
                .map(|bot| bot.name.clone()),
        ),
        SpaceManagementCall::MoveBot(arguments) => (
            state
                .owned_bot(arguments.bot, acting)
                .map(|bot| bot.name.clone()),
            None,
        ),
        SpaceManagementCall::AddComputer(_) | SpaceManagementCall::AddSshComputer(_) => {
            (None, None)
        }
        SpaceManagementCall::CreateInvitation(arguments) => {
            invite_summary_name(state, acting, arguments)
        }
        SpaceManagementCall::UpdateComputer(arguments) => {
            (owned_computer_name(state, acting, arguments.computer), None)
        }
        SpaceManagementCall::InstallMcpUrl(arguments) => (
            arguments
                .bot
                .and_then(|bot| state.owned_bot(bot, acting))
                .map(|bot| bot.name.clone()),
            None,
        ),
        SpaceManagementCall::ListMembers => (None, None),
        SpaceManagementCall::CreateBoard(_) | SpaceManagementCall::CreateBot(_) => (None, None),
        SpaceManagementCall::ListBots
        | SpaceManagementCall::ListComputers
        | SpaceManagementCall::ListGroups
        | SpaceManagementCall::ListBoards
        | SpaceManagementCall::ReadBoard(_)
        | SpaceManagementCall::ReadContext(_)
        | SpaceManagementCall::ListCapabilities
        | SpaceManagementCall::Info
        | SpaceManagementCall::AttentionSummary
        | SpaceManagementCall::CreateGroup(_) => (None, None),
    }
}

/// Returns the landing container name an invitation names, when the acting
/// User manages it.
fn invite_summary_name(
    state: &State,
    acting: Id,
    arguments: &CreateInvitationArguments,
) -> (Option<String>, Option<String>) {
    match (arguments.landing_kind.as_deref(), arguments.landing_id) {
        (Some("board"), Some(board)) => (
            state
                .reads_board(board, acting)
                .filter(|view| view.grants().can_manage(acting))
                .map(|view| view.name.clone()),
            None,
        ),
        (Some("group"), Some(group)) => (
            managed_group(state, group, acting).map(|view| view.name.clone()),
            None,
        ),
        (Some("bot"), Some(bot)) => (
            state.owned_bot(bot, acting).map(|view| view.name.clone()),
            None,
        ),
        _ => (None, None),
    }
}

/// Returns the Group the acting User manages, when it exists.
fn managed_group(state: &State, group: Id, acting: Id) -> Option<&neha_record::state::GroupView> {
    state
        .groups
        .get(&group)
        .filter(|group| manages_group(state, group.id, acting))
}

/// Reads a Board's name and one Grant principal for the card.
fn board_summary(
    state: &State,
    acting: Id,
    board: Id,
    principal: Option<GroupPrincipal>,
) -> (Option<String>, Option<String>) {
    let board = state
        .boards
        .get(&board)
        .filter(|board| state.reads_board(board.board, acting).is_some());
    let Some(board) = board else {
        return (None, None);
    };
    (
        Some(board.name.clone()),
        principal.map(|principal| principal_name(state, acting, principal)),
    )
}

/// Returns the one Grant change a Board update names, when it names one.
fn first_board_principal(arguments: &UpdateBoardArguments) -> Option<GroupPrincipal> {
    if arguments.grants.len() == 1 {
        return Some(arguments.grants[0].principal);
    }
    if arguments.revoke_grants.len() == 1 {
        return Some(arguments.revoke_grants[0]);
    }
    None
}

/// Returns a User's display name, or its identifier when it left the Space.
pub fn user_name(state: &State, user: Id) -> String {
    state
        .users
        .get(&user)
        .map_or_else(|| user.to_string(), |user| user.display_name.clone())
}

/// Returns a Bot's name only when the acting User may use it.
pub fn visible_bot_name(state: &State, acting: Id, bot: Id) -> String {
    state
        .can_use_bot(bot, acting)
        .map_or_else(|| bot.to_string(), |view| view.name.clone())
}

/// Returns a Computer's name only when the acting User owns it.
pub fn owned_computer_name(state: &State, acting: Id, computer: Id) -> Option<String> {
    state
        .computers
        .get(&computer)
        .filter(|view| view.owner == acting)
        .map(|view| view.name.clone())
}

/// Returns a Computer's name when the acting User owns it, or its identifier.
pub fn visible_computer_name(state: &State, acting: Id, computer: Id) -> String {
    owned_computer_name(state, acting, computer).unwrap_or_else(|| computer.to_string())
}

/// Returns a principal as a card label, naming its kind.
pub fn principal_label(state: &State, acting: Id, principal: GroupPrincipal) -> String {
    match principal {
        GroupPrincipal::User { id } => format!("User {:?}", user_name(state, id)),
        GroupPrincipal::Bot { id } => format!("Bot {:?}", visible_bot_name(state, acting, id)),
        GroupPrincipal::Everyone => "Everyone".to_owned(),
    }
}

/// Returns whether the acting User manages a Group.
fn manages_group(state: &State, group: Id, acting: Id) -> bool {
    state
        .group_role(group, acting)
        .is_some_and(|role| role.includes(neha::record::GroupRole::Manage))
}
