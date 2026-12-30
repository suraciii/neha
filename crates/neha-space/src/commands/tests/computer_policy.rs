//! Command tests for a Local Computer's execution policy and name.

use super::super::fixtures::{TestSpace, account, refused};
use super::super::*;
use neha::record::LocalExecutionPolicy;
use neha::seq::Seq;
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
        channel_kind: None,
    }
}

#[tokio::test]
async fn the_owner_sets_each_remaining_policy_without_the_removed_paused_one() {
    let (space, owner, laptop, _hosted) = setup().await;
    let session = session();

    for (policy, wire) in [
        (LocalExecutionPolicy::Allow, "allow"),
        (LocalExecutionPolicy::AskFirst, "ask_first"),
        (LocalExecutionPolicy::AskEvery, "ask_every"),
    ] {
        let outcome = execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerExecutionPolicySet {
                computer: laptop,
                policy,
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome.result["execution_policy"], wire);
        assert!(
            !outcome.result.to_string().contains("disabled"),
            "a response never names the removed Paused policy: {}",
            outcome.result
        );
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
            Some(policy)
        );
    }
}

#[tokio::test]
async fn the_removed_paused_policy_is_refused_without_changing_state() {
    let (space, owner, laptop, _hosted) = setup().await;
    let session = session();
    execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: laptop,
            policy: LocalExecutionPolicy::AskEvery,
        },
    )
    .await
    .unwrap();

    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerExecutionPolicySet {
                computer: laptop,
                policy: LocalExecutionPolicy::Disabled,
            },
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("Paused") && error.message().contains("removed"),
        "{}",
        error.message()
    );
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
        Some(LocalExecutionPolicy::AskEvery)
    );
}

#[tokio::test]
async fn a_replayed_result_folds_the_removed_paused_policy() {
    let (space, _owner, laptop, _hosted) = setup().await;
    let context = space.context();
    let record = neha_record_sql::store::CommandRecord {
        fingerprint: "old-policy".to_owned(),
        actor_id: None,
        last_seq: neha::seq::Seq::ZERO,
        result: Some(json!({
            "computers": [
                {"id": laptop, "execution_policy": "disabled"},
                {"id": "00000000-0000-7000-8000-000000000002", "execution_policy": "ask_first"},
            ],
            "execution_policy": "disabled",
        })),
    };
    let outcome = crate::commands::existing_outcome(context.store(), Id::new(), record)
        .await
        .expect("a recorded command result replays");
    assert_eq!(
        outcome.result["computers"][0]["execution_policy"],
        "ask_every"
    );
    assert_eq!(
        outcome.result["computers"][1]["execution_policy"],
        "ask_first"
    );
    assert_eq!(outcome.result["execution_policy"], "ask_every");
}

#[tokio::test]
async fn a_member_cannot_change_another_owners_policy() {
    let (space, _owner, laptop, _hosted) = setup().await;
    let member = account(false);
    {
        let mut state = space.plane.state.write().unwrap();
        state.users.insert(
            member.id,
            neha_record::state::UserView {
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
async fn only_a_local_or_ssh_computer_has_an_execution_policy() {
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
    assert_eq!(
        error.message(),
        "only a Local or SSH Computer has an execution policy"
    );
}

async fn ssh_setup() -> (TestSpace, Account, Id) {
    let space = TestSpace::open().await;
    let owner = account(true);
    let ssh = Id::new();
    space
        .record(
            Id::new(),
            "ssh-policy-setup",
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
                        "computer": ssh,
                        "owner": owner.id,
                        "kind": "ssh",
                        "workspace": "/srv/app",
                        "name": "Build Box",
                        "sharing": "shared",
                        "ssh": {
                            "host": "build.example.com",
                            "port": 2222,
                            "username": "ada",
                            "host_key_fingerprint": "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                            "auth_kind": "private_key",
                            "read_only": false,
                        },
                    }),
                ),
            ],
            json!({"owner": owner.id}),
        )
        .await;
    (space, owner, ssh)
}

