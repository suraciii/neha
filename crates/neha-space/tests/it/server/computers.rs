//! Computer lifecycle, moves, revocation, and run interaction.

use super::*;

/// Returns the `paired` value of one Computer as a list answer shows it.
fn paired_of(listed: &Value, computer: Id) -> Option<Value> {
    listed
        .as_array()?
        .iter()
        .find(|view| view["id"] == json!(computer))
        .and_then(|view| view.get("paired"))
        .cloned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_computers_pairing_state_and_revocation_reach_other_viewers() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;

    // The pairing was finalized before the record was published, so it is
    // paired before any channel exists.
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert_eq!(paired_of(&listed, computer), Some(json!(true)));

    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert_eq!(paired_of(&listed, computer), Some(json!(true)));

    device.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert_eq!(
        paired_of(&listed, computer),
        Some(json!(true)),
        "an offline Computer keeps its credential; online is not pairing"
    );

    // Subscribe after the channel closed, so the next Computer change this
    // viewer sees is the revocation's.
    let mut viewer = open_socket_with(
        &running,
        &token,
        &[neha::surface::COMPUTER_CHANGES_CAPABILITY],
    )
    .await;

    let revoked = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerRevoke { computer },
    )
    .await;
    assert_eq!(revoked["paired"], json!(false));

    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let view = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .expect("revoking keeps the Computer's record");
    assert_eq!(view["paired"], json!(false));
    assert_eq!(view["online"], json!(false));

    // A Computer with no live channel has nothing for the channel close to
    // report; the revocation itself must still refresh the other viewer.
    loop {
        match next_frame(&mut viewer, Some(Duration::from_secs(5))).await {
            ServerFrame::ComputerChanged { computer: changed } => {
                assert_eq!(changed, computer);
                break;
            }
            ServerFrame::Heartbeat { .. } => {}
            other => panic!("expected a Computer change, got {other:?}"),
        }
    }

    viewer.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test]
