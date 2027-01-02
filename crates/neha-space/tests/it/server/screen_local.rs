//! Remote control of an owner's Local Computer.

use super::*;
use neha::computer::ScreenCommand;
use neha::record::ApprovalMode;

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

/// Connects a Local daemon that declared none of the unified control input
/// capabilities, so the viewer must take the conservative fallback path.
async fn capabilityless_local_daemon(
    running: &Running,
    token: &str,
    computer: Id,
    control: bool,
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
        "permissions": [],
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    device
}

async fn enable_local_app_control(socket: &mut Socket) {
    command(
        socket,
        Id::new(),
        CommandCall::LabsSet(neha::surface::LabsSet {
            key: "local_app_control".to_owned(),
            enabled: Some(true),
        }),
    )
    .await;
}

/// Creates a Bot on one paired Local Computer and opts its owner into the
/// `local_app_control` experimental feature so app-control tests exercise the
/// live tool path.
async fn local_bot(socket: &mut Socket, computer: Id, name: &str) -> (Id, Id) {
    enable_local_app_control(socket).await;
    let created = command(socket, Id::new(), add_bot(name, Some(computer))).await;
    (
        serde_json::from_value(created["bot"]["id"].clone()).unwrap(),
        serde_json::from_value(created["chat"]["id"].clone()).unwrap(),
    )
}

/// Seeds the live handles an app tool call resolves through the Space's
/// per-application consent boundary.
fn seed_local_app_target(
    running: &Running,
    computer: Id,
    bot: Id,
    app_name: &str,
    bundle_id: &str,
) {
    running.test_fields().links.record_app_windows(
        computer,
        bot,
        &json!([{
            "app": "app-1",
            "window_id": "w1",
            "title": "Inbox",
            "app_name": app_name,
            "bundle_id": bundle_id,
            "canonical_app_id": bundle_id.to_lowercase(),
        }])
        .to_string(),
    );
    running.test_fields().links.record_app_observe(
        computer,
        bot,
        &format!(
            "app: app-1 ({app_name})  window: w1  snapshot: obs-1\n- @obs-1:e1 AXButton \"OK\""
        ),
    );
}

/// Pre-authorizes one application for tests whose subject is another app
/// boundary, such as screen control or a mid-batch Computer Grant revocation.
fn grant_local_app(
    running: &Running,
    computer: Id,
    app_name: &str,
    bundle_id: &str,
    allow_foreground: bool,
) {
    running
        .test_fields()
        .state
        .write()
        .unwrap()
        .computers
        .get_mut(&computer)
        .unwrap()
        .app_grants
        .push(neha_record::state::ComputerAppGrantView {
            app_id: bundle_id.to_lowercase(),
            app_name: app_name.to_owned(),
            allow_foreground,
            granted_at: neha::time::Timestamp::UNIX_EPOCH,
        });
}

// A viewer learns once what its daemon can receive: text input, the horizontal
// wheel axis, Vault fill (only when controllable and accepting text), and the
// platform it runs on.
#[tokio::test]
async fn a_viewer_learns_what_its_daemons_channel_can_receive() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, _chat) = local_bot(&mut socket, computer, "Scout").await;

    let cases = [
        (
            "read-only local screen with text reports no vault fill",
            json!({
                "type": "hello",
                "version": CHANNEL_VERSION,
                "computer": computer,
                "workspace": MACHINE_WORKSPACE,
                "sandbox": true,
                "supports_screen": true,
                "supports_local_viewing": true,
                "supports_local_control": false,
                "supports_text_input": true,
                "supports_horizontal_wheel": true,
                "os": "linux",
                "permissions": [],
            }),
            json!({
                "type": "capabilities",
                "text": true,
                "wheel_x": true,
                "vault_fill": false,
                "os": "linux",
            }),
        ),
        (
            "controllable local screen with text reports vault fill",
            json!({
                "type": "hello",
                "version": CHANNEL_VERSION,
                "computer": computer,
                "workspace": MACHINE_WORKSPACE,
                "sandbox": true,
                "supports_screen": true,
                "supports_local_viewing": true,
                "supports_local_control": true,
                "supports_text_input": true,
                "supports_horizontal_wheel": true,
                "os": "linux",
                "permissions": [],
            }),
            json!({
                "type": "capabilities",
                "text": true,
                "wheel_x": true,
                "vault_fill": true,
                "os": "linux",
            }),
        ),
        (
            "daemon without control capabilities reports none",
            json!({
                "type": "hello",
                "version": CHANNEL_VERSION,
                "computer": computer,
                "workspace": MACHINE_WORKSPACE,
                "sandbox": true,
                "supports_screen": true,
                "supports_local_viewing": true,
                "supports_local_control": true,
                "permissions": [],
            }),
            json!({
                "type": "capabilities",
                "text": false,
                "wheel_x": false,
                "vault_fill": false,
            }),
        ),
    ];

    for (case, hello, expected) in cases {
        let mut device = raw_computer(&running, &machine).await;
        device
            .send(Message::Text(hello.to_string().into()))
            .await
            .unwrap();
        wait_online(&mut socket, computer).await;

        let mut viewer = open_viewer(&running, bot, &owner).await;
        next_screen_open(&mut device).await;
        assert_eq!(
            next_viewer_capabilities(&mut viewer).await,
            expected,
            "{case}"
        );

        viewer.close(None).await.ok();
        device.close(None).await.ok();
        wait_offline(&mut socket, computer).await;
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// A daemon that declared no text or horizontal wheel support cannot take a
// text event or the horizontal wheel axis: printable text falls back to key
// presses behind the waiting pointer move, unsupported characters are refused
// without ending the watch, and the wheel is bounded with no horizontal field
// sent.
#[tokio::test]
async fn control_input_falls_back_without_declared_text_and_wheel() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, _chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = capabilityless_local_daemon(&running, &machine, computer, true).await;
    wait_online(&mut socket, computer).await;
    neha_space::test_support::server::set_pointer_interval(&running, Duration::from_millis(300));

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // One pointer move goes at once; the second waits for the throttle. The
    // text submission flushes that waiting move before its first key.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 10, "y": 20}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control { event, .. } => {
            assert_eq!(event, ControlEvent::Pointer { x: 10, y: 20 });
        }
        other => panic!("expected the first pointer, got {other:?}"),
    }
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 30, "y": 40}}),
    )
    .await;
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "text", "text": "a\n\t"}}),
    )
    .await;
    for expected in [
        ControlEvent::Pointer { x: 30, y: 40 },
        ControlEvent::Key {
            keysym: 97,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 97,
            pressed: false,
        },
        ControlEvent::Key {
            keysym: 0xff0d,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0xff0d,
            pressed: false,
        },
        ControlEvent::Key {
            keysym: 0xff09,
            pressed: true,
        },
        ControlEvent::Key {
            keysym: 0xff09,
            pressed: false,
        },
    ] {
        match next_control(&mut device).await {
            HostFrame::Control {
                session: sent,
                event,
                ..
            } => {
                assert_eq!(sent, session);
                assert_eq!(event, expected);
            }
            other => panic!("expected the fallback key sequence, got {other:?}"),
        }
    }

    // A character the old daemon cannot type refuses the whole text, forwards
    // no key presses, and leaves the screen and its control in place.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "text", "text": "café"}}),
    )
    .await;
    let refused = next_viewer_text(&mut viewer).await;
    assert_eq!(refused["code"], "text_unsupported");
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "button", "button": 1, "pressed": true}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control { event, .. } => {
            assert_eq!(
                event,
                ControlEvent::Button {
                    button: 1,
                    pressed: true,
                }
            );
        }
        other => panic!("expected the button after the refused text, got {other:?}"),
    }

    // The wheel is bounded and the old daemon receives no horizontal field.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "wheel", "delta": 20, "dx": 5}}),
    )
    .await;
    let raw = next_raw_host_frame(&mut device).await;
    assert_eq!(raw["type"], "control");
    assert_eq!(raw["session"], json!(session));
    assert_eq!(raw["event"]["kind"], "wheel");
    assert_eq!(raw["event"]["delta"], 10);
    assert!(
        raw["event"].get("dx").is_none(),
        "a daemon without horizontal wheel support must never receive the field: {raw}"
    );

    // A horizontal-only scroll has nothing the old daemon can take, so it is
    // not forwarded at all.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "wheel", "delta": 0, "dx": 5}}),
    )
    .await;
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "button", "button": 3, "pressed": false}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control { event, .. } => {
            assert_eq!(
                event,
                ControlEvent::Button {
                    button: 3,
                    pressed: false,
                }
            );
        }
        other => panic!("expected the button marker, got {other:?}"),
    }

    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// A Vault fill needs the daemon's text event. A daemon that declared no text
