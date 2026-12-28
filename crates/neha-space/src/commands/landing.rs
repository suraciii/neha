//! Shared invitation landing-target validation and grant application.
//!
//! The HTTP invitation endpoints, the Bot invite tool, and the membership
//! provisioning path all share these rules so an invitation names a target the
//! caller may manage, and accepting it grants the minimum collaboration role
//! exactly once without ever downgrading an existing Grant.

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{BotAccess, GroupMemberRef, GroupRole};

use crate::commands::CommandEnvelope;
use crate::commands::plane::CommandPlane;
use crate::error::ApiError;
use crate::identity::Account;
use crate::seam::DELEGATED_ISSUER;
use neha_record::state::{HasGrants, State};

/// The landing kind of a Board target.
pub(crate) const LANDING_KIND_BOARD: &str = "board";
/// The landing kind of a Group target.
pub(crate) const LANDING_KIND_GROUP: &str = "group";
/// The landing kind of a Bot target.
pub(crate) const LANDING_KIND_BOT: &str = "bot";

/// Checks that a landing target exists, is not archived, and the acting User
/// manages it; returns the target's readable title.
pub(crate) fn validate_landing_target(
    state: &State,
    acting: Id,
    kind: &str,
    id: Id,
) -> Result<String, ApiError> {
    match kind {
        LANDING_KIND_BOARD => {
            let Some(board) = state.reads_board(id, acting) else {
                return Err(ApiError::not_found("no such Board"));
            };
            if !board.grants().can_manage(acting) {
                return Err(ApiError::forbidden(
                    "only a Board manager may name it as an invitation target",
                ));
            }
            if board.archived {
                return Err(ApiError::invalid_argument(
                    "an archived Board cannot be an invitation target",
                ));
            }
            Ok(board.name.clone())
        }
        LANDING_KIND_GROUP => {
            let Some(group) = state.groups.get(&id) else {
                return Err(ApiError::not_found("no such Group"));
            };
            let manages = state
                .group_role(id, acting)
                .is_some_and(|role| role.includes(GroupRole::Manage));
            if !manages {
                return Err(ApiError::forbidden(
                    "only a Group manager may name it as an invitation target",
                ));
            }
            if group.archived {
                return Err(ApiError::invalid_argument(
                    "an archived Group cannot be an invitation target",
                ));
            }
            Ok(group.name.clone())
        }
        LANDING_KIND_BOT => {
            let Some(bot) = state.owned_bot(id, acting) else {
                return Err(ApiError::not_found("no such Bot"));
            };
            if state.primary_bot(acting) == Some(id) || state.manages_space(id, acting) {
                return Err(ApiError::forbidden("Primary Bot cannot be shared"));
            }
            if crate::model::personal::uses(state, bot) {
                return Err(ApiError::invalid_argument(
                    "this Bot uses a Personal Model and cannot be shared; switch it to a Space or Deployment Model first",
                ));
            }
            Ok(bot.name.clone())
        }
        _ => Err(ApiError::invalid_argument(
            "an invitation landing kind is board, group, or bot",
        )),
    }
}

/// The minimal collaboration Grant an accepted invitation owes on a landing
/// target, decided purely from the current Space state snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LandingGrant {
    Board,
    Group,
    Bot,
}

