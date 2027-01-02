//! Native voice smalltalk records and the atomic voice delegation guard.

use std::time::Duration;

use neha::record::{InFlightMode, RunStatus};
use neha::surface::MessageSend;
use neha_record::state::waits::active_waits_for_chat;

use crate::commands::voice_dialog::record_small_talk;

use super::super::*;
use super::test_support::*;

/// One 1:1 Chat with its Bot and an account that owns it.
struct Fixture {
    space: TestSpace,
    owner: Account,
    bot: Id,
    chat: Id,
    computer: Id,
}

fn draft(
    kind: EventKind,
    author: Author,
    acting: Option<Id>,
    data: serde_json::Value,
) -> EventDraft {
    let draft = EventDraft::new(kind, author, data);
    match acting {
        Some(acting) => draft.acting(acting),
        None => draft,
    }
}

fn delegate_args(chat: Id, text: &str) -> MessageSend {
    MessageSend {
        chat,
        text: text.to_owned(),
        file: None,
        files: Vec::new(),
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: Some(InFlightMode::Steer),
        app_context: Vec::new(),
        locale: None,
    }
}

impl Fixture {
    async fn open() -> Self {
        let space = TestSpace::open().await;
        let owner = account(true);
        let bot = Id::new();
        let chat = Id::new();
        let computer = Id::new();
        space
            .record(
                Id::new(),
                "voice-dialog-fixture",
                vec![
                    draft(
                        EventKind::UserJoined,
                        Author::User(owner.id),
                        None,
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    draft(
                        EventKind::ComputerCreated,
                        Author::User(owner.id),
                        None,
                        json!({
                            "computer": computer,
                            "owner": owner.id,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    draft(
                        EventKind::BotCreated,
                        Author::User(owner.id),
                        None,
                        json!({
                            "bot": bot,
                            "owner": owner.id,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    draft(
                        EventKind::ChatCreated,
                        Author::User(owner.id),
                        None,
                        json!({"chat": chat, "owner": owner.id, "bot": bot}),
                    ),
                ],
                json!({}),
            )
            .await;
        Self {
            space,
            owner,
            bot,
            chat,
            computer,
        }
    }

    async fn record(&self, drafts: Vec<EventDraft>) {
        self.space
            .record(Id::new(), "voice-dialog-event", drafts, json!({}))
            .await;
    }

    async fn group(&self) -> Id {
        let group = Id::new();
        self.record(vec![draft(
            EventKind::GroupCreated,
            Author::User(self.owner.id),
            None,
            json!({"group": group, "owner": self.owner.id, "name": "Team"}),
        )])
        .await;
        group
    }

    /// Starts one Run of the Chat, as the Message send would.
    async fn running_run(&self) -> Id {
        self.running_run_with_origin("user").await
    }

    /// Starts one Run of the Chat with the given origin.
    async fn running_run_with_origin(&self, origin: &str) -> Id {
        let run = Id::new();
        let command = Id::new();
        let message = Id::new();
        self.record(vec![
            draft(
                EventKind::RunQueued,
                Author::Bot(self.bot),
                Some(self.owner.id),
                json!({
                    "run": run,
                    "chat": self.chat,
                    "bot": self.bot,
                    "command": command,
                    "message": message,
                    "origin": origin,
                }),
            ),
            draft(
                EventKind::RunStarted,
                Author::Bot(self.bot),
                Some(self.owner.id),
                json!({
                    "run": run,
                    "chat": self.chat,
                    "bot": self.bot,
                    "command": command,
                    "message": message,
                }),
            ),
        ])
        .await;
        run
    }

    async fn park_approval(&self, run: Id) -> Id {
        let approval = Id::new();
        self.record(vec![draft(
            EventKind::ApprovalRequested,
            Author::Bot(self.bot),
            Some(self.owner.id),
            json!({
                "approval": approval,
                "run": run,
                "bot": self.bot,
                "computer": self.computer,
                "chat": self.chat,
                "acting": self.owner.id,
                "action": Id::new(),
                "index": 0,
                "step": 1,
                "call": "call-approval",
                "tool": "shell",
                "arguments": {"command": "true"},
                "summary": "run a shell command",
                "reason": "rule",
                "cautions": [],
            }),
        )])
        .await;
        approval
    }

    async fn park_credential(&self, run: Id) -> Id {
        let request = Id::new();
        self.record(vec![draft(
            EventKind::VaultRequested,
            Author::Bot(self.bot),
            Some(self.owner.id),
            json!({
                "request": request,
                "run": run,
                "chat": self.chat,
                "bot": self.bot,
                "acting": self.owner.id,
                "step": 1,
                "index": 0,
                "call": "call-credential",
                "kind": "secret",
                "name": "site-api-key",
                "label": "Site API key",
                "purpose": "Use it to call the site.",
                "replace": null,
            }),
        )])
        .await;
        request
    }

    async fn park_question(&self, run: Id) -> Id {
        let question = Id::new();
        let message = Id::new();
        self.record(vec![
            draft(
                EventKind::MessageAdded,
                Author::Bot(self.bot),
                Some(self.owner.id),
                json!({
                    "message": message,
                    "chat": self.chat,
                    "text": "Continue?",
                    "run": run,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": "Continue?"},
                    },
                }),
            ),
            draft(
                EventKind::QuestionRequested,
                Author::Bot(self.bot),
                Some(self.owner.id),
                json!({
                    "question": question,
                    "message": message,
                    "run": run,
                    "chat": self.chat,
                    "bot": self.bot,
                    "acting": self.owner.id,
                    "step": 1,
                    "index": 0,
                    "call": "call-question",
                    "input": {"text": "Continue?"},
                }),
            ),
        ])
        .await;
        question
    }

    async fn park_control(&self, run: Id) -> Id {
        let request = Id::new();
        self.record(vec![draft(
            EventKind::RunWaiting,
            Author::Bot(self.bot),
            Some(self.owner.id),
            json!({
                "run": run,
                "reason": "control_request",
                "text": "Sign in, then tell me.",
                "request": request,
            }),
        )])
        .await;
        request
    }

    async fn events(&self) -> Vec<Event> {
        self.space
            .plane
            .store
            .reader()
            .events_from(Seq::ZERO, 10_000)
            .await
            .unwrap()
            .events
    }

    async fn events_count(&self) -> usize {
        self.events().await.len()
    }

    async fn command_recorded(&self, command: Id) -> bool {
        self.space
            .plane
            .store
            .command(command)
            .await
            .unwrap()
            .is_some()
    }

    fn run_count(&self) -> usize {
        self.space.plane.state.read().unwrap().runs.len()
    }

    fn waits(&self) -> Vec<(Id, neha_record::state::waits::ActiveWait)> {
        let state = self.space.plane.state.read().unwrap();
        active_waits_for_chat(&*state, self.chat)
    }
}

/// Records a complete smalltalk turn: one User and one Bot Message, zero Run.
#[tokio::test]
async fn smalltalk_records_one_user_and_one_bot_message_without_a_run() {
    let fixture = Fixture::open().await;
    let outcome = record_small_talk(
        &fixture.space.context().member_env(),
        &fixture.owner,
        Id::new(),
        fixture.chat,
        "hello".to_owned(),
        Some("hi there".to_owned()),
    )
    .await
    .expect("smalltalk is recorded");

    assert!(outcome.queued.is_empty(), "smalltalk wakes no Bot queue");
    assert_eq!(outcome.events.len(), 2);
    assert!(
        outcome
            .events
            .iter()
            .all(|event| event.kind == EventKind::MessageAdded),
        "smalltalk records no Run event"
    );
    let user = &outcome.events[0];
    assert_eq!(user.author, Author::User(fixture.owner.id));
    assert_eq!(user.data["text"], json!("hello"));
    assert_eq!(user.data["run"], json!(null));
    assert_eq!(user.data["runs"], json!([]));
    assert_eq!(user.data["mentions"], json!([]));
    assert_eq!(user.data["all_bots"], json!(false));
    let bot = &outcome.events[1];
    assert_eq!(bot.author, Author::Bot(fixture.bot));
    assert_eq!(bot.acting, Some(fixture.owner.id));
    assert_eq!(bot.data["text"], json!("hi there"));
    assert_eq!(bot.data["run"], json!(null));
    assert_eq!(bot.data["file"], json!(null));
    assert_eq!(
        outcome.result["message"], user.data["message"],
        "the result names the User Message"
    );
    assert_eq!(
        outcome.result["bot_message"], bot.data["message"],
        "the result names the Bot Message"
    );
    assert_eq!(outcome.result["chat"], json!(fixture.chat));
    assert_eq!(outcome.result["sender"], json!(fixture.owner.id));
    assert_eq!(fixture.run_count(), 0, "smalltalk starts and queues no Run");
    assert_eq!(outcome.committed, Some(bot.seq));
}

/// An interrupted-only turn records its User words; a failed write records nothing.
#[tokio::test]
async fn smalltalk_without_a_completed_reply_records_only_the_user_and_a_refused_write_leaves_nothing()
 {
    let fixture = Fixture::open().await;
    let before = fixture.events_count().await;
    let outcome = record_small_talk(
        &fixture.space.context().member_env(),
        &fixture.owner,
        Id::new(),
        fixture.chat,
        "just thinking out loud".to_owned(),
        None,
    )
    .await
    .expect("the User words are recorded");
    assert_eq!(outcome.events.len(), 1);
    assert_eq!(outcome.events[0].author, Author::User(fixture.owner.id));
    assert_eq!(outcome.result["bot_message"], json!(null));
    assert_eq!(fixture.events_count().await, before + 1);
    assert_eq!(fixture.run_count(), 0);

    let after_user = fixture.events_count().await;
    let error = refused(
        record_small_talk(
            &fixture.space.context().member_env(),
            &fixture.owner,
            Id::new(),
            fixture.chat,
            "hello".to_owned(),
            Some("broken\0reply".to_owned()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        fixture.events_count().await,
        after_user,
        "a refused smalltalk writes neither half"
    );
    assert_eq!(fixture.run_count(), 0);
}

/// A repeated command id replays its outcome; changed texts conflict.
#[tokio::test]
async fn smalltalk_replays_a_repeated_command_and_conflicts_on_changed_texts() {
    let fixture = Fixture::open().await;
    let command = Id::new();
    let first = record_small_talk(
        &fixture.space.context().member_env(),
        &fixture.owner,
        command,
        fixture.chat,
        "hello".to_owned(),
        Some("hi there".to_owned()),
    )
    .await
    .expect("the first delivery records");
    let recorded = fixture.events_count().await;

    let replay = record_small_talk(
        &fixture.space.context().member_env(),
        &fixture.owner,
        command,
        fixture.chat,
        "hello".to_owned(),
        Some("hi there".to_owned()),
    )
    .await
    .expect("the retry replays");
    assert!(replay.events.is_empty(), "a replay writes no event");
    assert!(replay.queued.is_empty());
    assert_eq!(replay.result, first.result);
    assert_eq!(replay.committed, first.committed);
    assert_eq!(fixture.events_count().await, recorded);

    let same_again = record_small_talk(
        &fixture.space.context().member_env(),
        &fixture.owner,
        command,
        fixture.chat,
        "hello".to_owned(),
        Some("hi there".to_owned()),
    )
    .await
    .expect("repeating the same texts replays");
    assert!(same_again.events.is_empty());

    for (user, assistant) in [
        ("hello", Some("another reply")),
        ("goodbye", Some("hi there")),
        ("hello", None),
    ] {
        let error = refused(
            record_small_talk(
                &fixture.space.context().member_env(),
                &fixture.owner,
                command,
                fixture.chat,
                user.to_owned(),
                assistant.map(str::to_owned),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::IdempotencyConflict);
        assert_eq!(
            fixture.events_count().await,
            recorded,
            "a conflicting retry writes nothing"
        );
    }
}

/// Concurrent duplicate deliveries record exactly one User/Bot pair.
#[tokio::test]
async fn concurrent_smalltalk_duplicates_record_one_pair() {
    let fixture = Fixture::open().await;
    let context = fixture.space.context();
    let command = Id::new();
    let member = context.member_env();
    let (first, second) = tokio::join!(
        record_small_talk(
            &member,
            &fixture.owner,
            command,
            fixture.chat,
            "hello".to_owned(),
            Some("hi there".to_owned()),
        ),
        record_small_talk(
            &member,
            &fixture.owner,
            command,
            fixture.chat,
            "hello".to_owned(),
            Some("hi there".to_owned()),
        ),
    );
    assert!(first.is_ok(), "the first delivery records");
    assert!(second.is_ok(), "the duplicate replays");
    let messages = fixture
        .events()
        .await
        .into_iter()
        .filter(|event| event.kind == EventKind::MessageAdded)
        .count();
    assert_eq!(messages, 2, "one User and one Bot Message are recorded");
    assert_eq!(fixture.run_count(), 0);
}

/// Any wait, including a sole Question, keeps smalltalk from recording.
#[tokio::test]
async fn smalltalk_refuses_every_wait_kind_without_writing() {
    for kind in ["approval", "question", "credential", "control"] {
        let fixture = Fixture::open().await;
        let run = fixture.running_run().await;
        match kind {
            "approval" => {
                fixture.park_approval(run).await;
            }
            "question" => {
                fixture.park_question(run).await;
            }
            "credential" => {
                fixture.park_credential(run).await;
            }
            "control" => {
                fixture.park_control(run).await;
            }
            _ => unreachable!(),
        }
        let recorded = fixture.events_count().await;
        let command = Id::new();
        let error = refused(
            record_small_talk(
                &fixture.space.context().member_env(),
                &fixture.owner,
                command,
                fixture.chat,
                "hello".to_owned(),
                Some("hi there".to_owned()),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::Conflict, "{kind}");
        assert!(
            error.message().contains("waiting for an answer on screen"),
            "{kind}: {error}"
        );
        assert_eq!(
            fixture.events_count().await,
            recorded,
            "{kind}: a refused smalltalk writes nothing"
        );
        assert!(
            !fixture.command_recorded(command).await,
            "{kind}: a refused smalltalk records no command"
        );
        assert_eq!(fixture.waits().len(), 1, "{kind}: the wait stays open");
    }
}

/// A background Run's Question stays on its Card and does not refuse smalltalk.
#[tokio::test]
async fn smalltalk_records_beside_a_background_question_wait() {
    let fixture = Fixture::open().await;
    let run = fixture.running_run_with_origin("automation").await;
    let question = fixture.park_question(run).await;
    let recorded = fixture.events_count().await;
    let outcome = record_small_talk(
        &fixture.space.context().member_env(),
        &fixture.owner,
        Id::new(),
        fixture.chat,
        "hello".to_owned(),
        Some("hi there".to_owned()),
    )
    .await
    .expect("a background Question does not block smalltalk");
    assert_eq!(
        outcome.events.len(),
        2,
        "smalltalk records one User/Bot pair"
    );
    assert!(fixture.events_count().await > recorded);
    assert_eq!(
        fixture.waits().len(),
        1,
        "the background Question stays open"
    );
    let state = fixture.space.plane.state.read().unwrap();
    assert!(
        state
            .questions
            .get(&question)
            .is_some_and(|pending| pending.pending()),
        "smalltalk never answers the background Question"
    );
}

/// Approval, Credential, and Control waits refuse voice delegation with zero writes.
#[tokio::test]
async fn voice_delegation_is_refused_while_an_approval_credential_or_control_wait_is_pending() {
    for kind in ["approval", "credential", "control", "approval+question"] {
        let fixture = Fixture::open().await;
        let run = fixture.running_run().await;
        match kind {
            "approval" => {
                fixture.park_approval(run).await;
            }
            "credential" => {
                fixture.park_credential(run).await;
            }
            "control" => {
                fixture.park_control(run).await;
            }
            "approval+question" => {
                let second = fixture.running_run().await;
                fixture.park_question(second).await;
                fixture.park_approval(run).await;
            }
            _ => unreachable!(),
        }
        let recorded = fixture.events_count().await;
        let runs = fixture.run_count();
        let command = Id::new();
        let error = refused(
            message_send_voice(
                &fixture.space.context().send_env(),
                &fixture.owner,
                Id::new(),
                command,
                delegate_args(fixture.chat, "delegate this"),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::Conflict, "{kind}");
        assert!(is_voice_delegation_blocked(&error), "{kind}: {error}");
        assert_eq!(
            fixture.events_count().await,
            recorded,
            "{kind}: voice delegation writes nothing"
        );
        assert!(
            !fixture.command_recorded(command).await,
            "{kind}: voice delegation records no command"
        );
        assert_eq!(
            fixture.run_count(),
            runs,
            "{kind}: voice delegation creates no Run"
        );
    }
}

/// A plain voice delegation records one Message and one Steer Run, and replays once.
#[tokio::test]
async fn voice_delegation_records_one_message_and_run_and_replays_without_rewaking() {
    let fixture = Fixture::open().await;
    let command = Id::new();
    let first = message_send_voice(
        &fixture.space.context().send_env(),
        &fixture.owner,
        Id::new(),
        command,
        delegate_args(fixture.chat, "delegate this"),
    )
    .await
    .expect("the delegation is recorded");
    assert_eq!(first.queued, vec![fixture.bot]);
    assert_eq!(
        first
            .events
            .iter()
            .filter(|event| event.kind == EventKind::MessageAdded)
            .count(),
        1
    );
    assert_eq!(
        first
            .events
            .iter()
            .filter(|event| event.kind == EventKind::RunQueued)
            .count(),
        1
    );
    assert_eq!(fixture.run_count(), 1);
    let recorded = fixture.events_count().await;

    let replay = message_send_voice(
        &fixture.space.context().send_env(),
        &fixture.owner,
        Id::new(),
        command,
        delegate_args(fixture.chat, "delegate this"),
    )
    .await
    .expect("the retry replays");
    assert!(replay.events.is_empty(), "a replay writes no event");
    assert!(
        replay.queued.is_empty(),
        "a replay wakes no Bot queue again"
    );
    assert_eq!(replay.result, first.result);
    assert_eq!(fixture.events_count().await, recorded);
    assert_eq!(fixture.run_count(), 1);

    let conflict = refused(
        message_send_voice(
            &fixture.space.context().send_env(),
            &fixture.owner,
            Id::new(),
            command,
            delegate_args(fixture.chat, "delegate something else"),
        )
        .await,
    );
    assert_eq!(conflict.code(), ErrorCode::IdempotencyConflict);
    assert_eq!(fixture.events_count().await, recorded);
    assert_eq!(fixture.run_count(), 1);
}

/// A sole Question is answered through the ordinary send path, not blocked by the guard.
#[tokio::test]
async fn voice_delegation_allows_a_sole_question_wait() {
    let fixture = Fixture::open().await;
    let run = fixture.running_run().await;
    let question = fixture.park_question(run).await;
    let recorded = fixture.events_count().await;
    let outcome = message_send_voice(
        &fixture.space.context().send_env(),
        &fixture.owner,
        Id::new(),
        Id::new(),
        delegate_args(fixture.chat, "yes"),
    )
    .await
    .expect("a sole Question does not block voice delegation");
    assert!(
        outcome
            .events
            .iter()
            .any(|event| event.kind == EventKind::QuestionDecided
                && event.data["question"] == json!(question)),
        "the ordinary send answers the pending Question"
    );
    assert!(fixture.events_count().await > recorded);
    assert!(fixture.waits().is_empty(), "the Question wait is settled");
    let state = fixture.space.plane.state.read().unwrap();
    assert_eq!(state.runs[&run].status, RunStatus::Running);
}

/// A wait recorded while the send waits for the Bot gate blocks it atomically.
#[tokio::test]
async fn voice_delegation_guard_reads_waits_under_the_bot_gate() {
    let fixture = Fixture::open().await;
    let run = fixture.running_run().await;
    let context = fixture.space.context();
    let command = Id::new();
    let args = delegate_args(fixture.chat, "delegate this");
    let gate = fixture.space.plane.runs.gate(fixture.bot).await;
    let recorded = fixture.events_count().await;
    let held = tokio::time::timeout(
        Duration::from_millis(100),
        message_send_voice(
            &context.send_env(),
            &fixture.owner,
            Id::new(),
            command,
            args.clone(),
        ),
    )
    .await;
    assert!(
        held.is_err(),
        "a voice delegation cannot pass the Bot gate another writer holds"
    );
    assert_eq!(
        fixture.events_count().await,
        recorded,
        "a delegation waiting for the gate writes nothing"
    );
    // The wait writer holds the same gate: record the Approval while it is
    // held, then release the gate to the waiting delegation.
    fixture.park_approval(run).await;
    drop(gate);

    let error = refused(
        message_send_voice(
            &context.send_env(),
            &fixture.owner,
            Id::new(),
            command,
            args,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert!(is_voice_delegation_blocked(&error));
    assert!(
        !fixture.command_recorded(command).await,
        "the blocked delegation records no command"
    );
    assert_eq!(fixture.run_count(), 1, "no second Run is created");
}

/// Voice records smalltalk and delegations only in a 1:1 Chat.
#[tokio::test]
async fn voice_helpers_write_only_in_a_one_to_one_chat() {
    let fixture = Fixture::open().await;
    let group = fixture.group().await;
    let recorded = fixture.events_count().await;

    let error = refused(
        record_small_talk(
            &fixture.space.context().member_env(),
            &fixture.owner,
            Id::new(),
            group,
            "hello".to_owned(),
            Some("hi there".to_owned()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    let error = refused(
        message_send_voice(
            &fixture.space.context().send_env(),
            &fixture.owner,
            Id::new(),
            Id::new(),
            delegate_args(group, "delegate this"),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        fixture.events_count().await,
        recorded,
        "a Group receives neither smalltalk nor a voice delegation"
    );
}
