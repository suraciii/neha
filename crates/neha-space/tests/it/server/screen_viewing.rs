//! Screen watching, ownership, reconnects, and queue limits.

use super::*;

use neha_space::screens::{
    FLOW_HARD_WRITE_LATENCY, FLOW_MIN_CHUNK_BYTES, FLOW_QUALITY_START, FLOW_QUALITY_STEP,
    FLOW_SOFT_WRITE_COUNT, FLOW_SOFT_WRITE_LATENCY,
};

/// Captures structured screen lifecycle events for the assertions below.
///
/// The subscriber is thread-local and these tests run on a current-thread
/// runtime, so the server task and the test share the captured events.
mod screen_logs {
    use std::sync::{Arc, Mutex};

    use tracing::Subscriber;
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

    #[derive(Clone, Default)]
    pub(super) struct Captured(Arc<Mutex<Vec<Vec<String>>>>);

    struct Recorded(Vec<String>);

    impl Visit for Recorded {
        fn record_str(&mut self, field: &Field, value: &str) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_u64(&mut self, field: &Field, value: u64) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_bool(&mut self, field: &Field, value: bool) {
            self.0.push(format!("{}={value}", field.name()));
        }
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.push(format!("{}={value:?}", field.name()));
        }
    }

    impl<S: Subscriber> Layer<S> for Captured {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            let mut record = Recorded(vec![
                format!("level={}", event.metadata().level()),
                format!("target={}", event.metadata().target()),
            ]);
            event.record(&mut record);
            self.0.lock().unwrap().push(record.0);
        }
    }

    /// Installs the capture on this test thread and returns its handle.
    pub(super) fn capture() -> (Captured, tracing::subscriber::DefaultGuard) {
        let events = Captured::default();
        let subscriber = tracing_subscriber::registry().with(events.clone());
        let guard = tracing::subscriber::set_default(subscriber);
        (events, guard)
    }

    impl Captured {
        pub(super) fn events(&self) -> Vec<Vec<String>> {
            self.0.lock().unwrap().clone()
        }
    }

    /// Returns the captured events whose `event` field equals `name`.
    pub(super) fn named<'a>(events: &'a [Vec<String>], name: &str) -> Vec<&'a Vec<String>> {
        let wanted = format!("event={name}");
        events
            .iter()
            .filter(|record| record.iter().any(|field| field == &wanted))
            .collect()
    }

    pub(super) fn recorded<'a>(record: &'a [String], name: &str) -> Option<&'a str> {
        record
            .iter()
            .find_map(|field| field.strip_prefix(&format!("{name}=")))
    }

    pub(super) fn field_names(record: &[String]) -> Vec<&str> {
        let mut names: Vec<&str> = record
            .iter()
            .filter_map(|field| field.split_once('=').map(|(name, _)| name))
            .collect();
        names.sort_unstable();
        names
    }
}

/// Takes the Computer's screen request and connects the picture for it.
async fn attach_picture(
    running: &Running,
    tokens: &WorkerTokens,
    computer: Id,
    device: &mut Socket,
) -> (String, Socket) {
    attach_picture_with_token(running, &worker_token(tokens, computer), device).await
}

/// Connects the picture for one screen request with the Computer's own token.
async fn attach_picture_with_token(
    running: &Running,
    token: &str,
    device: &mut Socket,
) -> (String, Socket) {
    let (session, _) = next_screen_open(device).await;
    let mut request = format!(
        "ws://{}/api/computer/screen?session={session}",
        running.addr
    )
    .into_client_request()
    .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (picture, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    (session, picture.into())
}

/// Returns the next picture chunk a viewer receives, failing on anything else.
async fn next_viewer_binary(viewer: &mut Socket) -> Vec<u8> {
    loop {
        match viewer.next().await.unwrap().unwrap() {
            Message::Binary(bytes) => return bytes.to_vec(),
            Message::Text(text) => panic!("expected a picture chunk, got text {text:?}"),
            _ => continue,
        }
    }
}

// A viewer whose picture writes back up is asked for lower quality in steps,
// while the Space keeps relaying the opaque RFB chunks whole and in order.
#[tokio::test(flavor = "multi_thread")]
async fn a_lagging_viewer_is_asked_for_lower_quality_without_touching_the_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    let mut viewer = open_viewer(&running, bot, &account_token).await;
    let (_session, mut picture) = attach_picture(&running, &tokens, computer, &mut device).await;
    assert_eq!(next_viewer_phase(&mut viewer).await, "starting_desktop");

    // Three slow writes in a row are sustained soft lag: the Space asks for
    // the first lower quality while the watch stays alive.
    neha_space::test_support::server::script_viewer_lag_for_test(
        bot,
        vec![FLOW_SOFT_WRITE_LATENCY; FLOW_SOFT_WRITE_COUNT as usize],
    );
    let chunks = [
        vec![1u8; FLOW_MIN_CHUNK_BYTES],
        vec![0xAB; 64 * 1024],
        vec![4u8; FLOW_MIN_CHUNK_BYTES],
    ];
    for chunk in &chunks {
        picture
            .send(Message::Binary(chunk.clone().into()))
            .await
            .unwrap();
        assert_eq!(
            next_viewer_binary(&mut viewer).await,
            *chunk,
            "the opaque chunk is relayed whole and in order"
        );
    }
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the lagging viewer is asked for lower quality");
    assert_eq!(
        told,
        json!({
            "type": "flow",
            "action": "lower_quality",
            "quality": FLOW_QUALITY_START - FLOW_QUALITY_STEP,
        })
    );
    assert!(
        running
            .test_fields()
            .screens
            .watched_bots()
            .contains(&(computer, bot)),
        "lowering quality keeps the watch"
    );

    // The watch still relays the next chunk untouched.
    let alive = vec![7, 8, 9];
    picture
        .send(Message::Binary(alive.clone().into()))
        .await
        .unwrap();
    assert_eq!(next_viewer_binary(&mut viewer).await, alive);

    // A second sustained run steps quality down once more.
    neha_space::test_support::server::script_viewer_lag_for_test(
        bot,
        vec![FLOW_SOFT_WRITE_LATENCY; FLOW_SOFT_WRITE_COUNT as usize],
    );
    for index in 0..FLOW_SOFT_WRITE_COUNT {
        let chunk = vec![index as u8; FLOW_MIN_CHUNK_BYTES];
        picture
            .send(Message::Binary(chunk.clone().into()))
            .await
            .unwrap();
        assert_eq!(next_viewer_binary(&mut viewer).await, chunk);
    }
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the second sustained run steps quality down again");
    assert_eq!(
        told,
        json!({
            "type": "flow",
            "action": "lower_quality",
            "quality": FLOW_QUALITY_START - 2 * FLOW_QUALITY_STEP,
        })
    );

    viewer.close(None).await.ok();
    picture.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A viewer whose picture write is hard-lagged is told to reconnect and its
// watch ends through the ordinary teardown, leaving control in its grace.
#[tokio::test(flavor = "multi_thread")]
async fn a_hard_lagging_viewer_is_told_to_reconnect_and_the_watch_ends_cleanly() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    let mut viewer = open_viewer(&running, bot, &account_token).await;
    let (session, mut picture) = attach_picture(&running, &tokens, computer, &mut device).await;
    assert_eq!(next_viewer_phase(&mut viewer).await, "starting_desktop");

    // Take control so the end of the watch can be checked against the
    // account's reconnect grace.
    claim(&mut viewer).await;
    expect_control_state(&mut viewer, true).await;
    assert!(matches!(
        next_control_mode(&mut device).await,
        HostFrame::ControlMode {
            controlled: true,
            ..
        }
    ));

    // One hard-lagging picture write names the reason and ends the watch. The
    // chunk is below the soft-lag window: a single write that stalls past the
    // hard limit still ends the watch whatever its size.
    neha_space::test_support::server::script_viewer_lag_for_test(
        bot,
        vec![FLOW_HARD_WRITE_LATENCY],
    );
    let chunk = vec![9u8; 512];
    picture
        .send(Message::Binary(chunk.clone().into()))
        .await
        .unwrap();
    assert_eq!(next_viewer_binary(&mut viewer).await, chunk);
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the hard-lagging viewer is told to reconnect");
    assert_eq!(
        told,
        json!({"type": "flow", "action": "reconnect", "code": "lagging"})
    );
    // The Computer hears the screen close and the account's control waits in
    // its grace for the viewer's reconnect.
    expect_held_through_grace(&mut device, &session).await;
    let ended = tokio::time::timeout(Duration::from_secs(5), viewer.next())
        .await
        .expect("the viewer stream ends");
    assert!(
        matches!(ended, None | Some(Ok(Message::Close(_))) | Some(Err(_))),
        "the watch ends, got {ended:?}"
    );
    assert!(
        running.test_fields().screens.watched_bots().is_empty(),
        "the ended watch leaves no session behind"
    );
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .is_some(),
        "the control waits for the account's reconnect"
    );

    picture.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A Local Computer streams its daemon's own RFB, which has no JPEG quality
