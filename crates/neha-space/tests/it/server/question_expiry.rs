//! M8-1: Questions and server-authoritative unattended expiry through the real
//! HTTP/WebSocket command surface and a scripted Provider.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use neha::id::Id;
use neha::record::{Event, EventKind, QuestionAnswer, QuestionDecision, QuestionFieldAnswer};
use neha::seq::Seq;
use neha::surface::{GroupCreate, MessageSend};
use neha_space::test_support::expiry::{ManualClock, pause_watcher_cycle_for_test};
use neha_space::test_support::server::start_with_clock;
use serde_json::{Value, json};

use super::*;

struct Fixture {
    _directory: tempfile::TempDir,
    running: Running,
    local: LocalBot,
    recorded: Arc<Mutex<Vec<Value>>>,
    gates: Vec<Gate>,
    clock: Arc<ManualClock>,
    events: Socket,
}

async fn fixture(script: Vec<ScriptedReply>) -> Fixture {
    fixture_with_clock(script, Arc::new(ManualClock::default())).await
}

async fn fixture_with_clock(script: Vec<ScriptedReply>, clock: Arc<ManualClock>) -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("config.toml"),
        "[limits]\nunattended_expiry = \"30m\"\n",
    )
    .unwrap();
    let running = start_with_clock(test_home(directory.path()), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (local, recorded, gates) = local_bot_recording_gated(&running, &invite, script).await;
    let mut events = open_socket_with(&running, &local.token, &[]).await;
    subscribe(&mut events).await;
    Fixture {
        _directory: directory,
        running,
        local,
        recorded,
        gates,
        clock,
        events,
    }
}

impl Fixture {
    async fn shutdown(mut self) {
        self.local.device.close(None).await.unwrap();
        self.local.socket.close(None).await.unwrap();
        self.events.close(None).await.unwrap();
        self.local.provider_task.abort();
        self.running.shutdown().await;
    }
}

async fn wait_for_requests(recorded: &Arc<Mutex<Vec<Value>>>, count: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while recorded.lock().unwrap().len() < count {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the scripted Provider receives the next request");
}

async fn wait_online_yield(socket: &mut Socket, computer: Id) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let listed = command(socket, Id::new(), CommandCall::ComputerList).await;
            if online_of(&listed, computer) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Computer comes online");
}

async fn restart_fixture(fixture: Fixture) -> Fixture {
    restart_fixture_pausing(fixture, None).await
}

async fn restart_fixture_pausing(mut fixture: Fixture, pause_bot: Option<Id>) -> Fixture {
    let home = fixture.running.test_fields().home.clone();
    let clock = fixture.clock.clone();
    let recorded = fixture.recorded.clone();
    let gates = fixture.gates.clone();
    let provider_task = fixture.local.provider_task;
    let machine = fixture.local.machine.clone();
    let computer = fixture.local.computer;
    let bot = fixture.local.bot;
    let chat = fixture.local.chat;
    let directory = fixture._directory;
    fixture.local.device.close(None).await.unwrap();
    fixture.local.socket.close(None).await.unwrap();
    fixture.events.close(None).await.unwrap();
    fixture.running.shutdown().await;

    let pause = pause_bot.map(neha_space::test_support::server::pause_work_for_test);
    let running = start_with_clock(home, 0, clock.clone()).await.unwrap();
    if let Some(guard) = &pause {
        tokio::time::timeout(Duration::from_secs(5), guard.reached())
            .await
            .expect("the restarted Bot pump pauses before the Computer reconnects");
    }
    let token = login_client(&running, "Ada", "cli", "restart").await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut socket = open_socket_with(&running, &token, &[]).await;
    let device = connect_computer(&running, &machine, computer).await;
    wait_online_yield(&mut socket, computer).await;
    let mut events = open_socket_with(&running, &token, &[]).await;
    subscribe(&mut events).await;
    drop(pause);
    Fixture {
        _directory: directory,
        running,
        local: LocalBot {
            socket,
            token,
            device,
            computer,
            machine,
            bot,
            chat,
            provider_task,
        },
        recorded,
        gates,
        clock,
        events,
    }
}

async fn group_member(fixture: &mut Fixture, group: Id, name: &str) -> (Socket, Id, String) {
    let joined = join(&fixture.running, "", name, "correct horse battery").await;
    let id: Id = serde_json::from_value(joined["account"]["id"].clone()).unwrap();
    let bots: Vec<Id> = {
        let state = fixture.running.test_fields().state.read().unwrap();
        state.groups[&group]
            .members
            .iter()
            .filter_map(|member| match member.member {
                neha::record::GroupMemberRef::Bot { id } => Some(id),
                neha::record::GroupMemberRef::User { .. } => None,
            })
            .collect()
    };
    for bot in bots {
        command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::BotSharing(neha::surface::BotSharing {
                bot,
                access: neha::record::BotAccess::Named { users: vec![id] },
            }),
        )
        .await;
    }
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::GroupMemberAdd {
            group,
            member: neha::record::GroupMemberRef::User { id },
        },
    )
    .await;
    let token = joined["token"].as_str().unwrap().to_owned();
    let socket = open_socket_with(&fixture.running, &token, &[]).await;
    (socket, id, token)
}

async fn group_with_two_bots(fixture: &mut Fixture) -> (Id, Id) {
    let created = command(
        &mut fixture.local.socket,
        Id::new(),
        add_bot("Second", Some(fixture.local.computer)),
    )
    .await;
    let second: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let group: Id = serde_json::from_value(
        command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                description: None,
                name: "Team".to_owned(),
                users: Vec::new(),
                bots: vec![fixture.local.bot, second],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    (group, second)
}

async fn send_group(socket: &mut Socket, group: Id, text: &str, mentions: Vec<Id>) -> Value {
    command(
        socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions,
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
}

async fn send_group_wire(
    socket: &mut Socket,
    group: Id,
    text: &str,
    mentions: Vec<Id>,
    reply_to: Option<Id>,
) -> Value {
    command_wire(
        socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions,
            all_bots: false,
            reply_to,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
}

async fn next_event(socket: &mut Socket, kind: EventKind, run: Option<Id>) -> Event {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match next_frame(socket, None).await {
                ServerFrame::Event { event }
                    if event.kind == kind
                        && run.is_none_or(|run| event.data["run"] == json!(run)) =>
                {
                    return event;
                }
                ServerFrame::Snapshot { events, .. } => {
                    if let Some(event) = events.into_iter().find(|event| {
                        event.kind == kind && run.is_none_or(|run| event.data["run"] == json!(run))
                    }) {
                        return event;
                    }
                }
                ServerFrame::Event { .. } | ServerFrame::Heartbeat { .. } => {}
                other => panic!("unexpected frame waiting for {kind:?}: {other:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {kind:?}"))
}

/// Waits for the subscription snapshot, so the live stream is active before a
/// command whose event the test must observe is sent.
async fn wait_for_subscription(socket: &mut Socket) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match next_frame(socket, None).await {
                ServerFrame::Snapshot { .. } => return,
                ServerFrame::Heartbeat { .. } | ServerFrame::Event { .. } => {}
                other => panic!("unexpected frame before the subscription snapshot: {other:?}"),
            }
        }
    })
    .await
    .expect("the subscription snapshot");
}

/// Waits for one exact record event on a private subscriber, so sequencing
/// never consumes or drops frames from the shared visibility subscriber.
async fn next_record_event(fixture: &Fixture, kind: EventKind, run: Id) -> Event {
    let mut socket = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    subscribe(&mut socket).await;
    let event = next_event(&mut socket, kind, Some(run)).await;
    socket.close(None).await.unwrap();
    event
}