// support refuses it without unsealing anything or ending the watch, and the
// screen keeps its control.
#[tokio::test]
async fn a_daemon_without_text_capability_refuses_a_vault_fill_as_unsupported() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, _chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = capabilityless_local_daemon(&running, &machine, computer, true).await;
    wait_online(&mut socket, computer).await;

    let password = "Old-Daemon-Pass-123!";
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSet(VaultSet {
            kind: VaultKind::Secret,
            name: "bank".to_owned(),
            label: "Bank".to_owned(),
            hint: "Bank sign-in".to_owned(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Login),
            schema: None,
            values: Some(std::collections::BTreeMap::from([
                ("url".to_owned(), json!("https://bank.example.test")),
                ("username".to_owned(), json!("ada@example.test")),
            ])),
            secrets: Some(std::collections::BTreeMap::from([(
                "password".to_owned(),
                password.to_owned().into(),
            )])),
            bots: Some(VaultBots::Chosen(Vec::new())),
        }),
    )
    .await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    send_viewer(
        &mut viewer,
        json!({"type": "vault_fill", "entry": "bank", "field": "password"}),
    )
    .await;
    let refused = next_viewer_text(&mut viewer).await;
    assert_eq!(
        refused["code"],
        json!("text_unsupported"),
        "the old daemon cannot take a text event: {refused}"
    );
    assert!(
        !refused.to_string().contains(password),
        "the refusal never carries the value: {refused}"
    );

    // The watch still holds control: the viewer's next input reaches the
    // Computer.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "button", "button": 1, "pressed": true}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            session: sent,
            event,
            ..
        } => {
            assert_eq!(sent, session);
            assert_eq!(
                event,
                ControlEvent::Button {
                    button: 1,
                    pressed: true,
                }
            );
        }
        other => panic!("expected the button after the refused fill, got {other:?}"),
    }

    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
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

    // Bot B may watch the same physical display. It has not claimed it, so
    // Alpha's control still pauses Beta's app action.
    let mut watching = open_viewer(&running, bot_b, &owner).await;
    let (watched_session, _) = next_screen_open(&mut device).await;
    watching.close(None).await.unwrap();
    assert!(matches!(
        next_host_frame(&mut device).await,
        HostFrame::ScreenClose { session } if session == watched_session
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
    assert_eq!(approval["reason"], "first_use_local");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
    let (id, named, action) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::ScreenClose { .. } => {}
            HostFrame::Action {
                id, bot, action, ..
            } => break (id, bot, action),
            other => panic!("expected Beta's resumed app action, got {other:?}"),
        }
    };
    assert_eq!(named, bot_b.to_string());
    assert!(matches!(
        action,
        WireAction::Screen {
            command: neha::computer::ScreenCommand::AppWindows { .. }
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

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_local_screen_moves_control_between_the_same_accounts_bots() {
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
    let (bot_a, chat_a) = local_bot(&mut socket, computer, "Alpha").await;
    let (bot_b, _chat_b) = local_bot(&mut socket, computer, "Beta").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;

    let mut first = open_viewer(&running, bot_a, &owner).await;
    let (first_session, _) = next_screen_open(&mut device).await;
    claim(&mut first).await;
    let claim_generation = match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled,
            generation,
            ..
        } => {
            assert!(controlled);
            generation
        }
        other => panic!("expected Alpha's control, got {other:?}"),
    };
    expect_control_state(&mut first, true).await;

    // Alpha's app action stands aside while Alpha's screen is controlled, so
    // moving control away has a waiting Run to resume.
    let run = run_of(&submit(&mut socket, chat_a, "list the windows", None).await);
    let waiting = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control", "{waiting}");

    // The same account claims Beta's screen on the same physical Computer:
    // Alpha's control ends in the record first, then Beta's claim is
    // recorded. The Computer hears Beta's hold before Alpha's release so its
    // machine lease never has a gap another Space could claim.
    let mut second = open_viewer(&running, bot_b, &owner).await;
    let (second_session, _) = next_screen_open(&mut device).await;
    claim(&mut second).await;
    let target_generation = match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            controlled,
            held: lease,
            generation,
            ..
        } => {
            assert_eq!(held, second_session);
            assert!(controlled, "Beta's screen is controlled");
            assert!(lease, "Beta's screen is held for the same account");
            assert!(generation > claim_generation);
            generation
        }
        other => panic!("expected Beta's control before Alpha's release, got {other:?}"),
    };
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: freed,
            controlled,
            held: lease,
            generation,
            ..
        } => {
            assert_eq!(freed, first_session);
            assert!(!controlled, "moving Bot ends the old screen's control");
            assert!(!lease, "moving Bot ends the old screen's hold");
            assert_eq!(
                generation, target_generation,
                "the deferred release states the screen's current generation"
            );
        }
        other => panic!("expected Alpha's deferred release, got {other:?}"),
    }
    expect_control_state(&mut first, false).await;
    expect_control_state(&mut second, true).await;

    let changes = await_screen_control_events(&running, 3).await;
    assert_eq!(
        changes.len(),
        3,
        "the old screen's end and the new screen's claim are recorded: {changes:?}"
    );
    assert_eq!(changes[0]["action"], "claimed");
    assert_eq!(changes[0]["bot"], json!(bot_a));
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(changes[1]["bot"], json!(bot_a));
    assert_eq!(changes[1]["session"], json!(first_session));
    assert_eq!(changes[2]["action"], "claimed");
    assert_eq!(changes[2]["bot"], json!(bot_b));
    assert_eq!(changes[2]["session"], json!(second_session));

    for _ in 0..100 {
        if run_events(&running, run, EventKind::RunResumed).await.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(
        resumed.len(),
        1,
        "the Bot whose control ended resumes its waiting Run"
    );

    // Only Beta's viewer routes input now.
    send_viewer(
        &mut first,
        json!({"type": "input", "event": {"kind": "pointer", "x": 1, "y": 2}}),
    )
    .await;
    send_viewer(
        &mut second,
        json!({"type": "input", "event": {"kind": "pointer", "x": 3, "y": 4}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            session: sent,
            event,
            ..
        } => {
            assert_eq!(sent, second_session);
            assert_eq!(event, ControlEvent::Pointer { x: 3, y: 4 });
        }
        other => panic!("expected Beta's pointer, got {other:?}"),
    }

    first.close(None).await.ok();
    second.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

// A migration records the old Bot's release before the target claim. When the
// record refuses the target claim, the old release is still live and recorded:
// the Computer hears it end, the old viewer learns it lost control, the old
// Bot's Run resumes, the new viewer is told the claim was not recorded, and a
// retry claims the screen cleanly.
#[tokio::test(flavor = "multi_thread")]
async fn a_migration_whose_target_claim_is_not_recorded_still_ends_the_computer_control() {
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
    let (bot_a, chat_a) = local_bot(&mut socket, computer, "Alpha").await;
    let (bot_b, _chat_b) = local_bot(&mut socket, computer, "Beta").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;

    let mut first = open_viewer(&running, bot_a, &owner).await;
    let (first_session, _) = next_screen_open(&mut device).await;
    claim(&mut first).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected Alpha's control, got {other:?}"),
    }
    expect_control_state(&mut first, true).await;

    let run = run_of(&submit(&mut socket, chat_a, "list the windows", None).await);
    let waiting = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control", "{waiting}");

    let mut second = open_viewer(&running, bot_b, &owner).await;
    let (second_session, _) = next_screen_open(&mut device).await;
    // Only the target claim's append fails; the old Bot's release records.
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test(format!("screen.control:{second_session}:claimed"));
    claim(&mut second).await;
    let refused = next_viewer_text(&mut second).await;
    assert_eq!(
        refused["error"], "the screen's control could not be recorded",
        "the failed target claim acknowledges nothing: {refused:?}"
    );
    expect_control_state(&mut first, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: freed,
            controlled,
            held: lease,
            ..
        } => {
            assert_eq!(freed, first_session);
            assert!(!controlled);
            assert!(!lease, "the already-recorded release still ends the hold");
        }
        other => panic!("expected Alpha's release after the failed claim, got {other:?}"),
    }
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(
        changes.len(),
        2,
        "the old release is recorded and the failed claim is not: {changes:?}"
    );
    assert_eq!(changes[0]["action"], "claimed");
    assert_eq!(changes[0]["bot"], json!(bot_a));
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(changes[1]["bot"], json!(bot_a));
    assert_eq!(changes[1]["session"], json!(first_session));
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot_a)
            .is_none(),
        "Alpha's live control ended with its recorded release"
    );
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot_b)
            .is_none(),
        "the failed target claim holds nothing"
    );
    assert!(!running.test_fields().screens.controls(&second_session));
    for _ in 0..100 {
        if run_events(&running, run, EventKind::RunResumed).await.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        run_events(&running, run, EventKind::RunResumed).await.len(),
        1,
        "Alpha's waiting Run resumes even when the target claim fails"
    );

    // The retry records the target claim and tells the Computer.
    claim(&mut second).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            controlled,
            held: lease,
            ..
        } => {
            assert_eq!(held, second_session);
            assert!(controlled);
            assert!(lease);
        }
        other => panic!("expected Beta's control on retry, got {other:?}"),
    }
    expect_control_state(&mut second, true).await;
    let changes = await_screen_control_events(&running, 3).await;
    assert_eq!(changes.len(), 3, "the retry records one claim: {changes:?}");
    assert_eq!(changes[2]["action"], "claimed");
    assert_eq!(changes[2]["bot"], json!(bot_b));
    assert_eq!(changes[2]["session"], json!(second_session));

    first.close(None).await.ok();
    second.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_app_ask_asks_again_after_a_first_consent() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("app_windows", json!({})),
        tool("app_windows", json!({})),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        add_rule(
            bot,
            neha::record::RuleEffect::Ask,
            "app_windows",
            None,
            None,
        ),
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "list the windows", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "rule");
    decide_approval(&mut socket, id_of(&approval["approval"]), true, false).await;
    let (action, named, screen) = match next_host_frame(&mut device).await {
        HostFrame::Action {
            id, bot, action, ..
        } => (id, bot, action),
        other => panic!("expected the app action, got {other:?}"),
    };
    assert_eq!(named, bot.to_string());
    assert!(matches!(
        screen,
        WireAction::Screen {
            command: neha::computer::ScreenCommand::AppWindows { .. }
        }
    ));
    reply_action(&mut device, action, ActionStatus::Succeeded, "one window").await;

    // The Run's first answer does not erase the User's Ask rule: the second
    // call of the same tool asks again.
    let second = wait_status(&mut socket, run, "waiting").await;
    assert!(second["approval"].is_string(), "{second}");
    let approvals = approvals_in(&mut socket, Some(chat)).await;
    let approval = approvals
        .iter()
        .find(|approval| approval["run"] == json!(run) && approval["decided"].is_null())
        .expect("the second app call asks");
    assert_eq!(approval["reason"], "rule");
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(started_actions(&running, run).await.len(), 1);

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_bot_resumes_another_bot_on_the_same_local_computer() {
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
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    let claim_generation = match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled,
            generation,
            ..
        } => {
            assert!(controlled);
            generation
        }
        other => panic!("expected Alpha's control, got {other:?}"),
    };

    let run = run_of(&submit(&mut socket, chat_b, "list the windows", None).await);
    let waiting = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control", "{waiting}");

    command(
        &mut socket,
        Id::new(),
        CommandCall::BotDelete { bot: bot_a },
    )
    .await;
    let mut screen_closed = false;
    let mut control_ended = false;
    while !screen_closed || !control_ended {
        match next_host_frame(&mut device).await {
            HostFrame::ScreenClose {
                session: closed_session,
            } => {
                assert_eq!(closed_session, session);
                screen_closed = true;
            }
            HostFrame::ControlMode {
                controlled,
                held,
                generation,
                ..
            } => {
                assert!(!controlled);
                assert!(!held);
                assert!(generation > claim_generation);
                control_ended = true;
            }
            HostFrame::RemoveEmptyBotDir { .. } => {}
            other => panic!("expected the delete's screen notices, got {other:?}"),
        }
    }

    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "first_use_local");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;
    let (id, named, action) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::ScreenClose { .. } => {}
            HostFrame::RemoveEmptyBotDir { .. } => {}
            HostFrame::Action {
                id, bot, action, ..
            } => break (id, bot, action),
            other => panic!("expected Beta's resumed app action, got {other:?}"),
        }
    };
    assert_eq!(named, bot_b.to_string());
    assert!(matches!(
        action,
        WireAction::Screen {
            command: neha::computer::ScreenCommand::AppWindows { .. }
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

#[tokio::test(flavor = "multi_thread")]
async fn member_leave_resumes_another_bot_on_the_same_local_computer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner_token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("app_windows", json!({})),
        tool("app_windows", json!({})),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let owner = neha_space::test_support::server::authenticated(&running, &owner_token)
        .await
        .account;
    let member_token = add_joined_account(&running, "Leaving").await;
    let member = neha_space::test_support::server::authenticated(&running, &member_token)
        .await
        .account;
    let mut member_socket = open_socket(&running, &member_token).await;
    enable_local_app_control(&mut member_socket).await;
    let (computer, machine) = paired_computer(&mut member_socket, &running).await;
    let bot_b = Id::new();
    let chat_b = Id::new();
    let leaving_bot = Id::new();
    let leaving_chat = Id::new();
    running
        .append_for_test(neha_space::AppendRequest::new(
            Id::new(),
            "screen-local-fixture".to_owned(),
            vec![
                neha::record::EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot_b,
                        "owner": owner.id,
                        "name": "Beta",
                        "computer": computer,
                        "chat": chat_b,
                    }),
                ),
                neha::record::EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner.id),
                    json!({"chat": chat_b, "owner": owner.id, "bot": bot_b}),
                ),
                neha::record::EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(member.id),
                    json!({
                        "bot": leaving_bot,
                        "owner": member.id,
                        "name": "Leaving Bot",
                        "computer": computer,
                        "chat": leaving_chat,
                    }),
                ),
                neha::record::EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(member.id),
                    json!({"chat": leaving_chat, "owner": member.id, "bot": leaving_bot}),
                ),
            ],
        ))
        .await
        .unwrap();
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut member_socket, computer).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: bot_b,
            access: neha::record::BotAccess::Everyone,
        }),
    )
    .await;
    let opened = command(
        &mut member_socket,
        Id::new(),
        CommandCall::ChatOpen { bot: bot_b },
    )
    .await;
    let member_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();

    let mut viewer = open_viewer(&running, leaving_bot, &member_token).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the leaving Bot's control, got {other:?}"),
    }

    let running = std::sync::Arc::new(running);
    let start_pause = neha_space::test_support::server::pause_member_leave(member.id);
    let computers_pause = neha_space::test_support::server::pause_member_leave_computers(member.id);
    let leaving_running = std::sync::Arc::clone(&running);
    let leaving_member = member.clone();
    let leaving = tokio::spawn(async move {
        neha_space::test_support::server::remove_account(&leaving_running, &leaving_member, 1).await
    });
    tokio::time::timeout(Duration::from_secs(5), start_pause.reached())
        .await
        .expect("the leave stops the Member's existing Runs");
    let run = run_of(&submit(&mut member_socket, member_chat, "list the windows", None).await);
    let waiting = wait_status(&mut member_socket, run, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control", "{waiting}");
    start_pause.release();
    tokio::time::timeout(Duration::from_secs(5), computers_pause.reached())
        .await
        .expect("the leave pauses before Computer cleanup");

    let mut screen_closed = false;
    let mut control_ended = false;
    while !screen_closed || !control_ended {
        match next_host_frame(&mut device).await {
            HostFrame::ScreenClose {
                session: closed_session,
            } => {
                assert_eq!(closed_session, session);
                screen_closed = true;
            }
            HostFrame::ControlMode {
                controlled, held, ..
            } => {
                assert!(!controlled);
                assert!(!held);
                control_ended = true;
            }
            HostFrame::RemoveEmptyBotDir { .. } => {}
            other => panic!("expected the leave's screen notices, got {other:?}"),
        }
    }

    let approval = approval_for_run(&mut member_socket, run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut member_socket, approval_id, true, false).await;
    let (id, named, action) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::ScreenClose { .. } => {}
            HostFrame::RemoveEmptyBotDir { .. } => {}
            HostFrame::Action {
                id, bot, action, ..
            } => break (id, bot, action),
            other => panic!("expected Beta's resumed app action, got {other:?}"),
        }
    };
    assert_eq!(named, bot_b.to_string());
    assert!(matches!(
        action,
        WireAction::Screen {
            command: neha::computer::ScreenCommand::AppWindows { .. }
        }
    ));
    reply_action(&mut device, id, ActionStatus::Succeeded, "one window").await;
    assert_eq!(
        wait_run(&mut member_socket, run).await["status"],
        "succeeded"
    );

    computers_pause.release();
    leaving.await.unwrap().unwrap();
    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    member_socket.close(None).await.ok();
    provider_task.abort();
    std::sync::Arc::try_unwrap(running)
        .ok()
        .unwrap()
        .shutdown()
        .await;
}

