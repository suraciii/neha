//! A Message's external channel attribution is decided by the Session, not by
//! Wire input, and only written once the PostgreSQL reader floor allows it.

use super::super::*;
use super::test_support::*;
use crate::home::Home;
use crate::identity::Session;
use neha::record::{Event, EventKind, MessageSourceChannel};
use neha::surface::MessageSend;

fn session_with_channel(channel: Option<MessageSourceChannel>) -> Session {
    Session {
        id: Id::new(),
        kind: "channel".to_owned(),
        name: "WeChat".to_owned(),
        created_at: 0,
        last_seen: 0,
        credential_source: None,
        channel_kind: channel,
    }
}

fn send(chat: Id) -> CommandCall {
    CommandCall::MessageSend(MessageSend {
        chat,
        text: "from the phone".to_owned(),
        file: None,
        files: Vec::new(),
        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
        locale: None,
    })
}

/// The MessageAdded events a send or answer just committed.
fn added(events: &[Event], author: Id) -> Vec<&Event> {
    events
        .iter()
        .filter(|event| {
            event.kind == EventKind::MessageAdded && event.author == Author::User(author)
        })
        .collect()
}

fn channel_of(event: &Event) -> Option<MessageSourceChannel> {
    serde_json::from_value(event.data.get("source_channel")?.clone()).ok()
}

#[tokio::test]
async fn a_channel_session_attributes_its_message_and_a_client_session_does_not() {
    let space = TestSpace::open().await;
    let owner = account(true);
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "channel-origin",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner.id),
                    json!({"chat": chat, "owner": owner.id, "bot": bot}),
                ),
            ],
            json!({}),
        )
        .await;

    // A WeChat Session writes version 6 with the channel named.
    let outcome = execute(
        &space.context(),
        &owner,
        &session_with_channel(Some(MessageSourceChannel::Weixin)),
        Id::new(),
        send(chat),
    )
    .await
    .expect("the channel Message is accepted");
    let messages = added(&outcome.events, owner.id);
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].version, 6,
        "a channel Message is written under version 6"
    );
    assert_eq!(channel_of(messages[0]), Some(MessageSourceChannel::Weixin));

    // A Telegram Session names Telegram.
    let outcome = execute(
        &space.context(),
        &owner,
        &session_with_channel(Some(MessageSourceChannel::Telegram)),
        Id::new(),
        send(chat),
    )
    .await
    .expect("the Telegram Message is accepted");
    assert_eq!(
        channel_of(added(&outcome.events, owner.id)[0]),
        Some(MessageSourceChannel::Telegram)
    );

    // A browser, desktop, CLI, or voice Session writes the older shape and no
    // attribution at all.
    let outcome = execute(
        &space.context(),
        &owner,
        &session_with_channel(None),
        Id::new(),
        send(chat),
    )
    .await
    .expect("the native Message is accepted");
    let native = added(&outcome.events, owner.id);
    assert_eq!(native.len(), 1);
    assert!(
        native[0].data.get("source_channel").is_none(),
        "a native Message carries no channel key"
    );
    assert!(
        native[0].version < 6,
        "a native Message keeps the older version"
    );
}

/// Records one Bot Question that parks a Run, and returns the Question id.
async fn pending_question(space: &TestSpace, owner: Id, bot: Id, chat: Id) -> Id {
    let question = Id::new();
    let card = Id::new();
    let run = Id::new();
    space
        .record(
            Id::new(),
            "channel-answer",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": card,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": card,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": card,
                        "chat": chat,
                        "text": "Which folder?",
                        "run": run,
                        "card": {
                            "kind": "question",
                            "question": question,
                            "input": {"text": "Which folder?"},
                        },
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::QuestionRequested,
                    Author::Bot(bot),
                    json!({
                        "question": question,
                        "message": card,
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "acting": owner,
                        "step": 1,
                        "index": 0,
                        "call": "ask",
                        "input": {"text": "Which folder?"},
                        "expires_at": null,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    question
}

fn answer(question: Id) -> CommandCall {
    CommandCall::QuestionDecide {
        question,
        decision: neha::record::QuestionAnswer::Answered {
            text: "the reports folder".to_owned(),
            option: None,
            options: None,
            answers: None,
        },
    }
}

#[tokio::test]
async fn a_channel_answer_carries_the_attribution_and_a_native_answer_does_not() {
    let space = TestSpace::open().await;
    let owner = account(true);
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "channel-answer-seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner.id),
                    json!({"chat": chat, "owner": owner.id, "bot": bot}),
                ),
            ],
            json!({}),
        )
        .await;

    let channel_question = pending_question(&space, owner.id, bot, chat).await;
    let outcome = execute(
        &space.context(),
        &owner,
        &session_with_channel(Some(MessageSourceChannel::Weixin)),
        Id::new(),
        answer(channel_question),
    )
    .await
    .expect("the channel answer is accepted");
    let messages = added(&outcome.events, owner.id);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].version, 6);
    assert_eq!(channel_of(messages[0]), Some(MessageSourceChannel::Weixin));

    // The same answer from a native client carries no attribution.
    let native_question = pending_question(&space, owner.id, bot, chat).await;
    let outcome = execute(
        &space.context(),
        &owner,
        &session_with_channel(None),
        Id::new(),
        answer(native_question),
    )
    .await
    .expect("the native answer is accepted");
    let native = added(&outcome.events, owner.id);
    assert_eq!(native.len(), 1);
    assert!(native[0].data.get("source_channel").is_none());
    assert!(native[0].version < 6);
}

