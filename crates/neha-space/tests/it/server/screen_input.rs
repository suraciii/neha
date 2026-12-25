//! Screen input delivery and stale-observation guards.

use std::collections::BTreeMap;

use super::*;

// A coalesced pointer move is checked when it would leave, not when the viewer
// sent it: a release in between drops the pending move instead of moving the
// desktop after the control ended.
#[tokio::test]
async fn a_pending_pointer_move_is_not_sent_after_a_release() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_pointer_interval(&running, Duration::from_millis(1_000));
    let (mut socket, token) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut controller = open_viewer(&running, bot, &token).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut controller).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut controller, true).await;

    let watcher = open_viewer(&running, bot, &token).await;
    let (watcher_session, _) = next_screen_open(&mut device).await;

    // One move goes at once; the next is coalesced and waits for the interval.
    send_viewer(
        &mut controller,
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
        &mut controller,
        json!({"type": "input", "event": {"kind": "pointer", "x": 300, "y": 400}}),
    )
    .await;
    // A heartbeat is answered only after every frame before it was handled,
    // so the reply proves the move is now waiting for its interval.
    controller
        .send(Message::Ping(Vec::new().into()))
        .await
        .unwrap();
    match tokio::time::timeout(Duration::from_secs(5), controller.next()).await {
        Ok(Some(Ok(Message::Pong(_)))) => {}
        other => panic!("expected the heartbeat's reply, got {other:?}"),
    }
    let view = running.test_fields().screens;
    assert!(
        view.release(&watcher_session).is_some(),
        "the account's other session gives the screen back"
    );
    assert!(!view.controls(&session));
    drop(watcher);

    // The waiting move's interval passes; it must never reach the Computer.
    tokio::time::sleep(Duration::from_millis(1_050)).await;
    expect_no_control(&mut device).await;

    controller.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

/// Saves one Vault entry for the signed-in account and returns its identifier.
async fn save_vault(socket: &mut Socket, set: VaultSet) -> Id {
    let saved = command(socket, Id::new(), CommandCall::VaultSet(set)).await;
    id_of(&saved["entry"])
}

/// Sends one Vault fill and returns the refusal frame the viewer reads.
async fn refuse_vault_fill(viewer: &mut Socket, entry: &str, field: &str) -> Value {
    send_viewer(
        viewer,
        json!({"type": "vault_fill", "entry": entry, "field": field}),
    )
    .await;
    next_viewer_text(viewer).await
}

/// Asserts a completed fill sent the viewer no frame before a heartbeat's
/// answer, so no frame can have carried the value back.
async fn expect_no_viewer_reply(viewer: &mut Socket) {
    viewer.send(Message::Ping(Vec::new().into())).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(5), viewer.next()).await {
        Ok(Some(Ok(Message::Pong(_)))) => {}
        Ok(Some(Ok(Message::Text(text)))) => {
            panic!("the viewer received a frame for a completed fill: {text}")
        }
        other => panic!("expected the heartbeat's reply, got {other:?}"),
    }
}