#[tokio::test]
async fn a_failed_bot_delete_keeps_the_local_watch_for_retry() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, _chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, true, false).await;
    wait_online(&mut socket, computer).await;
    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }

    let call = CommandCall::BotDelete { bot };
    let id = Id::new();
    let fingerprint = command_fingerprint(&call);
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test(fingerprint);
    assert!(try_command(&mut socket, id, call.clone()).await.is_err());
    assert!(
        running
            .test_fields()
            .screens
            .watched_bots()
            .iter()
            .any(|(_, known)| *known == bot)
    );
    expect_control_state(&mut viewer, true).await;

    command(&mut socket, id, call).await;
    let mut screen_closed = false;
    let mut control_ended = false;
    while !screen_closed || !control_ended {
        match next_host_frame(&mut device).await {
            HostFrame::ScreenClose {
                session: closed_session,
            } => {
                assert_eq!(closed_session, session);
                screen_closed = true;
            }
            HostFrame::ControlMode {
                controlled, held, ..
            } => {
                assert!(!controlled);
                assert!(!held);
                control_ended = true;
            }
            other => panic!("expected the retry's screen notices, got {other:?}"),
        }
    }

    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test]
async fn a_viewer_registration_during_delete_cannot_attach_after_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, _chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, true, false).await;
    wait_online(&mut socket, computer).await;

    let delete_pause = neha_space::test_support::server::pause_move_for_test(bot);
    let mut deleter = open_socket(&running, &owner).await;
    let deleting = tokio::spawn(async move {
        command(&mut deleter, Id::new(), CommandCall::BotDelete { bot }).await
    });
    tokio::time::timeout(Duration::from_secs(5), delete_pause.reached())
        .await
        .expect("the delete waits after inspecting its screen");
    assert!(
        running.test_fields().computer_assignments_held_for_test(),
        "the delete holds viewer registration behind its commit"
    );

    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {owner}").parse().unwrap());
    let attaching = tokio::spawn(async move { tokio_tungstenite::connect_async(request).await });
    tokio::task::yield_now().await;
    delete_pause.release();
    deleting.await.unwrap();
    match attaching.await.unwrap() {
        Ok((mut viewer, _)) => {
            let refused = next_viewer_text(&mut viewer).await;
            assert_eq!(refused["code"], "moved");
            viewer.close(None).await.ok();
        }
        Err(tokio_tungstenite::tungstenite::Error::Http(response))
            if response.status() == reqwest::StatusCode::NOT_FOUND =>
        {
            // The route can refuse the deleted Bot before the upgrade starts.
        }
        other => panic!("the late viewer was not refused: {other:?}"),
    }
    let deadline = tokio::time::sleep(Duration::from_millis(150));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => break,
            frame = next_host_frame(&mut device) => match frame {
                HostFrame::RemoveEmptyBotDir { workspace_dir } => {
                    assert_eq!(workspace_dir, "Scout");
                }
                other => panic!(
                    "the late viewer opened the deleted Bot's screen or produced another frame: {other:?}"
                ),
            },
        }
    }

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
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
        approval["reason"], "first_use_local",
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
            command: neha::computer::ScreenCommand::AppWindows { .. }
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

