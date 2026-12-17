//! M8-4 Run limits and Bot usage through the real service and a scripted Provider.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::id::Id;
use neha::record::{Event, EventKind};
use neha::seq::Seq;
use neha::surface::CommandCall;
use neha_space::Projection;
use neha_space::test_support::expiry::{Clock, ManualClock};
use neha_space::test_support::server::start_with_clock;
use serde_json::{Value, json};

use super::*;

struct Fixture {
    _directory: tempfile::TempDir,
    running: Running,
    socket: Socket,
    bot: Id,
    chat: Id,
    provider_task: tokio::task::JoinHandle<()>,
    gates: Vec<Gate>,
    recorded: Arc<Mutex<Vec<Value>>>,
    clock: Arc<ManualClock>,
}

async fn fixture(config: &str, script: Vec<ScriptedReply>) -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("config.toml"), config).unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(directory.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(script).await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    Fixture {
        _directory: directory,
        running,
        socket,
        bot,
        chat,
        provider_task,
        gates,
        recorded,
        clock,
    }
}

impl Fixture {
    async fn shutdown(mut self) {
        let _ = self.socket.close(None).await;
        self.provider_task.abort();
        self.running.shutdown().await;
    }

    async fn events(&self) -> Vec<Event> {
        self.running
            .test_fields()
            .store
            .events_from(Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events
    }
}

#[derive(Clone)]
enum ClockReply {
    Text(String),
    Unavailable,
}

async fn clock_provider(
    clock: Arc<ManualClock>,
    advance_on: usize,
    advance: Duration,
    replies: Vec<ClockReply>,
) -> (String, tokio::task::JoinHandle<()>, Arc<AtomicUsize>) {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::{CONTENT_TYPE, RETRY_AFTER};
    use axum::response::Response;
    use axum::routing::post;

    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    let replies = Arc::new(replies);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let clock = Arc::clone(&clock);
            let replies = Arc::clone(&replies);
            let seen = Arc::clone(&seen);
            async move {
                let index = seen.fetch_add(1, Ordering::SeqCst);
                if index + 1 == advance_on {
                    clock.advance(advance);
                }
                let reply = replies
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| ClockReply::Text("unused".to_owned()));
                match reply {
                    ClockReply::Text(text) => {
                        let chunk = json!({"choices":[{"delta":{"content":text}}]});
                        Response::builder()
                            .header(CONTENT_TYPE, "text/event-stream")
                            .body(Body::from(format!("data: {chunk}\n\ndata: [DONE]\n\n")))
                            .unwrap()
                    }
                    ClockReply::Unavailable => Response::builder()
                        .status(axum::http::StatusCode::SERVICE_UNAVAILABLE)
                        .header(RETRY_AFTER, "0")
                        .body(Body::from("unavailable"))
                        .unwrap(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), task, requests)
}

async fn wait_requests(recorded: &Arc<Mutex<Vec<Value>>>, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while recorded.lock().unwrap().len() < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the scripted Provider receives the expected requests");
}

async fn wait_finished(socket: &mut Socket, run: Id) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let shown = show_run(socket, run).await;
            if matches!(shown["status"].as_str(), Some("succeeded" | "failed")) {
                return shown;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("run {run} did not finish"))
}

fn event(events: &[Event], kind: EventKind, run: Id) -> &Event {
    events
        .iter()
        .find(|event| event.kind == kind && event.data["run"] == json!(run))
        .unwrap_or_else(|| panic!("run {run} recorded no {kind:?}"))
}

async fn bot_message(socket: &mut Socket, chat: Id, run: Id) -> Value {
    let messages = command(
        socket,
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
    messages
        .as_array()
        .unwrap()
        .iter()
        .find(|message| {
            message["author"]["kind"] == "bot"
                && message.get("run").and_then(Value::as_str) == Some(run.to_string().as_str())
        })
        .cloned()
        .unwrap_or_else(|| panic!("run {run} wrote no Bot Message"))
}

async fn wait_approval(socket: &mut Socket, run: Id, after: Option<Id>) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let approvals = approvals_in(socket, None).await;
            if let Some(found) = approvals.into_iter().find(|approval| {
                approval["run"] == json!(run)
                    && approval["decided"].is_null()
                    && approval
                        .get("approval")
                        .and_then(Value::as_str)
                        .and_then(|id| id.parse::<Id>().ok())
                        != after
            }) {
                return found;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("run {run} never asked for its next approval"))
}