// setting the Space could ask it to lower: slow writes to a Local viewer
// never send flow frames and the watch keeps relaying the picture.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_viewer_is_never_asked_for_a_flow_change() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let (bot, _chat, _bot_computer) = create_bot(&mut socket).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove { bot, computer },
    )
    .await;
    let mut device = raw_computer(&running, &machine).await;
    let hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION,
        "computer": computer,
        "workspace": "/tmp",
        "sandbox": true,
        "supports_screen": true,
        "supports_local_viewing": true,
        "supports_local_control": true,
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    wait_online(&mut socket, computer).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (_session, mut picture) = attach_picture_with_token(&running, &machine, &mut device).await;
    assert_eq!(
        next_viewer_capabilities(&mut viewer).await["type"],
        "capabilities"
    );

    // Script a sustained soft run followed by a hard write. If the flow
    // policy ran for Local, the next binary read would see a flow text frame
    // (or a closed watch) instead of the next chunk.
    let mut latencies = vec![FLOW_SOFT_WRITE_LATENCY; FLOW_SOFT_WRITE_COUNT as usize];
    latencies.push(FLOW_HARD_WRITE_LATENCY);
    neha_space::test_support::server::script_viewer_lag_for_test(bot, latencies);
    for chunk in [vec![1, 2, 3], vec![4, 5, 6], vec![7, 8, 9], vec![10, 11]] {
        picture
            .send(Message::Binary(chunk.clone().into()))
            .await
            .unwrap();
        assert_eq!(next_viewer_binary(&mut viewer).await, chunk);
    }
    // A write after the hard-lagged one still relays: the Local watch lived.
    let last = vec![12, 13, 14];
    picture
        .send(Message::Binary(last.clone().into()))
        .await
        .unwrap();
    assert_eq!(next_viewer_binary(&mut viewer).await, last);
    assert!(
        running
            .test_fields()
            .screens
            .watched_bots()
            .contains(&(computer, bot))
    );

    viewer.close(None).await.ok();
    picture.close(None).await.ok();
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// A viewer that stops reading holds a picture write open past the write
// limit: the Space ends the watch through its ordinary teardown instead of
// leaking the session or the account's control.
#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_viewer_write_ends_the_watch_through_the_write_limit() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    let mut viewer = open_viewer(&running, bot, &account_token).await;
    let (session, mut picture) = attach_picture(&running, &tokens, computer, &mut device).await;
    assert_eq!(next_viewer_phase(&mut viewer).await, "starting_desktop");
    claim(&mut viewer).await;
    expect_control_state(&mut viewer, true).await;
    assert!(matches!(
        next_control_mode(&mut device).await,
        HostFrame::ControlMode {
            controlled: true,
            ..
        }
    ));

    // Shorten this Bot's viewer write limit and stall its next write, so the
    // write stays genuinely pending inside the bounded writer.
    neha_space::test_support::server::limit_viewer_writes_for_test(bot, Duration::from_millis(150));
    let (reached, _release) = neha_space::test_support::server::stall_viewer_write_for_test(bot);
    picture
        .send(Message::Binary(vec![1u8; 64].into()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the Space started writing the picture chunk to the stalled viewer");
    // The chunk never reaches the viewer; the write limit ends the watch.
    let ended = tokio::time::timeout(Duration::from_secs(5), viewer.next())
        .await
        .expect("the stalled write ends the watch");
    assert!(
        matches!(ended, None | Some(Ok(Message::Close(_))) | Some(Err(_))),
        "the watch ends, got {ended:?}"
    );
    expect_held_through_grace(&mut device, &session).await;
    assert!(
        running.test_fields().screens.watched_bots().is_empty(),
        "the ended watch leaves no session behind"
    );
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .is_some(),
        "the control waits for the account's reconnect"
    );

    picture.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A full picture queue never hides a same-account takeover: the old session
// still receives the control frame that its keyboard and mouse no longer reach
// the desktop.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_picture_queue_never_drops_a_same_account_takeover_notice() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    let mut controller = open_viewer(&running, bot, &account_token).await;
    let (session, mut picture) = attach_picture(&running, &tokens, computer, &mut device).await;
    assert_eq!(next_viewer_phase(&mut controller).await, "starting_desktop");
    claim(&mut controller).await;
    expect_control_state(&mut controller, true).await;
    assert!(matches!(
        next_control_mode(&mut device).await,
        HostFrame::ControlMode {
            controlled: true,
            ..
        }
    ));

    // Hold the next picture write so the viewer loop is not draining its
    // picture channel while the Computer fills all 32 slots.
    let (reached, release) = neha_space::test_support::server::stall_viewer_write_for_test(bot);
    picture
        .send(Message::Binary(vec![1u8; 64].into()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the Space is writing the first picture chunk");
    for _ in 0..neha_space::screens::SCREEN_QUEUE {
        picture
            .send(Message::Binary(vec![2u8; 64].into()))
            .await
            .unwrap();
    }
    let screens = running.test_fields().screens;
    tokio::time::timeout(Duration::from_secs(5), async {
        while screens.picture_backlog_for_test(&session) < neha_space::screens::SCREEN_QUEUE {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the 32-slot picture queue fills");

    // Another tab of the same account takes the live lease over while the old
    // tab's picture queue is full.
    let mut replacement = open_viewer(&running, bot, &account_token).await;
    next_screen_open(&mut device).await;
    claim(&mut replacement).await;
    assert!(matches!(
        next_control_mode(&mut device).await,
        HostFrame::ControlMode {
            controlled: true,
            ..
        }
    ));

    // Let the stalled picture write finish. Its own binary frame is sent
    // first; the takeover notice must be the very next frame, ahead of every
    // one of the 32 queued picture chunks.
    release.notify_one();
    let first = tokio::time::timeout(Duration::from_secs(5), controller.next())
        .await
        .expect("the stalled picture write finishes")
        .expect("the viewer stream stays open")
        .expect("the stalled picture frame arrives");
    assert!(
        matches!(first, Message::Binary(_)),
        "the stalled picture is the only frame sent before the takeover notice: {first:?}"
    );
    let next = tokio::time::timeout(Duration::from_secs(5), controller.next())
        .await
        .expect("the takeover notice arrives behind a full picture queue")
        .expect("the viewer stream stays open")
        .expect("the takeover notice arrives");
    let Message::Text(text) = next else {
        panic!(
            "a full picture queue must not put a queued picture ahead of the takeover notice: {next:?}"
        );
    };
    let told: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
    assert_eq!(told, json!({"type": "control", "controlled": false}));

    replacement.close(None).await.ok();
    controller.close(None).await.ok();
    picture.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// The Space starts the account's control grace while it tears the old watch
// down and closes the old viewer only after that. The old socket staying open
// until teardown finishes is what lets a replacement opened after the close
// inherit the account's control.
#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_viewer_inherits_control_after_a_delayed_teardown() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    let mut viewer = open_viewer(&running, bot, &account_token).await;
    let (session, mut picture) = attach_picture(&running, &tokens, computer, &mut device).await;
    assert_eq!(next_viewer_phase(&mut viewer).await, "starting_desktop");
    claim(&mut viewer).await;
    expect_control_state(&mut viewer, true).await;
    assert!(matches!(
        next_control_mode(&mut device).await,
        HostFrame::ControlMode {
            controlled: true,
            ..
        }
    ));

    // Hold the old watch's teardown after its hard-lag frame so the close of
    // its socket is delayed past the point where the Space names why.
    let pause = neha_space::test_support::server::pause_viewer_teardown_for_test(bot);
    neha_space::test_support::server::script_viewer_lag_for_test(
        bot,
        vec![FLOW_HARD_WRITE_LATENCY],
    );
    let chunk = vec![1u8; FLOW_MIN_CHUNK_BYTES];
    picture
        .send(Message::Binary(chunk.clone().into()))
        .await
        .unwrap();
    assert_eq!(next_viewer_binary(&mut viewer).await, chunk);
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the hard-lagging viewer is told to reconnect");
    assert_eq!(
        told,
        json!({"type": "flow", "action": "reconnect", "code": "lagging"})
    );
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the watch reached its teardown");
    // While teardown is held, the old socket has not closed and the old
    // session still holds the control, so a replacement opened now would not
    // inherit it.
    assert!(
        tokio::time::timeout(Duration::from_millis(150), viewer.next())
            .await
            .is_err(),
        "the old watch stays open until its teardown runs"
    );
    assert_eq!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .map(|held| held.controlled),
        Some(true),
        "the old session still holds control while teardown is held"
    );

    pause.release();
    expect_held_through_grace(&mut device, &session).await;
    let ended = tokio::time::timeout(Duration::from_secs(5), viewer.next())
        .await
        .expect("the old watch stream ends");
    assert!(
        matches!(ended, None | Some(Ok(Message::Close(_))) | Some(Err(_))),
        "the old watch ends, got {ended:?}"
    );

    // The replacement opens after the old socket closed and inherits the
    // account's control for the new session.
    let mut replacement = open_viewer(&running, bot, &account_token).await;
    let (replacement_session, _) = next_screen_open(&mut device).await;
    assert_ne!(replacement_session, session);
    expect_control_state(&mut replacement, true).await;
    assert!(matches!(
        next_control_mode(&mut device).await,
        HostFrame::ControlMode {
            controlled: true,
            ..
        }
    ));
    assert_eq!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .map(|held| held.controlled),
        Some(true),
        "the replacement session routes the account's control"
    );

    replacement.close(None).await.ok();
    picture.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A screen is relayed: the Space asks the Computer for it on the control
// channel, the Computer answers on a connection of its own, and the viewer
// reads the picture from the Space.
#[tokio::test]
async fn a_screen_is_relayed_between_a_viewer_and_its_computer() {
    let (logs, _guard) = screen_logs::capture();
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    let bot_id = bot.to_string();
    let computer_id = computer.to_string();

    // The viewer's connection: the Space answers by asking the Computer.
    let viewer_url = format!("ws://{}/api/screens/{bot}", running.addr);
    let mut request = viewer_url.into_client_request().unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {account_token}").parse().unwrap(),
    );
    let (mut viewer, _) = tokio_tungstenite::connect_async(request).await.unwrap();

    let (session, asked_bot) = next_screen_open(&mut device).await;
    assert_eq!(asked_bot, bot.to_string());

    // The Computer's own connection for that session carries the picture.
    let mut worker_request = format!(
        "ws://{}/api/computer/screen?session={session}",
        running.addr
    )
    .into_client_request()
    .unwrap();
    worker_request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", worker_token(&tokens, computer))
            .parse()
            .unwrap(),
    );
    let (mut picture, _) = tokio_tungstenite::connect_async(worker_request)
        .await
        .unwrap();
    picture
        .send(Message::Binary(vec![1, 2, 3].into()))
        .await
        .unwrap();

    // The worker-backed watch is told that the desktop is starting before any
    // picture can arrive.
    assert_eq!(next_viewer_phase(&mut viewer).await, "starting_desktop");
    let seen = viewer.next().await.unwrap().unwrap();
    assert_eq!(seen, Message::Binary(vec![1, 2, 3].into()));

    // The first picture bytes are one live milestone, not a per-frame log.
    let events = logs.events();
    let live = screen_logs::named(&events, "screen.viewer.live");
    assert_eq!(live.len(), 1, "one live milestone is logged: {events:?}");
    let live = live[0];
    assert_eq!(screen_logs::recorded(live, "level"), Some("INFO"));
    assert_eq!(screen_logs::recorded(live, "target"), Some("neha::screen"));
    assert_eq!(screen_logs::recorded(live, "bot_id"), Some(bot_id.as_str()));
    assert_eq!(
        screen_logs::recorded(live, "computer_id"),
        Some(computer_id.as_str())
    );
    assert_eq!(screen_logs::recorded(live, "is_local"), Some("false"));
    assert!(
        screen_logs::recorded(live, "elapsed_ms").is_some_and(|value| value.parse::<u64>().is_ok())
    );
    assert_eq!(
        screen_logs::field_names(live),
        vec![
            "bot_id",
            "computer_id",
            "elapsed_ms",
            "event",
            "first_chunk_bytes",
            "is_local",
            "level",
            "message",
            "target",
        ]
    );
    assert_eq!(screen_logs::recorded(live, "first_chunk_bytes"), Some("3"));

    // The viewer's own messages reach the Computer's connection unchanged.
    viewer
        .send(Message::Binary(vec![9, 8].into()))
        .await
        .unwrap();
    let answered = picture.next().await.unwrap().unwrap();
    assert_eq!(answered, Message::Binary(vec![9, 8].into()));

    // A screen that fails says why to the viewer waiting on it.
    send_device(
        &mut device,
        DeviceFrame::ScreenFailed {
            session: session.clone(),
            reason: "the screen did not start".to_owned(),
        },
    )
    .await;
    let told = viewer.next().await.unwrap().unwrap();
    let Message::Text(text) = told else {
        panic!("a failed screen is told in words, got {told:?}");
    };
    let told: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(told["error"], "the screen did not start");
    assert_eq!(told["code"], "desktop_failed");

    // The Computer's failure is logged once with its scrubbed reason.
    let events = logs.events();
    let failed = screen_logs::named(&events, "screen.viewer.failed");
    assert_eq!(
        failed.len(),
        1,
        "one failed milestone is logged: {events:?}"
    );
    let failed = failed[0];
    assert_eq!(screen_logs::recorded(failed, "level"), Some("WARN"));
    assert_eq!(
        screen_logs::recorded(failed, "target"),
        Some("neha::screen")
    );
    assert_eq!(
        screen_logs::recorded(failed, "bot_id"),
        Some(bot_id.as_str())
    );
    assert_eq!(
        screen_logs::recorded(failed, "computer_id"),
        Some(computer_id.as_str())
    );
    assert_eq!(screen_logs::recorded(failed, "is_local"), Some("false"));
    assert_eq!(
        screen_logs::recorded(failed, "error_message"),
        Some("the screen did not start")
    );
    assert!(
        screen_logs::recorded(failed, "elapsed_ms")
            .is_some_and(|value| value.parse::<u64>().is_ok())
    );
    assert_eq!(
        screen_logs::field_names(failed),
        vec![
            "bot_id",
            "computer_id",
            "elapsed_ms",
            "error_message",
            "event",
            "is_local",
            "level",
            "message",
            "target",
        ]
    );
    let ended = screen_logs::named(&events, "screen.viewer.ended");
    assert_eq!(ended.len(), 1, "one ended milestone is logged: {events:?}");
    let ended = ended[0];
    assert_eq!(screen_logs::recorded(ended, "level"), Some("WARN"));
    assert_eq!(screen_logs::recorded(ended, "target"), Some("neha::screen"));
    assert_eq!(
        screen_logs::recorded(ended, "event"),
        Some("screen.viewer.ended")
    );
    assert_eq!(
        screen_logs::recorded(ended, "end_reason"),
        Some("computer_failed")
    );
    assert_eq!(screen_logs::recorded(ended, "bytes_to_viewer"), Some("3"));
    assert_eq!(screen_logs::recorded(ended, "bytes_to_computer"), Some("2"));
    assert_eq!(
        screen_logs::recorded(ended, "had_first_bytes"),
        Some("true")
    );
    assert_eq!(screen_logs::recorded(ended, "had_control"), Some("false"));
    assert!(
        screen_logs::recorded(ended, "duration_ms")
            .is_some_and(|value| value.parse::<u64>().is_ok())
    );
    assert_eq!(
        screen_logs::field_names(ended),
        vec![
            "bot_id",
            "bytes_to_computer",
            "bytes_to_viewer",
            "computer_id",
            "duration_ms",
            "end_reason",
            "event",
            "had_control",
            "had_first_bytes",
            "is_local",
            "level",
            "message",
            "target",
        ]
    );
    assert!(
        !events
            .iter()
            .filter(|record| record.iter().any(|field| field == "target=neha::screen"))
            .flatten()
            .any(|field| field.contains(account_token.as_str())),
        "no screen viewer log carries the account token: {events:?}"
    );

    viewer.close(None).await.unwrap();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A short abnormal stop before a usable picture ends with a WARN closing log
// and a stable screen_disconnected frame for the viewer.
#[tokio::test]
async fn a_short_stopped_watch_logs_warn_and_sends_screen_disconnected() {
    let (logs, _guard) = screen_logs::capture();
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    let bot_id = bot.to_string();
    let computer_id = computer.to_string();

    let mut viewer = open_viewer(&running, bot, &account_token).await;
    let (session, mut picture) = attach_picture(&running, &tokens, computer, &mut device).await;
    assert_eq!(next_viewer_phase(&mut viewer).await, "starting_desktop");

    // The rejected handshake's 46 bytes reach the viewer, then the desktop
    // closes the stream without ever sending a usable picture.
    let rejection = vec![b'R'; 46];
    picture
        .send(Message::Binary(rejection.clone().into()))
        .await
        .unwrap();
    assert_eq!(next_viewer_binary(&mut viewer).await, rejection);
    send_device(&mut device, DeviceFrame::ScreenStopped { session }).await;
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the viewer is told the screen disconnected");
    assert_eq!(
        told,
        json!({
            "error": "the screen connection closed unexpectedly",
            "code": "screen_disconnected",
        })
    );

    viewer.close(None).await.ok();
    picture.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;

    let events = logs.events();
    let ended = screen_logs::named(&events, "screen.viewer.ended");
    assert_eq!(ended.len(), 1, "one ended milestone is logged: {events:?}");
    let ended = ended[0];
    assert_eq!(screen_logs::recorded(ended, "level"), Some("WARN"));
    assert_eq!(screen_logs::recorded(ended, "target"), Some("neha::screen"));
    assert_eq!(
        screen_logs::recorded(ended, "event"),
        Some("screen.viewer.ended")
    );
    assert_eq!(
        screen_logs::recorded(ended, "bot_id"),
        Some(bot_id.as_str())
    );
    assert_eq!(
        screen_logs::recorded(ended, "computer_id"),
        Some(computer_id.as_str())
    );
    assert_eq!(screen_logs::recorded(ended, "is_local"), Some("false"));
    assert_eq!(
        screen_logs::recorded(ended, "end_reason"),
        Some("computer_stopped")
    );
    assert_eq!(screen_logs::recorded(ended, "bytes_to_viewer"), Some("46"));
    assert_eq!(screen_logs::recorded(ended, "bytes_to_computer"), Some("0"));
    assert_eq!(
        screen_logs::recorded(ended, "had_first_bytes"),
        Some("true")
    );
    assert_eq!(screen_logs::recorded(ended, "had_control"), Some("false"));
    assert!(
        screen_logs::recorded(ended, "duration_ms")
            .is_some_and(|value| value.parse::<u64>().is_ok())
    );
}

// A watch belongs to the sign-in that opened it: ending that session closes
// the viewer, so a device whose credential was removed cannot keep watching
// or controlling its Bot's Desktop.
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_closes_when_its_sign_in_ends() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &account_token).await;
    next_screen_open(&mut device).await;

    // The client signs out, which ends the session the watch was opened with.
    let out = crate::server::http_client()
        .clone()
        .post(format!("{}/api/logout", running.url()))
        .bearer_auth(&account_token)
        .json(&json!({"all": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), reqwest::StatusCode::OK);

    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the viewer is told its session was removed");
    assert_eq!(
        told,
        json!({"error": "this session was removed", "code": "unauthorized"})
    );
    // The Computer hears the watch end, so one still starting a Desktop for
    // it stops instead of waiting for a viewer that is gone.
    let closed = tokio::time::timeout(Duration::from_secs(5), next_host_frame(&mut device))
        .await
        .expect("the Computer is told the watch ended");
    assert!(
        matches!(closed, HostFrame::ScreenClose { .. }),
        "the watch closes on the Computer, got {closed:?}"
    );
    // The Space closes its side rather than leaving the watch open.
    let ended = tokio::time::timeout(Duration::from_secs(5), viewer.next())
        .await
        .expect("the viewer stream ends");
    assert!(
        matches!(ended, None | Some(Ok(Message::Close(_))) | Some(Err(_))),
        "the watch ends, got {ended:?}"
    );

    device.close(None).await.ok();
    drop(socket);
    provider_task.abort();
    supervisor_task.abort();
    running.shutdown().await;
}

// A Hosted Computer the Space runs in its own process has no display: its
// view says so, and a watch is answered at once instead of waiting out the
// attach limit for a channel that cannot come.
#[tokio::test]
async fn a_process_local_hosted_computer_refuses_a_screen_at_once() {
    let (logs, _guard) = screen_logs::capture();
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = hosted_bot(&mut socket).await;
    let bot_id = bot.to_string();
    let computer_id = computer.to_string();

    // The Chat gates its Screen control on this view.
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let view = listed
        .as_array()
        .and_then(|views| views.iter().find(|view| view["id"] == json!(computer)))
        .expect("the Bot's Computer is listed");
    assert_eq!(view["screen"], json!(false), "the Chat offers no screen");

    // The watch comes back well inside the 30s attach limit.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("a screenless Computer answers its watch at once");
    assert_eq!(
        told,
        json!({"error": "this Computer has no screen", "code": "no_screen"})
    );
    assert!(
        running.test_fields().screens.watched_bots().is_empty(),
        "the refusal opens no screen session"
    );

    let events = logs.events();
    let refused = screen_logs::named(&events, "screen.viewer.refused");
    assert_eq!(
        refused.len(),
        1,
        "one refusal milestone is logged: {events:?}"
    );
    let refused = refused[0];
    assert_eq!(screen_logs::recorded(refused, "level"), Some("WARN"));
    assert_eq!(
        screen_logs::recorded(refused, "target"),
        Some("neha::screen")
    );
    assert_eq!(
        screen_logs::recorded(refused, "bot_id"),
        Some(bot_id.as_str())
    );
    assert_eq!(
        screen_logs::recorded(refused, "computer_id"),
        Some(computer_id.as_str())
    );
    assert_eq!(screen_logs::recorded(refused, "is_local"), Some("false"));
    assert_eq!(screen_logs::recorded(refused, "code"), Some("no_screen"));
    assert!(
        screen_logs::recorded(refused, "elapsed_ms")
            .is_some_and(|value| value.parse::<u64>().is_ok())
    );
    assert_eq!(
        screen_logs::field_names(refused),
        vec![
            "bot_id",
            "code",
            "computer_id",
            "elapsed_ms",
            "event",
            "is_local",
            "level",
            "message",
            "target",
        ]
    );
    assert!(
        !refused.iter().any(|field| field.contains(owner.as_str())),
        "a refusal log never carries the account token: {refused:?}"
    );

    viewer.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// Watching the shared Local display counts viewers, but never grants control.
#[tokio::test]
async fn a_local_screen_counts_its_viewers_and_refuses_control() {
    let (_dir, running, invite) = running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let mut device = raw_computer(&running, &machine).await;
    let mut hello = json!({"type":"hello", "version":CHANNEL_VERSION, "computer":computer,
        "workspace":"/tmp", "sandbox":true, "supports_screen":true});
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    wait_online(&mut socket, computer).await;
    let (bot, _chat, _bot_computer) = create_bot(&mut socket).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove { bot, computer },
    )
    .await;

    // A v11 daemon can see the display without knowing how to stream it.
    let mut legacy = open_viewer(&running, bot, &owner).await;
    assert_eq!(next_viewer_text(&mut legacy).await["code"], "no_screen");
    assert!(running.test_fields().screens.watched_bots().is_empty());
    assert!(
        tokio::time::timeout(Duration::from_millis(150), next_host_frame(&mut device))
            .await
            .is_err()
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["computer"]["screen"], true);
    assert_ne!(shown["computer"]["supports_local_viewing"], true);
    assert_ne!(shown["computer"]["supports_local_control"], true);
    drop(legacy);
    device.close(None).await.ok();
    device = raw_computer(&running, &machine).await;
    hello["supports_local_viewing"] = json!(true);
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    let greeting = device.next().await.unwrap().unwrap().into_text().unwrap();
    assert!(matches!(
        serde_json::from_str::<HostFrame>(&greeting).unwrap(),
        HostFrame::Welcome { .. }
    ));
    let refused = try_command(&mut socket, Id::new(), CommandCall::ControlRelease { bot })
        .await
        .expect_err("a Local screen cannot be controlled remotely");
    assert_eq!(refused.0, ErrorCode::InvalidArgument);
    assert_eq!(refused.1, "this Local screen is read-only");
    let mut viewers = Vec::new();
    for expected in [1, 2] {
        let mut viewer = open_viewer(&running, bot, &owner).await;
        let HostFrame::ScreenOpen { session, .. } = next_host_frame(&mut device).await else {
            panic!("expected ScreenOpen")
        };
        for frame in [
            json!({"type":"control","action":"claim"}),
            json!({"type":"input","event":{"kind":"pointer","x":3,"y":4}}),
        ] {
            viewer
                .send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
            assert_eq!(next_viewer_text(&mut viewer).await["code"], "read_only");
        }
        let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
        assert_eq!(shown["computer"]["screen_viewers"], expected);
        assert_ne!(shown["computer"]["supports_local_control"], true);
        viewers.push((viewer, session));
    }
    for (expected, (mut viewer, session)) in viewers.into_iter().enumerate() {
        viewer.close(None).await.unwrap();
        // Any accidental forwarding of Control or ControlMode is also visible here.
        assert!(
            matches!(next_host_frame(&mut device).await, HostFrame::ScreenClose { session: closed } if closed == session)
        );
        let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
        assert_eq!(shown["computer"]["screen_viewers"], 1 - expected);
    }
    // A Bot alone is not a grant to another owner's whole physical display.
    running
        .test_fields()
        .state
        .write()
        .unwrap()
        .computers
        .get_mut(&computer)
        .unwrap()
        .owner = Id::new();
    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {owner}").parse().unwrap());
    assert!(
        matches!(tokio_tungstenite::connect_async(request).await, Err(tokio_tungstenite::tungstenite::Error::Http(reply)) if reply.status() == 404)
    );
    device.close(None).await.ok();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

// A worker-backed Hosted Computer declares a screen in every view, so the
// Chat offers one whether or not its worker is awake.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_backed_hosted_computer_declares_a_screen() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = hosted_bot(&mut socket).await;

    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let view = listed
        .as_array()
        .and_then(|views| views.iter().find(|view| view["id"] == json!(computer)))
        .expect("the Bot's Computer is listed");
    assert_eq!(view["screen"], json!(true), "the Chat offers its screen");

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let mut worker = connect_worker_with_screen(&running, &tokens, computer, Some(false)).await;
    assert_eq!(next_viewer_text(&mut viewer).await["code"], "no_screen");
    assert!(running.test_fields().screens.watched_bots().is_empty());
    assert!(
        !matches!(
            tokio::time::timeout(Duration::from_millis(150), next_host_frame(&mut worker)).await,
            Ok(HostFrame::ScreenOpen { .. })
        ),
        "a screenless Computer is not asked for a screen"
    );
    drop(worker);
    drop(viewer);

    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}

// A worker-backed watch names the startup stage it waits in: waking while the
// worker's channel is down, then starting the desktop once the channel carries
// the screen request. The request follows the connected channel, and a picture
// follows both phases.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_watch_reports_its_phases_before_the_picture() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = hosted_bot(&mut socket).await;

    // The watch is accepted while the worker sleeps; waking it is the phase.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch announces that it wakes the Computer"),
        "waking"
    );

    // The channel connects, and the Space asks it for the screen.
    let mut worker = connect_worker_with_screen(&running, &tokens, computer, Some(true)).await;
    let (session, asked_bot) =
        tokio::time::timeout(Duration::from_secs(5), next_screen_open(&mut worker))
            .await
            .expect("the screen request follows the connected channel");
    assert_eq!(asked_bot, bot.to_string());
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the viewer is told that the desktop is starting"),
        "starting_desktop"
    );

    // The picture is relayed only after both phases.
    let mut worker_request = format!(
        "ws://{}/api/computer/screen?session={session}",
        running.addr
    )
    .into_client_request()
    .unwrap();
    worker_request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", worker_token(&tokens, computer))
            .parse()
            .unwrap(),
    );
    let (mut picture, _) = tokio_tungstenite::connect_async(worker_request)
        .await
        .unwrap();
    picture
        .send(Message::Binary(vec![7, 8, 9].into()))
        .await
        .unwrap();
    let seen = tokio::time::timeout(Duration::from_secs(5), viewer.next())
        .await
        .expect("the picture follows the phases")
        .unwrap()
        .unwrap();
    assert_eq!(seen, Message::Binary(vec![7, 8, 9].into()));

    picture.close(None).await.ok();
    worker.close(None).await.ok();
    viewer.close(None).await.ok();
    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}

