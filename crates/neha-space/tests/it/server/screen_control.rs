//! Screen claims, releases, control_requests, and control races.

use super::*;

// A viewer takes control of its own screen: the Space tells the Computer, only
// the controlling session's input is forwarded, and the record keeps both the
// claim and the release.
#[tokio::test]
async fn a_viewer_takes_control_and_only_its_input_reaches_the_computer() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut controller = open_viewer(&running, bot, &owner).await;
    let (session, served_bot) = next_screen_open(&mut device).await;
    assert_eq!(served_bot, bot.to_string());

    // Take control: the Computer is told, and so is the viewer.
    claim(&mut controller).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            bot: held_bot,
            controlled,
            held: leased,
            ..
        } => {
            assert_eq!(held, session);
            assert_eq!(held_bot, bot.to_string());
            assert!(controlled);
            assert!(leased, "a claimed screen is held for its User");
        }
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut controller, true).await;

    // The controller's pointer and button reach the Computer.
    send_viewer(
        &mut controller,
        json!({"type": "input", "event": {"kind": "pointer", "x": 100, "y": 50}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            session: sent,
            bot: sent_bot,
            event,
        } => {
            assert_eq!(sent, session);
            assert_eq!(sent_bot, bot.to_string());
            assert_eq!(event, ControlEvent::Pointer { x: 100, y: 50 });
        }
        other => panic!("expected the pointer, got {other:?}"),
    }
    send_viewer(
        &mut controller,
        json!({"type": "input", "event": {"kind": "button", "button": 1, "pressed": true}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control { event, .. } => {
            assert_eq!(
                event,
                ControlEvent::Button {
                    button: 1,
                    pressed: true
                }
            );
        }
        other => panic!("expected the button, got {other:?}"),
    }

    // A second viewer of the same account watches but does not get control,
    // and its input never reaches the Computer.
    let mut watcher = open_viewer(&running, bot, &owner).await;
    let (watched_session, _) = next_screen_open(&mut device).await;
    // The watcher sends input and then claims; the Space reads one viewer's
    // messages in order, so the refusal it writes is the marker that the input
    // was already handled. Had it been forwarded, it would be queued before
    // the controller's input below.
    send_viewer(
        &mut watcher,
        json!({"type": "input", "event": {"kind": "pointer", "x": 1, "y": 2}}),
    )
    .await;
    claim(&mut watcher).await;
    let refused = next_viewer_text(&mut watcher).await;
    assert_eq!(
        refused["error"], "another viewer is using this screen",
        "a controlled screen refuses a second claimant: {refused:?}"
    );
    assert_eq!(
        refused["code"], "taken",
        "the refusal names its stable reason: {refused:?}"
    );
    // The controller's input is the ordered marker: it is sent after the
    // watcher's message was handled, so the watcher's input cannot sit in
    // front of it on the Computer's stream.
    send_viewer(
        &mut controller,
        json!({"type": "input", "event": {"kind": "pointer", "x": 200, "y": 60}}),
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
                ControlEvent::Pointer { x: 200, y: 60 },
                "only the controller's input reaches the Computer"
            );
        }
        other => panic!("expected the controller's marker input, got {other:?}"),
    }

    // I'm done gives the screen back at once.
    release(&mut controller).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: freed,
            controlled,
            ..
        } => {
            assert_eq!(freed, session);
            assert!(!controlled);
        }
        other => panic!("expected the release, got {other:?}"),
    }
    expect_control_state(&mut controller, false).await;
    assert_ne!(watched_session, session);

    // Both changes are in the record.
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(
        changes.len(),
        2,
        "the record keeps both changes: {changes:?}"
    );
    assert_eq!(changes[0]["action"], "claimed");
    assert_eq!(changes[0]["session"], json!(session));
    assert_eq!(changes[0]["bot"], json!(bot));
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(changes[1]["session"], json!(session));
    assert_eq!(changes[1]["controller"], changes[0]["controller"]);

    controller.close(None).await.ok();
    watcher.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// Control belongs to the account: a viewer that disconnects hands the screen
// to nobody, and the same account's reconnection keeps it.
#[tokio::test]
async fn control_survives_a_reconnect_inside_the_grace() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_control_grace(&running, Duration::from_secs(5));
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut first = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut first).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut first, true).await;

    first.close(None).await.unwrap();
    // The Space ends the session but keeps the control: the Computer is told
    // the screen is held with no connected session, so its desktop stays up.
    expect_held_through_grace(&mut device, &session).await;

    // The same account reconnects: the new session carries the control, and
    // the Space tells the Computer that the new session holds it.
    let mut second = open_viewer(&running, bot, &owner).await;
    let (new_session, _) = next_screen_open(&mut device).await;
    assert_ne!(new_session, session);
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            controlled,
            held: lease,
            ..
        } => {
            assert_eq!(held, new_session);
            assert!(controlled);
            assert!(lease, "a reconnected viewer still holds the screen");
        }
        other => panic!("expected the inherited control, got {other:?}"),
    }
    expect_control_state(&mut second, true).await;
    send_viewer(
        &mut second,
        json!({"type": "input", "event": {"kind": "pointer", "x": 7, "y": 8}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control { session: sent, .. } => assert_eq!(sent, new_session),
        other => panic!("expected the inherited session's input, got {other:?}"),
    }

    // The record keeps the claim once, not once per connection.
    let changes = await_screen_control_events(&running, 1).await;
    assert_eq!(
        changes.len(),
        1,
        "a reconnection is not a new claim: {changes:?}"
    );
    assert_eq!(changes[0]["session"], json!(session));

    second.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A screen whose account never comes back goes to its Bots after the grace,
// and the Computer is told so.
#[tokio::test]
async fn control_ends_when_the_grace_passes() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_control_grace(&running, Duration::from_millis(200));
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
    viewer.close(None).await.unwrap();
    expect_held_through_grace(&mut device, &session).await;

    let frame = tokio::time::timeout(Duration::from_secs(10), next_control_mode(&mut device))
        .await
        .expect("the grace ends and the Computer is told");
    match frame {
        HostFrame::ControlMode {
            session: freed,
            bot: freed_bot,
            controlled,
            held,
            ..
        } => {
            assert_eq!(freed, session);
            assert_eq!(freed_bot, bot.to_string());
            assert!(!controlled);
            assert!(!held, "an expired grace frees the screen");
        }
        other => panic!("expected the control to end, got {other:?}"),
    }

    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes.len(), 2, "the claim and its expiry: {changes:?}");
    assert_eq!(changes[1]["action"], "expired");
    assert_eq!(changes[1]["session"], json!(session));
    assert_eq!(changes[1]["controller"], changes[0]["controller"]);

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A grace whose end the record refuses is tried again under the screen's
// guard: the retry records the one expired change, tells the Computer once,
// and wakes the run the grace held.
#[tokio::test(flavor = "multi_thread")]
async fn an_expiry_the_record_refuses_is_retried_and_wakes_the_run() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_control_grace(&running, Duration::from_millis(300));
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        // The first run answers the first screen use with a lasting allow.
        tool("screenshot", json!({})),
        text("set up"),
        // The second run's reply stands aside while the User holds the screen;
        // its resume looks again before it acts.
        tool("screenshot", json!({})),
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let setup = run_of(&submit(&mut socket, chat, "look once", None).await);
    let approval = approval_for_run(&mut socket, setup).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, true).await;
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, setup).await["status"], "succeeded");

    // The User takes the screen, and the next run stands aside before it acts.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    let run = run_of(&submit(&mut socket, chat, "look again", None).await);
    wait_status(&mut socket, run, "waiting").await;
    assert!(
        started_actions(&running, run).await.is_empty(),
        "the action the Bot stood before never reached the Computer"
    );

    // The User leaves: the control waits out its grace, and the record refuses
    // the end once.
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test("screen.control:");
    viewer.close(None).await.unwrap();
    expect_held_through_grace(&mut device, &session).await;

    // The retry records the one end, and the Computer hears it once: the next
    // action to reach the desktop is the resumed run's fresh look.
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: freed,
            controlled,
            held,
            ..
        } => {
            assert_eq!(freed, session);
            assert!(!controlled);
            assert!(!held, "an expired grace frees the screen");
        }
        other => panic!("expected the control to end, got {other:?}"),
    }
    let mut notices = 0_u32;
    let (id, action) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::ControlMode { .. } => notices += 1,
            HostFrame::Action { id, action, .. } => break (id, action),
            other => panic!("expected the resumed run's action, got {other:?}"),
        }
    };
    assert_eq!(
        notices, 0,
        "the Computer hears the end the retry recorded once"
    );
    assert!(
        matches!(action, WireAction::Screen { .. }),
        "the resumed run looks at the screen again: {action:?}"
    );
    send_device(
        &mut device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("screenshot 2x2 (a JPEG)"),
            picture: Some(worker_picture()),
        },
    )
    .await;
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(
        changes.len(),
        2,
        "the claim and exactly one expiry: {changes:?}"
    );
    assert_eq!(changes[1]["action"], "expired");
    assert_eq!(changes[1]["session"], json!(session));
    assert_eq!(changes[1]["controller"], changes[0]["controller"]);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        run_events(&running, run, EventKind::RunResumed).await.len(),
        1,
        "the one expiry resumes the run"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A brief store outage must not leave an unattended lease held: the expiry
