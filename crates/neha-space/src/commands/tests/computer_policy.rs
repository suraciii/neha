//! Command tests for a Local Computer's execution policy.

use super::super::fixtures::{TestSpace, account, refused};
use super::super::*;
use neha::record::LocalExecutionPolicy;
use neha::surface::CommandCall;
use serde_json::json;

async fn setup() -> (TestSpace, Account, Id, Id) {
    let space = TestSpace::open().await;
    let owner = account(true);
    let laptop = Id::new();
    let hosted = Id::new();
    space
        .record(
            Id::new(),
            "policy-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": laptop,
                        "owner": owner.id,
                        "kind": "local",
                        "workspace": "/tmp/laptop",
                        "name": "Laptop",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": hosted,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "workspaces/hosted",
                        "name": "Hosted",
                    }),
                ),
            ],
            json!({"owner": owner.id}),
        )
        .await;
    (space, owner, laptop, hosted)
}

fn session() -> crate::identity::Session {
    crate::identity::Session {
        id: Id::new(),
        kind: "web".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
    }
}

#[tokio::test]
async fn the_owner_pauses_and_resumes_a_local_computer() {
    let (space, owner, laptop, _hosted) = setup().await;
    let session = session();

    let paused = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: laptop,
            policy: LocalExecutionPolicy::Disabled,
        },
    )
    .await
    .unwrap();
    assert_eq!(paused.result["execution_policy"], "disabled");
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&laptop)
            .unwrap()
            .execution_policy,
        Some(LocalExecutionPolicy::Disabled)
    );

    let resumed = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: laptop,
            policy: LocalExecutionPolicy::Allow,
        },
    )
    .await
    .unwrap();
    assert_eq!(resumed.result["execution_policy"], "allow");
}

#[tokio::test]
async fn a_member_cannot_change_another_owners_policy() {
    let (space, _owner, laptop, _hosted) = setup().await;
    let member = account(false);
    {
        let mut state = space.plane.state.write().unwrap();
        state.users.insert(
            member.id,
            crate::state::UserView {
                id: member.id,
                display_name: "Bob".to_owned(),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
    }
    let error = refused(
        execute(
            &space.context(),
            &member,
            &session(),
            Id::new(),
            CommandCall::ComputerExecutionPolicySet {
                computer: laptop,
                policy: LocalExecutionPolicy::Allow,
            },
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::NotFound);
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&laptop)
            .unwrap()
            .execution_policy,
        None
    );
}

#[tokio::test]
async fn only_a_local_computer_has_an_execution_policy() {
    let (space, owner, _laptop, hosted) = setup().await;
    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session(),
            Id::new(),
            CommandCall::ComputerExecutionPolicySet {
                computer: hosted,
                policy: LocalExecutionPolicy::AskEvery,
            },
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn permission_guidance_is_owner_only_online_and_local() {
    let (space, owner, laptop, hosted) = setup().await;
    let member = account(false);
    {
        let mut state = space.plane.state.write().unwrap();
        state.users.insert(
            member.id,
            crate::state::UserView {
                id: member.id,
                display_name: "Bob".to_owned(),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
    }
    let request = |computer| CommandCall::ComputerPermissionRequest {
        computer,
        permission: "accessibility".to_owned(),
        open_settings: false,
    };

    // Another Member cannot reach the owner's Local Computer permission guide.
    let error = refused(
        execute(
            &space.context(),
            &member,
            &session(),
            Id::new(),
            request(laptop),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::NotFound);

    // A Hosted Computer has no native permission guide.
    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session(),
            Id::new(),
            request(hosted),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);

    // An offline Local Computer cannot show the guide.
    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session(),
            Id::new(),
            request(laptop),
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::Unavailable);
}