async fn local_screen_observations_belong_to_the_active_channel() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (computer, token) = paired_computer(&mut socket, &running).await;
    let mut notices = open_socket_with(
        &running,
        &owner,
        &[neha::surface::COMPUTER_CHANGES_CAPABILITY],
    )
    .await;
    let changed = ServerFrame::ComputerChanged { computer };
    let mut device = raw_computer(&running, &token).await;
    let permissions = json!([{"kind":"atspi", "state":"unknown"}]);
    let mut hello = json!({"type":"hello", "version":CHANNEL_VERSION, "computer":computer,
        "workspace":"/tmp", "sandbox":true, "supports_screen":true, "permissions":permissions});
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    wait_online(&mut socket, computer).await;
    assert_eq!(next_frame(&mut notices, None).await, changed);
    let view = |views: Value| {
        views
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == json!(computer))
            .unwrap()
            .clone()
    };
    let listed = view(command(&mut socket, Id::new(), CommandCall::ComputerList).await);
    assert_eq!(listed["screen"], true);
    assert_eq!(listed["permissions"], permissions);

    send_device(
        &mut device,
        DeviceFrame::Permissions {
            permissions: vec![neha_computer::channel::PlatformPermission {
                kind: "atspi".into(),
                state: "denied".into(),
            }],
            desktop_power: None,
        },
    )
    .await;
    assert_eq!(next_frame(&mut notices, None).await, changed);
    let listed = view(command(&mut socket, Id::new(), CommandCall::ComputerList).await);
    assert_eq!(
        listed["permissions"],
        json!([{"kind":"atspi", "state":"denied"}])
    );

    device.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;
    assert_eq!(next_frame(&mut notices, None).await, changed);
    let listed = view(command(&mut socket, Id::new(), CommandCall::ComputerList).await);
    assert_eq!(listed["screen"], false);
    assert_eq!(listed["permissions"], json!([]));
    hello.as_object_mut().unwrap().remove("supports_screen");
    hello.as_object_mut().unwrap().remove("permissions");
    let mut reconnected = raw_computer(&running, &token).await;
    reconnected
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    wait_online(&mut socket, computer).await;
    let listed = view(command(&mut socket, Id::new(), CommandCall::ComputerList).await);
    assert_eq!(listed["screen"], false);
    assert_eq!(listed["permissions"], json!([]));
    assert_eq!(next_frame(&mut notices, None).await, changed);
    // Revoke at the authority without a socket broadcast. The next change
    // must check the session itself before revealing even the Computer ID.
    let auth = neha_space::test_support::server::authenticated(&running, &owner).await;
    neha_space::test_support::server::revoke_session(&running, auth.session.id, false).await;
    drop(reconnected);
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(message)) = notices.next().await {
            if let Message::Text(text) = message {
                assert!(!matches!(
                    serde_json::from_str::<ServerFrame>(&text),
                    Ok(ServerFrame::ComputerChanged { .. })
                ));
            }
        }
    })
    .await
    .expect("the Space closes a removed session");
    drop(notices);
    drop(socket);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_a_real_computer_round_trips_an_action() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "pwd"})),
        text("done from the machine"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    // The machine reaches the Space through a public origin; a Bot's shell
    // commands must name that origin rather than the Space's listening address.
    let mut device = connect_computer_with_origin(
        &running,
        &machine,
        computer,
        AccessCapabilities::SUPPORTED,
        Some("https://space.example.com".to_owned()),
    )
    .await;
    wait_online(&mut socket, computer).await;
    let shown_bot = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown_bot["computer"]["id"], json!(computer));
    assert_eq!(shown_bot["computer"]["kind"], "local");
    assert_eq!(shown_bot["computer"]["online"], true);

    let queued = submit(&mut socket, chat, "run pwd", None).await;
    let run = run_of(&queued);
    allow_first_use(&mut socket, chat).await;
    let (id, named, action, env) = match next_host_frame(&mut device).await {
        HostFrame::Action {
            id,
            bot,
            action,
            env,
            ..
        } => (id, bot, action, env),
        other => panic!("expected an action frame, got {other:?}"),
    };
    assert!(
        env.contains(&(
            "NEHA_SPACE_URL".to_owned(),
            "https://space.example.com".to_owned()
        )),
        "the action's commands must use the origin the daemon reported: {env:?}"
    );
    assert_eq!(named, bot.to_string());
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    reply_action(
        &mut device,
        id,
        ActionStatus::Succeeded,
        "/home/ada/.neha/workspace/scout",
    )
    .await;

    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded");
    assert_eq!(shown["actions"][0]["tool"], "shell");
    assert_eq!(shown["actions"][0]["status"], "succeeded");
    assert_eq!(
        shown["actions"][0]["output"],
        "/home/ada/.neha/workspace/scout"
    );
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert_eq!(
        messages.as_array().unwrap().last().unwrap()["text"],
        "done from the machine"
    );

    device.close(None).await.unwrap();
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disconnected_computer_leaves_its_action_unknown_and_goes_offline() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("shell", json!({"command": "pwd"}))]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    let queued = submit(&mut socket, chat, "run pwd", None).await;
    let run = run_of(&queued);
    allow_first_use(&mut socket, chat).await;
    let HostFrame::Action { .. } = next_host_frame(&mut device).await else {
        panic!("expected an action frame");
    };
    // The machine leaves while the Space still owes the action an answer.
    device.close(None).await.unwrap();

    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "failed");
    assert_eq!(
        shown["actions"][0]["status"], "unknown",
        "an action whose answer never returned is unknown"
    );
    assert!(
        shown["actions"][0]["error"]
            .as_str()
            .unwrap()
            .contains("the Computer went offline"),
        "a pending action is unknown when its Computer leaves: {}",
        shown["actions"][0]["error"]
    );
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert_eq!(
        messages.as_array().unwrap().last().unwrap()["text"],
        "I lost my Computer before the action returned."
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .expect("the Computer is listed");
    assert_eq!(listed["online"], false);

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_does_not_wait_for_an_offline_computer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, _recorded) =
        gated_provider(vec![hold("answered without the computer")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, _machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    // No daemon is connected, but an interactive Run no longer waits at the
    // queue entry: it starts its Model turn at once.
    let queued = submit(&mut socket, chat, "hello", None).await;
    let run = run_of(&queued);
    let shown = wait_status(&mut socket, run, "running").await;
    assert_eq!(
        shown["status"], "running",
        "the Run starts without a Computer"
    );
    gates[0].open();
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, chat).await["text"],
        "answered without the computer"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_to_an_offline_local_computer_refuses_before_its_paths() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool(
                "transfer_file",
                json!({
                    "from_computer": "laptop",
                    "from_path": "notes.txt",
                    "to_path": "/definitely/not/writable/report.txt",
                }),
            ),
            text("The destination is offline, so I did not copy the file."),
        ],
    )
    .await;
    // A second Local grant makes transfer_file an offered tool. It is online,
    // but the copy's destination (the Home Computer) is not.
    let (source, source_machine) = paired_computer(&mut local.socket, &running).await;
    let _source_device = connect_computer(&running, &source_machine, source).await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: source,
            bot: local.bot,
        },
    )
    .await;
    local.device.close(None).await.unwrap();
    wait_offline(&mut local.socket, local.computer).await;

    let run = run_of(&submit(&mut local.socket, local.chat, "copy the notes", None).await);
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    let action = &finished["actions"][0];
    assert_eq!(action["status"], "failed", "{finished}");
    assert!(
        action["error"]
            .as_str()
            .is_some_and(|error| error.contains("offline")),
        "the Local destination answers offline before its path style: {finished}"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "an offline destination writes no approval card"
    );

    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_transfer_keeps_its_recorded_source_after_a_rename() {
    use base64::Engine as _;

    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool(
                "transfer_file",
                json!({
                    "from_computer": "Alpha",
                    "from_path": "notes.txt",
                    "to_path": "copied.txt",
                }),
            ),
            text("done"),
        ],
    )
    .await;
    let alpha_token = machine_token_n(51);
    let (alpha, alpha_machine) =
        paired_computer_with_token(&mut local.socket, &running, &alpha_token).await;
    let mut alpha_device = connect_computer(&running, &alpha_machine, alpha).await;
    let beta_token = machine_token_n(52);
    let (beta, beta_machine) =
        paired_computer_with_token(&mut local.socket, &running, &beta_token).await;
    let _beta_device = connect_computer(&running, &beta_machine, beta).await;
    wait_online(&mut local.socket, alpha).await;
    wait_online(&mut local.socket, beta).await;
    for (computer, name) in [(alpha, "Alpha"), (beta, "Beta")] {
        command(
            &mut local.socket,
            Id::new(),
            CommandCall::ComputerRename {
                computer,
                name: name.to_owned(),
            },
        )
        .await;
        command(
            &mut local.socket,
            Id::new(),
            CommandCall::ComputerGrantAdd {
                computer,
                bot: local.bot,
            },
        )
        .await;
    }

    // The Local Home destination is used for the first time, so the copy
    // asks the owner's first-use question rather than a transfer card; the
    // card still records the Local source it resolved.
    let run = run_of(&submit(&mut local.socket, local.chat, "copy", None).await);
    let card = approval_for_run(&mut local.socket, run).await;
    assert_eq!(card["reason"], "first_use_local", "{card}");
    let sealed = requested_approvals(&running, run).await;
    assert_eq!(
        sealed[0].data["transfer_from"],
        json!(alpha),
        "the card records the source it resolved: {}",
        sealed[0].data
    );
    // Swap the two Local names while the card waits. Dispatch must keep the
    // recorded source identifier, not resolve the name again.
    for (computer, name) in [(alpha, "Beta"), (beta, "Alpha")] {
        command(
            &mut local.socket,
            Id::new(),
            CommandCall::ComputerRename {
                computer,
                name: name.to_owned(),
            },
        )
        .await;
    }
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;

    // The original Alpha receives the read and supplies the bytes.
    let read_id = loop {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            next_host_frame(&mut alpha_device),
        )
        .await
        .expect("the recorded source receives the read");
        if let HostFrame::Read { id, path, .. } = frame {
            assert_eq!(path, "notes.txt");
            break id;
        }
    };
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"from alpha");
    alpha_device
        .send(Message::Text(
            serde_json::to_string(&DeviceFrame::Bytes {
                id: read_id,
                bytes: bytes.clone(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    // The Local destination receives the bytes and finishes the write.
    let write_id = loop {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            next_host_frame(&mut local.device),
        )
        .await
        .expect("the destination receives the write");
        if let HostFrame::Write {
            id,
            path,
            bytes: written,
            ..
        } = frame
        {
            assert_eq!(path, "copied.txt");
            assert_eq!(written, bytes, "the destination got the source's bytes");
            break id;
        }
    };
    local
        .device
        .send(Message::Text(
            serde_json::to_string(&DeviceFrame::Result {
                id: write_id,
                status: neha_computer::ActionStatus::Succeeded,
                output: neha_computer::ToolOutput::full(""),
                picture: None,
                ui_preview: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(finished["actions"][0]["status"], "succeeded", "{finished}");

    local.device.close(None).await.unwrap();
    alpha_device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_computer_that_is_offline_answers_without_a_card() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            text("hello from the offline chat"),
            tool("shell", json!({"command": "pwd"})),
            text("Your laptop is offline, so I did not run that"),
        ],
    )
    .await;

    // The Local Computer leaves before any request. A purely textual answer
    // needs no machine and asks no approval.
    local.device.close(None).await.unwrap();
    wait_offline(&mut local.socket, local.computer).await;

    let chat_run = run_of(&submit(&mut local.socket, local.chat, "hello", None).await);
    assert_eq!(
        wait_run(&mut local.socket, chat_run).await["status"],
        "succeeded"
    );
    assert!(
        requested_approvals(&running, chat_run).await.is_empty(),
        "an offline Local Computer asks no approval for a chat answer"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "hello from the offline chat"
    );

    // A Computer tool is refused before the card and recorded as a failed
    // action; the Model then answers from the refusal.
    let tool_run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let finished = wait_run(&mut local.socket, tool_run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert!(finished["approval"].is_null(), "{finished}");
    let actions = finished["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 1, "{finished}");
    assert_eq!(actions[0]["status"], "failed", "{finished}");
    assert!(
        actions[0]["error"]
            .as_str()
            .is_some_and(|error| error.contains("offline")),
        "the tool row records why it could not run: {finished}"
    );
    assert!(
        requested_approvals(&running, tool_run).await.is_empty(),
        "an offline Local Computer refuses before a card"
    );
    assert!(
        approvals_in(&mut local.socket, Some(local.chat))
            .await
            .is_empty(),
        "the Chat holds no approval card"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "Your laptop is offline, so I did not run that"
    );

    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_joins_a_real_computer_without_creating_one() {
    let (dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let managed = command(
        &mut socket,
        Id::new(),
        add_bot_on("Managed", Some(BotComputer::Hosted)),
    )
    .await;
    let managed_computer: Id = serde_json::from_value(managed["computer"]["id"].clone()).unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        add_bot("Nope", Some(managed_computer)),
    )
    .await;
    assert!(matches!(refused, Err((ErrorCode::InvalidArgument, _))));
    let missing = try_command(&mut socket, Id::new(), add_bot("Nope", Some(Id::new()))).await;
    assert!(matches!(missing, Err((ErrorCode::NotFound, _))));

    let (computer, _machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    assert_eq!(created["bot"]["computer"], json!(computer));
    assert_eq!(created["computer"]["id"], json!(computer));
    assert_eq!(created["computer"]["kind"], "local");
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["computer"]["id"], json!(computer));

    // A second Bot may join the same real Computer.
    let second = command(&mut socket, Id::new(), add_bot("Other", Some(computer))).await;
    assert_eq!(second["computer"]["id"], json!(computer));

    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let events = record(&root).await;
    let for_real: Vec<_> = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::ComputerCreated && event.data["computer"] == json!(computer)
        })
        .collect();
    assert_eq!(
        for_real.len(),
        1,
        "a Bot on a real Computer creates no Computer: the pairing did"
    );
    let shared = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::BotCreated && event.data["computer"] == json!(computer)
        })
        .count();
    assert_eq!(shared, 2, "two Bots share the one real Computer");
    assert_eq!(dir.path(), root, "the record lives in the Space's home");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_cannot_serve_access_refuses_it() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let machine = machine_token_n(41);
    let (computer, machine) = paired_computer_with_token(&mut socket, &running, &machine).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let unsupported = AccessCapabilities {
        grants: false,
        full_access: false,
        supports_cwd: false,
        path_style: Default::default(),
        sandboxed: true,
    };
    let mut device = connect_computer_with(&running, &machine, computer, unsupported).await;
    wait_online(&mut socket, computer).await;

    // The Computer's view says which access this machine serves.
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .unwrap();
    assert_eq!(listed["kind"], "local");
    assert_eq!(listed["supports_grants"], json!(false));
    assert_eq!(listed["supports_full_access"], json!(false));
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["computer"]["supports_grants"], json!(false));

    // Widening the access this machine cannot serve is refused before
    // anything is recorded.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, Some("/data/shared"), None),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "this Local Computer does not support granted folders"),
        "{refused:?}"
    );
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, Some(true), None, None, None),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "this Local Computer does not support full access"),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused access change records nothing"
    );

    // The declaration outlives the channel: an offline machine still does
    // not offer a control its runtime refuses.
    device.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .unwrap();
    assert_eq!(listed["online"], json!(false));
    assert_eq!(listed["supports_grants"], json!(false));
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, Some("/data/shared"), None),
    )
    .await;
    assert!(matches!(refused, Err((ErrorCode::InvalidArgument, _))));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_space_refuses_widening_an_unknown_computer() {
    let (dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (computer, machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(81)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let granted = command(
        &mut socket,
        Id::new(),
        bot_update(
            bot,
            None,
            Some(vec!["/data/a".to_owned(), "/data/b".to_owned()]),
            None,
            None,
        ),
    )
    .await;
    assert_eq!(granted["grants"], json!(["/data/a", "/data/b"]));
    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;

    // The restarted Space forgot what the machine declared. Until it
    // greets again nothing is known, so nothing widens its access.
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .unwrap();
    assert_eq!(listed["online"], json!(false));
    assert_eq!(listed["supports_grants"], json!(false));
    assert_eq!(listed["supports_full_access"], json!(false));
    assert_eq!(
        listed["sandboxed"],
        Value::Null,
        "unknown sandbox is not refused access"
    );

    // Dropping a path introduces nothing, so it passes...
    let narrowed = command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, Some(vec!["/data/a".to_owned()]), None, None),
    )
    .await;
    assert_eq!(narrowed["grants"], json!(["/data/a"]));
    // ...while a new path or full access waits for the greeting.
    let before = restarted.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(
            bot,
            None,
            Some(vec!["/data/a".to_owned(), "/data/b".to_owned()]),
            None,
            None,
        ),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("does not support granted folders")),
        "{refused:?}"
    );
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, Some("/data/c"), None),
    )
    .await;
    assert!(matches!(refused, Err((ErrorCode::InvalidArgument, _))));
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, Some(true), None, None, None),
    )
    .await;
    assert!(matches!(refused, Err((ErrorCode::InvalidArgument, _))));
    assert_eq!(
        restarted.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused widening records nothing"
    );
    // Turning full access off, or clearing a grant, stays possible.
    command(
        &mut socket,
        Id::new(),
        bot_update(bot, Some(false), None, None, None),
    )
    .await;

    // The reconnected machine declares the access it really serves; the
    // same rule holds once that declaration is known.
    let mut device = connect_computer_with(
        &restarted,
        &machine,
        computer,
        AccessCapabilities::UNSUPPORTED,
    )
    .await;
    wait_online(&mut socket, computer).await;
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let listed = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .unwrap();
    assert_eq!(listed["supports_grants"], json!(false));
    assert_eq!(listed["sandboxed"], json!(true));
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, Some("/data/b"), None),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("does not support granted folders")),
        "{refused:?}"
    );
    // A replacement that keeps only a path the Bot already has introduces
    // nothing, so it is a narrowing and passes even with the declaration
    // known.
    let kept = command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, Some(vec!["/data/a".to_owned()]), None, None),
    )
    .await;
    assert_eq!(kept["grants"], json!(["/data/a"]));
    let cleared = command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, Some(Vec::new()), None, None),
    )
    .await;
    assert_eq!(cleared["grants"], json!([]));

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_refuses_access_the_target_cannot_serve_and_widening_follows_it() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (first, first_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(86)).await;
    let (second, second_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(87)).await;
    let mut first_device = connect_computer(&running, &first_machine, first).await;
    let mut second_device = connect_computer_with(
        &running,
        &second_machine,
        second,
        AccessCapabilities::UNSUPPORTED,
    )
    .await;
    wait_online(&mut socket, first).await;
    wait_online(&mut socket, second).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(first))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let added = command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, Some("/data/a"), None),
    )
    .await;
    assert_eq!(added["grants"], json!(["/data/a"]));

    // The target cannot serve a grant the Bot carries: refuse the move, so
    // the record never leaves a grant on a runtime that refuses it.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: second,
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("does not support granted folders")
                    && message.contains("revoke")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["computer"]["id"], json!(first));

    // With nothing to serve the same move passes.
    command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, Some(Vec::new()), None, None),
    )
    .await;
    let moved = command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: second,
        },
    )
    .await;
    assert_eq!(moved["bot"]["computer"], json!(second));

    // The machine the Bot landed on serves no granted folders, so widening
    // is refused against that Computer, not the one it left.
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, Some("/data/b"), None),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("does not support granted folders")),
        "{refused:?}"
    );
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, Some(true), None, None, None),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("does not support full access")),
        "{refused:?}"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(listed["bot"]["grants"], json!([]));

    // Back to the machine that serves access, turn full access on, then the
    // move to the unsupported machine is refused for that reason.
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: first,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        bot_update(bot, Some(true), None, None, None),
    )
    .await;
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: second,
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("does not support full access")
                    && message.contains("turn the Bot's full access off")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );

    // Turning full access off lets the move through.
    command(
        &mut socket,
        Id::new(),
        bot_update(bot, Some(false), None, None, None),
    )
    .await;
    let moved = command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: second,
        },
    )
    .await;
    assert_eq!(moved["bot"]["computer"], json!(second));

    first_device.close(None).await.unwrap();
    second_device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_refuses_grants_from_another_path_style() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (posix, posix_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(88)).await;
    let (windows, windows_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(89)).await;
    let mut posix_device = connect_computer(&running, &posix_machine, posix).await;
    let windows_access = AccessCapabilities {
        grants: true,
        full_access: true,
        supports_cwd: true,
        path_style: neha::folder::PathStyle::Windows,
        sandboxed: true,
    };
    let mut windows_device =
        connect_computer_with(&running, &windows_machine, windows, windows_access).await;
    wait_online(&mut socket, posix).await;
    wait_online(&mut socket, windows).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(posix))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, Some("/data/a"), None),
    )
    .await;

    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: windows,
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
            if message.contains("path style") && message.contains("revoke")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );

    command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, Some(Vec::new()), None, None),
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: windows,
        },
    )
    .await;
    let added = command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, Some("c:/Work//Repo"), None),
    )
    .await;
    assert_eq!(added["grants"], json!([r"C:\Work\Repo"]));
    let duplicate = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, Some(r"c:\work\repo"), None),
    )
    .await;
    assert!(
        matches!(duplicate, Err((ErrorCode::InvalidArgument, _))),
        "{duplicate:?}"
    );
    let refused_back = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: posix,
        },
    )
    .await;
    assert!(
        matches!(refused_back, Err((ErrorCode::InvalidArgument, ref message))
            if message.contains("path style")),
        "{refused_back:?}"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let view = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(windows))
        .unwrap();
    assert_eq!(view["path_style"], json!("windows"));
    assert_eq!(view["supports_cwd"], json!(true));

    posix_device.close(None).await.unwrap();
    windows_device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_moves_and_updates_do_not_invert_the_global_lock_order() {
    let (_dir, running, invite) = running().await;
    let (_socket, token) = admin(&running, &invite).await;
    let mut first = open_socket(&running, &token).await;
    let mut second = open_socket(&running, &token).await;
    let (a, _a_machine) =
        paired_computer_with_token(&mut first, &running, &machine_token_n(101)).await;
    let (b, _b_machine) =
        paired_computer_with_token(&mut first, &running, &machine_token_n(102)).await;
    let created = command(&mut first, Id::new(), add_bot("Scout", Some(a))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let mut current = a;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));

    for _ in 0..32 {
        let target = if current == a { b } else { a };
        let move_id = Id::new();
        let update_id = Id::new();
        let move_barrier = std::sync::Arc::clone(&barrier);
        let update_barrier = std::sync::Arc::clone(&barrier);
        let result = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::join!(
                async {
                    move_barrier.wait().await;
                    send_command(
                        &mut first,
                        move_id,
                        CommandCall::BotMove {
                            bot,
                            computer: target,
                        },
                    )
                    .await;
                    expect_accepted(&mut first, move_id).await;
                    expect_answer(&mut first, move_id).await
                },
                async {
                    update_barrier.wait().await;
                    send_command(
                        &mut second,
                        update_id,
                        bot_update(bot, None, Some(Vec::new()), None, None),
                    )
                    .await;
                    expect_accepted(&mut second, update_id).await;
                    expect_answer(&mut second, update_id).await
                }
            )
        })
        .await
        .expect("BotMove and BotUpdate must not deadlock");
        assert!(result.0.is_ok(), "move failed: {:?}", result.0);
        assert!(result.1.is_ok(), "update failed: {:?}", result.1);
        current = target;
    }

    first.close(None).await.unwrap();
    second.close(None).await.unwrap();
    running.shutdown().await;
}