/// A PostgreSQL Space whose reader floor is still one behind the schema keeps
/// the attribution out of the event so an N-1 Pod never decodes a field it
/// refuses.
#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres_channel_attribution_waits_for_the_reader_floor() {
    let Some(url) = crate::test_support::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = crate::test_support::postgres::test_pool(&url)
        .await
        .unwrap();
    let admin = crate::test_support::postgres::test_admin_pool(&url, &schema)
        .await
        .unwrap();
    let control = crate::test_support::postgres::control_pool_from(&pool)
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let space_id = Id::new();
    let server = crate::test_support::server::open_postgres_with_clock(
        home,
        (*pool).clone(),
        control,
        space_id,
        Arc::new(neha_record::clock::ManualClock::default()),
    )
    .await
    .unwrap();
    let owner = server
        .identity
        .create_delegated_account("neha-host", "test:owner", "Owner", neha::role::Role::Owner)
        .await
        .unwrap();
    let owner_account = Account {
        id: owner.id,
        display_name: "Owner".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    crate::test_support::server::append_for_test(
        &server,
        AppendRequest::new(
            Id::new(),
            "channel-origin-pg",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Owner", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner.id),
                    json!({"chat": chat, "owner": owner.id, "bot": bot}),
                ),
            ],
        ),
    )
    .await
    .unwrap();

    // The rollout has expanded but not contracted: the reader floor is 71.
    sqlx::query("UPDATE neha_schema SET min_reader_version = 71")
        .execute(&admin)
        .await
        .unwrap();
    let context = server.command_context();
    let outcome = execute(
        &context,
        &owner_account,
        &session_with_channel(Some(MessageSourceChannel::Weixin)),
        Id::new(),
        send(chat),
    )
    .await
    .expect("the channel Message is accepted");
    let messages = added(&outcome.events, owner.id);
    assert_eq!(messages.len(), 1);
    assert!(
        messages[0].data.get("source_channel").is_none(),
        "the attribution waits for the reader floor"
    );
    assert!(
        messages[0].version < 6,
        "an event without the attribution keeps the older version"
    );

    // Once the floor reaches the schema that added the column, the same
    // Session writes it.
    sqlx::query("UPDATE neha_schema SET min_reader_version = 72")
        .execute(&admin)
        .await
        .unwrap();
    let outcome = execute(
        &context,
        &owner_account,
        &session_with_channel(Some(MessageSourceChannel::Weixin)),
        Id::new(),
        send(chat),
    )
    .await
    .expect("the attributed Message is accepted");
    let messages = added(&outcome.events, owner.id);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].version, 6);
    assert_eq!(channel_of(messages[0]), Some(MessageSourceChannel::Weixin));

    drop(context);
    drop(server);
    admin.close().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&url, &schema)
        .await
        .unwrap();
}

/// A Bot standing aside for a screen takeover, as the Run records it.
async fn pending_control_request(space: &TestSpace, owner: Id, bot: Id, chat: Id) -> (Id, Id) {
    let request = Id::new();
    let run = Id::new();
    let card = Id::new();
    space
        .record(
            Id::new(),
            "channel-takeover",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": card,
                        "settles_command": false,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": card,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunWaiting,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "reason": "control_request",
                        "text": "Please sign in.",
                        "request": request,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    (run, request)
}

#[tokio::test]
async fn a_channel_takeover_answer_carries_the_attribution_and_a_native_answer_does_not() {
    let space = TestSpace::open().await;
    let owner = account(true);
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    space
        .record(
            Id::new(),
            "channel-takeover-seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(owner.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner.id),
                    json!({
                        "computer": computer,
                        "owner": owner.id,
                        "kind": "hosted",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner.id),
                    json!({
                        "bot": bot,
                        "owner": owner.id,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner.id),
                    json!({"chat": chat, "owner": owner.id, "bot": bot}),
                ),
            ],
            json!({}),
        )
        .await;

    let (run, request) = pending_control_request(&space, owner.id, bot, chat).await;
    let outcome = execute(
        &space.context(),
        &owner,
        &session_with_channel(Some(MessageSourceChannel::Telegram)),
        Id::new(),
        CommandCall::ControlDecide {
            run,
            request,
            take_control: false,
        },
    )
    .await
    .expect("the channel decline is accepted");
    let messages = added(&outcome.events, owner.id);
    assert_eq!(messages.len(), 1, "Not now writes the User's sentence");
    assert_eq!(messages[0].version, 6);
    assert_eq!(
        channel_of(messages[0]),
        Some(MessageSourceChannel::Telegram)
    );

    let (run, request) = pending_control_request(&space, owner.id, bot, chat).await;
    let outcome = execute(
        &space.context(),
        &owner,
        &session_with_channel(None),
        Id::new(),
        CommandCall::ControlDecide {
            run,
            request,
            take_control: false,
        },
    )
    .await
    .expect("the native decline is accepted");
    let native = added(&outcome.events, owner.id);
    assert_eq!(native.len(), 1);
    assert!(native[0].data.get("source_channel").is_none());
    assert!(native[0].version < 6);
}
