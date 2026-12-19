//! Role, ownership, and live-Membership behavior through the Command surface.

use futures_util::SinkExt as _;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::EventKind;
use neha::role::Role;
use neha::surface::{ClientFrame, CommandCall, ServerFrame};
use tokio_tungstenite::tungstenite::Message;

use super::{
    command, me, member_socket, next_frame, open_socket, owner_socket, role_of, try_command,
    try_command_with_id, users,
};

fn space_update() -> CommandCall {
    CommandCall::SpaceUpdate {
        welcome_bot: Some(true),
        standing_work_paused: Some(false),
        allow_personal_providers: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_owner_changes_roles() {
    let (_dir, running, invite) = super::running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let (mut member, member_id, member_token) = member_socket(&running, "Eve").await;

    let list = users(&command(&mut member, CommandCall::UserList).await);
    assert_eq!(list.len(), 2);
    assert_eq!(
        try_command(
            &mut member,
            CommandCall::UserSetRole {
                user: member_id,
                role: Role::Admin,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );

    let changed = command(
        &mut owner,
        CommandCall::UserSetRole {
            user: member_id,
            role: Role::Admin,
        },
    )
    .await;
    let list = users(&changed["users"]);
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("admin"));
    assert_eq!(me(&running, &member_token).await["role"], "admin");

    // The new Admin may change Space settings.
    command(&mut member, space_update()).await;
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::UserSetRole {
                user: member_id,
                role: Role::Owner,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );

    command(
        &mut owner,
        CommandCall::UserSetRole {
            user: member_id,
            role: Role::Member,
        },
    )
    .await;
    assert_eq!(me(&running, &member_token).await["role"], "member");
    assert_eq!(
        try_command(&mut member, space_update())
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );

    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_transfers_the_space() {
    let (_dir, running, invite) = super::running().await;
    let (mut owner, owner_id, owner_token) = owner_socket(&running, &invite).await;
    let (mut member, member_id, member_token) = member_socket(&running, "Eve").await;

    let transferred = command(&mut owner, CommandCall::UserTransfer { user: member_id }).await;
    let list = users(&transferred["users"]);
    assert_eq!(role_of(&list, "Ada").as_deref(), Some("admin"));
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("owner"));
    assert_eq!(me(&running, &owner_token).await["role"], "admin");
    assert_eq!(me(&running, &member_token).await["role"], "owner");

    assert_eq!(
        try_command(&mut owner, CommandCall::UserTransfer { user: member_id })
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );
    let transferred = command(&mut member, CommandCall::UserTransfer { user: owner_id }).await;
    let list = users(&transferred["users"]);
    assert_eq!(role_of(&list, "Ada").as_deref(), Some("owner"));
    assert_eq!(role_of(&list, "Eve").as_deref(), Some("admin"));

    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_client_sees_a_user_join_live() {
    let (_dir, running, invite) = super::running().await;
    let (mut owner, _, _) = owner_socket(&running, &invite).await;
    owner
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: false,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { .. } =
        next_frame(&mut owner, Some(std::time::Duration::from_secs(10))).await
    else {
        panic!("a subscriber starts with a snapshot");
    };

    let (_member, _, _) = member_socket(&running, "Eve").await;
    let event = loop {
        match next_frame(&mut owner, Some(std::time::Duration::from_secs(10))).await {
            ServerFrame::Event { event } if event.kind != EventKind::UserJoined => {}
            ServerFrame::Event { event } => break event,
            ServerFrame::Heartbeat { .. } | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    };
    assert_eq!(event.kind, EventKind::UserJoined);
    assert_eq!(event.data["display_name"], "Eve");

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_transfer_answers_the_caller_that_ran_it() {
    let (_dir, running, invite) = super::running().await;
    let (mut owner, _, _) = owner_socket(&running, &invite).await;
    let (_member, member_id, _) = member_socket(&running, "Eve").await;
    let command_id = Id::new();
    let first = try_command_with_id(
        &mut owner,
        command_id,
        CommandCall::UserTransfer { user: member_id },
    )
    .await
    .unwrap();
    let replayed = try_command_with_id(
        &mut owner,
        command_id,
        CommandCall::UserTransfer { user: member_id },
    )
    .await
    .unwrap();
    assert_eq!(first, replayed);
    assert_eq!(
        role_of(&users(&replayed["users"]), "Eve").as_deref(),
        Some("owner")
    );
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_reads_the_users_but_cannot_administer() {
    let (_dir, running, invite) = super::running().await;
    let (mut owner, _, _) = owner_socket(&running, &invite).await;
    let (mut member, _, _) = member_socket(&running, "Eve").await;
    assert_eq!(
        users(&command(&mut member, CommandCall::UserList).await).len(),
        2
    );
    assert_eq!(
        try_command(&mut member, CommandCall::UserTransfer { user: Id::new() })
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );
    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn racing_transfers_leave_one_owner() {
    let (_dir, running, invite) = super::running().await;
    let (mut owner, _, owner_token) = owner_socket(&running, &invite).await;
    let (_grace, grace_id, _) = member_socket(&running, "Grace").await;
    let (_linus, linus_id, _) = member_socket(&running, "Linus").await;
    let mut second = open_socket(&running, &owner_token).await;

    let (to_grace, to_linus) = tokio::join!(
        try_command(&mut owner, CommandCall::UserTransfer { user: grace_id }),
        try_command(&mut second, CommandCall::UserTransfer { user: linus_id })
    );
    assert_eq!(
        (
            [&to_grace, &to_linus]
                .iter()
                .filter(|result| result.is_ok())
                .count(),
            [&to_grace, &to_linus]
                .iter()
                .filter(|result| result.is_err())
                .count(),
        ),
        (1, 1),
        "{to_grace:?} {to_linus:?}"
    );
    let list = users(&command(&mut owner, CommandCall::UserList).await);
    assert_eq!(
        list.iter()
            .filter(|user| user["role"].as_str() == Some("owner"))
            .count(),
        1
    );
    second.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_demoted_admin_socket_loses_its_authority() {
    let (_dir, running, invite) = super::running().await;
    let (mut owner, _, _) = owner_socket(&running, &invite).await;
    let (mut eve, eve_id, _) = member_socket(&running, "Eve").await;
    command(
        &mut owner,
        CommandCall::UserSetRole {
            user: eve_id,
            role: Role::Admin,
        },
    )
    .await;
    command(&mut eve, space_update()).await;
    command(
        &mut owner,
        CommandCall::UserSetRole {
            user: eve_id,
            role: Role::Member,
        },
    )
    .await;
    assert_eq!(
        try_command(&mut eve, space_update()).await.unwrap_err().0,
        ErrorCode::Forbidden
    );
    eve.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}