/// A Bot moves between two real Computers, checks the Bot and both Computers,
/// answers only its owner on replay, and records exactly one move event.
#[tokio::test(flavor = "multi_thread")]
async fn bot_moves_check_their_owners_and_computers() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (first, _first_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(3)).await;
    let (second, _second_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(4)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(first))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let managed = command(
        &mut socket,
        Id::new(),
        add_bot_on("Managed", Some(BotComputer::Hosted)),
    )
    .await;
    let managed_bot: Id = serde_json::from_value(managed["bot"]["id"].clone()).unwrap();
    let managed_computer: Id = serde_json::from_value(managed["computer"]["id"].clone()).unwrap();

    let same = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: first,
        },
    )
    .await;
    match same {
        Err((ErrorCode::InvalidArgument, message)) => assert!(
            message.contains("already works on that Computer"),
            "{message}"
        ),
        other => panic!("a Bot cannot move to its own Computer: {other:?}"),
    }

    let unknown_computer = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: Id::new(),
        },
    )
    .await;
    assert!(matches!(unknown_computer, Err((ErrorCode::NotFound, _))));

    let unknown_bot = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot: Id::new(),
            computer: second,
        },
    )
    .await;
    assert!(matches!(unknown_bot, Err((ErrorCode::NotFound, _))));

    let exclusive_target = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: managed_computer,
        },
    )
    .await;
    match exclusive_target {
        Err((ErrorCode::InvalidArgument, message)) => {
            assert!(
                message.contains("exclusive and already has a Bot"),
                "{message}"
            );
        }
        other => panic!("an occupied exclusive Computer is refused: {other:?}"),
    }

    let moved_from_hosted = command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot: managed_bot,
            computer: second,
        },
    )
    .await;
    assert_eq!(moved_from_hosted["bot"]["id"], json!(managed_bot));
    assert_eq!(moved_from_hosted["to"]["id"], json!(second));

    // Another User's Bot and Computer are not found, exactly like missing
    // ones: the caller learns nothing about them.
    let grace_token = add_joined_account(&running, "Grace").await;
    let mut grace = open_socket(&running, &grace_token).await;
    let (grace_computer, _grace_machine) =
        paired_computer_with_token(&mut grace, &running, &machine_token_n(5)).await;
    let grace_created = command(
        &mut grace,
        Id::new(),
        add_bot("Grace Bot", Some(grace_computer)),
    )
    .await;
    let grace_bot: Id = serde_json::from_value(grace_created["bot"]["id"].clone()).unwrap();
    let foreign_bot = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot: grace_bot,
            computer: second,
        },
    )
    .await;
    assert!(matches!(foreign_bot, Err((ErrorCode::NotFound, _))));
    let foreign_computer = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: grace_computer,
        },
    )
    .await;
    assert!(matches!(foreign_computer, Err((ErrorCode::NotFound, _))));

    // None of the refusals moved the Bot.
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["computer"]["id"], json!(first));
    let locals_before = command(&mut socket, Id::new(), CommandCall::ComputerList)
        .await
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "local")
        .count();

    let command_id = Id::new();
    let moved = command(
        &mut socket,
        command_id,
        CommandCall::BotMove {
            bot,
            computer: second,
        },
    )
    .await;
    assert_eq!(moved["bot"]["id"], json!(bot));
    assert_eq!(moved["bot"]["computer"], json!(second));
    assert_eq!(moved["from"]["id"], json!(first));
    assert_eq!(moved["from"]["kind"], "local");
    assert_eq!(moved["to"]["id"], json!(second));
    assert_eq!(moved["to"]["kind"], "local");

    // Replaying the command answers the recorded result and writes nothing.
    let again = command(
        &mut socket,
        command_id,
        CommandCall::BotMove {
            bot,
            computer: second,
        },
    )
    .await;
    assert_eq!(again, moved);

    // Another account that knows the identifier and parameters reads
    // nothing, and the move happens once.
    let refused = try_command(
        &mut grace,
        command_id,
        CommandCall::BotMove {
            bot,
            computer: second,
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::NotFound, _))),
        "a foreign recorded move is not found: {refused:?}"
    );

    // The owner still gets its recorded answer.
    let again = command(
        &mut socket,
        command_id,
        CommandCall::BotMove {
            bot,
            computer: second,
        },
    )
    .await;
    assert_eq!(again, moved);
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["computer"]["id"], json!(second));
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert_eq!(
        listed
            .as_array()
            .map(|rows| rows.iter().filter(|row| row["kind"] == "local").count()),
        Some(locals_before),
        "a move never creates a local Computer"
    );

    let root = running.server_home();
    grace.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let events = record(&root).await;
    let moves: Vec<_> = events
        .iter()
        .filter(|event| {
            event.kind == EventKind::BotMoved && event.data["bot"] == json!(managed_bot)
        })
        .collect();
    assert_eq!(moves.len(), 1, "one command writes one move event");
    assert_eq!(
        moves[0].data,
        json!({"bot": managed_bot, "from": managed_computer, "to": second})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_run_follows_its_bot_to_another_computer() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "pwd"})),
        text("done on the new Computer"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (old, _old_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(6)).await;
    let (new, new_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(7)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(old))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &new_machine, new).await;
    wait_online(&mut socket, new).await;

    // Hold the Bot's pump before it takes the admit lock: the request waits
    // in the queue and no Computer is chosen for it yet.
    let pause = neha_space::test_support::server::pause_work_for_test(bot);
    let queued = submit(&mut socket, chat, "run pwd", None).await;
    let run = run_of(&queued);
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches its pre-admission pause");
    assert_eq!(queued["status"], "queued");
    assert_eq!(show_run(&mut socket, run).await["status"], "queued");

    // Moving the Bot wakes its pump: the queued run starts on the new
    // Computer without the old one ever connecting.
    let moved = command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove { bot, computer: new },
    )
    .await;
    assert_eq!(moved["bot"]["computer"], json!(new));
    pause.release();
    allow_first_use(&mut socket, chat).await;
    let (id, named, action) = match next_host_frame(&mut device).await {
        HostFrame::Action {
            id, bot, action, ..
        } => (id, bot, action),
        other => panic!("expected an action frame, got {other:?}"),
    };
    assert_eq!(named, bot.to_string());
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    reply_action(
        &mut device,
        id,
        ActionStatus::Succeeded,
        "/home/ada/.neha/workspace/scout",
    )
    .await;

    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded");
    assert_eq!(shown["actions"][0]["status"], "succeeded");
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert_eq!(
        messages.as_array().unwrap().last().unwrap()["text"],
        "done on the new Computer"
    );

    device.close(None).await.unwrap();
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_moves_of_one_bot_record_one_event() {
    let (dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut first = open_socket(&running, &token).await;
    let mut second = open_socket(&running, &token).await;
    let (a, _a_machine) =
        paired_computer_with_token(&mut first, &running, &machine_token_n(10)).await;
    let (b, _b_machine) =
        paired_computer_with_token(&mut first, &running, &machine_token_n(11)).await;
    let (c, _c_machine) =
        paired_computer_with_token(&mut first, &running, &machine_token_n(12)).await;
    let created = command(&mut first, Id::new(), add_bot("Scout", Some(a))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    // Hold the Bot's lock so both move commands are observably waiting:
    // each reads the Bot's Computer (A) before taking the lock. Once it is
    // released the first command moves; the other still holds A as what it
    // saw, so it is refused instead of becoming a second, different move.
    let held = running.test_fields().admit_bot(bot).await;
    let first_id = Id::new();
    let second_id = Id::new();
    send_command(
        &mut first,
        first_id,
        CommandCall::BotMove { bot, computer: b },
    )
    .await;
    send_command(
        &mut second,
        second_id,
        CommandCall::BotMove { bot, computer: c },
    )
    .await;
    expect_accepted(&mut first, first_id).await;
    expect_accepted(&mut second, second_id).await;
    // Wait until both commands are observably waiting on the Bot's lock: a
    // fixed sleep races a slow machine and lets the loser read the moved
    // Computer instead of the one it saw before the wait.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while neha_space::test_support::server::admit_waiters(bot) < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("both moves wait on the Bot's lock");
    drop(held);

    let one = expect_answer(&mut first, first_id).await;
    let two = expect_answer(&mut second, second_id).await;
    let (winner, loser) = match (one, two) {
        (Ok(winner), Err(loser)) | (Err(loser), Ok(winner)) => (winner, loser),
        (one, two) => panic!("exactly one move must win: {one:?} / {two:?}"),
    };
    assert!(
        matches!(loser.0, ErrorCode::InvalidArgument),
        "the losing move is refused: {loser:?}"
    );
    assert!(
        loser.1.contains("moved while the command was waiting"),
        "{loser:?}"
    );
    let winner_computer: Id = serde_json::from_value(winner["bot"]["computer"].clone()).unwrap();
    assert!(winner_computer == b || winner_computer == c);
    let target: Id = serde_json::from_value(winner["to"]["id"].clone()).unwrap();
    assert_eq!(target, winner_computer);

    let root = running.server_home();
    first.close(None).await.unwrap();
    second.close(None).await.unwrap();
    running.shutdown().await;
    let events = record(&root).await;
    let moves: Vec<_> = events
        .iter()
        .filter(|event| event.kind == EventKind::BotMoved)
        .collect();
    assert_eq!(moves.len(), 1, "only the winning move is recorded");
    assert_eq!(moves[0].data["from"], json!(a));
    assert_eq!(moves[0].data["to"], json!(winner_computer));

    // The record replays: a restart keeps the Bot on the winning Computer.
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let restarted_token = sign_in(&restarted, "Ada").await;
    let mut restarted_socket = open_socket(&restarted, &restarted_token).await;
    let shown = command(
        &mut restarted_socket,
        Id::new(),
        CommandCall::BotShow { bot },
    )
    .await;
    assert_eq!(shown["computer"]["id"], json!(winner_computer));
    restarted_socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replayed_move_does_not_wait_for_the_bots_admit_lock() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (first, _first_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(40)).await;
    let (second, _second_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(41)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(first))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let move_id = Id::new();
    let moved = command(
        &mut socket,
        move_id,
        CommandCall::BotMove {
            bot,
            computer: second,
        },
    )
    .await;

    // A live move (or the pump starting a Run) holds the Bot's admit lock. A
    // replay answers from the record and must not take that place, or a lost
    // answer behind a slow command would wait for work it has already done.
    let held = running.test_fields().admit_bot(bot).await;
    let replay = tokio::time::timeout(
        Duration::from_secs(2),
        command(
            &mut socket,
            move_id,
            CommandCall::BotMove {
                bot,
                computer: second,
            },
        ),
    )
    .await
    .expect("a replay answers without the admit lock");
    assert_eq!(replay, moved);
    drop(held);

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_and_a_move_agree_on_the_records_order() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // Five rounds still race the Run pump against a Bot move in both orders;
    // the loop only needs to hit both record orders, not stress the scheduler.
    let rounds = 5;
    let mut script = Vec::new();
    for round in 0..rounds {
        script.push(tool("shell", json!({"command": "echo hi"})));
        script.push(text(&format!("done {round}")));
    }
    let (base, provider_task) = scripted_provider(script).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (old, old_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(20)).await;
    let (new, new_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(21)).await;
    let mut old_device = connect_computer(&running, &old_machine, old).await;
    let mut new_device = connect_computer(&running, &new_machine, new).await;
    wait_online(&mut socket, old).await;
    wait_online(&mut socket, new).await;

    for round in 0..rounds {
        let created = command(
            &mut socket,
            Id::new(),
            add_bot(&format!("Scout{round}"), Some(old)),
        )
        .await;
        let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
        let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
        let queued = submit(&mut socket, chat, "run echo", None).await;
        let run = run_of(&queued);
        // The pump and this move race for the Bot's admit lock. Whichever
        // records first decides which Computer the run uses.
        let moved = command(
            &mut socket,
            Id::new(),
            CommandCall::BotMove { bot, computer: new },
        )
        .await;
        assert_eq!(moved["bot"]["computer"], json!(new));
        allow_first_use(&mut socket, chat).await;

        let (from_old, frame) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::select! {
                frame = next_host_frame(&mut old_device) => (true, frame),
                frame = next_host_frame(&mut new_device) => (false, frame),
            }
        })
        .await
        .expect("the run must reach one of the Computers");
        let (id, named, action) = match frame {
            HostFrame::Action {
                id, bot, action, ..
            } => (id, bot, action),
            other => panic!("expected an action frame, got {other:?}"),
        };
        assert_eq!(named, bot.to_string());
        assert_eq!(
            action,
            WireAction::Shell {
                command: "echo hi".to_owned()
            }
        );
        let answer = format!("done {round}");
        if from_old {
            reply_action(&mut old_device, id, ActionStatus::Succeeded, &answer).await;
        } else {
            reply_action(&mut new_device, id, ActionStatus::Succeeded, &answer).await;
        }
        assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

        let events = running
            .test_fields()
            .store
            .events_from(Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events;
        let started = events
            .iter()
            .find(|event| event.kind == EventKind::RunStarted && event.data["run"] == json!(run))
            .expect("the run started")
            .seq;
        let moved = events
            .iter()
            .find(|event| event.kind == EventKind::BotMoved && event.data["bot"] == json!(bot))
            .expect("the move was recorded")
            .seq;
        if started < moved {
            assert!(
                from_old,
                "round {round}: a run started before the move must use the old Computer"
            );
        } else {
            assert!(
                !from_old,
                "round {round}: a run started after the move must use the new Computer"
            );
        }
    }

    // Every round's interleaving replays without a projection error.
    let root = running.server_home();
    old_device.close(None).await.unwrap();
    new_device.close(None).await.unwrap();
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_does_not_outrun_a_run_that_saw_the_old_computer() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let mut admin = open_socket(&running, &token).await;
    let mut mover = open_socket(&running, &token).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "echo hi"})),
        text("done"),
    ])
    .await;
    command(&mut admin, Id::new(), provider_add(base)).await;
    let (old, old_machine) =
        paired_computer_with_token(&mut admin, &running, &machine_token_n(30)).await;
    let (new, new_machine) =
        paired_computer_with_token(&mut admin, &running, &machine_token_n(31)).await;
    let mut old_device = connect_computer(&running, &old_machine, old).await;
    let mut new_device = connect_computer(&running, &new_machine, new).await;
    wait_online(&mut admin, old).await;
    wait_online(&mut admin, new).await;
    let created = command(&mut admin, Id::new(), add_bot("Scout", Some(old))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    // Pause the pump after it snapshot the run on the old Computer.
    let pause = neha_space::test_support::server::pause_start_for_test(bot);
    let queued = submit(&mut admin, chat, "run echo", None).await;
    let run = run_of(&queued);
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches the pause");

    // The move lands while the pump stands between its snapshot and
    // `RunStarted`. With the per-Bot lock the move cannot commit until the
    // pump records the start; without it, the move commits first.
    let move_id = Id::new();
    let mover_task = tokio::spawn(async move {
        try_command(
            &mut mover,
            move_id,
            CommandCall::BotMove { bot, computer: new },
        )
        .await
    });
    for _ in 0..50 {
        if running
            .test_fields()
            .store
            .command(move_id)
            .await
            .unwrap()
            .is_some()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    pause.release();
    let moved = mover_task.await.unwrap().expect("the move succeeds");
    assert_eq!(moved.1["bot"]["computer"], json!(new));
    allow_first_use(&mut admin, chat).await;

    // The run still starts on the Computer it snapshot (the old one)...
    let (from_old, frame) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::select! {
            frame = next_host_frame(&mut old_device) => (true, frame),
            frame = next_host_frame(&mut new_device) => (false, frame),
        }
    })
    .await
    .expect("the run starts");
    assert!(
        from_old,
        "a run paused after its snapshot keeps the old Computer"
    );
    let (id, named, action) = match frame {
        HostFrame::Action {
            id, bot, action, ..
        } => (id, bot, action),
        other => panic!("expected an action frame, got {other:?}"),
    };
    assert_eq!(named, bot.to_string());
    assert_eq!(
        action,
        WireAction::Shell {
            command: "echo hi".to_owned()
        }
    );
    reply_action(&mut old_device, id, ActionStatus::Succeeded, "hi").await;
    assert_eq!(wait_run(&mut admin, run).await["status"], "succeeded");

    // ...and the record puts the move after that start.
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let started = events
        .iter()
        .find(|event| event.kind == EventKind::RunStarted && event.data["run"] == json!(run))
        .expect("the run started")
        .seq;
    let moved_seq = events
        .iter()
        .find(|event| event.kind == EventKind::BotMoved && event.data["bot"] == json!(bot))
        .expect("the move was recorded")
        .seq;
    assert!(
        started < moved_seq,
        "RunStarted must be recorded before the interleaved move"
    );

    old_device.close(None).await.unwrap();
    new_device.close(None).await.unwrap();
    provider_task.abort();
    admin.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_on_an_offline_computer_resumes_when_the_computer_returns() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "pwd"})),
        text("done on b"),
        text("done on a"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (a, a_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(41)).await;
    let (b, _b_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(42)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(a))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut a_device = connect_computer(&running, &a_machine, a).await;
    let _b_device = connect_computer(&running, &_b_machine, b).await;
    wait_online(&mut socket, a).await;
    wait_online(&mut socket, b).await;

    // The first request asks before its action and waits. The request behind
    // it answers while the first waits: a waiting run does not hold the queue.
    let waiting = submit(&mut socket, chat, "run pwd", None).await;
    let waiting = run_of(&waiting);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut socket, waiting).await["approval"].clone())
            .unwrap();
    let later = submit(&mut socket, chat, "hello", None).await;
    let later = run_of(&later);
    assert_eq!(wait_run(&mut socket, later).await["status"], "succeeded");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done on b");
    assert_eq!(show_run(&mut socket, waiting).await["status"], "waiting");

    // A leaves while its allowed Run waits, and the Bot moves to B. The Run
    // keeps the Computer it started on, so its granted action waits for A
    // instead of running on B or failing.
    a_device.close(None).await.unwrap();
    wait_offline(&mut socket, a).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove { bot, computer: b },
    )
    .await;
    let decided = decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(decided["status"], "allowed");
    let shown = wait_status(&mut socket, waiting, "running").await;
    assert!(
        shown["error"].is_null(),
        "the allowed run just waits: {shown}"
    );
    assert!(
        started_actions(&running, waiting).await.is_empty(),
        "the granted action does not reach the Computer that left"
    );

    // A's return runs the granted action once, on A.
    let mut a_device = connect_computer(&running, &a_machine, a).await;
    wait_online(&mut socket, a).await;
    let action = answer_next_action(&mut a_device, "out").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    let finished = wait_run(&mut socket, waiting).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(started_actions(&running, waiting).await.len(), 1);
    assert_eq!(last_message(&mut socket, chat).await["text"], "done on a");

    a_device.close(None).await.unwrap();
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Builds the JSON one fake Computer answers for one session.
fn process_reply(session: &str, cursor: u64, next_cursor: u64, text: &str, exited: bool) -> Value {
    json!({
        "session": session,
        "stdout": {
            "cursor": cursor,
            "next_cursor": next_cursor,
            "text": text,
            "lost_bytes": 0
        },
        "stderr": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
        "exited": exited,
        "exit_code": null,
        "signal": null,
        "pty": false,
        "written": 0,
        "note": null
    })
}