// An older daemon may still report a credential application in its window
// inventory. The Space removes it before both the Model and ActionFinished can
// carry the record, while preserving the JSON array shape.
#[tokio::test(flavor = "multi_thread")]
async fn app_windows_filters_protected_apps_from_the_model_and_record() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) =
        scripted_provider_recording(vec![tool("app_windows", json!({})), text("done")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (_bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer,
            policy: neha::record::LocalExecutionPolicy::Allow,
        },
    )
    .await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;

    let run = run_of(&submit(&mut socket, chat, "list windows", None).await);
    let (id, command) = next_screen_command(&mut device).await;
    assert!(matches!(command, ScreenCommand::AppWindows { .. }));
    reply_action(
        &mut device,
        id,
        ActionStatus::Succeeded,
        &json!([
            {
                "app": "app-1",
                "window_id": "w1",
                "app_name": "Notes",
                "bundle_id": "com.apple.notes",
                "canonical_app_id": "com.apple.notes",
            },
            {
                "app": "app-2",
                "window_id": "w2",
                "app_name": "1Password",
                "bundle_id": "com.1password.1password",
                "canonical_app_id": "com.1password.1password",
            },
            {
                "app": "app-3",
                "window_id": "w3",
                "app_name": "Keychain Access",
            },
            {
                "app": "app-4",
                "window_id": "w4",
                "app_name": "Ordinary",
                "bundle_id": "com.apple.keychainaccess",
            },
        ])
        .to_string(),
    )
    .await;
    let done = wait_run(&mut socket, run).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let output = done["actions"][0]["output"].as_str().unwrap();
    let records: serde_json::Value = serde_json::from_str(output).unwrap();
    let records = records.as_array().unwrap();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["app"], "app-1");
    assert!(!output.contains("1Password") && !output.contains("Keychain Access"));
    let model_context = {
        let requests = recorded.lock().unwrap();
        serde_json::to_string(&*requests).unwrap()
    };
    assert!(
        !model_context.contains("1Password") && !model_context.contains("Keychain Access"),
        "the Model must not receive protected window records: {model_context}"
    );

    device.close(None).await.ok();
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
            "request_control",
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
                .any(|name| name == "request_control"),
            "the owner's Local Chat offers the takeover tool: {:?}",
            tool_names(&requests[0])
        );
    }
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["waiting"]["reason"], "control_request");
    let request: Id = serde_json::from_value(shown["waiting"]["request"].clone()).unwrap();
    let answered = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlDecide {
            run,
            request,
            take_control: true,
            handled: None,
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
    assert_eq!(resumed[0].data["reason"], "control_request_accepted");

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
                .any(|name| name == "request_control"),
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
            desktop_power: None,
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

// A paired Local Computer is the owner's own machine: under Minimal prompts
// its first-use card is skipped in the owner's private Chat, and the app read
// reaches the daemon at once.
#[tokio::test(flavor = "multi_thread")]
async fn minimal_prompts_skips_the_first_use_local_card() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("app_windows", json!({})), text("done")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;

    let run = run_of(&submit(&mut socket, chat, "list the windows", None).await);
    // The read reaches the daemon with no card in between.
    let (id, named, action) = match next_host_frame(&mut device).await {
        HostFrame::Action {
            id, bot, action, ..
        } => (id, bot, action),
        other => panic!("expected the app read on the Local Computer, got {other:?}"),
    };
    assert_eq!(named, bot.to_string());
    assert_eq!(
        action,
        WireAction::Screen {
            command: ScreenCommand::AppWindows { query: None },
        }
    );
    reply_action(&mut device, id, ActionStatus::Succeeded, "one window").await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "Minimal prompts raises no first-use card for the owner's paired Local Computer"
    );
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

fn offered_tool_names(recorded: &std::sync::Arc<std::sync::Mutex<Vec<Value>>>) -> Vec<String> {
    let requests = recorded.lock().unwrap();
    requests
        .first()
        .expect("the Model request carries tools")
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["function"]["name"].as_str().map(ToOwned::to_owned))
        .collect()
}

async fn next_screen_command(device: &mut Socket) -> (u64, neha::computer::ScreenCommand) {
    loop {
        match next_host_frame(device).await {
            HostFrame::Action {
                id,
                action: WireAction::Screen { command },
                ..
            } => return (id, command),
            _ => continue,
        }
    }
}

// Once the owner consents to the Local Computer, the new app_observe and
// app_act tools flow through the channel without an extra app-control card;
// the first use keeps the unified FirstUseLocal card.
#[tokio::test(flavor = "multi_thread")]
async fn a_consented_local_owner_uses_app_observe_and_app_act_without_an_app_control_wall() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("app_observe", json!({"app": "app-1", "window": "w1"})),
        tool(
            "app_act",
            json!({
                "app": "app-1",
                "window": "w1",
                "actions": [{"kind": "click", "target": "@obs-1:e4"}],
                "observe": true,
            }),
        ),
        text("done"),
        tool(
            "app_act",
            json!({
                "app": "app-1",
                "window": "w1",
                "actions": [{"kind": "click", "target": "@obs-1:e4"}],
            }),
        ),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (_bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;
    seed_local_app_target(&running, computer, _bot, "Notes", "com.apple.notes");

    let run = run_of(&submit(&mut socket, chat, "click Save in Notes", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    let offered = offered_tool_names(&recorded);
    for name in ["app_windows", "app_observe", "app_act"] {
        assert!(
            offered.iter().any(|tool| tool == name),
            "the current offer advertises {name}: {offered:?}"
        );
    }
    for name in [
        "app_snapshot",
        "app_click",
        "app_type",
        "app_type_secret",
        "app_set_value",
        "app_scroll",
    ] {
        assert!(
            !offered.iter().any(|tool| tool == name),
            "the current offer hides {name}: {offered:?}"
        );
    }
    assert_eq!(
        approval["reason"], "app_access",
        "the first application answer also covers Local first use"
    );
    let approval_id = id_of(&approval["approval"]);
    decide_approval(&mut socket, approval_id, true, true).await;

    let (id, command) = next_screen_command(&mut device).await;
    match command {
        ScreenCommand::AppObserve {
            app,
            window,
            query,
            authorized_app_id,
            ..
        } => {
            assert_eq!(app.as_deref(), Some("app-1"));
            assert_eq!(window.as_deref(), Some("w1"));
            assert!(query.is_none());
            assert_eq!(authorized_app_id.as_deref(), Some("com.apple.notes"));
        }
        other => panic!("expected app_observe, got {other:?}"),
    }
    reply_action(
        &mut device,
        id,
        ActionStatus::Succeeded,
        "app: app-1  window: w1  snapshot: obs-1\n- @obs-1:e4 AXButton \"Save\"",
    )
    .await;

    let (id, command) = next_screen_command(&mut device).await;
    match &command {
        ScreenCommand::AppAct {
            action,
            authorized_app_id,
            allow_foreground,
            ..
        } => {
            assert!(matches!(
                action,
                neha::computer::AppAction::Click {
                    target: Some(target),
                    ..
                } if target == "@obs-1:e4"
            ));
            assert_eq!(authorized_app_id.as_deref(), Some("com.apple.notes"));
            assert!(!allow_foreground);
        }
        other => panic!("expected app_act click, got {other:?}"),
    }
    reply_action(&mut device, id, ActionStatus::Succeeded, "done").await;
    let (id, command) = next_screen_command(&mut device).await;
    assert!(
        matches!(command, ScreenCommand::AppObserve { query: None, .. }),
        "the trailing observe follows the succeeded batch: {command:?}"
    );
    reply_action(&mut device, id, ActionStatus::Succeeded, "fresh tree text").await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(
        requested_approvals(&running, run).await.len(),
        1,
        "no extra app-control approval was raised inside the consented run"
    );

    // A later Run on the same consented, Allow-policy machine asks nothing.
    let second = run_of(&submit(&mut socket, chat, "click Save again", None).await);
    let (id, command) = next_screen_command(&mut device).await;
    assert!(matches!(
        command,
        ScreenCommand::AppAct {
            action: neha::computer::AppAction::Click { .. },
            ..
        }
    ));
    reply_action(&mut device, id, ActionStatus::Succeeded, "done").await;
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");
    assert!(
        requested_approvals(&running, second).await.is_empty(),
        "the consented machine runs later app actions under its Allow policy"
    );

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

// A daemon preview stays beside the action result: the acting User sees the
// same bytes through WS metadata, run_show, and HTTP, while the Model, Record,
// and Blob store never receive them.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_act_preview_reaches_only_the_window_preview_surfaces() {
    use base64::Engine as _;

    fn blob_snapshot(running: &Running) -> std::collections::BTreeSet<std::path::PathBuf> {
        fn visit(
            root: &std::path::Path,
            path: &std::path::Path,
            files: &mut std::collections::BTreeSet<std::path::PathBuf>,
        ) {
            let Ok(entries) = std::fs::read_dir(path) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    visit(root, &path, files);
                } else if path.strip_prefix(root).is_ok() {
                    files.insert(path);
                }
            }
        }

        let root = running.test_fields().home.blobs_dir();
        let mut files = std::collections::BTreeSet::new();
        visit(&root, &root, &mut files);
        files
    }

    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "app_act",
            json!({
                "app": "app-1",
                "window": "w1",
                "actions": [
                    {"kind": "click", "target": "@obs-1:e4"},
                    {"kind": "click", "target": "@obs-1:e5"},
                ],
            }),
        ),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;
    seed_local_app_target(&running, computer, bot, "Notes", "com.apple.notes");
    let mut preview_socket = open_socket_with(
        &running,
        &token,
        &[neha::surface::WINDOW_PREVIEWS_CAPABILITY],
    )
    .await;
    let blobs_before = blob_snapshot(&running);
    let run = run_of(&submit(&mut socket, chat, "click Save in Notes", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    decide_approval(&mut socket, id_of(&approval["approval"]), true, true).await;
    let (first_id, first_command) = next_screen_command(&mut device).await;
    assert!(matches!(
        first_command,
        ScreenCommand::AppAct { preview: false, .. }
    ));
    reply_action(&mut device, first_id, ActionStatus::Succeeded, "done").await;
    let (id, sent) =
        tokio::time::timeout(Duration::from_secs(10), next_screen_command(&mut device))
            .await
            .expect("the second batch action arrives");
    assert!(matches!(sent, ScreenCommand::AppAct { preview: true, .. }));
    let picture = worker_picture();
    let jpeg = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(&picture.bytes)
        .unwrap();
    let frame = DeviceFrame::Result {
        id,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full("done"),
        picture: None,
        ui_preview: Some(neha::computer::WindowPreview {
            window_id: "native-notes-window".to_owned(),
            app_name: "Notes".to_owned(),
            window_title: Some("Inbox".to_owned()),
            picture,
        }),
    };
    device
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
    let previews = loop {
        match next_frame(&mut preview_socket, Some(Duration::from_secs(10))).await {
            ServerFrame::WindowPreviewsChanged {
                run: changed_run,
                window_previews,
            } if changed_run == run
                && window_previews.iter().any(|preview| preview.id.is_some()) =>
            {
                break window_previews;
            }
            _ => {}
        }
    };
    assert_eq!(previews.len(), 1);
    assert_eq!(previews[0].app_name, "Notes");
    assert_eq!(previews[0].state, neha::surface::WindowPreviewState::Acted);
    let preview = previews[0].id.expect("the picture has an opaque id");
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["window_previews"][0]["id"], json!(preview));
    let response = http_client()
        .get(format!(
            "{}/api/runs/{run}/window-previews/{preview}",
            running.url()
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "image/jpeg");
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    assert_eq!(response.bytes().await.unwrap(), jpeg);
    let done = wait_run(&mut socket, run).await;
    assert_eq!(done["status"], "succeeded");
    assert!(done["actions"][0].get("ui_preview").is_none());
    assert!(done["actions"][0].get("picture").is_none());
    assert!(done["actions"][0].get("image").is_none());
    assert_eq!(blob_snapshot(&running), blobs_before);
    let model_turn = {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "one tool turn and one final answer");
        requests[1].to_string()
    };
    assert!(!model_turn.contains("image/jpeg"), "{model_turn}");
    assert!(!model_turn.contains("image_url"), "{model_turn}");

    preview_socket.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

// The first failed action stops an app_act batch and reports how far it got;
// the trailing observe does not run and no later step reaches the daemon.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_app_act_step_stops_the_batch_and_reports_progress() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "app_act",
            json!({
                "app": "app-1",
                "window": "w1",
                "actions": [
                    {"kind": "click", "target": "@obs-1:e4"},
                    {"kind": "click", "target": "@obs-1:e5"}
                ],
                "observe": true,
            }),
        ),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (_bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;
    seed_local_app_target(&running, computer, _bot, "Notes", "com.apple.notes");

    let run = run_of(&submit(&mut socket, chat, "click Save", None).await);
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "app_access");
    decide_approval(&mut socket, id_of(&approval["approval"]), true, true).await;

    let (id, command) = next_screen_command(&mut device).await;
    assert!(matches!(command, ScreenCommand::AppAct { .. }));
    reply_action(
        &mut device,
        id,
        ActionStatus::Failed,
        "WINDOW_OBSCURED: covered",
    )
    .await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");

    let context = serde_json::to_string(&*recorded.lock().unwrap()).unwrap();
    assert!(
        context.contains("Completed 0/2 actions; action 1 (click) failed"),
        "{context}"
    );
    assert!(context.contains("WINDOW_OBSCURED"), "{context}");
    assert_eq!(
        started_actions(&running, run).await.len(),
        1,
        "the second step and trailing observe do not run after a failure"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(100), next_host_frame(&mut device))
            .await
            .is_err(),
        "no later action reaches the daemon"
    );

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