// keeps being scheduled with a capped backoff until the record takes it, and
// when the store recovers it records one expiry, tells the Computer once, and
// resumes the waiting run once.
#[tokio::test(flavor = "multi_thread")]
async fn an_expiry_heals_after_a_store_outage_outlasts_the_old_attempt_budget() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_control_grace(&running, Duration::from_millis(300));
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        // The first run answers the first screen use with a lasting allow.
        tool("screenshot", json!({})),
        text("set up"),
        // The second run's reply stands aside while the User holds the screen;
        // its resume looks again before it acts.
        tool("screenshot", json!({})),
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let setup = run_of(&submit(&mut socket, chat, "look once", None).await);
    let approval = approval_for_run(&mut socket, setup).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, true).await;
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, setup).await["status"], "succeeded");

    // The User takes the screen, and the next run stands aside before it acts.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    let run = run_of(&submit(&mut socket, chat, "look again", None).await);
    wait_status(&mut socket, run, "waiting").await;

    // The store refuses more expiry appends in a row than the old retry budget
    // allowed, then recovers: the timer must keep trying and heal the lease.
    for _ in 0..7 {
        running
            .test_fields()
            .store
            .refuse_next_append_matching_for_test("screen.control:");
    }
    viewer.close(None).await.unwrap();
    expect_held_through_grace(&mut device, &session).await;

    // The retry records the one end, and the Computer hears it once: the next
    // action to reach the desktop is the resumed run's fresh look.
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: freed,
            controlled,
            held,
            ..
        } => {
            assert_eq!(freed, session);
            assert!(!controlled);
            assert!(!held, "an expired grace frees the screen");
        }
        other => panic!("expected the control to end, got {other:?}"),
    }
    let mut notices = 0_u32;
    let (id, action) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::ControlMode { .. } => notices += 1,
            HostFrame::Action { id, action, .. } => break (id, action),
            other => panic!("expected the resumed run's action, got {other:?}"),
        }
    };
    assert_eq!(
        notices, 0,
        "the Computer hears the end the recovered retry recorded once"
    );
    assert!(
        matches!(action, WireAction::Screen { .. }),
        "the resumed run looks at the screen again: {action:?}"
    );
    send_device(
        &mut device,
        DeviceFrame::Result {
            id,
            status: ActionStatus::Succeeded,
            output: ToolOutput::full("screenshot 2x2 (a JPEG)"),
            picture: Some(worker_picture()),
        },
    )
    .await;
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(
        changes.len(),
        2,
        "the claim and exactly one expiry: {changes:?}"
    );
    assert_eq!(changes[1]["action"], "expired");
    assert_eq!(changes[1]["session"], json!(session));
    assert_eq!(changes[1]["controller"], changes[0]["controller"]);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert_eq!(
        run_events(&running, run, EventKind::RunResumed).await.len(),
        1,
        "the one expiry resumes the run"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A protocol-v3 client that names no capability skips the screen control
// kinds, in a snapshot and in the live stream, and reads the later events; a
// client that names `screen` reads them.
#[tokio::test(flavor = "multi_thread")]
async fn screen_events_reach_only_a_caller_that_names_the_capability() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool(
            "request_control_request",
            json!({"reason": "Sign in to the bank, then tell me."}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // Two screen control events are recorded first: a viewer claims the screen
    // and gives it back.
    let mut controller = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut controller).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut controller, true).await;
    release(&mut controller).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the release, got {other:?}"),
    }
    expect_control_state(&mut controller, false).await;
    controller.close(None).await.ok();

    // The Bot then asks the User to take over: `neha.run.waiting` is recorded.
    let run = run_of(&submit(&mut socket, chat, "sign in", None).await);
    wait_status(&mut socket, run, "waiting").await;

    // The reader that names nothing and the reader that names `screen` open
    // after those events: the snapshot is where the old one first meets them.
    let mut old = open_socket_with(&running, &owner, &[]).await;
    let mut capable = open_socket_with(&running, &owner, &[neha::surface::SCREEN_CAPABILITY]).await;
    let (_, old_events) = snapshot_events(&mut old).await;
    assert!(
        old_events
            .iter()
            .any(|event| event.kind == EventKind::MessageAdded),
        "an old reader still reads the Messages"
    );
    assert!(
        !old_events
            .iter()
            .any(|event| matches!(event.kind, EventKind::ScreenControl | EventKind::RunWaiting)),
        "an old reader skips the screen kinds: {:?}",
        old_events
            .iter()
            .map(|event| event.kind)
            .collect::<Vec<_>>()
    );
    let (_, capable_events) = snapshot_events(&mut capable).await;
    assert!(
        capable_events
            .iter()
            .any(|event| event.kind == EventKind::ScreenControl),
        "a capable reader reads who holds the screen"
    );
    assert!(
        capable_events
            .iter()
            .any(|event| event.kind == EventKind::RunWaiting),
        "a capable reader reads why the run stands aside"
    );

    // Not now ends the request and lets the run finish. The old reader still
    // advances past the wait's resume to the run's end.
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    let request: Id = serde_json::from_value(shown["waiting"]["request"].clone())
        .expect("the request names its identity");
    let answered = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request,
            take_control: false,
        },
    )
    .await;
    assert_eq!(answered["status"], "declined", "{answered}");
    let old_live = event_kinds_until_run_finished(&mut old).await;
    assert!(
        !old_live.iter().any(|kind| matches!(
            kind,
            EventKind::ScreenControl | EventKind::RunWaiting | EventKind::RunResumed
        )),
        "the old reader receives no screen event live: {old_live:?}"
    );
    assert!(
        old_live.contains(&EventKind::RunFinished),
        "a later event still reaches the old reader: {old_live:?}"
    );
    let capable_live = event_kinds_until_run_finished(&mut capable).await;
    assert!(
        capable_live.contains(&EventKind::RunResumed),
        "the capable reader receives the resume live: {capable_live:?}"
    );

    old.close(None).await.unwrap();
    capable.close(None).await.unwrap();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A Bot yields before its next action while a User holds its screen: the