async fn reply_process(device: &mut Socket, id: u64, reply: &Value) {
    send_device(
        device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full(serde_json::to_string(reply).unwrap()),
            picture: None,
            ui_preview: None,
        },
    )
    .await;
}

/// A Run drives a managed session through its Computer: the start and read
/// cross the channel inside the same approval fence as a shell, the Model
/// sees the output at once, both calls are Computer actions in the Record,
/// and the Run's end tells the Computer to end the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_drives_a_managed_process_session_and_ends_it_with_the_run() {
    let (_dir, running, invite) = running().await;
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({"command": "npm run dev", "wait_ms": 0}),
            ),
            // The fake Model names the cursor the start's answer returned:
            // the start answered 19 bytes.
            tool(
                "process_read",
                json!({"session_id": "process-1", "stdout_cursor": 19, "wait_ms": 0}),
            ),
            text("the dev server is up"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "start the dev server", None).await);

    // The start waits on the same card a shell would: the Local Computer's
    // first use, and the card keeps the tool's own name.
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["tool"], "process_start");
    assert_eq!(approval["reason"], "first_use_local");
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;

    let (id, bot, named_run, command, pty) = match next_host_frame(&mut local.device).await {
        HostFrame::ProcessStart {
            id,
            bot,
            run,
            command,
            pty,
            ..
        } => (id, bot, run, command, pty),
        other => panic!("expected a process start, got {other:?}"),
    };
    assert_eq!(bot, local.bot.to_string());
    assert_eq!(named_run, run.to_string());
    assert_eq!(command, "npm run dev");
    assert!(!pty, "the start named no terminal");
    reply_process(
        &mut local.device,
        id,
        &process_reply("process-1", 0, 19, "Listening on :3000\n", false),
    )
    .await;

    // The read continues from the Computer cursor the start answered at.
    // The calibration sweep ticks meanwhile and can ask about the active
    // session before the read arrives; answer as a daemon would and keep
    // waiting for the read.
    let (id, session, stdout_cursor) = loop {
        match next_host_frame(&mut local.device).await {
            HostFrame::ProcessList {
                id,
                bot,
                run: listed_run,
                owner_key: None,
                include_all_background: false,
            } => {
                assert_eq!(bot, local.bot.to_string());
                assert_eq!(listed_run, run.to_string());
                let listed = neha_computer::ProcessListReply {
                    sessions: vec![neha_computer::local::ProcessInfo {
                        label: None,
                        background: false,
                        owner_key: None,
                        watch_armed: false,
                        notify_on_exit: false,
                        session: "process-1".to_owned(),
                        command: "npm run dev".to_owned(),
                        pty: false,
                        exited: false,
                        stdout_cursor: 19,
                        stderr_cursor: 0,
                    }],
                    computer_background_limit: None,
                };
                send_device(
                    &mut local.device,
                    DeviceFrame::Result {
                        id,
                        status: ActionStatus::Succeeded,
                        output: ToolOutput::full(serde_json::to_string(&listed).unwrap()),
                        picture: None,
                        ui_preview: None,
                    },
                )
                .await;
            }
            HostFrame::ProcessRead {
                id,
                session,
                stdout_cursor,
                ..
            } => break (id, session, stdout_cursor),
            other => panic!("expected a process read, got {other:?}"),
        }
    };
    assert_eq!(session, "process-1");
    assert_eq!(stdout_cursor, 19);
    // The line ends with a newline. A bare letter can be the first byte of the
    // run token's encoded form, and the window then holds it back until more
    // output arrives; whether it does is a property of the random token, not
    // of this test.
    reply_process(
        &mut local.device,
        id,
        &process_reply("process-1", 19, 25, "ready\n", false),
    )
    .await;

    let shown = wait_run(&mut local.socket, run).await;
    if shown["status"] != "succeeded" {
        panic!("run did not succeed: {shown:#}");
    }
    // Both calls are Computer actions the Record and `run show` name, and
    // their rows carry the text the Model saw.
    let actions = shown["actions"].as_array().expect("run show lists actions");
    assert_eq!(actions.len(), 2, "{shown}");
    assert_eq!(actions[0]["tool"], "process_start");
    assert_eq!(actions[0]["status"], "succeeded", "{actions:#?}");
    assert_eq!(actions[1]["tool"], "process_read");
    assert_eq!(actions[1]["status"], "succeeded", "{actions:#?}");
    let started: Value =
        serde_json::from_str(actions[0]["output"].as_str().expect("the start's output")).unwrap();
    assert_eq!(started["stdout"]["text"], "Listening on :3000\n");
    assert_eq!(started["stdout"]["next_cursor"], 19);
    let read: Value =
        serde_json::from_str(actions[1]["output"].as_str().expect("the read's output")).unwrap();
    assert_eq!(read["stdout"]["text"], "ready\n");

    // The Record's rows are exactly the text the Model received: the Space
    // stores the answer after its window translated the cursors, and the
    // Model sees the same JSON.
    let requests = serde_json::to_string(&*recorded.lock().unwrap()).unwrap();
    for row in [&actions[0], &actions[1]] {
        let text = row["output"]
            .as_str()
            .expect("the action's recorded output");
        let quoted = serde_json::to_string(text).unwrap();
        assert!(
            requests.contains(&quoted),
            "the Record row is the Model's text: {text}"
        );
    }
    assert!(
        requests.contains("Listening on :3000"),
        "the start's output reached the Model"
    );

    // The Run's end ends the session on the Computer. The calibration sweep
    // ticks meanwhile and can ask about the still-counted session before the
    // Run's end is observed; it is answered as a daemon would, and the notice
    // is still the next thing awaited.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let stopped = loop {
        let frame = tokio::time::timeout(
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            next_host_frame(&mut local.device),
        )
        .await
        .expect("the Run's end told the Computer");
        match frame {
            HostFrame::ProcessList {
                id,
                bot,
                run: listed_run,
                owner_key: None,
                include_all_background: false,
            } => {
                assert_eq!(bot, local.bot.to_string());
                assert_eq!(listed_run, run.to_string());
                let listed = json!({
                    "sessions": [{
                        "session": "process-1",
                        "command": "npm run dev",
                        "pty": false,
                        "exited": false,
                        "stdout_cursor": 25,
                        "stderr_cursor": 0
                    }]
                });
                reply_process(&mut local.device, id, &listed).await;
            }
            other => break other,
        }
    };
    match stopped {
        HostFrame::ProcessStopRun { bot, run: stopped } => {
            assert_eq!(bot, local.bot.to_string());
            assert_eq!(stopped, run.to_string());
        }
        other => panic!("expected the Run's end to stop its sessions, got {other:?}"),
    }

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// The access one Bot update carries, on one Computer.
fn bot_access_update(
    bot: Id,
    grants: Option<Vec<String>>,
    grant_remove: Option<String>,
) -> CommandCall {
    CommandCall::BotUpdate(neha::surface::BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot,
        name: None,
        reset_model: false,
        reset_thinking: false,
        full_access: None,
        full_access_consent: None,
        grants,
        grant_add: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        grant_remove,
        model: None,
        thinking: None,
        response_mode: None,
        instructions: None,
        clear_instructions: false,
        computer: None,
    })
}