async fn ask(fixture: &mut Fixture, arguments: Value) -> (Id, Event) {
    let queued = submit(
        &mut fixture.local.socket,
        fixture.local.chat,
        "ask me",
        None,
    )
    .await;
    let run = run_of(&queued);
    let requested = next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    assert_eq!(requested.data["input"], arguments);
    (run, requested)
}

async fn decide_question(fixture: &mut Fixture, question: Id, decision: QuestionAnswer) -> Value {
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::QuestionDecide { question, decision },
    )
    .await
}

fn tool_result_recorded(recorded: &[Value], answer: &str) -> bool {
    recorded.iter().any(|request| {
        request["messages"].as_array().is_some_and(|messages| {
            messages
                .iter()
                .any(|message| message["role"] == "tool" && message["content"] == json!(answer))
        })
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_card_answer_message_and_resume_round_trip() {
    let input = json!({
        "text": "Which environment should I change?",
        "options": ["Staging", "Production"],
        "detail": "Choose carefully.",
    });
    let mut fixture = fixture(vec![
        tool("ask_user", input.clone()),
        text("I will change Staging."),
    ])
    .await;
    let (run, requested) = ask(&mut fixture, input).await;
    assert_eq!(requested.data["expires_at"], Value::Null);
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    let shown = command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::RunShow { run },
    )
    .await;
    assert_eq!(shown["status"], "waiting");
    assert_eq!(shown["question"], json!(question));

    decide_question(
        &mut fixture,
        question,
        QuestionAnswer::Answered {
            text: "Staging".to_owned(),
            option: Some(0),
            options: None,
            answers: None,
        },
    )
    .await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    let messages = read_messages(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::ChatRead {
            chat: fixture.local.chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    let card = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["card"]["question"] == json!(question))
        .expect("the Bot Message carries the Question Card");
    assert_eq!(card["card"]["kind"], "question");
    assert_eq!(
        card["card"]["input"]["text"],
        "Which environment should I change?"
    );
    let answer = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|message| {
            message["author"]["kind"] == "user"
                && message["text"] == "Staging"
                && message["reply_to"] == card["id"]
        })
        .expect("the answer is a User Message replying to the Question");
    assert_eq!(answer["run"], json!(run));
    assert!(tool_result_recorded(
        &fixture.recorded.lock().unwrap(),
        "Staging"
    ));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_option_with_free_text_answers_and_an_unknown_option_is_refused() {
    let input = json!({"text": "Which environment?", "options": ["Staging", "Production"]});
    let mut fixture = fixture(vec![
        tool("ask_user", input.clone()),
        text("Staging, EU cluster only."),
    ])
    .await;
    let (run, requested) = ask(&mut fixture, input).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    let refused = try_command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::QuestionDecide {
            question,
            decision: QuestionAnswer::Answered {
                text: "Staging".to_owned(),
                option: Some(5),
                options: None,
                answers: None,
            },
        },
    )
    .await;
    assert_eq!(
        refused.unwrap_err().0,
        neha::error::ErrorCode::InvalidArgument
    );

    let combined = "Staging\nOnly the EU cluster.".to_owned();
    decide_question(
        &mut fixture,
        question,
        QuestionAnswer::Answered {
            text: combined.clone(),
            option: Some(0),
            options: None,
            answers: None,
        },
    )
    .await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    assert!(tool_result_recorded(
        &fixture.recorded.lock().unwrap(),
        &combined
    ));
    let listed = command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::QuestionList {
            conversation: fixture.local.chat,
        },
    )
    .await;
    let view = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["question"] == json!(question))
        .expect("the Question lists with its state");
    assert_eq!(view["decision"]["option"], json!(0));
    assert_eq!(view["expired"], json!(false));
    let answer: Id = serde_json::from_value(view["answer"].clone()).unwrap();
    let messages = read_messages(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::ChatRead {
            chat: fixture.local.chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        messages.as_array().unwrap().iter().any(|message| {
            message["id"] == json!(answer) && message["text"] == json!(combined)
        }),
        "the decided Question names the User Message that answers it"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn multi_select_and_short_form_questions_take_structured_and_partial_answers() {
    let multi_input = json!({
        "text": "Which checks?",
        "options": ["Lint", "Tests", "Build"],
        "multi": true,
    });
    let form_input = json!({
        "text": "Which settings?",
        "fields": [
            {"id": "env", "label": "Environment", "kind": "choice", "options": ["Staging", "Production"]},
            {"id": "note", "label": "Note", "kind": "text", "placeholder": "Anything else?"}
        ],
    });
    let mut fixture = fixture(vec![
        tool("ask_user", multi_input.clone()),
        tool("ask_user", form_input.clone()),
        text("All set."),
    ])
    .await;
    let (run, requested) = ask(&mut fixture, multi_input).await;
    let multi_question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    for bad in [
        QuestionAnswer::Answered {
            text: "Lint".to_owned(),
            option: Some(0),
            options: None,
            answers: None,
        },
        QuestionAnswer::Answered {
            text: "Lint".to_owned(),
            option: None,
            options: Some(Vec::new()),
            answers: None,
        },
        QuestionAnswer::Answered {
            text: "Lint".to_owned(),
            option: None,
            options: Some(vec![0, 0]),
            answers: None,
        },
        QuestionAnswer::Answered {
            text: "Lint".to_owned(),
            option: None,
            options: Some(vec![3]),
            answers: None,
        },
    ] {
        let refused = try_command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::QuestionDecide {
                question: multi_question,
                decision: bad,
            },
        )
        .await;
        assert_eq!(
            refused.unwrap_err().0,
            neha::error::ErrorCode::InvalidArgument
        );
    }
    let decided = decide_question(
        &mut fixture,
        multi_question,
        QuestionAnswer::Answered {
            text: "Lint, Build".to_owned(),
            option: None,
            options: Some(vec![0, 2]),
            answers: None,
        },
    )
    .await;
    assert_eq!(decided["decision"]["options"], json!([0, 2]));
    assert_eq!(decided["decision"]["text"], json!("Lint, Build"));

    let form_requested =
        next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    assert_eq!(form_requested.data["input"], form_input);
    let form_question: Id =
        serde_json::from_value(form_requested.data["question"].clone()).unwrap();
    let answer = |id: &str| QuestionFieldAnswer {
        id: id.to_owned(),
        option: None,
        options: None,
        text: None,
        boolean: None,
    };
    for bad in [
        QuestionAnswer::Answered {
            text: "Environment: Staging".to_owned(),
            option: Some(0),
            options: None,
            answers: None,
        },
        QuestionAnswer::Answered {
            text: "Nothing".to_owned(),
            option: None,
            options: None,
            answers: Some(Vec::new()),
        },
        QuestionAnswer::Answered {
            text: "Twice".to_owned(),
            option: None,
            options: None,
            answers: Some(vec![
                QuestionFieldAnswer {
                    option: Some(0),
                    ..answer("env")
                },
                QuestionFieldAnswer {
                    option: Some(1),
                    ..answer("env")
                },
            ]),
        },
        QuestionAnswer::Answered {
            text: "Unknown".to_owned(),
            option: None,
            options: None,
            answers: Some(vec![QuestionFieldAnswer {
                option: Some(0),
                ..answer("missing")
            }]),
        },
        QuestionAnswer::Answered {
            text: "Out of range".to_owned(),
            option: None,
            options: None,
            answers: Some(vec![QuestionFieldAnswer {
                option: Some(2),
                ..answer("env")
            }]),
        },
        QuestionAnswer::Answered {
            text: "Wrong part".to_owned(),
            option: None,
            options: None,
            answers: Some(vec![QuestionFieldAnswer {
                option: Some(0),
                text: Some("extra".to_owned()),
                ..answer("env")
            }]),
        },
        QuestionAnswer::Answered {
            text: "Blank note".to_owned(),
            option: None,
            options: None,
            answers: Some(vec![QuestionFieldAnswer {
                text: Some("  ".to_owned()),
                ..answer("note")
            }]),
        },
    ] {
        let refused = try_command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::QuestionDecide {
                question: form_question,
                decision: bad,
            },
        )
        .await;
        assert_eq!(
            refused.unwrap_err().0,
            neha::error::ErrorCode::InvalidArgument
        );
    }
    // Only one of the two fields is answered; the other stays empty.
    let decided = decide_question(
        &mut fixture,
        form_question,
        QuestionAnswer::Answered {
            text: "Environment: Production".to_owned(),
            option: None,
            options: None,
            answers: Some(vec![QuestionFieldAnswer {
                option: Some(1),
                ..answer("env")
            }]),
        },
    )
    .await;
    assert_eq!(
        decided["decision"]["answers"],
        json!([{"id": "env", "option": 1}])
    );
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    {
        let recorded = fixture.recorded.lock().unwrap();
        assert!(tool_result_recorded(&recorded, "Lint, Build"));
        assert!(tool_result_recorded(&recorded, "Environment: Production"));
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_acting_user_answers_and_skip_continues_without_a_message() {
    let mut fixture = fixture(vec![
        tool("ask_user", json!({"text": "Continue?"})),
        text("I continued without an answer."),
    ])
    .await;
    let (run, requested) = ask(&mut fixture, json!({"text": "Continue?"})).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    let member = join(&fixture.running, "", "Bob", "correct horse battery").await;
    let mut member_socket = open_socket(&fixture.running, member["token"].as_str().unwrap()).await;
    let refused = try_command(
        &mut member_socket,
        Id::new(),
        CommandCall::QuestionDecide {
            question,
            decision: QuestionAnswer::Skipped,
        },
    )
    .await;
    assert_eq!(refused.unwrap_err().0, neha::error::ErrorCode::Forbidden);
    assert!(
        try_command(
            &mut member_socket,
            Id::new(),
            CommandCall::QuestionList {
                conversation: fixture.local.chat,
            },
        )
        .await
        .is_err(),
        "a non-member cannot list another User's Questions"
    );

    decide_question(&mut fixture, question, QuestionAnswer::Skipped).await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    assert!(tool_result_recorded(
        &fixture.recorded.lock().unwrap(),
        "skipped"
    ));
    let messages = read_messages(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::ChatRead {
            chat: fixture.local.chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        messages.as_array().unwrap().iter().all(|message| {
            !(message["author"]["kind"] == "user" && message["text"] == "skipped")
        }),
        "a skip writes no User Message"
    );
    member_socket.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_message_answers_without_stopping_or_requeuing_the_run() {
    let mut fixture = fixture(vec![
        tool("ask_user", json!({"text": "Which environment?"})),
        text("I will use Staging."),
    ])
    .await;
    let (run, requested) = ask(&mut fixture, json!({"text": "Which environment?"})).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    let result = submit(
        &mut fixture.local.socket,
        fixture.local.chat,
        "Use Staging",
        None,
    )
    .await;
    assert_eq!(result["status"], "answered");
    assert_eq!(result["run"], json!(run));
    assert_eq!(result["question"], json!(question));
    next_event(&mut fixture.events, EventKind::QuestionDecided, Some(run)).await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    assert!(tool_result_recorded(
        &fixture.recorded.lock().unwrap(),
        "Use Staging"
    ));
    {
        let messages = fixture
            .running
            .test_fields()
            .store
            .reader()
            .messages_after(fixture.local.chat, None, Seq::ZERO, None)
            .await
            .unwrap();
        let answer = messages
            .iter()
            .find(|message| message.text == "Use Staging")
            .unwrap();
        assert!(
            answer.runs.is_empty(),
            "the answer queues no replacement run"
        );
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_devices_answering_one_question_record_one_decision_and_replay() {
    let mut fixture = fixture(vec![
        tool("ask_user", json!({"text": "Continue?"})),
        text("First answer continued."),
        text("The losing Message queued a new run."),
    ])
    .await;
    let (run, requested) = ask(&mut fixture, json!({"text": "Continue?"})).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    let chat = fixture.local.chat;
    let token = fixture.local.token.clone();
    let mut first = open_socket_with(&fixture.running, &token, &[]).await;
    let mut second = open_socket_with(&fixture.running, &token, &[]).await;
    let pause = neha_space::test_support::commands::pause_question_for_test(fixture.local.bot);
    let first_task =
        tokio::spawn(async move { submit(&mut first, chat, "first device", None).await });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .unwrap();
    let answered = submit(&mut second, chat, "second device", None).await;
    assert_eq!(answered["status"], "answered");
    next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    pause.release();
    let queued = first_task.await.unwrap();
    assert_eq!(queued["status"], "queued");
    let replacement: Id = run_of(&queued);
    next_event(
        &mut fixture.events,
        EventKind::RunFinished,
        Some(replacement),
    )
    .await;
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| {
                event.kind == EventKind::QuestionDecided
                    && event.data["question"] == json!(question)
            })
            .count(),
        1
    );
    let mut replayed = neha_record::state::ReplayState::default();
    fixture
        .running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert_eq!(
        replayed.question(question).unwrap().decision,
        Some(QuestionDecision::Answered {
            text: "second device".to_owned(),
            option: None,
            options: None,
            answers: None,
        })
    );
    second.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_waiting_for_the_gate_answers_a_new_question_instead_of_stopping_it() {
    let mut fixture = fixture(vec![
        tools(&[
            ("ask_user", json!({"text": "First?"})),
            ("ask_user", json!({"text": "Second?"})),
        ]),
        text("Both answers continued."),
    ])
    .await;
    let queued = submit(&mut fixture.local.socket, fixture.local.chat, "start", None).await;
    let run = run_of(&queued);
    let first = next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    let first_question: Id = serde_json::from_value(first.data["question"].clone()).unwrap();
    let chat = fixture.local.chat;
    let token = fixture.local.token.clone();
    let mut first_device = open_socket_with(&fixture.running, &token, &[]).await;
    let mut second_device = open_socket_with(&fixture.running, &token, &[]).await;
    let pause = neha_space::test_support::commands::pause_question_for_test(fixture.local.bot);
    let first_task =
        tokio::spawn(async move { submit(&mut first_device, chat, "second device", None).await });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .unwrap();
    let answered = submit(&mut second_device, chat, "first device", None).await;
    assert_eq!(answered["status"], "answered");
    let second = next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    let second_question: Id = serde_json::from_value(second.data["question"].clone()).unwrap();
    assert_ne!(first_question, second_question);
    pause.release();
    let answered = first_task.await.unwrap();
    assert_eq!(answered["status"], "answered");
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    {
        let listed = command(
            &mut second_device,
            Id::new(),
            CommandCall::QuestionList { conversation: chat },
        )
        .await;
        let view = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|view| view["question"] == json!(second_question))
            .unwrap();
        let decision: Option<QuestionDecision> =
            serde_json::from_value(view["decision"].clone()).unwrap();
        assert_eq!(
            decision,
            Some(QuestionDecision::Answered {
                text: "second device".to_owned(),
                option: None,
                options: None,
                answers: None,
            })
        );
    }
    second_device.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_then_plan_resume_records_the_plan_once() {
    let mut fixture = fixture(vec![
        tools(&[
            ("ask_user", json!({"text": "Continue?"})),
            (
                "plan",
                json!({"entries": [{"title": "Ship the release", "state": "doing"}]}),
            ),
        ]),
        text("The plan is recorded."),
    ])
    .await;
    let queued = submit(&mut fixture.local.socket, fixture.local.chat, "start", None).await;
    let run = run_of(&queued);
    let requested = next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    decide_question(
        &mut fixture,
        question,
        QuestionAnswer::Answered {
            text: "Yes".to_owned(),
            option: None,
            options: None,
            answers: None,
        },
    )
    .await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    {
        let reader = fixture.running.test_fields().store.reader();
        let events = reader.events_from(Seq::ZERO, 10_000).await.unwrap().events;
        let plan_events: Vec<&Event> = events
            .iter()
            .filter(|event| event.kind == EventKind::PlanUpdated && event.data["run"] == json!(run))
            .collect();
        assert_eq!(
            plan_events.len(),
            1,
            "the resumed step records its plan once"
        );
        assert_eq!(plan_events[0].data["entries"].as_array().unwrap().len(), 1);
    }
    let shown = show_run(&mut fixture.local.socket, run).await;
    let plan = shown["plan"].as_array().unwrap();
    assert_eq!(plan.len(), 1, "{shown}");
    assert_eq!(plan[0]["title"], "Ship the release");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_then_retired_delete_credential_keeps_the_entry() {
    let mut fixture = fixture_with_clock(
        vec![
            tools(&[
                ("ask_user", json!({"text": "Forget the key?"})),
                ("delete_credential", json!({"name": "site-api-key"})),
            ]),
            text("The credential is forgotten."),
        ],
        Arc::new(ManualClock::default()),
    )
    .await;
    let entry = save_secret(
        &mut fixture.local.socket,
        "site-api-key",
        "Site API key",
        "Call the site",
        "sk-secret",
    )
    .await;
    let queued = submit(&mut fixture.local.socket, fixture.local.chat, "start", None).await;
    let run = run_of(&queued);
    let requested = next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    decide_question(
        &mut fixture,
        question,
        QuestionAnswer::Answered {
            text: "Yes".to_owned(),
            option: None,
            options: None,
            answers: None,
        },
    )
    .await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    {
        let state = fixture.running.test_fields().state.read().unwrap();
        assert!(
            state.vault_entry(entry).is_some(),
            "the refused delete keeps the entry"
        );
    }
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::VaultRemoved),
        "the refused delete writes no removal"
    );
    // `delete_credential` is no longer offered, so recording the Reply marks
    // the call refused before the resumed step ever reaches the Vault path.
    assert!(events.iter().any(|event| {
        event.kind == EventKind::RunReply
            && event.data["run"] == json!(run)
            && event.data["calls"].as_array().is_some_and(|calls| {
                calls.iter().any(|call| {
                    call["tool"] == json!("delete_credential")
                        && call["refused"]
                            .as_str()
                            .is_some_and(|refusal| refusal.contains("not offered to this run"))
                })
            })
    }));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_attended_question_has_no_deadline_and_does_not_expire() {
    let mut fixture = fixture(vec![
        tool("ask_user", json!({"text": "Continue?"})),
        text("Done."),
    ])
    .await;
    let (run, requested) = ask(&mut fixture, json!({"text": "Continue?"})).await;
    let before = fixture.clock.observations();
    assert_eq!(requested.data["expires_at"], Value::Null);
    fixture.clock.advance(Duration::from_secs(31 * 60));
    // An attended request arms no deadline, so give the watcher a record event
    // to rescan rather than waiting for a clock wake-up that cannot come.
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: Some(true),
            automations_paused: Some(false),
            allow_personal_providers: None,
        },
    )
    .await;
    wait_for_observations(&fixture.clock, before + 1).await;
    {
        let state = fixture.running.test_fields().state.read().unwrap();
        assert_eq!(state.runs[&run].status, neha_space::RunStatus::Waiting);
        assert!(state.questions.values().all(|question| !question.expired));
    }
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    decide_question(&mut fixture, question, QuestionAnswer::Skipped).await;
    next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    fixture.shutdown().await;
}

async fn wait_for_observations(clock: &ManualClock, target: u64) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while clock.observations() < target {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the expiry scheduler observes the advanced clock");
}

/// Creates a Group handoff whose target run is unattended.
async fn start_handoff(fixture: &mut Fixture) -> (Id, Id, Id) {
    start_handoff_on(fixture, fixture.local.computer, false, None).await
}

async fn start_handoff_on(
    fixture: &mut Fixture,
    target_computer: Id,
    warm_target: bool,
    ask_command: Option<&str>,
) -> (Id, Id, Id) {
    let created = command(
        &mut fixture.local.socket,
        Id::new(),
        add_bot("Target", Some(target_computer)),
    )
    .await;
    let target: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    if warm_target {
        let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
        let queued = submit(&mut fixture.local.socket, chat, "warm up", None).await;
        let warmup = run_of(&queued);
        let approval_event = next_event(
            &mut fixture.events,
            EventKind::ApprovalRequested,
            Some(warmup),
        )
        .await;
        let approval: Id = serde_json::from_value(approval_event.data["approval"].clone()).unwrap();
        decide_approval(&mut fixture.local.socket, approval, true, false).await;
        let HostFrame::Action { id, .. } = next_host_frame(&mut fixture.local.device).await else {
            panic!("the target Bot warms up its Local access");
        };
        reply_action(
            &mut fixture.local.device,
            id,
            ActionStatus::Succeeded,
            "warm",
        )
        .await;
        wait_for_requests(&fixture.recorded, 2).await;
    }
    if let Some(prefix) = ask_command {
        command(
            &mut fixture.local.socket,
            Id::new(),
            add_rule(
                target,
                neha::record::RuleEffect::Ask,
                "shell",
                Some(prefix),
                None,
            ),
        )
        .await;
    }
    let group: Id = serde_json::from_value(
        command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                description: None,
                name: "Handoff".to_owned(),
                users: Vec::new(),
                bots: vec![fixture.local.bot, target],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let source_request_start = fixture.recorded.lock().unwrap().len();
    let sent = command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "Print the Bot token".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![fixture.local.bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let source: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let approval = next_record_event(fixture, EventKind::ApprovalRequested, source).await;
    let approval: Id = serde_json::from_value(approval.data["approval"].clone()).unwrap();
    decide_approval(&mut fixture.local.socket, approval, true, false).await;
    let bot_token = {
        fixture
            .running
            .bot_tokens_for_test()
            .iter()
            .find(|(_, token)| token.run == source)
            .map(|(token, _)| token.clone())
            .expect("the source run has a Bot token")
    };
    let HostFrame::Action { id, .. } = next_host_frame(&mut fixture.local.device).await else {
        panic!("the source Bot asks for its token action");
    };
    reply_action(
        &mut fixture.local.device,
        id,
        ActionStatus::Succeeded,
        &bot_token,
    )
    .await;
    // The source must consume its held reply before the target's first Provider
    // request, or the two runs would race through the script.
    wait_for_requests(&fixture.recorded, source_request_start + 2).await;
    let response = crate::server::http_client()
        .clone()
        .post(format!("{}/api/bot/messages", fixture.running.url()))
        .bearer_auth(bot_token)
        .json(&json!({"chat": group, "to": target, "text": "Continue this work"}))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "the handoff is accepted");
    let posted: Value = response.json().await.unwrap();
    let run: Id = serde_json::from_value(posted["run"].clone()).unwrap();
    fixture.gates[0].open();
    if !warm_target {
        next_record_event(fixture, EventKind::RunFinished, source).await;
    }
    {
        let source_msg = {
            let state = fixture.running.test_fields().state.read().unwrap();
            state.runs[&run].message
        };
        let messages = fixture
            .running
            .test_fields()
            .store
            .reader()
            .messages_after(group, None, Seq::ZERO, None)
            .await
            .unwrap();
        assert!(
            matches!(
                messages
                    .iter()
                    .find(|message| message.id == source_msg)
                    .unwrap()
                    .author,
                neha::record::Author::Bot(_)
            ),
            "the handoff target's source Message is unattended"
        );
    }
    (group, target, run)
}

async fn unattended(fixture: &mut Fixture, target_tool: (&str, Value)) -> (Id, Id, Id, Event) {
    let (group, target, run) = start_handoff(fixture).await;
    let kind = match target_tool.0 {
        "ask_user" => EventKind::QuestionRequested,
        "shell" => EventKind::ApprovalRequested,
        "request_credential" => EventKind::VaultRequested,
        other => panic!("unsupported target tool {other}"),
    };
    let requested = next_record_event(fixture, kind, run).await;
    assert!(requested.data["expires_at"].is_string());
    (group, target, run, requested)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_approval_expires_without_executing_and_the_run_continues() {
    let mut fixture = fixture(vec![
        tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
        hold("Source done."),
        tool("shell", json!({"command": "do-not-run"})),
        text("The approval expired, so I did not run it."),
    ])
    .await;
    let (_group, _target, run, requested) =
        unattended(&mut fixture, ("shell", json!({"command": "do-not-run"}))).await;
    let approval: Id = serde_json::from_value(requested.data["approval"].clone()).unwrap();
    fixture.clock.advance(Duration::from_secs(31 * 60));
    let expired = next_event(&mut fixture.events, EventKind::ApprovalExpired, Some(run)).await;
    assert_eq!(expired.data["approval"], json!(approval));
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    assert!(tool_result_recorded(
        &fixture.recorded.lock().unwrap(),
        neha_record::state::EXPIRED_TOOL_RESULT
    ));
    {
        let projected = fixture
            .running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .unwrap();
        assert!(
            projected
                .actions
                .iter()
                .all(|action| action.tool != "shell"),
            "the expired action never starts"
        );
    }
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::ApprovalExpired)
            .count(),
        1
    );
    let mut replayed = neha_record::state::ReplayState::default();
    fixture
        .running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(replayed.approval(approval).unwrap().expired);
    assert_eq!(
        replayed.run_record(run).unwrap().status,
        neha_space::RunStatus::Succeeded
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_run_refuses_further_approvals_after_one_expires() {
    let mut fixture = fixture(vec![
        tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
        hold("Source done."),
        tool("shell", json!({"command": "first-gated"})),
        tool("shell", json!({"command": "second-gated"})),
        text("Stopped asking after the first approval expired."),
    ])
    .await;
    let (_group, _target, run, requested) =
        unattended(&mut fixture, ("shell", json!({"command": "first-gated"}))).await;
    let approval: Id = serde_json::from_value(requested.data["approval"].clone()).unwrap();
    fixture.clock.advance(Duration::from_secs(31 * 60));
    let expired = next_event(&mut fixture.events, EventKind::ApprovalExpired, Some(run)).await;
    assert_eq!(expired.data["approval"], json!(approval));
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::ApprovalRequested
                && event.data["run"] == json!(run))
            .count(),
        1,
        "a second approval card must never open in the same unattended run after one expired"
    );
    let projected = fixture
        .running
        .test_fields()
        .store
        .reader()
        .run_by_id(run)
        .await
        .unwrap()
        .unwrap();
    assert!(
        projected
            .actions
            .iter()
            .all(|action| action.status != neha::record::ActionStatus::Succeeded),
        "neither gated shell command should succeed: {:?}",
        projected.actions
    );
    assert!(
        projected.actions.iter().any(|action| {
            action.tool == "shell"
                && action.status == neha::record::ActionStatus::Failed
                && action
                    .error
                    .as_deref()
                    .is_some_and(|err| err.contains("already expired"))
        }),
        "the second gated call must be refused after the first approval expired: {:?}",
        projected.actions
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_run_refuses_further_waits_and_subagents_after_a_question_expires() {
    let mut fixture = fixture(vec![
        tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
        hold("Source done."),
        tool("ask_user", json!({"text": "Continue unattended?"})),
        tool("ask_user", json!({"text": "Ask again?"})),
        tool(
            "request_credential",
            json!({
                "kind": "secret",
                "name": "deploy-key",
                "label": "Deploy key",
                "purpose": "Deploy",
            }),
        ),
        tool("shell", json!({"command": "gated-after-question"})),
        tool(
            "subagent_spawn",
            json!({"title": "Helper", "prompt": "Ask the user for me"}),
        ),
        text("Stopped after the unattended question expired."),
    ])
    .await;
    let (_group, _target, run, _requested) = unattended(
        &mut fixture,
        ("ask_user", json!({"text": "Continue unattended?"})),
    )
    .await;
    fixture.clock.advance(Duration::from_secs(31 * 60));
    next_event(&mut fixture.events, EventKind::QuestionExpired, Some(run)).await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::QuestionRequested
                && event.data["run"] == json!(run))
            .count(),
        1,
        "a second Question must not open after one expired"
    );
    assert_eq!(
        events
            .iter()
            .filter(
                |event| event.kind == EventKind::VaultRequested && event.data["run"] == json!(run)
            )
            .count(),
        0,
        "a Vault request must not open after a Question expired"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::ApprovalRequested
                && event.data["run"] == json!(run))
            .count(),
        0,
        "an Approval card must not open after a Question expired"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RunQueued
                && event.data["subagent_parent"] == json!(run))
            .count(),
        0,
        "a Subagent must not spawn after a Question expired"
    );
    let last_request = fixture.recorded.lock().unwrap().last().cloned().unwrap();
    let refused_count = last_request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| {
            message["role"] == "tool"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("already expired"))
        })
        .count();
    assert_eq!(
        refused_count, 4,
        "all four follow-up calls (ask_user, request_credential, shell, subagent_spawn) must receive the expired-wait refusal"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_run_refuses_further_waits_after_a_vault_request_expires() {
    let mut fixture = fixture(vec![
        tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
        hold("Source done."),
        tool(
            "request_credential",
            json!({
                "kind": "secret",
                "name": "first-key",
                "label": "First key",
                "purpose": "Auth",
            }),
        ),
        tool(
            "request_credential",
            json!({
                "kind": "secret",
                "name": "second-key",
                "label": "Second key",
                "purpose": "Retry auth",
            }),
        ),
        tool("ask_user", json!({"text": "Should I retry?"})),
        text("Stopped after the credential request expired."),
    ])
    .await;
    let (_group, _target, run, _requested) = unattended(
        &mut fixture,
        (
            "request_credential",
            json!({
                "kind": "secret",
                "name": "first-key",
                "label": "First key",
                "purpose": "Auth",
            }),
        ),
    )
    .await;
    fixture.clock.advance(Duration::from_secs(31 * 60));
    next_event(&mut fixture.events, EventKind::CredentialExpired, Some(run)).await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(
                |event| event.kind == EventKind::VaultRequested && event.data["run"] == json!(run)
            )
            .count(),
        1,
        "a second Vault request must not open after one expired"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::QuestionRequested
                && event.data["run"] == json!(run))
            .count(),
        0,
        "a Question must not open after a Vault request expired"
    );
    let last_request = fixture.recorded.lock().unwrap().last().cloned().unwrap();
    let refused_count = last_request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| {
            message["role"] == "tool"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains("already expired"))
        })
        .count();
    assert_eq!(
        refused_count, 2,
        "both follow-up calls (request_credential and ask_user) must receive the expired-wait refusal"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_question_expires_and_returns_expired_to_the_loop() {
    let mut fixture = fixture(vec![
        tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
        hold("Source done."),
        tool("ask_user", json!({"text": "Continue unattended?"})),
        text("The Question expired, so I continued."),
    ])
    .await;
    let (_group, _target, run, requested) = unattended(
        &mut fixture,
        ("ask_user", json!({"text": "Continue unattended?"})),
    )
    .await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    fixture.clock.advance(Duration::from_secs(31 * 60));
    next_event(&mut fixture.events, EventKind::QuestionExpired, Some(run)).await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    assert!(tool_result_recorded(
        &fixture.recorded.lock().unwrap(),
        "expired"
    ));
    let mut replayed = neha_record::state::ReplayState::default();
    fixture
        .running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(replayed.question(question).unwrap().expired);
    assert_eq!(
        replayed.question_answer(run, 1, &replayed.question(question).unwrap().call),
        Some("expired".to_owned())
    );
    assert_eq!(
        replayed.run_record(run).unwrap().status,
        neha_space::RunStatus::Succeeded
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_before_the_deadline_still_writes_one_expiry() {
    let clock = Arc::new(ManualClock::default());
    let directory = tempfile::tempdir().unwrap();
    let home = test_home(directory.path());
    let running = start_with_clock(home.clone(), 0, clock.clone())
        .await
        .unwrap();
    let invite = String::new();
    let (local, recorded, gates) = local_bot_recording_gated(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
            hold("Source done."),
            tool("ask_user", json!({"text": "Continue after restart?"})),
            text("Continued after restart."),
        ],
    )
    .await;
    let mut events = open_socket_with(&running, &local.token, &[]).await;
    subscribe(&mut events).await;
    let mut fixture = Fixture {
        _directory: directory,
        running,
        local,
        recorded,
        gates,
        clock: clock.clone(),
        events,
    };
    let (_group, _target, run, requested) = unattended(
        &mut fixture,
        ("ask_user", json!({"text": "Continue after restart?"})),
    )
    .await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    fixture.local.device.close(None).await.unwrap();
    fixture.local.socket.close(None).await.unwrap();
    fixture.events.close(None).await.unwrap();
    fixture.local.provider_task.abort();
    fixture.running.shutdown().await;

    let restarted = start_with_clock(home, 0, clock.clone()).await.unwrap();
    let token = login_client(&restarted, "Ada", "cli", "restart").await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut restarted_events = open_socket_with(&restarted, &token, &[]).await;
    subscribe(&mut restarted_events).await;
    clock.advance(Duration::from_secs(31 * 60));
    next_event(&mut restarted_events, EventKind::QuestionExpired, Some(run)).await;
    let events = restarted
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::QuestionExpired)
            .count(),
        1
    );
    let mut replayed = neha_record::state::ReplayState::default();
    restarted
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(replayed.question(question).unwrap().expired);
    assert_eq!(
        replayed.run_record(run).unwrap().status,
        neha_space::RunStatus::Running
    );
    restarted_events.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_allow_is_refused_when_the_clock_passed_but_the_watcher_sleeps() {
    let clock = Arc::new(ManualClock::default());
    clock.pause();
    let mut fixture = fixture_with_clock(
        vec![
            tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
            hold("Source done."),
            tool("shell", json!({"command": "never-run"})),
            text("The approval expired before the late answer."),
        ],
        clock.clone(),
    )
    .await;
    let space: Id = fixture
        .running
        .test_fields()
        .store
        .space_scope()
        .parse()
        .unwrap();
    let (_group, _target, run, requested) =
        unattended(&mut fixture, ("shell", json!({"command": "never-run"}))).await;
    let approval: Id = serde_json::from_value(requested.data["approval"].clone()).unwrap();
    // Park the watcher before it reads the advanced clock. `clock.pause()`
    // only stops the clock from waking sleepers; record events already queued
    // in the watcher's broadcast receiver can still wake it after `advance`,
    // and then the watcher would record the expiry before the late Allow.
    let watcher = pause_watcher_cycle_for_test(space);
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: None,
            automations_paused: None,
            allow_personal_providers: None,
        },
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), watcher.reached())
        .await
        .expect("the expiry watcher reaches its cycle gate");
    clock.advance(Duration::from_secs(31 * 60));
    let result = decide_approval(&mut fixture.local.socket, approval, true, false).await;
    assert_eq!(result["status"], "expired");
    watcher.release();
    next_event(&mut fixture.events, EventKind::ApprovalExpired, Some(run)).await;
    let finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert_eq!(finished.data["status"], "succeeded");
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::ApprovalDecided || event.data["approval"] != json!(approval)
        }),
        "the late Allow never becomes a decision"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unaddressed_group_message_answers_the_only_pending_question() {
    let mut fixture = fixture(vec![
        tool("ask_user", json!({"text": "Continue?"})),
        text("Answered without an address."),
    ])
    .await;
    let (group, _second) = group_with_two_bots(&mut fixture).await;
    let sent = send_group(
        &mut fixture.local.socket,
        group,
        "Ask me",
        vec![fixture.local.bot],
    )
    .await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let requested = next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    let answered = command_wire(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "Continue".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: Some(root),
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    assert_eq!(answered["targets"][0]["kind"], "answered");
    assert_eq!(answered["targets"][0]["question"], json!(question));
    next_event(&mut fixture.events, EventKind::QuestionDecided, Some(run)).await;
    next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    {
        let listed = command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::QuestionList {
                conversation: group,
            },
        )
        .await;
        let view = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|view| view["question"] == json!(question))
            .unwrap();
        let decision: Option<QuestionDecision> =
            serde_json::from_value(view["decision"].clone()).unwrap();
        assert_eq!(
            decision,
            Some(QuestionDecision::Answered {
                text: "Continue".to_owned(),
                option: None,
                options: None,
                answers: None,
            })
        );
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_writer_message_answers_the_question_and_addresses_another_bot() {
    let mut fixture = fixture(vec![
        tool("ask_user", json!({"text": "Continue?"})),
        hold("B working"),
        text("A done."),
        text("B done."),
    ])
    .await;
    let (group, second) = group_with_two_bots(&mut fixture).await;
    let (mut member, _member_id, _) = group_member(&mut fixture, group, "Bob").await;
    let sent = send_group(
        &mut fixture.local.socket,
        group,
        "Ask A",
        vec![fixture.local.bot],
    )
    .await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let requested = next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();

    let answered =
        send_group_wire(&mut member, group, "Bob starts B", vec![second], Some(root)).await;
    assert!(
        answered["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|target| {
                target["kind"] == "answered" && target["question"] == json!(question)
            })
    );
    wait_for_requests(&fixture.recorded, 2).await;
    {
        let listed = command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::QuestionList {
                conversation: group,
            },
        )
        .await;
        let view = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|view| view["question"] == json!(question))
            .unwrap();
        let decision: Option<QuestionDecision> =
            serde_json::from_value(view["decision"].clone()).unwrap();
        assert_eq!(
            decision,
            Some(QuestionDecision::Answered {
                text: "Bob starts B".to_owned(),
                option: None,
                options: None,
                answers: None,
            })
        );
    }
    let b_run: Id = serde_json::from_value(
        answered["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|target| target["kind"] == "queued")
            .unwrap()["run"]
            .clone(),
    )
    .unwrap();
    fixture.gates[0].open();
    wait_status(&mut fixture.local.socket, run, "succeeded").await;
    wait_status(&mut member, b_run, "succeeded").await;
    member.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unaddressed_group_writer_message_answers_the_question() {
    let mut fixture = fixture(vec![
        tool("ask_user", json!({"text": "Continue?"})),
        hold("B working"),
        text("A done."),
        text("B done."),
    ])
    .await;
    let (group, second) = group_with_two_bots(&mut fixture).await;
    let sent = send_group(
        &mut fixture.local.socket,
        group,
        "Ask A",
        vec![fixture.local.bot],
    )
    .await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let requested = next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::GroupBotSubscribe {
            group,
            bot: second,
            subscription: neha::record::GroupBotSubscription::NewThreads,
        },
    )
    .await;
    let (mut member, _, _) = group_member(&mut fixture, group, "Bob").await;
    let answered =
        send_group_wire(&mut member, group, "Bob starts B", Vec::new(), Some(root)).await;
    assert!(
        answered["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|target| {
                target["kind"] == "answered" && target["question"] == json!(question)
            })
    );
    assert!(
        !answered["targets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|target| target["kind"] == "queued"),
        "a Thread reply does not start a new_threads subscription"
    );
    fixture.gates[0].open();
    wait_status(&mut fixture.local.socket, run, "succeeded").await;
    {
        let listed = command(
            &mut fixture.local.socket,
            Id::new(),
            CommandCall::QuestionList {
                conversation: group,
            },
        )
        .await;
        let view = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|view| view["question"] == json!(question))
            .unwrap();
        let decision: Option<QuestionDecision> =
            serde_json::from_value(view["decision"].clone()).unwrap();
        assert_eq!(
            decision,
            Some(QuestionDecision::Answered {
                text: "Bob starts B".to_owned(),
                option: None,
                options: None,
                answers: None,
            })
        );
    }
    member.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_writer_answers_questions_and_spectators_read_the_result() {
    let mut fixture = fixture(vec![
        tool("ask_user", json!({"text": "First?"})),
        text("First done."),
        tool("ask_user", json!({"text": "Second?"})),
        text("Second done."),
    ])
    .await;
    let (group, _second) = group_with_two_bots(&mut fixture).await;
    let sent = send_group(
        &mut fixture.local.socket,
        group,
        "Ask",
        vec![fixture.local.bot],
    )
    .await;
    let first: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let requested = next_event(
        &mut fixture.events,
        EventKind::QuestionRequested,
        Some(first),
    )
    .await;
    let (mut spectator, _, spectator_token) = group_member(&mut fixture, group, "Bob").await;
    let mut spectator_events = open_socket_with(&fixture.running, &spectator_token, &[]).await;
    subscribe(&mut spectator_events).await;
    wait_for_subscription(&mut spectator_events).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    command(
        &mut spectator,
        Id::new(),
        CommandCall::QuestionDecide {
            question,
            decision: QuestionAnswer::Answered {
                text: "Yes".to_owned(),
                option: None,
                options: None,
                answers: None,
            },
        },
    )
    .await;
    next_event(
        &mut spectator_events,
        EventKind::QuestionDecided,
        Some(first),
    )
    .await;
    assert!(
        try_command(
            &mut spectator,
            Id::new(),
            CommandCall::RunShow { run: first }
        )
        .await
        .is_err()
    );
    next_event(&mut fixture.events, EventKind::RunFinished, Some(first)).await;

    let sent = send_group(
        &mut fixture.local.socket,
        group,
        "Ask again",
        vec![fixture.local.bot],
    )
    .await;
    let second: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let requested = next_event(
        &mut fixture.events,
        EventKind::QuestionRequested,
        Some(second),
    )
    .await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    decide_question(&mut fixture, question, QuestionAnswer::Skipped).await;
    next_event(
        &mut spectator_events,
        EventKind::QuestionDecided,
        Some(second),
    )
    .await;
    spectator_events.close(None).await.unwrap();
    spectator.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_spectator_reads_question_expiry() {
    let mut fixture = fixture(vec![
        tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
        hold("Source done."),
        tool("ask_user", json!({"text": "Continue?"})),
        text("Expired for the spectator."),
    ])
    .await;
    let (group, _target, run, _requested) =
        unattended(&mut fixture, ("ask_user", json!({"text": "Continue?"}))).await;
    let (mut spectator, _, _) = group_member(&mut fixture, group, "Bob").await;
    subscribe(&mut spectator).await;
    fixture.clock.advance(Duration::from_secs(31 * 60));
    next_event(&mut spectator, EventKind::QuestionExpired, Some(run)).await;
    spectator.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_run_closes_its_historical_question_for_new_clients() {
    let mut fixture = fixture(vec![tool("ask_user", json!({"text": "Continue?"}))]).await;
    let (run, requested) = ask(&mut fixture, json!({"text": "Continue?"})).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    command(
        &mut fixture.local.socket,
        Id::new(),
        CommandCall::RunStop { run },
    )
    .await;
    let mut fresh = open_socket_with(&fixture.running, &fixture.local.token, &[]).await;
    let listed = command(
        &mut fresh,
        Id::new(),
        CommandCall::QuestionList {
            conversation: fixture.local.chat,
        },
    )
    .await;
    assert_eq!(listed[0]["closed"], true);
    assert_eq!(listed[0]["question"], json!(question));
    fresh.close(None).await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_answer_uses_the_same_rendering_on_first_resume_and_replay() {
    let mut fixture = fixture(vec![
        tool("ask_user", json!({"text": "Which file?"})),
        text("I read the file."),
    ])
    .await;
    let (run, requested) = ask(&mut fixture, json!({"text": "Which file?"})).await;
    let uploaded = upload(
        &fixture.running,
        &fixture.local.token,
        fixture.local.chat,
        "notes.txt",
        "text/plain",
        b"notes".to_vec(),
    )
    .await
    .json::<Value>()
    .await
    .unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    submit(
        &mut fixture.local.socket,
        fixture.local.chat,
        "Use this file",
        Some(file),
    )
    .await;
    next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    let expected =
        format!("Use this file\n\n[File id={file} name=\"notes.txt\" type=text/plain size=5]");
    assert!(tool_result_recorded(
        &fixture.recorded.lock().unwrap(),
        &expected
    ));
    {
        let mut replayed = neha_record::state::ReplayState::default();
        fixture
            .running
            .test_fields()
            .store
            .replay(&mut replayed)
            .await
            .unwrap();
        let question = replayed
            .question(serde_json::from_value::<Id>(requested.data["question"].clone()).unwrap())
            .unwrap();
        assert_eq!(
            replayed.question_answer(run, 1, &question.call),
            Some(expected)
        );
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_credential_saves_no_value_and_continues() {
    let mut fixture = fixture(vec![
        tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
        hold("Source done."),
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "site-api-key",
            }),
        ),
        text("The credential request expired."),
    ])
    .await;
    let (_group, _target, run, requested) = unattended(
        &mut fixture,
        (
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "site-api-key",
            }),
        ),
    )
    .await;
    let request: Id = serde_json::from_value(requested.data["request"].clone()).unwrap();
    fixture.clock.advance(Duration::from_secs(31 * 60));
    next_event(&mut fixture.events, EventKind::CredentialExpired, Some(run)).await;
    next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    assert!(tool_result_recorded(
        &fixture.recorded.lock().unwrap(),
        "expired"
    ));
    {
        let stored = fixture
            .running
            .test_fields()
            .store
            .reader()
            .vault_request(request)
            .await
            .unwrap()
            .expect("VaultRequest stays in SQL");
        assert!(stored.expired);
        let state = fixture.running.test_fields().state.read().unwrap();
        assert!(state.vault.is_empty(), "expiry never saves a Vault value");
    }
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::VaultSaved)
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_that_expires_while_the_space_is_down_is_scanned_at_start() {
    let mut fixture = fixture(vec![
        tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
        hold("Source done."),
        tool("ask_user", json!({"text": "Continue?"})),
        text("Continued after downtime."),
    ])
    .await;
    let (_group, _target, run, requested) =
        unattended(&mut fixture, ("ask_user", json!({"text": "Continue?"}))).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    let home = fixture.running.test_fields().home.clone();
    let clock = fixture.clock.clone();
    fixture.local.device.close(None).await.unwrap();
    fixture.local.socket.close(None).await.unwrap();
    fixture.events.close(None).await.unwrap();
    fixture.local.provider_task.abort();
    fixture.running.shutdown().await;
    clock.advance(Duration::from_secs(31 * 60));

    let restarted = start_with_clock(home, 0, clock).await.unwrap();
    {
        let state = restarted.test_fields().state.read().unwrap();
        assert!(state.question(question).unwrap().expired);
        assert_eq!(state.runs[&run].status, neha_space::RunStatus::Running);
    }
    let events = restarted
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::QuestionExpired)
            .count(),
        1
    );
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mixed_question_then_approval_resumes_once_across_a_restart() {
    let mut fixture = fixture(vec![
        tools(&[
            ("ask_user", json!({"text": "Continue?"})),
            ("shell", json!({"command": "run-once"})),
        ]),
        text("Mixed step done."),
    ])
    .await;
    let queued = submit(&mut fixture.local.socket, fixture.local.chat, "start", None).await;
    let run = run_of(&queued);
    let requested = next_event(&mut fixture.events, EventKind::QuestionRequested, Some(run)).await;
    let question: Id = serde_json::from_value(requested.data["question"].clone()).unwrap();
    decide_question(
        &mut fixture,
        question,
        QuestionAnswer::Answered {
            text: "Yes".to_owned(),
            option: None,
            options: None,
            answers: None,
        },
    )
    .await;
    let approval_event =
        next_event(&mut fixture.events, EventKind::ApprovalRequested, Some(run)).await;
    let approval: Id = serde_json::from_value(approval_event.data["approval"].clone()).unwrap();
    let pause = neha_space::test_support::server::pause_work_for_test(fixture.local.bot);
    neha_space::test_support::server::wake_for_test(&fixture.running, fixture.local.bot);
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .unwrap();
    decide_approval(&mut fixture.local.socket, approval, true, false).await;
    let mut fixture = restart_fixture(fixture).await;
    let HostFrame::Action { id, action, .. } =
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                frame = next_host_frame(&mut fixture.local.device) => frame,
                finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)) => {
                    panic!("the run ended before its action: {finished:?}");
                }
            }
        })
        .await
        .expect("the approved shell runs after restart")
    else {
        panic!("the approved shell runs after restart");
    };
    assert_eq!(
        action,
        neha_computer::channel::WireAction::Shell {
            command: "run-once".to_owned()
        }
    );
    reply_action(
        &mut fixture.local.device,
        id,
        ActionStatus::Succeeded,
        "once",
    )
    .await;
    next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    {
        let projected = fixture
            .running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            projected
                .actions
                .iter()
                .filter(|action| action.tool == "shell")
                .count(),
            1
        );
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_previous_step_keeps_its_skip_when_the_run_resumes_after_restart() {
    let mut fixture = fixture(vec![
        tool("shell", json!({"command": "warmup"})),
        text("Warm done."),
        tool("shell", json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""})),
        hold("Source done."),
        tool("shell", json!({"command": "expired-action"})),
        tool("ask_user", json!({"text": "Continue?"})),
        // Parked before restart so Step 2's refused `ask_user` commits its
        // `RunStep` skip and Step 3 restarts cleanly from recovery.
        hold("Interrupted before restart."),
        tool("shell", json!({"command": "run-once"})),
        text("Recovered both steps."),
    ])
    .await;
    let computer = fixture.local.computer;
    let (_group, target, run) =
        start_handoff_on(&mut fixture, computer, true, Some("expired-action")).await;
    // The later step is allowed by the stored rule: an unattended handoff no
    // longer passes on a machine policy alone.
    command(
        &mut fixture.local.socket,
        Id::new(),
        add_rule(
            target,
            neha::record::RuleEffect::Allow,
            "shell",
            Some("run-once"),
            None,
        ),
    )
    .await;
    let expired_event =
        next_event(&mut fixture.events, EventKind::ApprovalRequested, Some(run)).await;
    assert_eq!(
        expired_event.data["arguments"],
        json!({"command": "expired-action"})
    );
    fixture.clock.advance(Duration::from_secs(31 * 60));
    next_event(&mut fixture.events, EventKind::ApprovalExpired, Some(run)).await;
    // Wait until Step 2 (`ask_user`) has been refused, its `RunStep` skip has
    // committed, and Step 3's Provider request has reached the held gate.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let arrived = fixture.recorded.lock().unwrap().iter().any(|request| {
                request["messages"].as_array().is_some_and(|messages| {
                    messages.iter().any(|message| {
                        message["role"] == "tool"
                            && message["content"]
                                .as_str()
                                .is_some_and(|text| text.contains("already expired"))
                    })
                })
            });
            if arrived {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("Step 2's refused ask_user reaches Step 3 before restart");
    let pre_restart_requests = fixture.recorded.lock().unwrap().len();
    let mut fixture = restart_fixture_pausing(fixture, Some(target)).await;
    let HostFrame::Action { id, action, .. } =
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                frame = next_host_frame(&mut fixture.local.device) => frame,
                finished = next_event(&mut fixture.events, EventKind::RunFinished, Some(run)) => {
                    panic!("the run ended before its later action: {finished:?}");
                }
            }
        })
        .await
        .expect("the later allowed shell runs after restart")
    else {
        panic!("the later allowed shell runs after restart");
    };
    assert_eq!(
        action,
        neha_computer::channel::WireAction::Shell {
            command: "run-once".to_owned()
        }
    );
    // The post-restart Step 3 Provider request must replay Step 2's durable
    // refusal text rather than failing recovery or inventing a fallback.
    {
        let recorded = fixture.recorded.lock().unwrap();
        let replayed_request = recorded
            .get(pre_restart_requests)
            .expect("the restarted run sends Step 3 to the Provider");
        let tool_texts: Vec<&str> = replayed_request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "tool")
            .filter_map(|message| message["content"].as_str())
            .collect();
        assert!(
            tool_texts
                .iter()
                .any(|text| text.contains("already expired")),
            "post-restart replay must carry Step 2's refusal: {tool_texts:?}"
        );
        assert!(
            tool_texts
                .iter()
                .all(|text| !text.contains("the Question has no recorded answer")),
            "post-restart replay must not fall back to missing-answer wording: {tool_texts:?}"
        );
    }
    reply_action(
        &mut fixture.local.device,
        id,
        ActionStatus::Succeeded,
        "once",
    )
    .await;
    next_event(&mut fixture.events, EventKind::RunFinished, Some(run)).await;
    {
        let events = fixture
            .running
            .test_fields()
            .store
            .events_from(Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events;
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == EventKind::QuestionRequested
                    && event.data["run"] == json!(run))
                .count(),
            0,
            "the follow-up ask_user stays refused across restart after an approval expired"
        );
        let projected = fixture
            .running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .unwrap();
        let shells: Vec<_> = projected
            .actions
            .iter()
            .filter(|action| action.tool == "shell")
            .collect();
        assert_eq!(
            shells
                .iter()
                .filter(|action| action.arguments == json!({"command": "run-once"}))
                .count(),
            1
        );
        assert_eq!(
            shells
                .iter()
                .filter(|action| action.arguments == json!({"command": "expired-action"}))
                .count(),
            0
        );
    }
    fixture.shutdown().await;
}