// action is not recorded, the run waits, and the release resumes the same run.
// Its next request asks it to look at the screen again.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_stands_aside_while_a_user_holds_the_screen_and_resumes_after_release() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("screenshot", json!({})),
        text("set up"),
        tool("screenshot", json!({})),
        // The resume does not run the action the run stood before: the Model
        // reads the fresh-screenshot sentence and decides again.
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // The first run answers the first screen use with a lasting allow, so the
    // run the test watches needs no card of its own.
    let setup = run_of(&submit(&mut socket, chat, "look once", None).await);
    let approval = approval_for_run(&mut socket, setup).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, true).await;
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, setup).await["status"], "succeeded");

    // A User takes the screen before the next run's screen action starts.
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
    assert!(
        started_actions(&running, run).await.is_empty(),
        "the action the Bot stood before never reached the Computer"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["status"], "waiting");
    assert_eq!(
        shown["waiting"]["reason"], "control",
        "the run shows why it waits: {shown}"
    );
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(waits.len(), 1, "the wait is recorded once: {waits:?}");
    assert_eq!(waits[0].data["reason"], "control");

    // I'm done: the same run resumes, its next request asks it to take a
    // fresh screenshot, and it decides again from what it sees.
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }
    let action = answer_screen_picture(&mut device).await;
    assert!(
        matches!(action, WireAction::Screen { .. }),
        "the resumed run asks the Model again, which takes a fresh screenshot"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    {
        // The sentence reaches the first request the resumed run makes. The
        // step that stood aside completes as skipped calls, so the request
        // that decides the fresh screenshot is not the run's last.
        let requests = recorded.lock().unwrap();
        assert!(
            requests
                .iter()
                .any(|request| system_text(request).contains("take a fresh screenshot")),
            "a request after the resume asks the Bot to observe the screen: {requests:?}"
        );
    }

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A Bot that asks the User to take over ends its run waiting: the request is
// recorded with its sentence and an identity, and Not now answers that
// request and continues the run. A run that asks twice cannot be confused by
// a delayed answer to its earlier request.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_request_request_waits_and_not_now_continues_the_run() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "request_control_request",
            json!({"reason": "Sign in to the bank, then tell me."}),
        ),
        tool(
            "request_control_request",
            json!({"reason": "The bank still asks for the code."}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "sign in", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["status"], "waiting");
    assert_eq!(shown["waiting"]["reason"], "control_request");
    assert_eq!(
        shown["waiting"]["text"], "Sign in to the bank, then tell me.",
        "the card reads what the User should do: {shown}"
    );
    let first_request: Id = serde_json::from_value(shown["waiting"]["request"].clone())
        .expect("the request names its identity");
    // The request is a call the Space answered, not an action on the Computer.
    let actions = started_actions(&running, run).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].data["tool"], "request_control_request");
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(waits.len(), 1);
    assert_eq!(waits[0].data["reason"], "control_request");
    assert_eq!(waits[0].data["text"], "Sign in to the bank, then tell me.");
    assert_eq!(
        waits[0].data["request"],
        json!(first_request),
        "the wait names the request an answer binds to"
    );
    // The served result and the wait it makes commit in one append, so a
    // restart between them cannot lose the Card.
    let finished = run_events(&running, run, EventKind::ActionFinished).await;
    let finished = finished
        .iter()
        .find(|event| event.data["action"] == actions[0].data["action"])
        .expect("the control_request call's result is recorded");
    assert_eq!(
        waits[0].seq.as_i64(),
        finished.seq.as_i64() + 1,
        "the wait follows its result in the same append"
    );
    assert_eq!(
        waits[0].command, finished.command,
        "one command wrote both events"
    );

    // A release names no screen the User holds, and it must not answer a
    // request the User has not answered: the Card stays the request it was.
    let refused = try_command(&mut socket, Id::new(), CommandCall::ControlRelease { bot })
        .await
        .expect_err("a release does not answer an unanswered Control request");
    assert_eq!(refused.0, ErrorCode::Conflict);
    assert_eq!(
        refused.1,
        "the Bot is waiting for your answer to its Control request"
    );
    let current = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(current["waiting"]["request"], json!(first_request));

    // An unknown run names nothing to answer, and an answer to another
    // request of the same run changes nothing.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run: Id::new(),
            request: first_request,
            take_control: false,
        },
    )
    .await;
    assert!(
        refused.is_err(),
        "an unknown run has no control_request to answer"
    );
    let stale = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request: Id::new(),
            take_control: false,
        },
    )
    .await;
    assert_eq!(stale["status"], "stale_request");
    assert_eq!(stale["run_status"], "waiting");
    assert_eq!(stale["waiting"]["request"], json!(first_request));
    let current = wait_status(&mut socket, run, "waiting").await;
    assert_eq!(
        current["waiting"]["request"],
        json!(first_request),
        "a delayed answer to another request does not resume the run"
    );

    // Not now records the User's words and resumes the run without the User.
    let answered = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request: first_request,
            take_control: false,
        },
    )
    .await;
    assert_eq!(answered["status"], "declined");
    // The run asks again, and the second request has an identity of its own.
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(
        shown["waiting"]["text"],
        "The bank still asks for the code."
    );
    let second_request: Id = serde_json::from_value(shown["waiting"]["request"].clone())
        .expect("the second request names its identity");
    assert_ne!(
        second_request, first_request,
        "a later request is not its predecessor"
    );
    // The first request's answer is late and names a request that is over: it
    // reads the run's current state and answers nothing.
    let late = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request: first_request,
            take_control: true,
        },
    )
    .await;
    assert_eq!(late["status"], "stale_request");
    assert_eq!(late["waiting"]["answer"], Value::Null);
    assert_eq!(late["waiting"]["request"], json!(second_request));
    let answered = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request: second_request,
            take_control: false,
        },
    )
    .await;
    assert_eq!(answered["status"], "declined");
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    // An answer that arrives after the request was resolved reads the run's
    // current state, and a retry with the same command id replays that answer.
    let retry = Id::new();
    let late = command(
        &mut socket,
        retry,
        CommandCall::ControlRequestDecide {
            run,
            request: second_request,
            take_control: false,
        },
    )
    .await;
    assert_eq!(
        late["status"], "stale_request",
        "an answer after the wait was resumed changes nothing"
    );
    assert_eq!(late["run_status"], "succeeded");
    assert_eq!(late["waiting"], Value::Null);
    let replayed = command(
        &mut socket,
        retry,
        CommandCall::ControlRequestDecide {
            run,
            request: second_request,
            take_control: false,
        },
    )
    .await;
    assert_eq!(
        replayed, late,
        "a retried command replays its recorded answer"
    );
    let texts = chat_texts(&mut socket, chat).await;
    assert_eq!(
        texts
            .iter()
            .filter(|text| text.starts_with("Not now."))
            .count(),
        2,
        "the Chat keeps both answers: {texts:?}"
    );
    // Each declined wait is resumed in the record, so a restart reads the run
    // as working rather than waiting.
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 2, "each wait is resumed: {resumed:?}");
    for event in &resumed {
        assert_eq!(event.data["reason"], "control_request_declined");
        assert!(
            event.data["instruction"]
                .as_str()
                .is_some_and(|text| text.contains("cannot take over")),
            "the resume carries the sentence the run reads: {event:?}"
        );
    }
    let prompt = {
        let requests = recorded.lock().unwrap();
        system_text(
            requests
                .last()
                .expect("the resumed run asked the Model again"),
        )
    };
    assert!(
        prompt.contains("cannot take over now"),
        "the resumed request says the User could not take over: {prompt}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A control_request the User accepts stays answerable until their claim takes the
// screen: the claim turns it into a wait for control, and the release resumes
// the run with the sentence that asks it to look again.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_request_the_user_accepts_waits_for_the_claim_then_resumes() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "request_control_request",
            json!({"reason": "Sign in to the bank, then tell me."}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "sign in", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    let request: Id = serde_json::from_value(shown["waiting"]["request"].clone())
        .expect("the request names its identity");
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;

    // Take control: the request records the acceptance and stays answerable.
    let answered = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request,
            take_control: true,
        },
    )
    .await;
    assert_eq!(answered["status"], "taking_control");
    assert_eq!(answered["waiting"]["answer"], "take_control");
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["status"], "waiting");
    assert_eq!(
        shown["waiting"]["reason"], "control_request",
        "accepting does not silently convert the wait: {shown}"
    );
    assert_eq!(shown["waiting"]["answer"], "take_control");
    assert_eq!(shown["waiting"]["request"], json!(request));

    // A second acceptance of the same request is the same answer, and an
    // answer to another request is refused with the current state.
    let again = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request,
            take_control: true,
        },
    )
    .await;
    assert_eq!(again["status"], "taking_control");
    let stale = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request: Id::new(),
            take_control: false,
        },
    )
    .await;
    assert_eq!(stale["status"], "stale_request");
    assert_eq!(stale["waiting"]["answer"], "take_control");

    // The claim takes the screen: the accepted request becomes a wait for
    // control, recorded together with the control change.
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["waiting"]["reason"], "control");
    assert_eq!(shown["waiting"]["answer"], "take_control");
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(
        waits.len(),
        3,
        "the request, the acceptance, then the screen: {waits:?}"
    );
    assert_eq!(waits[2].data["reason"], "control");
    let changes = await_screen_control_events(&running, 1).await;
    assert_eq!(changes[0]["action"], "claimed");

    // The User gives the screen back: the run resumes, and asks the Model for
    // the step after the one it stood aside in.
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1, "the release resumes the run: {resumed:?}");
    assert_eq!(
        resumed[0].data["reason"], "control_request_accepted",
        "the wait began as an accepted control_request"
    );
    {
        // The sentence reaches the first request the resumed run makes. The
        // step that stood aside completes as skipped calls, so the request
        // that decides the fresh screenshot is not the run's last.
        let requests = recorded.lock().unwrap();
        assert!(
            requests
                .iter()
                .any(|request| system_text(request).contains("take a fresh screenshot")),
            "a request after the resume asks the Bot to observe the screen: {requests:?}"
        );
    }

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A reply takes a screenshot and then asks the User to take over. The User
// changes the desktop while holding it and gives it back: the picture the
// reply took before the control_request is not the look the guard needs, so the
// resumed run refuses the click that reply made and takes a fresh picture
// before it acts.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_request_resume_requires_a_screenshot_after_the_handoff() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        // The first run answers the first screen use with a lasting allow.
        tool("screenshot", json!({})),
        text("set up"),
        tools(&[
            ("screenshot", json!({})),
            (
                "request_control_request",
                json!({"reason": "Sign in to the bank, then tell me."}),
            ),
        ]),
        // The resume does not act on the picture taken before the control_request:
        // the click is refused, and the next decision takes a fresh picture.
        tool("left_click", json!({"x": 10, "y": 20})),
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let setup = run_of(&submit(&mut socket, chat, "look once", None).await);
    let approval = approval_for_run(&mut socket, setup).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, true).await;
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, setup).await["status"], "succeeded");

    // The reply takes its picture, then asks the User to take control.
    let run = run_of(&submit(&mut socket, chat, "sign in", None).await);
    let action = answer_screen_picture(&mut device).await;
    assert!(
        matches!(action, WireAction::Screen { .. }),
        "the reply's screenshot runs before the Control request"
    );
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["waiting"]["reason"], "control_request");
    let request: Id = serde_json::from_value(shown["waiting"]["request"].clone())
        .expect("the request names its identity");

    // The User accepts, takes the screen, changes the desktop, and gives it
    // back.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    let answered = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request,
            take_control: true,
        },
    )
    .await;
    assert_eq!(answered["status"], "taking_control");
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

    // The resumed run refuses the click made from the old picture and asks
    // the Model again, which takes a fresh screenshot.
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
        ["screenshot", "request_control_request", "screenshot"],
        "the old picture's click never starts; the fresh screenshot does: {started:?}"
    );
    let steps = run_events(&running, run, EventKind::RunStep).await;
    let refused = steps
        .iter()
        .find(|event| event.data["step"] == json!(2))
        .expect("the refused click completes its step");
    let skipped = refused.data["skipped"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        skipped.len(),
        1,
        "the click is recorded as not run: {refused:?}"
    );
    assert!(
        skipped[0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("Take a screenshot first")),
        "the Model is told to look again: {refused:?}"
    );
    {
        // The step that took the pre-control_request picture does not count as the
        // observation, so a fresh look reaches the Model before it decides.
        let requests = recorded.lock().unwrap();
        let fresh = requests
            .iter()
            .filter(|request| {
                request["messages"].as_array().is_some_and(|messages| {
                    messages.iter().any(|message| {
                        message["role"] == json!("tool")
                            && message["content"]
                                .as_str()
                                .is_some_and(|text| text.contains("screenshot 2x2"))
                    })
                })
            })
            .count();
        assert!(
            fresh >= 2,
            "a fresh picture reaches the Model after the resume: {requests:?}"
        );
    }

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A User who accepted a control_request and never claimed the screen can withdraw
// the acceptance: the Card stays answerable until the claim, and Not now ends
// the request and continues the run.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_request_accepted_without_a_claim_is_withdrawn() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "request_control_request",
            json!({"reason": "Sign in to the bank, then tell me."}),
        ),
        text("done"),
    ])
    .await;
    let (_bot, chat, device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "sign in", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    let request: Id = serde_json::from_value(shown["waiting"]["request"].clone())
        .expect("the request names its identity");
    let answered = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request,
            take_control: true,
        },
    )
    .await;
    assert_eq!(answered["status"], "taking_control");

    // The User never takes the screen, and answers Not now instead: the Card
    // was still answerable, and the run continues without them.
    let withdrawn = command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request,
            take_control: false,
        },
    )
    .await;
    assert_eq!(withdrawn["status"], "declined");
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].data["reason"], "control_request_declined");
    let prompt = {
        let requests = recorded.lock().unwrap();
        system_text(
            requests
                .last()
                .expect("the resumed run asked the Model again"),
        )
    };
    assert!(
        prompt.contains("cannot take over now"),
        "the resumed request says the User could not take over: {prompt}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A terminal's release does not conflict with an accepted control_request the User
// never claimed: it answers the request, and the run continues without them.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_withdraws_an_accepted_control_request_the_user_never_claimed() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "request_control_request",
            json!({"reason": "Sign in to the bank, then tell me."}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "sign in", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    let request: Id = serde_json::from_value(shown["waiting"]["request"].clone())
        .expect("the request names its identity");
    command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request,
            take_control: true,
        },
    )
    .await;

    let released = command(&mut socket, Id::new(), CommandCall::ControlRelease { bot }).await;
    assert_eq!(released["action"], "withdrawn");
    assert_eq!(released["run"], json!(run));
    assert_eq!(released["session"], Value::Null);
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].data["reason"], "control_request_declined");
    let prompt = {
        let requests = recorded.lock().unwrap();
        system_text(
            requests
                .last()
                .expect("the resumed run asked the Model again"),
        )
    };
    assert!(
        prompt.contains("cannot take over now"),
        "the resumed request says the User could not take over: {prompt}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A terminal client releases the screen it holds: the Computer is told that
// the control ended, the change is recorded, and the run that stood aside
// resumes and looks at the screen again.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_release_from_a_command_resumes_the_run_that_waited() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("screenshot", json!({})),
        text("set up"),
        tool("screenshot", json!({})),
        // The resume does not run the action the run stood before: the Model
        // reads the fresh-screenshot sentence and decides again.
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    // A lasting allow for the screen leaves the runs below without a card.
    let setup = run_of(&submit(&mut socket, chat, "look once", None).await);
    let approval = approval_for_run(&mut socket, setup).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, true).await;
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, setup).await["status"], "succeeded");

    // A User takes the screen before the next run's screen action starts.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    let claimed = await_screen_control_events(&running, 1).await;
    assert_eq!(claimed[0]["action"], "claimed");
    assert_eq!(claimed[0]["session"], json!(session));

    let run = run_of(&submit(&mut socket, chat, "look again", None).await);
    wait_status(&mut socket, run, "waiting").await;

    // The terminal names the Bot whose screen it gives back, and the Space
    // releases the control its account holds.
    let released = command(&mut socket, Id::new(), CommandCall::ControlRelease { bot }).await;
    assert_eq!(released["bot"], json!(bot));
    assert_eq!(released["computer"], json!(computer));
    assert_eq!(released["session"], json!(session));
    assert_eq!(released["action"], "released");
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }
    // A viewer still connected learns that its control ended.
    expect_control_state(&mut viewer, false).await;
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(changes[1]["session"], json!(session));

    // The same run resumes, reads the sentence that asks it to observe the
    // screen again, and takes the fresh screenshot it decides on.
    let action = answer_screen_picture(&mut device).await;
    assert!(
        matches!(action, WireAction::Screen { .. }),
        "the resumed run asks the Model again, which takes a fresh screenshot"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    {
        // The sentence reaches the first request the resumed run makes. The
        // step that stood aside completes as skipped calls, so the request
        // that decides the fresh screenshot is not the run's last.
        let requests = recorded.lock().unwrap();
        assert!(
            requests
                .iter()
                .any(|request| system_text(request).contains("take a fresh screenshot")),
            "a request after the resume asks the Bot to observe the screen: {requests:?}"
        );
    }

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A release inside the reconnect grace gives the screen back before the grace
// runs out, and the run that waited resumes.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_release_inside_the_grace_gives_the_screen_back() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("screenshot", json!({})),
        text("set up"),
        tool("screenshot", json!({})),
        // The resume does not run the action the run stood before: the Model
        // reads the fresh-screenshot sentence and decides again.
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    let setup = run_of(&submit(&mut socket, chat, "look once", None).await);
    let approval = approval_for_run(&mut socket, setup).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, true).await;
    answer_screen_picture(&mut device).await;
    assert_eq!(wait_run(&mut socket, setup).await["status"], "succeeded");

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    let run = run_of(&submit(&mut socket, chat, "look again", None).await);
    wait_status(&mut socket, run, "waiting").await;

    // The viewer leaves without giving the screen back: control waits for its
    // account inside the grace, and the Computer is told the screen is held so
    // the desktop it shows stays up.
    viewer.close(None).await.unwrap();
    wait_for_control_grace(&running, computer, bot).await;
    expect_held_through_grace(&mut device, &session).await;

    // The terminal releases the waiting control, and the record says the User
    // gave it back rather than letting the grace run out.
    let released = command(&mut socket, Id::new(), CommandCall::ControlRelease { bot }).await;
    assert_eq!(released["session"], json!(session));
    assert_eq!(released["action"], "released");
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(changes[1]["session"], json!(session));
    assert_eq!(
        running.test_fields().screens.grace_deadline(computer, bot),
        None,
        "a released control has no grace left to run out"
    );

    // The release frees the screen the grace kept held: the Computer hears
    // that the control ended for good.
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: ended_session,
            controlled,
            held,
            ..
        } => {
            assert_eq!(ended_session, session);
            assert!(!controlled);
            assert!(!held, "the release ends the hold");
        }
        other => panic!("expected the control to end, got {other:?}"),
    }

    // The run resumes and takes the fresh screenshot its next request asked
    // for.
    let action = answer_screen_picture(&mut device).await;
    assert!(matches!(action, WireAction::Screen { .. }));
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    {
        // The sentence reaches the first request the resumed run makes. The
        // step that stood aside completes as skipped calls, so the request
        // that decides the fresh screenshot is not the run's last.
        let requests = recorded.lock().unwrap();
        assert!(
            requests
                .iter()
                .any(|request| system_text(request).contains("take a fresh screenshot")),
            "a request after the resume asks the Bot to observe the screen: {requests:?}"
        );
    }

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A release whose control notice a full Computer queue cannot take closes the
// channel: the reconnect restates the Space's state, so no Computer keeps
// refusing the Bot's actions for a screen that was given back.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_release_closes_the_channel_and_reconnects_free() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, admin_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &admin_token).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // The writer stops on an Action, then the queue fills to its bound: the
    // release's control notice has nowhere to go.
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

    // I'm done: the Space gives the screen back, and the notice that cannot
    // enter the queue closes the channel instead of leaving the Computer
    // holding a screen the Space already freed.
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    release_writer.notify_one();
    let _ = tokio::time::timeout(Duration::from_secs(5), waiting).await;
    assert!(
        link.is_closed(),
        "a control notice the queue could not take closes the channel"
    );
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .is_none(),
        "the Space gave the screen back"
    );
    assert!(
        !running.test_fields().screens.controls(&session),
        "the session no longer controls the screen"
    );

    // The Computer reconnects: the Space restates what it holds, which is
    // nothing, so the fresh channel accepts the Bot's actions.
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

    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes[1]["action"], "released");
    assert_eq!(changes[1]["session"], json!(session));

    reconnected.close(None).await.ok();
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A release that lands while a Computer reconnects is ordered with the
// restatement: the new channel hears the release and is never told about a
// hold that already ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_that_races_a_reconnect_is_not_overwritten_by_a_stale_restate() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_control_grace(&running, Duration::from_secs(30));
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![text("hi")]).await;
    let (bot, _chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // The viewer leaves: the grace keeps the screen and its desktop.
    viewer.close(None).await.unwrap();
    expect_held_through_grace(&mut device, &session).await;

    // The channel drops. Its reconnect reads the held screens, then pauses
    // before it takes the guard a release is about to take.
    device.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;
    let (reached, release_restate) =
        neha_space::test_support::server::pause_restate_for_test(computer);
    let mut reconnected = connect_worker(&running, &tokens, computer).await;
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the restatement waits");

    // The terminal releases the waiting control while the restatement waits.
    let released = command(&mut socket, Id::new(), CommandCall::ControlRelease { bot }).await;
    assert_eq!(released["action"], "released");
    match next_control_mode(&mut reconnected).await {
        HostFrame::ControlMode {
            session: freed,
            controlled,
            held,
            ..
        } => {
            assert_eq!(freed, session);
            assert!(!controlled);
            assert!(!held, "the release ends the hold");
        }
        other => panic!("expected the release, got {other:?}"),
    }

    // The restatement reads the state under the guard the release took and
    // sends only what holds now: nothing.
    release_restate.notify_one();
    assert!(
        tokio::time::timeout(
            Duration::from_millis(500),
            next_control_mode(&mut reconnected)
        )
        .await
        .is_err(),
        "a restatement must not announce a hold that already ended"
    );
    assert!(
        running
            .test_fields()
            .screens
            .grace_deadline(computer, bot)
            .is_none()
    );

    reconnected.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A claim that lands while a Bot's move is ending its old screen's control is
// ordered before the end: the Computer hears the claim and then its end, and
// the Space holds nothing afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_claim_that_races_a_move_is_ordered_before_the_move_ends_control() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    let target = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Target".to_owned(),
            sharing: ComputerSharing::Shared,
        }),
    )
    .await;
    let other: Id = serde_json::from_value(target["id"].clone()).unwrap();

    let mut viewer = open_viewer(&running, bot, &token).await;
    let (session, _) = next_screen_open(&mut device).await;

    // The move pauses before it orders the screen it ends; a claim lands in
    // the gap.
    let (reached, release_move) = neha_space::test_support::server::pause_move_for_test(bot);
    let mut mover = open_socket(&running, &token).await;
    let moving = tokio::spawn(async move {
        command(
            &mut mover,
            Id::new(),
            CommandCall::BotMove {
                bot,
                computer: other,
            },
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the move waits before it ends the control");

    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            controlled,
            held: lease,
            ..
        } => {
            assert_eq!(held, session);
            assert!(controlled);
            assert!(lease);
        }
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    release_move.notify_one();
    let moved = moving.await.unwrap();
    assert_eq!(moved["bot"]["computer"], json!(other));
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: ended,
            controlled,
            held,
            ..
        } => {
            assert_eq!(ended, session);
            assert!(!controlled);
            assert!(!held, "the move ends the control the claim took");
        }
        other => panic!("expected the move's end, got {other:?}"),
    }
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .is_none(),
        "the moved Bot holds no screen on the Computer it left"
    );
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes[0]["action"], "claimed");
    assert_eq!(
        changes[1]["action"], "moved",
        "the record keeps the claim and the move that ended it: {changes:?}"
    );

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A release names the screen the account holds: a screen nobody controls is
// refused, and the record keeps no change.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_release_without_control_is_refused() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![text("hi")]).await;
    let (bot, _chat, device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let refused = try_command(&mut socket, Id::new(), CommandCall::ControlRelease { bot })
        .await
        .expect_err("a screen nobody controls has nothing to release");
    assert_eq!(refused.0, ErrorCode::Conflict);
    assert_eq!(refused.1, "you are not controlling this screen");
    assert!(screen_control_events(&running).await.is_empty());

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A Bot whose Computer has no screen is answered as such, not as a release
// the User could make from the panel.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_release_for_a_bot_without_a_screen_is_refused() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    let refused = try_command(&mut socket, Id::new(), CommandCall::ControlRelease { bot })
        .await
        .expect_err("a screenless Computer has nothing to release");
    assert_eq!(refused.0, ErrorCode::InvalidArgument);
    assert_eq!(refused.1, "the Bot's Computer has no screen");

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// A run left waiting for control when the Space stopped resumes after a
// restart: control is live state, and the process that held it is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_waiting_for_control_resumes_after_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let (supervisor, tokens, supervisor_task) = worker_supervisor().await;
    let running = start_with_worker_config(
        test_home(directory.path()),
        0,
        Some(neha_space::workers::WorkerConfig::for_test(
            supervisor.clone(),
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let invite = running.invite.clone().expect("a fresh Space invites");
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "true"})),
        // The resume records the action it stood before as not run, and the
        // next request decides again.
        tool("shell", json!({"command": "true"})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    // A User claims the screen, and the run's first action stands aside.
    let mut viewer = open_viewer(&running, bot, &token).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    let run = run_of(&submit(&mut socket, chat, "run true", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["waiting"]["reason"], "control");

    // The Space stops; the wait is in the record and no viewer holds control
    // when the next process starts.
    let root = running.server_home();
    viewer.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = start_with_worker_config(
        test_home(&root),
        0,
        Some(neha_space::workers::WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    let mut device = connect_worker(&restarted, &tokens, computer).await;

    // The resumed run asks the Model again and runs its next action.
    let (id, action) = match next_host_frame(&mut device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected the stood-aside action, got {other:?}"),
    };
    assert!(matches!(action, WireAction::Shell { .. }), "{action:?}");
    reply_action(&mut device, id, ActionStatus::Succeeded, "true").await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    // The first request after the restart reads the fresh-screenshot sentence,
    // and the action the run stood before was recorded as not run.
    let asked_observation = {
        let requests = recorded.lock().unwrap();
        requests
            .iter()
            .any(|request| system_text(request).contains("take a fresh screenshot"))
    };
    assert!(
        asked_observation,
        "the recovered run reads the same sentence"
    );
    let finished = run_events(&restarted, run, EventKind::ActionFinished).await;
    assert_eq!(
        finished.len(),
        1,
        "the action the run stood before never ran: {finished:?}"
    );
    let steps = run_events(&restarted, run, EventKind::RunStep).await;
    assert!(
        steps.iter().any(|event| event.data["skipped"]
            .as_array()
            .is_some_and(|skipped| skipped.len() == 1)),
        "the resume records the call it did not run: {steps:?}"
    );

    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    provider_task.abort();
    supervisor_task.abort();
    restarted.shutdown().await;
}

// A run that observed control on the Computer it pinned records its wait
// after the Bot moved away and that Computer's control was already released
// and scanned: the free-screen check reads the run's own pair, so the run
// resumes without a restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_wait_recorded_after_the_move_resumes_on_the_runs_own_computer() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "true"})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, false).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    // A User holds the Bot's screen, so the run's first action stands aside.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // The run stands aside, and a test holds its wait before it is recorded.
    let (reached, release_wait) =
        neha_space::test_support::server::pause_wait_before_record_for_test(bot);
    let run = run_of(&submit(&mut socket, chat, "run true", None).await);
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the run stands aside before its wait is recorded");

    // The Bot moves while the wait is unrecorded: the move releases the
    // screen and scans for waits that are not in the record yet.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Elsewhere".to_owned(),
            sharing: ComputerSharing::Shared,
        }),
    )
    .await;
    let elsewhere: Id = serde_json::from_value(created["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: elsewhere,
        },
    )
    .await;

    // Recording the wait catches up: the release of the run's own Computer is
    // rechecked under its guard, so the run resumes without a restart.
    release_wait.notify_one();
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(
        resumed.len(),
        1,
        "the move's release resumes the run: {resumed:?}"
    );
    let waited = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(waited.len(), 1, "one wait is recorded: {waited:?}");
    assert!(
        waited[0].seq < resumed[0].seq,
        "the wait is recorded before the resume"
    );
    assert!(
        started_actions(&running, run).await.is_empty(),
        "the action the run stood before never ran"
    );
    assert_eq!(
        running.test_fields().state.read().unwrap().runs[&run].computer,
        Some(computer),
        "the run keeps the Computer it started on"
    );
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A held Bot that moves publishes the move and the control it ends in record
// order: a subscriber that names no screen capability still reads the move,
// and a capable one reads both in sequence order.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_publishes_its_events_in_record_order() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![text("hi")]).await;
    let (bot, _chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    // A User holds the Bot's screen, so the move ends a control.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // Two live readers open after the claim: one names no capability, one
    // names the screen capability.
    let mut old = open_socket_with(&running, &owner, &[]).await;
    let _ = snapshot_events(&mut old).await;
    let mut capable = open_socket_with(&running, &owner, &[neha::surface::SCREEN_CAPABILITY]).await;
    let _ = snapshot_events(&mut capable).await;

    // The move records the move, then the control change it caused.
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Elsewhere".to_owned(),
            sharing: ComputerSharing::Shared,
        }),
    )
    .await;
    let elsewhere: Id = serde_json::from_value(created["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: elsewhere,
        },
    )
    .await;

    // A later visible event proves both readers advanced past the whole
    // batch instead of stopping on a skipped one.
    command(&mut socket, Id::new(), add_bot("After", None)).await;

    let old_live = tokio::time::timeout(
        Duration::from_secs(5),
        live_event_kinds_until(&mut old, |kind| kind == EventKind::BotCreated),
    )
    .await
    .expect("the old reader reaches the later event");
    assert!(
        old_live
            .iter()
            .any(|(kind, _)| *kind == EventKind::BotMoved),
        "a reader that skips screen events still reads the move: {old_live:?}"
    );
    assert!(
        !old_live
            .iter()
            .any(|(kind, _)| *kind == EventKind::ScreenControl),
        "the old reader skips the control events: {old_live:?}"
    );
    assert!(
        old_live.windows(2).all(|pair| pair[0].1 < pair[1].1),
        "the old reader's events arrive in record order: {old_live:?}"
    );

    let capable_live = tokio::time::timeout(
        Duration::from_secs(5),
        live_event_kinds_until(&mut capable, |kind| kind == EventKind::BotCreated),
    )
    .await
    .expect("the capable reader reaches the later event");
    let moved = capable_live
        .iter()
        .position(|(kind, _)| *kind == EventKind::BotMoved)
        .expect("the capable reader reads the move");
    let control = capable_live
        .iter()
        .position(|(kind, _)| *kind == EventKind::ScreenControl)
        .expect("the capable reader reads the control the move ended");
    assert!(
        moved < control,
        "the move is published before the control it caused: {capable_live:?}"
    );
    assert!(
        capable_live.windows(2).all(|pair| pair[0].1 < pair[1].1),
        "the capable reader's events arrive in record order: {capable_live:?}"
    );

    viewer.close(None).await.ok();
    old.close(None).await.unwrap();
    capable.close(None).await.unwrap();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A reader that names no screen capability skips a control event that is