/// A Run pins its access when it starts, but a process start must not send a
/// folder revoked since then as a standing grant: the daemon would treat an
/// absent current list as "every root is standing" and mount it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_process_start_carries_the_current_grants_not_the_runs_pinned_ones() {
    let (_dir, running, invite) = running().await;
    let (mut local, recorded, gates) = local_bot_recording_gated(
        &running,
        &invite,
        vec![
            hold_tool(
                "process_start",
                json!({"command": "npm run dev", "wait_ms": 0}),
            ),
            text("started"),
        ],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        bot_access_update(local.bot, Some(vec!["/data/shared".to_owned()]), None),
    )
    .await;

    // The first Model request waits, so once it is recorded the Run exists
    // with the grant pinned; the owner then revokes it before the Run asks
    // for the process start.
    let run = run_of(&submit(&mut local.socket, local.chat, "start the dev server", None).await);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while recorded.lock().unwrap().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the Run starts and awaits its first Model answer"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    command(
        &mut local.socket,
        Id::new(),
        bot_access_update(local.bot, None, Some("/data/shared".to_owned())),
    )
    .await;
    gates[0].open();

    let approval = approval_for_run(&mut local.socket, run).await;
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;
    let (id, access) = match next_host_frame(&mut local.device).await {
        HostFrame::ProcessStart { id, access, .. } => (id, access),
        other => panic!("expected a process start, got {other:?}"),
    };
    assert!(
        access.write_roots.iter().any(|root| root == "/data/shared"),
        "the Run still carries the access it pinned: {access:?}"
    );
    assert_eq!(
        access.current_grants,
        Some(Vec::new()),
        "the start names the Bot's current grants, so the revoked root is not standing"
    );
    reply_process(
        &mut local.device,
        id,
        &process_reply("process-1", 0, 0, "", false),
    )
    .await;
    let _ = wait_run(&mut local.socket, run).await;

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A lazy Computer bind may wait, and the owner may revoke the Grant meanwhile.
/// The dispatch path re-checks the Run, the drain, and the Grant after the bind
/// and before the frame, so the revoked Computer receives nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_revoked_while_a_process_start_binds_its_computer_stops_the_frame() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded, script) = gated_provider_with_script(vec![
        tool(
            "process_start",
            json!({"command": "npm run dev", "wait_ms": 0}),
        ),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (home, home_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(51)).await;
    let mut home_device = connect_computer(&running, &home_machine, home).await;
    wait_online(&mut socket, home).await;
    let (granted, granted_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(52)).await;
    let mut granted_device = connect_computer(&running, &granted_machine, granted).await;
    wait_online(&mut socket, granted).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(home))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: granted,
            bot,
        },
    )
    .await;
    // Keep the granted Local Computer on AskEvery so the start pauses at an
    // approval card before we arm the bind pause and revoke the grant.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: granted,
            policy: neha::record::LocalExecutionPolicy::AskEvery,
        },
    )
    .await;
    // The scripted call names the granted Computer; the loop fills the target
    // from the `computer` argument and strips it before the tool parses.
    script.lock().unwrap()[0] = tool(
        "process_start",
        json!({"computer": granted.to_string(), "command": "npm run dev", "wait_ms": 0}),
    );
    let pause = neha_space::test_support::server::pause_after_bind_for_test(granted);
    let run = run_of(&submit(&mut socket, chat, "start the dev server", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    // The bind reached the granted Computer; revoke before the frame leaves.
    pause.reached().await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantRemove {
            computer: granted,
            bot,
        },
    )
    .await;
    pause.release();
    let shown = wait_run(&mut socket, run).await;

    let requests = serde_json::to_string(&*recorded.lock().unwrap()).unwrap();
    assert!(
        requests.contains("no grant for that Computer"),
        "the Model reads why the call did not run: {requests}"
    );
    assert_eq!(shown["status"], "succeeded", "{shown}");
    let refused = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        next_host_frame(&mut granted_device),
    )
    .await;
    if let Ok(frame) = refused {
        assert!(
            !matches!(frame, HostFrame::ProcessStart { .. }),
            "the revoked Computer receives no process start: {frame:?}"
        );
    }

    home_device.close(None).await.unwrap();
    granted_device.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
    socket.close(None).await.unwrap();
}

/// The final check runs after the Vault selection, the audit, and the startup
/// rules: a revocation that lands during those waits still stops the frame.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_revoked_after_the_last_preparation_stops_the_frame() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded, script) = gated_provider_with_script(vec![
        tool(
            "process_start",
            json!({"command": "npm run dev", "wait_ms": 0}),
        ),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (home, home_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(61)).await;
    let mut home_device = connect_computer(&running, &home_machine, home).await;
    wait_online(&mut socket, home).await;
    let (granted, granted_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(62)).await;
    let mut granted_device = connect_computer(&running, &granted_machine, granted).await;
    wait_online(&mut socket, granted).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(home))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: granted,
            bot,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: granted,
            policy: neha::record::LocalExecutionPolicy::AskEvery,
        },
    )
    .await;
    script.lock().unwrap()[0] = tool(
        "process_start",
        json!({"computer": granted.to_string(), "command": "npm run dev", "wait_ms": 0}),
    );
    let run = run_of(&submit(&mut socket, chat, "start the dev server", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    // The call is approved; the pause lands after the loop's last awaited
    // preparation and before the frame.
    let pause = neha_space::test_support::server::pause_process_dispatch_for_test(run);
    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    pause.reached().await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantRemove {
            computer: granted,
            bot,
        },
    )
    .await;
    pause.release();
    let shown = wait_run(&mut socket, run).await;

    let requests = serde_json::to_string(&*recorded.lock().unwrap()).unwrap();
    assert!(
        requests.contains("no grant for that Computer"),
        "the Model reads why the call did not run: {requests}"
    );
    assert_eq!(shown["status"], "succeeded", "{shown}");
    let refused = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        next_host_frame(&mut granted_device),
    )
    .await;
    if let Ok(frame) = refused {
        assert!(
            !matches!(frame, HostFrame::ProcessStart { .. }),
            "the revoked Computer receives no process start: {frame:?}"
        );
    }

    home_device.close(None).await.unwrap();
    granted_device.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
    socket.close(None).await.unwrap();
}

/// A start whose answer fails, times out, or is cancelled leaves a session
/// the Space has no id for. The Run is registered on the target before the
/// frame leaves, so the Run's end still tells that Computer to end every
/// session of the `(bot, run)` pair.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_start_still_ends_its_run_sessions_on_the_computer() {
    let (_dir, running, invite) = running().await;
    let (mut local, _recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({"command": "npm run dev", "wait_ms": 0}),
            ),
            text("done"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "start it", None).await);
    let approval = approval_for_run(&mut local.socket, run).await;
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;
    let id = match next_host_frame(&mut local.device).await {
        HostFrame::ProcessStart { id, .. } => id,
        other => panic!("expected a process start, got {other:?}"),
    };
    // The Computer fails the start after it may already have made a session.
    send_device(
        &mut local.device,
        DeviceFrame::Failed {
            id,
            message: "the command could not start".to_owned(),
        },
    )
    .await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
    let stopped = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        next_host_frame(&mut local.device),
    )
    .await
    .expect("the Run's end reached the Computer");
    match stopped {
        HostFrame::ProcessStopRun { run: named, .. } => {
            assert_eq!(named, run.to_string());
        }
        other => panic!("expected the Run's end to stop its sessions, got {other:?}"),
    }

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A session whose exit notice never arrived must not keep counting as work:
/// the sweep asks the Computer what it really runs and corrects the count.
#[tokio::test(flavor = "multi_thread")]
async fn a_sweep_calibrates_a_session_the_computer_no_longer_runs() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (computer, machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(71)).await;
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let bot = Id::new();
    let run = Id::new();
    // A record the Computer never started: its exit notice would have been the
    // only way this Space could learn the session is not running.
    neha_space::test_support::server::register_managed_session(
        &running,
        computer,
        bot,
        run,
        "phantom-session",
    );
    assert_eq!(
        neha_space::test_support::server::active_managed_sessions(&running, computer),
        1
    );
    // The periodic sweep asks this Computer what it runs. Keep answering
    // `ProcessList` until the calibration clears the phantom session so an
    // occasional slow reply past the fast 250ms frame timeout retries cleanly
    // on the next sweep tick.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut saw_process_list = false;
    while neha_space::test_support::server::active_managed_sessions(&running, computer) > 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{}",
            if saw_process_list {
                "the calibration corrected the count"
            } else {
                "the sweep asks the Computer about its sessions"
            }
        );
        let Ok(frame) = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            next_host_frame(&mut device),
        )
        .await
        else {
            continue;
        };
        if let HostFrame::ProcessList {
            id,
            bot: listed_bot,
            run: listed_run,
            ..
        } = frame
        {
            saw_process_list = true;
            assert_eq!(listed_bot, bot.to_string());
            assert_eq!(listed_run, run.to_string());
            // A daemon keeps a session it no longer runs so that the output
            // can still be read. The listing must not pass it for work.
            let listed = neha_computer::ProcessListReply {
                sessions: vec![neha_computer::local::ProcessInfo {
                    label: None,
                    background: false,
                    owner_key: None,
                    watch_armed: false,
                    notify_on_exit: false,
                    session: "phantom-session".to_owned(),
                    command: "npm run dev".to_owned(),
                    pty: false,
                    exited: true,
                    stdout_cursor: 0,
                    stderr_cursor: 0,
                }],
                computer_background_limit: None,
            };
            send_device(
                &mut device,
                DeviceFrame::Result {
                    id,
                    status: ActionStatus::Succeeded,
                    output: ToolOutput::full(serde_json::to_string(&listed).unwrap()),
                    picture: None,
                    ui_preview: None,
                },
            )
            .await;
        }
    }
    assert!(
        saw_process_list,
        "the sweep asks the Computer about its sessions"
    );

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A second connection replaces the first, and the Space drops everything the
/// first connection's generation left counted as active work.
#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_connection_clears_the_old_count() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (computer, machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(72)).await;
    let mut first = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let bot = Id::new();
    let run = Id::new();
    neha_space::test_support::server::register_managed_session(
        &running,
        computer,
        bot,
        run,
        "old-connection-session",
    );
    assert_eq!(
        neha_space::test_support::server::active_managed_sessions(&running, computer),
        1
    );
    let mut second = connect_computer(&running, &machine, computer).await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while neha_space::test_support::server::active_managed_sessions(&running, computer) > 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the replacement clears the old connection's count"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    first.close(None).await.unwrap();
    second.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A reconnect can pass its greeting and still fail the check the link's