// A Local first start downloads the Worker image in the background: the watch
// names that wait and then proceeds when the image lands instead of ending at
// the ordinary attach limit.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_watch_reports_the_image_pull_then_proceeds() {
    // The fake Supervisor's modes: hold the pull, fail it, or accept.
    const PULL_DONE: u16 = 2;

    let PullingSupervisor {
        url,
        tokens,
        mode,
        task,
        ..
    } = pulling_worker_supervisor().await;
    let (_dir, running, invite, tokens, supervisor_task) =
        worker_running_with_supervisor(url, tokens, task).await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = hosted_bot(&mut socket).await;

    // The watch starts while the image is still downloading.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch announces the wake first"),
        "waking"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch names the image download"),
        "pulling_image"
    );

    // The image lands and the manager's next pass creates the Worker; the
    // watch continues into the desktop start instead of timing out.
    mode.store(PULL_DONE, std::sync::atomic::Ordering::SeqCst);
    let mut worker = connect_worker_with_screen(&running, &tokens, computer, Some(true)).await;
    tokio::time::timeout(Duration::from_secs(5), next_screen_open(&mut worker))
        .await
        .expect("the screen request follows the completed pull");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch reports the desktop start after the pull"),
        "starting_desktop"
    );

    worker.close(None).await.ok();
    viewer.close(None).await.ok();
    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}