// broadcast before an earlier event it can see: the skipped event must not
// advance its cursor past the earlier one.
#[tokio::test(flavor = "multi_thread")]
async fn a_skipped_event_never_hides_an_earlier_visible_one() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let owner = *running
        .test_fields()
        .state
        .read()
        .unwrap()
        .users
        .keys()
        .next()
        .expect("the Space has an Admin");
    let mut reader = open_socket_with(&running, &token, &[]).await;
    let _ = snapshot_events(&mut reader).await;

    // The record holds an earlier event the reader can see and a later screen
    // control it names no capability for; the later one is broadcast first.
    let computer = Id::new();
    let bot = Id::new();
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "out-of-order",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": computer,
                        "owner": owner,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::ScreenControl,
                    Author::User(owner),
                    json!({
                        "session": "session-1",
                        "bot": bot,
                        "controller": owner,
                        "action": "claimed",
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(appended.events.len(), 2);
    neha_space::test_support::server::broadcast(&running, &[appended.events[1].clone()]);
    neha_space::test_support::server::broadcast(&running, &[appended.events[0].clone()]);

    // The reader is owed the earlier event; it may arrive in the snapshot the
    // reader catches up with, but it must arrive.
    let seen = tokio::time::timeout(Duration::from_secs(5), async {
        let mut seen = Vec::new();
        loop {
            match next_frame(&mut reader).await {
                ServerFrame::Event { event } => seen.push(event.kind),
                ServerFrame::Snapshot { events, .. } => {
                    seen.extend(events.into_iter().map(|event| event.kind));
                }
                ServerFrame::Heartbeat { .. } => {}
                other => panic!("expected an event, got {other:?}"),
            }
            if seen.contains(&EventKind::ComputerCreated) {
                return seen;
            }
        }
    })
    .await
    .expect("the reader catches up to the earlier event");
    assert!(
        !seen.contains(&EventKind::ScreenControl),
        "the reader skips the kind it cannot read: {seen:?}"
    );

    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// A terminal withdrawal and a viewer claim both answer the same accepted
// control_request: the screen's guard orders them, so the record holds one answer and
// replays from scratch.
#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawal_that_races_a_claim_answers_the_control_request_once() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool(
            "request_control_request",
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
    // The User accepts the card but never claims the screen.
    command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request,
            take_control: true,
        },
    )
    .await;
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;

    // The terminal withdraws the acceptance; it reads the request and pauses
    // before answering. The viewer's claim is ordered after the whole answer.
    let (withdraw_reached, withdraw_wait) =
        neha_space::test_support::server::pause_withdraw_before_answer_for_test(computer);
    let mut withdrawer = open_socket(&running, &owner).await;
    let withdrawing = tokio::spawn(async move {
        command(
            &mut withdrawer,
            Id::new(),
            CommandCall::ControlRelease { bot },
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), withdraw_reached.notified())
        .await
        .expect("the withdrawal waits before answering");

    claim(&mut viewer).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(300), next_viewer_text(&mut viewer))
            .await
            .is_err(),
        "the claim waits for the withdrawal's answer"
    );
    withdraw_wait.notify_one();
    let withdrawn = withdrawing.await.expect("the withdrawal task ends");
    assert_eq!(withdrawn["action"], "withdrawn", "{withdrawn}");

    // The withdrawal answered Not now, and the claim then took the free
    // screen: the run resumed without the User, nothing stranded.
    expect_control_state(&mut viewer, true).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1, "one answer resumes the run: {resumed:?}");
    assert_eq!(resumed[0].data["reason"], "control_request_declined");
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(
        waits.len(),
        3,
        "the request, its acceptance, and the one answer: {waits:?}"
    );
    assert_eq!(waits[2].data["answer"], "not_now");
    assert!(
        waits
            .iter()
            .all(|event| event.data["reason"] == "control_request"),
        "the claim did not convert the answered request: {waits:?}"
    );
    let mut replayed = neha_space::state::State::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert_eq!(
        replayed.runs[&run].status,
        neha::record::RunStatus::Succeeded
    );

    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A click the handoff resume refuses is recorded where it is skipped: after
