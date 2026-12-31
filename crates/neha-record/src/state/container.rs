//! Conversation containers and the Grants shared by Groups and standalone Boards.

use neha::id::Id;
use neha::record::{GroupMemberRef, GroupRole};

use super::{BoardView, GroupMemberView, GroupView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContainerKind {
    Chat,
    Group,
    Board,
}

/// A borrowed Grant table, independent of how a Bot subscribes to Messages.
pub struct GrantTable<'a> {
    pub owner: Id,
    pub members: &'a [GroupMemberView],
    pub everyone: Option<GroupRole>,
}

impl GrantTable<'_> {
    fn explicit_role(&self, principal: GroupMemberRef) -> Option<GroupRole> {
        self.members
            .iter()
            .find(|grant| grant.member == principal)
            .map(|grant| grant.role)
    }

    /// Everyone can widen a User's Grant but cannot narrow it.
    pub fn user_role(&self, account: Id) -> Option<GroupRole> {
        if account == self.owner {
            return Some(GroupRole::Manage);
        }
        self.explicit_role(GroupMemberRef::User { id: account })
            .max(self.everyone)
    }

    /// Everyone never covers a Bot.
    pub fn bot_role(&self, bot: Id) -> Option<GroupRole> {
        self.explicit_role(GroupMemberRef::Bot { id: bot })
    }

    pub fn can_read(&self, account: Id) -> bool {
        self.user_role(account)
            .is_some_and(|role| role.includes(GroupRole::Read))
    }

    pub fn can_post(&self, account: Id) -> bool {
        self.user_role(account)
            .is_some_and(|role| role.includes(GroupRole::Post))
    }

    pub fn can_manage(&self, account: Id) -> bool {
        self.user_role(account)
            .is_some_and(|role| role.includes(GroupRole::Manage))
    }

    /// A Bot Grant does not share a container with another User.
    pub fn is_shared(&self) -> bool {
        self.everyone.is_some()
            || self.members.iter().any(
                |grant| matches!(grant.member, GroupMemberRef::User { id } if id != self.owner),
            )
    }

    /// The deletion snapshot always includes the Owner, even without a roster row.
    pub fn user_ids(&self) -> Vec<Id> {
        let mut ids = vec![self.owner];
        ids.extend(self.members.iter().filter_map(|grant| match grant.member {
            GroupMemberRef::User { id } if id != self.owner => Some(id),
            _ => None,
        }));
        ids.sort_unstable();
        ids
    }
}

/// Access to the same Grant rules from either wire view.
pub trait HasGrants {
    fn grants(&self) -> GrantTable<'_>;
}

impl HasGrants for GroupView {
    fn grants(&self) -> GrantTable<'_> {
        GrantTable {
            owner: self.owner,
            members: &self.members,
            everyone: self.everyone,
        }
    }
}