// A pull that fails ends the watch at once with a clear code, instead of
// leaving the viewer to the ten-minute budget a healthy pull is given.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_image_pull_ends_the_watch() {
    // The fake Supervisor's modes: hold the pull, fail it, or accept.
    const PULL_FAILED: u16 = 1;

    let PullingSupervisor {
        url,
        tokens,
        mode,
        task,
        ..
    } = pulling_worker_supervisor().await;
    let (_dir, running, invite, _tokens, supervisor_task) =
        worker_running_with_supervisor(url, tokens, task).await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = hosted_bot(&mut socket).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch announces the wake first"),
        "waking"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch names the image download"),
        "pulling_image"
    );

    mode.store(PULL_FAILED, std::sync::atomic::Ordering::SeqCst);
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the failed pull ends the watch instead of waiting out the budget");
    assert_eq!(
        told,
        json!({
            "error": "the computer runtime image could not be downloaded",
            "code": "image_pull_failed",
        })
    );

    viewer.close(None).await.ok();
    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}

// A pull failure recorded before a watch opens is a cached answer, not this
// watch's answer: the next create attempt may already be pulling again.
#[tokio::test(flavor = "multi_thread")]
async fn a_cached_pull_failure_does_not_end_a_new_watch() {
    // Fail the first create, then hold the next one until the test releases
    // it; no new failure can land after the watch opens.
    const FAIL_THEN_HOLD: u16 = 5;

    let PullingSupervisor {
        url,
        tokens,
        mode,
        create_held,
        release_create,
        task,
    } = pulling_worker_supervisor().await;
    mode.store(FAIL_THEN_HOLD, std::sync::atomic::Ordering::SeqCst);
    let (_dir, running, invite, tokens, supervisor_task) =
        worker_running_with_supervisor(url, tokens, task).await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = hosted_bot(&mut socket).await;
    // A strictly lazy Space retries a Worker create only for demand: this is
    // the demand the watch will supply once it opens, taken early so the pull
    // failure is cached before the watch.
    let server = neha_space::test_support::server::server_for_test(&running);
    let worker =
        neha_space::test_support::server::worker_runtime(server).expect("the Space runs workers");
    worker.wake(computer).await.unwrap();
    wait_for_worker_requests(&tokens, computer, 1).await;

    // Wait for the failed attempt's record to be cached before opening the
    // watch without taking the lifecycle lock, which the fast-cadence retry
    // may already hold on `create_held`.
    tokio::time::timeout(Duration::from_secs(5), async {
        while !worker.has_pull_failure_for_test(computer) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the first pull failure was recorded before the watch");

    let mut viewer = open_viewer(&running, bot, &owner).await;
    // The open watch is the real demand now; the fixture's hold ends.
    worker.clear_hold(computer);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch announces the wake first"),
        "waking"
    );

    // The next attempt is held. The cached failure must not end the new watch
    // while that fresh answer is pending.
    tokio::time::timeout(Duration::from_secs(5), create_held.notified())
        .await
        .expect("the manager never retried the create");
    assert!(
        tokio::time::timeout(Duration::from_millis(500), next_viewer_text(&mut viewer))
            .await
            .is_err(),
        "a pull failure recorded before the watch ended it"
    );

    // The Supervisor accepts; the watch waits for the channel instead of
    // dying on the cached failure.
    release_create.notify_one();
    let mut device = connect_worker_with_screen(&running, &tokens, computer, Some(true)).await;
    tokio::time::timeout(Duration::from_secs(5), next_screen_open(&mut device))
        .await
        .expect("the screen request follows the connected channel");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch reports the desktop start"),
        "starting_desktop"
    );

    device.close(None).await.ok();
    viewer.close(None).await.ok();
    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}

