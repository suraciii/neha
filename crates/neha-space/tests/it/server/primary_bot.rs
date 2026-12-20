//! The initial Bot offer and the Primary Bot invariants through the real
//! service.

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, BotAccess, EventDraft, EventKind};
use neha::seq::Seq;
use neha::surface::{BotSharing, CommandCall};
use serde_json::json;

use super::*;

/// Returns the record's events in order.
async fn record_events(running: &Running) -> Vec<neha::record::Event> {
    running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
}

/// Returns the record's Event kinds in order.
async fn record_kinds(running: &Running) -> Vec<EventKind> {
    record_events(running)
        .await
        .iter()
        .map(|event| event.kind)
        .collect()
}

/// Appends one historical record batch directly, as an older release wrote it.
async fn append_history(running: &Running, fingerprint: &str, drafts: Vec<EventDraft>) {
    running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            fingerprint.to_owned(),
            drafts,
        ))
        .await
        .unwrap();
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
async fn a_legacy_clear_is_refused_and_keeps_neha_primary() {
    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;
    let initial = bots(&mut owner).await;
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0]["name"], "Neha");
    assert_eq!(initial[0]["primary"], true);
    let bot: Id = serde_json::from_value(initial[0]["id"].clone()).unwrap();

    // An old client's clear cannot empty the fixed Primary Bot slot.
    let refused = try_command(
        &mut owner,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: None },
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidArgument);
    assert_eq!(refused.1, "Primary Bot cannot be changed");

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
        "the refused clear never triggers a second offer"
    );
    assert_eq!(known[0]["id"], json!(bot));
    assert_eq!(known[0]["primary"], true);

    let mut again = open_socket(&running, &token).await;
    assert_eq!(bots(&mut again).await.len(), 1, "the offer happens once");
    again.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn setting_the_current_primary_bot_is_idempotent_and_switches_are_refused() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _token) = admin(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let known = bots(&mut owner).await;
    let primary: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    let owner_id: Id = serde_json::from_value(known[0]["owner"].clone()).unwrap();
    let created = command(&mut owner, Id::new(), add_bot("Writer", None)).await;
    let other: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    assert_ne!(primary, other);

    let before = record_events(&running).await.len();
    let confirmed = command(
        &mut owner,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: Some(primary) },
    )
    .await;
    assert_eq!(confirmed["primary_bot"], json!(primary));
    assert_eq!(confirmed["user"], json!(owner_id));
    assert_eq!(
        record_events(&running).await.len(),
        before,
        "an idempotent confirmation writes no event"
    );

    let switched = try_command(
        &mut owner,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: Some(other) },
    )
    .await
    .unwrap_err();
    assert_eq!(switched.0, ErrorCode::InvalidArgument);
    assert_eq!(switched.1, "Primary Bot cannot be changed");
    let cleared = try_command(
        &mut owner,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: None },
    )
    .await
    .unwrap_err();
    assert_eq!(cleared.0, ErrorCode::InvalidArgument);
    assert_eq!(cleared.1, "Primary Bot cannot be changed");

    let known = bots(&mut owner).await;
    assert_eq!(
        known
            .iter()
            .find(|bot| bot["id"] == json!(primary))
            .expect("the Primary Bot remains")["primary"],
        true
    );
    assert_eq!(
        known
            .iter()
            .find(|bot| bot["id"] == json!(other))
            .expect("the other Bot remains")["primary"],
        false
    );

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_primary_bot_cannot_be_deleted_shared_or_switched() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _token) = admin(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let known = bots(&mut owner).await;
    let primary: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    let created = command(&mut owner, Id::new(), add_bot("Writer", None)).await;
    let other: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    let deleted = try_command(
        &mut owner,
        Id::new(),
        CommandCall::BotDelete { bot: primary },
    )
    .await
    .unwrap_err();
    assert_eq!(deleted.0, ErrorCode::InvalidArgument);
    assert_eq!(deleted.1, "Primary Bot cannot be deleted");

    let session = join(&running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    for access in [BotAccess::Everyone, BotAccess::Named { users: vec![eve] }] {
        let refused = try_command(
            &mut owner,
            Id::new(),
            CommandCall::BotSharing(BotSharing {
                bot: primary,
                access,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(refused.0, ErrorCode::InvalidArgument);
        assert_eq!(refused.1, "Primary Bot cannot be shared");
    }

    // Naming the current Primary Bot with OwnerOnly answers idempotently, and
    // another Bot still shares normally.
    let confirmed = command(
        &mut owner,
        Id::new(),
        CommandCall::BotSharing(BotSharing {
            bot: primary,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    assert_eq!(confirmed["access"], json!({"kind": "owner_only"}));
    let shared = command(
        &mut owner,
        Id::new(),
        CommandCall::BotSharing(BotSharing {
            bot: other,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    assert_eq!(shared["access"], json!({"kind": "everyone"}));

    let switched = try_command(
        &mut owner,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: Some(other) },
    )
    .await
    .unwrap_err();
    assert_eq!(switched.0, ErrorCode::InvalidArgument);
    assert_eq!(switched.1, "Primary Bot cannot be changed");
    let cleared = try_command(
        &mut owner,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: None },
    )
    .await
    .unwrap_err();
    assert_eq!(cleared.0, ErrorCode::InvalidArgument);
    assert_eq!(cleared.1, "Primary Bot cannot be changed");

    let known = bots(&mut owner).await;
    assert_eq!(known.len(), 2, "the refused delete keeps both Bots");
    let row = known
        .iter()
        .find(|bot| bot["id"] == json!(primary))
        .expect("the Primary Bot remains");
    assert_eq!(row["primary"], true);
    assert_eq!(row["access"], json!({"kind": "owner_only"}));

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
    let known = bots(&mut owner).await;
    assert_eq!(known.len(), 1);
    let owner_primary: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    // A non-Primary Bot may still be shared with other Members.
    let created = command(&mut owner, Id::new(), add_bot("Scout", None)).await;
    let shared_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let shared = command(
        &mut owner,
        Id::new(),
        CommandCall::BotSharing(BotSharing {
            bot: shared_bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    assert_eq!(shared["access"], json!({"kind": "everyone"}));

    let session = join(&running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&running, token).await;

    let known = bots(&mut member).await;
    let shared = known
        .iter()
        .find(|bot| bot["id"] == json!(shared_bot))
        .expect("a shared Bot is listed");
    assert_eq!(shared["primary"], false);
    let own = known
        .iter()
        .find(|bot| bot["owner"] == json!(eve))
        .expect("the member's own Bot is listed");
    assert_eq!(own["primary"], true);
    let own_id: Id = serde_json::from_value(own["id"].clone()).unwrap();
    assert_ne!(own_id, owner_primary);

    // The member cannot point their slot at the owner's shared Bot.
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::UserPrimaryBotSet {
            bot: Some(shared_bot),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, ErrorCode::NotFound);
    assert_eq!(refused.1, "no such Bot");

    // Confirming the member's current Primary Bot is idempotent.
    let set = command(
        &mut member,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: Some(own_id) },
    )
    .await;
    assert_eq!(set["primary_bot"], json!(own_id));
    assert_eq!(set["user"], json!(eve));

    // Clearing it or switching to another owned Bot is refused.
    let cleared = try_command(
        &mut member,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: None },
    )
    .await
    .unwrap_err();
    assert_eq!(cleared.0, ErrorCode::InvalidArgument);
    assert_eq!(cleared.1, "Primary Bot cannot be changed");
    let second = command(&mut member, Id::new(), add_bot("Writer", None)).await;
    let second: Id = serde_json::from_value(second["bot"]["id"].clone()).unwrap();
    let switched = try_command(
        &mut member,
        Id::new(),
        CommandCall::UserPrimaryBotSet { bot: Some(second) },
    )
    .await
    .unwrap_err();
    assert_eq!(switched.0, ErrorCode::InvalidArgument);
    assert_eq!(switched.1, "Primary Bot cannot be changed");

    let marked = bots(&mut member)
        .await
        .into_iter()
        .find(|bot| bot["id"] == json!(own_id))
        .unwrap();
    assert_eq!(marked["primary"], true);

    member.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_historical_shared_primary_bot_replays_and_can_be_reclaimed() {
    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let known = bots(&mut owner).await;
    let primary: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    let owner_id: Id = serde_json::from_value(known[0]["owner"].clone()).unwrap();

    // A historical record had shared the owner's Primary Bot with everyone.
    append_history(
        &running,
        "historical-shared-primary",
        vec![EventDraft::new(
            EventKind::BotAccessChanged,
            Author::User(owner_id),
            json!({"bot": primary, "access": {"kind": "everyone"}}),
        )],
    )
    .await;

    let home = running.test_fields().home.clone();
    owner.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(home, 0)
        .await
        .expect("the historical shared Primary Bot replays");
    let mut owner = open_socket(&restarted, &token).await;
    let known = bots(&mut owner).await;
    assert_eq!(known.len(), 1);
    assert_eq!(known[0]["id"], json!(primary));
    assert_eq!(known[0]["primary"], true);
    assert_eq!(known[0]["access"], json!({"kind": "everyone"}));

    // The historical share stays replayable, but sharing it again is refused;
    // taking it back to OwnerOnly reclaims it.
    let refused = try_command(
        &mut owner,
        Id::new(),
        CommandCall::BotSharing(BotSharing {
            bot: primary,
            access: BotAccess::Everyone,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidArgument);
    assert_eq!(refused.1, "Primary Bot cannot be shared");
    let reclaimed = command(
        &mut owner,
        Id::new(),
        CommandCall::BotSharing(BotSharing {
            bot: primary,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    assert_eq!(reclaimed["access"], json!({"kind": "owner_only"}));
    let known = bots(&mut owner).await;
    assert_eq!(known[0]["primary"], true);
    assert_eq!(known[0]["access"], json!({"kind": "owner_only"}));

    owner.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_historical_welcome_bot_off_does_not_suppress_a_joining_members_primary_bot() {
    let (_dir, running, invite) = running().await;
    let (mut owner, owner_token) = admin(&running, &invite).await;
    let owner_id: Id = neha_space::test_support::server::authenticated(&running, &owner_token)
        .await
        .account
        .id;

    // A historical event turned the retired First Bot setting off.
    append_history(
        &running,
        "historical-welcome-bot-off",
        vec![EventDraft::new(
            EventKind::SpaceUpdated,
            Author::User(owner_id),
            json!({"welcome_bot": false, "standing_work_paused": false}),
        )],
    )
    .await;

    let home = running.test_fields().home.clone();
    owner.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(home, 0)
        .await
        .expect("the historical SpaceUpdated replays");

    // A joining Member receives Neha even with no default Model and the
    // historical setting off.
    let session = join(&restarted, "", "Eve", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&restarted, token).await;
    let known = bots(&mut member).await;
    assert_eq!(known.len(), 1);
    assert_eq!(known[0]["name"], "Neha");
    assert_eq!(known[0]["primary"], true);
    assert!(known[0]["model"].is_null());

    member.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_legacy_zero_bot_member_restores_neha_once() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_token) = admin(&running, &invite).await;
    let session = join(&running, "", "Eve", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut member = open_socket(&running, &token).await;
    let known = bots(&mut member).await;
    assert_eq!(known.len(), 1);
    let old_bot: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    member.close(None).await.unwrap();

    // A historical record deleted the offered Bot before the Primary Bot was
    // permanent: `primary_bot_initialized` stays set and the old offer command
    // is still recorded.
    append_history(
        &running,
        "historical-primary-delete",
        vec![EventDraft::new(
            EventKind::BotDeleted,
            Author::User(eve),
            json!({"bot": old_bot, "deleted_by": eve, "groups": []}),
        )],
    )
    .await;

    let home = running.test_fields().home.clone();
    owner.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(home, 0)
        .await
        .expect("the historical 0-Bot record replays");

    // Two concurrent handshakes restore one Neha through the distinct restore
    // command instead of creating two Bots or reusing the spent offer command.
    let (mut first_socket, mut second_socket) = tokio::join!(
        open_socket(&restarted, &token),
        open_socket(&restarted, &token),
    );
    let first = bots(&mut first_socket).await;
    let second = bots(&mut second_socket).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0]["name"], "Neha");
    assert_eq!(first[0]["primary"], true);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0]["id"], first[0]["id"]);
    let restored_bot: Id = serde_json::from_value(first[0]["id"].clone()).unwrap();
    assert_ne!(restored_bot, old_bot);

    let restore_command = neha_record::state::primary_bot_restore_command(eve);
    let events = record_events(&restarted).await;
    let restore_events: Vec<_> = events
        .iter()
        .filter(|event| event.command == Some(restore_command))
        .collect();
    assert_eq!(
        restore_events.len(),
        3,
        "the restore records BotCreated, ChatCreated, and UserPrimaryBotSet"
    );
    assert_eq!(
        restore_events
            .iter()
            .filter(|event| event.kind == EventKind::BotCreated
                && event.data["bot"] == json!(restored_bot))
            .count(),
        1
    );
    {
        let state = restarted.test_fields().state.read().unwrap();
        assert_eq!(state.primary_bot(eve), Some(restored_bot));
        assert!(state.primary_bot_initialized(eve));
        assert_eq!(
            state.bots.values().filter(|bot| bot.owner == eve).count(),
            1
        );
    }

    let mut again = open_socket(&restarted, &token).await;
    assert_eq!(bots(&mut again).await.len(), 1, "no second restore");
    again.close(None).await.unwrap();
    first_socket.close(None).await.unwrap();
    second_socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_departing_members_primary_bot_is_deleted() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_token) = admin(&running, &invite).await;
    let owner_known = bots(&mut owner).await;
    let owner_bot: Id = serde_json::from_value(owner_known[0]["id"].clone()).unwrap();

    let session = join(&running, "", "Eve", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut member = open_socket(&running, &token).await;
    let known = bots(&mut member).await;
    assert_eq!(known.len(), 1);
    assert_eq!(known[0]["name"], "Neha");
    assert_eq!(known[0]["primary"], true);
    let eve_bot: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    member.close(None).await.unwrap();

    // The shared departure cleanup disposes of the Member's Primary Bot with
    // the rest of their assets.
    let account = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account;
    neha_space::test_support::server::remove_account(&running, &account, 1)
        .await
        .unwrap();

    {
        let state = running.test_fields().state.read().unwrap();
        assert!(!state.bots.contains_key(&eve_bot));
        assert!(
            state.bots.values().all(|bot| bot.owner != eve),
            "every Bot of the departing Member is deleted"
        );
        assert_eq!(state.primary_bot(eve), None);
        assert!(
            state.bots.contains_key(&owner_bot),
            "another Member's Primary Bot stays"
        );
    }
    let events = record_events(&running).await;
    assert!(events.iter().any(|event| {
        event.kind == EventKind::BotDeleted && event.data["bot"] == json!(eve_bot)
    }));
    let owner_known = bots(&mut owner).await;
    assert_eq!(owner_known.len(), 1);
    assert_eq!(owner_known[0]["id"], json!(owner_bot));
    assert_eq!(owner_known[0]["primary"], true);

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_pointer_replays_without_a_primary_when_no_bot_is_owned() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _token) = admin(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let known = bots(&mut owner).await;
    let bot: Id = serde_json::from_value(known[0]["id"].clone()).unwrap();
    let owner_id: Id = serde_json::from_value(known[0]["owner"].clone()).unwrap();

    // A historical record deleted the Bot and then left a pointer naming it.
    // The projection drops the pointer instead of failing the record.
    append_history(
        &running,
        "historical-primary-delete",
        vec![EventDraft::new(
            EventKind::BotDeleted,
            Author::User(owner_id),
            json!({"bot": bot, "deleted_by": owner_id, "groups": []}),
        )],
    )
    .await;
    append_history(
        &running,
        "stale-primary-pointer",
        vec![EventDraft::new(
            EventKind::UserPrimaryBotSet,
            Author::User(owner_id),
            json!({"user": owner_id, "bot": bot}),
        )],
    )
    .await;

    let home = running.test_fields().home.clone();
    owner.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(home, 0).await.expect("the record replays");
    {
        let state = restarted.test_fields().state.read().unwrap();
        assert!(state.bots.is_empty());
        assert_eq!(state.primary_bot(owner_id), None);
    }

    restarted.shutdown().await;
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
