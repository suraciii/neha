//! `computer_set_update_policy`, `computer_apply_update`, and the
//! `space_update_computer` tool path.

use super::super::fixtures::{TestSpace, account, refused};
use super::super::*;
use neha::error::ErrorCode;
use neha::record::ComputerUpdatePolicy;
use neha::surface::CommandCall;
use neha_loop::tools::{SpaceManagementCall, UpdateComputerArguments};
use serde_json::json;

fn local_computer(owner: Id, computer: Id, name: &str) -> EventDraft {
    EventDraft::new(
        EventKind::ComputerCreated,
        Author::User(owner),
        json!({
            "computer": computer,
            "owner": owner,
            "kind": "local",
            "workspace": "/tmp/laptop",
            "name": name,
        }),
    )
}

/// A Space where Ada owns a Local Laptop and a Hosted Computer, and Grace
/// owns her own Local Computer.
async fn setup() -> (TestSpace, Account, Id, Id, Account, Id) {
    let space = TestSpace::open().await;
    let owner = account(true);
    let other = account(false);
    let laptop = Id::new();
    let hosted = Id::new();
    let other_laptop = Id::new();
    space
        .record(
            Id::new(),
            "update-policy-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(other.id),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                local_computer(owner.id, laptop, "Laptop"),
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
                local_computer(other.id, other_laptop, "Other"),
            ],
            json!({"owner": owner.id}),
        )
        .await;
    (space, owner, laptop, hosted, other, other_laptop)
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
async fn only_the_owner_of_a_local_computer_sets_its_update_policy() {
    let (space, owner, laptop, hosted, other, other_laptop) = setup().await;
    let session = session();

    // A Hosted Computer has no update policy, and another User's Local
    // Computer reads as absent.
    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerSetUpdatePolicy {
                computer: hosted,
                policy: ComputerUpdatePolicy::Auto,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    let error = refused(
        execute(
            &space.context(),
            &other,
            &session,
            Id::new(),
            CommandCall::ComputerSetUpdatePolicy {
                computer: laptop,
                policy: ComputerUpdatePolicy::Auto,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // The owner sets Auto, and the answer, the Hot state, and a freshly
    // hydrated store all agree.
    let outcome = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerSetUpdatePolicy {
            computer: laptop,
            policy: ComputerUpdatePolicy::Auto,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["update_policy"], "auto");
    assert_eq!(
        outcome.result["update_progress"],
        serde_json::Value::Null,
        "an update that never started shows no progress"
    );
    {
        let state = space.plane.state.read().unwrap();
        assert_eq!(
            state.computers[&laptop].update_policy,
            Some(ComputerUpdatePolicy::Auto)
        );
        assert_eq!(
            state.computers[&other_laptop].update_policy, None,
            "another User's machine is untouched"
        );
    }
    let reopened = neha_record_sql::store::ProjectedStore::open(Arc::new(
        neha_record_sql::store::Store::open(&space.home)
            .await
            .unwrap(),
    ))
    .await
    .unwrap();
    assert_eq!(
        reopened
            .shared_state()
            .read()
            .unwrap()
            .computers
            .get(&laptop)
            .unwrap()
            .update_policy,
        Some(ComputerUpdatePolicy::Auto),
        "the stored policy hydrates back into a new process's Hot state"
    );
    reopened.close().await.unwrap();

    // The owner can return to asking before every update.
    let outcome = execute(
        &space.context(),
        &owner,
        &session,
        Id::new(),
        CommandCall::ComputerSetUpdatePolicy {
            computer: laptop,
            policy: ComputerUpdatePolicy::Ask,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.result["update_policy"], "ask");
}

#[tokio::test]
async fn applying_an_update_refuses_another_users_machine_and_an_offline_one() {
    let (space, owner, laptop, _hosted, _other, other_laptop) = setup().await;
    let session = session();

    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerApplyUpdate {
                computer: other_laptop,
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // The owner's own machine is offline: the refusal says so and changes
    // nothing, since a dispatch leaves no event behind.
    let before = space
        .plane
        .state
        .read()
        .unwrap()
        .computers
        .get(&laptop)
        .unwrap()
        .clone();
    let error = refused(
        execute(
            &space.context(),
            &owner,
            &session,
            Id::new(),
            CommandCall::ComputerApplyUpdate { computer: laptop },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Unavailable);
    assert!(error.message().contains("offline"), "{}", error.message());
    assert_eq!(
        *space
            .plane
            .state
            .read()
            .unwrap()
            .computers
            .get(&laptop)
            .unwrap(),
        before
    );
    assert!(space.plane.links.tracked_update(laptop).is_none());
}

#[tokio::test]
async fn the_bot_tool_refuses_another_users_machine_before_any_card() {
    let space = TestSpace::open().await;
    let (owner, bot, chat, run, _) =
        super::test_support::primary_bot_fixture(&space, Id::new(), "Ada", true, &[]).await;
    let grace = Id::new();
    let laptop = Id::new();
    let other_laptop = Id::new();
    space
        .record(
            Id::new(),
            "update-tool-setup",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(grace),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                local_computer(owner, laptop, "Laptop"),
                local_computer(grace, other_laptop, "Other"),
            ],
            json!({}),
        )
        .await;
    let log = super::test_support::run_log_for(&space, (owner, bot, chat, run));
    let error = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        SpaceManagementCall::UpdateComputer(UpdateComputerArguments {
            computer: other_laptop,
        }),
    )
    .await
    .expect_err("another User's Computer reads as absent");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert!(
        log.cards.lock().unwrap().is_empty(),
        "no card is shown for a machine the acting User does not own"
    );

    // The owner's own offline machine reaches the dispatch and is refused
    // there with the offline reason, again without a card.
    let error = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        SpaceManagementCall::UpdateComputer(UpdateComputerArguments { computer: laptop }),
    )
    .await
    .expect_err("an offline machine cannot be updated");
    assert_eq!(error.code(), ErrorCode::Unavailable);
    assert!(log.cards.lock().unwrap().is_empty());
}
