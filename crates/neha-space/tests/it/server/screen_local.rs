//! Remote control of an owner's Local Computer.

use super::*;

/// Connects a Local daemon with the screen capabilities a test names.
async fn local_daemon(
    running: &Running,
    token: &str,
    computer: Id,
    control: bool,
    apps: bool,
) -> Socket {
    let mut device = raw_computer(running, token).await;
    let hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": true,
        "supports_screen": true,
        "supports_local_viewing": true,
        "supports_local_control": control,
        "supports_app_control": apps,
        "permissions": if apps {
            json!([{"kind": "accessibility", "state": "granted"}])
        } else {
            json!([])
        },
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    device
}

/// Creates a Bot on one paired Local Computer.
async fn local_bot(socket: &mut Socket, computer: Id, name: &str) -> (Id, Id) {
    let created = command(socket, Id::new(), add_bot(name, Some(computer))).await;
    (
        serde_json::from_value(created["bot"]["id"].clone()).unwrap(),
        serde_json::from_value(created["chat"]["id"].clone()).unwrap(),
    )
}

// The owner can take a control-capable Local screen, send input, and give it
// back. Another account cannot open the screen or release the owner's control.
#[tokio::test]
async fn an_owner_claims_and_releases_a_control_capable_local_screen() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, _chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, true, false).await;
    wait_online(&mut socket, computer).await;

    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["computer"]["supports_local_control"], true);

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, served_bot) = next_screen_open(&mut device).await;
    assert_eq!(served_bot, bot.to_string());
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            bot: held_bot,
            controlled,
            held: lease,
            ..
        } => {
            assert_eq!(held, session);
            assert_eq!(held_bot, bot.to_string());
            assert!(controlled);
            assert!(lease);
        }
        other => panic!("expected the Local control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    for (event, expected) in [
        (
            json!({"kind": "pointer", "x": 100, "y": 50}),
            ControlEvent::Pointer { x: 100, y: 50 },
        ),
        (
            json!({"kind": "key", "keysym": 65505, "pressed": true}),
            ControlEvent::Key {
                keysym: 65505,
                pressed: true,
            },
        ),
        (
            json!({"kind": "button", "button": 1, "pressed": true}),
            ControlEvent::Button {
                button: 1,
                pressed: true,
            },
        ),
    ] {
        send_viewer(&mut viewer, json!({"type": "input", "event": event})).await;
        match next_control(&mut device).await {
            HostFrame::Control {
                session: sent,
                bot: sent_bot,
                event: seen,
            } => {
                assert_eq!(sent, session);
                assert_eq!(sent_bot, bot.to_string());
                assert_eq!(seen, expected);
            }
            other => panic!("expected the owner's input, got {other:?}"),
        }
    }

    release(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: freed,
            controlled,
            held: lease,
            ..
        } => {
            assert_eq!(freed, session);
            assert!(!controlled);
            assert!(!lease);
        }
        other => panic!("expected the Local release, got {other:?}"),
    }
    expect_control_state(&mut viewer, false).await;
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes.len(), 2, "the claim and release are recorded");
    assert_eq!(changes[0]["action"], "claimed");
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(changes[1]["controller"], changes[0]["controller"]);

    // A different account gets no screen to claim, even though the daemon is
    // online and advertises control.
    let member = add_joined_account(&running, "Grace").await;
    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {member}").parse().unwrap());
    assert!(
        matches!(
            tokio_tungstenite::connect_async(request).await,
            Err(tokio_tungstenite::tungstenite::Error::Http(reply))
                if reply.status() == 404
        ),
        "only the Local Computer's owner can open its screen"
    );
    let mut member_socket = open_socket(&running, &member).await;
    let refused = try_command(
        &mut member_socket,
        Id::new(),
        CommandCall::ControlRelease { bot },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::NotFound, _))),
        "another account cannot release the owner's control: {refused:?}"
    );

    viewer.close(None).await.ok();
    member_socket.close(None).await.unwrap();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// One Local Computer has one physical keyboard and mouse. While the owner
