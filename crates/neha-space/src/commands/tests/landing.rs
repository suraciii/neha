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
    let context = space.plane.dispatch_context(command);
    let Err(refused) = crate::commands::board_grant_landing(
        crate::commands::CommandEnvelope {
            context: &context.board_env(),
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
    let context = space.plane.dispatch_context(command);
    let Err(refused) = crate::commands::board_grant_landing(
        crate::commands::CommandEnvelope {
            context: &context.board_env(),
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
    let context = space.plane.dispatch_context(command);
    let Err(refused) = crate::commands::board_grant_landing(
        crate::commands::CommandEnvelope {
            context: &context.board_env(),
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
    let context = space.plane.dispatch_context(command);
    let context = context.board_env();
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

#[tokio::test]
async fn landing_group_posts_to_everyone_readers_without_an_explicit_member() {
    let space = TestSpace::open().await;
    let (inviter, invitee, _) = delegated_people(&space).await;
    let everyone = |group| {
        EventDraft::new(
            EventKind::GroupGrantSet,
            Author::User(inviter),
            json!({
                "group": group,
                "principal": {"kind": "everyone"},
                "role": "read",
            }),
        )
    };

    // A public Group grants Everyone Read; a User invited without an explicit
    // membership record receives the minimal Post through landing.
    let public = seed_group(&space, inviter, "Public Readers", &[]).await;
    space
        .record(Id::new(), "public-read", vec![everyone(public)], json!({}))
        .await;
    let invitation = Id::new();
    apply_invitation_landing(
        &space.plane,
        invitation,
        "subject-inviter",
        "subject-invitee",
        "group",
        public,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let member = state
            .groups
            .get(&public)
            .unwrap()
            .members
            .iter()
            .find(|member| member.member == neha::record::GroupMemberRef::User { id: invitee })
            .expect("landing records the invitee as an explicit Post member");
        assert_eq!(member.role, GroupRole::Post);
        assert_eq!(
            member.added_by,
            Some(inviter),
            "the inviting manager is the adder"
        );
        assert_eq!(state.group_role(public, invitee), Some(GroupRole::Post));
    }
    // The same invitation replays, and a fresh invitation skips the now
    // explicit Post member: neither duplicates nor downgrades the record.
    apply_invitation_landing(
        &space.plane,
        invitation,
        "subject-inviter",
        "subject-invitee",
        "group",
        public,
    )
    .await
    .unwrap();
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "group",
        public,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let grants = state
            .groups
            .get(&public)
            .unwrap()
            .members
            .iter()
            .filter(|member| member.member == neha::record::GroupMemberRef::User { id: invitee })
            .count();
        assert_eq!(grants, 1, "repeated landings record one Post membership");
        assert_eq!(state.group_role(public, invitee), Some(GroupRole::Post));
    }

    // An explicit Read membership is the record's answer and is not widened by
    // an invitation, even in a public Group.
    let explicit_reader =
        seed_group(&space, inviter, "Explicit Readers", &[(invitee, "read")]).await;
    space
        .record(
            Id::new(),
            "public-explicit-read",
            vec![everyone(explicit_reader)],
            json!({}),
        )
        .await;
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "group",
        explicit_reader,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let grants = state
            .groups
            .get(&explicit_reader)
            .unwrap()
            .members
            .iter()
            .filter(|member| member.member == neha::record::GroupMemberRef::User { id: invitee })
            .count();
        assert_eq!(
            state.group_role(explicit_reader, invitee),
            Some(GroupRole::Read)
        );
        assert_eq!(grants, 1, "the explicit Read membership is left untouched");
    }

    // An explicit Manage membership is also the record's answer and is never
    // downgraded to Post by landing.
    let explicit_manager = seed_group(&space, inviter, "Managers", &[(invitee, "manage")]).await;
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "group",
        explicit_manager,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.group_role(explicit_manager, invitee),
            Some(GroupRole::Manage)
        );
        let grants = state
            .groups
            .get(&explicit_manager)
            .unwrap()
            .members
            .iter()
            .filter(|member| member.member == neha::record::GroupMemberRef::User { id: invitee })
            .count();
        assert_eq!(
            grants, 1,
            "the explicit Manage membership is left untouched"
        );
    }

    // Everyone Post already reaches Post through Everyone, so landing records
    // no additional explicit membership.
    let posting = seed_group(&space, inviter, "Already Posting", &[]).await;
    space
        .record(
            Id::new(),
            "everyone-post",
            vec![EventDraft::new(
                EventKind::GroupGrantSet,
                Author::User(inviter),
                json!({
                    "group": posting,
                    "principal": {"kind": "everyone"},
                    "role": "post",
                }),
            )],
            json!({}),
        )
        .await;
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "group",
        posting,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(state.group_role(posting, invitee), Some(GroupRole::Post));
        let explicit = state
            .groups
            .get(&posting)
            .unwrap()
            .members
            .iter()
            .any(|member| member.member == neha::record::GroupMemberRef::User { id: invitee });
        assert!(
            !explicit,
            "Everyone Post lands without an explicit member record"
        );
    }
}

#[tokio::test]
async fn bot_invitation_landing_validates_and_grants_additively() {
    let space = TestSpace::open().await;
    let (inviter, invitee, bystander) = delegated_people(&space).await;
    let computer = Id::new();
    let primary = Id::new();
    let primary_chat = Id::new();
    let shared_bot = Id::new();
    let shared_chat = Id::new();
    let personal_bot = Id::new();
    let personal_chat = Id::new();
    let personal_provider = Id::new();
    let personal_model = Id::new();
    let everyone_bot = Id::new();
    let everyone_chat = Id::new();

    space
        .record(
            Id::new(),
            "bot-landing-seed",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(inviter),
                    json!({
                        "computer": computer,
                        "owner": inviter,
                        "kind": "hosted",
                        "sharing": "shared",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(inviter),
                    json!({
                        "bot": primary,
                        "owner": inviter,
                        "name": "Neha",
                        "computer": computer,
                        "chat": primary_chat,
                        "manage_bots": true,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(inviter),
                    json!({"chat": primary_chat, "owner": inviter, "bot": primary}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(inviter),
                    json!({
                        "bot": shared_bot,
                        "owner": inviter,
                        "name": "Physics Tutor",
                        "computer": computer,
                        "chat": shared_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(inviter),
                    json!({"chat": shared_chat, "owner": inviter, "bot": shared_bot}),
                ),
                EventDraft::new(
                    EventKind::ProviderAdded,
                    Author::User(inviter),
                    json!({
                        "provider": personal_provider,
                        "protocol": "chat_completions",
                        "base_url": "https://api.example.test/v1",
                        "owner": inviter,
                        "models": [{
                            "id": personal_model,
                            "name": "personal-fast",
                            "context_limit": 1000,
                            "max_output": 100,
                            "reads_images": false,
                            "thinks": false,
                            "thinking_levels": [],
                        }],
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(inviter),
                    json!({
                        "bot": personal_bot,
                        "owner": inviter,
                        "name": "Private Helper",
                        "computer": computer,
                        "chat": personal_chat,
                        "model": personal_model,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(inviter),
                    json!({"chat": personal_chat, "owner": inviter, "bot": personal_bot}),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(inviter),
                    json!({
                        "bot": everyone_bot,
                        "owner": inviter,
                        "name": "Team Helper",
                        "computer": computer,
                        "chat": everyone_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(inviter),
                    json!({"chat": everyone_chat, "owner": inviter, "bot": everyone_bot}),
                ),
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(inviter),
                    json!({"bot": everyone_bot, "access": {"kind": "everyone"}}),
                ),
            ],
            json!({}),
        )
        .await;

    // Validation checks: owned specialist Bot passes; non-owner, Primary Bot,
    // and Personal Model Bots fail closed.
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            validate_landing_target(&state, inviter, "bot", shared_bot).unwrap(),
            "Physics Tutor"
        );
        assert_eq!(
            validate_landing_target(&state, invitee, "bot", shared_bot)
                .unwrap_err()
                .code(),
            neha::error::ErrorCode::NotFound
        );
        assert_eq!(
            validate_landing_target(&state, inviter, "bot", primary)
                .unwrap_err()
                .code(),
            neha::error::ErrorCode::Forbidden
        );
        assert_eq!(
            validate_landing_target(&state, inviter, "bot", personal_bot)
                .unwrap_err()
                .code(),
            neha::error::ErrorCode::InvalidArgument
        );
    }

    // OwnerOnly -> Named { [bystander] }, then additive landing for invitee
    // keeps bystander intact and replays idempotently.
    space
        .record(
            Id::new(),
            "seed-named-bystander",
            vec![EventDraft::new(
                EventKind::BotAccessChanged,
                Author::User(inviter),
                json!({"bot": shared_bot, "access": {"kind": "named", "users": [bystander]}}),
            )],
            json!({}),
        )
        .await;
    let invitation = Id::new();
    apply_invitation_landing(
        &space.plane,
        invitation,
        "subject-inviter",
        "subject-invitee",
        "bot",
        shared_bot,
    )
    .await
    .unwrap();
    apply_invitation_landing(
        &space.plane,
        invitation,
        "subject-inviter",
        "subject-invitee",
        "bot",
        shared_bot,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let access = &state.bots.get(&shared_bot).unwrap().access;
        match access {
            neha::record::BotAccess::Named { users } => {
                assert!(users.contains(&bystander), "existing named user kept");
                assert!(users.contains(&invitee), "invited user added");
                assert_eq!(users.len(), 2);
            }
            other => panic!("expected Named access, got {other:?}"),
        }
    }

    // Everyone access stays Everyone and is never narrowed to Named.
    apply_invitation_landing(
        &space.plane,
        Id::new(),
        "subject-inviter",
        "subject-invitee",
        "bot",
        everyone_bot,
    )
    .await
    .unwrap();
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.bots.get(&everyone_bot).unwrap().access,
            neha::record::BotAccess::Everyone
        );
    }

    // Personal Model, Primary Bot, and deleted Bot fail closed as safe no-ops at accept time.
    for target in [personal_bot, primary, Id::new()] {
        apply_invitation_landing(
            &space.plane,
            Id::new(),
            "subject-inviter",
            "subject-invitee",
            "bot",
            target,
        )
        .await
        .unwrap();
        if let Some(bot) = space.plane.state.read().unwrap().bots.get(&target) {
            assert_eq!(bot.access, neha::record::BotAccess::OwnerOnly);
        }
    }

    // OwnerOnly -> Named([invitee]), then owner revokes back to OwnerOnly;
    // replaying the same invitation never re-grants revoked access.
    let solo_bot = Id::new();
    let solo_chat = Id::new();
    space
        .record(
            Id::new(),
            "seed-solo-bot",
            vec![
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(inviter),
                    json!({
                        "bot": solo_bot,
                        "owner": inviter,
                        "name": "Solo Helper",
                        "computer": computer,
                        "chat": solo_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(inviter),
                    json!({"chat": solo_chat, "owner": inviter, "bot": solo_bot}),
                ),
            ],
            json!({}),
        )
        .await;
    let solo_invite = Id::new();
    apply_invitation_landing(
        &space.plane,
        solo_invite,
        "subject-inviter",
        "subject-invitee",
        "bot",
        solo_bot,
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .bots
            .get(&solo_bot)
            .unwrap()
            .access,
        neha::record::BotAccess::Named {
            users: vec![invitee]
        }
    );
    space
        .record(
            Id::new(),
            "revoke-solo-bot",
            vec![EventDraft::new(
                EventKind::BotAccessChanged,
                Author::User(inviter),
                json!({"bot": solo_bot, "access": {"kind": "owner_only"}}),
            )],
            json!({}),
        )
        .await;
    apply_invitation_landing(
        &space.plane,
        solo_invite,
        "subject-inviter",
        "subject-invitee",
        "bot",
        solo_bot,
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .bots
            .get(&solo_bot)
            .unwrap()
            .access,
        neha::record::BotAccess::OwnerOnly,
        "replaying an already-applied invitation must not restore revoked Bot access"
    );

    // Regression: Bot starts `Everyone` -> invitee accepts 1-use link (no-op) ->
    // Owner narrows Bot to `OwnerOnly` -> replaying the same consumed invitation
    // MUST NOT restore access.
    let everyone_invite = Id::new();
    apply_invitation_landing(
        &space.plane,
        everyone_invite,
        "subject-inviter",
        "subject-invitee",
        "bot",
        everyone_bot,
    )
    .await
    .unwrap();
    space
        .record(
            Id::new(),
            "narrow-everyone-bot-to-owner-only",
            vec![EventDraft::new(
                EventKind::BotAccessChanged,
                Author::User(inviter),
                json!({"bot": everyone_bot, "access": {"kind": "owner_only"}}),
            )],
            json!({}),
        )
        .await;
    apply_invitation_landing(
        &space.plane,
        everyone_invite,
        "subject-inviter",
        "subject-invitee",
        "bot",
        everyone_bot,
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .bots
            .get(&everyone_bot)
            .unwrap()
            .access,
        neha::record::BotAccess::OwnerOnly,
        "replaying a consumed invitation accepted while Bot was Everyone must not restore revoked access"
    );
}