impl HasGrants for BoardView {
    fn grants(&self) -> GrantTable<'_> {
        GrantTable {
            owner: self.owner,
            members: &self.members,
            everyone: self.everyone,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::{bot_chat, event};
    use crate::state::{ChatStatus, OverlayState, State, StateAccess, apply_event};
    use neha::record::{Author, EventKind};
    use neha::time::Timestamp;
    use serde_json::json;

    fn grant(member: GroupMemberRef, role: GroupRole) -> GroupMemberView {
        GroupMemberView {
            member,
            added_by: None,
            role,
            subscription: None,
        }
    }

    fn board(owner: Id, bot: Id) -> BoardView {
        BoardView {
            board: Id::new(),
            owner,
            name: "Launch".to_owned(),
            description: None,
            claimants: Vec::new(),
            tags: Vec::new(),
            created: Timestamp::UNIX_EPOCH,
            standalone: true,
            members: vec![grant(GroupMemberRef::Bot { id: bot }, GroupRole::Post)],
            everyone: None,
            archived: false,
            canvas: None,
            canvas_present: Some(false),
            deleted_bots: Vec::new(),

            has_archived_tasks: None,
        }
    }

    #[test]
    fn chat_ownership_is_not_a_group_role_or_permission_to_use_the_bot() {
        let mut state = State::default();
        let (owner, other, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
        bot_chat(&mut state, owner, bot, chat, Id::new());
        assert_eq!(state.container_kind(chat), Some(ContainerKind::Chat));
        assert_eq!(state.container_role(chat, owner), Some(GroupRole::Manage));
        assert_eq!(state.group_role(chat, owner), None);
        assert_eq!(state.container_role(chat, other), None);
        assert_eq!(state.bot_container_role(chat, bot), None);
        assert!(!state.container_archived(chat));
        assert!(state.reads_conversation(chat, owner));
        assert!(state.can_act_in_conversation(chat, bot, owner));
        assert!(!state.can_act_in_conversation(chat, Id::new(), owner));
        assert!(!state.reads_conversation(chat, other));

        state.bots.remove(&bot);
        assert!(state.reads_container(chat, owner));
        assert!(!state.reads_conversation(chat, owner));
        assert!(!state.can_act_in_conversation(chat, bot, owner));
    }

    #[test]
    fn groups_and_boards_share_user_and_bot_grant_rules_but_not_group_authority() {
        let mut state = State::default();
        let (owner, reader, writer, bot) = (Id::new(), Id::new(), Id::new(), Id::new());
        let mut view = board(owner, bot);
        view.everyone = Some(GroupRole::Read);
        view.members
            .push(grant(GroupMemberRef::User { id: writer }, GroupRole::Post));
        let board = view.board;
        let group = Id::new();
        state.groups.insert(
            group,
            GroupView {
                description: None,
                id: group,
                owner,
                name: "Team".to_owned(),
                created: Timestamp::UNIX_EPOCH,
                members: view.members.clone(),
                everyone: view.everyone,
                status: ChatStatus::Idle,
                active_runs: Vec::new(),
                deleted_bots: Vec::new(),
                board_id: None,
                archived: false,
                background: None,
                canvas: None,
                canvas_present: None,
                last_message_preview: None,

                has_archived_tasks: None,
            },
        );
        state.boards.insert(board, view);

        for (id, kind) in [(group, ContainerKind::Group), (board, ContainerKind::Board)] {
            assert_eq!(state.container_kind(id), Some(kind));
            assert_eq!(state.container_role(id, owner), Some(GroupRole::Manage));
            assert_eq!(state.container_role(id, reader), Some(GroupRole::Read));
            assert_eq!(state.container_role(id, writer), Some(GroupRole::Post));
            assert_eq!(state.bot_container_role(id, bot), Some(GroupRole::Post));
            assert_eq!(state.bot_container_role(id, writer), None);
            assert!(state.reads_conversation(id, reader));
            assert!(!state.can_act_in_conversation(id, bot, reader));
            assert!(!state.can_act_in_conversation(id, Id::new(), writer));
            assert!(state.can_act_in_conversation(id, bot, writer));
            assert!(!state.container_archived(id));
        }
        assert_eq!(state.group_role(board, owner), None);
        assert_eq!(state.bot_role(board, bot), None);
        assert!(!state.user_in_group(board, writer));

        state.boards.get_mut(&board).unwrap().archived = true;
        assert!(state.container_archived(board));
        assert!(!state.can_act_in_conversation(board, bot, writer));
        assert!(state.reads_container(board, writer));
        assert!(state.reads_conversation(board, writer));
    }

    #[test]
    fn only_another_user_or_everyone_shares_a_board() {
        let owner = Id::new();
        let reader = Id::new();
        let mut view = board(owner, Id::new());
        assert!(!view.grants().is_shared());
        view.members
            .push(grant(GroupMemberRef::User { id: owner }, GroupRole::Manage));
        assert!(!view.grants().is_shared());
        view.everyone = Some(GroupRole::Read);
        assert!(view.grants().is_shared());
        view.everyone = None;
        view.members
            .push(grant(GroupMemberRef::User { id: reader }, GroupRole::Read));
        assert!(view.grants().is_shared());
        view.everyone = Some(GroupRole::Post);
        assert!(view.grants().can_post(reader));
        assert!(!view.grants().can_manage(reader));
    }

    #[test]
    fn legacy_and_unknown_ids_confer_no_container_authority() {
        let mut state = State::default();
        let (owner, bot) = (Id::new(), Id::new());
        let mut view = board(owner, bot);
        let legacy = view.board;
        view.standalone = false;
        view.archived = true;
        view.everyone = Some(GroupRole::Post);
        state.boards.insert(legacy, view);
        for id in [legacy, Id::new()] {
            assert_eq!(state.container_kind(id), None);
            assert_eq!(state.container_role(id, owner), None);
            assert_eq!(state.bot_container_role(id, bot), None);
            assert!(!state.reads_container(id, owner));
            assert!(!state.container_archived(id));
            assert!(!state.reads_conversation(id, owner));
            assert!(!state.can_act_in_conversation(id, bot, owner));
        }
    }

    #[test]
    fn only_an_explicit_standalone_record_creates_a_container_in_an_overlay() {
        let state = State::default();
        let mut overlay = OverlayState::new(&state);
        let (owner, legacy, standalone) = (Id::new(), Id::new(), Id::new());
        let mut data = json!({
            "board": legacy, "owner": owner, "name": "Board", "claimants": [], "tags": [],
        });
        apply_event(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
            &event(
                EventKind::BoardCreated,
                Author::User(owner),
                data.clone(),
                1,
            ),
        )
        .unwrap();
        data["board"] = json!(standalone);
        data["standalone"] = json!(true);
        apply_event(
            &mut overlay,
            &mut crate::state::ColdStore::complete(),
            &event(EventKind::BoardCreated, Author::User(owner), data, 2),
        )
        .unwrap();
        assert_eq!(overlay.container_kind(legacy), None);
        assert_eq!(
            overlay.container_kind(standalone),
            Some(ContainerKind::Board)
        );
        assert!(overlay.reads_container(standalone, owner));
    }
}
