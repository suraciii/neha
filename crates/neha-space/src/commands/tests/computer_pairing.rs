//! The pairing state that the Computer list and revoke answers carry.

use super::super::fixtures::{TestSpace, account};
use super::super::*;

use neha::surface::CommandCall;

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

fn view(listed: &Value, computer: Id) -> &Value {
    listed
        .as_array()
        .expect("a Computer list is an array")
        .iter()
        .find(|view| view["id"] == json!(computer))
        .expect("the list holds the Computer")
}

#[tokio::test]
async fn a_default_local_computer_reports_unpaired_until_a_credential_lands() {
    let space = TestSpace::open().await;
    let owner = account(true);
    space
        .record(
            Id::new(),
            "join-owner",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner.id),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
            json!({"owner": owner.id}),
        )
        .await;

    // A Space with no Hosted sandbox records this machine as the Owner's
    // default Local Computer before any daemon pairs it.
    let context = space.context_without_hosted_backend();
    let offer = crate::commands::ensure_primary_bot(&context.workspace_env(), &owner)
        .await
        .unwrap()
        .expect("the Owner receives Neha on this machine");
    let computer: Id = serde_json::from_value(offer.result["computer"]["id"].clone()).unwrap();
    assert_eq!(offer.result["computer"]["kind"], json!("local"));
    assert!(
        offer.result["computer"].get("paired").is_none(),
        "the offer must not infer a credential state"
    );

    let listed = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerList,
    )
    .await
    .unwrap()
    .result;
    assert_eq!(
        view(&listed, computer)["paired"],
        json!(false),
        "the record exists but no credential does"
    );

    // The local ticket pairs this same record by replacing its credential.
    context
        .identity()
        .replace_computer_token(computer, "local-ticket-credential")
        .await
        .unwrap();
    let listed = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerList,
    )
    .await
    .unwrap()
    .result;
    assert_eq!(view(&listed, computer)["paired"], json!(true));
}

async fn joined_space() -> (TestSpace, Account) {
    let space = TestSpace::open().await;
    let owner = account(true);
    space
        .record(
            Id::new(),
            "join-owner",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(owner.id),
                json!({"display_name": "Ada", "is_admin": true}),
            )],
            json!({"owner": owner.id}),
        )
        .await;
    (space, owner)
}

#[tokio::test]
async fn a_legacy_computer_add_grants_an_existing_primary_bot_and_revokes_cleanly() {
    let (space, owner) = joined_space().await;
    let context = space.context_without_hosted_backend();
    let home = crate::commands::ensure_primary_bot(&context.workspace_env(), &owner)
        .await
        .unwrap()
        .expect("the Owner receives Neha on this machine");
    let primary: Id = serde_json::from_value(home.result["primary_bot"].clone()).unwrap();
    let home_computer: Id = serde_json::from_value(home.result["computer"]["id"].clone()).unwrap();

    let pairing = context
        .identity()
        .begin_pairing("Laptop", "/tmp/laptop", "laptop-token", "laptop-poll")
        .await
        .unwrap();
    let added = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerAdd {
            code: pairing.code,
            grant_primary: None,
        },
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(added.result["id"].clone()).unwrap();
    assert_ne!(computer, home_computer);
    assert_eq!(added.result["kind"], json!("local"));
    assert_eq!(added.result["sharing"], json!("shared"));
    assert_eq!(added.result["execution_policy"], json!("ask_first"));
    assert_eq!(added.result["granted_bots"], json!([primary]));
    let kinds: Vec<EventKind> = added.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        vec![EventKind::ComputerCreated, EventKind::ComputerGrantAdded],
        "the Computer and its Grant commit together"
    );

    let listed = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerList,
    )
    .await
    .unwrap()
    .result;
    assert_eq!(view(&listed, computer)["granted_bots"], json!([primary]));

    let revoked = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerGrantRemove {
            computer,
            bot: primary,
        },
    )
    .await
    .unwrap();
    assert_eq!(revoked.result["bot"], json!(primary));
    {
        let state = context.state().read().unwrap();
        assert!(!state.has_computer_grant(computer, primary));
        assert!(!state.granted_computers(primary).contains(&computer));
    }
    let listed = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerList,
    )
    .await
    .unwrap()
    .result;
    assert!(
        view(&listed, computer).get("granted_bots").is_none(),
        "an empty roster is left off the view"
    );
}