// the next screenshot parks on the first screen use, Allow resumes the step
// and reads the click's refusal at its own position, so the run completes
// with the screenshot executed once.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_resume_reads_the_skip_the_step_already_recorded() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool(
            "request_control_request",
            json!({"reason": "Sign in to the bank, then tell me."}),
        ),
        tools(&[
            ("left_click", json!({"x": 10, "y": 20})),
            ("screenshot", json!({})),
        ]),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;

    let run = run_of(&submit(&mut socket, chat, "sign in", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    let request: Id = serde_json::from_value(shown["waiting"]["request"].clone()).unwrap();

    // The User takes the screen for the request, then gives it back: the run
    // resumes after a handoff and must observe before it acts.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::ControlRequestDecide {
            run,
            request,
            take_control: true,
        },
    )
    .await;
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }

    // The resumed Model reply asks for a click and the observation: the click
    // is refused as skipped, and the screenshot waits for the first screen
    // use, which records the skip with the card.
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "first_screen_use", "{approval}");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval_id, true, false).await;

    // Allow resumes the step: the screenshot runs exactly once.
    let action = answer_screen_picture(&mut device).await;
    assert!(matches!(action, WireAction::Screen { .. }), "{action:?}");
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    let started = started_actions(&running, run).await;
    assert!(
        started
            .iter()
            .all(|event| event.data["tool"] != "left_click"),
        "the click the reply made never starts: {started:?}"
    );
    let screenshots: Vec<_> = started
        .iter()
        .filter(|event| event.data["tool"] == "screenshot")
        .collect();
    assert_eq!(
        screenshots.len(),
        1,
        "the screenshot runs exactly once: {started:?}"
    );
    let steps = run_events(&running, run, EventKind::RunStep).await;
    let skipped: Vec<_> = steps
        .iter()
        .filter_map(|event| event.data["skipped"].as_array())
        .flatten()
        .collect();
    assert_eq!(
        skipped.len(),
        1,
        "the click is recorded as skipped: {steps:?}"
    );
    assert!(
        skipped[0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("Take a screenshot first")),
        "{skipped:?}"
    );

    // The record replays from scratch, skip list included.
    let mut replayed = neha_space::state::State::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert_eq!(
        replayed.runs[&run].status,
        neha::record::RunStatus::Succeeded
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}
