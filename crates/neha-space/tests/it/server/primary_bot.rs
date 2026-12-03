//! The initial Bot offer and the Primary Bot slot through the real service.

use neha::id::Id;
use neha::record::{BotAccess, EventKind};
use neha::seq::Seq;
use neha::surface::CommandCall;
use serde_json::json;

use super::*;

/// Returns the record's Event kinds in order.
async fn record_kinds(running: &Running) -> Vec<EventKind> {
    running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .iter()
        .map(|event| event.kind)
        .collect()
}

/// Returns the caller's Bots as `bot list` answers them.
async fn bots(socket: &mut Socket) -> Vec<serde_json::Value> {
    command(socket, Id::new(), CommandCall::BotList)
        .await
        .as_array()
        .unwrap()
        .clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_default_model_offers_the_owner_neha_as_primary() {
    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;

    // The Owner's socket opened before the Space could run a Bot, so the
    // Provider write is what makes the offer.
    assert!(bots(&mut owner).await.is_empty());
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;

    let known = bots(&mut owner).await;
    assert_eq!(known.len(), 1);
    assert_eq!(known[0]["name"], "Neha");
    assert_eq!(known[0]["primary"], true);
    let bot: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    assert!(
        record_kinds(&running)
            .await
            .contains(&EventKind::UserPrimaryBotSet),
        "the offer records the pointer"
    );

    // A second connection is offered nothing: the command is already recorded.
    let mut again = open_socket(&running, &token).await;
    let known = bots(&mut again).await;
    assert_eq!(known.len(), 1);
    assert_eq!(known[0]["id"], json!(bot));
    assert_eq!(known[0]["primary"], true);

    again.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cleared_slot_is_never_offered_again() {
    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let known = bots(&mut owner).await;
    assert_eq!(known.len(), 1);
    let bot: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();

    let cleared = command(
        &mut owner,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: None },
    )
    .await;
    assert_eq!(cleared["primary_bot"], json!(null));
    assert_eq!(bots(&mut owner).await[0]["primary"], false);

    // The User had the offer and cleared it; a reconnect adds nothing.
    let mut again = open_socket(&running, &token).await;
    let known = bots(&mut again).await;
    assert_eq!(known.len(), 1, "no second offer");
    assert_eq!(known[0]["id"], json!(bot));
    assert_eq!(known[0]["primary"], false);
    again.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_primary_bot_is_never_offered_again() {
    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let known = bots(&mut owner).await;
    let bot: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    assert_eq!(known[0]["primary"], true);

    // Deleting the Bot while it is still the slot exercises the ordering the
    // pointer has to survive.
    command(&mut owner, Id::new(), CommandCall::BotDelete { bot }).await;
    assert!(bots(&mut owner).await.is_empty());

    let mut again = open_socket(&running, &token).await;
    assert!(
        bots(&mut again).await.is_empty(),
        "a deleted Bot stays gone"
    );
    again.close(None).await.unwrap();
    owner.close(None).await.unwrap();

    let home = running.test_fields().home.clone();
    running.shutdown().await;
    let restarted = crate::start(home, 0).await.expect("the record replays");
    let mut after = open_socket(&restarted, &token).await;
    assert!(
        bots(&mut after).await.is_empty(),
        "the deleted Bot is not offered after a restart"
    );
    after.close(None).await.unwrap();
    restarted.shutdown().await;
}

/// A pointer whose Bot a delete removed first must not fail the replay.
///
/// A command that validated an owned Bot and then raced a delete would leave
/// exactly this event. The projection drops the pointer instead of refusing
/// the record, so the Space still starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_pointer_replays_as_an_empty_slot() {
    use neha::record::{Author, EventDraft};

    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let known = bots(&mut owner).await;
    let bot: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    let owner_id: Id = serde_json::from_value(known[0]["owner"].clone()).unwrap();
    command(&mut owner, Id::new(), CommandCall::BotDelete { bot }).await;

    running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "stale-primary-pointer",
            vec![EventDraft::new(
                EventKind::UserPrimaryBotSet,
                Author::User(owner_id),
                json!({"user": owner_id, "bot": bot}),
            )],
        ))
        .await
        .unwrap();

    let home = running.test_fields().home.clone();
    owner.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(home, 0).await.expect("the record replays");
    let mut again = open_socket(&restarted, &token).await;
    let known = bots(&mut again).await;
    assert!(
        !known
            .iter()
            .any(|view| view["primary"].as_bool() == Some(true)),
        "the stale pointer leaves the slot empty"
    );

    again.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_first_bot_off_offers_nothing() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _token) = admin(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: false,
            standing_work_paused: false,
        },
    )
    .await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    assert!(bots(&mut owner).await.is_empty());

    let created = command(&mut owner, Id::new(), CommandCall::InvitationCreate).await;
    let secret = created["secret"].as_str().unwrap();
    let session = join(
        &running,
        &format!("http://x#{secret}"),
        "Eve",
        "correct horse battery",
    )
    .await;
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&running, token).await;
    assert!(bots(&mut member).await.is_empty());

    member.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_write_reports_its_own_committed_cursor() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    let id = Id::new();

    // The first write also records the offer, whose events are another
    // command's. The committed cursor still names this command's last event,
    // so a retry answers the same cursor.
    let (first, _) = try_command(
        &mut owner,
        id,
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await
    .unwrap();
    let (retry, _) = try_command(
        &mut owner,
        id,
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(first, retry, "a retry answers the same committed cursor");
    assert_eq!(bots(&mut owner).await.len(), 1, "the offer still happened");

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_offers_the_initial_bot_without_a_socket() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    let created = command(&mut owner, Id::new(), CommandCall::InvitationCreate).await;
    let secret = created["secret"].as_str().unwrap();
    let session = join(
        &running,
        &format!("http://x#{secret}"),
        "Eve",
        "correct horse battery",
    )
    .await;
    let member: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    assert!(
        !running
            .test_fields()
            .state
            .lock()
            .unwrap()
            .bots
            .values()
            .any(|bot| bot.owner == member),
        "the Space could not run a Bot at the join"
    );

    // The Provider write makes the Space able to run one; the Owner's offer
    // must not hide the Member's.
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let signed_in = login_client(&running, "Eve", "cli", "no-socket").await;
    assert!(
        signed_in["token"].is_string(),
        "the password sign-in succeeds"
    );

    // The sign-in answer carries the offer; no socket was opened.
    let (name, bot, primary) = {
        let state = running.test_fields().state.lock().unwrap();
        let offered: Vec<_> = state
            .bots
            .values()
            .filter(|bot| bot.owner == member)
            .collect();
        assert_eq!(offered.len(), 1);
        (
            offered[0].name.clone(),
            offered[0].id,
            state.primary_bot(member),
        )
    };
    assert_eq!(name, "Neha");
    assert_eq!(primary, Some(bot));

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_slot_names_only_a_bot_the_caller_owns() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _token) = admin(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let owner_bot: Id = serde_json::from_value(bots(&mut owner).await[0]["id"].clone()).unwrap();
    command(
        &mut owner,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: owner_bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;

    let created = command(&mut owner, Id::new(), CommandCall::InvitationCreate).await;
    let secret = created["secret"].as_str().unwrap();
    let session = join(
        &running,
        &format!("http://x#{secret}"),
        "Eve",
        "correct horse battery",
    )
    .await;
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&running, token).await;

    // The Member reads the shared Bot, but the slot stays the owner's.
    let known = bots(&mut member).await;
    let shared = known
        .iter()
        .find(|bot| bot["id"] == json!(owner_bot))
        .expect("a shared Bot is listed");
    assert_eq!(shared["primary"], false);
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::UserPrimaryBotSet {
            bot: Some(owner_bot),
        },
    )
    .await;
    assert_eq!(refused.unwrap_err().0, neha::error::ErrorCode::NotFound);

    // The Member's own offered Bot takes the slot.
    let own: Id = serde_json::from_value(
        known
            .iter()
            .find(|bot| bot["owner"] == session["account"]["id"])
            .unwrap()["id"]
            .clone(),
    )
    .unwrap();
    let set = command(
        &mut member,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: Some(own) },
    )
    .await;
    assert_eq!(set["primary_bot"], json!(own));
    let marked = bots(&mut member)
        .await
        .into_iter()
        .find(|bot| bot["id"] == json!(own))
        .unwrap();
    assert_eq!(marked["primary"], true);

    member.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}