#[tokio::test]
async fn a_paired_computer_without_a_primary_bot_still_offers_neha() {
    assert_initial_pairing(None).await;
    assert_initial_pairing(Some(false)).await;
}

async fn assert_initial_pairing(grant_primary: Option<bool>) {
    let (space, owner) = joined_space().await;
    let context = space.context_without_hosted_backend();
    let pairing = context
        .identity()
        .begin_pairing(
            "Laptop",
            "/tmp/laptop",
            "laptop-token-two",
            "laptop-poll-two",
        )
        .await
        .unwrap();
    let added = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerAdd {
            code: pairing.code,
            grant_primary,
        },
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(added.result["id"].clone()).unwrap();
    assert_eq!(added.result["kind"], json!("local"));
    assert_eq!(added.result["sharing"], json!("shared"));
    assert_eq!(added.result["execution_policy"], json!("ask_first"));
    assert!(
        added.result.get("granted_bots").is_none(),
        "an empty roster is left off the view"
    );
    assert!(
        !added
            .events
            .iter()
            .any(|event| event.kind == EventKind::ComputerGrantAdded),
        "there is no Primary Bot to grant yet"
    );
    // The initial offer runs in the same command and places Neha on the only
    // Local Computer, so the Bot needs no grant to use it.
    let primary = {
        let state = context.state().read().unwrap();
        let primary = state.primary_bot(owner.id).expect("the offer creates Neha");
        assert_eq!(state.bots.get(&primary).unwrap().computer, computer);
        primary
    };
    assert!(
        added
            .events
            .iter()
            .any(|event| event.kind == EventKind::BotCreated)
    );
    assert!(
        added
            .events
            .iter()
            .any(|event| event.kind == EventKind::UserPrimaryBotSet)
    );
    assert!(
        crate::commands::ensure_primary_bot(&context.workspace_env(), &owner)
            .await
            .unwrap()
            .is_none(),
        "the offer stays one-time"
    );

    let listed = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerList,
    )
    .await
    .unwrap()
    .result;
    assert_eq!(view(&listed, computer)["home_bots"], json!([primary]));
    assert!(view(&listed, computer).get("granted_bots").is_none());
}

#[tokio::test]
async fn a_paired_computer_can_skip_the_primary_bot_grant() {
    let (space, owner) = joined_space().await;
    let context = space.context_without_hosted_backend();
    let home = crate::commands::ensure_primary_bot(&context.workspace_env(), &owner)
        .await
        .unwrap()
        .expect("the Owner receives Neha on this machine");
    let primary: Id = serde_json::from_value(home.result["primary_bot"].clone()).unwrap();

    let pairing = context
        .identity()
        .begin_pairing(
            "Laptop",
            "/tmp/laptop",
            "laptop-token-skip",
            "laptop-poll-skip",
        )
        .await
        .unwrap();
    let added = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerAdd {
            code: pairing.code,
            grant_primary: Some(false),
        },
    )
    .await
    .unwrap();
    let computer: Id = serde_json::from_value(added.result["id"].clone()).unwrap();
    assert!(
        added.result.get("granted_bots").is_none(),
        "the answer must not claim a Grant"
    );
    let kinds: Vec<EventKind> = added.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        vec![EventKind::ComputerCreated],
        "the Computer is recorded without a Grant"
    );
    {
        let state = context.state().read().unwrap();
        assert!(!state.has_computer_grant(computer, primary));
        assert!(!state.granted_computers(primary).contains(&computer));
    }

    // A later connection must not turn the pair into a grant either.
    assert!(
        crate::commands::ensure_primary_bot(&context.workspace_env(), &owner)
            .await
            .unwrap()
            .is_none(),
        "the existing Primary Bot is not offered again"
    );
    let listed = execute(
        &context,
        &owner,
        &session(),
        Id::new(),
        CommandCall::ComputerList,
    )
    .await
    .unwrap()
    .result;
    assert!(view(&listed, computer).get("granted_bots").is_none());
}
