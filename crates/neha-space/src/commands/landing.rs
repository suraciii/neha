//! Shared invitation landing-target validation and grant application.
//!
//! The HTTP invitation endpoints, the Bot invite tool, and the membership
//! provisioning path all share these rules so an invitation names a target the
//! caller may manage, and accepting it grants the minimum collaboration role
//! exactly once without ever downgrading an existing Grant.

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{GroupMemberRef, GroupRole};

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
            Ok(group.name.clone())
        }
        _ => Err(ApiError::invalid_argument(
            "an invitation landing kind is board or group",
        )),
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
    if kind != LANDING_KIND_BOARD && kind != LANDING_KIND_GROUP {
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
    // Serialize the snapshot and the Grant with other management writes so a
    // concurrent change cannot slip between the check and the handler.
    let _management = plane.locks.management().await;
    // Read the snapshot that decides whether any Grant is owed.
    enum Grant {
        Board,
        Group,
    }
    let grant = {
        let state = plane
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.users.contains_key(&inviter.id) || !state.users.contains_key(&invitee.id) {
            return Ok(());
        }
        match kind {
            LANDING_KIND_BOARD => {
                let Some(board) = state.reads_board(id, inviter.id) else {
                    return Ok(());
                };
                if board.archived || !board.grants().can_manage(inviter.id) {
                    return Ok(());
                }
                if board.owner == invitee.id || board.grants().can_post(invitee.id) {
                    return Ok(());
                }
                Grant::Board
            }
            LANDING_KIND_GROUP => {
                let Some(group) = state.groups.get(&id) else {
                    return Ok(());
                };
                let manages = state
                    .group_role(id, inviter.id)
                    .is_some_and(|role| role.includes(GroupRole::Manage));
                if !manages {
                    return Ok(());
                }
                // An explicit membership record is the Group's own answer and an
                // invitation never rewrites or widens it, so an existing Read
                // Grant stays Read. Only someone with no explicit record and no
                // Post through Everyone (or a private Group's None) receives the
                // minimal Post Grant here.
                let holds_explicit = group
                    .members
                    .iter()
                    .any(|member| member.member == GroupMemberRef::User { id: invitee.id });
                let reaches_post = state
                    .group_role(id, invitee.id)
                    .is_some_and(|role| role.includes(GroupRole::Post));
                if holds_explicit || reaches_post {
                    return Ok(());
                }
                Grant::Group
            }
            _ => return Ok(()),
        }
    };
    let account: Account = match plane.acting_account(inviter.id) {
        Ok(account) => account,
        Err(error) if error.code() == ErrorCode::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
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
    let mut context = plane.context(command);
    context.management_held = true;
    // A closed or frozen Space, or an inactive inviter that raced the read
    // above, skips the Grant; the member has still joined safely.
    if crate::commands::admit_write_gate(&context, inviter.id, true, false)
        .await
        .is_err()
    {
        return Ok(());
    }
    let result = match grant {
        Grant::Board => crate::commands::board_grant_landing(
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
        Grant::Group => crate::commands::group_member_add(
            &context,
            &account,
            command,
            fingerprint,
            id,
            GroupMemberRef::User { id: invitee.id },
        )
        .await
        .map(|_| ()),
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
