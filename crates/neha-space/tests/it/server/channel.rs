//! Inbound external-channel behavior: queued cancellation, `/status` queue
//! state, and the five-second queued light notice.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State as AxumState;
use axum::response::IntoResponse as _;
use axum::{Json, Router};
use neha::record::RunStatus;
use neha::surface::CommandCall;
use neha_space::SpaceServer;
use neha_space::channel::ChannelInbound;
use neha_space::server::channel_inbound;
use neha_space::test_support::expiry::ManualClock;

use super::*;

#[derive(Default)]
struct MockWeixin {
    sent: Mutex<Vec<String>>,
    notify: tokio::sync::Notify,
}

impl MockWeixin {
    fn sent_texts(&self) -> Vec<String> {
        self.sent.lock().expect("mock sent texts").clone()
    }
}

async fn mock_weixin(
    AxumState(state): AxumState<Arc<MockWeixin>>,
    request: axum::extract::Request,
) -> axum::response::Response {
    let path = request.uri().path().to_owned();
    let body = axum::body::to_bytes(request.into_body(), 1024 * 1024)
        .await
        .unwrap_or_default();
    if path.ends_with("/sendmessage") {
        let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if let Some(text) = value
            .pointer("/msg/item_list/0/text_item/text")
            .and_then(Value::as_str)
        {
            state
                .sent
                .lock()
                .expect("mock sent texts")
                .push(text.to_owned());
        }
        state.notify.notify_waiters();
        return Json(json!({"ret": 0})).into_response();
    }
    if path.ends_with("/getconfig") {
        return Json(json!({"ret": 0, "typing_ticket": "typing-ticket"})).into_response();
    }
    Json(json!({"ret": 0})).into_response()
}

async fn start_mock_weixin() -> (Arc<MockWeixin>, String, tokio::task::JoinHandle<()>) {
    let state = Arc::new(MockWeixin::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock iLink listener");
    let base = format!("http://{}", listener.local_addr().expect("a mock address"));
    let router = Router::new()
        .fallback(mock_weixin)
        .with_state(Arc::clone(&state));
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (state, base, task)
}

fn inbound(connection: Id, message_id: &str, text: &str) -> ChannelInbound {
    ChannelInbound {
        connection,
        sender_id: "wx-user".to_owned(),
        message_id: message_id.to_owned(),
        text: Some(text.to_owned()),
        files: Vec::new(),
        quoted_text: None,
        context_token: "ctx".to_owned(),
        received_at_ms: 1_700_000_000_000,
        callback: None,
        language_code: None,
    }
}

async fn wait_for_sent(mock: &MockWeixin, predicate: impl Fn(&str) -> bool) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let sent = mock.sent_texts();
        if sent.iter().any(|text| predicate(text)) {
            return sent;
        }
        if tokio::time::Instant::now() >= deadline {
            return sent;
        }
        let _ = tokio::time::timeout(Duration::from_millis(50), mock.notify.notified()).await;
    }
}

async fn wait_for_state<T>(
    server: &SpaceServer,
    what: &str,
    mut check: impl FnMut(&neha_record::state::State) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let found = {
            let state = neha_space::test_support::server::state(server)
                .read()
                .expect("the Space state");
            check(&state)
        };
        if let Some(value) = found {
            return value;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn queued_run_in_chat(server: &SpaceServer, chat: Id) -> Id {
    wait_for_state(server, "a queued run in the channel Chat", |state| {
        state
            .runs
            .values()
            .find(|run| run.chat == chat && run.status == RunStatus::Queued)
            .map(|run| run.id)
    })
    .await
}

async fn running_run_in_chat(server: &SpaceServer, chat: Id) -> Id {
    wait_for_state(server, "a running run in the channel Chat", |state| {
        state
            .runs
            .values()
            .find(|run| run.chat == chat && run.status == RunStatus::Running)
            .map(|run| run.id)
    })
    .await
}

async fn channel_chat(server: &SpaceServer, user: Id, bot: Id) -> Id {
    wait_for_state(server, "the channel Chat", |state| {
        state
            .chats
            .values()
            .find(|view| view.owner == user && view.bot == bot)
            .map(|view| view.id)
    })
    .await
}

async fn create_group(socket: &mut Socket, bot: Id) -> Id {
    let created = command(
        socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Channel Queue".to_owned(),
            users: Vec::new(),
            bots: vec![bot],
            public: false,
        }),
    )
    .await;
    id_of(&created["group"])
}