fn usage_json(uncached_input: u64, output: u64) -> Value {
    json!({
        "uncached_input": uncached_input,
        "cache_read": 0,
        "cache_write": 0,
        "output": output,
        "reasoning": 0
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_run_stops_at_its_configured_action_limit_and_another_run_finishes() {
    let mut fixture = fixture(
        "[limits]\nrun_max_actions = 2\nrun_wall_clock = \"1h\"\n",
        vec![
            hold_tool("shell", json!({"command": "printf first"})),
            hold_tool("shell", json!({"command": "printf other"})),
            tool("shell", json!({"command": "printf second"})),
            text("other run done"),
        ],
    )
    .await;
    let first_run = run_of(&submit(&mut fixture.socket, fixture.chat, "first", None).await);
    wait_requests(&fixture.recorded, 1).await;

    let (_other_bot, other_chat, _other_computer) = hosted_bot(&mut fixture.socket).await;
    let other_run = run_of(&submit(&mut fixture.socket, other_chat, "other", None).await);
    wait_requests(&fixture.recorded, 2).await;

    fixture.gates[0].open();
    let first = wait_finished(&mut fixture.socket, first_run).await;
    assert_eq!(first["status"], "failed");
    assert_eq!(first["actions"].as_array().unwrap().len(), 2);

    fixture.gates[1].open();
    let other = wait_finished(&mut fixture.socket, other_run).await;
    assert_eq!(other["status"], "succeeded");
    assert!(other["reply"].is_string());
    let other_message = bot_message(&mut fixture.socket, other_chat, other_run).await;
    assert_eq!(other_message["text"], "other run done");
    assert_eq!(fixture.recorded.lock().unwrap().len(), 4);

    let events = fixture.events().await;
    let finished = event(&events, EventKind::RunFinished, first_run);
    let error = finished.data["error"].as_str().unwrap();
    assert!(error.contains("Action limit"), "{error}");
    assert!(error.contains("actions used: 2"), "{error}");
    assert!(error.contains("limit: 2"), "{error}");
    let message = bot_message(&mut fixture.socket, fixture.chat, first_run).await;
    assert_eq!(message["text"], error);

    let started = event(&events, EventKind::RunStarted, first_run);
    let deadline: neha::time::Timestamp =
        serde_json::from_value(started.data["budget_deadline"].clone()).unwrap();
    assert_eq!(
        deadline.as_microseconds() - started.at.as_microseconds(),
        60 * 60 * 1_000_000
    );

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_run_stops_at_its_wall_clock_deadline_before_the_next_request() {
    let mut fixture = fixture(
        "[limits]\nrun_wall_clock = \"1m\"\nrun_max_actions = 10\n",
        vec![
            tool("shell", json!({"command": "printf first"})),
            hold_tool("shell", json!({"command": "printf second"})),
            text("unused"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "run", None).await);
    wait_requests(&fixture.recorded, 2).await;
    fixture.clock.advance(Duration::from_secs(60));
    fixture.gates[0].open();

    let finished = wait_finished(&mut fixture.socket, run).await;
    assert_eq!(finished["status"], "failed");
    assert_eq!(fixture.recorded.lock().unwrap().len(), 2);

    let events = fixture.events().await;
    let finished = event(&events, EventKind::RunFinished, run);
    let error = finished.data["error"].as_str().unwrap();
    assert!(error.contains("wall-clock limit"), "{error}");
    assert!(error.contains("60s elapsed"), "{error}");
    assert!(error.contains("limit: 60s"), "{error}");
    let message = bot_message(&mut fixture.socket, fixture.chat, run).await;
    assert_eq!(message["text"], error);

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_live_pump_is_kept_but_a_dead_pump_is_closed_after_budget_and_staleness() {
    let mut fixture = fixture(
        "",
        vec![hold_tool("shell", json!({"command": "printf held"}))],
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "held run", None).await);
    wait_requests(&fixture.recorded, 1).await;

    // The default budget is 24 hours. Passing it alone must not kill a Run
    // whose pump is still alive inside a slow Provider request.
    let observations = fixture.clock.observations();
    fixture
        .clock
        .advance(Duration::from_secs(24 * 60 * 60 + 61 + 601));
    tokio::time::timeout(Duration::from_secs(10), async {
        while fixture.clock.observations() == observations || fixture.clock.sleepers() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the expiry cycle scans the inactive-time condition");
    assert_eq!(
        show_run(&mut fixture.socket, run).await["status"],
        "running"
    );

    // Abrupt pump loss is the failure the sweep owns. The next expiry tick
    // reuses the ordinary failed-Run writer and records exactly one end.
    fixture.running.test_fields().shutdown_runs().await;
    fixture.clock.advance(Duration::from_secs(31));
    let finished = wait_finished(&mut fixture.socket, run).await;
    assert_eq!(finished["status"], "failed");
    let events = fixture.events().await;
    let error = event(&events, EventKind::RunFinished, run).data["error"]
        .as_str()
        .unwrap();
    assert!(error.contains("pump stopped"), "{error}");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run))
            .count(),
        1
    );

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_pump_is_closed_after_ten_minutes_even_before_the_budget() {
    let mut fixture = fixture(
        "",
        vec![hold_tool("shell", json!({"command": "printf held"}))],
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "held run", None).await);
    wait_requests(&fixture.recorded, 1).await;

    fixture.running.test_fields().shutdown_runs().await;
    fixture.clock.advance(Duration::from_secs(601));
    let finished = wait_finished(&mut fixture.socket, run).await;
    assert_eq!(finished["status"], "failed");
    let events = fixture.events().await;
    let started = event(&events, EventKind::RunStarted, run);
    let deadline: neha::time::Timestamp =
        serde_json::from_value(started.data["budget_deadline"].clone()).unwrap();
    assert!(deadline.as_microseconds() > fixture.clock.now().as_microseconds());
    assert!(
        event(&events, EventKind::RunFinished, run).data["error"]
            .as_str()
            .unwrap()
            .contains("pump stopped")
    );

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovered_run_whose_pump_dies_is_closed_after_the_handoff() {
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(home.clone(), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        hold_tool("shell", json!({"command": "printf first"})),
        hold_tool("shell", json!({"command": "printf recovered"})),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "recovered run", None).await);
    wait_requests(&recorded, 1).await;
    let _ = socket.close(None).await;
    running.shutdown().await;

    let restarted = start_with_clock(home, 0, clock.clone()).await.unwrap();
    let token = login_client(&restarted, "Ada", "cli", "recovered-stale").await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut socket = open_socket(&restarted, &token).await;
    wait_requests(&recorded, 2).await;
    {
        let state = restarted.test_fields().state.read().unwrap();
        assert!(
            !state.is_recovering(&state.runs[&run]),
            "the recovery pump clears the handoff marker when it takes over"
        );
    }

    restarted.test_fields().shutdown_runs().await;
    clock.advance(Duration::from_secs(601));
    let finished = wait_finished(&mut socket, run).await;
    assert_eq!(finished["status"], "failed");
    let events = restarted
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let started = event(&events, EventKind::RunStarted, run);
    let deadline: neha::time::Timestamp =
        serde_json::from_value(started.data["budget_deadline"].clone()).unwrap();
    assert!(deadline.as_microseconds() > clock.now().as_microseconds());
    assert!(
        event(&events, EventKind::RunFinished, run).data["error"]
            .as_str()
            .unwrap()
            .contains("pump stopped")
    );

    let _ = socket.close(None).await;
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_smaller_configured_action_limit_stops_after_one_action() {
    let mut fixture = fixture(
        "[limits]\nrun_max_actions = 1\n",
        vec![
            tool("shell", json!({"command": "printf once"})),
            text("unused"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "run", None).await);
    let finished = wait_finished(&mut fixture.socket, run).await;

    assert_eq!(finished["status"], "failed");
    assert_eq!(finished["actions"].as_array().unwrap().len(), 1);
    assert_eq!(fixture.recorded.lock().unwrap().len(), 1);
    let events = fixture.events().await;
    let error = event(&events, EventKind::RunFinished, run).data["error"]
        .as_str()
        .unwrap();
    assert!(error.contains("actions used: 1"), "{error}");
    assert!(error.contains("limit: 1"), "{error}");

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_single_reply_cannot_exceed_the_action_budget() {
    let calls = [
        ("shell", json!({"command": "printf 1"})),
        ("shell", json!({"command": "printf 2"})),
        ("shell", json!({"command": "printf 3"})),
        ("shell", json!({"command": "printf 4"})),
        ("shell", json!({"command": "printf 5"})),
    ];
    let mut fixture = fixture(
        "[limits]\nrun_max_actions = 2\n",
        vec![tools(&calls), text("unused")],
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "run", None).await);
    let finished = wait_finished(&mut fixture.socket, run).await;

    assert_eq!(finished["status"], "failed");
    assert_eq!(finished["actions"].as_array().unwrap().len(), 2);
    assert_eq!(fixture.recorded.lock().unwrap().len(), 1);
    let events = fixture.events().await;
    let error = event(&events, EventKind::RunFinished, run).data["error"]
        .as_str()
        .unwrap();
    assert!(error.contains("Action limit"), "{error}");
    assert!(error.contains("actions used: 2"), "{error}");
    assert!(error.contains("limit: 2"), "{error}");

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn queueing_does_not_spend_the_runs_wall_clock_budget() {
    let mut fixture = fixture("", vec![text("done")]).await;
    let (reached, release) = neha_space::test_support::server::pause_work_for_test(fixture.bot);
    let queued_at = fixture.clock.now();
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "run", None).await);
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .expect("the pump reaches its pre-admission pause");

    fixture.clock.advance(Duration::from_secs(2 * 60 * 60));
    release.notify_one();
    assert_eq!(
        wait_finished(&mut fixture.socket, run).await["status"],
        "succeeded"
    );

    let events = fixture.events().await;
    let started = event(&events, EventKind::RunStarted, run);
    assert_eq!(
        started.at.as_microseconds() - queued_at.as_microseconds(),
        2 * 60 * 60 * 1_000_000
    );
    let deadline: neha::time::Timestamp =
        serde_json::from_value(started.data["budget_deadline"].clone()).unwrap();
    assert_eq!(
        deadline.as_microseconds() - started.at.as_microseconds(),
        24 * 60 * 60 * 1_000_000
    );

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restored_run_without_a_recorded_deadline_uses_its_start_time() {
    use sqlx::Row as _;

    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(home.clone(), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![hold_tool("shell", json!({"command": "printf old"}))]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "old run", None).await);
    wait_requests(&recorded, 1).await;
    let _ = socket.close(None).await;
    running.shutdown().await;

    // Simulate a record written before ordinary Runs carried a deadline.
    {
        let mut connection =
            sqlx::SqliteConnection::connect(home.db_path().to_string_lossy().as_ref())
                .await
                .unwrap();
        let rows = sqlx::query("SELECT seq, data FROM events WHERE kind = 'neha.run.started'")
            .fetch_all(&mut connection)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        for row in rows {
            let seq: i64 = row.try_get("seq").unwrap();
            let data: String = row.try_get("data").unwrap();
            let mut value: Value = serde_json::from_str(&data).unwrap();
            value
                .as_object_mut()
                .expect("a RunStarted object")
                .remove("budget_deadline");
            sqlx::query("UPDATE events SET data = ? WHERE seq = ?")
                .bind(serde_json::to_string(&value).unwrap())
                .bind(seq)
                .execute(&mut connection)
                .await
                .unwrap();
        }
        // Raw event tampering simulates a pre-deadline legacy record; drop the
        // projection trust markers so startup rebuilds cached entities from the
        // rewritten events.
        sqlx::query(
            "DELETE FROM meta WHERE key IN \
             ('projection_seq', 'hot_state_manifest_version', 'max_authority_kind_version')",
        )
        .execute(&mut connection)
        .await
        .unwrap();
    }

    clock.advance(Duration::from_secs(24 * 60 * 60 + 1));
    let restarted = start_with_clock(home, 0, clock.clone()).await.unwrap();
    let token = login_client(&restarted, "Ada", "cli", "old-run-restart").await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut socket = open_socket(&restarted, &token).await;
    let finished = wait_finished(&mut socket, run).await;
    assert_eq!(finished["status"], "failed");
    assert_eq!(recorded.lock().unwrap().len(), 1);
    let events = restarted
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let error = event(&events, EventKind::RunFinished, run).data["error"]
        .as_str()
        .unwrap();
    assert!(error.contains("wall-clock limit"), "{error}");
    assert!(error.contains("86401s elapsed"), "{error}");
    assert!(error.contains("limit: 86400s"), "{error}");

    let _ = socket.close(None).await;
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restored_run_keeps_its_original_deadline_after_config_change() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("config.toml"),
        "[limits]\nrun_wall_clock = \"1h\"\n",
    )
    .unwrap();
    let home = test_home(directory.path());
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(home.clone(), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![hold_tool("shell", json!({"command": "printf old"}))]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "old run", None).await);
    wait_requests(&recorded, 1).await;
    let _ = socket.close(None).await;
    running.shutdown().await;

    std::fs::write(
        directory.path().join("config.toml"),
        "[limits]\nrun_wall_clock = \"24h\"\n",
    )
    .unwrap();
    clock.advance(Duration::from_secs(60 * 60 + 1));
    let restarted = start_with_clock(home, 0, clock.clone()).await.unwrap();
    let token = login_client(&restarted, "Ada", "cli", "changed-run-restart").await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut socket = open_socket(&restarted, &token).await;
    let finished = wait_finished(&mut socket, run).await;
    assert_eq!(finished["status"], "failed");
    assert_eq!(recorded.lock().unwrap().len(), 1);
    let events = restarted
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let error = event(&events, EventKind::RunFinished, run).data["error"]
        .as_str()
        .unwrap();
    assert!(error.contains("wall-clock limit"), "{error}");
    assert!(error.contains("3601s elapsed"), "{error}");
    assert!(error.contains("limit: 3600s"), "{error}");

    let _ = socket.close(None).await;
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_stops_before_the_summary_and_main_requests_when_the_deadline_passes() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("config.toml"),
        "[limits]\nrun_wall_clock = \"1m\"\n",
    )
    .unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(directory.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, requests) = clock_provider(
        clock.clone(),
        2,
        Duration::from_secs(61),
        vec![
            ClockReply::Text("x".repeat(4_000)),
            ClockReply::Text("[]".to_owned()),
            ClockReply::Text("summary must not be requested".to_owned()),
            ClockReply::Text("main request must not be sent".to_owned()),
        ],
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        provider_add_limits(base, 1_000, 100),
    )
    .await;
    let (_bot, chat, _computer) = hosted_bot(&mut socket).await;
    let first = run_of(&submit(&mut socket, chat, "first", None).await);
    assert_eq!(
        wait_finished(&mut socket, first).await["status"],
        "succeeded"
    );

    let second = run_of(&submit(&mut socket, chat, "second", None).await);
    let finished = wait_finished(&mut socket, second).await;
    assert_eq!(finished["status"], "failed");
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let error = event(&events, EventKind::RunFinished, second).data["error"]
        .as_str()
        .unwrap();
    assert!(error.contains("wall-clock limit"), "{error}");
    assert!(error.contains("61s elapsed"), "{error}");
    assert!(error.contains("limit: 60s"), "{error}");

    let _ = socket.close(None).await;
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_http_retry_does_not_send_another_request_after_the_deadline() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("config.toml"),
        "[limits]\nrun_wall_clock = \"1m\"\n",
    )
    .unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(directory.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, requests) = clock_provider(
        clock.clone(),
        1,
        Duration::from_secs(61),
        vec![
            ClockReply::Unavailable,
            ClockReply::Text("must not succeed".to_owned()),
        ],
    )
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "run", None).await);
    let finished = wait_finished(&mut socket, run).await;
    assert_eq!(finished["status"], "failed");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let error = event(&events, EventKind::RunFinished, run).data["error"]
        .as_str()
        .unwrap();
    assert!(error.contains("wall-clock limit"), "{error}");
    assert!(error.contains("61s elapsed"), "{error}");
    assert!(error.contains("limit: 60s"), "{error}");

    let _ = socket.close(None).await;
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_usage_groups_each_runs_steps_by_its_start_time() {
    let mut fixture = fixture(
        "",
        vec![
            ScriptedReply::ToolWithUsage {
                name: "shell".to_owned(),
                arguments: json!({"command": "printf first"}),
                prompt: 10,
                completion: 2,
            },
            ScriptedReply::TextWithUsage {
                text: "first done".to_owned(),
                prompt: 20,
                completion: 3,
            },
            ScriptedReply::ToolWithUsage {
                name: "shell".to_owned(),
                arguments: json!({"command": "printf second"}),
                prompt: 30,
                completion: 4,
            },
            ScriptedReply::TextWithUsage {
                text: "second done".to_owned(),
                prompt: 40,
                completion: 5,
            },
        ],
    )
    .await;

    let bot = fixture.bot;
    let empty = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    let empty = empty
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(bot))
        .expect("the test's Bot is listed");
    assert_eq!(
        empty["usage"],
        json!({
            "total": {"uncached_input": 0, "cache_read": 0, "cache_write": 0, "output": 0, "reasoning": 0},
            "last_7_days": {"uncached_input": 0, "cache_read": 0, "cache_write": 0, "output": 0, "reasoning": 0},
            "last_30_days": {"uncached_input": 0, "cache_read": 0, "cache_write": 0, "output": 0, "reasoning": 0},
            "since": null,
            "total_cost_micro_usd": 0,
            "last_7_days_cost_micro_usd": 0,
            "last_30_days_cost_micro_usd": 0,
            "cache_savings_micro_usd": 0
        })
    );

    let first = run_of(&submit(&mut fixture.socket, fixture.chat, "first", None).await);
    assert_eq!(
        wait_finished(&mut fixture.socket, first).await["status"],
        "succeeded"
    );
    let first_started = fixture.events().await;
    let first_started = event(&first_started, EventKind::RunStarted, first).at;

    fixture.clock.advance(Duration::from_secs(8 * 24 * 60 * 60));
    let second = run_of(&submit(&mut fixture.socket, fixture.chat, "second", None).await);
    assert_eq!(
        wait_finished(&mut fixture.socket, second).await["status"],
        "succeeded"
    );

    let bots = command(&mut fixture.socket, Id::new(), CommandCall::BotList).await;
    let usage = &bots
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(bot))
        .expect("the test's Bot is listed")["usage"];
    assert_eq!(
        usage["total"],
        json!({"uncached_input": 100, "cache_read": 0, "cache_write": 0, "output": 14, "reasoning": 0})
    );
    assert_eq!(
        usage["last_7_days"],
        json!({"uncached_input": 70, "cache_read": 0, "cache_write": 0, "output": 9, "reasoning": 0})
    );
    assert_eq!(
        usage["last_30_days"],
        json!({"uncached_input": 100, "cache_read": 0, "cache_write": 0, "output": 14, "reasoning": 0})
    );
    assert_eq!(usage["since"], json!(first_started.to_string()));

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_runs_usage_and_usage_seq_are_authoritative_and_replay() {
    let mut fixture = fixture(
        "",
        vec![
            ScriptedReply::ToolWithUsage {
                name: "shell".to_owned(),
                arguments: json!({"command": "printf first"}),
                prompt: 10,
                completion: 2,
            },
            ScriptedReply::ToolWithUsage {
                name: "shell".to_owned(),
                arguments: json!({"command": "printf second"}),
                prompt: 20,
                completion: 3,
            },
            hold("done"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "run", None).await);
    wait_requests(&fixture.recorded, 3).await;
    let shown = show_run(&mut fixture.socket, run).await;
    assert_eq!(shown["status"], "running");
    assert_eq!(shown["usage"], usage_json(30, 5));

    let events = fixture.events().await;
    let replies: Vec<_> = events
        .iter()
        .filter(|event| event.kind == EventKind::RunReply && event.data["run"] == json!(run))
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(shown["usage_seq"], json!(replies[1].seq));
    let mut replayed = neha_space::State::default();
    for event in &events {
        replayed.apply(event).unwrap();
    }
    let replayed_run = &replayed.runs[&run];
    assert_eq!(
        replayed_run.usage,
        Some(neha::usage::Usage {
            uncached_input: 30,
            output: 5,
            ..neha::usage::Usage::default()
        })
    );
    assert_eq!(replayed_run.usage_seq, replies[1].seq);

    fixture.gates[0].open();
    let finished = wait_finished(&mut fixture.socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(finished["usage"], usage_json(30, 5));
    let events = fixture.events().await;
    let terminal = event(&events, EventKind::RunFinished, run);
    assert_eq!(terminal.data["usage"], finished["usage"]);
    assert_eq!(finished["usage_seq"], json!(terminal.seq));

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_update_and_move_return_the_same_fresh_usage_windows_as_bot_show() {
    let mut fixture = fixture(
        "",
        vec![
            ScriptedReply::ToolWithUsage {
                name: "shell".to_owned(),
                arguments: json!({"command": "printf usage"}),
                prompt: 10,
                completion: 2,
            },
            ScriptedReply::TextWithUsage {
                text: "done".to_owned(),
                prompt: 20,
                completion: 3,
            },
        ],
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "run", None).await);
    assert_eq!(
        wait_finished(&mut fixture.socket, run).await["status"],
        "succeeded"
    );
    fixture.clock.advance(Duration::from_secs(8 * 24 * 60 * 60));

    let updated = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            working_dir: None,
            clear_working_dir: false,
            description: None,
            clear_description: false,
            picture: None,
            bot: fixture.bot,
            name: Some("Renamed".to_owned()),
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
            manage_bots: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotShow { bot: fixture.bot },
    )
    .await;
    assert_eq!(updated["usage"], shown["bot"]["usage"]);
    assert_eq!(updated["usage"]["last_7_days"], usage_json(0, 0));
    assert_eq!(updated["usage"]["last_30_days"], usage_json(30, 5));

    let target = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::ComputerCreate(neha::surface::ComputerCreate {
            name: "Target".to_owned(),
            sharing: neha::record::ComputerSharing::Shared,
        }),
    )
    .await;
    let target: Id = serde_json::from_value(target["id"].clone()).unwrap();
    let moved = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotMove {
            bot: fixture.bot,
            computer: target,
        },
    )
    .await;
    let shown = command(
        &mut fixture.socket,
        Id::new(),
        CommandCall::BotShow { bot: fixture.bot },
    )
    .await;
    assert_eq!(moved["bot"]["usage"], shown["bot"]["usage"]);

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_usage_keeps_billed_replies_of_a_cancelled_waiting_run_and_replays() {
    let directory = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::default());
    let running = start_with_clock(test_home(directory.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (mut local, _recorded, _gates) = local_bot_recording_gated(
        &running,
        &invite,
        vec![
            ScriptedReply::ToolWithUsage {
                name: "shell".to_owned(),
                arguments: json!({"command": "printf first"}),
                prompt: 10,
                completion: 2,
            },
            ScriptedReply::ToolWithUsage {
                name: "write_file".to_owned(),
                arguments: json!({"path": "/tmp/outside.txt", "content": "x"}),
                prompt: 20,
                completion: 3,
            },
        ],
    )
    .await;
    // An explicit Ask rule makes the second tool wait for its own answer, so
    // the Run is waiting when it is cancelled. A native Local write outside
    // the Bot's folder no longer needs a folder grant, so without the rule it
    // would run straight through.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "write_file",
            None,
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run", None).await);

    let first = wait_approval(&mut local.socket, run, None).await;
    let first_id: Id = serde_json::from_value(first["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, first_id, true, false).await;
    answer_next_action(&mut local.device, "first").await;
    let _second = wait_approval(&mut local.socket, run, Some(first_id)).await;
    command(&mut local.socket, Id::new(), CommandCall::RunStop { run }).await;

    let shown = show_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], "cancelled");
    assert_eq!(shown["usage"], usage_json(30, 5));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let terminal = event(&events, EventKind::RunFinished, run);
    assert_eq!(terminal.data["usage"], shown["usage"]);
    assert_eq!(shown["usage_seq"], json!(terminal.seq));
    let bots = command(&mut local.socket, Id::new(), CommandCall::BotList).await;
    let bot = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == json!(local.bot))
        .unwrap();
    assert_eq!(bot["usage"]["total"], usage_json(30, 5));

    let mut replayed = neha_space::State::default();
    for event in &events {
        replayed.apply(event).unwrap();
    }
    let live_usage = running
        .test_fields()
        .store
        .reader()
        .bot_usage(local.bot, clock.now())
        .await
        .unwrap();
    let replayed_usage = replayed.bot_usage(local.bot, clock.now());
    assert_eq!(live_usage, replayed_usage);
    assert_eq!(
        serde_json::to_value(live_usage).unwrap()["total"],
        shown["usage"]
    );

    let _ = local.device.close(None).await;
    let _ = local.socket.close(None).await;
    local.provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steer_is_read_before_the_run_stops_at_its_action_limit() {
    let mut fixture = fixture(
        "[limits]\nrun_max_actions = 2\nrun_wall_clock = \"1h\"\n",
        vec![
            hold_tool("shell", json!({"command": "printf first"})),
            tool("shell", json!({"command": "printf second"})),
        ],
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "first", None).await);
    wait_requests(&fixture.recorded, 1).await;

    // The steer lands while the first step's reply is in flight, so the next
    // request reads it before the Run reaches its Action limit.
    let steered = submit(&mut fixture.socket, fixture.chat, "also check this", None).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    let steer_message: Id =
        serde_json::from_value(steered["message"].clone()).expect("the steered Message");

    fixture.gates[0].open();
    wait_requests(&fixture.recorded, 2).await;
    let second = {
        let recorded = fixture.recorded.lock().unwrap();
        request_texts(&recorded[1]).join("\n")
    };
    assert!(
        second.contains("also check this"),
        "the second request reads the steer: {second}"
    );

    // The second Action uses the last place the budget allows; the Run ends
    // with the budget's failure and still consumes the steer it read.
    let finished = wait_finished(&mut fixture.socket, run).await;
    assert_eq!(finished["status"], "failed", "{finished}");
    let events = fixture.events().await;
    let finished_event = event(&events, EventKind::RunFinished, run);
    let error = finished_event.data["error"].as_str().unwrap();
    assert!(error.contains("Action limit"), "{error}");
    let reply = events
        .iter()
        .find(|event| {
            event.kind == EventKind::RunReply
                && event.data["run"] == json!(run)
                && event.data["step"] == json!(2)
        })
        .expect("the second step recorded its reply");
    assert_eq!(reply.data["consumed_steers"], json!([steer_message]));
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RunQueued
                && event.data["chat"] == json!(fixture.chat))
            .count(),
        1,
        "the steer joined the working Run and queued nothing"
    );

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steer_that_races_a_wall_clock_deadline_is_not_read() {
    use neha_space::Projection as _;

    let mut fixture = fixture(
        "[limits]\nrun_wall_clock = \"1m\"\nrun_max_actions = 10\n",
        vec![hold("the answer")],
    )
    .await;
    let run = run_of(&submit(&mut fixture.socket, fixture.chat, "run", None).await);
    wait_requests(&fixture.recorded, 1).await;

    // The steer lands while the final answer is in flight; the deadline then
    // passes before the guard lets the Run read it.
    let steered = submit(&mut fixture.socket, fixture.chat, "too late", None).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    let steer_message: Id = serde_json::from_value(steered["message"].clone()).unwrap();
    fixture.clock.advance(Duration::from_secs(60));
    fixture.gates[0].open();

    let finished = wait_finished(&mut fixture.socket, run).await;
    assert_eq!(finished["status"], "failed", "{finished}");
    assert_eq!(
        fixture.recorded.lock().unwrap().len(),
        1,
        "the unread steer starts no Provider call"
    );

    let events = fixture.events().await;
    let finished_event = event(&events, EventKind::RunFinished, run);
    let error = finished_event.data["error"].as_str().unwrap();
    assert!(error.contains("wall-clock limit"), "{error}");
    assert!(
        !events.iter().any(|event| {
            event.kind == EventKind::RunReply
                && event
                    .data
                    .get("consumed_steers")
                    .and_then(Value::as_array)
                    .is_some_and(|steers| !steers.is_empty())
        }),
        "the deadline ends the Run before the steer is consumed"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RunQueued
                && event.data["chat"] == json!(fixture.chat))
            .count(),
        1,
        "the steer never queued a second Run"
    );

    let mut replayed = neha_space::State::default();
    for event in &events {
        replayed.apply(event).unwrap();
    }
    assert!(
        events.iter().any(|event| {
            event.kind == EventKind::RunSteered && event.data["message"] == json!(steer_message)
        }),
        "the record keeps the unread steer"
    );
    assert!(
        replayed.unconsumed_steers(run).is_empty(),
        "a finished run retains no recovery-only steer state"
    );
    assert_eq!(
        finished_event.data["usage"],
        serde_json::to_value(replayed.run_usage(run)).unwrap(),
        "the end reports the one billed reply and no extra call"
    );

    fixture.shutdown().await;
}
