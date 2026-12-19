//! Welcome-Bot and Space settings behavior.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_member_joining_a_space_with_a_model_receives_neha() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    // A recorded Provider with a default Model is what lets this Space run a
    // Bot; the address is never contacted.
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;

    let session = join(&running, "", "Eve", "correct horse battery").await;
    let member: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;

    // The join left the Member one Bot, named for the first-run experience the
    // client would otherwise show, and pointed the slot at it.
    let bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let bots = bots.as_array().unwrap();
    assert_eq!(bots.len(), 1);
    let bot = &bots[0];
    assert_eq!(bot["name"], "Neha");
    assert_eq!(bot["primary"], true);
    assert_eq!(bot["owner"], json!(member));
    assert_eq!(bot["access"], json!({"kind": "owner_only"}));
    let value = bot["picture"]["value"]
        .as_u64()
        .expect("a welcome d20 result");
    assert!(
        (1..=20).contains(&value),
        "the welcome rolls a face: {value}"
    );
    assert!(
        bot["picture"]["colour"].is_string(),
        "the welcome stores a colour: {}",
        bot["picture"]
    );

    // Its Chat belongs to the Member.
    let chat: Id = serde_json::from_value(bot["chat"].clone()).unwrap();
    let chats = command(&mut socket, Id::new(), CommandCall::ChatList).await;
    let chats = chats.as_array().unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0]["id"], json!(chat));
    assert_eq!(chats[0]["owner"], json!(member));
    assert_eq!(chats[0]["bot"], bot["id"]);

    // It starts on the Member's own Space Computer, not the Owner's.
    let computer: Id = serde_json::from_value(bot["computer"].clone()).unwrap();
    let computers = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let computer = computers
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .expect("the Bot's Computer is listed");
    assert_eq!(computer["owner"], json!(member));
    assert_eq!(computer["kind"], "hosted");
    assert_eq!(computer["name"], "Space Computer");
    assert_eq!(computer["space"], true);

    socket.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_joining_a_space_without_a_model_receives_neha_without_a_model() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    let session = join(&running, "", "Eve", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;

    // Even before any Provider is connected, both the Owner and a joining
    // Member receive Neha as their Primary Bot (with no explicit Model) so
    // onboarding can happen directly inside Neha's Chat.
    let member_bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let member_bots = member_bots.as_array().unwrap();
    assert_eq!(member_bots.len(), 1);
    assert_eq!(member_bots[0]["name"], "Neha");
    assert_eq!(member_bots[0]["primary"], true);
    assert!(member_bots[0]["model"].is_null());
    let member_chats = command(&mut socket, Id::new(), CommandCall::ChatList).await;
    assert_eq!(member_chats.as_array().unwrap().len(), 1);

    let owner_bots = command(&mut owner, Id::new(), CommandCall::BotList).await;
    let owner_bots = owner_bots.as_array().unwrap();
    assert_eq!(owner_bots.len(), 1);
    assert_eq!(owner_bots[0]["name"], "Neha");
    assert_eq!(owner_bots[0]["primary"], true);
    assert!(owner_bots[0]["model"].is_null());

    socket.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_welcome_leaves_the_join_and_no_workspace() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;

    // The Owner's Provider write offered the Owner Neha, and its Workspace
    // exists. The record now refuses the Member's offer. The join that already
    // landed must stand, and the Workspace the offer made must not outlive it.
    let workspaces = running.test_fields().home.root().join("workspaces");
    let before = std::fs::read_dir(&workspaces).unwrap().count();
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test("primary_bot_init:");
    let session = join(&running, "", "Eve", "correct horse battery").await;
    let token = session["token"].as_str().expect("the join still signs in");
    assert_eq!(
        std::fs::read_dir(&workspaces).unwrap().count(),
        before,
        "the refused offer leaves no Workspace"
    );

    // The Member's next connection makes the same offer again, and it lands.
    let mut socket = open_socket(&running, token).await;
    let known = command(&mut socket, Id::new(), CommandCall::BotList).await;
    assert_eq!(known.as_array().unwrap().len(), 1);
    assert_eq!(known[0]["name"], "Neha");

    socket.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_update_patches_settings_and_ignores_welcome_bot() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;

    // Settings start on for a Space that never wrote them. This Local test
    // Space is not a Hosted deployment.
    let settings = command(&mut owner, Id::new(), CommandCall::SpaceSettings).await;
    assert_eq!(settings["welcome_bot"], true);
    assert_eq!(settings["standing_work_paused"], false);
    assert_eq!(settings["allow_personal_providers"], true);
    assert_eq!(settings["hosted"], false);
    assert_eq!(settings["your_spaces_url"], Value::Null);
    assert_eq!(settings["space_name"], Value::Null);

    // An old client's full payload still decodes into the patch fields.
    let old: CommandCall = serde_json::from_value(json!({
        "name": "space_update",
        "args": {
            "welcome_bot": false,
            "standing_work_paused": false,
            "allow_personal_providers": true,
        }
    }))
    .expect("an old client's SpaceUpdate payload decodes");
    assert_eq!(
        old,
        CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            standing_work_paused: Some(false),
            allow_personal_providers: Some(true),
        }
    );
    let changed = command(&mut owner, Id::new(), old).await;
    assert_eq!(changed["welcome_bot"], true);
    assert_eq!(changed["standing_work_paused"], false);
    assert_eq!(changed["allow_personal_providers"], true);

    // A new client may omit unchanged fields entirely. Patching one setting
    // keeps the value an earlier patch set on another.
    let patch: CommandCall = serde_json::from_value(json!({
        "name": "space_update",
        "args": {"standing_work_paused": true},
    }))
    .expect("a partial SpaceUpdate payload decodes");
    assert_eq!(
        patch,
        CommandCall::SpaceUpdate {
            welcome_bot: None,
            standing_work_paused: Some(true),
            allow_personal_providers: None,
        }
    );
    let paused = command(&mut owner, Id::new(), patch).await;
    assert_eq!(paused["welcome_bot"], true);
    assert_eq!(paused["standing_work_paused"], true);
    assert_eq!(paused["allow_personal_providers"], true);
    let restricted = command(
        &mut owner,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(false),
            standing_work_paused: None,
            allow_personal_providers: Some(false),
        },
    )
    .await;
    assert_eq!(restricted["welcome_bot"], true);
    assert_eq!(restricted["standing_work_paused"], true);
    assert_eq!(restricted["allow_personal_providers"], false);
    let settings = command(&mut owner, Id::new(), CommandCall::SpaceSettings).await;
    assert_eq!(settings["welcome_bot"], true);
    assert_eq!(settings["standing_work_paused"], true);
    assert_eq!(settings["allow_personal_providers"], false);

    // A joining Member still receives Neha after `welcome_bot: false`.
    let session = join(&running, "", "Eve", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&running, token).await;
    let bots = command(&mut member, Id::new(), CommandCall::BotList).await;
    let bots = bots.as_array().unwrap();
    assert_eq!(bots.len(), 1);
    assert_eq!(bots[0]["name"], "Neha");
    assert_eq!(bots[0]["primary"], true);
    assert_eq!(
        command(&mut member, Id::new(), CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Every User reads the settings; only the Owner or an Admin changes them.
    let settings = command(&mut member, Id::new(), CommandCall::SpaceSettings).await;
    assert_eq!(settings["welcome_bot"], true);
    assert_eq!(settings["standing_work_paused"], true);
    assert_eq!(settings["allow_personal_providers"], false);
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(true),
            standing_work_paused: Some(false),
            allow_personal_providers: Some(true),
        },
    )
    .await;
    assert_eq!(refused.unwrap_err().0, ErrorCode::Forbidden);

    member.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_settings_update_replays_its_recorded_result() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    let command_id = Id::new();
    let update = CommandCall::SpaceUpdate {
        welcome_bot: Some(false),
        standing_work_paused: Some(false),
        allow_personal_providers: None,
    };

    let first = try_command(&mut owner, command_id, update.clone())
        .await
        .unwrap();
    let second = try_command(&mut owner, command_id, update).await.unwrap();
    // The retry answers the recorded result instead of failing its owner check
    // or writing a second event.
    assert_eq!(first.0, second.0);
    assert_eq!(first.1, second.1);
    assert_eq!(first.1["welcome_bot"], true);
    assert_eq!(first.1["standing_work_paused"], false);
    assert_eq!(first.1["allow_personal_providers"], true);
    let owner_id = running
        .test_fields()
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the Space has an Owner");
    assert_eq!(first.1["user"], json!(owner_id.id));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 1_000)
        .await
        .unwrap()
        .events;
    let updated: Vec<_> = events
        .iter()
        .filter(|event| event.kind == EventKind::SpaceUpdated)
        .collect();
    assert_eq!(updated.len(), 1);
    // `welcome_bot` is always written on, and an absent setting stays out of
    // the event.
    assert_eq!(
        updated[0].data,
        json!({"welcome_bot": true, "standing_work_paused": false})
    );

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_sees_a_space_settings_change() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    let (_member, member_token) = add_joined_member(&running, "Grace").await;
    let mut member = open_socket(&running, &member_token).await;
    // Both sockets start from a snapshot and read the stream live from here on.
    snapshot_events(&mut owner).await;
    snapshot_events(&mut member).await;

    let (_result, mut owner_events) = command_with_events(
        &mut owner,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: None,
            standing_work_paused: Some(true),
            allow_personal_providers: None,
        },
    )
    .await;

    // A setting is every member's, so a member who did not write it sees the
    // change and refreshes the Members list.
    let member_event =
        wait_for_event(&mut member, |event| event.kind == EventKind::SpaceUpdated).await;
    assert_eq!(
        member_event.data,
        json!({"welcome_bot": true, "standing_work_paused": true})
    );
    // The command answer can overtake its broadcast. Use the frames captured
    // before Confirmed first, and only then wait on the owner's socket.
    let owner_event = match owner_events
        .iter()
        .find(|event| event.kind == EventKind::SpaceUpdated)
        .cloned()
    {
        Some(event) => event,
        None => wait_for_event(&mut owner, |event| event.kind == EventKind::SpaceUpdated).await,
    };
    assert_eq!(
        owner_event.data,
        json!({"welcome_bot": true, "standing_work_paused": true})
    );
    assert_eq!(owner_event.seq, member_event.seq);
    if !owner_events
        .iter()
        .any(|event| event.seq == owner_event.seq)
    {
        owner_events.push(owner_event.clone());
    }
    owner_events.extend(live_events(&mut owner).await);
    assert_eq!(
        owner_events
            .iter()
            .filter(|event| event.kind == EventKind::SpaceUpdated && event.seq == owner_event.seq)
            .count(),
        1,
        "the command publishes its SpaceUpdated exactly once"
    );

    member.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}