/// Decides whether an accepted invitation owes a minimal Post Grant on `id`.
///
/// Returns `None` whenever either user is absent, the target is missing or
/// archived, the inviter no longer manages the target, or the invitee already
/// holds a Grant that must not be downgraded, duplicated, or (for explicit
/// Group `Read` Grants) widened.
fn decide_landing_grant(
    state: &State,
    inviter: Id,
    invitee: Id,
    kind: &str,
    id: Id,
) -> Option<LandingGrant> {
    if !state.users.contains_key(&inviter) || !state.users.contains_key(&invitee) {
        return None;
    }
    match kind {
        LANDING_KIND_BOARD => {
            let board = state.reads_board(id, inviter)?;
            if board.archived || !board.grants().can_manage(inviter) {
                return None;
            }
            if board.owner == invitee || board.grants().can_post(invitee) {
                return None;
            }
            Some(LandingGrant::Board)
        }
        LANDING_KIND_GROUP => {
            let group = state.groups.get(&id)?;
            let manages = state
                .group_role(id, inviter)
                .is_some_and(|role| role.includes(GroupRole::Manage));
            if group.archived || !manages {
                return None;
            }
            // An explicit membership record is the Group's own answer and an
            // invitation never rewrites or widens it, so an existing Read
            // Grant stays Read. Only someone with no explicit record and no
            // Post through Everyone (or a private Group's None) receives the
            // minimal Post Grant here.
            let holds_explicit = group
                .members
                .iter()
                .any(|member| member.member == GroupMemberRef::User { id: invitee });
            let reaches_post = state
                .group_role(id, invitee)
                .is_some_and(|role| role.includes(GroupRole::Post));
            if holds_explicit || reaches_post {
                return None;
            }
            Some(LandingGrant::Group)
        }
        LANDING_KIND_BOT => {
            let bot = state.owned_bot(id, inviter)?;
            if inviter == invitee
                || state.primary_bot(inviter) == Some(id)
                || state.manages_space(id, inviter)
                || crate::model::personal::uses(state, bot)
            {
                return None;
            }
            match &bot.access {
                BotAccess::Everyone => None,
                BotAccess::Named { users } if users.contains(&invitee) => None,
                BotAccess::Named { .. } | BotAccess::OwnerOnly => Some(LandingGrant::Bot),
            }
        }
        _ => None,
    }
}

/// Applies an accepted invitation's minimal collaboration Grant once.
///
/// An inviter who is no longer an active member or manager, a deleted or
/// archived target, and an invitee who already holds a Grant are safe no-ops.
/// A real storage failure is returned so a Cluster provision can retry; every
/// conflicting or stale state is skipped without blocking the membership.
pub(crate) async fn apply_invitation_landing(
    plane: &CommandPlane,
    invitation_id: Id,
    inviter_subject: &str,
    invitee_subject: &str,
    kind: &str,
    id: Id,
) -> Result<(), ApiError> {
    if kind != LANDING_KIND_BOARD && kind != LANDING_KIND_GROUP && kind != LANDING_KIND_BOT {
        return Ok(());
    }
    let Some(inviter) = plane
        .identity
        .delegated_account(DELEGATED_ISSUER, inviter_subject)
        .await
        .map_err(crate::error::identity_error)?
    else {
        return Ok(());
    };
    let Some(invitee) = plane
        .identity
        .delegated_account(DELEGATED_ISSUER, invitee_subject)
        .await
        .map_err(crate::error::identity_error)?
    else {
        return Ok(());
    };
    if !plane.delegated_member_active(inviter.id).await? {
        return Ok(());
    }
    let command = Id::from_deterministic(
        0,
        &[
            b"invitation-landing",
            plane.space_id.as_bytes(),
            invitation_id.as_uuid().as_bytes(),
            kind.as_bytes(),
            id.as_uuid().as_bytes(),
            invitee.id.as_uuid().as_bytes(),
        ],
    );
    let fingerprint = format!(
        "invitation-landing:{invitation_id}:{kind}:{id}:{}",
        invitee.id
    );
    // Bot access mutations acquire `roles` first in the global lock order
    // (`roles` -> `management` -> `approvals`), so dispatch directly into
    // `bot_grant_landing` without holding `management`.
    if kind == LANDING_KIND_BOT {
        let should_grant = {
            let state = plane
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            decide_landing_grant(&state, inviter.id, invitee.id, kind, id).is_some()
        };
        if !should_grant {
            return Ok(());
        }
        let account: Account = match plane.acting_account(inviter.id) {
            Ok(account) => account,
            Err(error) if error.code() == ErrorCode::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let context = plane.context(command);
        let result = crate::commands::bots::bot_grant_landing(
            &context,
            &account,
            command,
            fingerprint,
            id,
            invitee.id,
        )
        .await
        .map(|_| ());
        return match result {
            Ok(()) => Ok(()),
            Err(error) => skip_conflict(error),
        };
    }
    // Serialize the snapshot and the Grant with other management writes so a
    // concurrent change cannot slip between the check and the handler.
    let _management = plane.locks.management().await;
    // Read the snapshot that decides whether any Grant is owed.
    let grant = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let Some(grant) = decide_landing_grant(&state, inviter.id, invitee.id, kind, id) else {
            return Ok(());
        };
        grant
    };
    let account: Account = match plane.acting_account(inviter.id) {
        Ok(account) => account,
        Err(error) if error.code() == ErrorCode::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut context = plane.context(command);
    context.management_held = true;
    let result = match grant {
        LandingGrant::Board => crate::commands::board_grant_landing(
            CommandEnvelope {
                context: &context,
                account: &account,
                command_id: command,
                fingerprint,
            },
            id,
            invitee.id,
        )
        .await
        .map(|_| ()),
        LandingGrant::Group => crate::commands::group_member_add(
            &context,
            &account,
            command,
            fingerprint,
            id,
            GroupMemberRef::User { id: invitee.id },
        )
        .await
        .map(|_| ()),
        LandingGrant::Bot => unreachable!("bot landing is handled above"),
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) => skip_conflict(error),
    }
}