// A pre-link viewer that floods the socket is ended instead of retaining an
// unbounded payload while it waits.
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_flooding_the_pre_link_queue_is_ended() {
    let PullingSupervisor {
        url, tokens, task, ..
    } = pulling_worker_supervisor().await;
    let (_dir, running, invite, _tokens, supervisor_task) =
        worker_running_with_supervisor(url, tokens, task).await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = hosted_bot(&mut socket).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch announces the wake first"),
        "waking"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch names the image download"),
        "pulling_image"
    );

    // Three 100 KiB payloads cross the 256 KiB pre-link budget while each one
    // alone fits; the wait ends and the watch is told the Computer is offline.
    for _ in 0..3 {
        viewer
            .send(Message::Binary(vec![0_u8; 100 * 1024].into()))
            .await
            .unwrap();
    }
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the oversized pre-link queue ends the wait");
    assert_eq!(
        told,
        json!({"error": "the Computer is offline", "code": "offline"})
    );

    viewer.close(None).await.ok();
    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}

/// Waits until the fake Supervisor recorded `count` create requests for one
/// Computer.
async fn wait_for_worker_requests(tokens: &WorkerTokens, computer: Id, count: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokens
        .lock()
        .unwrap()
        .iter()
        .filter(|(seen, _)| *seen == computer)
        .count()
        < count
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Space never asked its Supervisor to create {computer}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// An ordinary create failure (a Cluster conflict, a timeout) is not a failed
// image download: the watch must not end with `image_pull_failed`, and it
// proceeds normally once the Computer's channel comes up.
#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_create_failure_does_not_end_the_watch_as_an_image_pull() {
    // The fake Supervisor's modes: hold the pull, fail it, accept, or answer
    // an ordinary create failure with no image code.
    const CLUSTER_ERROR: u16 = 3;

    let PullingSupervisor {
        url,
        tokens,
        mode,
        task,
        ..
    } = pulling_worker_supervisor().await;
    let (_dir, running, invite, tokens, supervisor_task) =
        worker_running_with_supervisor(url, tokens, task).await;
    mode.store(CLUSTER_ERROR, std::sync::atomic::Ordering::SeqCst);
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer) = hosted_bot(&mut socket).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch announces the wake first"),
        "waking"
    );
    // Confirm the Supervisor answered the ordinary create failure, then verify
    // no image phase or image-pull failure arrives over a short quiet window.
    wait_for_worker_requests(&tokens, computer, 1).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(150), next_viewer_text(&mut viewer))
            .await
            .is_err(),
        "an ordinary create failure ended the watch as an image pull failure"
    );

    // The Computer's channel comes up, and the watch continues normally.
    let mut worker = connect_worker_with_screen(&running, &tokens, computer, Some(true)).await;
    tokio::time::timeout(Duration::from_secs(5), next_screen_open(&mut worker))
        .await
        .expect("the screen request follows the connected channel");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch reports the desktop start"),
        "starting_desktop"
    );

    worker.close(None).await.ok();
    viewer.close(None).await.ok();
    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}

