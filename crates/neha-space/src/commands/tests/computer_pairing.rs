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
    let offer = crate::commands::ensure_primary_bot(&context, &owner)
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
        .identity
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