/// Treats a stale-state or replay refusal as a safe skip; storage failures
/// still propagate so Cluster provisioning retries.
fn skip_conflict(error: ApiError) -> Result<(), ApiError> {
    match error.code() {
        ErrorCode::InvalidArgument
        | ErrorCode::NotFound
        | ErrorCode::Forbidden
        | ErrorCode::Conflict
        | ErrorCode::IdempotencyConflict => Ok(()),
        _ => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use neha::error::ErrorCode;
    use neha::id::Id;
    use neha::record::{GroupMemberRef, GroupRole};
    use neha::role::Role;
    use neha::time::Timestamp;
    use neha_record::state::{BoardView, GroupMemberView, GroupView, State, UserView};
    use proptest::prelude::*;

    use super::{
        LANDING_KIND_BOARD, LANDING_KIND_GROUP, LandingGrant, decide_landing_grant,
        validate_landing_target,
    };

    fn add_user(state: &mut State, id: Id) {
        state.users.insert(
            id,
            UserView {
                id,
                display_name: "User".to_owned(),
                role: Role::Member,
                authenticator: false,
            },
        );
    }

    fn user_grant(id: Id, role: GroupRole) -> GroupMemberView {
        GroupMemberView {
            member: GroupMemberRef::User { id },
            added_by: None,
            role,
            subscription: None,
        }
    }

    fn make_board(
        board: Id,
        owner: Id,
        members: Vec<GroupMemberView>,
        everyone: Option<GroupRole>,
        archived: bool,
    ) -> BoardView {
        BoardView {
            board,
            owner,
            name: "Roadmap".to_owned(),
            description: None,
            claimants: Vec::new(),
            tags: Vec::new(),
            created: Timestamp::UNIX_EPOCH,
            standalone: true,
            members,
            everyone,
            archived,
            canvas: None,
            canvas_present: None,
            deleted_bots: Vec::new(),
        }
    }

    fn make_group(
        id: Id,
        owner: Id,
        members: Vec<GroupMemberView>,
        everyone: Option<GroupRole>,
        archived: bool,
    ) -> GroupView {
        GroupView {
            id,
            owner,
            name: "Design".to_owned(),
            description: None,
            created: Timestamp::UNIX_EPOCH,
            members,
            everyone,
            status: Default::default(),
            active_runs: Vec::new(),
            deleted_bots: Vec::new(),
            board_id: None,
            archived,
            canvas: None,
            canvas_present: None,
            background: None,
            last_message_preview: None,
        }
    }

    #[test]
    fn validate_landing_target_checks_existence_management_archive_and_kind() {
        let mut state = State::default();
        let owner = Id::new();
        let poster = Id::new();
        let outsider = Id::new();
        let board_id = Id::new();
        let archived_board_id = Id::new();
        let group_id = Id::new();
        let archived_group_id = Id::new();

        state.boards.insert(
            board_id,
            make_board(
                board_id,
                owner,
                vec![user_grant(poster, GroupRole::Post)],
                None,
                false,
            ),
        );
        state.boards.insert(
            archived_board_id,
            make_board(archived_board_id, owner, Vec::new(), None, true),
        );
        state.groups.insert(
            group_id,
            make_group(
                group_id,
                owner,
                vec![user_grant(poster, GroupRole::Post)],
                None,
                false,
            ),
        );
        state.groups.insert(
            archived_group_id,
            make_group(archived_group_id, owner, Vec::new(), None, true),
        );

        assert_eq!(
            validate_landing_target(&state, owner, LANDING_KIND_BOARD, board_id).unwrap(),
            "Roadmap"
        );
        assert_eq!(
            validate_landing_target(&state, outsider, LANDING_KIND_BOARD, board_id)
                .unwrap_err()
                .code(),
            ErrorCode::NotFound
        );
        assert_eq!(
            validate_landing_target(&state, poster, LANDING_KIND_BOARD, board_id)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );
        assert_eq!(
            validate_landing_target(&state, owner, LANDING_KIND_BOARD, archived_board_id)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidArgument
        );

        assert_eq!(
            validate_landing_target(&state, owner, LANDING_KIND_GROUP, group_id).unwrap(),
            "Design"
        );
        assert_eq!(
            validate_landing_target(&state, poster, LANDING_KIND_GROUP, group_id)
                .unwrap_err()
                .code(),
            ErrorCode::Forbidden
        );
        assert_eq!(
            validate_landing_target(&state, owner, LANDING_KIND_GROUP, archived_group_id)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidArgument
        );
        assert_eq!(
            validate_landing_target(&state, owner, LANDING_KIND_GROUP, Id::new())
                .unwrap_err()
                .code(),
            ErrorCode::NotFound
        );
        assert_eq!(
            validate_landing_target(&state, owner, "chat", group_id)
                .unwrap_err()
                .code(),
            ErrorCode::InvalidArgument
        );
    }

    #[test]
    fn decide_landing_grant_preserves_explicit_group_read_and_skips_archived_or_lost_manager() {
        let mut state = State::default();
        let owner = Id::new();
        let inviter = Id::new();
        let invitee = Id::new();
        add_user(&mut state, owner);
        add_user(&mut state, inviter);
        add_user(&mut state, invitee);

        let group_id = Id::new();
        state.groups.insert(
            group_id,
            make_group(
                group_id,
                owner,
                vec![
                    user_grant(inviter, GroupRole::Manage),
                    user_grant(invitee, GroupRole::Read),
                ],
                None,
                false,
            ),
        );
        assert_eq!(
            decide_landing_grant(&state, inviter, invitee, LANDING_KIND_GROUP, group_id),
            None,
            "explicit Read Grant on a Group must never be widened"
        );

        // Removing the explicit record allows the minimal Post Grant.
        state
            .groups
            .get_mut(&group_id)
            .unwrap()
            .members
            .retain(|m| m.member != GroupMemberRef::User { id: invitee });
        assert_eq!(
            decide_landing_grant(&state, inviter, invitee, LANDING_KIND_GROUP, group_id),
            Some(LandingGrant::Group)
        );

        // Archiving the Group makes the landing a no-op.
        state.groups.get_mut(&group_id).unwrap().archived = true;
        assert_eq!(
            decide_landing_grant(&state, inviter, invitee, LANDING_KIND_GROUP, group_id),
            None
        );
        state.groups.get_mut(&group_id).unwrap().archived = false;

        // Demoting the inviter from Manage to Post makes the landing a no-op.
        state.groups.get_mut(&group_id).unwrap().members[0].role = GroupRole::Post;
        assert_eq!(
            decide_landing_grant(&state, inviter, invitee, LANDING_KIND_GROUP, group_id),
            None
        );
    }

    #[derive(Clone, Copy, Debug)]
    enum RoleChoice {
        None,
        Read,
        Post,
        Manage,
    }

    impl RoleChoice {
        fn into_option(self) -> Option<GroupRole> {
            match self {
                Self::None => None,
                Self::Read => Some(GroupRole::Read),
                Self::Post => Some(GroupRole::Post),
                Self::Manage => Some(GroupRole::Manage),
            }
        }
    }

    fn role_choice() -> impl Strategy<Value = RoleChoice> {
        prop_oneof![
            Just(RoleChoice::None),
            Just(RoleChoice::Read),
            Just(RoleChoice::Post),
            Just(RoleChoice::Manage),
        ]
    }

    proptest! {
        #[test]
        fn decide_landing_grant_is_monotone_and_fail_closed_across_all_role_combinations(
            is_board in any::<bool>(),
            inviter_present in any::<bool>(),
            invitee_present in any::<bool>(),
            inviter_is_owner in any::<bool>(),
            invitee_is_owner in any::<bool>(),
            inviter_explicit in role_choice(),
            invitee_explicit in role_choice(),
            everyone in role_choice(),
            archived in any::<bool>(),
        ) {
            let mut state = State::default();
            let third_owner = Id::new();
            let inviter = Id::new();
            let invitee = Id::new();
            if inviter_present {
                add_user(&mut state, inviter);
            }
            if invitee_present {
                add_user(&mut state, invitee);
            }

            let owner = if inviter_is_owner {
                inviter
            } else if invitee_is_owner {
                invitee
            } else {
                third_owner
            };
            let mut members = Vec::new();
            if let Some(role) = inviter_explicit.into_option() {
                members.push(user_grant(inviter, role));
            }
            if let Some(role) = invitee_explicit.into_option() {
                members.push(user_grant(invitee, role));
            }

            let target_id = Id::new();
            let kind = if is_board {
                state.boards.insert(
                    target_id,
                    make_board(target_id, owner, members, everyone.into_option(), archived),
                );
                LANDING_KIND_BOARD
            } else {
                state.groups.insert(
                    target_id,
                    make_group(target_id, owner, members, everyone.into_option(), archived),
                );
                LANDING_KIND_GROUP
            };

            let decision = decide_landing_grant(&state, inviter, invitee, kind, target_id);

            let inviter_manages = inviter == owner
                || inviter_explicit.into_option() == Some(GroupRole::Manage)
                || everyone.into_option() == Some(GroupRole::Manage);
            let invitee_reaches_post = invitee == owner
                || invitee_explicit
                    .into_option()
                    .is_some_and(|r| r.includes(GroupRole::Post))
                || everyone
                    .into_option()
                    .is_some_and(|r| r.includes(GroupRole::Post));

            // Universal safety invariants:
            if !inviter_present || !invitee_present || !inviter_manages {
                prop_assert_eq!(decision, None);
            }
            if archived {
                prop_assert_eq!(decision, None);
            }
            if invitee_reaches_post {
                prop_assert_eq!(
                    decision,
                    None,
                    "landing must never downgrade Manage or re-grant Post"
                );
            }
            if !is_board && invitee_explicit.into_option().is_some() {
                prop_assert_eq!(
                    decision,
                    None,
                    "landing must never widen or rewrite an explicit Group Read Grant"
                );
            }

            // Exact decision check:
            let expected = if !inviter_present || !invitee_present || !inviter_manages || archived {
                None
            } else if is_board {
                (!invitee_reaches_post).then_some(LandingGrant::Board)
            } else {
                (invitee_explicit.into_option().is_none() && !invitee_reaches_post)
                    .then_some(LandingGrant::Group)
            };
            prop_assert_eq!(decision, expected);
        }
    }
}
