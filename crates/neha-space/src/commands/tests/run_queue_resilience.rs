//! Recovery of the Run queue after transient record failures and pump panics.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind, InFlightMode};
use neha::surface::{CommandCall, MessageSend};
use neha_record::state::{ModelView, ProviderView, RunStatus, RunView};
use serde_json::json;

use crate::commands::fixtures::{TestSpace, account};

/// Starts one local Provider that answers each Chat completion with `reply`.
async fn scripted_text_provider(
    reply: &'static str,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;
    use axum::{Json, Router};

    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(_body): Json<serde_json::Value>| {
            let seen = Arc::clone(&seen);
            async move {
                seen.fetch_add(1, Ordering::SeqCst);
                let body = format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({"choices": [{"delta": {"content": reply}}]})
                );
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), requests, task)
}

/// One Space with a Bot that can start and finish a textual Run.
struct RunSpace {
    space: TestSpace,
    owner: Id,
    bot: Id,
    chat: Id,
    provider_requests: Arc<AtomicUsize>,
    provider_task: tokio::task::JoinHandle<()>,
}

impl RunSpace {
    async fn open() -> Self {
        let (base_url, provider_requests, provider_task) =
            scripted_text_provider("the answer").await;
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        space
            .record(
                Id::new(),
                "run-queue-resilience",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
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
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        let provider = Id::new();
        let model = Id::new();
        let provider_view: ProviderView = serde_json::from_value(json!({
            "id": provider,
            "protocol": "chat_completions",
            "base_url": base_url,
            "enabled": true,
        }))
        .unwrap();
        let model_view: ModelView = serde_json::from_value(json!({
            "id": model,
            "provider": provider,
            "name": "atlas",
            "context_limit": 128_000,
            "max_output": 8_192,
            "reads_images": false,
            "thinks": false,
            "tools": true,
            "is_default": true,
        }))
        .unwrap();
        space
            .plane
            .secrets
            .store_provider_key(provider, "sk-test")
            .await
            .unwrap();
        {
            let mut state = space.plane.state.write().unwrap();
            state.providers.insert(provider, provider_view);
            state.models.insert(model, model_view);
            state.bots.get_mut(&bot).unwrap().model = Some(model);
        }
        Self {
            space,
            owner,
            bot,
            chat,
            provider_requests,
            provider_task,
        }
    }

    /// Sends one User Message and wakes the Bot's queue as the socket does.
    async fn send(&self, text: &str) -> Id {
        self.send_with_mode(text, None).await
    }

    /// Sends one User Message with an explicit in-flight mode and wakes the
    /// Bot's queue as the socket does.
    async fn send_with_mode(&self, text: &str, in_flight_mode: Option<InFlightMode>) -> Id {
        let mut sender = account(true);
        sender.id = self.owner;
        let session = crate::identity::Session {
            id: Id::new(),
            kind: "test".to_owned(),
            name: String::new(),
            created_at: 0,
            last_seen: 0,
            credential_source: None,
        };
        let deps = self.space.deps().clone();
        let outcome = crate::commands::execute(
            &self.space.context(),
            &sender,
            &session,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: self.chat,
                text: text.to_owned(),
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: None,
                in_flight_mode,
                app_context: Vec::new(),
            }),
        )
        .await
        .expect("the Message is accepted");
        for bot in &outcome.queued {
            deps.plane.runs.enqueue_deps(&deps, *bot);
        }
        if let Some(run) = outcome.result["run"].as_str() {
            return run.parse().expect("a Run identifier");
        }
        serde_json::from_value(outcome.result["targets"][0]["run"].clone())
            .expect("a Run identifier")
    }

    async fn shutdown(self) {
        self.space.plane.runs.stop();
        self.space.plane.runs.shutdown().await;
        self.provider_task.abort();
    }
}