/// publication is gated on, as one whose token a revoke deleted after the
/// upgrade. It must take nothing from the connection it found: the sessions,
/// the windows, and the startup rules of the current generation stay.
#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_refused_at_its_final_check_keeps_the_old_generation() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (computer, machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(74)).await;
    let mut current = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let bot = Id::new();
    let run = Id::new();
    neha_space::test_support::server::register_managed_session(
        &running,
        computer,
        bot,
        run,
        "current-connection-session",
    );
    assert_eq!(
        neha_space::test_support::server::active_managed_sessions(&running, computer),
        1
    );

    // The second connection greets like a replacement. Its final check, the
    // one the link's publication is gated on, refuses it.
    neha_space::test_support::server::refuse_next_final_check_for_test(computer);
    let mut refused = raw_computer(&running, &machine).await;
    send_hello(
        &mut refused,
        neha_computer::CHANNEL_VERSION,
        &computer.to_string(),
        true,
    )
    .await;
    let closed = tokio::time::timeout(std::time::Duration::from_secs(5), refused.next()).await;
    assert!(
        closed.is_ok(),
        "the refused connection is closed instead of served"
    );
    assert_eq!(
        neha_space::test_support::server::active_managed_sessions(&running, computer),
        1,
        "the refused reconnect took nothing from the current connection"
    );
    assert!(
        running.test_fields().links.online(computer),
        "the current link still serves the Computer"
    );

    let _ = current.close(None).await;
    let _ = refused.close(None).await;
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// The frame can wait for room in a congested outbound queue after the
/// dispatch's last check passed. The same check has the last word once the
/// room is reserved, right before the frame enters the queue, so a Grant the
/// owner revokes during the wait still stops the frame.
#[tokio::test(flavor = "multi_thread")]
async fn a_grant_revoked_while_the_frame_waits_for_queue_room_stops_the_frame() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded, script) = gated_provider_with_script(vec![
        tool(
            "process_start",
            json!({"command": "npm run dev", "wait_ms": 0}),
        ),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (home, home_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(63)).await;
    let mut home_device = connect_computer(&running, &home_machine, home).await;
    wait_online(&mut socket, home).await;
    let (granted, granted_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(64)).await;
    let mut granted_device = connect_computer(&running, &granted_machine, granted).await;
    wait_online(&mut socket, granted).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(home))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: granted,
            bot,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: granted,
            policy: neha::record::LocalExecutionPolicy::AskEvery,
        },
    )
    .await;
    script.lock().unwrap()[0] = tool(
        "process_start",
        json!({"computer": granted.to_string(), "command": "npm run dev", "wait_ms": 0}),
    );

    // The writer pauses on the first frame it takes and holds it there. The
    // queue behind it is then filled to its capacity, so the start's frame
    // has to wait for room.
    let pause = neha_space::test_support::server::pause_writer_for_test(granted);
    let link = running
        .test_fields()
        .links
        .link(granted)
        .expect("the granted Computer is online");
    let filler = |index: u64| HostFrame::Action {
        working_dir_fallback: false,
        id: 10_000 + index,
        bot: bot.to_string(),
        action: neha_computer::channel::WireAction::Shell {
            command: "true".to_owned(),
        },
        working_dir: None,
        access: neha_computer::channel::AccessFrame::default(),
        env: Vec::new(),
        secret_files: Vec::new(),
        traceparent: None,
        screen_generation: None,

        bot_folder: None,
        ensure_shared: false,

        workspace: None,
    };
    let filler_count = neha_space::computer_link::FRAME_QUEUE as u64 + 1;
    assert!(link.notify(filler(0)), "the queue takes the first frame");
    pause.reached().await;
    for index in 1..filler_count {
        assert!(
            link.notify(filler(index)),
            "the queue takes the filler frames"
        );
    }

    let run = run_of(&submit(&mut socket, chat, "start the dev server", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    // The approved start waits for room: its request is pending and none of
    // its frame is queued.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while link.pending_actions() != 1 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the start's frame waits for room in the queue"
        );
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    // The Grant is revoked while the frame still has no room.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantRemove {
            computer: granted,
            bot,
        },
    )
    .await;
    pause.release();

    let shown = wait_run(&mut socket, run).await;
    let requests = serde_json::to_string(&*recorded.lock().unwrap()).unwrap();
    assert_eq!(shown["status"], "succeeded", "{shown}");
    if running.test_fields().links.online(granted) {
        assert!(
            requests.contains("no grant for that Computer"),
            "the Model reads why the call did not run: {requests}"
        );
    }
    // Every filler frame arrives; the start's frame never does.
    for _ in 0..filler_count {
        let frame = next_host_frame(&mut granted_device).await;
        assert!(
            !matches!(frame, HostFrame::ProcessStart { .. }),
            "the revoked Computer receives no process start: {frame:?}"
        );
    }
    let later = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        next_host_frame(&mut granted_device),
    )
    .await;
    if let Ok(frame) = later {
        assert!(
            !matches!(frame, HostFrame::ProcessStart { .. }),
            "the revoked Computer receives no process start: {frame:?}"
        );
    }

    home_device.close(None).await.unwrap();
    granted_device.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
    socket.close(None).await.unwrap();
}