// Closing the only viewer during an image pull ends the watch at once, so the
// Computer stops counting a closed panel as demand.
#[tokio::test(flavor = "multi_thread")]
async fn closing_a_viewer_during_an_image_pull_releases_its_demand() {
    let PullingSupervisor {
        url, tokens, task, ..
    } = pulling_worker_supervisor().await;
    let (_dir, running, invite, _tokens, supervisor_task) =
        worker_running_with_supervisor(url, tokens, task).await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = hosted_bot(&mut socket).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch announces the wake first"),
        "waking"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
            .await
            .expect("the watch names the image download"),
        "pulling_image"
    );
    assert!(
        !running.test_fields().screens.watched_bots().is_empty(),
        "the open viewer is demand for its Computer"
    );

    viewer.close(None).await.ok();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !running.test_fields().screens.watched_bots().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "closing the viewer left its watch counting as demand"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    socket.close(None).await.unwrap();
    supervisor_task.abort();
    running.shutdown().await;
}

// A Computer that reconnects is told which screens a User still holds, so a
// screen stays paused until the User is done and its desktop is kept up.
#[tokio::test]
async fn a_reconnected_computer_is_told_which_screens_a_user_holds() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_control_grace(&running, Duration::from_secs(30));
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }

    // The viewer leaves without giving the screen back, then the machine's
    // channel drops and comes back: the Space restates the hold, so the new
    // channel keeps the screen paused and its desktop up for the account.
    viewer.close(None).await.unwrap();
    expect_held_through_grace(&mut device, &session).await;
    device.close(None).await.unwrap();
    let mut reconnected = connect_worker(&running, &tokens, computer).await;
    let frame = tokio::time::timeout(Duration::from_secs(5), next_control_mode(&mut reconnected))
        .await
        .expect("the reconnected Computer is told the screen is held");
    match frame {
        HostFrame::ControlMode {
            session: held,
            controlled,
            held: lease,
            ..
        } => {
            assert_eq!(held, session);
            assert!(
                !controlled,
                "the viewer is gone; its account's grace still holds the screen"
            );
            assert!(lease, "the reconnected Computer keeps the desktop up");
        }
        other => panic!("expected the restated control, got {other:?}"),
    }

    reconnected.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A deleted Bot cannot be watched: the Space ends the session and its control,
// so a client that misses the delete still stops.
#[tokio::test]
async fn deleting_a_bot_ends_the_watch_on_its_computer() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _admin_token) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let token = sign_in(&running, "Ada").await;
    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut viewer, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    let claim_generation = match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            controlled,
            held: lease,
            generation,
            ..
        } => {
            assert_eq!(held, session);
            assert!(controlled);
            assert!(lease);
            generation
        }
        other => panic!("expected the control state, got {other:?}"),
    };
    expect_control_state(&mut viewer, true).await;

    command(&mut socket, Id::new(), CommandCall::BotDelete { bot }).await;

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
                session: ended_session,
                controlled,
                held,
                generation: release_generation,
                ..
            } => {
                assert_eq!(ended_session, session);
                assert!(!controlled, "the delete ends live control");
                assert!(!held, "the delete ends the desktop lease");
                assert!(release_generation > claim_generation);
                control_ended = true;
            }
            other => panic!("expected the delete's screen notices, got {other:?}"),
        }
    }
    let mut closed = false;
    for _ in 0..40 {
        match tokio::time::timeout(std::time::Duration::from_millis(250), viewer.next()).await {
            Ok(None) | Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) => {
                closed = true;
                break;
            }
            Ok(Some(Ok(_))) => {}
            Err(_) => {}
        }
    }
    assert!(closed, "the watch ends with the deleted Bot");
    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes[0]["action"], "claimed");
    assert_eq!(changes[1]["action"], "released");

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test]
async fn deleting_a_bot_releases_a_control_held_only_through_grace() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_control_grace(&running, Duration::from_secs(30));
    let (mut socket, _admin_token) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let token = sign_in(&running, "Ada").await;
    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut viewer, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    let claim_generation = match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            session: held,
            controlled,
            held: lease,
            generation,
            ..
        } => {
            assert_eq!(held, session);
            assert!(controlled);
            assert!(lease);
            generation
        }
        other => panic!("expected the control state, got {other:?}"),
    };
    viewer.close(None).await.unwrap();
    expect_held_through_grace(&mut device, &session).await;

    command(&mut socket, Id::new(), CommandCall::BotDelete { bot }).await;

    match next_host_frame(&mut device).await {
        HostFrame::ControlMode {
            session: ended_session,
            controlled,
            held,
            generation: release_generation,
            ..
        } => {
            assert_eq!(ended_session, session);
            assert!(!controlled, "the grace held no live input");
            assert!(!held, "the delete ends the grace lease");
            assert!(release_generation > claim_generation);
        }
        other => panic!("expected the delete's grace release, got {other:?}"),
    }

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test]
async fn moving_a_bot_ends_the_watch_on_its_old_computer() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _admin_token) = admin(&running, &invite).await;
    let (bot, _chat, _computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    // The destination is a Hosted Computer this Space creates: a move does not
    // need it online, only committed.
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

    let token = sign_in(&running, "Ada").await;
    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut viewer, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    // The watch is on the old Computer and waits for its picture; its User
    // then takes the screen.
    let (session, _) = next_screen_open(&mut device).await;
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

    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: other,
        },
    )
    .await;

    // The viewer is told why its watch ended before the connection closes.
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the viewer is told the Bot moved");
    assert_eq!(told, json!({"error": "the Bot moved", "code": "moved"}));

    // The move ends the watch and the control of the screen the Bot left: the
    // Computer is told both, and the control's end names the move in the
    // record.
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
                session: ended_session,
                controlled,
                held,
                ..
            } => {
                assert_eq!(ended_session, session);
                assert!(!controlled);
                assert!(!held, "the move ends the hold");
                control_ended = true;
            }
            other => panic!("expected the move's notices, got {other:?}"),
        }
    }

    // The Space ended the viewer's session too: its connection closes.
    let mut closed = false;
    for _ in 0..40 {
        match tokio::time::timeout(std::time::Duration::from_millis(250), viewer.next()).await {
            Ok(None) | Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) => {
                closed = true;
                break;
            }
            Ok(Some(Ok(_))) => {}
            Err(_) => {}
        }
    }
    assert!(closed, "the watch on the old Computer ends with the move");

    let changes = await_screen_control_events(&running, 2).await;
    assert_eq!(changes[0]["action"], "claimed");
    assert_eq!(
        changes[1]["action"], "moved",
        "the record names the move as what ended the control: {changes:?}"
    );
    assert_eq!(changes[1]["session"], json!(session));
    assert_eq!(changes[1]["controller"], changes[0]["controller"]);

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A Bot that moves while its old Computer is asleep must not be woken for a
// stale screen: the watch ends promptly and the reconnected Computer is never
// asked for that Bot.
#[tokio::test]
async fn a_move_while_the_old_computer_sleeps_ends_the_watch_and_sends_nothing() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, _admin_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;
    // The old Computer goes to sleep, and a viewer opens its watch anyway: the
    // watch is what would wake it.
    device.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;

    let token = sign_in(&running, "Ada").await;
    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut viewer, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let phase = tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
        .await
        .expect("the viewer reports waking while the Computer is offline");
    assert_eq!(phase, "waking");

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
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: other,
        },
    )
    .await;

    // The viewer is told the Bot moved and its socket closes promptly, well
    // before the attach deadline.
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the viewer is told why its watch ended");
    assert_eq!(told, json!({"error": "the Bot moved", "code": "moved"}));
    let mut closed = false;
    for _ in 0..20 {
        match tokio::time::timeout(std::time::Duration::from_millis(200), viewer.next()).await {
            Ok(None) | Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) => {
                closed = true;
                break;
            }
            Ok(Some(Ok(_))) => {}
            Err(_) => {}
        }
    }
    assert!(
        closed,
        "a move ends a watch waiting for a sleeping Computer"
    );

    // The old Computer reconnects: the Space never asked it for the moved
    // Bot's screen.
    let mut online = connect_worker(&running, &tokens, computer).await;
    let mut asked = false;
    let quiet_deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(200);
    loop {
        match tokio::time::timeout_at(quiet_deadline, online.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let Ok(HostFrame::ScreenOpen { .. }) = serde_json::from_str(text.as_str()) {
                    asked = true;
                    break;
                }
            }
            Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_)))) | Err(_) => break,
            Ok(Some(Ok(_))) => {}
        }
    }
    assert!(!asked, "a moved Bot is never asked for on the old Computer");
    online.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

