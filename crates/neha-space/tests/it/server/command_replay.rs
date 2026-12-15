//! Command idempotency and recorded create-command replay.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn every_command_gets_accepted_committed_and_confirmed() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: Id::new(),
                command: CommandCall::BotCreate(BotCreate {
                    working_dir: None,
                    description: None,
                    name: "Scout".to_owned(),
                    computer: None,
                    thinking: None,

                    model: None,
                    picture: None,

                    instructions: None,
                }),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    let mut seen = Vec::new();
    loop {
        match next_frame(&mut socket, None).await {
            ServerFrame::Heartbeat { .. } => {}
            frame => {
                let last = matches!(frame, ServerFrame::Confirmed { .. });
                seen.push(frame);
                if last {
                    break;
                }
            }
        }
    }

    assert!(matches!(seen[0], ServerFrame::Accepted { .. }));
    assert!(matches!(seen[1], ServerFrame::Committed { .. }));
    assert!(matches!(seen.last(), Some(ServerFrame::Confirmed { .. })));
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_picture_has_no_committed_frame_on_first_call_or_replay() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: Some(neha::surface::BotPicture::Dice {
                colour: neha::surface::BotPictureColour::Cyan,
                value: 8,
            }),

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let call = CommandCall::BotUpdate(BotUpdate {
        working_dir: None,
        clear_working_dir: false,
        description: None,
        clear_description: false,
        bot,
        picture: Some(neha::surface::BotPicture::Dice {
            colour: neha::surface::BotPictureColour::Cyan,
            value: 8,
        }),
        name: None,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove: None,
        model: None,
        thinking: None,
        reset_model: false,
        reset_thinking: false,
        response_mode: None,
        manage_bots: None,

        instructions: None,
        clear_instructions: false,
        computer: None,
    });
    let command_id = Id::new();

    async fn frames(socket: &mut Socket, id: Id, call: CommandCall) -> Vec<ServerFrame> {
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Command { id, command: call })
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();
        let mut seen = Vec::new();
        loop {
            match next_frame(socket, None).await {
                ServerFrame::Heartbeat { .. } => {}
                frame => {
                    let confirmed = matches!(frame, ServerFrame::Confirmed { .. });
                    seen.push(frame);
                    if confirmed {
                        return seen;
                    }
                }
            }
        }
    }

    for _ in 0..2 {
        let seen = frames(&mut socket, command_id, call.clone()).await;
        assert!(
            seen.iter()
                .any(|frame| matches!(frame, ServerFrame::Accepted { id } if *id == command_id))
        );
        assert!(
            seen.iter().any(
                |frame| matches!(frame, ServerFrame::Confirmed { id, .. } if *id == command_id)
            )
        );
        assert!(
            !seen
                .iter()
                .any(|frame| matches!(frame, ServerFrame::Committed { .. })),
            "a picture repeat writes no event: {seen:?}"
        );
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_update_replays_after_its_bot_is_deleted_only_for_its_owner() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _) = admin(&running, &invite).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let call = CommandCall::BotUpdate(BotUpdate {
        working_dir: None,
        clear_working_dir: false,
        description: None,
        clear_description: false,
        bot,
        picture: Some(neha::surface::BotPicture::Dice {
            colour: neha::surface::BotPictureColour::Cyan,
            value: 8,
        }),
        name: None,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove: None,
        model: None,
        thinking: None,
        reset_model: false,
        reset_thinking: false,
        response_mode: None,
        manage_bots: None,

        instructions: None,
        clear_instructions: false,
        computer: None,
    });
    let command_id = Id::new();
    let updated = command(&mut socket, command_id, call.clone()).await;
    command(&mut socket, Id::new(), CommandCall::BotDelete { bot }).await;

    let replayed = command(&mut socket, command_id, call.clone()).await;
    assert_eq!(replayed, updated);

    let CommandCall::BotUpdate(mut different) = call.clone() else {
        unreachable!("the recorded call is a Bot update");
    };
    different.picture = Some(neha::surface::BotPicture::Dice {
        colour: neha::surface::BotPictureColour::Cyan,
        value: 9,
    });
    let different = CommandCall::BotUpdate(different);
    let owner_conflict = try_command(&mut socket, command_id, different.clone()).await;
    assert!(
        matches!(owner_conflict, Err((ErrorCode::IdempotencyConflict, _))),
        "the owner still learns that changed parameters conflict: {owner_conflict:?}"
    );

    let grace = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace).await;
    let matching = try_command(&mut grace_socket, command_id, call).await;
    let changed = try_command(&mut grace_socket, command_id, different).await;
    let matching = matching.unwrap_err();
    let changed = changed.unwrap_err();
    assert_eq!(matching.0, ErrorCode::Forbidden);
    assert_eq!(changed.0, ErrorCode::Forbidden);
    assert_eq!(
        matching.1, changed.1,
        "parameter matching does not change the owner refusal"
    );

    grace_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_command_with_new_parameters_conflicts() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let command_id = Id::new();

    command(
        &mut socket,
        command_id,
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let conflict = try_command(
        &mut socket,
        command_id,
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Other".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;

    assert!(matches!(conflict, Err((ErrorCode::IdempotencyConflict, _))));
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_message_sees_the_previous_one() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, seen) = recording_provider().await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();

    send(&mut socket, chat, "hello").await;
    send(&mut socket, chat, "again").await;

    {
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let messages = requests[1]["messages"].as_array().unwrap();
        let texts: Vec<_> = messages
            .iter()
            .map(|message| message["content"].as_str().unwrap_or_default())
            .collect();
        assert!(texts.contains(&"hello"));
        assert!(texts.contains(&"Hello from fake"));
        assert!(texts.contains(&"again"));
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn replaying_create_commands_has_no_side_effects() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (provider, provider_task) = fake_provider().await;
    let provider_command = Id::new();
    let add = provider_base(provider);

    let added = command(&mut socket, provider_command, add.clone()).await;
    command(&mut socket, provider_command, add).await;

    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    assert_eq!(models.as_array().unwrap().len(), 1);
    assert_eq!(models[0]["is_default"], true);

    let create = Id::new();
    let bot_command = CommandCall::BotCreate(BotCreate {
        working_dir: None,
        description: None,
        name: "Scout".to_owned(),
        computer: None,
        thinking: None,

        model: None,
        picture: None,

        instructions: None,
    });
    let first = command(&mut socket, create, bot_command.clone()).await;
    let second = command(&mut socket, create, bot_command).await;
    assert_eq!(first, second);
    let bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    assert_eq!(
        bots.as_array()
            .unwrap()
            .iter()
            .filter(|bot| bot["name"] == "Scout")
            .count(),
        1,
        "the replay creates no second Scout"
    );

    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let home = running.server_home();
    let database = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        home.join("db/neha.sqlite3").display()
    ))
    .await
    .unwrap();
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM space_secrets WHERE name LIKE 'provider:%' ORDER BY name",
    )
    .fetch_all(&database)
    .await
    .unwrap();
    assert_eq!(
        names,
        vec![format!("provider:{provider}")],
        "a replay must not leave an orphan Provider key"
    );
    database.close().await;
    let computers = std::fs::read_dir(home.join("workspaces")).unwrap().count();
    assert_eq!(computers, 1, "a replay must not leave an orphan workspace");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_bot_create_replays_for_its_creator() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let call = add_bot("Scout", None);
    let created = command(&mut socket, Id::new(), call.clone()).await;
    // A result written before the top-level `user` names the creator as
    // the Bot's owner instead.
    let mut legacy = created.clone();
    legacy.as_object_mut().unwrap().remove("user");
    let command_id = Id::new();
    running
        .test_fields()
        .store
        .record_command_result(command_id, &command_fingerprint(&call), legacy.clone())
        .await
        .unwrap();
    let replay = command(&mut socket, command_id, call.clone()).await;
    assert_eq!(replay, legacy);

    let grace = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace).await;
    let refused = try_command(&mut grace_socket, command_id, call).await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "another account cannot replay an old Bot create: {refused:?}"
    );

    grace_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_bot_create_answers_only_its_creator() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let command_id = Id::new();
    let call = add_bot("Scout", None);
    let created = command(&mut socket, command_id, call.clone()).await;
    assert!(
        created["user"].is_string(),
        "the result names the User it belongs to"
    );

    let grace = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace).await;
    let refused = try_command(&mut grace_socket, command_id, call).await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "another account cannot read a recorded Bot create: {refused:?}"
    );
    let bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    assert_eq!(
        bots.as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["name"] == "Scout")
            .count(),
        1,
        "one Scout Bot was created"
    );

    grace_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_computer_add_answers_only_its_pairer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (_device, code) = pair_machine(&running).await;
    let command_id = Id::new();
    let call = add_computer(&code);
    let added = command(&mut socket, command_id, call.clone()).await;
    assert!(added["owner"].is_string(), "the answer names its owner");

    let grace = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace).await;
    let refused = try_command(&mut grace_socket, command_id, call.clone()).await;
    assert!(
        matches!(refused, Err((ErrorCode::NotFound, _))),
        "another account cannot read a recorded Computer add: {refused:?}"
    );
    let again = command(&mut socket, command_id, call).await;
    assert_eq!(again, added, "the owner gets its recorded answer");
    let computers = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert_eq!(
        computers
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["kind"] == "local")
            .count(),
        1,
        "one local Computer exists"
    );

    grace_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_command_answers_only_its_owner() {
    let (_dir, running, invite) = running().await;
    let (mut admin_socket, _admin_token) = admin(&running, &invite).await;
    // Rules apply to a Local Computer; pairing one is enough here.
    let (computer, _machine) =
        paired_computer_with_token(&mut admin_socket, &running, &machine_token_n(51)).await;
    let created = command(
        &mut admin_socket,
        Id::new(),
        add_bot("Scout", Some(computer)),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let made = command(
        &mut admin_socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Allow, "shell", None, None),
    )
    .await;
    let admin: Id = serde_json::from_value(made["user"].clone()).unwrap();
    let rule: Id = serde_json::from_value(made["rule"].clone()).unwrap();

    let grace_token = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace_token).await;
    let call = CommandCall::RuleRemove { rule };
    let fingerprint = command_fingerprint(&call);
    let before = running.test_fields().store.last_seq().await.unwrap();
    let command_id = Id::new();
    running
        .test_fields()
        .store
        .record_command_result(
            command_id,
            &fingerprint,
            json!({"rule": rule, "user": admin}),
        )
        .await
        .unwrap();

    let owner = try_command(&mut admin_socket, command_id, call.clone()).await;
    assert_eq!(
        owner.unwrap().1,
        json!({"rule": rule, "user": admin}),
        "the owner replays the exact confirmation"
    );
    let other = try_command(&mut grace_socket, command_id, call.clone()).await;
    assert!(
        matches!(other, Err((ErrorCode::Forbidden, _))),
        "another User cannot read the confirmation: {other:?}"
    );

    // A record made before results carried the owner is refused too.
    let legacy_id = Id::new();
    running
        .test_fields()
        .store
        .record_command_result(legacy_id, &fingerprint, json!({"rule": rule}))
        .await
        .unwrap();
    for socket in [&mut admin_socket, &mut grace_socket] {
        let legacy = try_command(socket, legacy_id, call.clone()).await;
        assert!(
            matches!(legacy, Err((ErrorCode::Forbidden, _))),
            "an unowned recorded result is not replayed: {legacy:?}"
        );
    }
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a replay writes no events"
    );

    grace_socket.close(None).await.unwrap();
    admin_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_replay_keeps_the_recorded_refreshed_from() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let added = command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(ProviderAdd {
            name: None,
            declarations: vec![ModelDeclaration {
                name: "m1".to_owned(),
                overrides: ModelOverrides::default(),
            }],
            metadata_vendor: None,
            protocol: ProviderProtocol::ChatCompletions,
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            models: Vec::new(),
            default_model: Some("m1".to_owned()),
            thinking: None,
            vendor: None,
            discover: false,
            selected_models: Vec::new(),
            enabled_models: Vec::new(),
            personal: false,
        }),
    )
    .await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();

    // The same command id replays the recorded result instead of refreshing
    // again. Its answer must still carry the source it was recorded with, in
    // the shape the typed client reads.
    let command_id = Id::new();
    let first = command_wire(
        &mut socket,
        command_id,
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    assert_eq!(first["refreshed_from"], json!("named"));
    let replay = command_wire(
        &mut socket,
        command_id,
        CommandCall::ProviderRefresh { provider },
    )
    .await;
    assert_eq!(replay, first);

    let typed: neha_space::commands::responses::ProviderRefreshResult =
        serde_json::from_value(replay).expect("the replayed answer reads as the declared type");
    assert_eq!(typed.provider, provider);
    assert_eq!(typed.refreshed_from.as_deref(), Some("named"));

    // A record written before this field became part of the answer still
    // reads: the source is simply unknown.
    let mut historical = first;
    historical.as_object_mut().unwrap().remove("refreshed_from");
    let historical: neha_space::commands::responses::ProviderRefreshResult =
        serde_json::from_value(historical).expect("an older recorded answer still reads");
    assert_eq!(historical.refreshed_from, None);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}