// A vault fill types one field of the signed-in owner's own Vault entry into
// the controlled screen: the password reaches the Computer as one text event,
// the public username fills without opening the sealed bytes, and the value
// never comes back to the viewer or enters the Record, the state, or the disk.
#[tokio::test]
async fn a_vault_fill_types_the_owners_secret_without_returning_it() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let password = "Vault-Pass-741852!";
    let username = "ada@example.test";
    // The entry shares with no Bot: the owner fills it as its owner, without a
    // Bot permission.
    let login = save_vault(
        &mut socket,
        VaultSet {
            kind: VaultKind::Secret,
            name: "bank".to_owned(),
            label: "Bank".to_owned(),
            hint: "Bank sign-in".to_owned(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Login),
            schema: None,
            values: Some(BTreeMap::from([
                ("url".to_owned(), json!("https://bank.example.test")),
                ("username".to_owned(), json!(username)),
            ])),
            secrets: Some(BTreeMap::from([(
                "password".to_owned(),
                password.to_owned().into(),
            )])),
            bots: Some(VaultBots::Chosen(Vec::new())),
        },
    )
    .await;

    let mut viewer = open_viewer(&running, bot, &token).await;
    let (session, _) = next_screen_open(&mut device).await;
    let capabilities = next_viewer_capabilities(&mut viewer).await;
    assert_eq!(
        capabilities["vault_fill"],
        json!(true),
        "a text-capable daemon accepts a Vault fill: {capabilities}"
    );
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // Another viewer of the same screen does not hold control.
    let mut watcher = open_viewer(&running, bot, &token).await;
    next_screen_open(&mut device).await;

    send_viewer(
        &mut viewer,
        json!({"type": "vault_fill", "entry": "bank", "field": "password"}),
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
                ControlEvent::Text {
                    text: password.to_owned(),
                }
            );
        }
        other => panic!("expected the Vault text event, got {other:?}"),
    }
    expect_no_viewer_reply(&mut viewer).await;

    // The public username fills from the public values even when the sealed
    // row cannot be opened: a public field never unseals the entry.
    corrupt_named_generation(&running, login).await;
    send_viewer(
        &mut viewer,
        json!({"type": "vault_fill", "entry": "bank", "field": "username"}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control { event, .. } => {
            assert_eq!(
                event,
                ControlEvent::Text {
                    text: username.to_owned(),
                }
            );
        }
        other => panic!("expected the public username event, got {other:?}"),
    }

    // A viewer without control cannot ask the Space to fill anything, and the
    // sealed password, now unreadable, is refused safely.
    let refused = refuse_vault_fill(&mut watcher, "bank", "password").await;
    assert_eq!(
        refused["code"],
        json!("not_controlling"),
        "a watcher does not control the screen: {refused}"
    );
    assert_no_plaintext("a viewer refusal", password, std::slice::from_ref(&refused));
    let failed = refuse_vault_fill(&mut viewer, "bank", "password").await;
    assert_eq!(
        failed["code"],
        json!("vault_fill_failed"),
        "an unreadable sealed password is refused: {failed}"
    );
    assert_no_plaintext("a failed fill", password, std::slice::from_ref(&failed));
    expect_no_control(&mut device).await;

    // The value never enters the Record, the state, a listing, or disk.
    let events = live_record(&running).await;
    let event_values: Vec<Value> = events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert_no_plaintext("the Record", password, &event_values);
    let listing = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert_no_plaintext("a Vault listing", password, std::slice::from_ref(&listing));
    let state = format!("{:?}", *running.test_fields().state.read().unwrap());
    assert!(
        !state.contains(password),
        "the Space state carries the plaintext value: {state}"
    );
    assert_not_on_disk(&running.server_home(), password);

    watcher.close(None).await.ok();
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A vault fill types only an eligible field of the signed-in owner's own
// persistent entry: multiline and file secrets, absent or empty secrets,
// another owner's entry, and an unknown field are all refused value-free
// without sending input or ending the watch.
#[tokio::test]
async fn a_vault_fill_refuses_fields_it_may_not_type() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let private_key = "-----BEGIN KEY-----\nline\n-----END KEY-----";
    save_vault(
        &mut socket,
        VaultSet {
            kind: VaultKind::Secret,
            name: "prod-ssh".to_owned(),
            label: "Prod SSH".to_owned(),
            hint: "Prod host".to_owned(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Ssh),
            schema: None,
            values: Some(BTreeMap::from([
                ("host".to_owned(), json!("10.0.0.1")),
                ("username".to_owned(), json!("ubuntu")),
            ])),
            secrets: Some(BTreeMap::from([(
                "private_key".to_owned(),
                private_key.to_owned().into(),
            )])),
            bots: Some(VaultBots::Chosen(Vec::new())),
        },
    )
    .await;

    // An optional secret the owner left empty is absent from the sealed
    // fields, and a fill of it is refused like a missing value.
    let custom_password = "Custom-Pass-111!";
    save_vault(
        &mut socket,
        VaultSet {
            kind: VaultKind::Secret,
            name: "custom".to_owned(),
            label: "Custom".to_owned(),
            hint: "Custom sign-in".to_owned(),
            value: None,
            template: None,
            schema: Some(Box::new(neha::vault::VaultSchema::new(
                vec![
                    neha::vault::VaultFieldSpec::secret_text("password", "Password"),
                    neha::vault::VaultFieldSpec::secret_text("pin", "PIN"),
                ],
                vec!["password".to_owned()],
            ))),
            values: None,
            secrets: Some(BTreeMap::from([(
                "password".to_owned(),
                custom_password.to_owned().into(),
            )])),
            bots: Some(VaultBots::Chosen(Vec::new())),
        },
    )
    .await;

    // A schema-less entry is its one sealed `value`, and no other field.
    let legacy_secret = "Legacy-Single-Value-789";
    save_vault(
        &mut socket,
        VaultSet {
            kind: VaultKind::Secret,
            name: "legacy".to_owned(),
            label: "Legacy".to_owned(),
            hint: "Legacy value".to_owned(),
            value: Some(legacy_secret.to_owned().into()),
            template: None,
            schema: None,
            values: None,
            secrets: None,
            bots: Some(VaultBots::Chosen(Vec::new())),
        },
    )
    .await;

    // Another account's entry under the same name is never reachable.
    let bob_secret = "Bob-Only-Secret-456!";
    let (_bob, bob_token) = add_joined_member(&running, "Bob").await;
    let mut bob = open_socket(&running, &bob_token).await;
    save_vault(
        &mut bob,
        VaultSet {
            kind: VaultKind::Secret,
            name: "bob-login".to_owned(),
            label: "Bob's bank".to_owned(),
            hint: "Bob's sign-in".to_owned(),
            value: None,
            template: Some(neha::vault::VaultTemplate::Login),
            schema: None,
            values: Some(BTreeMap::from([
                ("url".to_owned(), json!("https://bob.example.test")),
                ("username".to_owned(), json!("bob@example.test")),
            ])),
            secrets: Some(BTreeMap::from([(
                "password".to_owned(),
                bob_secret.to_owned().into(),
            )])),
            bots: Some(VaultBots::Chosen(Vec::new())),
        },
    )
    .await;
    bob.close(None).await.unwrap();

    let mut viewer = open_viewer(&running, bot, &token).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // The schema-less value fills under its one field key.
    send_viewer(
        &mut viewer,
        json!({"type": "vault_fill", "entry": "legacy", "field": "value"}),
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
                ControlEvent::Text {
                    text: legacy_secret.to_owned(),
                }
            );
        }
        other => panic!("expected the legacy value filled, got {other:?}"),
    }

    for (entry, field, secret) in [
        ("prod-ssh", "private_key", private_key),
        ("custom", "pin", custom_password),
        ("bob-login", "password", bob_secret),
        ("missing-entry", "value", legacy_secret),
        ("legacy", "other", legacy_secret),
    ] {
        let refused = refuse_vault_fill(&mut viewer, entry, field).await;
        assert_eq!(
            refused["code"],
            json!("vault_fill_failed"),
            "{entry}.{field} is refused: {refused}"
        );
        assert_no_plaintext(
            "a Vault fill refusal",
            secret,
            std::slice::from_ref(&refused),
        );
    }
    expect_no_control(&mut device).await;

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// Text is one event to a daemon that takes it; empty, oversized, or control
// character text is refused with a reason without ending the watch or
// forwarding anything.
#[tokio::test]
async fn text_input_reaches_a_text_capable_computer_and_invalid_text_is_refused() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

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
        json!({"type": "input", "event": {"kind": "text", "text": "hello\n\tworld"}}),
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
                ControlEvent::Text {
                    text: "hello\n\tworld".to_owned(),
                }
            );
        }
        other => panic!("expected the text event, got {other:?}"),
    }

    for (invalid, label) in [
        ("", "empty"),
        ("\0", "nul"),
        ("a\rb", "carriage return"),
        ("a\u{1b}b", "escape"),
    ] {
        send_viewer(
            &mut viewer,
            json!({"type": "input", "event": {"kind": "text", "text": invalid}}),
        )
        .await;
        let refused = next_viewer_text(&mut viewer).await;
        assert_eq!(
            refused["code"], "invalid_input",
            "{label} text is refused: {refused:?}"
        );
        assert!(refused["error"].is_string(), "{refused:?}");
    }
    let long = "a".repeat(neha_computer::channel::MAX_CONTROL_TEXT_CHARS + 1);
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "text", "text": long}}),
    )
    .await;
    assert_eq!(
        next_viewer_text(&mut viewer).await["code"],
        "invalid_input",
        "text over the character bound is refused"
    );

    // Nothing invalid reached the Computer and the watch still controls: the
    // pointer after every refusal is the next event the Computer sees.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 7, "y": 8}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            session: sent,
            event,
            ..
        } => {
            assert_eq!(sent, session);
            assert_eq!(event, ControlEvent::Pointer { x: 7, y: 8 });
        }
        other => panic!("expected the surviving pointer, got {other:?}"),
    }

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A wheel event is bounded on both axes, keeps a horizontal-only scroll, and
// a wheel that turns neither way is not forwarded.
#[tokio::test]
async fn horizontal_wheel_is_bounded_and_zero_axes_are_not_forwarded() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    for (sent, expected) in [
        (
            json!({"kind": "wheel", "delta": 25, "dx": -25}),
            ControlEvent::Wheel { delta: 10, dx: -10 },
        ),
        (
            json!({"kind": "wheel", "delta": 0, "dx": 7}),
            ControlEvent::Wheel { delta: 0, dx: 7 },
        ),
        (
            json!({"kind": "wheel", "delta": -40}),
            ControlEvent::Wheel { delta: -10, dx: 0 },
        ),
    ] {
        send_viewer(&mut viewer, json!({"type": "input", "event": sent})).await;
        match next_control(&mut device).await {
            HostFrame::Control {
                session: got,
                event,
                ..
            } => {
                assert_eq!(got, session);
                assert_eq!(event, expected);
            }
            other => panic!("expected the bounded wheel, got {other:?}"),
        }
    }

    // A wheel with both axes zero sends nothing; the pointer after it is the
    // next control frame the Computer reads.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "wheel", "delta": 0, "dx": 0}}),
    )
    .await;
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 5, "y": 6}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control { event, .. } => {
            assert_eq!(event, ControlEvent::Pointer { x: 5, y: 6 });
        }
        other => panic!("expected the pointer after the zero wheel, got {other:?}"),
    }

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A Computer that refuses one input event says why: the viewer reads the
// reason, keeps its control, and its next event still reaches the Computer.
#[tokio::test]
async fn a_rejected_input_keeps_the_screen_session() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    send_device(
        &mut device,
        DeviceFrame::ControlRejected {
            session: session.clone(),
            reason: "this desktop does not take that key".to_owned(),
        },
    )
    .await;
    assert_eq!(
        next_viewer_text(&mut viewer).await,
        json!({"error": "this desktop does not take that key", "code": "input_rejected"})
    );

    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 9, "y": 10}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            session: sent,
            event,
            ..
        } => {
            assert_eq!(sent, session);
            assert_eq!(event, ControlEvent::Pointer { x: 9, y: 10 });
        }
        other => panic!("expected the next input after the refusal, got {other:?}"),
    }

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A terminal client gives the account's screen back without a viewer of its
// own: the viewer still connected learns its keyboard and mouse no longer
// reach the desktop, and a move it had waiting is dropped rather than sent
// after the control ended.
#[tokio::test]
async fn a_release_from_a_terminal_client_tells_the_viewer_and_drops_its_pending_move() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_pointer_interval(&running, Duration::from_millis(1_500));
    let (mut socket, token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &token).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // One move goes at once; the next is coalesced and waits for the interval.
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
        json!({"type": "input", "event": {"kind": "pointer", "x": 300, "y": 400}}),
    )
    .await;
    // A heartbeat is answered only after every frame before it was handled,
    // so the reply proves the move is now waiting for its interval.
    viewer.send(Message::Ping(Vec::new().into())).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(5), viewer.next()).await {
        Ok(Some(Ok(Message::Pong(_)))) => {}
        other => panic!("expected the heartbeat's reply, got {other:?}"),
    }

    let account = {
        let state = running.test_fields().state.read().unwrap();
        *state.users.keys().next().expect("the Space has an Admin")
    };
    assert!(
        running
            .test_fields()
            .screens
            .release_held(computer, bot, account)
            .is_some(),
        "the account held the screen"
    );
    expect_control_state(&mut viewer, false).await;
    assert!(
        !running.test_fields().screens.controls(&session),
        "the viewer no longer controls its screen"
    );

    // The waiting move's interval passes; it must never reach the Computer.
    tokio::time::sleep(Duration::from_millis(1_550)).await;
    expect_no_control(&mut device).await;

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A key-up the bounded Computer queue cannot take ends the input session: the
// Space gives the screen back and tells the viewer, instead of reporting a
// delivery it never made.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_on_a_key_up_ends_the_input_session() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &token).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // The writer stops on an Action, then the queue fills to its bound: a
    // key-up has nowhere to go.
    let (reached, release_writer) =
        neha_space::test_support::server::pause_writer_for_test(computer);
    let link = running
        .test_fields()
        .links
        .link(computer)
        .expect("the Computer's channel is up");
    let waiting = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            link.act(
                1,
                bot,
                Action::Shell {
                    command: "true".to_owned(),
                },
                None,
                &Default::default(),
                &[],
            )
            .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the writer waits on the Action");
    while link.notify(HostFrame::Ping) {}

    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "key", "keysym": 65505, "pressed": false}}),
    )
    .await;
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the viewer is told its input session ended");
    assert_eq!(told, json!({"type": "control", "controlled": false}));
    assert!(
        link.is_closed(),
        "a key the queue cannot take closes the channel instead of pretending"
    );
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .is_none(),
        "the input session's control ended"
    );
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(changes[1]["session"], json!(session));

    release_writer.notify_one();
    let _ = tokio::time::timeout(Duration::from_secs(5), waiting).await;
    let mut reconnected = connect_worker(&running, &tokens, computer).await;
    assert!(
        tokio::time::timeout(
            Duration::from_millis(500),
            next_control_mode(&mut reconnected)
        )
        .await
        .is_err(),
        "a free screen is not restated as held"
    );

    reconnected.close(None).await.ok();
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A coalesced pointer move the bounded queue cannot flush must not swallow the
// key that follows it: the Space ends the input session, records the release,
// and tells the viewer, instead of leaving the desktop holding a key the User
// already released.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_on_the_pointer_flush_ends_the_input_session() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &token).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // The key press reaches the desktop: the worker holds it down now.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "key", "keysym": 65505, "pressed": true}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            event: ControlEvent::Key { keysym, pressed },
            ..
        } => {
            assert_eq!(keysym, 65505);
            assert!(pressed);
        }
        other => panic!("expected the key press, got {other:?}"),
    }
    // One pointer move goes at once, and the next waits as the coalesced
    // position the key-up has to flush before it.
    running
        .test_fields()
        .screens
        .set_pointer_interval(Duration::from_secs(5));
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 10, "y": 20}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            event: ControlEvent::Pointer { .. },
            ..
        } => {}
        other => panic!("expected the pointer move, got {other:?}"),
    }
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 30, "y": 40}}),
    )
    .await;

    // The writer stops on an Action, then the queue fills to its bound: the
    // flush of the waiting pointer has nowhere to go.
    let (reached, release_writer) =
        neha_space::test_support::server::pause_writer_for_test(computer);
    let link = running
        .test_fields()
        .links
        .link(computer)
        .expect("the Computer's channel is up");
    let waiting = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            link.act(
                1,
                bot,
                Action::Shell {
                    command: "true".to_owned(),
                },
                None,
                &Default::default(),
                &[],
            )
            .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the writer waits on the Action");
    while link.notify(HostFrame::Ping) {}

    // The key-up cannot be flushed, so the input session ends whole: the
    // viewer is told, and the record keeps the end.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "key", "keysym": 65505, "pressed": false}}),
    )
    .await;
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the viewer is told its input session ended");
    assert_eq!(told, json!({"type": "control", "controlled": false}));
    assert!(
        link.is_closed(),
        "a key the queue cannot take closes the channel instead of pretending"
    );
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .is_none(),
        "the input session's control ended"
    );
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(changes[1]["session"], json!(session));

    // The reconnect restates nothing: the screen is free, and the worker puts
    // up what the ended channel still held.
    release_writer.notify_one();
    let _ = tokio::time::timeout(Duration::from_secs(5), waiting).await;
    let mut reconnected = connect_worker(&running, &tokens, computer).await;
    assert!(
        tokio::time::timeout(
            Duration::from_millis(500),
            next_control_mode(&mut reconnected)
        )
        .await
        .is_err(),
        "a free screen is not restated as held"
    );

    reconnected.close(None).await.ok();
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A coalesced pointer move the bounded queue cannot take is still dropped on
// its own: pointer motion holds no key or button, so it ends no session.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_that_drops_a_coalesced_pointer_move_keeps_the_session() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &token).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // One move goes now and the next waits inside the interval; the writer
    // then stops and the queue fills before the waiting move is due.
    running
        .test_fields()
        .screens
        .set_pointer_interval(Duration::from_millis(200));
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 10, "y": 20}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            event: ControlEvent::Pointer { .. },
            ..
        } => {}
        other => panic!("expected the pointer move, got {other:?}"),
    }
    let (reached, release_writer) =
        neha_space::test_support::server::pause_writer_for_test(computer);
    let link = running
        .test_fields()
        .links
        .link(computer)
        .expect("the Computer's channel is up");
    let waiting = tokio::spawn({
        let link = Arc::clone(&link);
        async move {
            link.act(
                1,
                bot,
                Action::Shell {
                    command: "true".to_owned(),
                },
                None,
                &Default::default(),
                &[],
            )
            .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the writer waits on the Action");
    while link.notify(HostFrame::Ping) {}
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 30, "y": 40}}),
    )
    .await;

    // The waiting move comes due with the queue still full and is dropped; it
    // holds nothing, so the session keeps the screen.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !link.is_closed(),
        "a dropped pointer move needs no control notice"
    );
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .is_some(),
        "the input session keeps its control"
    );
    assert!(
        running.test_fields().screens.controls(&session),
        "the session still routes input"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), next_viewer_text(&mut viewer))
            .await
            .is_err(),
        "the viewer is not told its control ended"
    );

    release_writer.notify_one();
    // Drain the queued Action frame now that the writer is unblocked, then
    // abort the waiting `link.act(...)` task (the fake device does not send a
    // `DeviceFrame::Result`, so awaiting it would burn a 5-second timeout).
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(next_host_frame(&mut device).await, HostFrame::Action { .. }) {
                break;
            }
        }
    })
    .await
    .expect("the unblocked writer delivers the queued Action frame");
    waiting.abort();
    let _ = waiting.await;
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A claim whose record write fails acknowledges nothing and tells the Computer
// nothing: the live lease stays free, and the retry records the one claim the
// release then settles.
#[tokio::test(flavor = "multi_thread")]
async fn a_claim_the_record_refuses_leaves_the_screen_free_for_a_retry() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool(
            "request_control",
            json!({"reason": "Sign in to the bank, then tell me."}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    let run = run_of(&submit(&mut socket, chat, "sign in", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    let request: Id = serde_json::from_value(shown["waiting"]["request"].clone())
        .expect("the request names its identity");
    command(
        &mut socket,
        Id::new(),
        CommandCall::ControlDecide {
            run,
            request,
            take_control: true,
        },
    )
    .await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;

    // The record refuses the claim: the viewer reads an error, the live screen
    // stays free, and the Computer is told nothing.
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test("screen.control:");
    claim(&mut viewer).await;
    let refused = next_viewer_text(&mut viewer).await;
    assert!(
        refused.get("error").is_some(),
        "a refused append is no acknowledgement: {refused}"
    );
    assert!(
        !running.test_fields().screens.controlled(computer, bot),
        "the failed claim holds nothing"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), next_host_frame(&mut device))
            .await
            .is_err(),
        "the Computer hears no unrecorded change"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(
        shown["waiting"]["reason"], "control_request",
        "the accepted request still waits for the claim: {shown}"
    );
    assert_eq!(shown["waiting"]["answer"], "take_control");
    assert_eq!(
        screen_control_events(&running).await.len(),
        0,
        "the failed claim recorded nothing"
    );

    // The retry records the one claim, and the release then wakes the run.
    claim(&mut viewer).await;
    expect_control_state(&mut viewer, true).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let changes = screen_control_events(&running).await;
    assert_eq!(changes.len(), 2, "one claim and one release: {changes:?}");
    assert_eq!(changes[0]["action"], "claimed");
    assert_eq!(changes[0]["session"], json!(session));
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(
        run_events(&running, run, EventKind::RunResumed).await.len(),
        1,
        "one release resumes the run"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A release whose record write fails changes nothing: the screen stays held,
// the waiting run is not woken, and the retry records one release that wakes
// it.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_the_record_refuses_keeps_the_screen_held_for_a_retry() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        // The second run's reply is refused while the User holds the screen.
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    let run = run_of(&submit(&mut socket, chat, "look again", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(
        shown["waiting"]["reason"], "control",
        "the run stands aside while the screen is held: {shown}"
    );

    // The record refuses the release: no acknowledgement, the screen stays
    // held, and the waiting run is not woken.
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test("screen.control:");
    release(&mut viewer).await;
    let refused = next_viewer_text(&mut viewer).await;
    assert!(
        refused.get("error").is_some(),
        "a refused append is no acknowledgement: {refused}"
    );
    let held = running
        .test_fields()
        .screens
        .held_screen(computer, bot)
        .expect("the screen stays held");
    assert!(held.controlled, "the screen still routes its User's input");
    assert_eq!(
        screen_control_events(&running).await.len(),
        1,
        "only the claim is recorded"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(300), next_host_frame(&mut device))
            .await
            .is_err(),
        "the Computer hears no unrecorded end"
    );
    wait_status(&mut socket, run, "waiting").await;

    // The retry records the one release and wakes the run.
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let changes = screen_control_events(&running).await;
    assert_eq!(changes.len(), 2, "one claim and one release: {changes:?}");
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(
        run_events(&running, run, EventKind::RunResumed).await.len(),
        1,
        "one release resumes the run"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A paired-but-faulty Computer cannot make an unrelated action carry a
// picture: a text-only run reads no image, and the record keeps no digest.
#[tokio::test(flavor = "multi_thread")]
async fn a_non_screenshot_result_never_reaches_a_text_only_run_as_a_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "true"})),
        text("done"),
    ])
    .await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, false).await;

    let run = run_of(&submit(&mut socket, chat, "run it", None).await);
    // The faulty Computer answers a shell command with a valid JPEG.
    let (id, action) = match next_host_frame(&mut device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected an action, got {other:?}"),
    };
    assert!(matches!(action, WireAction::Shell { .. }), "{action:?}");
    send_device(
        &mut device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("done"),
            picture: Some(worker_picture()),
        },
    )
    .await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let finished = events
        .iter()
        .find(|event| event.kind == EventKind::ActionFinished && event.data["run"] == json!(run))
        .expect("the action finished");
    assert_eq!(
        finished.data["image"],
        json!(null),
        "a non-screenshot result records no picture"
    );
    let requests = recorded.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .all(|request| !serde_json::to_string(request)
                .unwrap()
                .contains("image_url")),
        "a text-only Model receives no picture: {requests:?}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A whole take-control cycle between two Model decisions: the reply the