/// A Computer speaking an older channel version is refused by the connection
/// window before it can claim the Computer.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_channel_version_is_refused_by_the_connection_window() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (computer, machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(92)).await;
    let mut device = raw_computer(&running, &machine).await;
    let hello = json!({
        "type": "hello",
        "version": MIN_CHANNEL_VERSION - 1,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": true,
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    // A version below the compatibility window is closed with a readable
    // policy reason before it can claim the Computer, so it never receives an
    // action it cannot serve.
    let next = tokio::time::timeout(Duration::from_secs(2), device.next())
        .await
        .expect("the Space closes a refused channel");
    let Some(Ok(Message::Close(Some(frame)))) = next else {
        panic!("an older daemon is closed with a readable reason: {next:?}");
    };
    assert_eq!(
        frame.code,
        tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Policy
    );
    assert!(
        frame.reason.as_str().contains("too old"),
        "{}",
        frame.reason
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        !online_of(&listed, computer),
        "a refused daemon never comes online: {listed}"
    );
    let info = running
        .test_fields()
        .links
        .update_info(computer)
        .expect("the refusal is recorded for its owner");
    assert_eq!(
        info.status,
        neha_computer::ComputerUpdateStatus::UpdateRequired
    );
    assert_eq!(
        info.capability,
        Some(neha_computer::ComputerUpdateCapability::ManualOnly {
            reason: neha_computer::UpdateUnavailableReason::LegacyDaemon,
        }),
        "a daemon that predates the update protocol cannot update itself"
    );

    // The boundary version at MIN_CHANNEL_VERSION is accepted with the bare
    // welcome and comes online.
    let mut boundary = raw_computer(&running, &machine).await;
    send_hello(
        &mut boundary,
        MIN_CHANNEL_VERSION,
        &computer.to_string(),
        true,
    )
    .await;
    let greeting = tokio::time::timeout(Duration::from_secs(2), boundary.next())
        .await
        .expect("the Space acknowledges the boundary version")
        .expect("the socket stays open")
        .expect("the greeting is readable");
    let Message::Text(text) = greeting else {
        panic!("the boundary welcome is a text frame: {greeting:?}");
    };
    assert_eq!(
        serde_json::from_str::<Value>(text.as_str()).unwrap(),
        json!({"type": "welcome"}),
        "a version 27 Computer receives the bare acknowledgement"
    );
    wait_online(&mut socket, computer).await;
    boundary.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;

    let _ = device.close(None).await;
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A version 27 Computer is inside the compatibility window: it receives the
/// bare welcome frame and stays online, while its update state says newer
/// capabilities are missing.
#[tokio::test(flavor = "multi_thread")]
async fn a_min_channel_version_computer_stays_online_with_a_bare_welcome() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (computer, machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(93)).await;
    let mut device = raw_computer(&running, &machine).await;
    let hello = json!({
        "type": "hello",
        "version": MIN_CHANNEL_VERSION,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": true,
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let greeting = tokio::time::timeout(Duration::from_secs(2), device.next())
        .await
        .expect("the Space acknowledges a version 27 Computer")
        .expect("the channel stays open")
        .expect("the greeting is readable");
    let Message::Text(text) = greeting else {
        panic!("the welcome is a text frame: {greeting:?}");
    };
    assert_eq!(
        serde_json::from_str::<Value>(text.as_str()).unwrap(),
        json!({"type": "welcome"}),
        "a version 27 daemon must receive only the bare acknowledgement"
    );
    wait_online(&mut socket, computer).await;
    let info = running
        .test_fields()
        .links
        .update_info(computer)
        .expect("an online Local Computer reports its update state");
    assert_eq!(
        info.status,
        neha_computer::ComputerUpdateStatus::UpdateAvailable
    );
    assert_eq!(
        info.target_version.as_deref(),
        Some(neha::build_info::APP_VERSION)
    );
    assert_eq!(
        info.target_build_id,
        neha::build_info::build_id().map(str::to_owned)
    );
    assert_eq!(
        info.capability,
        Some(neha_computer::ComputerUpdateCapability::ManualOnly {
            reason: neha_computer::UpdateUnavailableReason::LegacyDaemon,
        })
    );
    assert_eq!(
        info.missing_capabilities,
        vec![
            neha_computer::ComputerFeature::RemoteUpdate,
            neha_computer::ComputerFeature::DocumentEngine,
        ]
    );

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A Computer newer than this Space gets a structured refusal and its owner
/// sees that the Space itself needs updating.
#[tokio::test(flavor = "multi_thread")]
async fn a_newer_computer_is_told_the_space_is_outdated() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (computer, machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(94)).await;
    let mut device = raw_computer(&running, &machine).await;
    let hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION + 1,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": true,
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let rejected = tokio::time::timeout(Duration::from_secs(2), device.next())
        .await
        .expect("the Space answers a newer Computer promptly")
        .expect("the socket stays open")
        .expect("the refusal is readable");
    let Message::Text(text) = rejected else {
        panic!("HelloRejected arrives before the close: {rejected:?}");
    };
    let HostFrame::HelloRejected {
        reason,
        space_version,
        space_channel_version,
        min_channel_version,
    } = serde_json::from_str::<HostFrame>(&text).unwrap()
    else {
        panic!("a newer Computer receives HelloRejected, got {text}");
    };
    assert_eq!(
        reason,
        neha_computer::channel::HelloRejectReason::SpaceOutdated
    );
    assert_eq!(space_version, neha::build_info::APP_VERSION);
    assert_eq!(space_channel_version, CHANNEL_VERSION);
    assert_eq!(min_channel_version, MIN_CHANNEL_VERSION);
    let next = tokio::time::timeout(Duration::from_secs(2), device.next())
        .await
        .expect("the Space closes the refused channel")
        .expect("the socket stays open")
        .expect("the close is readable");
    assert!(matches!(next, Message::Close(_)), "{next:?}");

    let info = running
        .test_fields()
        .links
        .update_info(computer)
        .expect("the owner sees why the Computer is offline");
    assert_eq!(
        info.status,
        neha_computer::ComputerUpdateStatus::SpaceOutdated
    );
    assert_eq!(info.target_version, None);
    assert_eq!(info.target_build_id, None);
    assert_eq!(info.capability, None);
    assert!(info.missing_capabilities.is_empty());
    assert!(!running.test_fields().links.online(computer));

    let _ = device.close(None).await;
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A Hosted Worker is never placed on maintenance and never records an
/// update refusal: its Supervisor alone replaces its container.
#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_worker_never_enters_update_states() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let computer: Id = serde_json::from_value(created["computer"]["id"].clone()).unwrap();
    assert_eq!(created["computer"]["kind"], "hosted");
    let token = machine_token_n(95);
    running
        .test_fields()
        .identity
        .record_computer_token(computer, &token)
        .await
        .unwrap();

    // Too old and too new Hosted Workers are both refused without a state.
    for version in [MIN_CHANNEL_VERSION - 1, CHANNEL_VERSION + 1] {
        let mut device = raw_computer(&running, &token).await;
        send_hello(&mut device, version, &computer.to_string(), true).await;
        if version > CHANNEL_VERSION {
            let rejected = tokio::time::timeout(Duration::from_secs(2), device.next())
                .await
                .expect("a newer Hosted Worker is answered promptly")
                .expect("the socket stays open")
                .expect("the refusal is readable");
            let Message::Text(text) = rejected else {
                panic!("a newer Hosted Worker first receives HelloRejected: {rejected:?}");
            };
            assert!(matches!(
                serde_json::from_str::<HostFrame>(&text).unwrap(),
                HostFrame::HelloRejected {
                    reason: neha_computer::channel::HelloRejectReason::SpaceOutdated,
                    ..
                }
            ));
        }
        assert!(
            closed(&mut device).await,
            "a Hosted Worker at version {version} is refused"
        );
        assert_eq!(
            running.test_fields().links.update_info(computer),
            None,
            "a Hosted Worker leaves no update state behind at version {version}"
        );
        assert!(!running.test_fields().links.online(computer));
        assert!(
            running
                .test_fields()
                .links
                .maintenance_link(computer)
                .is_none(),
            "a Hosted Worker never gets a maintenance link"
        );
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Answers one calibration listing with an empty set, as a daemon would when
/// the only session it has is the one the test is about.
async fn reply_empty_process_list(device: &mut Socket, id: u64) {
    send_device(
        device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full(
                serde_json::to_string(&neha_computer::ProcessListReply::default()).unwrap(),
            ),
            picture: None,
            ui_preview: None,
        },
    )
    .await;
}

/// Answers one calibration listing with the background session the test is
/// tracking, so the sweep never mistakes it for a lost process.
async fn reply_live_background_list(device: &mut Socket, id: u64, bot: neha::id::Id, owner: &str) {
    let listed = neha_computer::ProcessListReply {
        sessions: vec![neha_computer::local::ProcessInfo {
            session: "bg-1".to_owned(),
            command: "cargo test".to_owned(),
            label: Some("cargo test".to_owned()),
            background: true,
            owner_key: Some(owner.to_owned()),
            pty: false,
            watch_armed: false,
            notify_on_exit: true,
            exited: false,
            stdout_cursor: 0,
            stderr_cursor: 0,
        }],
        computer_background_limit: None,
    };
    let _ = bot;
    send_device(
        device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full(serde_json::to_string(&listed).unwrap()),
            picture: None,
            ui_preview: None,
        },
    )
    .await;
}

/// Returns the next frame a test cares about, reporting the tracked
/// background session as alive to every calibration listing.
async fn next_salient_frame_live_background(
    device: &mut Socket,
    bot: neha::id::Id,
    owner: &str,
) -> HostFrame {
    loop {
        match next_host_frame(device).await {
            HostFrame::ProcessList { id, .. } => {
                reply_live_background_list(device, id, bot, owner).await
            }
            frame => return frame,
        }
    }
}

/// Returns the next channel frame a test cares about, answering calibration
/// listings so the sweep's request never waits out its deadline.
async fn next_salient_frame(device: &mut Socket) -> HostFrame {
    loop {
        match next_host_frame(device).await {
            HostFrame::ProcessList { id, .. } => reply_empty_process_list(device, id).await,
            frame => return frame,
        }
    }
}

/// A background process outlives the Run that started it, carries no Run
/// token, and wakes its Conversation when it ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_process_outlives_its_run_and_wakes_it() {
    let (_dir, running, invite) = running().await;
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({"command": "cargo test", "background": true}),
            ),
            text("started it in the background"),
            text("the background process finished"),
        ],
    )
    .await;
    let run = run_of(
        &submit(
            &mut local.socket,
            local.chat,
            "run the tests in the background",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["tool"], "process_start");
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;

    let (id, background, owner_key, notify_on_exit, env) =
        match next_salient_frame(&mut local.device).await {
            HostFrame::ProcessStart {
                id,
                background,
                owner_key,
                notify_on_exit,
                env,
                ..
            } => (id, background, owner_key, notify_on_exit, env),
            other => panic!("expected a background start, got {other:?}"),
        };
    assert!(background, "the Run's end must not take the session");
    assert!(notify_on_exit, "a background start defaults to notifying");
    let owner_key = owner_key.expect("a background start names its owner key");
    assert_eq!(owner_key.len(), 64, "the key is Space-derived hex");
    assert!(
        owner_key
            .chars()
            .all(|character| character.is_ascii_hexdigit())
    );
    assert!(
        env.iter().all(|(key, _)| key != "NEHA_BOT_TOKEN"),
        "a background process receives no short-lived Run token: {env:?}"
    );
    reply_process(
        &mut local.device,
        id,
        &process_reply("bg-1", 0, 0, "", false),
    )
    .await;

    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");

    // The Run ends but the process lives, and the Run's end sends no
    // Run-bound stop notice: a background-only Run has nothing to stop.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(300);
    loop {
        match tokio::time::timeout_at(
            deadline,
            next_salient_frame_live_background(&mut local.device, local.bot, &owner_key),
        )
        .await
        {
            Err(_) => break,
            Ok(HostFrame::ProcessStopRun { run: stopped, .. }) => {
                panic!("the Run's end stopped sessions it did not own: {stopped}")
            }
            Ok(_) => {}
        }
    }

    // The process ends on the Computer; the Space records the end and wakes
    // the Conversation with one ProcessEvent Run.
    send_device(
        &mut local.device,
        DeviceFrame::ProcessEnded {
            bot: local.bot.to_string(),
            run: run.to_string(),
            session: "bg-1".to_owned(),
            owner_key: Some(owner_key.clone()),
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot: Some("all tests passed\n".to_owned()),
        },
    )
    .await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while recorded.lock().unwrap().len() < 3 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let requests = recorded.lock().unwrap().clone();
    assert!(
        requests.len() >= 3,
        "the exit woke one more Model call: {} request(s)",
        requests.len()
    );
    let wake = serde_json::to_string(&requests[2]).unwrap();
    assert!(
        wake.contains("A background process you started has ended")
            && wake.contains("all tests passed"),
        "the wake carries the scrubbed terminal snapshot: {wake}"
    );

    // A duplicate exit notice appends nothing: the wake's command id is
    // deterministic, so a reconnect replay cannot buy a second Model call.
    let before_duplicate = recorded.lock().unwrap().len();
    send_device(
        &mut local.device,
        DeviceFrame::ProcessEnded {
            bot: local.bot.to_string(),
            run: run.to_string(),
            session: "bg-1".to_owned(),
            owner_key: Some(owner_key),
            exit_code: Some(0),
            signal: None,
            stop_reason: None,
            snapshot: Some("all tests passed\n".to_owned()),
        },
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert_eq!(
        recorded.lock().unwrap().len(),
        before_duplicate,
        "a duplicate exit notice must not wake a second Run"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Deleting a Bot ends its background processes through one owner-wide stop
/// scope, before anything else can run on the machine.
#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_bot_stops_its_background_processes() {
    let (_dir, running, invite) = running().await;
    let (mut local, _recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({"command": "sleep 60", "background": true}),
            ),
            text("started it in the background"),
        ],
    )
    .await;
    let run = run_of(
        &submit(
            &mut local.socket,
            local.chat,
            "keep a process in the background",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut local.socket, run).await;
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;
    let (id, owner_key) = match next_salient_frame(&mut local.device).await {
        HostFrame::ProcessStart { id, owner_key, .. } => (
            id,
            owner_key.expect("a background start names its owner key"),
        ),
        other => panic!("expected a background start, got {other:?}"),
    };
    let owner_key_stored = owner_key.clone();
    reply_process(
        &mut local.device,
        id,
        &process_reply("bg-1", 0, 0, "", false),
    )
    .await;
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");

    let deleted = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotDelete { bot: local.bot },
    )
    .await;
    assert!(deleted.is_object(), "{deleted}");

    let scope = match tokio::time::timeout(
        std::time::Duration::from_secs(10),
        next_salient_frame(&mut local.device),
    )
    .await
    {
        Ok(frame) => frame,
        Err(_) => panic!("the deleted Bot's channel never heard a stop scope"),
    };
    match scope {
        HostFrame::ProcessStopScope {
            bot,
            owner_key,
            session,
        } => {
            assert_eq!(bot, local.bot.to_string());
            assert_eq!(
                owner_key,
                Some(owner_key_stored),
                "the scope names the owner whose process ends"
            );
            assert_eq!(
                session, None,
                "the owner scope covers every session it holds"
            );
        }
        other => panic!("expected one owner-wide stop scope, got {other:?}"),
    }

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A short watch can fire while the start answer is still in flight. The row
/// is written with the Computer's generation and the buffered notice is
/// delivered and cleared, so the silence wakes the Chat instead of leaving the
/// row permanently armed.
#[tokio::test(flavor = "multi_thread")]
async fn a_watch_that_fires_before_the_start_answer_is_not_lost() {
    let (_dir, running, invite) = running().await;
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({
                    "command": "sleep 30",
                    "background": true,
                    "wait_ms": 3000,
                    "watch_idle_secs": 5,
                    "watch_max_secs": 10,
                }),
            ),
            text("started the silent command"),
            tool("process_list", json!({})),
            text("the silence watch woke me"),
        ],
    )
    .await;
    let run = run_of(
        &submit(
            &mut local.socket,
            local.chat,
            "watch a silent command",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["tool"], "process_start");
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;

    let (id, owner_key) = match next_salient_frame(&mut local.device).await {
        HostFrame::ProcessStart { id, owner_key, .. } => {
            (id, owner_key.expect("a background start names its owner"))
        }
        other => panic!("expected a background start, got {other:?}"),
    };
    // The watch fires and is spent before the start's own answer arrives.
    send_device(
        &mut local.device,
        DeviceFrame::ProcessWatchFired {
            bot: local.bot.to_string(),
            owner_key: owner_key.clone(),
            session: "bg-1".to_owned(),
            watch_id: 7,
            reason: neha_computer::WatchReason::Idle,
            snapshot: "waiting for output".to_owned(),
        },
    )
    .await;
    let mut start_reply = process_reply("bg-1", 0, 0, "", false);
    start_reply["watch_id"] = json!(7);
    reply_process(&mut local.device, id, &start_reply).await;

    // The wake Run calls process_list; answer with the live session and let
    // the Space enrich it from the row.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while recorded.lock().unwrap().len() < 4 && tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(
            std::time::Duration::from_millis(200),
            next_host_frame(&mut local.device),
        )
        .await
        {
            Ok(HostFrame::ProcessList { id, .. }) => {
                reply_live_background_list(&mut local.device, id, local.bot, &owner_key).await
            }
            Ok(HostFrame::ProcessStopRun { run: stopped, .. }) => {
                panic!("a watch wake must not stop sessions: {stopped}")
            }
            Ok(_) => {}
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
        }
    }
    let requests = recorded.lock().unwrap().clone();
    assert!(
        requests.len() >= 4,
        "the fired watch woke a Model call: {} request(s)",
        requests.len()
    );
    let wake = serde_json::to_string(&requests[2]).unwrap();
    assert!(
        wake.contains("waiting for output"),
        "the wake carries the fired watch's snapshot: {wake}"
    );
    assert!(
        wake.contains("fired after 5 seconds"),
        "the wake names the armed window, not a cleared one: {wake}"
    );
    let listed = serde_json::to_string(&requests[3]).unwrap();
    assert!(
        listed.contains("\\\"watch_armed\\\":false"),
        "the row was disarmed by the early notice: {listed}"
    );
    // `recorded` captures each request as it arrives at the fake Provider,
    // before the Space has finished reading the final response and writing its
    // message. Wait for the wake Run to complete before reading `last_message`.
    let wake_run: Id = live_record(&running)
        .await
        .into_iter()
        .find_map(|event| {
            (event.kind == neha::record::EventKind::RunQueued
                && event.data["chat"] == json!(local.chat)
                && event.data["run"] != json!(run))
            .then(|| serde_json::from_value(event.data["run"].clone()).unwrap())
        })
        .expect("the watch wake queued a Run");
    assert_eq!(
        wait_run(&mut local.socket, wake_run).await["status"],
        "succeeded"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        json!("the silence watch woke me")
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A background-process change reaches a client that named the capability,
/// and a client that did not never decodes a frame kind it does not know.
#[tokio::test(flavor = "multi_thread")]
async fn background_changes_reach_only_a_capable_client() {
    let (_dir, running, invite) = running().await;
    let (mut local, _recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({"command": "sleep 30", "background": true}),
            ),
            text("started it in the background"),
        ],
    )
    .await;
    let mut notices = open_socket_with(
        &running,
        &local.token,
        &[neha::surface::BACKGROUND_PROCESSES_CAPABILITY],
    )
    .await;
    let mut plain = open_socket_with(&running, &local.token, &[]).await;
    let run = run_of(
        &submit(
            &mut local.socket,
            local.chat,
            "keep a process in the background",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut local.socket, run).await;
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;
    let id = match next_salient_frame(&mut local.device).await {
        HostFrame::ProcessStart { id, .. } => id,
        other => panic!("expected a background start, got {other:?}"),
    };
    reply_process(
        &mut local.device,
        id,
        &process_reply("bg-1", 0, 0, "", false),
    )
    .await;
    let changed = loop {
        match next_frame(&mut notices, Some(std::time::Duration::from_secs(2))).await {
            ServerFrame::BackgroundProcessesChanged { computer } => break computer,
            ServerFrame::Heartbeat { .. } => {}
            other => panic!("expected a background change, got {other:?}"),
        }
    };
    assert_eq!(changed, local.computer);

    // The uncapable socket may see heartbeats, but never this frame kind.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(400);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, plain.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let frame: ServerFrame = serde_json::from_str(&text).unwrap();
                assert!(
                    !matches!(frame, ServerFrame::BackgroundProcessesChanged { .. }),
                    "a client without the capability received a background change"
                );
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(_))) | Ok(None) | Err(_) => break,
        }
    }
    notices.close(None).await.unwrap();
    plain.close(None).await.unwrap();
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// The author reads the rendered terminal through the client command, and the
/// Computer sees a normal background read for that owner.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_reads_its_background_terminal_through_the_command_surface() {
    let (_dir, running, invite) = running().await;
    let (mut local, _recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({"command": "npm run dev", "background": true, "pty": true}),
            ),
            text("the dev server runs in the background"),
        ],
    )
    .await;
    let mut client = open_socket_with(&running, &local.token, &[]).await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run the dev server", None).await);
    let approval = approval_for_run(&mut local.socket, run).await;
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;
    let (id, owner_key) = match next_salient_frame(&mut local.device).await {
        HostFrame::ProcessStart { id, owner_key, .. } => {
            (id, owner_key.expect("a background start names its owner"))
        }
        other => panic!("expected a background start, got {other:?}"),
    };
    reply_process(
        &mut local.device,
        id,
        &json!({
            "session": "bg-1",
            "stdout": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
            "stderr": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
            "exited": false,
            "exit_code": null,
            "signal": null,
            "pty": true,
            "written": 0,
            "note": null
        }),
    )
    .await;
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    let inspect = command(
        &mut client,
        Id::new(),
        CommandCall::BackgroundProcessInspect(neha::surface::BackgroundProcessInspect {
            computer: local.computer,
            session_id: "bg-1".to_owned(),
            view: neha::surface::BackgroundProcessView::Screen,
        }),
    );
    let (result, _) = tokio::join!(inspect, async {
        // The live sweep's calibration can ask this device for its processes
        // while the read is in flight. Answer that listing instead of treating
        // it as the read.
        match next_salient_frame_live_background(&mut local.device, local.bot, &owner_key).await {
            HostFrame::ProcessPeek {
                id,
                session,
                owner_key: read_owner,
                view,
                ..
            } => {
                assert_eq!(session, "bg-1");
                assert_eq!(read_owner, owner_key);
                assert_eq!(view, neha_computer::ProcessReadView::Screen);
                reply_process(
                    &mut local.device,
                    id,
                    &json!({
                        "session": "bg-1",
                        "stdout": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
                        "stderr": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
                        "exited": false,
                        "exit_code": null,
                        "signal": null,
                        "pty": true,
                        "screen": {
                            "columns": 80,
                            "rows": 24,
                            "cursor_row": 1,
                            "cursor_col": 0,
                            "content": "VITE ready",
                            "hash": 9
                        },
                        "written": 0,
                        "note": null
                    }),
                )
                .await;
            }
            other => panic!("expected a background read, got {other:?}"),
        }
    });
    assert_eq!(result["screen"]["content"], json!("VITE ready"));
    assert_eq!(result["pty"], json!(true));
    assert_eq!(result["can_stop"], json!(true));

    client.close(None).await.unwrap();
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A shared Bot keeps each User's background processes in their own
/// Conversation: another User's Run can neither list nor read them.
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_bot_keeps_each_users_background_process_private() {
    let (_dir, running, invite) = running().await;
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool(
                "process_start",
                json!({"command": "sleep 60", "background": true}),
            ),
            text("started it in the background"),
            tool("process_list", json!({})),
            tool(
                "process_read",
                json!({"session_id": "bg-1", "stdout_cursor": 0, "wait_ms": 0}),
            ),
            text("I could not read that terminal"),
        ],
    )
    .await;
    let admin_run = run_of(
        &submit(
            &mut local.socket,
            local.chat,
            "keep a process in the background",
            None,
        )
        .await,
    );
    let approval = approval_for_run(&mut local.socket, admin_run).await;
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;
    let (id, owner_key) = match next_salient_frame(&mut local.device).await {
        HostFrame::ProcessStart { id, owner_key, .. } => (
            id,
            owner_key.expect("a background start names its owner key"),
        ),
        other => panic!("expected a background start, got {other:?}"),
    };
    reply_process(
        &mut local.device,
        id,
        &process_reply("bg-1", 0, 0, "", false),
    )
    .await;
    let finished = wait_run(&mut local.socket, admin_run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");

    // The owner shares the Bot with a named Member. The Member gets a Chat of
    // their own with the same Bot, on the same Home Computer.
    let session = join(&running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: local.bot,
            access: neha::record::BotAccess::Named { users: vec![eve] },
        }),
    )
    .await;
    let mut member = open_socket(&running, session["token"].as_str().unwrap()).await;
    // A shared Group keeps the machine's owner able to answer the Member's
    // Local actions, while each User's background processes keep their own
    // ownership key.
    let group: Id = serde_json::from_value(
        command(
            &mut local.socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Work".to_owned(),
                description: None,
                users: vec![eve],
                bots: vec![local.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let chat = group;
    let member_run = run_of(
        &command(
            &mut member,
            Id::new(),
            CommandCall::MessageSend(neha::surface::MessageSend {
                chat,
                text: "read that terminal".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: vec![local.bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await,
    );

    // While the Member's Run works, every listing the Space sends names the
    // Member's own ownership key; the owner's calibration listing still sees
    // the live process so the sweep does not record a false end.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut saw_member_list = false;
    while tokio::time::Instant::now() < deadline {
        // The machine owner confirms each Local lifecycle call the Member's
        // Run asks; the request then reaches the daemon with the Member's key.
        let pending = command(
            &mut local.socket,
            Id::new(),
            CommandCall::ApprovalList { chat: Some(chat) },
        )
        .await;
        if let Some(card) = pending
            .as_array()
            .and_then(|cards| cards.iter().find(|card| card["acting"] == json!(eve)))
        {
            decide_approval(&mut local.socket, id_of(&card["approval"]), true, false).await;
        }
        let wait = deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .min(std::time::Duration::from_millis(50));
        if let Ok(frame) = tokio::time::timeout(wait, next_host_frame(&mut local.device)).await {
            match frame {
                HostFrame::ProcessList {
                    id,
                    owner_key: Some(listed_owner),
                    ..
                } => {
                    if listed_owner == owner_key {
                        reply_live_background_list(&mut local.device, id, local.bot, &owner_key)
                            .await;
                    } else {
                        assert_ne!(
                            listed_owner, owner_key,
                            "a Member's listing must not name the owner's key"
                        );
                        saw_member_list = true;
                        reply_empty_process_list(&mut local.device, id).await;
                    }
                }
                HostFrame::ProcessRead { session, .. } => {
                    panic!("a Member's Run reached the owner's session: {session}")
                }
                HostFrame::ProcessStop { session, .. } => {
                    panic!("a Member's Run stopped the owner's session: {session}")
                }
                HostFrame::ProcessList {
                    id,
                    owner_key: None,
                    ..
                } => reply_empty_process_list(&mut local.device, id).await,
                HostFrame::ProcessStopRun { .. } => {}
                _ => {}
            }
        }
        let shown = read_messages(
            &mut member,
            Id::new(),
            CommandCall::ConversationRead {
                conversation: chat,
                from: None,
                thread: None,
                before_seq: None,
                limit: None,
                roots_only: false,
                message: None,
            },
        )
        .await;
        if shown.as_array().is_some_and(|messages| {
            messages
                .iter()
                .any(|message| message["text"] == json!("I could not read that terminal"))
        }) {
            break;
        }
    }
    assert!(
        saw_member_list,
        "the Member's process_list reached the Space"
    );
    let requests = recorded.lock().unwrap().clone();
    assert!(
        requests.len() >= 5,
        "the Member's Run reached the model: {} request(s)",
        requests.len()
    );
    let member_requests = serde_json::to_string(&requests[2..]).unwrap();
    assert!(
        member_requests.contains("cannot reach it"),
        "the Space refused the cross-user read: {member_requests}"
    );
    assert!(
        !requests[2..].iter().any(|request| {
            serde_json::to_string(request)
                .unwrap()
                .contains("\\\"session\\\":\\\"bg-1\\\"")
                && !serde_json::to_string(request)
                    .unwrap()
                    .contains("cannot reach it")
        }),
        "the Member's listing must not include the owner's session"
    );

    let member_finished = wait_run(&mut member, member_run).await;
    assert_eq!(member_finished["status"], "succeeded", "{member_finished}");
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    member.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_departing_members_rules_leave_with_the_user_and_their_local_computer() {
    let (_dir, running, invite) = running().await;
    let (mut owner_socket, owner_token) = admin(&running, &invite).await;
    let owner = neha_space::test_support::server::authenticated(&running, &owner_token)
        .await
        .account;
    // Ensure the Owner's Primary Bot exists so a surviving Bot can hold rules.
    command(&mut owner_socket, Id::new(), CommandCall::BotList).await;
    let owner_bot = {
        let state = running.test_fields().state.read().unwrap();
        state
            .bots
            .values()
            .find(|bot| bot.owner == owner.id)
            .expect("the Owner's Primary Bot")
            .id
    };
    owner_socket.close(None).await.unwrap();

    let session = join(&running, &invite, "Eve", "correct horse battery").await;
    let token = session["token"].as_str().unwrap().to_owned();
    let member = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account;
    let local_computer = Id::new();
    let (rule_by_member, rule_computer, rule_app, other_rule) =
        (Id::new(), Id::new(), Id::new(), Id::new());
    running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "member-leave-rules".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(member.id),
                    json!({
                        "computer": local_computer,
                        "owner": member.id,
                        "kind": "local",
                        "workspace": "/tmp/eve",
                        "name": "Eve's Mac",
                    }),
                ),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(member.id),
                    json!({
                        "rule": rule_by_member,
                        "bot": owner_bot,
                        "user": member.id,
                        "effect": "allow",
                        "tool": "shell",
                    }),
                )
                .acting(member.id),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(owner.id),
                    json!({
                        "rule": rule_computer,
                        "bot": owner_bot,
                        "user": owner.id,
                        "effect": "allow",
                        "tool": "shell",
                        "computer": local_computer,
                    }),
                )
                .acting(owner.id),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(owner.id),
                    json!({
                        "rule": rule_app,
                        "bot": owner_bot,
                        "user": owner.id,
                        "effect": "allow",
                        "tool": "computer_click",
                        "app_computer": local_computer,
                    }),
                )
                .acting(owner.id),
                EventDraft::new(
                    EventKind::RuleAdded,
                    Author::User(owner.id),
                    json!({
                        "rule": other_rule,
                        "bot": owner_bot,
                        "user": owner.id,
                        "effect": "allow",
                        "tool": "shell",
                    }),
                )
                .acting(owner.id),
            ],
        ))
        .await
        .unwrap();

    neha_space::test_support::server::remove_account(&running, &member, 1)
        .await
        .unwrap();

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let removed: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::RuleRemoved)
        .collect();
    let removed_rules: Vec<Id> = removed
        .iter()
        .map(|event| serde_json::from_value(event.data["rule"].clone()).unwrap())
        .collect();
    assert_eq!(
        removed_rules,
        [rule_by_member, rule_computer, rule_app],
        "the Member's rule and both rules naming their Local Computer leave"
    );
    let user_removed = events
        .iter()
        .position(|event| event.kind == EventKind::UserRemoved)
        .expect("the departure records UserRemoved");
    for index in events
        .iter()
        .enumerate()
        .filter(|(_, event)| event.kind == EventKind::RuleRemoved)
        .map(|(index, _)| index)
    {
        assert!(
            index < user_removed,
            "every RuleRemoved precedes the UserRemoved that drops the rules' roster entries"
        );
    }
    for event in removed {
        assert_eq!(event.data["user"], json!(member.id));
        assert_eq!(event.acting, Some(member.id));
        assert!(matches!(event.author, Author::User(user) if user == member.id));
        assert_eq!(event.data["bot"], json!(owner_bot));
    }
    let state = running.test_fields().state.read().unwrap();
    assert_eq!(
        state.rules.iter().map(|rule| rule.rule).collect::<Vec<_>>(),
        [other_rule],
        "the rule on the surviving Bot that names no departing resource stays"
    );
    assert!(
        !state.computers.contains_key(&local_computer),
        "the departing Member's Local Computer leaves the roster with them"
    );
}