#[tokio::test]
async fn an_ssh_computer_accepts_only_allow_and_ask_every_from_its_owner() {
    let (space, owner, ssh) = ssh_setup().await;
    let session = session();

    for (policy, wire) in [
        (LocalExecutionPolicy::Allow, "allow"),
        (LocalExecutionPolicy::AskEvery, "ask_every"),
    ] {
        let outcome = execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerExecutionPolicySet {
                computer: ssh,
                policy,
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome.result["execution_policy"], wire);
        assert!(
            outcome
                .events
                .iter()
                .any(|event| event.kind == EventKind::LocalExecutionPolicySet),
            "the recorded choice is an execution policy event"
        );
        assert_eq!(
            space
                .plane
                .state
                .read()
                .unwrap()
                .computers
                .get(&ssh)
                .unwrap()
                .execution_policy,
            Some(policy)
        );
    }

    for (policy, needles) in [
        (LocalExecutionPolicy::AskFirst, &["SSH", "ask_first"][..]),
        (
            LocalExecutionPolicy::Disabled,
            &["Paused", "allow or ask_every"][..],
        ),
    ] {
        let error = refused(
            execute(
                &space.context(),
                &owner,
                &session,
                Id::new(),
                CommandCall::ComputerExecutionPolicySet {
                    computer: ssh,
                    policy,
                },
            )
            .await,
        );
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        for &needle in needles {
            assert!(error.message().contains(needle), "{}", error.message());
        }
        assert!(!error.message().contains("ask_first") || policy == LocalExecutionPolicy::AskFirst);
        assert_eq!(
            space
                .plane
                .state
                .read()
                .unwrap()
                .computers
                .get(&ssh)
                .unwrap()
                .execution_policy,
            Some(LocalExecutionPolicy::AskEvery)
        );
    }

    let member = account(false);
    {
        let mut state = space.plane.state.write().unwrap();
        state.users.insert(
            member.id,
            neha_record::state::UserView {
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
            &session,
            Id::new(),
            CommandCall::ComputerExecutionPolicySet {
                computer: ssh,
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
            .get(&ssh)
            .unwrap()
            .execution_policy,
        Some(LocalExecutionPolicy::AskEvery)
    );
}

#[tokio::test]
async fn replaying_an_ssh_policy_set_changes_nothing_twice() {
    let (space, owner, ssh) = ssh_setup().await;
    let command = Id::new();
    let first = execute(
        &space.context(),
        &owner,
        &session(),
        command,
        CommandCall::ComputerExecutionPolicySet {
            computer: ssh,
            policy: LocalExecutionPolicy::Allow,
        },
    )
    .await
    .unwrap();
    assert_eq!(first.events.len(), 1);

    let replay = execute(
        &space.context(),
        &owner,
        &session(),
        command,
        CommandCall::ComputerExecutionPolicySet {
            computer: ssh,
            policy: LocalExecutionPolicy::Allow,
        },
    )
    .await
    .unwrap();
    assert_eq!(replay.result, first.result);
    assert!(replay.events.is_empty());
    let events = space
        .plane
        .store
        .record()
        .events_from(Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::LocalExecutionPolicySet)
            .count(),
        1,
        "a replayed command appends no second policy event"
    );
}

#[tokio::test]
async fn permission_guidance_is_owner_only_online_and_local() {
    let (space, owner, laptop, hosted) = setup().await;
    let member = account(false);
    {
        let mut state = space.plane.state.write().unwrap();
        state.users.insert(
            member.id,
            neha_record::state::UserView {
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

async fn space_computers() -> (TestSpace, Account, Id, Id) {
    let space = TestSpace::open().await;
    let owner = account(true);
    let local_space = Id::new();
    let hosted_space = Id::new();
    space
        .record(
            Id::new(),
            "rename-setup",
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
                        "computer": local_space,
                        "owner": owner.id,
                        "kind": "local",
                        "workspace": "",
                        "name": "This computer",
                        "sharing": "shared",
                        "space": true,
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": hosted_space,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "workspaces/space",
                        "name": "Space Computer",
                        "sharing": "shared",
                        "space": true,
                    }),
                ),
            ],
            json!({"owner": owner.id}),
        )
        .await;
    (space, owner, local_space, hosted_space)
}

#[tokio::test]
async fn the_owner_renames_a_local_space_computer_but_not_the_space_computer() {
    let (space, owner, local_space, hosted_space) = space_computers().await;
    let session = session();

    let renamed = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerRename {
            computer: local_space,
            name: "  My Mac  ".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(renamed.result["name"], "My Mac");
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&local_space)
            .unwrap()
            .name,
        "My Mac"
    );

    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerRename {
                computer: local_space,
                name: "   ".to_owned(),
            },
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert_eq!(error.message(), "a Computer needs a name");

    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerRename {
                computer: local_space,
                name: "x".repeat(65),
            },
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert_eq!(error.message(), "a Computer name is at most 64 characters");

    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerRename {
                computer: hosted_space,
                name: "Other".to_owned(),
            },
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("Space Computer"),
        "{}",
        error.message()
    );
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&hosted_space)
            .unwrap()
            .name,
        "Space Computer"
    );
}

