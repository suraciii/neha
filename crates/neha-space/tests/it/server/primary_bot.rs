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
async fn a_new_space_offers_the_owner_neha_as_primary_before_any_provider() {
    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;

    // Neha exists as the Primary Bot before any Provider is connected so the
    // owner can be guided inside Neha's own Chat.
    let known = bots(&mut owner).await;
    assert_eq!(known.len(), 1);
    assert_eq!(known[0]["name"], "Neha");
    assert_eq!(known[0]["primary"], true);
    assert_eq!(
        known[0]["picture"],
        json!({"engine": "dice", "colour": "red", "value": 1}),
        "a baseline client reads Neha's raspberry gummy as a compatible dice picture"
    );
    let mut gummy_reader = open_socket_with(
        &running,
        &token,
        &[neha::surface::BOT_PICTURE_GUMMY_CAPABILITY],
    )
    .await;
    assert_eq!(
        bots(&mut gummy_reader).await[0]["picture"],
        json!({"engine": "gummy", "material": "raspberry"})
    );
    gummy_reader.close(None).await.unwrap();
    assert!(known[0]["model"].is_null());
    let bot: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    assert!(
        record_kinds(&running)
            .await
            .contains(&EventKind::UserPrimaryBotSet),
        "the offer records the pointer"
    );

    // Connecting a Provider unlocks Neha without creating a second Bot.
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let after = bots(&mut owner).await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["id"], json!(bot));
    assert_eq!(after[0]["primary"], true);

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
async fn a_legacy_clear_before_a_default_model_does_not_suppress_the_offer() {
    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;
    // Neha already exists as Primary before a Provider is added; clearing the
    // pointer falls back to the owned Bot and never triggers a second offer.
    let initial = bots(&mut owner).await;
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0]["name"], "Neha");
    assert_eq!(initial[0]["primary"], true);

    command(
        &mut owner,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: None },
    )
    .await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;

    let known = bots(&mut owner).await;
    assert_eq!(
        known.len(),
        1,
        "the legacy clear never triggers a second offer"
    );
    assert_eq!(known[0]["name"], "Neha");
    assert_eq!(known[0]["primary"], true);

    let mut again = open_socket(&running, &token).await;
    assert_eq!(bots(&mut again).await.len(), 1, "the offer happens once");
    again.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_clients_clear_falls_back_to_the_owned_bot() {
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
    assert_eq!(bots(&mut owner).await[0]["primary"], true);

    // The old clear leaves no pointer; the resolver keeps the owned Bot
    // Primary, and a reconnect adds no second offer.
    let mut again = open_socket(&running, &token).await;
    let known = bots(&mut again).await;
    assert_eq!(known.len(), 1, "no second offer");
    assert_eq!(known[0]["id"], json!(bot));
    assert_eq!(known[0]["primary"], true);
    again.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_primary_bot_falls_back_without_another_offer() {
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
    let writer = command(&mut owner, Id::new(), add_bot("Writer", None)).await;
    let writer: Id = serde_json::from_value(writer["bot"]["id"].clone()).unwrap();
    let editor = command(&mut owner, Id::new(), add_bot("Editor", None)).await;
    let editor: Id = serde_json::from_value(editor["bot"]["id"].clone()).unwrap();
    assert!(writer < editor, "Writer is first in Bot id order");

    // Deleting the pointed-at Bot leaves the first remaining owned Bot in Bot
    // id order, and both the list and the Bot view report it.
    command(&mut owner, Id::new(), CommandCall::BotDelete { bot }).await;
    let known = bots(&mut owner).await;
    assert_eq!(known.len(), 2, "the deleted Bot stays gone");
    let primary = known
        .iter()
        .find(|bot| bot["primary"].as_bool() == Some(true))
        .expect("the first remaining owned Bot is Primary");
    assert_eq!(primary["id"], json!(writer));
    assert!(
        known
            .iter()
            .filter(|bot| bot["id"] != json!(writer))
            .all(|bot| bot["primary"].as_bool() == Some(false))
    );
    let shown = command(&mut owner, Id::new(), CommandCall::BotShow { bot: writer }).await;
    assert_eq!(shown["bot"]["primary"], true);

    let mut again = open_socket(&running, &token).await;
    let reconnected = bots(&mut again).await;
    assert_eq!(reconnected.len(), 2, "no second offer");
    assert_eq!(
        reconnected
            .iter()
            .find(|bot| bot["id"] == json!(writer))
            .expect("Writer remains")["primary"],
        true
    );
    assert_eq!(
        reconnected
            .iter()
            .filter(|bot| bot["primary"].as_bool() == Some(true))
            .count(),
        1
    );
    again.close(None).await.unwrap();
    owner.close(None).await.unwrap();

    let home = running.test_fields().home.clone();
    running.shutdown().await;
    let restarted = crate::start(home, 0).await.expect("the record replays");
    let mut after = open_socket(&restarted, &token).await;
    let replayed = bots(&mut after).await;
    assert_eq!(
        replayed.len(),
        2,
        "the deleted Bot is not offered after a restart"
    );
    assert_eq!(
        replayed
            .iter()
            .find(|bot| bot["id"] == json!(writer))
            .expect("Writer remains")["primary"],
        true
    );

    // The recorded offer is spent even after every Bot it created is gone.
    command(
        &mut after,
        Id::new(),
        CommandCall::BotDelete { bot: writer },
    )
    .await;
    command(
        &mut after,
        Id::new(),
        CommandCall::BotDelete { bot: editor },
    )
    .await;
    assert!(bots(&mut after).await.is_empty());
    let mut no_offer = open_socket(&restarted, &token).await;
    assert!(
        bots(&mut no_offer).await.is_empty(),
        "deleting every owned Bot still offers no second Bot"
    );
    no_offer.close(None).await.unwrap();
    after.close(None).await.unwrap();
    restarted.shutdown().await;
}

/// A pointer whose Bot a delete removed first must not fail the replay.
///
/// A command that validated an owned Bot and then raced a delete would leave
/// exactly this event. The projection drops the pointer instead of refusing
/// the record, so the Space still starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_pointer_replays_without_a_primary_when_no_bot_is_owned() {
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
        "the stale pointer selects no Bot when the User owns none"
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
            allow_personal_providers: None,
        },
    )
    .await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    // The Owner already received Neha when joining while First Bot was on;
    // turning First Bot off prevents new Members from receiving an initial Bot.
    assert_eq!(bots(&mut owner).await.len(), 1);

    let session = join(&running, "", "Eve", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&running, token).await;
    assert!(bots(&mut member).await.is_empty());
    let member_id: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .primary_bot(member_id),
        None,
        "a User who owns no Bot has no Primary Bot"
    );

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
    // Refuse the join-time offer so only the later password sign-in below can
    // make it without opening a command socket.
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test("primary_bot_init:");
    let session = join(&running, "", "Eve", "correct horse battery").await;
    let member: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    assert!(
        !running
            .test_fields()
            .state
            .read()
            .unwrap()
            .bots
            .values()
            .any(|bot| bot.owner == member),
        "the join-time offer was refused"
    );

    let signed_in = login_client(&running, "Eve", "cli", "no-socket").await;
    assert!(
        signed_in["token"].is_string(),
        "the password sign-in succeeds"
    );

    // The sign-in answer carries the offer; no socket was opened.
    let (name, bot, primary) = {
        let state = running.test_fields().state.read().unwrap();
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

    let session = join(&running, "", "Eve", "correct horse battery").await;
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
    // With no pointer, the older shared Bot must not become the fallback:
    // only the Member's own Bot qualifies.
    command(
        &mut member,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: None },
    )
    .await;
    let fallback = bots(&mut member).await;
    assert_eq!(
        fallback
            .iter()
            .find(|bot| bot["id"] == json!(owner_bot))
            .expect("the shared Bot remains listed")["primary"],
        false
    );
    assert_eq!(
        fallback
            .iter()
            .find(|bot| bot["id"] == json!(own))
            .expect("the owned Bot remains listed")["primary"],
        true
    );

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

#[tokio::test(flavor = "multi_thread")]
async fn a_frozen_space_skips_the_initial_bot_offer_and_keeps_the_socket() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _token) = admin(&running, &invite).await;
    // Refuse the join-time offer so only the Hello below would make the offer.
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test("primary_bot_init:");
    let session = join(&running, "", "Eve", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();

    running.test_fields().secrets.mark_legacy_import_pending();
    let mut member = open_socket(&running, &token).await;
    // The Hello was answered and the connection stays usable for reads; the
    // offer, a write, was refused before it could record anything.
    assert!(bots(&mut member).await.is_empty());
    assert!(
        !running
            .test_fields()
            .state
            .read()
            .unwrap()
            .bots
            .values()
            .any(|bot| bot.owner == eve),
        "a frozen reconnect does not offer the initial Bot"
    );

    member.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}
