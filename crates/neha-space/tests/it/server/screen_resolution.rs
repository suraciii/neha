//! Hosted Computer resolution tiers: the acknowledged size change, the
//! generation it moves, and what a reconnect or an older Worker sees.

use neha::record::ScreenGeometry;

use super::*;

/// Creates an exclusive Hosted Computer of the caller's own with one Bot.
async fn resizable_computer(socket: &mut Socket) -> (Id, Id, Id) {
    let created = command(
        socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Resizable".to_owned(),
            sharing: ComputerSharing::Exclusive,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let created = command(socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    (bot, chat, computer)
}

fn resolution_update(
    computer: Id,
    sharing: ComputerSharing,
    geometry: Option<ScreenGeometry>,
) -> CommandCall {
    CommandCall::ComputerUpdate(ComputerUpdate {
        computer,
        sharing: Some(sharing),
        default_working_dir: None,
        clear_default_working_dir: false,
        screen_geometry: geometry,
    })
}

fn geometry_update(computer: Id, geometry: ScreenGeometry) -> CommandCall {
    resolution_update(computer, ComputerSharing::Exclusive, Some(geometry))
}

/// Waits for the Space's size request and returns its id and tier.
async fn next_geometry_request(device: &mut Socket) -> (u64, ScreenGeometry) {
    loop {
        match next_host_frame(device).await {
            HostFrame::SetScreenGeometry { id, geometry } => return (id, geometry),
            // A timed-out request is cancelled before a retry is sent.
            HostFrame::Cancel { .. } => continue,
            other => panic!("expected a screen size request, got {other:?}"),
        }
    }
}

/// Answers one size request as a Worker would.
async fn answer_geometry(device: &mut Socket, id: u64, error: Option<&str>) {
    send_device(
        device,
        DeviceFrame::ScreenGeometryApplied {
            id,
            error: error.map(str::to_owned),
        },
    )
    .await;
}

/// Sends one size change and acknowledges it, returning the command's answer.
async fn change_size(
    socket: &mut Socket,
    device: &mut Socket,
    update: CommandCall,
    geometry: ScreenGeometry,
) -> Result<Value, (ErrorCode, String)> {
    let worker = async {
        let (id, requested) = next_geometry_request(device).await;
        assert_eq!(requested, geometry, "the request names the chosen tier");
        answer_geometry(device, id, None).await;
    };
    let (result, ()) = tokio::join!(try_command(socket, Id::new(), update), worker);
    result.map(|(_, view)| view)
}

/// Asserts the Worker next hears the free screen's generation notice.
async fn expect_free_generation(device: &mut Socket, bot: Id, generation: u64) {
    match next_host_frame(device).await {
        HostFrame::ControlMode {
            session,
            bot: told,
            controlled,
            held,
            generation: told_generation,
        } => {
            assert_eq!(told, bot.to_string());
            assert!(session.is_empty(), "a free screen names no session");
            assert!(!controlled);
            assert!(!held);
            assert_eq!(told_generation, generation);
        }
        other => panic!("expected the screen's generation notice, got {other:?}"),
    }
}

/// Waits until the Space closes the link and asserts no screen action reached
/// the Worker first.
async fn expect_closed_without_screen_action(device: &mut Socket) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match device.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(Message::Text(text))) => {
                    let frame: HostFrame = serde_json::from_str(&text).expect("a host frame");
                    assert!(
                        !matches!(frame, HostFrame::Action { .. }),
                        "no action reaches the closed link: {frame:?}"
                    );
                }
                Some(Ok(_)) => continue,
            }
        }
    })
    .await
    .expect("the Space closes the link");
}