#[tokio::test]
async fn a_non_owner_cannot_rename_a_local_space_computer() {
    let (space, _owner, local_space, _hosted_space) = space_computers().await;
    let member = account(false);
    {
        let mut state = space.plane.state.write().unwrap();
        state.users.insert(
            member.id,
            neha_record::state::UserView {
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
            CommandCall::ComputerRename {
                computer: local_space,
                name: "Bob's Mac".to_owned(),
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
            .get(&local_space)
            .unwrap()
            .name,
        "This computer"
    );
}

#[tokio::test]
async fn application_foreground_policy_is_owner_only_local_and_idempotent() {
    let (space, owner, laptop, hosted) = setup().await;
    let allowed = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerAppForegroundPolicySet {
            computer: laptop,
            require_foreground_consent: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(allowed.result["require_foreground_consent"], json!(false));
    assert_eq!(allowed.events.len(), 1);

    let repeated = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerAppForegroundPolicySet {
            computer: laptop,
            require_foreground_consent: false,
        },
    )
    .await
    .unwrap();
    assert!(repeated.events.is_empty());
    assert_eq!(repeated.committed, None);
    assert_eq!(
        space
            .plane
            .store
            .record()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
            .iter()
            .filter(|event| event.kind == EventKind::ComputerAppForegroundPolicySet)
            .count(),
        1
    );

    let member = account(false);
    {
        let mut state = space.plane.state.write().unwrap();
        state.users.insert(
            member.id,
            neha_record::state::UserView {
                id: member.id,
                display_name: "Bob".to_owned(),
                role: neha::role::Role::Member,
                authenticator: false,
            },
        );
    }
    for command in [
        CommandCall::ComputerAppForegroundPolicySet {
            computer: laptop,
            require_foreground_consent: true,
        },
        CommandCall::ComputerAppGrantRevoke {
            computer: laptop,
            app_id: "com.example.notes".to_owned(),
        },
    ] {
        let error =
            refused(execute(&space.context(), &member, &session(), Id::new(), command).await);
        assert_eq!(error.code(), neha::error::ErrorCode::NotFound);
    }

    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session(),
            Id::new(),
            CommandCall::ComputerAppForegroundPolicySet {
                computer: hosted,
                require_foreground_consent: true,
            },
        )
        .await,
    );
    assert_eq!(error.code(), neha::error::ErrorCode::NotFound);
}

#[tokio::test]
async fn application_revoke_is_idempotent_and_the_owner_view_carries_the_grant() {
    let (space, owner, laptop, _hosted) = setup().await;
    space
        .record(
            Id::new(),
            "app-grant-setup",
            vec![EventDraft::new(
                EventKind::ComputerAppGrantSet,
                Author::User(owner.id),
                json!({
                    "computer": laptop,
                    "app_id": "com.example.notes",
                    "app_name": "Notes",
                    "allow_foreground": false,
                }),
            )],
            json!({"owner": owner.id}),
        )
        .await;

    let listed = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerList,
    )
    .await
    .unwrap();
    let laptop_row = listed
        .result
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(laptop))
        .unwrap();
    assert_eq!(laptop_row["app_grants"][0]["app_id"], "com.example.notes");
    assert_eq!(laptop_row["app_grants"][0]["app_name"], "Notes");

    let revoked = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerAppGrantRevoke {
            computer: laptop,
            app_id: "com.example.notes".to_owned(),
        },
    )
    .await
    .unwrap();
    assert!(revoked.result.get("app_grants").is_none());
    assert_eq!(revoked.events.len(), 1);

    let repeated = execute(
        &space.context(),
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerAppGrantRevoke {
            computer: laptop,
            app_id: "com.example.notes".to_owned(),
        },
    )
    .await
    .unwrap();
    assert!(repeated.events.is_empty());
    assert_eq!(repeated.committed, None);
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&laptop)
            .unwrap()
            .app_grants
            .len(),
        0
    );
}