#[tokio::test]
async fn a_screen_needs_a_signed_in_owner_and_an_online_computer() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    // No credentials, and a Computer's token, are both refused.
    let anonymous = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    assert!(
        tokio_tungstenite::connect_async(anonymous).await.is_err(),
        "a screen needs a signed-in session"
    );
    let mut machine_request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    machine_request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", worker_token(&tokens, computer))
            .parse()
            .unwrap(),
    );
    assert!(
        tokio_tungstenite::connect_async(machine_request)
            .await
            .is_err(),
        "a Computer's token does not watch a screen"
    );

    // An unknown Bot has no screen.
    let mut unknown = format!("ws://{}/api/screens/{}", running.addr, Id::new())
        .into_client_request()
        .unwrap();
    unknown
        .headers_mut()
        .insert("authorization", format!("Bearer {owner}").parse().unwrap());
    assert!(tokio_tungstenite::connect_async(unknown).await.is_err());

    // An offline Computer has no screen to serve.
    device.close(None).await.unwrap();
    wait_offline(&mut socket, computer).await;
    // A sleeping worker is woken by the watch itself, so a viewer connects and
    // is told that the Computer is offline once the wait ends.
    let mut request = format!("ws://{}/api/screens/{bot}", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {owner}").parse().unwrap());
    let (mut offline, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("a watch is accepted while the Computer wakes");
    // The watch names the wait before any picture: it is waking the worker.
    let phase = tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut offline))
        .await
        .expect("the watch announces that it wakes the Computer");
    assert_eq!(phase, "waking");
    // Then it waits for the Computer instead of refusing it: the socket stays
    // open, which is what lets a sleeping worker be woken by this demand.
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(600), offline.next())
            .await
            .is_err(),
        "no picture arrives while the Computer is offline"
    );
    offline.close(None).await.unwrap();

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A watch waiting for a sleeping Computer must not hold the Space through its
// 30s attach limit: stopping the Space ends the wait with the answer it has.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopping_space_ends_a_watch_waiting_for_its_computer() {
    let (_dir, running, invite, _tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = hosted_bot(&mut socket).await;

    // The watch is accepted and waits for a channel that never connects.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    let phase = tokio::time::timeout(Duration::from_secs(5), next_viewer_phase(&mut viewer))
        .await
        .expect("the watch announces that it wakes the Computer");
    assert_eq!(phase, "waking");

    running.shutdown().await;

    // The stop ends the wait with the reason it has instead of the attach
    // limit, and the Space's side of the connection ends.
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the stopping Space answers the watch");
    assert_eq!(told["code"], "offline");
    let ended = tokio::time::timeout(Duration::from_secs(5), viewer.next())
        .await
        .expect("the watch ends with the Space");
    assert!(
        matches!(ended, None | Some(Ok(Message::Close(_))) | Some(Err(_))),
        "the watch ends with the Space, got {ended:?}"
    );

    socket.close(None).await.ok();
    supervisor_task.abort();
}

// A Computer whose bounded queue is full cannot take a new watch: the viewer
// is told why at once instead of waiting for a picture that cannot arrive.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_computer_queue_refuses_a_new_screen() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (bot, _chat, computer, device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    // The writer is paused, so the Space-side queue fills to the bound. The
    // watch is accepted; only the request for the picture is refused.
    let writer_pause = neha_space::test_support::server::pause_writer_for_test(computer);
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
    tokio::time::timeout(Duration::from_secs(5), writer_pause.reached())
        .await
        .expect("the writer waits on the Action");
    while link.notify(HostFrame::Ping) {}

    let mut viewer = open_viewer(&running, bot, &owner).await;
    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("a full queue answers the watch now");
    assert_eq!(
        told,
        json!({"error": "the Computer is not taking new work", "code": "not_taking_work"})
    );

    writer_pause.release();
    waiting.abort();
    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A User who held the screen before answering a takeover card binds that
// request as soon as they accept it: the acceptance becomes the wait for
// control, and I'm done resumes the run with the accepted instruction.
#[tokio::test(flavor = "multi_thread")]
async fn a_control_request_accepted_while_the_user_holds_the_screen_binds_the_claim() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![
        tool(
            "request_control",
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

    // The User takes the screen before answering the card.
    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    // Accepting the card finds the screen already held: the request becomes
    // the wait for control at once instead of waiting for a claim nobody sends.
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
    assert_eq!(answered["waiting"]["reason"], "control", "{answered}");
    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(
        shown["waiting"]["reason"], "control",
        "the accepted card binds the screen the User holds: {shown}"
    );
    assert_eq!(shown["waiting"]["answer"], "take_control");
    let waits = run_events(&running, run, EventKind::RunWaiting).await;
    assert_eq!(
        waits.len(),
        3,
        "the request, the acceptance, then the held screen: {waits:?}"
    );
    assert_eq!(waits[2].data["reason"], "control");

    // I'm done gives the screen back and resumes the run as the accepted
    // takeover, reading the fresh-screenshot sentence.
    release(&mut viewer).await;
    expect_control_state(&mut viewer, false).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(!controlled),
        other => panic!("expected the control to end, got {other:?}"),
    }
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1, "the release resumes the run: {resumed:?}");
    assert_eq!(resumed[0].data["reason"], "control_request_accepted");
    {
        let requests = recorded.lock().unwrap();
        assert!(
            requests
                .iter()
                .any(|request| request_text(request).contains("take a fresh screenshot")),
            "the resumed run reads the accepted instruction: {requests:?}"
        );
    }
    // The record replays from scratch with one resume for the one wait.
    let mut replayed = neha_record::state::ReplayState::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert_eq!(
        replayed.run_record(run).unwrap().status,
        neha::record::RunStatus::Succeeded
    );

    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A viewer reconnects inside its grace while a terminal gives the screen back:
