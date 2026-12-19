//! Shared invitation landing validation and grant application.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, GroupRole};
use neha::role::Role;
use serde_json::json;

use super::super::fixtures::TestSpace;
use super::test_support::{seed_board, seed_group};
use crate::commands::landing::{apply_invitation_landing, validate_landing_target};
use crate::seam::DELEGATED_ISSUER;
use neha_record::state::HasGrants;

async fn delegated_people(space: &TestSpace) -> (Id, Id, Id) {
    let inviter = space
        .plane
        .identity
        .create_delegated_account(DELEGATED_ISSUER, "subject-inviter", "Ada", Role::Owner)
        .await
        .unwrap()
        .id;
    let invitee = space
        .plane
        .identity
        .create_delegated_account(DELEGATED_ISSUER, "subject-invitee", "Li", Role::Member)
        .await
        .unwrap()
        .id;
    let bystander = space
        .plane
        .identity
        .create_delegated_account(DELEGATED_ISSUER, "subject-bystander", "Wang", Role::Member)
        .await
        .unwrap()
        .id;
    space
        .record(
            Id::new(),
            "landing-people",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(inviter),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(invitee),
                    json!({"display_name": "Li", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(bystander),
                    json!({"display_name": "Wang", "is_admin": false}),
                ),
            ],
            json!({}),
        )
        .await;
    (inviter, invitee, bystander)
}

#[tokio::test]
async fn validate_landing_target_checks_management_and_archive_state() {
    {
        let space = TestSpace::open().await;
        let (inviter, invitee, bystander) = delegated_people(&space).await;
        let board = seed_board(
            &space,
            inviter,
            "Launch",
            &[(invitee, "post"), (bystander, "post")],
        )
        .await;
        let archived = seed_board(&space, inviter, "Old", &[]).await;
        space
            .record(
                Id::new(),
                "archive-board",
                vec![EventDraft::new(
                    EventKind::BoardArchived,
                    Author::User(inviter),
                    json!({"board": archived, "archived": true}),
                )],
                json!({}),
            )
            .await;
        let group = seed_group(&space, inviter, "Team", &[(invitee, "read")]).await;
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            validate_landing_target(&state, inviter, "board", board).unwrap(),
            "Launch"
        );
        assert_eq!(
            validate_landing_target(&state, inviter, "group", group).unwrap(),
            "Team"
        );
        assert_eq!(
            validate_landing_target(&state, invitee, "board", board)
                .unwrap_err()
                .code(),
            neha::error::ErrorCode::Forbidden,
            "a readable Board the User only posts in cannot land an invite"
        );
        assert_eq!(
            validate_landing_target(&state, invitee, "group", group)
                .unwrap_err()
                .code(),
            neha::error::ErrorCode::Forbidden
        );
        assert_eq!(
            validate_landing_target(&state, inviter, "board", Id::new())
                .unwrap_err()
                .code(),
            neha::error::ErrorCode::NotFound
        );
        assert_eq!(
            validate_landing_target(&state, inviter, "board", archived)
                .unwrap_err()
                .code(),
            neha::error::ErrorCode::InvalidArgument
        );
        assert_eq!(
            validate_landing_target(&state, inviter, "group", Id::new())
                .unwrap_err()
                .code(),
            neha::error::ErrorCode::NotFound
        );
        assert_eq!(
            validate_landing_target(&state, inviter, "chat", board)
                .unwrap_err()
                .code(),
            neha::error::ErrorCode::InvalidArgument
        );
    }
}

#[tokio::test]
async fn apply_invitation_landing_grants_once_and_never_downgrades() {
    let space = TestSpace::open().await;
    let (inviter, invitee, bystander) = delegated_people(&space).await;
    let board = seed_board(&space, inviter, "Launch", &[]).await;
    let invitation = Id::new();
    apply_invitation_landing(
        &space.plane,
        invitation,
        "subject-inviter",
        "subject-invitee",
        "board",
        board,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert!(
            state.boards.get(&board).unwrap().grants().can_post(invitee),
            "landing grants Board Post"
        );
    }
    apply_invitation_landing(
        &space.plane,
        invitation,
        "subject-inviter",
        "subject-invitee",
        "board",
        board,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let grants = state
            .boards
            .get(&board)
            .unwrap()
            .members
            .iter()
            .filter(|grant| grant.member == neha::record::GroupMemberRef::User { id: invitee })
            .count();
        assert_eq!(grants, 1, "a second application adds no second Grant");
    }

    // An existing higher role is never reduced.
    let managed = seed_board(&space, inviter, "Managed", &[(invitee, "manage")]).await;
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "board",
        managed,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert!(
            state
                .boards
                .get(&managed)
                .unwrap()
                .grants()
                .can_manage(invitee),
            "the existing Manage role survives"
        );
    }

    // A deleted or unmanaged target, or an inviter without manage, is skipped.
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "board",
        Id::new(),
    )
    .await
    .unwrap();
    let foreign = seed_board(&space, bystander, "Foreign", &[]).await;
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "board",
        foreign,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert!(
            !state
                .boards
                .get(&foreign)
                .unwrap()
                .grants()
                .can_post(invitee)
        );
    }

    // Groups receive the minimal Post role once and keep any existing role.
    let group = seed_group(&space, inviter, "Team", &[]).await;
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "group",
        group,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.group_role(group, invitee),
            Some(GroupRole::Post),
            "landing grants Group Post"
        );
    }
    let read_only = seed_group(&space, inviter, "Readers", &[(invitee, "read")]).await;
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "group",
        read_only,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.group_role(read_only, invitee),
            Some(GroupRole::Read),
            "an existing role is not replaced or widened"
        );
    }

    // An inviter who left the Space leaves the invitee safely joined only.
    let left = seed_board(&space, inviter, "After Leave", &[]).await;
    {
        let mut state = space.plane.state.write().unwrap();
        state.users.remove(&inviter);
    }
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "board",
        left,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert!(!state.boards.get(&left).unwrap().grants().can_post(invitee));
    }
}