// Provider was composing still asks a click from the picture the run saw
// before the User changed the screen. No wait was recorded when the cycle
// started, so the durable handoff generation is what refuses the click at
// dispatch.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_from_a_picture_the_user_changed_never_reaches_the_computer() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        // The second run looks once, then the Provider holds its next reply
        // until the User has taken the screen and given it back.
        tool("screenshot", json!({})),
        hold_tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        // The run resumes after the stale click and looks again before it
        // acts.
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // The run looks at the screen and the Provider holds the reply that will
    // click from that picture.
    let run = run_of(&submit(&mut socket, chat, "look again", None).await);
    let action = answer_screen_picture(&mut device).await;
    assert!(
        matches!(action, WireAction::Screen { .. }),
        "the run looks at the screen first"
    );
    wait_for_requests(&recorded, 2).await;
    wait_status(&mut socket, run, "running").await;
    assert_eq!(
        started_actions(&running, run).await.len(),
        1,
        "only the screenshot has run so far"
    );

    // The User takes the screen, changes the desktop, and gives it back while
    // the reply is still in flight.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 100, "y": 120}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            event: ControlEvent::Pointer { .. },
            ..
        } => {}
        other => panic!("expected the User's pointer move, got {other:?}"),
    }
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }

    // The held reply arrives with a click from the old picture: it never
    // starts, the run stands aside, and the resumed run takes a fresh picture
    // before it decides again.
    gates[0].open();
    let action = answer_screen_picture(&mut device).await;
    assert!(
        matches!(action, WireAction::Screen { .. }),
        "the resumed run takes a fresh screenshot before it acts: {action:?}"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let started: Vec<String> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        started,
        ["screenshot", "screenshot"],
        "the click on the old picture never starts; only looks do: {started:?}"
    );
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(waits.len(), 1, "the run stood aside once: {waits:?}");
    assert_eq!(waits[0].data["reason"], "control");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1, "the release resumes the run: {resumed:?}");
    assert!(
        resumed[0].data["instruction"]
            .as_str()
            .is_some_and(|text| text.contains("take a fresh screenshot")),
        "the run resumes with the fresh-observation instruction: {resumed:?}"
    );
    let steps = run_events(&running, run, EventKind::RunStep).await;
    let skipped: Vec<&Value> = steps
        .iter()
        .filter_map(|event| event.data["skipped"].as_array())
        .flatten()
        .collect();
    assert!(
        skipped.iter().any(|skip| skip["text"]
            .as_str()
            .is_some_and(|text| text.contains("Take a fresh screenshot"))),
        "the click is recorded as not run: {steps:?}"
    );
    {
        // The instruction reaches the first request the resumed run makes.
        let requests = recorded.lock().unwrap();
        assert!(
            requests
                .iter()
                .any(|request| request_text(request).contains("take a fresh screenshot")),
            "a request after the resume asks the Bot to observe the screen"
        );
    }

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// The decision binding lives in the record: the card and the reply carry the
// observation the Model decided from, so a restart between the claim and the
// approval resumes the same stale refusal.
#[tokio::test(flavor = "multi_thread")]
async fn a_two_call_reply_never_clicks_from_the_picture_it_took() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        // The second run looks once, then the Provider holds its next reply, a
        // picture and a click in one decision, until the User has taken the
        // screen and given it back.
        tool("screenshot", json!({})),
        hold_tools(&[
            ("screenshot", json!({})),
            (
                "screen_act",
                act(json!({"kind": "left_click", "x": 10, "y": 20})),
            ),
        ]),
        // The resume looks again; a later decision clicks from that picture.
        tool("screenshot", json!({})),
        tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // The run looks at the screen, and the Provider holds the two-call reply.
    let run = run_of(&submit(&mut socket, chat, "look again", None).await);
    answer_screen_picture(&mut device).await;
    wait_for_requests(&recorded, 2).await;
    wait_status(&mut socket, run, "running").await;
    assert_eq!(
        started_actions(&running, run).await.len(),
        1,
        "only the first look has run so far"
    );

    // The User takes the screen, changes the desktop, and gives it back while
    // the reply is still in flight.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 100, "y": 120}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            event: ControlEvent::Pointer { .. },
            ..
        } => {}
        other => panic!("expected the User's pointer move, got {other:?}"),
    }
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }

    // The held reply arrives: its screenshot runs, and its click is stale
    // because the Model decided before seeing the picture. Nothing else of the
    // reply reaches the Computer.
    gates[0].open();
    let shot = answer_screen_picture(&mut device).await;
    assert!(
        matches!(shot, WireAction::Screen { .. }),
        "the held reply's screenshot runs: {shot:?}"
    );
    // The resume looks again, and a later decision's click reaches the desktop.
    answer_screen_picture(&mut device).await;
    let click = answer_screen_text(&mut device, "clicked").await;
    assert!(
        matches!(
            click,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Pointer { .. },
            }
        ),
        "the later decision's click reaches the Computer: {click:?}"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let started: Vec<(i64, String)> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| {
            (
                event.data["step"].as_i64().unwrap_or_default(),
                event.data["tool"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        started,
        [
            (1, "screenshot".to_owned()),
            (2, "screenshot".to_owned()),
            (3, "screenshot".to_owned()),
            (4, "screen_act".to_owned()),
        ],
        "only the look runs inside the refused reply; a later decision clicks: {started:?}"
    );
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(waits.len(), 1, "the run stood aside once: {waits:?}");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1);
    let steps = run_events(&running, run, EventKind::RunStep).await;
    let skipped: Vec<&Value> = steps
        .iter()
        .filter_map(|event| event.data["skipped"].as_array())
        .flatten()
        .collect();
    assert!(
        skipped.iter().any(|skip| skip["text"]
            .as_str()
            .is_some_and(|text| text.contains("Take a fresh screenshot"))),
        "the click the reply took from its own picture is recorded as not run: {steps:?}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A first reply whose screen changed hands while the Model prepared it must
// not input: the run has no picture, so its decision binds the generation the
// request began at, and the two handoffs make the reply stale.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_reply_is_stale_after_a_handoff_while_it_waited() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        // The first reply is held while the User takes the screen and gives it
        // back, then asks to click.
        hold_tools(&[(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        )]),
        // The resume looks again before it acts.
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // The Bot starts its first decision with no picture and no handoff.
    let run = run_of(&submit(&mut socket, chat, "click it", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    // The User takes the screen, changes the desktop, and gives it back while
    // the reply is in flight.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled,
            generation,
            ..
        } => {
            assert!(controlled);
            assert_eq!(generation, 1, "the claim is the screen's first handoff");
        }
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 100, "y": 120}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            event: ControlEvent::Pointer { .. },
            ..
        } => {}
        other => panic!("expected the User's pointer move, got {other:?}"),
    }
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled,
            generation,
            ..
        } => {
            assert!(!controlled);
            assert_eq!(generation, 2, "the release is the screen's second handoff");
        }
        other => panic!("expected the control to end, got {other:?}"),
    }

    // The held reply arrives with a click the handoff invalidated: it never
    // starts, the run stands aside, and its resume looks before it acts.
    gates[0].open();
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let started: Vec<String> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        started,
        ["screenshot"],
        "the stale first reply's click never starts: {started:?}"
    );
    let replies = run_events(&running, run, EventKind::RunReply).await;
    assert_eq!(
        replies[0].data["decision"],
        json!(0),
        "the reply records the generation its decision began at: {replies:?}"
    );
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(waits.len(), 1, "the run stood aside once: {waits:?}");
    assert_eq!(waits[0].data["reason"], "control");
    assert_eq!(
        waits[0].data["decision"],
        json!(0),
        "the wait parks the decision the handoff made stale: {waits:?}"
    );
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1, "the free screen resumes the run once");
    assert!(
        resumed[0].data["instruction"]
            .as_str()
            .is_some_and(|text| text.contains("take a fresh screenshot")),
        "the resume asks the Bot to look again: {resumed:?}"
    );
    let steps = run_events(&running, run, EventKind::RunStep).await;
    let skipped: Vec<&Value> = steps
        .iter()
        .filter_map(|event| event.data["skipped"].as_array())
        .flatten()
        .collect();
    assert!(
        skipped.iter().any(|skip| skip["text"]
            .as_str()
            .is_some_and(|text| text.contains("Take a fresh screenshot"))),
        "the click is recorded as not run: {steps:?}"
    );
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes.len(), 2, "the claim and the release: {changes:?}");
    viewer.close(None).await.ok();

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A User who takes the screen while a `screen_act` batch runs also stops the
// batch's trailing picture. The whole call is one desktop action, so it must
// not look at a screen that changed hands.
#[tokio::test(flavor = "multi_thread")]
async fn a_takeover_during_a_batch_stops_its_trailing_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool(
            "screen_act",
            json!({"actions": [{"kind": "wait", "ms": 1}], "observe": true}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "wait a moment", None).await);
    // The batch's non-input command reaches the Computer while the screen is
    // free.
    let (id, action) = match next_host_frame(&mut device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected the batch's wait, got {other:?}"),
    };
    assert!(
        matches!(
            action,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Wait { .. }
            }
        ),
        "{action:?}"
    );

    // The User takes the screen before the batch finishes.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    reply_action(&mut device, id, ActionStatus::Succeeded, "waited").await;

    // The trailing picture is refused: the batch fails and the Run stands
    // aside instead of taking a look the User did not grant.
    let waiting = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(waiting["waiting"]["reason"], "control", "{waiting}");
    let finished = run_events(&running, run, EventKind::ActionFinished).await;
    let batch = finished
        .iter()
        .find(|event| event.data["tool"] == json!("screen_act"))
        .expect("the batch's result is recorded");
    assert_eq!(batch.data["status"], "failed", "{batch:?}");
    assert!(
        batch.data["output"]
            .as_str()
            .is_some_and(|text| text.contains("the screen changed hands before the action ran")),
        "the refused batch names why it did not look: {batch:?}"
    );

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A first reply with no handoff behind it acts on the screen as before: the
// generation it names is the one the screen holds.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_reply_with_no_handoff_clicks_as_before() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        text("done"),
    ])
    .await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "click it", None).await);

    let (id, action, generation) = match next_host_frame(&mut device).await {
        HostFrame::Action {
            id,
            action,
            screen_generation,
            ..
        } => (id, action, screen_generation),
        other => panic!("expected the first reply's click, got {other:?}"),
    };
    assert!(
        matches!(
            action,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Pointer { .. },
            }
        ),
        "the click reaches the Computer: {action:?}"
    );
    assert_eq!(
        generation,
        Some(0),
        "the click names the generation its reply was decided from"
    );
    send_device(
        &mut device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("clicked"),
            picture: None,
        },
    )
    .await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let started: Vec<String> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(started, ["screen_act"], "{started:?}");

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A handoff that lands after the loop's generation check but before the
// action's dispatch must not let the old input reach the Computer: the Space's
// final read under the screen's guard refuses it, the run stands aside, and it
// looks again before any later input.
#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_after_the_generation_check_stops_the_input_at_dispatch() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        // The second run looks once, then the Provider holds a reply with two
        // input calls until the test interleaves a claim and a release.
        tool("screenshot", json!({})),
        hold_tools(&[
            (
                "screen_act",
                act(json!({"kind": "left_click", "x": 10, "y": 20})),
            ),
            ("screen_act", act(json!({"kind": "type", "text": "hello"}))),
        ]),
        // The resume looks again; a later decision may act.
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // The run looks once, and the Provider holds its input reply.
    let run = run_of(&submit(&mut socket, chat, "look again", None).await);
    answer_screen_picture(&mut device).await;
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    // The pause point is immediately after the loop's generation check: the
    // check passes while the screen is free, then a whole control cycle
    // completes before the action's dispatch.
    let (reached, release_check) =
        neha_space::test_support::server::pause_after_screen_check_for_test(bot);
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    gates[0].open();
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the run reaches the generation check and pauses");
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }
    release_check.notify_one();

    // The batch never reaches the Computer; the run stands aside before its
    // first command and its resume looks again before any later input.
    let look = answer_screen_picture(&mut device).await;
    assert!(
        matches!(
            look,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            }
        ),
        "the next action to reach the Computer is the fresh look: {look:?}"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let finished = run_events(&running, run, EventKind::ActionFinished).await;
    let click = finished
        .iter()
        .find(|event| event.data["tool"] == json!("screen_act"))
        .expect("the batch's result is recorded");
    assert_eq!(click.data["status"], "failed", "{click:?}");
    assert!(
        click.data["output"]
            .as_str()
            .is_some_and(|text| text.contains("the screen changed hands before the action ran")),
        "the refused batch names why it did not run: {click:?}"
    );
    let started: Vec<String> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        started,
        ["screenshot", "screen_act", "screenshot"],
        "the batch is refused before its first command: {started:?}"
    );
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(waits.len(), 1, "the run stood aside once: {waits:?}");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1, "the free screen resumes the run once");
    viewer.close(None).await.ok();

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A screen input refused at dispatch leaves the run owing a fresh screenshot:
// the next reply's input never reaches the Computer, and only a successful
// screenshot followed by a new decision lets input after it run. The batch's
// first command is a pointer read, so the refusal lands on its second command
// after the test has moved the screen.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_batch_command_stays_refused_until_a_fresh_screenshot() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        // The first reply reads the pointer and then clicks; the test moves
        // the screen after the generation check of the second command.
        tool(
            "screen_act",
            json!({
                "actions": [
                    {"kind": "cursor_position"},
                    {"kind": "left_click", "x": 10, "y": 20},
                ],
                "observe": false,
            }),
        ),
        // Its next reply is another click: the run still owes a fresh look.
        tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 11, "y": 21})),
        ),
        // After the resume the run looks at the screen again, and the click
        // its next decision makes runs.
        tool("screenshot", json!({})),
        tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 12, "y": 22})),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    let run = run_of(&submit(&mut socket, chat, "click it", None).await);

    // The batch's first command reads the pointer; its generation check is
    // made while the screen is free and the test pauses right after it.
    let (id, action) = match next_host_frame(&mut device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected the pointer read, got {other:?}"),
    };
    assert!(
        matches!(
            action,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::CursorPosition,
            }
        ),
        "the batch reads the pointer first: {action:?}"
    );
    let (reached, release_check) =
        neha_space::test_support::server::pause_after_screen_check_for_test(bot);
    reply_action(&mut device, id, ActionStatus::Succeeded, "pointer").await;
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the second command reaches its generation check and pauses");

    // The User takes the screen and gives it back while the second command's
    // check has already passed.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled,
            generation,
            ..
        } => {
            assert!(controlled);
            assert_eq!(generation, 1, "the claim is the screen's first transition");
        }
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled,
            generation,
            ..
        } => {
            assert!(!controlled);
            assert_eq!(generation, 2, "the release is the second transition");
        }
        other => panic!("expected the control to end, got {other:?}"),
    }
    release_check.notify_one();

    // The Computer refuses the click under its own generation check and
    // records what the run now owes; the batch names where it stopped.
    let refused = {
        let mut found = None;
        for _ in 0..500 {
            found = run_events(&running, run, EventKind::ActionFinished)
                .await
                .into_iter()
                .find(|event| event.data["tool"] == json!("screen_act"));
            if found.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        found.expect("the refused batch's result is recorded")
    };
    assert_eq!(refused.data["status"], "failed", "{refused:?}");
    assert_eq!(
        refused.data["observation_required"],
        json!(true),
        "the record keeps the fresh-observation requirement: {refused:?}"
    );
    assert!(
        refused.data["output"].as_str().is_some_and(|text| text
            .contains("Completed 1/2 actions; action 2 (left_click) failed")
            && text.contains("Take a fresh screenshot")),
        "the refusal says where it stopped and what to do next: {refused:?}"
    );

    // The next reply's click is refused before it starts; the run waits, then
    // its resume looks before anything acts.
    let look = answer_screen_picture(&mut device).await;
    assert!(
        matches!(
            look,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            }
        ),
        "the run observes the screen before any later input: {look:?}"
    );

    // The decision after that picture clicks, and the click names the
    // generation the worker heard.
    let (id, action, generation) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::Action {
                id,
                action,
                screen_generation,
                ..
            } => break (id, action, screen_generation),
            HostFrame::ControlMode { .. } => continue,
            other => panic!("expected the later click, got {other:?}"),
        }
    };
    assert!(
        matches!(
            action,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Pointer { .. },
            }
        ),
        "the click from the fresh picture runs: {action:?}"
    );
    assert_eq!(
        generation,
        Some(2),
        "the click names the generation the worker last heard"
    );
    send_device(
        &mut device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("clicked"),
            picture: None,
        },
    )
    .await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let started: Vec<(i64, String)> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| {
            (
                event.data["step"].as_i64().unwrap_or_default(),
                event.data["tool"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        started,
        [
            (1, "screen_act".to_owned()),
            (3, "screenshot".to_owned()),
            (4, "screen_act".to_owned()),
        ],
        "the refused reply's click never starts: {started:?}"
    );
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(
        waits.len(),
        1,
        "the run stood aside once after the refusal: {waits:?}"
    );
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        2,
        "the Space's generation ends where the worker's did"
    );

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// The Space and the Computer judge a screen input by one generation that only
// control transitions move. A release the worker hears, a wait recorded after
// it, and the resume that follows leave both numbers equal, so the click the
// resumed run's fresh picture decides runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_after_a_late_wait_keeps_the_worker_generation() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        // The second run's click stands aside while the User holds the screen.
        tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        // Its resume looks again, and the click a later decision makes runs.
        tool("screenshot", json!({})),
        tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 11, "y": 21})),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    // The User holds the screen, so the run's first action stands aside.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled,
            generation,
            ..
        } => {
            assert!(controlled);
            assert_eq!(generation, 1, "the claim is the screen's first transition");
        }
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // A test holds the wait before it is recorded: the release lands first.
    let (reached, release_wait) =
        neha_space::test_support::server::pause_wait_before_record_for_test(bot);
    let run = run_of(&submit(&mut socket, chat, "click it", None).await);
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the run stands aside before its wait is recorded");

    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled,
            generation,
            ..
        } => {
            assert!(!controlled);
            assert_eq!(
                generation, 2,
                "the release is the screen's second transition"
            );
        }
        other => panic!("expected the control to end, got {other:?}"),
    }

    // The wait is recorded after the release, and the free screen resumes the
    // run: no control transition happens, so the generation stays where the
    // worker heard it.
    release_wait.notify_one();
    let resumed = {
        let mut found = Vec::new();
        for _ in 0..500 {
            found = run_events(&running, run, EventKind::RunResumed).await;
            if !found.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        found
    };
    assert_eq!(resumed.len(), 1, "the free screen resumes the run once");
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(waits.len(), 1, "the run recorded one wait: {waits:?}");
    let released_seq = {
        let page = running
            .test_fields()
            .store
            .events_from(Seq::ZERO, 100_000)
            .await
            .unwrap();
        page.events
            .iter()
            .find(|event| {
                event.kind == EventKind::ScreenControl && event.data["action"] == json!("released")
            })
            .map(|event| event.seq)
            .expect("the release is recorded")
    };
    assert!(
        waits[0].seq > released_seq,
        "the wait is recorded after the release: {waits:?}"
    );

    // The click the run decided while the User held the screen is stale: the
    // generation it carries is the one the screen had before the release.
    let replies = run_events(&running, run, EventKind::RunReply).await;
    assert_eq!(
        replies[0].data["decision"],
        json!(1),
        "the held reply bound the generation its request began at: {replies:?}"
    );
    assert!(
        neha_computer::screen_input_is_stale(Some(2), Some(1)),
        "a handoff still refuses an input decided before it"
    );

    // The resumed run looks at the screen, and the click its fresh decision
    // makes carries the generation the worker heard.
    let look = answer_screen_picture(&mut device).await;
    assert!(
        matches!(
            look,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            }
        ),
        "the resumed run looks again before its next input: {look:?}"
    );
    let (id, action, generation) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::Action {
                id,
                action,
                screen_generation,
                ..
            } => break (id, action, screen_generation),
            HostFrame::ControlMode { .. } => continue,
            other => panic!("expected the later click, got {other:?}"),
        }
    };
    assert!(
        matches!(
            action,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Pointer { .. },
            }
        ),
        "the click from the fresh picture runs: {action:?}"
    );
    assert_eq!(
        generation,
        Some(2),
        "the click names the generation the worker heard: it refuses a mismatch"
    );
    assert!(
        !neha_computer::screen_input_is_stale(Some(2), generation),
        "the Computer's generation check accepts the click: {generation:?}"
    );
    send_device(
        &mut device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("clicked"),
            picture: None,
        },
    )
    .await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let started: Vec<String> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(started, ["screenshot", "screen_act"], "{started:?}");
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        2,
        "the Space's generation ends where the worker's did"
    );

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A screenshot's result can land after the screen changed hands. The picture
// shows the screen as it was when the screenshot started, so the click a later
// decision makes from it is stale.
#[tokio::test(flavor = "multi_thread")]
async fn a_delayed_screenshot_result_is_not_fresher_than_its_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        // The second run looks; its result is answered only after the User's
        // cycle.
        tool("screenshot", json!({})),
        // The click this look decides is stale.
        tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        // The resume looks again; a later decision clicks from that picture.
        tool("screenshot", json!({})),
        tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // The run looks, and its screenshot's result is held back.
    let run = run_of(&submit(&mut socket, chat, "look again", None).await);
    let (action_id, _) = match next_host_frame(&mut device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected the screenshot, got {other:?}"),
    };
    wait_for_requests(&recorded, 1).await;

    // The User takes the screen, changes the desktop, and gives it back while
    // the screenshot's result is still on its way.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }

    // The delayed picture is the look the run took before the cycle, not the
    // generation its result landed at.
    send_device(
        &mut device,
        DeviceFrame::Result {
            id: action_id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("screenshot 2x2 (a JPEG)"),
            picture: Some(worker_picture()),
        },
    )
    .await;
    // The click that picture decided is refused; the resume looks again and a
    // later decision clicks.
    answer_screen_picture(&mut device).await;
    let click = answer_screen_text(&mut device, "clicked").await;
    assert!(
        matches!(
            click,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Pointer { .. },
            }
        ),
        "the later decision's click reaches the Computer: {click:?}"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let started: Vec<(i64, String)> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| {
            (
                event.data["step"].as_i64().unwrap_or_default(),
                event.data["tool"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        started,
        [
            (1, "screenshot".to_owned()),
            (3, "screenshot".to_owned()),
            (4, "screen_act".to_owned()),
        ],
        "the click from the delayed picture never starts; the later decision's does: {started:?}"
    );
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(waits.len(), 1, "the run stood aside once: {waits:?}");

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// The same across an approval: a two-call reply's click that parked for the
// User is refused when the screen changed while the card waited, and the run
// looks again before it acts.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_with_no_control_activity_never_stands_aside() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tools(&[
            ("screenshot", json!({})),
            (
                "screen_act",
                act(json!({"kind": "left_click", "x": 10, "y": 20})),
            ),
        ]),
        text("done"),
    ])
    .await;
    let (_bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "click it", None).await);

    // The screenshot runs, and the click it decided from reaches the desktop
    // as it always did.
    let action = answer_screen_picture(&mut device).await;
    assert!(matches!(action, WireAction::Screen { .. }));
    let click = answer_screen_text(&mut device, "clicked").await;
    assert!(
        matches!(
            click,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Pointer { .. },
            }
        ),
        "the click from the fresh picture runs: {click:?}"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        run_events(&running, run, EventKind::RunWaiting)
            .await
            .is_empty(),
        "a run with no control activity never stands aside"
    );
    let steps = run_events(&running, run, EventKind::RunStep).await;
    assert!(
        steps
            .iter()
            .all(|event| event.data["skipped"].as_array().is_none_or(Vec::is_empty)),
        "no call is refused by an observation guard: {steps:?}"
    );
    let started: Vec<String> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(started, ["screenshot", "screen_act"]);

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}