// the inheritance and the notice it sends are one step under the screen's
// guard, so the Computer never hears about a hold the Space already ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_reconnect_that_races_a_release_leaves_the_worker_free() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    neha_space::test_support::server::set_control_grace(&running, Duration::from_secs(30));
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![text("hi")]).await;
    let (bot, _chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    let mut first = open_viewer(&running, bot, &owner).await;
    let (session, _) = next_screen_open(&mut device).await;
    claim(&mut first).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut first, true).await;

    // The viewer leaves: the grace keeps the screen and its desktop.
    first.close(None).await.unwrap();
    expect_held_through_grace(&mut device, &session).await;

    // The same account reconnects. Its inherited control is decided, and the
    // Computer is told, while the screen's guard is held; a terminal release
    // that lands in between waits for the whole step.
    let inherit_pause = neha_space::test_support::server::pause_inherit_for_test(computer);
    let mut second = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    tokio::time::timeout(Duration::from_secs(5), inherit_pause.reached())
        .await
        .expect("the reconnection waits before it states the control");

    let mut releaser = open_socket(&running, &owner).await;
    let mut releasing = tokio::spawn(async move {
        command(
            &mut releaser,
            Id::new(),
            CommandCall::ControlRelease { bot },
        )
        .await
    });
    let early = tokio::time::timeout(Duration::from_millis(300), &mut releasing).await;
    assert!(
        early.is_err(),
        "the release waits for the inherited control to be stated: {:?}",
        early.map(|result| result
            .map(|value| value.to_string())
            .map_err(|error| error.to_string()))
    );
    inherit_pause.release();
    let released = releasing.await.expect("the release task ends");
    assert_eq!(released["action"], "released", "{released}");

    // The Computer hears the inherited hold and then its end; its final mode
    // matches the Space's final state.
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the inherited control, got {other:?}"),
    }
    expect_control_state(&mut second, true).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode {
            controlled, held, ..
        } => {
            assert!(!controlled);
            assert!(!held);
        }
        other => panic!("expected the release, got {other:?}"),
    }
    expect_control_state(&mut second, false).await;
    assert!(
        running
            .test_fields()
            .screens
            .held_screen(computer, bot)
            .is_none()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(500), next_control_mode(&mut device))
            .await
            .is_err(),
        "no stale control notice follows the release"
    );

    second.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// A release and the pump's free-screen resume read the same wait: the screen's
// guard serializes them so the record holds one resume, and the record replays
// from scratch with the run's status valid.
#[tokio::test(flavor = "multi_thread")]
async fn a_release_that_races_the_free_screen_resume_records_one_resume() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, owner) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool("shell", json!({"command": "true"})),
        tool("shell", json!({"command": "true"})),
        text("done"),
    ])
    .await;
    let (bot, chat, mut device) = worker_bot(&mut socket, &running, &tokens, base, true).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let computer: Id = serde_json::from_value(shown["computer"]["id"].clone()).unwrap();

    // Both transitions are installed before the run: the pump reads the free
    // screen after the run stands aside, and a release reads the same wait.
    let wait_pause =
        neha_space::test_support::server::pause_release_before_resume_for_test(computer);
    let resume_pause = neha_space::test_support::server::pause_resume_control_if_free_for_test(bot);

    let mut viewer = open_viewer(&running, bot, &owner).await;
    next_screen_open(&mut device).await;
    claim(&mut viewer).await;
    match next_control_mode(&mut device).await {
        HostFrame::ControlMode { controlled, .. } => assert!(controlled),
        other => panic!("expected the control state, got {other:?}"),
    }
    expect_control_state(&mut viewer, true).await;

    let run = run_of(&submit(&mut socket, chat, "run true", None).await);
    wait_status(&mut socket, run, "waiting").await;
    tokio::time::timeout(Duration::from_secs(5), resume_pause.reached())
        .await
        .expect("the free-screen resume waits");

    let mut releaser = open_socket(&running, &owner).await;
    let releasing = tokio::spawn(async move {
        command(
            &mut releaser,
            Id::new(),
            CommandCall::ControlRelease { bot },
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), wait_pause.reached())
        .await
        .expect("the release waits before recording its resume");

    // Both paths read the wait. The resume waits for the release's guard; the
    // release records the one resume.
    resume_pause.release();
    wait_pause.release();
    let released = releasing.await.expect("the release task ends");
    assert_eq!(released["action"], "released", "{released}");

    // The resumed run runs the action it stood before, once.
    let (id, action) = loop {
        match next_host_frame(&mut device).await {
            HostFrame::Action { id, action, .. } => break (id, action),
            HostFrame::ControlMode { .. } => continue,
            other => panic!("expected the stood-aside action, got {other:?}"),
        }
    };
    assert!(matches!(action, WireAction::Shell { .. }), "{action:?}");
    reply_action(&mut device, id, ActionStatus::Succeeded, "true").await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let resumed = run_events(&running, run, EventKind::RunResumed).await;
    assert_eq!(resumed.len(), 1, "one wait records one resume: {resumed:?}");

    // The record replays from scratch: the second resume would be rejected.
    let mut replayed = neha_record::state::ReplayState::default();
    running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert_eq!(
        replayed.run_record(run).unwrap().status,
        neha::record::RunStatus::Succeeded
    );

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// When the Computer's picture socket closes before `DeviceFrame::ScreenFailed`
// arrives on the control channel—even if the viewer sends a trailing binary RFB
// frame in between—the viewer still receives the real `desktop_failed` reason
// instead of `screen_disconnected` or a silent `write_timeout`.
#[tokio::test(flavor = "multi_thread")]
async fn picture_eof_before_screen_failed_still_reports_desktop_failed() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &account_token).await;
    let (session, mut picture) = attach_picture(&running, &tokens, computer, &mut device).await;
    assert_eq!(next_viewer_phase(&mut viewer).await, "starting_desktop");

    let rejection = vec![b'R'; 46];
    picture
        .send(Message::Binary(rejection.clone().into()))
        .await
        .unwrap();
    assert_eq!(next_viewer_binary(&mut viewer).await, rejection);

    // Close the picture socket first, simulating EOF winning the race ahead of
    // the control-channel `ScreenFailed` frame.
    picture.close(None).await.unwrap();
    drop(picture);

    // Send a trailing RFB frame from the viewer during the grace window: once
    // `serve_screen_line` exits, `from_viewer` is dropped, and the viewer loop
    // must ignore trailing frames rather than treating `SendError` as a
    // `write_timeout` that swallows `ScreenFailed`.
    tokio::time::sleep(Duration::from_millis(30)).await;
    viewer
        .send(Message::Binary(vec![1, 2, 3, 4].into()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;

    send_device(
        &mut device,
        DeviceFrame::ScreenFailed {
            session,
            reason: "the desktop closed the screen connection unexpectedly".to_owned(),
        },
    )
    .await;

    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the viewer receives the control-channel failure");
    assert_eq!(
        told,
        json!({
            "error": "the desktop closed the screen connection unexpectedly",
            "code": "desktop_failed",
        })
    );

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}

// When the Computer's picture socket closes and no control-channel
// `ScreenFailed` or `ScreenStopped` frame arrives within the grace window, the
// viewer falls back to `screen_disconnected`.
#[tokio::test(flavor = "multi_thread")]
async fn picture_eof_without_control_frame_falls_back_to_screen_disconnected() {
    let (_dir, running, invite, tokens, supervisor_task) = worker_running().await;
    let (mut socket, account_token) = admin(&running, &invite).await;
    let (bot, _chat, computer, mut device, provider_task) =
        worker_screen_bot(&mut socket, &running, &tokens, vec![text("unused")]).await;

    let mut viewer = open_viewer(&running, bot, &account_token).await;
    let (_session, mut picture) = attach_picture(&running, &tokens, computer, &mut device).await;
    assert_eq!(next_viewer_phase(&mut viewer).await, "starting_desktop");

    let rejection = vec![b'R'; 46];
    picture
        .send(Message::Binary(rejection.clone().into()))
        .await
        .unwrap();
    assert_eq!(next_viewer_binary(&mut viewer).await, rejection);

    // Drop the picture socket without sending any control-channel frame.
    picture.close(None).await.unwrap();
    drop(picture);

    let told = tokio::time::timeout(Duration::from_secs(5), next_viewer_text(&mut viewer))
        .await
        .expect("the viewer falls back to screen_disconnected after the grace window");
    assert_eq!(
        told,
        json!({
            "error": "the screen connection closed unexpectedly",
            "code": "screen_disconnected",
        })
    );

    viewer.close(None).await.ok();
    finish_worker(&mut socket, device, provider_task, supervisor_task, running).await;
}