// controls it through Bot A, Bot B's app action stands aside before it reaches
// the daemon; releasing A lets B ask for its ordinary consent and run.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_control_pauses_other_bots_on_the_same_computer_until_release() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("app_windows", json!({})),
        tool("app_windows", json!({})),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot_a, _chat_a) = local_bot(&mut socket, computer, "Alpha").await;
    let (bot_b, chat_b) = local_bot(&mut socket, computer, "Beta").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;

    let mut viewer = open_viewer(&running, bot_a, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected Alpha's control, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // Bot B may watch the same physical display, but it cannot take the
    // keyboard and mouse out from under Bot A's controller.
    let mut competing = open_viewer(&running, bot_b, &owner).await;
    let (competing_session, _) = next_screen_open(&mut device).await;
    claim(&mut competing).await;
    let refused = next_viewer_text(&mut competing).await;
    assert_eq!(refused["code"], "taken");
    competing.close(None).await.unwrap();
    assert!(matches!(
        next_host_frame(&mut device).await,
        HostFrame::ScreenClose { session } if session == competing_session
    ));

    let run = run_of(&submit(&mut socket, chat_b, "list the windows", None).await);
    let waiting = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control", "{waiting}");
    assert!(
        started_actions(&running, run).await.is_empty(),
        "Beta's app action never reaches the daemon while Alpha holds the Local screen"
    );

    release(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled,
            held: lease,
            ..
        } => {
            assert!(!controlled);
            assert!(!lease);
        }
        other => panic!("expected Alpha's release, got {other:?}"),
    }
    expect_control_state(&mut viewer, false).await;

    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "first_app_control");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
    let (id, named, action) = match next_host_frame(&mut device).await {
        HostFrame::Action {
            id, bot, action, ..
        } => (id, bot, action),
        other => panic!("expected Beta's resumed app action, got {other:?}"),
    };
    assert_eq!(named, bot_b.to_string());
    assert!(matches!(
        action,
        WireAction::Screen {
            command: neha_computer::screen_driver::ScreenCommand::AppWindows
        }
    ));
    reply_action(&mut device, id, ActionStatus::Succeeded, "one window").await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

// The hold belongs to one physical Computer, not to the Space. A Bot on a
// second Local Computer keeps working while the first is controlled.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_control_does_not_pause_a_bot_on_another_computer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("app_windows", json!({})), text("done")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (first, first_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(101)).await;
    let (second, second_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(102)).await;
    let (bot_a, _chat_a) = local_bot(&mut socket, first, "Alpha").await;
    let (bot_b, chat_b) = local_bot(&mut socket, second, "Beta").await;
    let mut first_device = local_daemon(&running, &first_machine, first, true, true).await;
    let mut second_device = local_daemon(&running, &second_machine, second, true, true).await;
    wait_online(&mut socket, first).await;
    wait_online(&mut socket, second).await;

    let mut viewer = open_viewer(&running, bot_a, &owner).await;
    next_screen_open(&mut first_device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut first_device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected Alpha's control, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    let run = run_of(&submit(&mut socket, chat_b, "list the windows", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "first_app_control",
        "the second Computer asks for its own consent instead of waiting on the first"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
    let (id, named, action) = match next_host_frame(&mut second_device).await {
        HostFrame::Action {
            id, bot, action, ..
        } => (id, bot, action),
        other => panic!("expected Beta's action on the second Computer, got {other:?}"),
    };
    assert_eq!(named, bot_b.to_string());
    assert!(matches!(
        action,
        WireAction::Screen {
            command: neha_computer::screen_driver::ScreenCommand::AppWindows
        }
    ));
    reply_action(
        &mut second_device,
        id,
        ActionStatus::Succeeded,
        "one window",
    )
    .await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    viewer.close(None).await.ok();
    first_device.close(None).await.ok();
    second_device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

// A control-capable Local daemon opens the takeover tool to its owner in a
// private Chat. Accepting the Card and claiming the screen binds the request;
// I'm done releases the screen and resumes the run with the accepted instruction.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_capable_local_owner_chat_offers_and_completes_takeover() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "request_takeover",
            json!({"reason": "Sign in to the bank, then tell me."}),
        ),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, true, false).await;
    wait_online(&mut socket, computer).await;

    let run = run_of(&submit(&mut socket, chat, "sign in", None).await);
    wait_status(&mut socket, run, "waiting").await;
    {
        let requests = recorded.lock().unwrap();
        assert!(
            tool_names(&requests[0])
                .iter()
                .any(|name| name == "request_takeover"),
            "the owner's Local Chat offers the takeover tool: {:?}",
            tool_names(&requests[0])
        );
    }
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["waiting"]["reason"], "takeover");
    let request: Id = serde_json::from_value(shown["waiting"]["request"].clone()).unwrap();
    let answered = command(
        &mut socket,
        Id::new(),
        CommandCall::TakeoverDecide {
            run,
            request,
            take_control: true,
        },
    )
    .await;
    assert_eq!(answered["status"], "taking_control");

    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the Local takeover claim, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["waiting"]["reason"], "control");
    assert_eq!(shown["waiting"]["answer"], "take_control");

    release(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the Local takeover release, got {other:?}"),
    }
    expect_control_state(&mut viewer, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].data["reason"], "takeover_accepted");

    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