fn group_root_message(group: Id, bot: Id, text: &str) -> CommandCall {
    CommandCall::MessageSend(neha::surface::MessageSend {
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
}

async fn start_clock_space(
    config: Option<&str>,
    clock: Arc<ManualClock>,
) -> (tempfile::TempDir, Running) {
    let dir = tempfile::tempdir().unwrap();
    if let Some(config) = config {
        std::fs::write(dir.path().join("config.toml"), config).unwrap();
    }
    let clock: Arc<dyn neha_record::clock::Clock> = clock;
    let running =
        neha_space::test_support::server::start_with_clock(test_home(dir.path()), 0, clock)
            .await
            .unwrap();
    (dir, running)
}

#[tokio::test(flavor = "multi_thread")]
async fn channel_stop_cancels_a_queued_run_and_status_reports_the_queue() {
    let (_dir, running, _invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 1\n").await;
    let session = join(&running, "", "Ada", "correct horse battery").await;
    let owner = id_of(&session["account"]["id"]);
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;
    let (mock, base, mock_task) = start_mock_weixin().await;
    let (provider_base, provider_task, gates, recorded) = gated_provider(vec![
        hold("group answer"),
        text("queued reply"),
        hold("running reply"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(provider_base)).await;
    let (bot, chat, _computer) = hosted_bot(&mut socket).await;
    let group = create_group(&mut socket, bot).await;
    let active = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "hold"),
        )
        .await,
    );
    wait_status(&mut socket, active, "running").await;
    wait_for_requests(&recorded, 1).await;

    let connection = neha_space::test_support::server::seed_channel_connection_for_test(
        &running,
        owner,
        "weixin",
        Some(bot),
        base.clone(),
        "wx-user",
        "token-1",
    )
    .await;
    let server = Arc::clone(neha_space::test_support::server::server_for_test(&running));

    channel_inbound::handle(&server, inbound(connection, "m1", "hello"))
        .await
        .unwrap();
    assert_eq!(channel_chat(&server, owner, bot).await, chat);
    let queued = queued_run_in_chat(&server, chat).await;
    let shown = show_run(&mut socket, queued).await;
    assert_eq!(shown["status"], "queued", "{shown}");
    assert_eq!(shown["position"], json!(1), "{shown}");
    assert_eq!(shown["busy_elsewhere"], json!(true), "{shown}");

    channel_inbound::handle(&server, inbound(connection, "m2", "/stop"))
        .await
        .unwrap();
    let sent = wait_for_sent(&mock, |text| text.contains("已取消排队中的请求")).await;
    assert!(
        sent.iter().any(|text| text == "已取消排队中的请求。"),
        "{sent:?}"
    );
    assert_eq!(show_run(&mut socket, queued).await["status"], "cancelled");
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "cancelling a queued channel Run calls no Model"
    );

    channel_inbound::handle(&server, inbound(connection, "m3", "hello again"))
        .await
        .unwrap();
    let queued_again = queued_run_in_chat(&server, chat).await;
    assert_ne!(queued_again, queued);
    channel_inbound::handle(&server, inbound(connection, "m4", "/status"))
        .await
        .unwrap();
    let sent = wait_for_sent(&mock, |text| text.contains("排队中的请求：1 个")).await;
    let status_line = sent
        .iter()
        .find(|text| text.contains("排队中的请求：1 个"))
        .unwrap_or_else(|| panic!("no queued status line: {sent:?}"));
    assert!(
        status_line.contains("正在其他对话中运行"),
        "status names the busy-elsewhere reason: {status_line}"
    );
    assert!(
        !status_line.contains('!') && !status_line.contains('！'),
        "{status_line}"
    );

    // Freeing the slot starts the remaining queued request; a later running
    // request is stopped with the running-task copy instead.
    gates[0].open();
    assert_eq!(wait_run(&mut socket, active).await["status"], "succeeded");
    assert_eq!(
        wait_run(&mut socket, queued_again).await["status"],
        "succeeded"
    );
    channel_inbound::handle(&server, inbound(connection, "m5", "run now"))
        .await
        .unwrap();
    let running_run = running_run_in_chat(&server, chat).await;
    wait_for_requests(&recorded, 3).await;
    channel_inbound::handle(&server, inbound(connection, "m6", "/stop"))
        .await
        .unwrap();
    let sent = wait_for_sent(&mock, |text| text.contains("已停止当前运行")).await;
    assert!(
        sent.iter().any(|text| text == "已停止当前运行。"),
        "{sent:?}"
    );
    assert_eq!(
        show_run(&mut socket, running_run).await["status"],
        "cancelled"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    mock_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_elsewhere_channel_queue_sends_one_light_notice_after_five_seconds() {
    let clock = Arc::new(ManualClock::default());
    let (_dir, running) = start_clock_space(
        Some("[limits]\nmax_concurrent_runs_per_bot = 1\n"),
        clock.clone(),
    )
    .await;
    let session = join(&running, "", "Ada", "correct horse battery").await;
    let owner = id_of(&session["account"]["id"]);
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;
    let (mock, base, mock_task) = start_mock_weixin().await;
    let (provider_base, provider_task, _gates, recorded) =
        gated_provider(vec![hold("group answer")]).await;
    command(&mut socket, Id::new(), provider_add(provider_base)).await;
    let (bot, chat, _computer) = hosted_bot(&mut socket).await;
    let group = create_group(&mut socket, bot).await;
    let active = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "hold"),
        )
        .await,
    );
    wait_status(&mut socket, active, "running").await;
    wait_for_requests(&recorded, 1).await;
    let connection = neha_space::test_support::server::seed_channel_connection_for_test(
        &running,
        owner,
        "weixin",
        Some(bot),
        base.clone(),
        "wx-user",
        "token-1",
    )
    .await;
    let server = Arc::clone(neha_space::test_support::server::server_for_test(&running));
    channel_inbound::handle(&server, inbound(connection, "m1", "hello"))
        .await
        .unwrap();
    let _chat = channel_chat(&server, owner, bot).await;
    let _queued = queued_run_in_chat(&server, chat).await;
    // A poller retry of the same message replays the recorded send with no
    // events; it must not schedule a second five-second notice.
    channel_inbound::handle(&server, inbound(connection, "m1", "hello"))
        .await
        .unwrap();

    clock.advance(Duration::from_secs(4));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        mock.sent_texts().iter().all(|text| !text.contains("/stop")),
        "no notice before five seconds: {:?}",
        mock.sent_texts()
    );

    clock.advance(Duration::from_millis(1_500));
    let sent = wait_for_sent(&mock, |text| text.contains("正在其他对话中运行")).await;
    let notices: Vec<&String> = sent
        .iter()
        .filter(|text| text.contains("正在其他对话中运行"))
        .collect();
    assert_eq!(notices.len(), 1, "exactly one light notice: {sent:?}");
    let notice = notices[0];
    assert!(notice.contains("/stop"), "{notice}");
    assert!(!notice.contains('!') && !notice.contains('！'), "{notice}");
    assert!(
        !notice.contains("ETA") && !notice.contains("秒"),
        "no inflated wait time: {notice}"
    );
    clock.advance(Duration::from_secs(5));
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        mock.sent_texts()
            .iter()
            .filter(|text| text.contains("正在其他对话中运行"))
            .count(),
        1,
        "only one notice is ever sent"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    mock_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_same_chat_queue_notice_distinguishes_the_lane_queue() {
    let clock = Arc::new(ManualClock::default());
    let (_dir, running) = start_clock_space(None, clock.clone()).await;
    let session = join(&running, "", "Ada", "correct horse battery").await;
    let owner = id_of(&session["account"]["id"]);
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;
    let (mock, base, mock_task) = start_mock_weixin().await;
    let (provider_base, provider_task, _gates, recorded) =
        gated_provider(vec![hold("first answer"), text("second answer")]).await;
    command(&mut socket, Id::new(), provider_add(provider_base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceSet {
            in_flight_mode: InFlightMode::Queue,
        },
    )
    .await;
    let (bot, chat, _computer) = hosted_bot(&mut socket).await;
    let connection = neha_space::test_support::server::seed_channel_connection_for_test(
        &running,
        owner,
        "weixin",
        Some(bot),
        base.clone(),
        "wx-user",
        "token-1",
    )
    .await;
    let server = Arc::clone(neha_space::test_support::server::server_for_test(&running));

    channel_inbound::handle(&server, inbound(connection, "m1", "first"))
        .await
        .unwrap();
    assert_eq!(channel_chat(&server, owner, bot).await, chat);
    let first = running_run_in_chat(&server, chat).await;
    wait_for_requests(&recorded, 1).await;
    channel_inbound::handle(&server, inbound(connection, "m2", "second"))
        .await
        .unwrap();
    let queued = queued_run_in_chat(&server, chat).await;
    let shown = show_run(&mut socket, queued).await;
    assert_eq!(shown["position"], json!(2), "{shown}");
    assert!(shown.get("busy_elsewhere").is_none(), "{shown}");

    clock.advance(Duration::from_millis(5_500));
    let sent = wait_for_sent(&mock, |text| text.contains("前面还有 1 个请求")).await;
    let notice = sent
        .iter()
        .find(|text| text.contains("前面还有 1 个请求"))
        .unwrap_or_else(|| panic!("no same-chat queue notice: {sent:?}"));
    assert!(
        !notice.contains("/stop"),
        "a queued Run behind a working predecessor must not offer /stop: {notice}"
    );
    assert!(
        !notice.contains("正在其他对话中运行"),
        "same-chat notice does not claim busy elsewhere: {notice}"
    );
    assert!(!notice.contains('!') && !notice.contains('！'), "{notice}");
    let _ = first;

    socket.close(None).await.unwrap();
    provider_task.abort();
    mock_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_notice_skips_a_connection_that_stopped_being_active() {
    let clock = Arc::new(ManualClock::default());
    let (_dir, running) = start_clock_space(
        Some("[limits]\nmax_concurrent_runs_per_bot = 1\n"),
        clock.clone(),
    )
    .await;
    let session = join(&running, "", "Ada", "correct horse battery").await;
    let owner = id_of(&session["account"]["id"]);
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;
    let (mock, base, mock_task) = start_mock_weixin().await;
    let (provider_base, provider_task, _gates, recorded) =
        gated_provider(vec![hold("group answer")]).await;
    command(&mut socket, Id::new(), provider_add(provider_base)).await;
    let (bot, chat, _computer) = hosted_bot(&mut socket).await;
    let group = create_group(&mut socket, bot).await;
    let active = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "hold"),
        )
        .await,
    );
    wait_status(&mut socket, active, "running").await;
    wait_for_requests(&recorded, 1).await;
    let connection = neha_space::test_support::server::seed_channel_connection_for_test(
        &running,
        owner,
        "weixin",
        Some(bot),
        base.clone(),
        "wx-user",
        "token-1",
    )
    .await;
    let server = Arc::clone(neha_space::test_support::server::server_for_test(&running));
    channel_inbound::handle(&server, inbound(connection, "m1", "hello"))
        .await
        .unwrap();
    let _chat = channel_chat(&server, owner, bot).await;
    let _queued = queued_run_in_chat(&server, chat).await;

    // The connection is paused inside the five-second window: the wake must
    // re-read the live connection and send nothing to a stale one.
    server
        .channels
        .sync_paused_in_memory(connection, 1, "paused", 0);
    clock.advance(Duration::from_secs(5_500));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let sent = mock.sent_texts();
    assert!(
        sent.iter()
            .all(|text| !text.contains("正在其他对话中运行") && !text.contains("/stop")),
        "a paused connection receives no queued notice: {sent:?}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    mock_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_channel_message_that_starts_within_five_seconds_stays_silent() {
    let clock = Arc::new(ManualClock::default());
    let (_dir, running) = start_clock_space(None, clock.clone()).await;
    let session = join(&running, "", "Ada", "correct horse battery").await;
    let owner = id_of(&session["account"]["id"]);
    let token = session["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;
    let (mock, base, mock_task) = start_mock_weixin().await;
    let (provider_base, provider_task, gates, recorded) =
        gated_provider(vec![hold("first answer"), text("second answer")]).await;
    command(&mut socket, Id::new(), provider_add(provider_base)).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceSet {
            in_flight_mode: InFlightMode::Queue,
        },
    )
    .await;
    let (bot, chat, _computer) = hosted_bot(&mut socket).await;
    let connection = neha_space::test_support::server::seed_channel_connection_for_test(
        &running,
        owner,
        "weixin",
        Some(bot),
        base.clone(),
        "wx-user",
        "token-1",
    )
    .await;
    let server = Arc::clone(neha_space::test_support::server::server_for_test(&running));

    channel_inbound::handle(&server, inbound(connection, "m1", "first"))
        .await
        .unwrap();
    wait_for_state(&server, "the first channel run", |state| {
        state
            .runs
            .values()
            .find(|run| run.chat == chat && run.status == RunStatus::Running)
            .map(|_| ())
    })
    .await;
    wait_for_requests(&recorded, 1).await;
    channel_inbound::handle(&server, inbound(connection, "m2", "second"))
        .await
        .unwrap();
    let queued = queued_run_in_chat(&server, chat).await;
    gates[0].open();
    wait_for_state(&server, "the queued channel run to start", |state| {
        state
            .runs
            .get(&queued)
            .is_some_and(|run| run.status != RunStatus::Queued)
            .then_some(())
    })
    .await;

    clock.advance(Duration::from_secs(6));
    tokio::time::sleep(Duration::from_millis(80)).await;
    let sent = mock.sent_texts();
    assert!(
        sent.iter()
            .all(|text| !text.contains("/stop") && !text.contains("排队")),
        "a Run that started inside five seconds sends no queue notice: {sent:?}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    mock_task.abort();
    running.shutdown().await;
}