#[tokio::test]
async fn landing_board_grant_rechecks_archived_and_existing_roles_under_locks() {
    let space = TestSpace::open().await;
    let (inviter, invitee, _) = delegated_people(&space).await;
    let account = space.plane.acting_account(inviter).unwrap();

    // A Board that was still open at the snapshot is archived before the
    // grant reaches its locks: the grant handler re-reads state under those
    // locks and refuses to touch the archived Board.
    let archived = seed_board(&space, inviter, "Archived", &[]).await;
    {
        let state = space.plane.state.read().unwrap();
        assert!(
            validate_landing_target(&state, inviter, "board", archived).is_ok(),
            "the pre-archive snapshot accepted the landing target"
        );
    }
    space
        .record(
            Id::new(),
            "archive-between-snapshot-and-grant",
            vec![EventDraft::new(
                EventKind::BoardArchived,
                Author::User(inviter),
                json!({"board": archived, "archived": true}),
            )],
            json!({}),
        )
        .await;
    let command = Id::new();
    let context = space.plane.context(command);
    let Err(refused) = crate::commands::board_grant_landing(
        crate::commands::CommandEnvelope {
            context: &context,
            account: &account,
            command_id: command,
            fingerprint: "landing-archive-test".to_owned(),
        },
        archived,
        invitee,
    )
    .await
    else {
        panic!("an archived Board takes no landing grant");
    };
    assert_eq!(refused.code(), neha::error::ErrorCode::Conflict);
    {
        let state = space.plane.state.read().unwrap();
        let board = state.boards.get(&archived).unwrap();
        assert!(
            !board
                .members
                .iter()
                .any(|grant| grant.member == neha::record::GroupMemberRef::User { id: invitee }),
            "no Grant lands on an archived Board"
        );
    }

    // An existing higher role is never overwritten with Post.
    let managed = seed_board(&space, inviter, "Managed", &[(invitee, "manage")]).await;
    let command = Id::new();
    let context = space.plane.context(command);
    let Err(refused) = crate::commands::board_grant_landing(
        crate::commands::CommandEnvelope {
            context: &context,
            account: &account,
            command_id: command,
            fingerprint: "landing-manage-test".to_owned(),
        },
        managed,
        invitee,
    )
    .await
    else {
        panic!("an existing Manage role takes no Post landing grant");
    };
    assert_eq!(refused.code(), neha::error::ErrorCode::Conflict);
    {
        let state = space.plane.state.read().unwrap();
        assert!(
            state
                .boards
                .get(&managed)
                .unwrap()
                .grants()
                .can_manage(invitee),
            "the Manage role is preserved"
        );
    }
    let posted = seed_board(&space, inviter, "Posted", &[(invitee, "post")]).await;
    let command = Id::new();
    let context = space.plane.context(command);
    let Err(refused) = crate::commands::board_grant_landing(
        crate::commands::CommandEnvelope {
            context: &context,
            account: &account,
            command_id: command,
            fingerprint: "landing-post-test".to_owned(),
        },
        posted,
        invitee,
    )
    .await
    else {
        panic!("an existing Post role takes no second landing grant");
    };
    assert_eq!(refused.code(), neha::error::ErrorCode::Conflict);
    {
        let state = space.plane.state.read().unwrap();
        let count = state
            .boards
            .get(&posted)
            .unwrap()
            .members
            .iter()
            .filter(|grant| grant.member == neha::record::GroupMemberRef::User { id: invitee })
            .count();
        assert_eq!(count, 1, "the existing Post Grant is not duplicated");
    }

    // A repeated application of the same command replays successfully once.
    let fresh = seed_board(&space, inviter, "Fresh", &[]).await;
    let command = Id::new();
    let context = space.plane.context(command);
    let envelope = || crate::commands::CommandEnvelope {
        context: &context,
        account: &account,
        command_id: command,
        fingerprint: "landing-fresh-test".to_owned(),
    };
    crate::commands::board_grant_landing(envelope(), fresh, invitee)
        .await
        .expect("the first landing grant commits");
    crate::commands::board_grant_landing(envelope(), fresh, invitee)
        .await
        .expect("the deterministic retry replays");
    {
        let state = space.plane.state.read().unwrap();
        let grants = state
            .boards
            .get(&fresh)
            .unwrap()
            .members
            .iter()
            .filter(|grant| grant.member == neha::record::GroupMemberRef::User { id: invitee })
            .count();
        assert_eq!(grants, 1, "the retry records one Grant");
    }
}