async fn next_permission_request(device: &mut Socket) -> (u64, String, bool) {
    loop {
        match next_host_frame(device).await {
            HostFrame::PermissionRequest {
                id,
                permission,
                open_settings,
            } => return (id, permission, open_settings),
            HostFrame::Ping => continue,
            other => panic!("expected a permission request, got {other:?}"),
        }
    }
}

// The Computer panel's permission-guide command reaches the daemon and
// returns its readable answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_permission_request_reaches_the_daemon() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let mut device = raw_computer(&running, &machine).await;
    device
        .send(Message::Text(
            json!({
                "type": "hello",
                "version": CHANNEL_VERSION,
                "computer": computer,
                "workspace": MACHINE_WORKSPACE,
                "sandbox": false,
                "supports_screen": false,
                "supports_local_viewing": false,
                "supports_local_control": false,
                "supports_app_control": false,
                "permissions": [
                    {"kind": "accessibility", "state": "denied"},
                    {"kind": "screen_recording", "state": "denied"}
                ],
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    wait_online(&mut socket, computer).await;

    let worker = async {
        let (id, permission, open_settings) = next_permission_request(&mut device).await;
        assert_eq!(permission, "accessibility");
        assert!(!open_settings);
        reply_action(
            &mut device,
            id,
            ActionStatus::Succeeded,
            "opened the permission guide",
        )
        .await;
        let (id, permission, open_settings) = next_permission_request(&mut device).await;
        assert_eq!(permission, "screen_recording");
        assert!(open_settings);
        reply_action(
            &mut device,
            id,
            ActionStatus::Succeeded,
            "opened the permission settings",
        )
        .await;
    };
    let commands = async {
        let first = try_command(
            &mut socket,
            Id::new(),
            CommandCall::ComputerPermissionRequest {
                computer,
                permission: "accessibility".to_owned(),
                open_settings: false,
            },
        )
        .await
        .expect("the guide request succeeds");
        assert_eq!(first.1["message"], "opened the permission guide");
        let second = try_command(
            &mut socket,
            Id::new(),
            CommandCall::ComputerPermissionRequest {
                computer,
                permission: "screen_recording".to_owned(),
                open_settings: true,
            },
        )
        .await
        .expect("the settings request succeeds");
        assert_eq!(second.1["message"], "opened the permission settings");
        // A permission the Space cannot guide is refused before any frame.
        let refused = try_command(
            &mut socket,
            Id::new(),
            CommandCall::ComputerPermissionRequest {
                computer,
                permission: "atspi".to_owned(),
                open_settings: false,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(refused.0, ErrorCode::InvalidArgument);
        assert!(
            refused.1.contains("accessibility or screen_recording"),
            "{}",
            refused.1
        );
    };
    tokio::join!(commands, worker);
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Reads the next `HostFrame::Action` from a Local daemon, skipping incidental
/// permission probes and screen-close notices.
async fn next_local_action_frame(
    device: &mut Socket,
) -> (u64, String, neha_computer::channel::WireAction) {
    loop {
        match next_host_frame(device).await {
            HostFrame::Action {
                id, bot, action, ..
            } => return (id, bot, action),
            HostFrame::QueryPermissions | HostFrame::ScreenClose { .. } => {}
            other => panic!("expected an Action frame, got {other:?}"),
        }
    }
}

// Two different Bots sharing one Local Computer cannot collide on its single
// screen: the second Bot's screen action fails without blocking and names the
// holding Run and Conversation, and succeeds immediately once the holder ends
// normally, fails, or is stopped.
#[tokio::test(flavor = "multi_thread")]
async fn two_bots_on_one_local_computer_share_a_screen_lease_and_release_on_end() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        // Phase 1 (normal finish): Alpha grabs screen and holds.
        tool("app_windows", json!({})),
        hold("alpha-finished"),
        // Beta tries screen while Alpha holds -> busy -> Beta answers.
        tool("app_windows", json!({})),
        text("beta-saw-busy-1"),
        // After Alpha finishes, Beta grabs screen and succeeds.
        tool("app_windows", json!({})),
        text("beta-succeeded-1"),
        // Phase 2 (abnormal failure): Alpha grabs screen and holds on non-retryable stream error.
        tool("app_windows", json!({})),
        hold_stream_error("invalid_request_error", "upstream boom"),
        // Beta tries screen while Alpha holds -> busy -> Beta answers.
        tool("app_windows", json!({})),
        text("beta-saw-busy-2"),
        // After Alpha fails, Beta grabs screen and succeeds.
        tool("app_windows", json!({})),
        text("beta-succeeded-2"),
        // Phase 3 (cancellation via RunStop): Alpha grabs screen and holds.
        tool("app_windows", json!({})),
        hold("alpha-cancelled"),
        // Beta tries screen while Alpha holds -> busy -> Beta answers.
        tool("app_windows", json!({})),
        text("beta-saw-busy-3"),
        // After Alpha is stopped, Beta grabs screen and succeeds.
        tool("app_windows", json!({})),
        text("beta-succeeded-3"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot_a, chat_a) = local_bot(&mut socket, computer, "Alpha").await;
    let (bot_b, chat_b) = local_bot(&mut socket, computer, "Beta").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;

    // --- Phase 1: contention while Alpha is active, then release on normal finish ---
    let alpha_1 = run_of(&submit(&mut socket, chat_a, "check windows", None).await);
    let approval_a = approval_for_run(&mut socket, alpha_1).await;
    let approval_a_id: Id = serde_json::from_value(approval_a["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_a_id, true, true).await;
    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot_a.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "win-a-1").await;
    // Alpha now holds the Local screen lease and is paused on gates[0].
    wait_for_requests(&recorded, 2).await;

    let beta_1 = run_of(&submit(&mut socket, chat_b, "check windows too", None).await);
    let beta_1_done = tokio::select! {
        done = wait_run(&mut socket, beta_1) => done,
        frame = next_local_action_frame(&mut device) => {
            panic!("Beta must not send a screen frame while Alpha holds the lease: {frame:?}");
        }
    };
    assert_eq!(beta_1_done["status"], "succeeded");
    let beta_1_actions = beta_1_done["actions"].as_array().expect("Beta actions");
    assert_eq!(beta_1_actions.len(), 1);
    assert_eq!(beta_1_actions[0]["status"], "failed");
    let busy_text = beta_1_actions[0]["output"].as_str().unwrap_or_default();
    assert!(
        busy_text.contains(&alpha_1.to_string()) && busy_text.contains(&chat_a.to_string()),
        "busy refusal names Alpha's Run and Chat: {busy_text}"
    );

    // Finish Alpha normally -> Beta immediately acquires the Local screen.
    gates[0].open();
    assert_eq!(wait_run(&mut socket, alpha_1).await["status"], "succeeded");

    let beta_after_ok = run_of(&submit(&mut socket, chat_b, "retry after finish", None).await);
    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot_b.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "win-b-1").await;
    assert_eq!(
        wait_run(&mut socket, beta_after_ok).await["status"],
        "succeeded"
    );

    // --- Phase 2: release on abnormal failure ---
    let alpha_2 = run_of(&submit(&mut socket, chat_a, "fail run", None).await);
    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot_a.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "win-a-2").await;
    wait_for_requests(&recorded, 8).await;

    let beta_2 = run_of(&submit(&mut socket, chat_b, "contend before fail", None).await);
    let beta_2_done = wait_run(&mut socket, beta_2).await;
    let busy_2 = beta_2_done["actions"][0]["output"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(beta_2_done["actions"][0]["status"], "failed");
    assert!(
        busy_2.contains(&alpha_2.to_string()),
        "busy refusal names Alpha's failing Run: {busy_2}"
    );

    gates[1].open();
    assert_eq!(wait_run(&mut socket, alpha_2).await["status"], "failed");

    let beta_after_fail = run_of(&submit(&mut socket, chat_b, "retry after fail", None).await);
    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot_b.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "win-b-2").await;
    assert_eq!(
        wait_run(&mut socket, beta_after_fail).await["status"],
        "succeeded"
    );

    // --- Phase 3: release on cancellation (RunStop) ---
    let alpha_3 = run_of(&submit(&mut socket, chat_a, "cancel run", None).await);
    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot_a.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "win-a-3").await;
    wait_for_requests(&recorded, 14).await;

    let beta_3 = run_of(&submit(&mut socket, chat_b, "contend before stop", None).await);
    let beta_3_done = wait_run(&mut socket, beta_3).await;
    let busy_3 = beta_3_done["actions"][0]["output"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(beta_3_done["actions"][0]["status"], "failed");
    assert!(
        busy_3.contains(&alpha_3.to_string()),
        "busy refusal names Alpha's stopped Run: {busy_3}"
    );

    command(
        &mut socket,
        Id::new(),
        CommandCall::RunStop { run: alpha_3 },
    )
    .await;
    gates[2].open();
    assert_eq!(
        wait_status(&mut socket, alpha_3, "cancelled").await["status"],
        "cancelled"
    );

    let beta_after_stop = run_of(&submit(&mut socket, chat_b, "retry after stop", None).await);
    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot_b.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "win-b-3").await;
    assert_eq!(
        wait_run(&mut socket, beta_after_stop).await["status"],
        "succeeded"
    );

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

// User takeover always takes precedence even while a Run holds the Run-level
// screen lease: claiming control succeeds immediately, pauses the holding Run
// for User control without losing its lease, and lets it finish once released.
#[tokio::test(flavor = "multi_thread")]
async fn user_takeover_takes_precedence_while_a_run_holds_the_local_screen_lease() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        tool("app_windows", json!({})),
        hold_tool("app_windows", json!({})),
        tool("app_windows", json!({})),
        text("alpha-resumed-and-done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot_a, chat_a) = local_bot(&mut socket, computer, "Alpha").await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;

    let alpha = run_of(&submit(&mut socket, chat_a, "watch windows", None).await);
    let approval = approval_for_run(&mut socket, alpha).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, true).await;
    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot_a.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "win-1").await;
    wait_for_requests(&recorded, 2).await;

    // While Alpha holds the Run-level screen lease, the User takes control.
    let mut viewer = open_viewer(&running, bot_a, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected User control claim to succeed, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // Releasing Alpha's next screen action pauses Alpha for User control instead
    // of sending a frame to the daemon.
    gates[0].open();
    let waiting = wait_status(&mut socket, alpha, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control");
    assert!(
        tokio::time::timeout(Duration::from_millis(50), next_host_frame(&mut device))
            .await
            .is_err(),
        "Alpha must not send a screen frame while User holds control"
    );

    // User releases control -> Alpha resumes and completes its second action.
    release(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected User control release, got {other:?}"),
    }
    expect_control_state(&mut viewer, false).await;

    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot_a.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "win-2").await;
    assert_eq!(wait_run(&mut socket, alpha).await["status"], "succeeded");

    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

// One Bot running concurrently in two Conversations (1:1 Chat and a Group)
// shares its Screen lease exclusively between Runs: the second Run gets a
// non-blocking busy error that redacts the private Chat holder inside the
// Group record, and acquires the Screen once the first Run ends.
#[tokio::test(flavor = "multi_thread")]
async fn same_bot_concurrent_runs_contend_on_screen_and_release_on_finish() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        // Chat Run acquires screen, then holds mid-Run on gates[0].
        tool("app_windows", json!({})),
        hold("chat-done"),
        // Concurrent Group Run calls app_windows -> non-blocking busy refusal, then finishes.
        tool("app_windows", json!({})),
        text("group-saw-busy"),
        // Group retry after Chat Run finishes -> acquires screen and succeeds.
        tool("app_windows", json!({})),
        text("group-after-release"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, chat) = local_bot(&mut socket, computer, "Scout").await;
    let group = super::board::create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;

    // 1. Start Chat Run, approve first screen use permanently so later screen
    // calls do not pause on first-use approval, and pause Chat Run on gates[0].
    let chat_run = run_of(&submit(&mut socket, chat, "open windows", None).await);
    let approval = approval_for_run(&mut socket, chat_run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, true).await;
    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "chat-win").await;
    wait_for_requests(&recorded, 2).await;

    // 2. Same Bot concurrently runs in Group and contends on the Screen.
    let send_group = |text: &str| {
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        })
    };
    let group_run_1 = run_of(&command(&mut socket, Id::new(), send_group("check too")).await);
    let group_done_1 = tokio::select! {
        done = wait_run(&mut socket, group_run_1) => done,
        frame = next_local_action_frame(&mut device) => {
            panic!("concurrent Run must not send a screen frame while Chat Run holds the lease: {frame:?}");
        }
    };
    assert_eq!(group_done_1["status"], "succeeded");
    assert_eq!(group_done_1["actions"][0]["status"], "failed");
    let busy_text = group_done_1["actions"][0]["output"]
        .as_str()
        .unwrap_or_default();
    assert!(
        !busy_text.contains(&chat_run.to_string())
            && !busy_text.contains(&chat.to_string())
            && busy_text.contains("another conversation"),
        "busy refusal recorded in a Group redacts the private Chat Run and Chat: {busy_text}"
    );

    // 3. Finish Chat Run -> Group retry immediately acquires the Screen.
    gates[0].open();
    assert_eq!(wait_run(&mut socket, chat_run).await["status"], "succeeded");

    let group_run_2 = run_of(&command(&mut socket, Id::new(), send_group("retry now")).await);
    let (id, named, _) = next_local_action_frame(&mut device).await;
    assert_eq!(named, bot.to_string());
    reply_action(&mut device, id, ActionStatus::Succeeded, "group-win").await;
    assert_eq!(
        wait_run(&mut socket, group_run_2).await["status"],
        "succeeded"
    );

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn local_app_tools_stay_hidden_until_the_local_app_control_lab_is_enabled() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) =
        scripted_provider_recording(vec![text("first"), text("second")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = local_daemon(&running, &machine, computer, true, true).await;
    wait_online(&mut socket, computer).await;

    // Default state (`local_app_control` off): no `app_*` tools are offered
    // even though the paired Local Computer advertises `supports_app_control`.
    let first = run_of(&submit(&mut socket, chat, "inspect windows", None).await);
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    let first_tools = offered_tool_names(&recorded);
    for name in ["app_windows", "app_observe", "app_act"] {
        assert!(
            !first_tools.iter().any(|tool| tool == name),
            "disabled local_app_control must omit {name}: {first_tools:?}"
        );
    }

    // Opting into `local_app_control` exposes all three tools on the next Run.
    recorded.lock().unwrap().clear();
    enable_local_app_control(&mut socket).await;
    let second = run_of(&submit(&mut socket, chat, "inspect windows again", None).await);
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");
    let second_tools = offered_tool_names(&recorded);
    for name in ["app_windows", "app_observe", "app_act"] {
        assert!(
            second_tools.iter().any(|tool| tool == name),
            "enabled local_app_control must advertise {name}: {second_tools:?}"
        );
    }

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hosted_bot_uses_granted_local_app_control_and_truthful_list_computers() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        // Turn 1 (`local_app_control` off): list_computers only.
        tool("list_computers", json!({})),
        text("disabled checked"),
        // Turn 2 (`local_app_control` on): list_computers, read computer-use guide,
        // and drive app_windows / app_observe / app_act without naming `computer`.
        tool("list_computers", json!({})),
        tool(
            "skill",
            json!({"name": "neha:doc", "reference": "computer-use"}),
        ),
        tool("app_windows", json!({})),
        tool("app_observe", json!({"app": "app-1"})),
        tool(
            "app_act",
            json!({"app": "app-1", "actions": [{"kind": "click", "target": "@obs-1:e1"}]}),
        ),
        text("all done"),
        // Turn 3 (shared Group): app_* tools stay hidden.
        text("group reply"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;

    // Hosted-Home Bot + granted Local Computer with `Run directly` policy.
    let created = command(&mut socket, Id::new(), add_bot("Neha", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let (local_computer, machine) = paired_computer(&mut socket, &running).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerRename {
            computer: local_computer,
            name: "szf-work".to_owned(),
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: local_computer,
            policy: neha::record::LocalExecutionPolicy::Allow,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: local_computer,
            bot,
        },
    )
    .await;

    let mut device = local_daemon(&running, &machine, local_computer, true, true).await;
    wait_online(&mut socket, local_computer).await;
    seed_local_app_target(
        &running,
        local_computer,
        bot,
        "WeChat",
        "com.tencent.xinwechat",
    );
    grant_local_app(
        &running,
        local_computer,
        "WeChat",
        "com.tencent.xinwechat",
        false,
    );

    let daemon_task = tokio::spawn(async move {
        // Expect the 3 app_* calls in Turn 2: app_windows, app_observe, app_act.
        let (id, _, action) = next_local_action_frame(&mut device).await;
        assert!(matches!(
            action,
            neha_computer::channel::WireAction::Screen {
                command: ScreenCommand::AppWindows { .. }
            }
        ));
        reply_action(
            &mut device,
            id,
            ActionStatus::Succeeded,
            r#"[{"app":"app-1","window_id":"w1","title":"WeChat","app_name":"WeChat","bundle_id":"com.tencent.xinwechat","canonical_app_id":"com.tencent.xinwechat"}]"#,
        )
        .await;

        let (id, _, action) = next_local_action_frame(&mut device).await;
        assert!(matches!(
            action,
            neha_computer::channel::WireAction::Screen {
                command: ScreenCommand::AppObserve { .. }
            }
        ));
        reply_action(
            &mut device,
            id,
            ActionStatus::Succeeded,
            "@obs-1:e1 button \"Schedule\"",
        )
        .await;

        let (id, _, action) = next_local_action_frame(&mut device).await;
        assert!(matches!(
            action,
            neha_computer::channel::WireAction::Screen {
                command: ScreenCommand::AppAct { .. }
            }
        ));
        reply_action(&mut device, id, ActionStatus::Succeeded, "done").await;
        device.close(None).await.ok();
    });

    // Turn 1: `local_app_control` off -> `app_*` tools stay hidden and
    // `list_computers` reports `screen: false`, `app_control: false`,
    // `app_control_reason: "feature_disabled"`.
    let run1 = run_of(&submit(&mut socket, chat, "check computers", None).await);
    let done1 = wait_run(&mut socket, run1).await;
    assert_eq!(done1["status"], "succeeded", "{done1}");
    let tools1 = offered_tool_names(&recorded);
    for name in ["app_windows", "app_observe", "app_act"] {
        assert!(
            !tools1.iter().any(|t| t == name),
            "disabled local_app_control must omit {name}: {tools1:?}"
        );
    }
    let actions1 = done1["actions"].as_array().unwrap();
    let listed1: serde_json::Value =
        serde_json::from_str(actions1[0]["output"].as_str().unwrap()).unwrap();
    let local_entry1 = listed1["computers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(local_computer))
        .expect("granted local computer listed");
    assert_eq!(local_entry1["capabilities"]["screen"], false);
    assert_eq!(local_entry1["capabilities"]["app_control"], false);
    assert_eq!(
        local_entry1["capabilities"]["app_control_reason"],
        "feature_disabled"
    );

    // Turn 2: enable `local_app_control` -> Hosted-Home Bot receives `app_*`
    // with optional `computer`, can read `computer-use`, and routes omitted
    // `computer` to `szf-work` end-to-end.
    recorded.lock().unwrap().clear();
    enable_local_app_control(&mut socket).await;
    let run2 = run_of(&submit(&mut socket, chat, "check WeChat on my PC", None).await);
    let done2 = wait_run(&mut socket, run2).await;
    assert_eq!(done2["status"], "succeeded", "{done2}");
    let tools2 = offered_tool_names(&recorded);
    for name in ["app_windows", "app_observe", "app_act"] {
        assert!(
            tools2.iter().any(|t| t == name),
            "enabled local_app_control must advertise {name} for granted local: {tools2:?}"
        );
    }
    let actions2 = done2["actions"].as_array().unwrap();
    assert_eq!(actions2.len(), 5, "{actions2:?}");
    let listed2: serde_json::Value =
        serde_json::from_str(actions2[0]["output"].as_str().unwrap()).unwrap();
    let local_entry2 = listed2["computers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(local_computer))
        .expect("granted local computer listed");
    assert_eq!(local_entry2["capabilities"]["screen"], false);
    assert_eq!(local_entry2["capabilities"]["app_control"], true);
    assert!(
        local_entry2["capabilities"]
            .get("app_control_reason")
            .is_none()
    );
    for action in &actions2[1..] {
        assert_eq!(action["status"], "succeeded", "{action:?}");
    }
    // Every `app_*` action attributed to `szf-work`.
    for action in &actions2[2..] {
        assert_eq!(
            action["computer"],
            json!(local_computer),
            "action {} must target granted local computer: {action:?}",
            action["tool"]
        );
    }

    // Turn 3: shared Group with another User hides granted Local `app_*` tools.
    let member_token = add_joined_account(&running, "Member").await;
    let member = neha_space::test_support::server::authenticated(&running, &member_token)
        .await
        .account;
    let group_id = super::board::create_group_with_bot(&mut socket, bot, vec![member.id]).await;
    recorded.lock().unwrap().clear();
    let run3 = run_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group_id,
                text: "@Neha hi".to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: vec![bot],
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await,
    );
    assert_eq!(wait_run(&mut socket, run3).await["status"], "succeeded");
    let tools3 = offered_tool_names(&recorded);
    for name in ["app_windows", "app_observe", "app_act"] {
        assert!(
            !tools3.iter().any(|t| t == name),
            "shared Group must hide granted local {name}: {tools3:?}"
        );
    }

    daemon_task.abort();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hosted_bot_with_two_granted_app_locals_requires_explicit_computer_name() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool("app_windows", json!({})),
        tool("app_windows", json!({"computer": "WindowsPC"})),
        text("done"),
    ])
    .await;
    let CommandCall::ProviderAdd(mut vision_provider) = provider_add(base) else {
        unreachable!();
    };
    vision_provider.declarations[0] = declared_model(
        "test-model",
        128_000,
        8_192,
        true,
        true,
        ThinkingOverride::Disabled,
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(vision_provider),
    )
    .await;
    enable_local_app_control(&mut socket).await;

    let created = command(&mut socket, Id::new(), add_bot("Neha", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let (mac_id, mac_token) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(111)).await;
    let (win_id, win_token) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(112)).await;
    for (id, name) in [(mac_id, "MacBook"), (win_id, "WindowsPC")] {
        command(
            &mut socket,
            Id::new(),
            CommandCall::ComputerRename {
                computer: id,
                name: name.to_owned(),
            },
        )
        .await;
        command(
            &mut socket,
            Id::new(),
            CommandCall::ComputerExecutionPolicySet {
                computer: id,
                policy: neha::record::LocalExecutionPolicy::Allow,
            },
        )
        .await;
        command(
            &mut socket,
            Id::new(),
            CommandCall::ComputerGrantAdd { computer: id, bot },
        )
        .await;
    }

    let mut mac_device = local_daemon(&running, &mac_token, mac_id, true, true).await;
    let mut win_device = local_daemon(&running, &win_token, win_id, true, true).await;
    wait_online(&mut socket, mac_id).await;
    wait_online(&mut socket, win_id).await;

    let win_task = tokio::spawn(async move {
        let (id, _, action) = next_local_action_frame(&mut win_device).await;
        assert!(matches!(
            action,
            neha_computer::channel::WireAction::Screen {
                command: ScreenCommand::AppWindows { .. }
            }
        ));
        reply_action(
            &mut win_device,
            id,
            ActionStatus::Succeeded,
            r#"[{"app":"Notepad","window_id":"w9","title":"Notes"}]"#,
        )
        .await;
        win_device.close(None).await.ok();
    });

    let run = run_of(&submit(&mut socket, chat, "list windows", None).await);
    let done = wait_run(&mut socket, run).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let actions = done["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 2, "{actions:?}");
    assert_eq!(actions[0]["status"], "failed");
    let refusal = actions[0]["output"].as_str().unwrap_or_default();
    assert!(
        refusal.contains("MacBook") && refusal.contains("WindowsPC"),
        "ambiguous default must name both candidate Computers: {refusal}"
    );
    assert_eq!(actions[1]["status"], "succeeded");
    assert_eq!(actions[1]["computer"], json!(win_id));

    win_task.abort();
    mac_device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn granted_local_app_control_respects_approval_screenshot_mid_batch_revoke_and_reasons() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        // Turn 1: `app_observe(screenshot: true)` returns a JPEG picture
        // through `RedactingRuntime::take_pictures()`.
        tool("app_observe", json!({"app": "app-1", "screenshot": true})),
        text("saw screenshot"),
        // Turn 2 (`AskEvery` policy): two-step `app_act` raises an Approval
        // Card targeting the granted Local Computer; after approval & resume,
        // revoking the Grant while step 1 is in flight stops step 2.
        tool(
            "app_act",
            json!({
                "app": "app-1",
                "actions": [
                    {"kind": "click", "target": "@obs-1:e1"},
                    {"kind": "click", "target": "@obs-1:e2"}
                ]
            }),
        ),
        text("batch stopped"),
        // Turn 3: `list_computers` reports `permission_required` when the
        // Local Computer connects without accessibility permission.
        tool("list_computers", json!({})),
        text("checked permission"),
        // Turn 4: `list_computers` reports `offline` once disconnected.
        tool("list_computers", json!({})),
        text("checked offline"),
    ])
    .await;
    let CommandCall::ProviderAdd(mut vision_provider) = provider_add(base) else {
        unreachable!();
    };
    vision_provider.declarations[0] = declared_model(
        "test-model",
        128_000,
        8_192,
        true,
        true,
        ThinkingOverride::Disabled,
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(vision_provider),
    )
    .await;
    enable_local_app_control(&mut socket).await;

    let created = command(&mut socket, Id::new(), add_bot("Neha", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let (local_computer, machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(113)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: local_computer,
            policy: neha::record::LocalExecutionPolicy::AskEvery,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: local_computer,
            bot,
        },
    )
    .await;
    let mut device = local_daemon(&running, &machine, local_computer, true, true).await;
    wait_online(&mut socket, local_computer).await;
    seed_local_app_target(
        &running,
        local_computer,
        bot,
        "WeChat",
        "com.tencent.xinwechat",
    );
    grant_local_app(
        &running,
        local_computer,
        "WeChat",
        "com.tencent.xinwechat",
        false,
    );

    // Turn 1: `app_observe(screenshot: true)` executes on the granted Local
    // Computer and stores the returned JPEG through `RedactingRuntime::take_pictures`.
    let run1 = run_of(&submit(&mut socket, chat, "capture window", None).await);
    let (id, _, action) = next_local_action_frame(&mut device).await;
    assert!(matches!(
        action,
        neha_computer::channel::WireAction::Screen {
            command: ScreenCommand::AppObserve {
                screenshot: true,
                ..
            }
        }
    ));
    let frame = DeviceFrame::Result {
        id,
        status: ActionStatus::Succeeded,
        output: ToolOutput::full("@obs-1:e1 button \"OK\""),
        picture: Some(worker_picture()),
        ui_preview: None,
    };
    device
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
    let done1 = wait_run(&mut socket, run1).await;
    assert_eq!(done1["status"], "succeeded", "{done1}");
    assert_eq!(done1["actions"][0]["computer"], json!(local_computer));
    let second_request = recorded.lock().unwrap()[1].to_string();
    assert!(
        second_request.contains("image/jpeg"),
        "granted Local app_observe(screenshot=true) must deliver its picture to the Model: {second_request}"
    );

    // Turn 2: `AskEvery` raises an Approval Card targeting the granted Local
    // Computer (not Home); after approval and resume, revoking the Grant while
    // step 1 is in flight stops step 2 before it leaves.
    let run2 = run_of(&submit(&mut socket, chat, "click twice", None).await);
    let approval = approval_for_run(&mut socket, run2).await;
    assert_eq!(
        approval["computer"],
        json!(local_computer),
        "approval card must target the granted Local Computer: {approval}"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;

    let (id, _, _) = next_local_action_frame(&mut device).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantRemove {
            computer: local_computer,
            bot,
        },
    )
    .await;
    reply_action(&mut device, id, ActionStatus::Succeeded, "done").await;
    let done2 = wait_run(&mut socket, run2).await;
    assert_eq!(done2["status"], "succeeded", "{done2}");
    assert_eq!(done2["actions"][0]["status"], "failed");
    assert_eq!(done2["actions"][0]["computer"], json!(local_computer));
    let step_output = done2["actions"][0]["output"].as_str().unwrap_or_default();
    assert!(
        step_output.contains("Completed 1/2 actions"),
        "mid-batch grant revocation must stop after step 1: {step_output}"
    );

    // Turn 3: re-grant and reconnect without accessibility permission ->
    // `list_computers` reports `permission_required`.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: local_computer,
            bot,
        },
    )
    .await;
    device.close(None).await.ok();
    wait_offline(&mut socket, local_computer).await;
    let mut no_perm_device = raw_computer(&running, &machine).await;
    let hello_no_perm = json!({
        "type": "hello",
        "version": CHANNEL_VERSION,
        "computer": local_computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": true,
        "supports_screen": true,
        "supports_local_viewing": true,
        "supports_local_control": true,
        "supports_app_control": true,
        "permissions": [{"kind": "accessibility", "state": "denied"}],
    });
    no_perm_device
        .send(Message::Text(hello_no_perm.to_string().into()))
        .await
        .unwrap();
    wait_online(&mut socket, local_computer).await;

    let run3 = run_of(&submit(&mut socket, chat, "check perm", None).await);
    let done3 = wait_run(&mut socket, run3).await;
    assert_eq!(done3["status"], "succeeded", "{done3}");
    let listed3: serde_json::Value =
        serde_json::from_str(done3["actions"][0]["output"].as_str().unwrap()).unwrap();
    let entry3 = listed3["computers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(local_computer))
        .unwrap();
    assert_eq!(entry3["capabilities"]["app_control"], false);
    assert_eq!(
        entry3["capabilities"]["app_control_reason"],
        "permission_required"
    );

    // Turn 4: disconnect -> `list_computers` reports `offline`.
    no_perm_device.close(None).await.ok();
    wait_offline(&mut socket, local_computer).await;
    let run4 = run_of(&submit(&mut socket, chat, "check offline", None).await);
    let done4 = wait_run(&mut socket, run4).await;
    assert_eq!(done4["status"], "succeeded", "{done4}");
    let listed4: serde_json::Value =
        serde_json::from_str(done4["actions"][0]["output"].as_str().unwrap()).unwrap();
    let entry4 = listed4["computers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(local_computer))
        .unwrap();
    assert_eq!(entry4["capabilities"]["app_control"], false);
    assert_eq!(entry4["capabilities"]["app_control_reason"], "offline");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn granted_local_app_act_forwards_screen_generation_and_refuses_when_user_holds_control() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        // Turn 1: granted Local `app_act` executes and forwards `Some(screen_generation)`.
        tool(
            "app_act",
            json!({
                "app": "app-1",
                "actions": [{"kind": "click", "target": "@obs-1:e1"}]
            }),
        ),
        text("clicked"),
        // Turn 2: User holds control of the Local Computer's screen -> refused
        // cleanly without reaching the daemon.
        tool(
            "app_act",
            json!({
                "app": "app-1",
                "actions": [{"kind": "click", "target": "@obs-1:e1"}]
            }),
        ),
        text("blocked"),
    ])
    .await;
    let CommandCall::ProviderAdd(mut vision_provider) = provider_add(base) else {
        unreachable!();
    };
    vision_provider.declarations[0] = declared_model(
        "test-model",
        128_000,
        8_192,
        true,
        true,
        ThinkingOverride::Disabled,
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::ProviderAdd(vision_provider),
    )
    .await;
    enable_local_app_control(&mut socket).await;

    let created = command(&mut socket, Id::new(), add_bot("Neha", None)).await;
    let hosted_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let hosted_chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let (local_computer, machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(114)).await;
    let (local_bot_id, _local_chat) = local_bot(&mut socket, local_computer, "LocalDesk").await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: local_computer,
            policy: neha::record::LocalExecutionPolicy::Allow,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerGrantAdd {
            computer: local_computer,
            bot: hosted_bot,
        },
    )
    .await;
    let mut device = local_daemon(&running, &machine, local_computer, true, true).await;
    wait_online(&mut socket, local_computer).await;
    seed_local_app_target(
        &running,
        local_computer,
        hosted_bot,
        "WeChat",
        "com.tencent.xinwechat",
    );
    grant_local_app(
        &running,
        local_computer,
        "WeChat",
        "com.tencent.xinwechat",
        false,
    );

    // Turn 1: `app_act` on the granted Local Computer forwards `Some(screen_generation)`.
    let expected_gen = running
        .test_fields()
        .state
        .read()
        .unwrap()
        .screen_generation(local_computer, hosted_bot);
    let run1 = run_of(&submit(&mut socket, hosted_chat, "click ok", None).await);
    let (id, screen_generation) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::Action {
                id,
                action:
                    neha_computer::channel::WireAction::Screen {
                        command: ScreenCommand::AppAct { .. },
                    },
                screen_generation,
                ..
            } => break (id, screen_generation),
            HostFrame::QueryPermissions | HostFrame::ScreenClose { .. } => {}
            other => panic!("expected granted AppAct frame, got {other:?}"),
        }
    };
    assert_eq!(
        screen_generation,
        Some(expected_gen),
        "granted Local app_act must forward the target Computer's screen_generation"
    );
    reply_action(&mut device, id, ActionStatus::Succeeded, "clicked").await;
    let done1 = wait_run(&mut socket, run1).await;
    assert_eq!(done1["status"], "succeeded", "{done1}");
    assert_eq!(done1["actions"][0]["status"], "succeeded");

    // Turn 2: User opens a viewer on the Local Computer and claims control ->
    // granted Local `app_act` is refused cleanly and never reaches the daemon.
    let mut viewer = open_viewer(&running, local_bot_id, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected control mode on claim, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    let run2 = run_of(&submit(&mut socket, hosted_chat, "click while controlled", None).await);
    let done2 = wait_run(&mut socket, run2).await;
    assert_eq!(done2["status"], "succeeded", "{done2}");
    assert_eq!(done2["actions"][0]["status"], "failed");
    let refusal = done2["actions"][0]["output"].as_str().unwrap_or_default();
    assert!(
        refusal.contains("holds control"),
        "expected User-control refusal, got: {refusal}"
    );

    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