/// Asserts a reconnecting Worker is told the recorded screen size before any
/// other frame.
async fn expect_restated_geometry(device: &mut Socket, geometry: ScreenGeometry) {
    match next_host_frame(device).await {
        HostFrame::ScreenGeometry { geometry: told } => assert_eq!(told, geometry),
        other => panic!("expected the recorded screen size, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_size_change_moves_the_generation_and_refuses_stale_input() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        // The first reply's click was decided before the size changed.
        hold_tools(&[(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        )]),
        // The resumed run looks at the resized desktop before acting again.
        tool("screenshot", json!({})),
        tool(
            "screen_act",
            act(json!({"kind": "left_click", "x": 12, "y": 22})),
        ),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add_images(base)).await;
    let (bot, chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;

    let run = run_of(&submit(&mut socket, chat, "click it", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    let updated = change_size(
        &mut socket,
        &mut device,
        geometry_update(computer, ScreenGeometry::Hd),
        ScreenGeometry::Hd,
    )
    .await
    .expect("the Worker acknowledges the size");
    assert_eq!(updated["screen_geometry"], "hd");

    // The acknowledged request already applied the size. The Worker then hears
    // the free screen's new generation, so its own stale-input check uses the
    // same number the Space does.
    expect_free_generation(&mut device, bot, 1).await;
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        1
    );

    // The held reply arrives stale: its click never starts, the run stands
    // aside, and its fresh decision takes a screenshot first.
    gates[0].open();
    let look = answer_screen_picture(&mut device).await;
    assert!(
        matches!(
            look,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            }
        ),
        "the run observes the resized screen before acting: {look:?}"
    );

    // The click after the fresh picture names the new generation and runs.
    let (id, action, generation) = match next_host_frame(&mut device).await {
        HostFrame::Action {
            id,
            action,
            screen_generation,
            ..
        } => (id, action, screen_generation),
        other => panic!("expected the fresh click, got {other:?}"),
    };
    assert!(
        matches!(
            action,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Pointer { .. },
            }
        ),
        "the fresh decision clicks: {action:?}"
    );
    assert_eq!(
        generation,
        Some(1),
        "the click names the generation the Worker heard"
    );
    reply_action(&mut device, id, ActionStatus::Succeeded, "clicked").await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let started: Vec<String> = started_actions(&running, run)
        .await
        .iter()
        .map(|event| event.data["tool"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        started,
        ["screenshot", "screen_act"],
        "the stale click never starts: {started:?}"
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_screen_keeps_its_control_and_hears_the_new_generation() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            controlled,
            held: leased,
            generation,
            ..
        } => {
            assert_eq!(held, session);
            assert!(controlled);
            assert!(leased);
            assert_eq!(generation, 1, "the claim is the first transition");
        }
        other => panic!("expected the claim, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    let updated = change_size(
        &mut socket,
        &mut device,
        geometry_update(computer, ScreenGeometry::Hd),
        ScreenGeometry::Hd,
    )
    .await
    .expect("the Worker acknowledges the size");
    assert_eq!(updated["screen_geometry"], "hd");

    // A controlled screen keeps its session and hold state, and names the new
    // generation once the acknowledged size applied.
    match next_host_frame(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            bot: held_bot,
            controlled,
            held: leased,
            generation,
        } => {
            assert_eq!(held, session);
            assert_eq!(held_bot, bot.to_string());
            assert!(controlled);
            assert!(leased);
            assert_eq!(generation, 2, "the size change moves the generation");
        }
        other => panic!("expected the held screen's generation notice, got {other:?}"),
    }

    // The User still controls the screen: input reaches the Worker.
    send_viewer(
        &mut viewer,
        json!({"type": "input", "event": {"kind": "pointer", "x": 100, "y": 50}}),
    )
    .await;
    match next_control(&mut device).await {
        HostFrame::Control {
            session: sent,
            event,
            ..
        } => {
            assert_eq!(sent, session);
            assert_eq!(event, ControlEvent::Pointer { x: 100, y: 50 });
        }
        other => panic!("expected the viewer's pointer, got {other:?}"),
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
            assert_eq!(generation, 3, "the release is the next transition");
        }
        other => panic!("expected the release, got {other:?}"),
    }
    viewer.close(None).await.ok();
    finish_worker(
        &mut socket,
        device,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offline_or_version_twenty_worker_is_refused_without_recording_a_size() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;

    // No channel is up to apply the change, so the Space refuses it before
    // recording anything.
    let refused = try_command(
        &mut socket,
        Id::new(),
        geometry_update(computer, ScreenGeometry::Hd),
    )
    .await;
    let Err((ErrorCode::InvalidArgument, message)) = refused else {
        panic!("an offline Computer cannot change its size: {refused:?}");
    };
    assert!(
        message.contains("wake the Computer"),
        "the refusal says to wake the Computer: {message}"
    );
    assert_eq!(
        running.test_fields().state.read().unwrap().computers[&computer].screen_geometry,
        None,
        "the refused change is not recorded"
    );
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        0
    );

    // A version 20 Worker cannot decode the request, so a size change while it
    // is online is refused and names the update.
    let old = connect_worker_version(&running, &tokens, computer, Some(true), 20).await;
    wait_online(&mut socket, computer).await;
    let refused = try_command(
        &mut socket,
        Id::new(),
        geometry_update(computer, ScreenGeometry::Hd),
    )
    .await;
    let Err((ErrorCode::InvalidArgument, message)) = refused else {
        panic!("a version 20 Worker must refuse the change: {refused:?}");
    };
    assert!(
        message.contains("update the Computer"),
        "the refusal says to update the Computer: {message}"
    );
    assert_eq!(
        running.test_fields().state.read().unwrap().computers[&computer].screen_geometry,
        None,
        "the refused change is not recorded"
    );
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        0
    );
    finish_worker(
        &mut socket,
        old,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_resize_closes_the_link_and_restates_the_recorded_size() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;
    let updated = change_size(
        &mut socket,
        &mut device,
        geometry_update(computer, ScreenGeometry::Hd),
        ScreenGeometry::Hd,
    )
    .await
    .expect("the Worker acknowledges HD");
    assert_eq!(updated["screen_geometry"], "hd");
    expect_free_generation(&mut device, bot, 1).await;

    let update = try_command(
        &mut socket,
        Id::new(),
        geometry_update(computer, ScreenGeometry::Standard),
    );
    let worker = async {
        let (id, requested) = next_geometry_request(&mut device).await;
        assert_eq!(requested, ScreenGeometry::Standard);
        answer_geometry(
            &mut device,
            id,
            Some("the screen could not be resized: the X server refused it"),
        )
        .await;
    };
    let (refused, ()) = tokio::join!(update, worker);
    let Err((ErrorCode::Conflict, message)) = refused else {
        panic!("a failed resize is reported: {refused:?}");
    };
    assert!(
        message.contains("could not change its screen size"),
        "{message}"
    );
    expect_closed_without_screen_action(&mut device).await;
    wait_offline(&mut socket, computer).await;
    assert_eq!(
        running.test_fields().state.read().unwrap().computers[&computer].screen_geometry,
        Some(ScreenGeometry::Hd),
        "the failed resize is not recorded"
    );
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        1,
        "the failed resize moves no generation"
    );
    let mut reconnected = connect_worker(&running, &tokens, computer).await;
    expect_restated_geometry(&mut reconnected, ScreenGeometry::Hd).await;
    finish_worker(
        &mut socket,
        reconnected,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

// A size change whose acknowledgement is lost closes the link: the Worker may
// have resized while the record and generation still hold the previous tier.
// The reconnect restates the recorded size before the new link can carry an
// action.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_ack_times_out_closes_the_link_and_restates_the_recorded_size() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;
    let updated = change_size(
        &mut socket,
        &mut device,
        geometry_update(computer, ScreenGeometry::Hd),
        ScreenGeometry::Hd,
    )
    .await
    .expect("the Worker acknowledges HD");
    assert_eq!(updated["screen_geometry"], "hd");
    expect_free_generation(&mut device, bot, 1).await;

    // The Worker hears the Standard request, applies it, and never answers.
    let update = try_command(
        &mut socket,
        Id::new(),
        geometry_update(computer, ScreenGeometry::Standard),
    );
    let worker = async {
        let (_id, requested) = next_geometry_request(&mut device).await;
        assert_eq!(requested, ScreenGeometry::Standard);
    };
    let (refused, ()) = tokio::join!(update, worker);
    let Err((ErrorCode::Unavailable, message)) = refused else {
        panic!("an unanswered resize times out: {refused:?}");
    };
    assert!(message.contains("did not answer"), "{message}");

    // The link closes without carrying a screen action, and the record and
    // generation stay on HD.
    expect_closed_without_screen_action(&mut device).await;
    wait_offline(&mut socket, computer).await;
    assert_eq!(
        running.test_fields().state.read().unwrap().computers[&computer].screen_geometry,
        Some(ScreenGeometry::Hd),
        "the timed-out resize is not recorded"
    );
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        1,
        "the timed-out resize moves no generation"
    );

    // The reconnect restates the recorded HD size before any screen notice.
    let mut reconnected = connect_worker(&running, &tokens, computer).await;
    expect_restated_geometry(&mut reconnected, ScreenGeometry::Hd).await;
    finish_worker(
        &mut socket,
        reconnected,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_during_the_resize_records_nothing() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;

    let update = try_command(
        &mut socket,
        Id::new(),
        geometry_update(computer, ScreenGeometry::Hd),
    );
    let worker = async {
        let (_id, requested) = next_geometry_request(&mut device).await;
        assert_eq!(requested, ScreenGeometry::Hd);
        // The channel ends before the Worker answers.
        device.close(None).await.expect("the Worker channel closes");
    };
    let (refused, ()) = tokio::join!(update, worker);
    let Err((ErrorCode::InvalidArgument, message)) = refused else {
        panic!("a lost channel fails the change: {refused:?}");
    };
    assert!(message.contains("went offline"), "{message}");
    assert_eq!(
        running.test_fields().state.read().unwrap().computers[&computer].screen_geometry,
        None,
        "the lost resize is not recorded"
    );
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        0,
        "the lost resize moves no generation"
    );
    wait_offline(&mut socket, computer).await;
    finish_worker(
        &mut socket,
        device,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_resize_replays_without_asking_the_worker() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;

    let command_id = Id::new();
    let call = geometry_update(computer, ScreenGeometry::Hd);
    let worker = async {
        let (id, requested) = next_geometry_request(&mut device).await;
        assert_eq!(requested, ScreenGeometry::Hd);
        answer_geometry(&mut device, id, None).await;
    };
    let (first, ()) = tokio::join!(try_command(&mut socket, command_id, call.clone()), worker);
    let (_, view) = first.expect("the Worker acknowledges the size");
    assert_eq!(view["screen_geometry"], "hd");
    expect_free_generation(&mut device, bot, 1).await;

    // Reusing the recorded command returns its answer and never asks the
    // Worker for the size again.
    let (_, replay) = try_command(&mut socket, command_id, call)
        .await
        .expect("the recorded command replays");
    assert_eq!(replay["screen_geometry"], "hd");
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        online_of(&listed, computer),
        "a replay leaves the Worker's link open: {listed}"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(150), next_host_frame(&mut device))
            .await
            .is_err(),
        "a replay sends no second size request"
    );
    finish_worker(
        &mut socket,
        device,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnecting_worker_hears_the_recorded_screen_size() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;

    let updated = change_size(
        &mut socket,
        &mut device,
        geometry_update(computer, ScreenGeometry::Hd),
        ScreenGeometry::Hd,
    )
    .await
    .expect("the Worker acknowledges the size");
    assert_eq!(updated["screen_geometry"], "hd");
    expect_free_generation(&mut device, bot, 1).await;
    device.close(None).await.ok();
    wait_offline(&mut socket, computer).await;

    // The reconnect restates the recorded size before any screen notice.
    let mut reconnected = connect_worker(&running, &tokens, computer).await;
    match next_host_frame(&mut reconnected).await {
        HostFrame::ScreenGeometry { geometry } => assert_eq!(geometry, ScreenGeometry::Hd),
        other => panic!("expected the recorded screen size, got {other:?}"),
    }
    finish_worker(
        &mut socket,
        reconnected,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_twenty_worker_is_refused_for_a_recorded_hd_size_and_served_for_standard() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;
    let updated = change_size(
        &mut socket,
        &mut device,
        geometry_update(computer, ScreenGeometry::Hd),
        ScreenGeometry::Hd,
    )
    .await
    .expect("the Worker acknowledges the size");
    assert_eq!(updated["screen_geometry"], "hd");
    expect_free_generation(&mut device, bot, 1).await;
    device.close(None).await.ok();
    wait_offline(&mut socket, computer).await;

    // A version 20 Worker would keep standard desktops while the Space names
    // HD, so its reconnect is refused without a Welcome.
    let mut old = connect_worker_version(&running, &tokens, computer, Some(true), 20).await;
    let refused = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match old.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break true,
                Some(Ok(Message::Text(_))) => break false,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await
    .expect("the Space answers the reconnecting Worker");
    assert!(
        refused,
        "a version 20 Worker is refused while HD is recorded"
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        !online_of(&listed, computer),
        "the refused Worker never comes online: {listed}"
    );

    // A version 21 Worker reconnects, hears the recorded size, and changes it
    // back to Standard through an acknowledged request.
    let mut device = connect_worker(&running, &tokens, computer).await;
    match next_host_frame(&mut device).await {
        HostFrame::ScreenGeometry { geometry } => assert_eq!(geometry, ScreenGeometry::Hd),
        other => panic!("expected the recorded screen size, got {other:?}"),
    }
    wait_online(&mut socket, computer).await;
    let updated = change_size(
        &mut socket,
        &mut device,
        geometry_update(computer, ScreenGeometry::Standard),
        ScreenGeometry::Standard,
    )
    .await
    .expect("the Worker acknowledges the standard size");
    assert_eq!(updated["screen_geometry"], "standard");
    expect_free_generation(&mut device, bot, 2).await;
    device.close(None).await.ok();
    wait_offline(&mut socket, computer).await;

    // The standard recorded size is what a version 20 Worker already uses, so
    // it connects normally and hears no geometry frame.
    let mut standard = connect_worker_version(&running, &tokens, computer, Some(true), 20).await;
    wait_online(&mut socket, computer).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(150), next_host_frame(&mut standard))
            .await
            .is_err(),
        "a version 20 Worker hears no geometry frame for a standard size"
    );
    finish_worker(
        &mut socket,
        standard,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_computer_changes_its_size_and_stays_shared() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (_bot, _chat, space) = hosted_bot(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, space).await;
    wait_online(&mut socket, space).await;

    let updated = change_size(
        &mut socket,
        &mut device,
        resolution_update(space, ComputerSharing::Shared, Some(ScreenGeometry::Hd)),
        ScreenGeometry::Hd,
    )
    .await
    .expect("the Space Computer resizes");
    assert_eq!(updated["screen_geometry"], "hd");
    assert_eq!(updated["space"], true);
    assert_eq!(updated["sharing"], "shared");
    assert_eq!(
        running.test_fields().state.read().unwrap().computers[&space].screen_geometry,
        Some(ScreenGeometry::Hd)
    );
    finish_worker(
        &mut socket,
        device,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_computer_without_a_screen_cannot_be_resized() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;
    let device = connect_worker_with_screen(&running, &tokens, computer, Some(false)).await;
    wait_online(&mut socket, computer).await;

    let refused = try_command(
        &mut socket,
        Id::new(),
        geometry_update(computer, ScreenGeometry::Hd),
    )
    .await;
    let Err((ErrorCode::InvalidArgument, message)) = refused else {
        panic!("a Hosted Computer without a screen cannot resize: {refused:?}");
    };
    assert!(message.contains("no screen"), "{message}");
    assert_eq!(
        running.test_fields().state.read().unwrap().computers[&computer].screen_geometry,
        None
    );
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        0
    );
    finish_worker(
        &mut socket,
        device,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}

// A screen action waits behind an unacknowledged size change, and after the
// change commits the action is checked against the new generation: the click
// the Model decided before the change is refused and never dispatched, then a
// fresh screenshot runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_screen_action_waits_for_a_pending_resize_then_checks_the_new_generation() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tools(&[(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        )]),
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add_images(base)).await;
    let (bot, chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;
    let run = run_of(&submit(&mut socket, chat, "click it", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    let update = try_command(
        &mut socket,
        Id::new(),
        geometry_update(computer, ScreenGeometry::Hd),
    );
    let worker = async {
        let (id, requested) = next_geometry_request(&mut device).await;
        assert_eq!(requested, ScreenGeometry::Hd);
        // The Model's click reply is ready while the ack is withheld. Its
        // action must wait behind the size change instead of reaching the
        // Worker at the old generation.
        gates[0].open();
        assert!(
            tokio::time::timeout(Duration::from_millis(200), next_host_frame(&mut device))
                .await
                .is_err(),
            "a screen action must not reach the Worker while the size change waits for its ack"
        );
        answer_geometry(&mut device, id, None).await;
    };
    let (updated, ()) = tokio::join!(update, worker);
    let updated = updated.expect("the size change commits").1;
    assert_eq!(updated["screen_geometry"], "hd");

    // The new generation is recorded and stated; the stale click is refused
    // and the run takes a fresh picture.
    expect_free_generation(&mut device, bot, 1).await;
    let look = answer_screen_picture(&mut device).await;
    assert!(
        matches!(
            look,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            }
        ),
        "the stale click is refused and the run looks again: {look:?}"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A screen action already in flight holds the geometry gate through its
// answer, so the size change waits for it to finish.
#[tokio::test(flavor = "multi_thread")]
async fn an_in_flight_screen_action_makes_the_resize_wait() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![tool("screenshot", json!({})), text("done")]).await;
    command(&mut socket, Id::new(), provider_add_images(base)).await;
    let (bot, chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;
    let run = run_of(&submit(&mut socket, chat, "look", None).await);
    let (action_id, action) = match next_host_frame(&mut device).await {
        HostFrame::Action { id, action, .. } => (id, action),
        other => panic!("expected the screenshot action, got {other:?}"),
    };
    assert!(
        matches!(
            action,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            }
        ),
        "the run's screenshot is in flight: {action:?}"
    );

    let update = try_command(
        &mut socket,
        Id::new(),
        geometry_update(computer, ScreenGeometry::Hd),
    );
    let worker = async {
        // The answer is withheld; the resize cannot reach the Worker until
        // the in-flight action finishes.
        assert!(
            tokio::time::timeout(Duration::from_millis(200), next_host_frame(&mut device))
                .await
                .is_err(),
            "the resize must wait for the in-flight screen action"
        );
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
        let (id, requested) = next_geometry_request(&mut device).await;
        assert_eq!(requested, ScreenGeometry::Hd);
        answer_geometry(&mut device, id, None).await;
    };
    let (updated, ()) = tokio::join!(update, worker);
    let updated = updated
        .expect("the resize runs after the action finishes")
        .1;
    assert_eq!(updated["screen_geometry"], "hd");
    expect_free_generation(&mut device, bot, 1).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// Holding the screen's control guard while a size change and a screen action
// run proves the gate order has no cycle: the size change takes the gate then
// the control guard for its generation notice, while the action waits behind
// the gate and checks the control guard when it gets in.
#[tokio::test(flavor = "multi_thread")]
async fn a_size_change_and_a_control_change_do_not_deadlock() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tools(&[(
            "screen_act",
            act(json!({"kind": "left_click", "x": 10, "y": 20})),
        )]),
        tool("screenshot", json!({})),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add_images(base)).await;
    let (bot, chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;
    let run = run_of(&submit(&mut socket, chat, "click it", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    // Hold the screen's control guard, as a claim or release does.
    let control = running
        .test_fields()
        .screens
        .lock_control(computer, bot)
        .await
        .expect("the screen's control guard");
    let control = std::sync::Mutex::new(Some(control));
    let update = try_command(
        &mut socket,
        Id::new(),
        geometry_update(computer, ScreenGeometry::Hd),
    );
    let worker = async {
        gates[0].open();
        let (id, requested) = next_geometry_request(&mut device).await;
        assert_eq!(requested, ScreenGeometry::Hd);
        answer_geometry(&mut device, id, None).await;
        // Give the size change time to reach its generation notice, which
        // needs the control guard, while the click waits on the geometry gate.
        tokio::time::sleep(Duration::from_millis(150)).await;
        drop(control.lock().expect("control slot").take());
    };
    let (updated, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(update, worker)
    })
    .await
    .expect("the size change and the screen action complete without a deadlock");
    let updated = updated.expect("the size change commits").1;
    assert_eq!(updated["screen_geometry"], "hd");
    expect_free_generation(&mut device, bot, 1).await;
    let look = answer_screen_picture(&mut device).await;
    assert!(
        matches!(
            look,
            WireAction::Screen {
                command: neha_computer::screen_driver::ScreenCommand::Screenshot,
            }
        ),
        "the stale click is refused and the run looks again: {look:?}"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// If the recorded append fails after the Worker acknowledged the size, the
// link closes so the reconnect restates the recorded size instead of running
// actions on an unrecorded desktop.
#[tokio::test(flavor = "multi_thread")]
async fn an_append_failure_after_the_ack_closes_the_link_and_restates_the_recorded_size() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = resizable_computer(&mut socket).await;
    let mut device = connect_worker(&running, &tokens, computer).await;
    wait_online(&mut socket, computer).await;
    let updated = change_size(
        &mut socket,
        &mut device,
        geometry_update(computer, ScreenGeometry::Hd),
        ScreenGeometry::Hd,
    )
    .await
    .expect("the Worker acknowledges HD");
    assert_eq!(updated["screen_geometry"], "hd");
    expect_free_generation(&mut device, bot, 1).await;

    let call = geometry_update(computer, ScreenGeometry::Standard);
    let fingerprint = neha_space::test_support::commands::command_fingerprint(&call);
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test(fingerprint);
    let update = try_command(&mut socket, Id::new(), call);
    let worker = async {
        let (id, requested) = next_geometry_request(&mut device).await;
        assert_eq!(requested, ScreenGeometry::Standard);
        answer_geometry(&mut device, id, None).await;
    };
    let (refused, ()) = tokio::join!(update, worker);
    assert!(
        refused.is_err(),
        "the failed append is reported: {refused:?}"
    );

    expect_closed_without_screen_action(&mut device).await;
    wait_offline(&mut socket, computer).await;
    assert_eq!(
        running.test_fields().state.read().unwrap().computers[&computer].screen_geometry,
        Some(ScreenGeometry::Hd),
        "the unrecorded size stays out of the record"
    );
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .screen_generation(computer, bot),
        1,
        "the failed append moves no generation"
    );
    let mut reconnected = connect_worker(&running, &tokens, computer).await;
    expect_restated_geometry(&mut reconnected, ScreenGeometry::Hd).await;
    finish_worker(
        &mut socket,
        reconnected,
        tokio::spawn(async {}),
        supervisor_task,
        running,
    )
    .await;
}
