//! Space shutdown, connection teardown, and immediate home reuse.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_a_socket_still_waiting_for_hello() {
    let (dir, running, invite) = running().await;
    let (admin_socket, token) = admin(&running, &invite).await;
    // A raw client that connected and never greeted holds a connection
    // handler, and with it a server handle that keeps the home lock. The stop
    // must end that wait so the home is free at once, without a retry.
    let mut silent = open_silent_socket(&running, &token).await;

    running.shutdown().await;
    let restarted = neha_space::start(test_home(dir.path()), 0)
        .await
        .expect("the home opens immediately after a stop");

    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), silent.next())
        .await
        .expect("the silent socket ended");
    assert!(
        matches!(ended, None | Some(Ok(Message::Close(_))) | Some(Err(_))),
        "the stopped Space ends a socket still waiting for hello: {ended:?}"
    );

    drop(admin_socket);
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_every_silent_socket_before_the_home_opens() {
    let (dir, running, invite) = running().await;
    let (_admin_socket, token) = admin(&running, &invite).await;
    // Two raw clients hold two connection handlers. The stop must count both
    // out before it returns, so the home opens without a retry even under load.
    let mut first = open_silent_socket(&running, &token).await;
    let mut second = open_silent_socket(&running, &token).await;

    running.shutdown().await;
    let restarted = neha_space::start(test_home(dir.path()), 0)
        .await
        .expect("the home opens immediately after a stop");

    for silent in [&mut first, &mut second] {
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), silent.next())
            .await
            .expect("the silent socket ended");
        assert!(
            matches!(ended, None | Some(Ok(Message::Close(_))) | Some(Err(_))),
            "the stopped Space ends every socket still waiting for hello: {ended:?}"
        );
    }
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_after_repeated_subscriptions_reopens_immediately() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // Every repeated Subscribe replaces the event forwarder, and each replaced
    // forwarder owns a server handle until its teardown completes.
    for _ in 0..8 {
        let (_cursor, _events) = snapshot_events(&mut socket).await;
    }

    running.shutdown().await;
    let restarted = neha_space::start(test_home(dir.path()), 0)
        .await
        .expect("the home opens immediately after a stop");

    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
        .await
        .expect("the socket ended");
    assert!(
        matches!(ended, None | Some(Ok(Message::Close(_))) | Some(Err(_))),
        "the stopped Space ends the socket: {ended:?}"
    );

    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_active_screens_before_the_home_opens() {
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
    let invite = String::new();
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    // An active browser viewer and the Computer's screen line for it: both
    // upgrades hold a server handle when the stop starts.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, served_bot) = next_screen_open(&mut device).await;
    assert_eq!(served_bot, bot.to_string());
    let mut picture_request = format!(
        "ws://{}/api/computer/screen?session={session}",
        running.addr
    )
    .into_client_request()
    .unwrap();
    picture_request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", worker_token(&tokens, computer))
            .parse()
            .unwrap(),
    );
    let (mut picture, _) = tokio_tungstenite::connect_async(picture_request)
        .await
        .unwrap();
    // A Computer frame reaches the viewer, so both handlers are live: the
    // relay test covers the viewer-to-Computer direction.
    picture
        .send(Message::Binary(vec![1, 2, 3].into()))
        .await
        .unwrap();
    // The worker-backed watch announces the desktop start before the picture.
    assert_eq!(next_viewer_phase(&mut viewer).await, "starting_desktop");
    assert_eq!(
        viewer.next().await.unwrap().unwrap(),
        Message::Binary(vec![1, 2, 3].into())
    );

    running.shutdown().await;
    let restarted = start_with_worker_config(
        test_home(directory.path()),
        0,
        Some(neha_space::workers::WorkerConfig::for_test(
            supervisor,
            "supervisor-secret",
            false,
            Duration::from_secs(3600),
        )),
    )
    .await
    .expect("the home opens immediately after a stop");

    for (label, peer) in [
        ("browser viewer", &mut *viewer),
        ("computer screen", &mut picture),
    ] {
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match peer.next().await {
                    None | Some(Ok(Message::Close(_))) | Some(Err(_)) => return,
                    Some(Ok(_)) => continue,
                }
            }
        })
        .await;
        assert!(
            ended.is_ok(),
            "the stopped Space ends the {label} connection"
        );
    }
    let device_ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match device.next().await {
                None | Some(Ok(Message::Close(_))) | Some(Err(_)) => return,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await;
    assert!(
        device_ended.is_ok(),
        "the stopped Space ends the Computer channel"
    );

    drop(socket);
    provider_task.abort();
    supervisor_task.abort();
    restarted.shutdown().await;
}
