//! Command idempotency and recorded create-command replay.

use super::*;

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
        assert!(
            texts
                .iter()
                .any(|text| text.starts_with("hello\n\n[") && text.ends_with(']')),
            "the historical User message keeps its fixed timestamp suffix: {texts:?}"
        );
        assert!(texts.contains(&"Hello from fake"));
        assert!(
            texts
                .iter()
                .any(|text| text.starts_with("again\n\n[") && text.ends_with(']')),
            "current trigger message reaches the model: {texts:?}"
        );
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

/// One socket walks the command lifecycle: accepted/committed/confirmed
/// frames, a parameter conflict on one identifier, a repeated no-op update
/// with no committed frame, and a refresh replay that keeps its recorded
/// source. Replaying creates and refreshes leaves no side effects behind.
#[tokio::test(flavor = "multi_thread")]
async fn command_frames_confirm_work_and_replay_without_side_effects() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    // A provider and a Bot created twice under one command leave one of each.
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

    // A command writes accepted, committed, then confirmed frames in order.
    let command_id = Id::new();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: command_id,
                command: CommandCall::BotCreate(BotCreate {
                    description: None,
                    name: "Framed".to_owned(),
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

    // The same identifier with new parameters conflicts with the record.
    let conflict = try_command(
        &mut socket,
        command_id,
        CommandCall::BotCreate(BotCreate {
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

    // A repeated picture writes no event on the first call or its replay, so
    // neither answer carries a committed frame.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Picture".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: Some(neha::surface::BotPicture::Grokbot {
                shape: neha::surface::GrokbotShape::Cloud,
                gaze: neha::surface::GrokbotGaze::Left,
                colour: neha::surface::BotPictureColour::Cyan,
            }),

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let call = CommandCall::BotUpdate(BotUpdate {
        description: None,
        clear_description: false,
        bot,
        picture: Some(neha::surface::BotPicture::Grokbot {
            shape: neha::surface::GrokbotShape::Cloud,
            gaze: neha::surface::GrokbotGaze::Left,
            colour: neha::surface::BotPictureColour::Cyan,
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

    // A replayed refresh confirms the source it recorded, in the shape the
    // typed client reads; an older recorded answer without the source reads.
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

    let typed: neha_space_api::responses::ProviderRefreshResult =
        serde_json::from_value(replay).expect("the replayed answer reads as the declared type");
    assert_eq!(typed.provider, provider);
    assert_eq!(typed.refreshed_from.as_deref(), Some("named"));

    let mut historical = first;
    historical.as_object_mut().unwrap().remove("refreshed_from");
    let historical: neha_space_api::responses::ProviderRefreshResult =
        serde_json::from_value(historical).expect("an older recorded answer still reads");
    assert_eq!(historical.refreshed_from, None);

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

/// Every recorded answer names its owner: another account cannot read a Bot
/// create, an old unowned Bot create, a Computer add, a Bot update, or a rule
/// removal confirmation, and the owner still gets the exact recorded answer.
#[tokio::test(flavor = "multi_thread")]
async fn recorded_commands_replay_only_to_their_owner() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;

    // A recorded Computer add answers only the User who paired it.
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

    // A recorded Bot create answers only its creator.
    let command_id = Id::new();
    let call = add_bot("Creator", None);
    let created = command(&mut socket, command_id, call.clone()).await;
    assert!(
        created["user"].is_string(),
        "the result names the User it belongs to"
    );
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
            .filter(|entry| entry["name"] == "Creator")
            .count(),
        1,
        "one Creator Bot was created"
    );

    let owner: Id = serde_json::from_value(created["user"].clone()).unwrap();

    // A row written before schema 78 carries no actor, and one written before
    // the top-level `user` names the creator only as the Bot's owner. It still
    // replays for that creator and nobody else.
    let call = add_bot("Legacy", None);
    let created = command(&mut socket, Id::new(), call.clone()).await;
    let mut legacy = created.clone();
    legacy.as_object_mut().unwrap().remove("user");
    let command_id = Id::new();
    running
        .test_fields()
        .store
        .record_command_result(
            command_id,
            &command_fingerprint(&call),
            owner,
            legacy.clone(),
        )
        .await
        .unwrap();
    forget_receipt_actor(&running, command_id).await;
    let replay = command(&mut socket, command_id, call.clone()).await;
    assert_eq!(replay, legacy);
    let refused = try_command(&mut grace_socket, command_id, call.clone()).await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "another account cannot replay an old Bot create: {refused:?}"
    );

    // The receipt's actor is authoritative: a legacy marker naming another
    // User does not move the record.
    let mut conflicting = created;
    conflicting["user"] = json!(Id::new());
    let command_id = Id::new();
    running
        .test_fields()
        .store
        .record_command_result(command_id, &command_fingerprint(&call), owner, conflicting)
        .await
        .unwrap();
    command(&mut socket, command_id, call.clone()).await;
    let refused = try_command(&mut grace_socket, command_id, call).await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "the actor decides, not a conflicting legacy marker: {refused:?}"
    );

    // A Bot update replays after its Bot is deleted, only for its owner.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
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
        description: None,
        clear_description: false,
        bot,
        picture: Some(neha::surface::BotPicture::Grokbot {
            shape: neha::surface::GrokbotShape::Cloud,
            gaze: neha::surface::GrokbotGaze::Left,
            colour: neha::surface::BotPictureColour::Cyan,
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
    different.picture = Some(neha::surface::BotPicture::Grokbot {
        shape: neha::surface::GrokbotShape::Cloud,
        gaze: neha::surface::GrokbotGaze::Up,
        colour: neha::surface::BotPictureColour::Cyan,
    });
    let different = CommandCall::BotUpdate(different);
    let owner_conflict = try_command(&mut socket, command_id, different.clone()).await;
    assert!(
        matches!(owner_conflict, Err((ErrorCode::IdempotencyConflict, _))),
        "the owner still learns that changed parameters conflict: {owner_conflict:?}"
    );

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

    // A recorded rule removal answers only its owner; a legacy row that
    // carries its owner only as the `user` marker still replays, an unowned
    // historical result is refused to everyone, and a replay writes no events.
    let (computer, _machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(51)).await;
    let created = command(&mut socket, Id::new(), add_bot("OwnerRule", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let made = command(
        &mut socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Allow, "shell", None, None),
    )
    .await;
    let owner: Id = serde_json::from_value(made["user"].clone()).unwrap();
    let rule: Id = serde_json::from_value(made["rule"].clone()).unwrap();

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
            owner,
            json!({"rule": rule, "user": owner}),
        )
        .await
        .unwrap();

    let replayed = try_command(&mut socket, command_id, call.clone()).await;
    assert_eq!(
        replayed.unwrap().1,
        json!({"rule": rule, "user": owner}),
        "the owner replays the exact confirmation"
    );
    let other = try_command(&mut grace_socket, command_id, call.clone()).await;
    assert!(
        matches!(other, Err((ErrorCode::Forbidden, _))),
        "another User cannot read the confirmation: {other:?}"
    );
    assert_eq!(
        receipt_actor(&running, command_id).await,
        Some(owner.to_string()),
        "the receipt names the User who ran the command"
    );

    // A mute's declared result carries no `user` at all, so it shows the
    // actor column alone at work: a new row needs no marker to replay.
    let mute = CommandCall::NotificationMute {
        scope: neha::record::NotificationScope::Space,
        muted: true,
    };
    let mute_fingerprint = command_fingerprint(&mute);
    let mute_result = json!({"scope": {"kind": "space"}, "muted": true});
    let markerless_id = Id::new();
    running
        .test_fields()
        .store
        .record_command_result(markerless_id, &mute_fingerprint, owner, mute_result.clone())
        .await
        .unwrap();
    let replayed = try_command(&mut socket, markerless_id, mute.clone())
        .await
        .unwrap();
    assert_eq!(replayed.1, mute_result);
    let refused = try_command(&mut grace_socket, markerless_id, mute.clone()).await;
    assert!(matches!(refused, Err((ErrorCode::Forbidden, _))));

    // A pre-78 row without an actor follows its legacy `user` marker.
    let legacy_id = Id::new();
    let mut legacy_result = mute_result.clone();
    legacy_result["user"] = json!(owner);
    running
        .test_fields()
        .store
        .record_command_result(legacy_id, &mute_fingerprint, owner, legacy_result.clone())
        .await
        .unwrap();
    forget_receipt_actor(&running, legacy_id).await;
    let replayed = try_command(&mut socket, legacy_id, mute.clone()).await;
    assert_eq!(
        replayed.unwrap().1,
        legacy_result,
        "a legacy row replays to the User its marker names, unchanged"
    );
    let refused = try_command(&mut grace_socket, legacy_id, mute.clone()).await;
    assert!(matches!(refused, Err((ErrorCode::Forbidden, _))));

    // A row that names no owner either way is refused to everyone.
    let unowned_id = Id::new();
    running
        .test_fields()
        .store
        .record_command_result(unowned_id, &mute_fingerprint, owner, mute_result.clone())
        .await
        .unwrap();
    forget_receipt_actor(&running, unowned_id).await;
    for socket in [&mut socket, &mut grace_socket] {
        let legacy = try_command(socket, unowned_id, mute.clone()).await;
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
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Simulates a receipt an N-1 writer left behind: no schema 78 actor column.
async fn forget_receipt_actor(running: &Running, command: Id) {
    let database = receipt_database(running).await;
    sqlx::query("UPDATE commands SET actor_id = NULL WHERE command_id = ?")
        .bind(command.to_string())
        .execute(&database)
        .await
        .unwrap();
    database.close().await;
}

/// Reads the actor one receipt names, straight from the schema 78 column.
async fn receipt_actor(running: &Running, command: Id) -> Option<String> {
    let database = receipt_database(running).await;
    let actor = sqlx::query_scalar("SELECT actor_id FROM commands WHERE command_id = ?")
        .bind(command.to_string())
        .fetch_one(&database)
        .await
        .unwrap();
    database.close().await;
    actor
}

async fn receipt_database(running: &Running) -> sqlx::SqlitePool {
    let home = running.server_home();
    sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        home.join("db/neha.sqlite3").display()
    ))
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_read_only_command_does_not_block_subsequent_commands() {
    use tokio::sync::Notify;

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let entered_route = Arc::clone(&entered);
    let release_route = Arc::clone(&release);
    let slow_app = axum::Router::new().fallback(move || {
        let entered = Arc::clone(&entered_route);
        let release = Arc::clone(&release_route);
        async move {
            entered.notify_one();
            release.notified().await;
            axum::Json(json!({ "data": [{ "id": "fake-model" }] }))
        }
    });
    let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr = slow_listener.local_addr().unwrap();
    let slow_task = tokio::spawn(async move {
        let _ = axum::serve(slow_listener, slow_app).await;
    });

    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    let slow_id = Id::new();
    let fast_id = Id::new();
    let slow_frame = serde_json::to_string(&ClientFrame::Command {
        id: slow_id,
        command: CommandCall::ProviderTest(neha::surface::ProviderTest {
            protocol: Some(ProviderProtocol::ChatCompletions),
            base_url: Some(format!("http://{slow_addr}/v1")),
            api_key: "test-key".to_owned(),
            provider: None,
            vendor: None,
            model: None,
        }),
    })
    .unwrap();
    socket.send(Message::Text(slow_frame.into())).await.unwrap();

    // Wait until the slow external probe is actually in flight on the server.
    entered.notified().await;

    // A subsequent read-only command on the same WebSocket must complete
    // while `ProviderTest` is still blocked on the external HTTP request.
    let fast_frame = serde_json::to_string(&ClientFrame::Command {
        id: fast_id,
        command: CommandCall::SpaceSettings,
    })
    .unwrap();
    socket.send(Message::Text(fast_frame.into())).await.unwrap();

    let mut fast_confirmed = false;
    while !fast_confirmed {
        let frame = next_frame(&mut socket, Some(Duration::from_secs(5))).await;
        match frame {
            ServerFrame::Confirmed { id, .. } if id == fast_id => {
                fast_confirmed = true;
            }
            ServerFrame::Confirmed { id, .. } | ServerFrame::Error { id: Some(id), .. }
                if id == slow_id =>
            {
                panic!("slow ProviderTest should still be paused before release");
            }
            _ => {}
        }
    }

    release.notify_one();
    let mut slow_done = false;
    while !slow_done {
        let frame = next_frame(&mut socket, Some(Duration::from_secs(5))).await;
        match frame {
            ServerFrame::Confirmed { id, .. } | ServerFrame::Error { id: Some(id), .. }
                if id == slow_id =>
            {
                slow_done = true;
            }
            _ => {}
        }
    }

    socket.close(None).await.unwrap();
    slow_task.abort();
    running.shutdown().await;
}

/// Pipelining `FastRead -> Serial -> FastRead` preserves `R -> W` and `W -> R`
/// causal ordering, while saturating `SlowProbe` fast-fails with `Unavailable`
/// without blocking fast reads or serial mutations on the same socket.
#[tokio::test(flavor = "multi_thread")]
async fn slow_probe_cap_isolates_reads_and_serial_writes_preserving_causal_order() {
    use axum::{Router, routing::get};
    use futures_util::SinkExt;
    use neha::error::ErrorCode;
    use neha::surface::{ClientFrame, ProviderProtocol, ServerFrame};
    use std::sync::Arc;
    use tokio::sync::watch;
    use tokio_tungstenite::tungstenite::Message;

    let entered = Arc::new(tokio::sync::Semaphore::new(0));
    let (release_tx, release_rx) = watch::channel(false);
    let slow_entered = Arc::clone(&entered);
    let slow_app = Router::new().route(
        "/v1/models",
        get(move || {
            let slow_entered = Arc::clone(&slow_entered);
            let mut rx = release_rx.clone();
            async move {
                slow_entered.add_permits(1);
                let _ = rx.wait_for(|open| *open).await;
                axum::Json(serde_json::json!({ "data": [] }))
            }
        }),
    );
    let slow_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_addr = slow_listener.local_addr().unwrap();
    let slow_task = tokio::spawn(async move {
        let _ = axum::serve(slow_listener, slow_app).await;
    });

    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    // 1. Saturate MAX_CONCURRENT_PROBE_COMMANDS (4) slow probes.
    let probe_ids: Vec<Id> = (0..4).map(|_| Id::new()).collect();
    for &probe_id in &probe_ids {
        let frame = serde_json::to_string(&ClientFrame::Command {
            id: probe_id,
            command: CommandCall::ProviderTest(neha::surface::ProviderTest {
                protocol: Some(ProviderProtocol::ChatCompletions),
                base_url: Some(format!("http://{slow_addr}/v1")),
                api_key: "test-key".to_owned(),
                provider: None,
                vendor: None,
                model: None,
            }),
        })
        .unwrap();
        socket.send(Message::Text(frame.into())).await.unwrap();
    }
    let _permits = entered.acquire_many(4).await.unwrap();

    // 2. A 5th slow probe must fast-fail with Unavailable.
    let overflow_id = Id::new();
    let overflow_frame = serde_json::to_string(&ClientFrame::Command {
        id: overflow_id,
        command: CommandCall::ProviderTest(neha::surface::ProviderTest {
            protocol: Some(ProviderProtocol::ChatCompletions),
            base_url: Some(format!("http://{slow_addr}/v1")),
            api_key: "test-key".to_owned(),
            provider: None,
            vendor: None,
            model: None,
        }),
    })
    .unwrap();
    socket
        .send(Message::Text(overflow_frame.into()))
        .await
        .unwrap();

    // 3. While all 4 probes are still blocked, pipeline FastRead -> Serial -> FastRead.
    let read_before_id = Id::new();
    let create_id = Id::new();
    let read_after_id = Id::new();
    for (id, cmd) in [
        (read_before_id, CommandCall::BotList),
        (
            create_id,
            CommandCall::BotCreate(BotCreate {
                description: None,
                name: "CausalBot".to_owned(),
                computer: None,
                thinking: None,
                model: None,
                picture: None,
                instructions: None,
            }),
        ),
        (read_after_id, CommandCall::BotList),
    ] {
        let frame = serde_json::to_string(&ClientFrame::Command { id, command: cmd }).unwrap();
        socket.send(Message::Text(frame.into())).await.unwrap();
    }

    let mut overflow_rejected = false;
    let mut before_names: Option<Vec<String>> = None;
    let mut create_confirmed = false;
    let mut after_names: Option<Vec<String>> = None;
    while !(overflow_rejected
        && before_names.is_some()
        && create_confirmed
        && after_names.is_some())
    {
        let frame = next_frame(&mut socket, Some(Duration::from_secs(5))).await;
        match frame {
            ServerFrame::Error {
                id: Some(id), code, ..
            } if id == overflow_id => {
                assert_eq!(code, ErrorCode::Unavailable);
                overflow_rejected = true;
            }
            ServerFrame::Confirmed { id, result } if id == read_before_id => {
                before_names = Some(
                    result
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|bot| bot["name"].as_str().map(str::to_owned))
                        .collect(),
                );
            }
            ServerFrame::Confirmed { id, .. } if id == create_id => {
                assert!(
                    before_names.is_some(),
                    "R -> W ordering: BotList must finish before BotCreate commits"
                );
                create_confirmed = true;
            }
            ServerFrame::Confirmed { id, result } if id == read_after_id => {
                after_names = Some(
                    result
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|bot| bot["name"].as_str().map(str::to_owned))
                        .collect(),
                );
            }
            ServerFrame::Confirmed { id, .. } | ServerFrame::Error { id: Some(id), .. }
                if probe_ids.contains(&id) =>
            {
                panic!("stalled probe {id} should not finish before release");
            }
            _ => {}
        }
    }

    assert!(
        !before_names.unwrap().iter().any(|n| n == "CausalBot"),
        "pre-write read must not observe CausalBot"
    );
    assert!(
        after_names.unwrap().iter().any(|n| n == "CausalBot"),
        "post-write read must observe CausalBot"
    );

    let _ = release_tx.send(true);
    let mut finished_probes = 0;
    while finished_probes < probe_ids.len() {
        let frame = next_frame(&mut socket, Some(Duration::from_secs(5))).await;
        if let ServerFrame::Confirmed { id, .. } | ServerFrame::Error { id: Some(id), .. } = frame
            && probe_ids.contains(&id)
        {
            finished_probes += 1;
        }
    }

    socket.close(None).await.unwrap();
    slow_task.abort();
    running.shutdown().await;
}

/// Non-admin Members cannot replay an Admin's recorded Space-scoped Provider
/// or Quota commands, and a pre-78 Personal Provider receipt carrying only
/// `result["owner"]` (no `actor_id` and no `result["user"]`) still replays for
/// its owner while refusing other Users.
#[tokio::test(flavor = "multi_thread")]
async fn provider_and_quota_command_replays_require_their_actor() {
    let (_dir, running, invite) = running().await;
    let (mut admin_socket, _token) = admin(&running, &invite).await;
    let grace = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace).await;

    // 1. Admin sets the Space's default monthly Member quota limit; Member
    // replaying that command_id must receive Forbidden.
    let quota_cmd = Id::new();
    let quota_call = CommandCall::SpaceQuotaDefaultSet(neha::surface::SpaceQuotaDefaultSet {
        monthly_limit_micro_usd: Some(25_000_000),
    });
    let quota_result = command(&mut admin_socket, quota_cmd, quota_call.clone()).await;
    assert_eq!(
        command(&mut admin_socket, quota_cmd, quota_call.clone()).await,
        quota_result
    );
    let refused = try_command(&mut grace_socket, quota_cmd, quota_call).await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "a Member must not replay an Admin's quota command: {refused:?}"
    );

    // 2. Admin adds and edits a Space Provider; Member replaying ProviderEdit
    // (or ProviderAdd) must receive Forbidden.
    let (base, provider_task, _seen) = recording_provider().await;
    let add_cmd = Id::new();
    let add_call = provider_add(base);
    let added = command(&mut admin_socket, add_cmd, add_call.clone()).await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();

    let edit_cmd = Id::new();
    let edit_call = CommandCall::ProviderEdit(neha::surface::ProviderEdit {
        provider,
        name: Some("Renamed Space Provider".to_owned()),
        enabled: None,
        base_url: None,
        protocol: None,
        metadata_vendor: None,
        api_key: None,
        add_models: Vec::new(),
        remove_models: Vec::new(),
    });
    let edited = command(&mut admin_socket, edit_cmd, edit_call.clone()).await;
    assert_eq!(
        command(&mut admin_socket, edit_cmd, edit_call.clone()).await,
        edited
    );
    let refused = try_command(&mut grace_socket, edit_cmd, edit_call).await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "a Member must not replay an Admin's Space ProviderEdit command: {refused:?}"
    );

    // 3. Pre-78 Personal Provider owner fallback: a receipt with actor_id=NULL
    // and only `result["owner"]` (no `result["user"]`) still replays for its
    // owner and is refused for another User.
    let grace_id: Id = {
        let users = command(&mut admin_socket, Id::new(), CommandCall::UserList).await;
        users
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["display_name"] == "Grace")
            .map(|u| serde_json::from_value(u["id"].clone()).unwrap())
            .expect("Grace user id")
    };
    let personal_provider = Id::new();
    let personal_remove_cmd = Id::new();
    let personal_remove_call = CommandCall::ProviderRemove {
        provider: personal_provider,
    };
    let legacy_personal_result = json!({
        "provider": personal_provider,
        "owner": grace_id,
    });
    running
        .test_fields()
        .store
        .record_command_result(
            personal_remove_cmd,
            &command_fingerprint(&personal_remove_call),
            grace_id,
            legacy_personal_result.clone(),
        )
        .await
        .unwrap();
    forget_receipt_actor(&running, personal_remove_cmd).await;

    let owner_replay = command(
        &mut grace_socket,
        personal_remove_cmd,
        personal_remove_call.clone(),
    )
    .await;
    assert_eq!(owner_replay, legacy_personal_result);

    let admin_refused =
        try_command(&mut admin_socket, personal_remove_cmd, personal_remove_call).await;
    assert!(
        matches!(admin_refused, Err((ErrorCode::Forbidden, _))),
        "another User must not replay a pre-78 Personal Provider command: {admin_refused:?}"
    );

    admin_socket.close(None).await.unwrap();
    grace_socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