// An older Local daemon can still be watched, but without the control opt-in
// the Space does not offer the takeover tool to its Model.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_daemon_without_control_does_not_offer_takeover() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![text("done")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, false, false).await;
    wait_online(&mut socket, computer).await;

    let run = run_of(&submit(&mut socket, chat, "hello", None).await);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    {
        let requests = recorded.lock().unwrap();
        assert!(
            !tool_names(&requests[0])
                .iter()
                .any(|name| name == "request_takeover"),
            "a read-only Local daemon offers no takeover tool: {:?}",
            tool_names(&requests[0])
        );
    }
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_ne!(shown["computer"]["supports_local_control"], true);

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

// Losing the permission that made Local input safe ends an existing claim at
// once. The viewer stays connected for watching, but its next claim is
// read-only and the Bot run that stood aside resumes.
#[tokio::test(flavor = "multi_thread")]
async fn revoking_accessibility_releases_local_control_but_keeps_the_watch() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("app_windows", json!({})), text("done")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = raw_computer(&running, &machine).await;
    let hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": true,
        "supports_screen": true,
        "supports_local_viewing": true,
        "supports_local_control": true,
        "supports_app_control": true,
        "permissions": [
            {"kind": "accessibility", "state": "granted"},
            {"kind": "screen_recording", "state": "granted"},
        ],
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    wait_online(&mut socket, computer).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the granted Local control, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    let run = run_of(&submit(&mut socket, chat, "list the windows", None).await);
    let waiting = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control", "{waiting}");

    send_device(
        &mut device,
        DeviceFrame::Permissions {
            permissions: vec![
                neha_computer::channel::PlatformPermission {
                    kind: "accessibility".to_owned(),
                    state: "denied".to_owned(),
                },
                neha_computer::channel::PlatformPermission {
                    kind: "screen_recording".to_owned(),
                    state: "granted".to_owned(),
                },
            ],
        },
    )
    .await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: freed,
            controlled,
            held: lease,
            ..
        } => {
            assert_eq!(freed, session);
            assert!(!controlled, "the revoked permission ends control");
            assert!(!lease, "the revoked permission leaves no hold behind");
        }
        other => panic!("expected the permission revocation's release, got {other:?}"),
    }
    expect_control_state(&mut viewer, false).await;
    for _ in 0..100 {
        if run_events(&running, run, EventKind::RunResumed).await.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        run_events(&running, run, EventKind::RunResumed).await.len(),
        1,
        "the run that stood aside resumes when control is revoked"
    );

    // The same connection can still watch, but it cannot take control again.
    claim(&mut viewer).await;
    assert_eq!(next_viewer_text(&mut viewer).await["code"], "read_only");
    let mut watcher = open_viewer(&running, bot, &owner).await;
    let (watched_session, _) = next_screen_open(&mut device).await;
    watcher.close(None).await.unwrap();
    assert!(matches!(
        next_host_frame(&mut device).await,
        HostFrame::ScreenClose { session: closed } if closed == watched_session
    ));
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_ne!(shown["computer"]["supports_local_control"], true);

    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