/// Waits until a Run reaches a terminal status and returns its view.
async fn wait_run_terminal(space: &TestSpace, run: Id) -> RunView {
    let reader = space.plane.store.reader();
    let outcome = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(view) = reader.run_by_id(run).await.ok().flatten()
                && view.status.is_terminal()
            {
                return view;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    match outcome {
        Ok(view) => view,
        Err(_) => {
            let current = space
                .plane
                .store
                .reader()
                .run_by_id(run)
                .await
                .ok()
                .flatten();
            panic!("the Run reaches a terminal status: {current:?}");
        }
    }
}

/// Returns the Bot's reply attached to one Run, when it wrote one.
async fn run_reply(space: &TestSpace, chat: Id, run: Id) -> Option<String> {
    space
        .plane
        .store
        .reader()
        .messages_after(chat, None, neha::seq::Seq::ZERO, None)
        .await
        .unwrap()
        .into_iter()
        .find(|message| message.run == Some(run) && matches!(message.author, Author::Bot(_)))
        .map(|message| message.text)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transient_lane_read_error_retries_and_starts_the_queued_run() {
    let fixture = RunSpace::open().await;
    fixture
        .space
        .plane
        .runs
        .fail_next_lane_runs_for_test(fixture.bot, 1);
    let run = fixture.send("run after a transient read").await;
    let finished = wait_run_terminal(&fixture.space, run).await;
    assert_eq!(finished.status, RunStatus::Succeeded, "{finished:?}");
    assert_eq!(
        run_reply(&fixture.space, fixture.chat, run)
            .await
            .as_deref(),
        Some("the answer")
    );
    assert_eq!(fixture.provider_requests.load(Ordering::SeqCst), 1);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panicking_pump_clears_its_active_run_and_the_next_message_starts_a_new_one() {
    let fixture = RunSpace::open().await;
    fixture
        .space
        .plane
        .runs
        .panic_after_start_for_test(fixture.bot);
    let first = fixture.send("the first message").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let running = fixture
                .space
                .state
                .read()
                .unwrap()
                .runs
                .get(&first)
                .is_some_and(|view| view.status == RunStatus::Running);
            let marker_cleared = fixture
                .space
                .plane
                .runs
                .active_run_marker_for_test(fixture.bot)
                .is_none();
            let pump_finished = !fixture.space.plane.runs.has_active_run(first);
            if running && marker_cleared && pump_finished {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the pump panics after starting its Run");
    assert_eq!(
        fixture
            .space
            .plane
            .runs
            .active_run_marker_for_test(fixture.bot),
        None,
        "the panicking pump leaves no active-Run marker behind"
    );
    assert_eq!(
        fixture.space.state.read().unwrap().runs[&first].status,
        RunStatus::Running,
        "the panicked Run did not finish"
    );
    assert_eq!(
        fixture.provider_requests.load(Ordering::SeqCst),
        0,
        "the panicking pump never called the Provider"
    );

    let second = fixture.send("the second message").await;
    assert_ne!(second, first);
    let finished = wait_run_terminal(&fixture.space, second).await;
    assert_eq!(finished.status, RunStatus::Succeeded, "{finished:?}");
    assert_eq!(
        run_reply(&fixture.space, fixture.chat, second)
            .await
            .as_deref(),
        Some("the answer")
    );
    assert_eq!(fixture.provider_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        fixture.space.state.read().unwrap().runs[&first].status,
        RunStatus::Running,
        "a later message starts its own Run instead of reviving the panicked one"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn immediate_wake_during_or_right_after_pump_panic_never_strands_the_next_run() {
    let fixture = RunSpace::open().await;

    // 1. A second Run queued with `InFlightMode::Queue` while the first Run's
    //    pump is starting and panicking must be picked up by the replacement
    //    pump spawned by `PumpExitGuard::drop`, regardless of whether the wake
    //    landed before `clear_wake_pending`, during unwind, or after drop.
    fixture
        .space
        .plane
        .runs
        .panic_after_start_for_test(fixture.bot);
    let first = fixture.send("first panic message").await;
    let queued_concurrent = fixture
        .send_with_mode("queued during panic", Some(InFlightMode::Queue))
        .await;
    assert_ne!(queued_concurrent, first);
    let finished = wait_run_terminal(&fixture.space, queued_concurrent).await;
    assert_eq!(finished.status, RunStatus::Succeeded, "{finished:?}");
    assert_eq!(
        run_reply(&fixture.space, fixture.chat, queued_concurrent)
            .await
            .as_deref(),
        Some("the answer")
    );

    // 2. Repeated immediate wakes right as `ActiveRunGuard::drop` clears the
    //    active-Run marker (before `JoinHandle::is_finished()` flips) must
    //    never strand a subsequent Run.
    for round in 0..5 {
        fixture
            .space
            .plane
            .runs
            .panic_after_start_for_test(fixture.bot);
        let panicked = fixture.send(&format!("panic round {round}")).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let started = fixture
                    .space
                    .state
                    .read()
                    .unwrap()
                    .runs
                    .get(&panicked)
                    .is_some_and(|view| view.status == RunStatus::Running);
                let marker_cleared = fixture
                    .space
                    .plane
                    .runs
                    .active_run_marker_for_test(fixture.bot)
                    .is_none();
                if started && marker_cleared {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the pump panics after starting its Run");

        let followup = fixture.send(&format!("followup round {round}")).await;
        assert_ne!(followup, panicked);
        let finished = wait_run_terminal(&fixture.space, followup).await;
        assert_eq!(
            finished.status,
            RunStatus::Succeeded,
            "round {round} follow-up Run must not strand: {finished:?}"
        );
    }
    assert_eq!(fixture.provider_requests.load(Ordering::SeqCst), 6);
    fixture.shutdown().await;
}