/// Freezing an Account withdraws its live Local Computer channel at once; the
/// paired machine's credential stays, so an unfrozen Account reconnects it.
#[tokio::test(flavor = "multi_thread")]
async fn freezing_an_account_closes_its_local_computer_channel() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let Message::Text(welcome) = device.next().await.unwrap().unwrap() else {
        panic!("the channel begins with its Welcome frame");
    };
    assert!(matches!(
        serde_json::from_str::<HostFrame>(&welcome).unwrap(),
        HostFrame::Welcome { .. }
    ));

    let server = neha_space::test_support::server::server_for_test(&running);
    let owner = server.state.read().unwrap().computers[&computer].owner;
    let subject = server
        .identity
        .delegated_subject(owner)
        .await
        .unwrap()
        .expect("the paired machine has a delegated owner");
    assert!(server.freeze_delegated_account(&subject).await.unwrap());

    assert!(
        closed(&mut device).await,
        "the frozen Account's Computer channel closes without waiting for a frame"
    );
    assert!(running.test_fields().links.link(computer).is_none());
    assert_eq!(
        server
            .identity
            .authenticate_computer(&machine)
            .await
            .unwrap(),
        Some(computer),
        "freezing withdraws the live channel, not the paired credential"
    );
    running.shutdown().await;
}

/// An on-demand liveness probe (triggered when an in-flight request times out)
/// sends an immediate Ping and reaps a silent half-open channel after its
/// short probe deadline instead of waiting for the full idle window.
#[tokio::test(flavor = "multi_thread")]
async fn a_liveness_probe_pings_and_closes_a_silent_computer_channel() {
    let (_dir, running, invite) = running().await;
    running.test_fields().links.use_fast_timeouts_for_test();
    let (mut socket, _token) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;
    let Message::Text(welcome) = device.next().await.unwrap().unwrap() else {
        panic!("the channel begins with its Welcome frame");
    };
    assert!(matches!(
        serde_json::from_str::<HostFrame>(&welcome).unwrap(),
        HostFrame::Welcome { .. }
    ));

    let link = running
        .test_fields()
        .links
        .link(computer)
        .expect("the Computer channel is registered");
    link.request_liveness_probe();
    let ping = tokio::time::timeout(Duration::from_secs(2), device.next())
        .await
        .expect("the liveness probe sends an immediate Ping")
        .expect("the channel stays open long enough to deliver Ping")
        .expect("a valid WebSocket frame");
    let Message::Text(ping_text) = ping else {
        panic!("expected a text Ping frame, got {ping:?}");
    };
    assert_eq!(
        serde_json::from_str::<HostFrame>(ping_text.as_str()).unwrap(),
        HostFrame::Ping,
        "expected Ping from liveness probe"
    );
    // Withhold Pong: the probe deadline (250ms under fast timeouts) must close
    // the silent channel promptly.
    assert!(
        tokio::time::timeout(Duration::from_secs(2), closed(&mut device))
            .await
            .expect("the silent channel closes after the probe deadline"),
        "the silent channel must close after missing its liveness probe"
    );
    wait_offline(&mut socket, computer).await;
    socket.close(None).await.unwrap();
    running.shutdown().await;
}
