use neha::id::Id;
use neha::memory::MemoryKind;
use neha::record::{
    ActionStatus, Author, BotAccess, ComputerSharing, Event, EventKind, GroupBotSubscription,
    GroupRole, KIND_VERSION, McpScope, McpTransport, PageAccess, RunWaitReason, TakeoverAnswer,
};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::vault::{VaultBots, VaultKind};

use super::{
    AFTER_CONTROL_NOTE, AccessView, BOT_TOKEN_TTL, BotToken, ChatStatus, ChatView,
    FULL_ACCESS_CONSENT_VERSION, PlanProgress, RunStatus, State, TAKEOVER_DECLINED_NOTE,
};
use crate::store::Projection as _;

mod legacy_computers;

mod approvals;
mod compaction;

mod bots;
mod memory;

mod vault;

mod runs;

fn event(kind: EventKind, author: Author, data: serde_json::Value, seq: i64) -> Event {
    let acting = match author {
        Author::Bot(_) => Some(Id::new()),
        Author::User(_) => None,
    };
    Event {
        seq: Seq::from_i64(seq).unwrap(),
        kind,
        version: KIND_VERSION,
        at: Timestamp::from_microseconds(0).unwrap(),
        author,
        acting,
        command: Some(Id::new()),
        data,
    }
}

fn acted_event(
    kind: EventKind,
    author: Author,
    acting: Id,
    data: serde_json::Value,
    seq: i64,
) -> Event {
    Event {
        seq: Seq::from_i64(seq).unwrap(),
        kind,
        version: KIND_VERSION,
        at: Timestamp::from_microseconds(0).unwrap(),
        author,
        acting: Some(acting),
        command: Some(Id::new()),
        data,
    }
}

fn chat_created(chat: Id, owner: Id, bot: Id) -> serde_json::Value {
    serde_json::json!({"chat": chat, "owner": owner, "bot": bot})
}

fn a_user(state: &mut State, id: Id, seq: i64) {
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(id),
            serde_json::json!({"display_name": id.to_string(), "is_admin": false}),
            seq,
        ))
        .unwrap();
}

/// Adds a Computer and a Bot its owner may use, and returns the Bot.
fn a_bot(state: &mut State, owner: Id, seq: i64) -> Id {
    let computer = Id::new();
    let bot = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            seq,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": Id::new(),
            }),
            seq + 1,
        ))
        .unwrap();
    bot
}

#[test]
fn a_quiet_watcher_run_never_enters_chat_state_or_failure_count() {
    let mut state = State::default();
    let owner = Id::new();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            chat_created(chat, owner, bot),
            3,
        ))
        .unwrap();
    let work = Id::new();
    state
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": owner,
                "name": "watch",
                "trigger": {"kind": "watch", "command": "true", "every_seconds": 300},
                "prompt": "explain a change",
                "time_zone": "UTC"
            }),
            4,
        ))
        .unwrap();
    let run = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
                "settles_command": false,
                "origin": "standing_work",
                "standing_work": work,
                "quiet": true,
                "standing_scheduled_at": "1970-01-01T00:05:00Z"
            }),
            5,
        ))
        .unwrap();
    let duplicate = acted_event(
        EventKind::RunQueued,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
            "settles_command": false,
            "origin": "standing_work",
            "standing_work": work,
            "quiet": true,
            "standing_scheduled_at": "1970-01-01T00:05:00Z"
        }),
        6,
    );
    assert!(state.apply(&duplicate).is_err());
    assert_eq!(state.chats[&chat].status, ChatStatus::Idle);
    assert_eq!(state.chats[&chat].active_run, None);
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new()
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "failed", "error": "check failed"}),
            7,
        ))
        .unwrap();
    assert_eq!(state.chats[&chat].status, ChatStatus::Idle);
    assert_eq!(state.standing_work[&work].failures, 0);
    assert!(!state.standing_firings.contains_key(&work));
}

#[test]
fn a_run_token_lapses_only_after_an_hour_of_silence() {
    let mut state = State::default();
    let binding = BotToken {
        bot: Id::new(),
        chat: Id::new(),
        run: Id::new(),
        acting: Id::new(),
        expires: std::time::Instant::now() + std::time::Duration::from_secs(120),
    };
    let token = state.issue_bot_token(binding.clone());

    // A use keeps the token: the deadline moves an hour past it, so a
    // shell that reaches the Space at intervals under an hour never holds
    // a dead one. The bound is sampled around the call, so a descheduled
    // test still asserts the same deadline.
    let before = state.bot_tokens[&token].expires;
    let earliest = std::time::Instant::now();
    let used = state.bot_token(&token).expect("the token is valid");
    let latest = std::time::Instant::now();
    assert_eq!(
        (used.bot, used.chat, used.run, used.acting),
        (binding.bot, binding.chat, binding.run, binding.acting),
        "the use answers the binding the run was issued"
    );
    let after = state.bot_tokens[&token].expires;
    assert!(after > before, "a token in use is extended");
    assert_eq!(used.expires, after, "the answer carries the new deadline");
    assert!(
        earliest + BOT_TOKEN_TTL <= after && after <= latest + BOT_TOKEN_TTL,
        "the deadline is an hour past the use"
    );

    // A token nobody used for an hour is gone, binding and all.
    state.bot_tokens.get_mut(&token).unwrap().expires = std::time::Instant::now();
    assert!(state.bot_token(&token).is_none());
    assert!(!state.bot_tokens.contains_key(&token));
    assert!(state.bot_token("unknown").is_none());
}

#[test]
fn a_token_is_never_issued_for_an_ended_run() {
    let owner = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();
    let run = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            4,
        ))
        .unwrap();
    let binding = || BotToken {
        bot,
        chat,
        run,
        acting: owner,
        expires: std::time::Instant::now() + BOT_TOKEN_TTL,
    };

    // A run that is still queued receives one.
    let token = state.issue_run_token(binding()).expect("a queued run");
    assert!(state.bot_tokens.contains_key(&token));

    // A run the User stopped receives none, and no entry outlives it.
    state
        .apply(&event(
            EventKind::RunFinished,
            Author::Bot(bot),
            serde_json::json!({"run": run, "status": "cancelled"}),
            5,
        ))
        .unwrap();
    assert!(state.issue_run_token(binding()).is_none());
    assert!(
        state.bot_tokens.is_empty(),
        "a stopped run leaves no credential behind"
    );
}

#[test]
fn only_a_live_run_receives_a_token() {
    let owner = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();
    let run = Id::new();
    let queued = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": Id::new(),
    });
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            queued.clone(),
            4,
        ))
        .unwrap();
    // A run that has not started can still act: its environment is minted
    // as it starts.
    assert!(state.run_accepts_actions(run), "queued");
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            queued,
            5,
        ))
        .unwrap();
    assert!(state.run_accepts_actions(run), "running");

    // A start that crosses a stop mints nothing: the run has ended.
    state
        .apply(&event(
            EventKind::RunFinished,
            Author::Bot(bot),
            serde_json::json!({"run": run, "status": "cancelled"}),
            6,
        ))
        .unwrap();
    assert!(!state.run_accepts_actions(run), "cancelled");
    assert!(!state.run_accepts_actions(Id::new()), "a record lost it");
}

#[test]
fn a_group_grants_users_and_bots_independently() {
    let owner = Id::new();
    let member = Id::new();
    let outsider = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, member, 2);
    a_user(&mut state, outsider, 3);
    let bot = a_bot(&mut state, owner, 4);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            7,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "user", "id": member},
                "added_by": owner,
            }),
            8,
        ))
        .unwrap();
    assert!(state.reads_group(group, member).is_some());
    assert!(state.reads_group(group, outsider).is_none());
    assert_eq!(
        state.group_role(group, member),
        Some(GroupRole::Post),
        "a legacy member event grants Read and Post"
    );
    state
        .apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
            9,
        ))
        .unwrap();
    assert_eq!(state.bot_role(group, bot), Some(GroupRole::Post));
    assert!(
        state.can_act_in_conversation(group, bot, member),
        "a Group writer may address a Group Bot without global Bot Access"
    );
    state
        .apply(&event(
            EventKind::GroupMemberRemoved,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "user", "id": member},
                "removed_by": owner,
            }),
            10,
        ))
        .unwrap();
    assert!(state.reads_group(group, member).is_none());
    assert!(!state.group_public(group));
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "everyone"},
                "role": "read",
            }),
            11,
        ))
        .unwrap();
    assert!(state.group_public(group));
    assert!(state.reads_group(group, outsider).is_some());
    assert_eq!(state.group_role(group, outsider), Some(GroupRole::Read));
    assert!(
        !state
            .group_role(group, outsider)
            .unwrap()
            .includes(GroupRole::Post)
    );
}

#[test]
fn an_old_all_response_mode_replays_as_mentions() {
    let owner = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({"bot": bot, "response_mode": "all"}),
            4,
        ))
        .unwrap();
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            5,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupMemberAdded,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "member": {"kind": "bot", "id": bot},
                "added_by": owner,
            }),
            6,
        ))
        .unwrap();
    assert_eq!(
        state.bot_subscription(group, bot),
        Some(GroupBotSubscription::Mentions),
        "an old global all mode does not become a new_threads subscription"
    );
}

#[test]
fn revoking_a_user_grant_keeps_work_when_everyone_still_posts() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, member, 2);
    let bot = a_bot(&mut state, owner, 3);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            5,
        ))
        .unwrap();
    for (seq, principal) in [
        (6, serde_json::json!({"kind": "user", "id": member})),
        (7, serde_json::json!({"kind": "bot", "id": bot})),
        (8, serde_json::json!({"kind": "everyone"})),
    ] {
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::json!({"group": group, "principal": principal, "role": "post"}),
                seq,
            ))
            .unwrap();
    }
    let work = Id::new();
    state
        .apply(&acted_event(
            EventKind::StandingWorkAdded,
            Author::Bot(bot),
            member,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": group,
                "creator": member,
                "name": "daily",
                "trigger": {"kind": "schedule", "daily": {"time": "09:30"}},
                "prompt": "write the daily note",
                "time_zone": "UTC",
            }),
            9,
        ))
        .unwrap();
    assert!(state.standing_work[&work].next_due.is_some());
    state
        .apply(&event(
            EventKind::GroupGrantRevoked,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "user", "id": member},
            }),
            10,
        ))
        .unwrap();
    assert!(
        !state.standing_work[&work].paused,
        "Everyone Post keeps the creator's effective Post"
    );
    assert!(state.standing_work[&work].next_due.is_some());
}

fn file_added(file: Id, chat: Id) -> serde_json::Value {
    serde_json::json!({
        "file": file,
        "chat": chat,
        "name": "report.csv",
        "media_type": "text/csv",
        "size": 7,
        "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    })
}

fn message_added(chat: Id, text: &str, file: Option<Id>) -> serde_json::Value {
    serde_json::json!({"message": Id::new(), "chat": chat, "text": text, "file": file})
}

#[test]
fn a_file_belongs_to_an_existing_chat() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (chat, file) = (Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, Id::new(), chat, Id::new());
    state
        .apply(&event(
            EventKind::FileAdded,
            user,
            file_added(file, chat),
            4,
        ))
        .unwrap();

    let files = state.files_of(chat, None);
    assert_eq!(files.len(), 1);
    assert_eq!(
        (files[0].id, files[0].author, files[0].acting),
        (file, user, None)
    );
    assert_eq!(state.file_of(chat, file).unwrap().name, "report.csv");
    assert_eq!(state.owned_file(file, owner).unwrap().id, file);
    assert!(state.owned_file(file, Id::new()).is_none());

    let orphan = event(
        EventKind::FileAdded,
        user,
        file_added(Id::new(), Id::new()),
        5,
    );
    assert!(state.apply(&orphan).is_err());
    assert_eq!(state.files_of(chat, None).len(), 1);
}

#[test]
fn a_message_file_belongs_to_the_message_chat() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (first, second) = (Id::new(), Id::new());
    let file = Id::new();
    let mut state = State::default();
    let first_bot = a_bot(&mut state, owner, 10);
    let second_bot = a_bot(&mut state, owner, 20);
    for (seq, chat, bot) in [(1, first, first_bot), (2, second, second_bot)] {
        state
            .apply(&event(
                EventKind::ChatCreated,
                user,
                chat_created(chat, owner, bot),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::FileAdded,
            user,
            file_added(file, first),
            3,
        ))
        .unwrap();

    let carried = |chat, file| {
        event(
            EventKind::MessageAdded,
            user,
            message_added(chat, "", Some(file)),
            4,
        )
    };
    assert!(state.apply(&carried(second, file)).is_err());
    assert!(state.apply(&carried(first, Id::new())).is_err());
    state.apply(&carried(first, file)).unwrap();

    assert_eq!(state.messages_of(first, None)[0].file, Some(file));
}

#[test]
fn a_card_file_belongs_to_the_message_chat() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (first, second) = (Id::new(), Id::new());
    let file = Id::new();
    let mut state = State::default();
    let first_bot = a_bot(&mut state, owner, 10);
    let second_bot = a_bot(&mut state, owner, 20);
    for (seq, chat, bot) in [(1, first, first_bot), (2, second, second_bot)] {
        state
            .apply(&event(
                EventKind::ChatCreated,
                user,
                chat_created(chat, owner, bot),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::FileAdded,
            user,
            file_added(file, first),
            3,
        ))
        .unwrap();
    let carded = |seq, chat, card: serde_json::Value| {
        event(
            EventKind::MessageAdded,
            user,
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": "",
                "card": card,
            }),
            seq,
        )
    };
    let app = |file: Id| serde_json::json!({"kind": "app", "file": file});

    // The File a Card shows belongs to the Chat the Message is in.
    assert!(state.apply(&carded(4, second, app(file))).is_err());
    assert!(state.apply(&carded(4, first, app(Id::new()))).is_err());
    // A kind this build does not know replays with its fields as they
    // were: the projection renders nothing for it, and a client shows a
    // placeholder.
    let future = serde_json::json!({
        "kind": "future",
        "file": file,
        "input": {"query": "hi"},
        "result": [1, 2],
        "csp": "default-src 'none'",
    });
    state.apply(&carded(4, first, future)).unwrap();
    state.apply(&carded(5, first, app(file))).unwrap();

    let messages = state.messages_of(first, None);
    assert_eq!(messages.len(), 2);
    let future = messages[0].card.as_ref().unwrap();
    assert_eq!(future.kind, "future");
    assert_eq!(future.file, Some(file));
    assert_eq!(future.input, Some(serde_json::json!({"query": "hi"})));
    assert_eq!(future.result, Some(serde_json::json!([1, 2])));
    assert_eq!(future.csp.as_deref(), Some("default-src 'none'"));
    assert_eq!(messages[1].card.as_ref().unwrap().kind, "app");
    assert_eq!(messages[1].card.as_ref().unwrap().file, Some(file));
}

#[test]
fn a_file_message_names_the_file_for_the_model() {
    let owner = Id::new();
    let user = Author::User(owner);
    let (chat, file, other) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    let bot = a_bot(&mut state, owner, 10);
    state
        .apply(&event(
            EventKind::ChatCreated,
            user,
            chat_created(chat, owner, bot),
            1,
        ))
        .unwrap();
    for (seq, file) in [(2, file), (3, other)] {
        state
            .apply(&event(
                EventKind::FileAdded,
                user,
                file_added(file, chat),
                seq,
            ))
            .unwrap();
    }
    for (seq, (text, file)) in [
        (4, ("see attached", Some(file))),
        (5, ("", Some(other))),
        (6, ("plain", None)),
    ] {
        state
            .apply(&event(
                EventKind::MessageAdded,
                user,
                message_added(chat, text, file),
                seq,
            ))
            .unwrap();
    }

    let named = format!("[File id={file} name=\"report.csv\" type=text/csv size=7]");
    assert_eq!(
        state.history(chat),
        vec![
            (user, format!("see attached\n\n{named}")),
            (
                user,
                format!("[File id={other} name=\"report.csv\" type=text/csv size=7]")
            ),
            (user, "plain".to_owned()),
        ]
    );
}

#[test]
fn a_card_only_message_is_no_model_turn() {
    let owner = Id::new();
    let user = Author::User(owner);
    let chat = Id::new();
    let mut state = State::default();
    let bot_id = a_bot(&mut state, owner, 10);
    let bot = Author::Bot(bot_id);
    state
        .apply(&event(
            EventKind::ChatCreated,
            user,
            chat_created(chat, owner, bot_id),
            1,
        ))
        .unwrap();
    let carded = |seq, text: &str| {
        event(
            EventKind::MessageAdded,
            bot,
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": text,
                "card": {"kind": "future"},
            }),
            seq,
        )
    };
    // The Bot's Card Message is presentation: it would be an empty turn.
    state.apply(&carded(2, "")).unwrap();
    // A Message with text beside its Card is a turn like any other.
    state.apply(&carded(3, "here it is")).unwrap();

    assert_eq!(
        state.history(chat),
        vec![(bot, "here it is".to_owned())],
        "a Card-only Message is no turn the Model reads"
    );
    assert_eq!(
        state.history_between(chat, Seq::ZERO, Seq::from_i64(2).unwrap()),
        Vec::new(),
        "a resumed run's history leaves the Card-only Message out too"
    );
}

#[test]
fn a_started_action_is_unknown_until_it_finishes() {
    let bot = Author::Bot(Id::new());
    let run = Id::new();
    let action = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::RunStarted,
            bot,
            serde_json::json!({
                "run": run,
                "chat": Id::new(),
                "bot": Id::new(),
                "command": Id::new(),
                "message": Id::new(),
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::RunStep,
            bot,
            serde_json::json!({"run": run, "step": 1, "tool_calls": 1}),
            2,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ActionStarted,
            bot,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "shell",
                "arguments": {"command": "true"},
            }),
            3,
        ))
        .unwrap();

    let view = state.runs.get(&run).unwrap();
    assert_eq!(view.steps.len(), 1);
    assert_eq!(view.actions.len(), 1);
    assert_eq!(view.actions[0].status, ActionStatus::Unknown);

    state
        .apply(&event(
            EventKind::ActionFinished,
            bot,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "shell",
                "status": "succeeded",
                "output": "ok",
            }),
            4,
        ))
        .unwrap();

    let view = state.runs.get(&run).unwrap();
    assert_eq!(view.actions[0].status, ActionStatus::Succeeded);
    assert_eq!(view.actions[0].output, "ok");
}

fn compaction(chat: Id, bot: Id, up_to_seq: i64, summary: &str) -> serde_json::Value {
    serde_json::json!({
        "chat": chat,
        "bot": bot,
        "up_to_seq": Seq::from_i64(up_to_seq).unwrap(),
        "summary": summary,
    })
}

/// Builds a Bot and its Chat so a run has a place to be queued.
fn bot_chat(state: &mut State, owner: Id, bot: Id, chat: Id, computer: Id) {
    let user = Author::User(owner);
    state
        .apply(&event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            user,
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            user,
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();
}

#[test]
fn a_page_projects_versions_and_its_own_access() {
    let owner = Id::new();
    let member = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let computer = Id::new();
    let page = Id::new();
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let mut state = State::default();
    for (id, name, is_admin, seq) in [(owner, "Ada", true, 0), (member, "Eve", false, 1)] {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": name, "is_admin": is_admin}),
                seq,
            ))
            .unwrap();
    }
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&acted_event(
            EventKind::PageCreated,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": chat,
                "title": "Q3 report",
            }),
            10,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::PageSaved,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "version": 1,
                "media_type": "text/html",
                "size": 5,
                "sha256": digest,
            }),
            11,
        ))
        .unwrap();

    let view = state.reads_page(page, owner).expect("the owner reads");
    assert_eq!(view.title, "Q3 report");
    assert_eq!(view.current_version, 1);
    assert_eq!(view.access, PageAccess::OwnerOnly);
    assert!(state.reads_page(page, member).is_none());

    state
        .apply(&event(
            EventKind::PageAccessChanged,
            Author::User(owner),
            serde_json::json!({
                "page": page,
                "previous": {"kind": "owner_only"},
                "access": {"kind": "people", "users": [member]},
            }),
            12,
        ))
        .unwrap();
    assert!(state.reads_page(page, member).is_some());

    state
        .apply(&acted_event(
            EventKind::PageSaved,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "version": 2,
                "media_type": "text/html",
                "size": 6,
                "sha256": digest,
            }),
            13,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::PageRenamed,
            Author::User(owner),
            serde_json::json!({"page": page, "title": "Q3 results"}),
            14,
        ))
        .unwrap();
    let view = state.reads_page(page, member).expect("the member reads");
    assert_eq!(view.current_version, 2);
    assert_eq!(view.title, "Q3 results");

    state
        .apply(&event(
            EventKind::PageDeleted,
            Author::User(owner),
            serde_json::json!({
                "page": page,
                "access": {"kind": "people", "users": [member]},
            }),
            15,
        ))
        .unwrap();
    assert!(state.page(page).is_none());
}

#[test]
fn a_group_page_reads_to_its_group_members() {
    let owner = Id::new();
    let member = Id::new();
    let outsider = Id::new();
    let mut state = State::default();
    for (id, seq) in [(owner, 1), (member, 2), (outsider, 3)] {
        a_user(&mut state, id, seq);
    }
    let bot = a_bot(&mut state, owner, 4);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            6,
        ))
        .unwrap();
    for (seq, principal, role) in [
        (7, serde_json::json!({"kind": "user", "id": member}), "read"),
        (8, serde_json::json!({"kind": "bot", "id": bot}), "post"),
    ] {
        state
            .apply(&event(
                EventKind::GroupGrantSet,
                Author::User(owner),
                serde_json::json!({"group": group, "principal": principal, "role": role}),
                seq,
            ))
            .unwrap();
    }
    let page = Id::new();
    state
        .apply(&acted_event(
            EventKind::PageCreated,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "page": page,
                "owner": owner,
                "bot": bot,
                "source_chat": group,
                "title": "Group report",
            }),
            9,
        ))
        .unwrap();
    assert_eq!(state.page(page).unwrap().access, PageAccess::Group);
    assert!(state.reads_page(page, member).is_some());
    assert!(state.reads_page(page, outsider).is_none());
}

/// The live state the projection shows for one Chat.
fn chat_projection(state: &State, chat: Id) -> (ChatStatus, Option<Id>) {
    let view = state.chats.get(&chat).expect("a known Chat");

    (view.status, view.active_run)
}

/// Applies a run event one Bot records.
fn apply_run(
    state: &mut State,
    kind: EventKind,
    bot: Id,
    acting: Id,
    data: serde_json::Value,
    seq: i64,
) {
    state
        .apply(&acted_event(kind, Author::Bot(bot), acting, data, seq))
        .unwrap();
}

/// Applies the answer its acting User gives an approval.
fn apply_decision(state: &mut State, owner: Id, data: serde_json::Value, seq: i64) {
    state
        .apply(&acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            data,
            seq,
        ))
        .unwrap();
}

/// The data a run names itself with when it is queued or started.
fn run_data(chat: Id, bot: Id, run: Id) -> serde_json::Value {
    serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": Id::new(),
    })
}

/// The data of an approval one run asks for.
fn approval_requested(
    chat: Id,
    bot: Id,
    computer: Id,
    acting: Id,
    run: Id,
    approval: Id,
) -> serde_json::Value {
    serde_json::json!({
        "approval": approval,
        "run": run,
        "bot": bot,
        "computer": computer,
        "chat": chat,
        "acting": acting,
        "action": Id::new(),
        "index": 0,
        "step": 1,
        "call": "call-1",
        "tool": "shell",
        "arguments": {"command": "true"},
        "summary": "shell: true",
        "reason": "rule",
        "rule": null,
        "lasting_scope": null,
        "cautions": ["not_undoable"],
    })
}

/// The data of an answer to an approval.
fn approval_decided(run: Id, approval: Id, allow: bool, user: Id) -> serde_json::Value {
    serde_json::json!({
        "approval": approval,
        "run": run,
        "allow": allow,
        "lasting": false,
        "user": user,
    })
}

/// The data of a run's end.
fn run_finished(run: Id, status: &str) -> serde_json::Value {
    serde_json::json!({"run": run, "status": status})
}

/// Applies one event and keeps it, so a test can replay the record later.
fn apply_recorded(state: &mut State, record: &mut Vec<Event>, event: Event) {
    state.apply(&event).unwrap();
    record.push(event);
}

#[test]
fn a_space_setting_takes_an_admins_word() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = State::default();
    for (id, name, is_admin, seq) in [(owner, "Ada", true, 0), (member, "Eve", false, 1)] {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": name, "is_admin": is_admin}),
                seq,
            ))
            .unwrap();
    }

    // A record that never wrote the setting reads as on.
    assert!(state.welcome_bot());
    state
        .apply(&event(
            EventKind::SpaceUpdated,
            Author::User(owner),
            serde_json::json!({"welcome_bot": false}),
            2,
        ))
        .unwrap();
    assert!(!state.welcome_bot());

    // A Member's event cannot change it, and the projection keeps the
    // value the Admin's event wrote.
    assert!(
        state
            .apply(&event(
                EventKind::SpaceUpdated,
                Author::User(member),
                serde_json::json!({"welcome_bot": true}),
                3,
            ))
            .is_err()
    );
    assert!(!state.welcome_bot());
}

#[test]
fn desktop_quotas_are_a_space_setting() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = State::default();
    for (id, name, is_admin, seq) in [(owner, "Ada", true, 0), (member, "Eve", false, 1)] {
        state
            .apply(&event(
                EventKind::UserJoined,
                Author::User(id),
                serde_json::json!({"display_name": name, "is_admin": is_admin}),
                seq,
            ))
            .unwrap();
    }

    // A record that never wrote the quotas reads the deployment defaults.
    assert_eq!(state.desktop_limits((3, 10)), (3, 10));
    state
        .apply(&event(
            EventKind::SpaceQuotasUpdated,
            Author::User(owner),
            serde_json::json!({"desktops_per_user": 1, "desktops_per_space": 2}),
            2,
        ))
        .unwrap();
    assert_eq!(state.desktop_limits((3, 10)), (1, 2));

    // A Member's event cannot change them, and the projection keeps the
    // values the Admin's event wrote.
    assert!(
        state
            .apply(&event(
                EventKind::SpaceQuotasUpdated,
                Author::User(member),
                serde_json::json!({"desktops_per_user": 2, "desktops_per_space": 4}),
                3,
            ))
            .is_err()
    );
    assert_eq!(state.desktop_limits((3, 10)), (1, 2));
}

#[test]
fn a_stdio_server_projects_its_launch_configuration() {
    let owner = Id::new();
    let http = Id::new();
    let stdio = Id::new();
    let mut state = State::default();
    for event in [
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": http,
                "name": "docs",
                "url": "https://example.com/mcp",
                "headers": {"X-Tenant": "public"},
                "scope": "space",
                "by": owner,
            }),
            1,
        ),
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": stdio,
                "name": "local",
                "command": "./bin/server",
                "args": ["--data", "${PLUGIN_DATA}/docs"],
                "env": {"CONFIG": "${PLUGIN_ROOT}/config.json"},
                "cwd": "work",
                "data_cwd": true,
                "scope": "space",
                "by": owner,
            }),
            2,
        ),
    ] {
        state.apply(&event).unwrap();
    }

    let view = state.mcp(http).expect("the HTTP server is connected");
    assert_eq!(view.transport(), McpTransport::StreamableHttp);
    assert_eq!(view.url.as_deref(), Some("https://example.com/mcp"));
    assert_eq!(view.command, None);
    assert_eq!(view.stdio(), None);

    let view = state.mcp(stdio).expect("the stdio server is connected");
    assert_eq!(view.transport(), McpTransport::Stdio);
    assert_eq!(view.url, None);
    assert_eq!(view.command.as_deref(), Some("./bin/server"));
    assert_eq!(view.args, ["--data", "${PLUGIN_DATA}/docs"]);
    assert_eq!(
        view.env.get("CONFIG").map(String::as_str),
        Some("${PLUGIN_ROOT}/config.json")
    );
    assert_eq!(view.cwd.as_deref(), Some("work"));
    assert!(view.data_cwd);
    let stdio = view.stdio().expect("the launch configuration is kept");
    assert_eq!(stdio.command, "./bin/server");
    assert_eq!(stdio.cwd.as_deref(), Some("work"));
    assert!(stdio.data_cwd);
}

#[test]
fn a_removal_keeps_what_finishing_its_cleanup_needs() {
    let owner = Id::new();
    let space_server = Id::new();
    let user_server = Id::new();
    // The events the record holds: two servers connect, then both leave.
    let record = [
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": space_server,
                "name": "docs",
                "url": "https://example.com/mcp",
                "scope": "space",
                "by": owner,
            }),
            1,
        ),
        event(
            EventKind::McpServerAdded,
            Author::User(owner),
            serde_json::json!({
                "server": user_server,
                "name": "mine",
                "url": "https://example.com/mine",
                "scope": "user",
                "user": owner,
                "by": owner,
            }),
            2,
        ),
        event(
            EventKind::McpServerRemoved,
            Author::User(owner),
            serde_json::json!({"server": space_server}),
            3,
        ),
        event(
            EventKind::McpServerRemoved,
            Author::User(owner),
            serde_json::json!({"server": user_server}),
            4,
        ),
    ];
    // A Space start rebuilds the projection by replaying the record.
    let mut state = State::default();
    for event in &record {
        state.apply(event).unwrap();
    }

    assert!(state.mcp(space_server).is_none());
    let space_removed = state
        .removed_mcp(space_server)
        .expect("a replay keeps the Space's server that left");
    assert_eq!(space_removed.name, "docs");
    assert_eq!(space_removed.scope, McpScope::Space);
    assert_eq!(space_removed.user, None);

    let user_removed = state
        .removed_mcp(user_server)
        .expect("a replay keeps the User's server that left");
    assert_eq!(user_removed.name, "mine");
    assert_eq!(user_removed.scope, McpScope::User);
    assert_eq!(user_removed.user, Some(owner));

    // A removal applied twice changes nothing: the second finds no server
    // to remove and leaves the index as it was.
    for event in &record[2..] {
        state.apply(event).unwrap();
    }
    assert_eq!(
        state
            .removed_mcp(space_server)
            .map(|view| view.name.as_str()),
        Some("docs")
    );
}

#[test]
fn an_exclusive_update_with_two_bots_is_refused_on_replay() {
    let owner = Id::new();
    let (computer, first, second) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, first, Id::new(), computer);
    // The old Hosted Computer starts exclusive; make it shared before a
    // second Bot can join, then try to take sharing back.
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "shared"}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": second,
                "owner": owner,
                "name": "Other",
                "computer": computer,
                "chat": Id::new(),
            }),
            5,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "exclusive"}),
            6,
        ))
        .unwrap_err();
    assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
}

/// A Space with one owner, one Bot, and its Chat with the owner.
fn bot_state(seq: i64) -> (State, Id, Id, Id) {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            seq,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            seq + 1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            seq + 2,
        ))
        .unwrap();

    (state, owner, bot, chat)
}

/// One memory write as the record keeps it.
#[allow(clippy::too_many_arguments)]
fn memory_added(
    memory: Id,
    bot: Id,
    kind: &str,
    scope: &str,
    scope_id: Option<Id>,
    author: Id,
    author_bot: bool,
    acting: Id,
    text: &str,
    replaces: &[Id],
) -> serde_json::Value {
    serde_json::json!({
        "memory": memory,
        "bot": bot,
        "kind": kind,
        "scope": scope,
        "scope_id": scope_id,
        "author": author,
        "author_bot": author_bot,
        "acting": acting,
        "source": Id::new(),
        "source_kind": "run",
        "text": text,
        "replaces": replaces,
    })
}

#[test]
fn a_plan_write_projects_and_reads_by_its_call() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    for (kind, seq) in [(EventKind::RunQueued, 4), (EventKind::RunStarted, 5)] {
        state
            .apply(&acted_event(
                kind,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "command": Id::new(),
                    "message": Id::new(),
                }),
                seq,
            ))
            .unwrap();
    }
    // Each reply asks for a plan write, and keeps the list it asked for so
    // the projection can check the write against it.
    let reply = |step: u32, call: &str, entries: serde_json::Value, refused: Option<&str>| {
        acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": step,
                "content": null,
                "calls": [{
                    "call": call,
                    "tool": "plan",
                    "arguments": {"entries": entries},
                    "refused": refused,
                }],
                "usage": null,
            }),
            6,
        )
    };
    state
        .apply(&reply(
            1,
            "call-1",
            serde_json::json!([
                {"title": "Read the receipts", "state": "done"},
                {"title": "Buy the pass", "state": "doing"},
            ]),
            None,
        ))
        .unwrap();
    state
        .apply(&reply(
            2,
            "call-2",
            serde_json::json!([{"title": "Email finance", "state": "pending"}]),
            None,
        ))
        .unwrap();
    state
        .apply(&reply(2, "call-5", serde_json::json!([]), None))
        .unwrap();
    // A server's tool may share the name; its call is no record operation.
    let server = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 3,
                "content": null,
                "calls": [{
                    "call": "call-3",
                    "tool": "plan",
                    "arguments": {"entries": []},
                    "refused": null,
                    "server": server,
                    "model_name": "mcp__docs__plan",
                }],
                "usage": null,
            }),
            7,
        ))
        .unwrap();
    // A refused call never wrote a plan, whatever its arguments name.
    state
        .apply(&reply(
            4,
            "call-6",
            serde_json::json!([]),
            Some("the tool is not offered"),
        ))
        .unwrap();
    // A call whose reply asks for one list, so a write that names another
    // is refused for the list alone and not for being a duplicate.
    state
        .apply(&reply(
            5,
            "call-8",
            serde_json::json!([{"title": "Email finance", "state": "pending"}]),
            None,
        ))
        .unwrap();

    let plan = |step: u32, call: &str, entries: serde_json::Value| {
        acted_event(
            EventKind::RunPlanned,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": step,
                "call": call,
                "entries": entries,
            }),
            8,
        )
    };
    // The first write puts the whole list on the run.
    assert!(
        state
            .apply(&plan(
                1,
                "call-1",
                serde_json::json!([
                    {"title": "Read the receipts", "state": "done"},
                    {"title": "Buy the pass", "state": "doing"},
                ]),
            ))
            .is_ok()
    );
    let write = state.plan_write(run, 1, "call-1").expect("the call wrote");
    assert_eq!(write.len(), 2);
    assert_eq!(write[0].title, "Read the receipts");
    assert_eq!(
        state.runs.get(&run).unwrap().plan,
        write,
        "the run shows the plan it holds now"
    );
    // The Chat list carries the followed Run's progress, so a page that
    // opens later shows it without reading the Run.
    assert_eq!(
        state.chats.get(&chat).unwrap().plan,
        Some(PlanProgress { done: 1, total: 2 })
    );
    assert_eq!(state.plan_write(run, 1, "call-2"), None);

    // A later write replaces the whole list; the earlier one still
    // replays for its own call.
    assert!(
        state
            .apply(&plan(
                2,
                "call-2",
                serde_json::json!([{"title": "Email finance", "state": "pending"}]),
            ))
            .is_ok()
    );
    assert_eq!(state.runs.get(&run).unwrap().plan.len(), 1);
    assert_eq!(state.plan_write(run, 1, "call-1").unwrap().len(), 2);
    assert_eq!(state.plan_write(run, 2, "call-2").unwrap().len(), 1);

    // A write the call's arguments do not name, a write for a call owned
    // by a server, a write for a refused call, and a write for a step
    // whose reply never asked are all refused, and change nothing.
    for (step, call, entries) in [
        (
            5,
            "call-8",
            serde_json::json!([{"title": "Other", "state": "done"}]),
        ),
        (3, "call-3", serde_json::json!([])),
        (4, "call-6", serde_json::json!([])),
        (6, "call-7", serde_json::json!([])),
    ] {
        let before = state.runs.get(&run).unwrap().plan.clone();
        assert!(state.apply(&plan(step, call, entries)).is_err());
        assert_eq!(state.runs.get(&run).unwrap().plan, before);
    }
    assert_eq!(state.plan_write(run, 2, "call-2").unwrap().len(), 1);
    assert_eq!(state.plan_write(run, 3, "call-3"), None);
    assert_eq!(state.plan_write(run, 4, "call-6"), None);
    assert_eq!(
        state.plan_write(run, 5, "call-8"),
        None,
        "a write that names another list than its call asked for changes nothing"
    );

    // A duplicate changes neither the replay list nor the run's plan.
    assert!(
        state
            .apply(&plan(
                1,
                "call-1",
                serde_json::json!([
                    {"title": "Read the receipts", "state": "done"},
                    {"title": "Buy the pass", "state": "doing"},
                ]),
            ))
            .is_err()
    );
    assert_eq!(state.plan_write(run, 1, "call-1").unwrap().len(), 2);
    assert_eq!(state.runs.get(&run).unwrap().plan.len(), 1);

    // An empty list clears the plan the run shows now.
    assert!(
        state
            .apply(&plan(2, "call-5", serde_json::json!([])))
            .is_ok()
    );
    assert!(state.runs.get(&run).unwrap().plan.is_empty());
    assert_eq!(state.chats.get(&chat).unwrap().plan, None);
    assert_eq!(state.plan_write(run, 2, "call-5"), Some([].as_slice()));

    // The run's Bot writes its plan, for the User the run acts for.
    let other = Id::new();
    let write = |author: Author, acting: Id| {
        acted_event(
            EventKind::RunPlanned,
            author,
            acting,
            serde_json::json!({
                "run": run,
                "step": 2,
                "call": "call-5",
                "entries": [],
            }),
            9,
        )
    };
    assert!(state.apply(&write(Author::User(owner), owner)).is_err());
    assert!(state.apply(&write(Author::Bot(other), other)).is_err());
    assert!(state.apply(&write(Author::Bot(bot), other)).is_err());

    // A plan belongs to a run the record holds.
    let missing = acted_event(
        EventKind::RunPlanned,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "run": Id::new(),
            "step": 1,
            "call": "call-1",
            "entries": [],
        }),
        10,
    );
    assert!(state.apply(&missing).is_err());

    // A finished run takes no plan write, and its per-call replay lists
    // are released while the run keeps the newest.
    let finished = acted_event(
        EventKind::RunFinished,
        Author::Bot(bot),
        owner,
        serde_json::json!({"run": run, "status": "succeeded", "reply": null, "usage": null}),
        11,
    );
    state.apply(&finished).unwrap();
    assert!(
        state
            .apply(&plan(2, "call-5", serde_json::json!([])))
            .is_err()
    );
    assert_eq!(
        state.plan_write(run, 2, "call-5"),
        None,
        "a finished run releases the per-call lists"
    );
    assert!(
        state.runs.get(&run).unwrap().plan.is_empty(),
        "the run keeps the plan `run_show` reads"
    );
    assert_eq!(state.chats.get(&chat).unwrap().plan, None);
}

/// One Model entry of a Provider event, in the shape a record written
/// before Models carried a thinking mapping holds.
fn legacy_model(
    id: Id,
    name: &str,
    thinks: bool,
    levels: serde_json::Value,
    context_limit: u32,
) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "name": name,
        "context_limit": context_limit,
        "max_output": 100,
        "reads_images": false,
        "thinks": thinks,
        "thinking_levels": levels,
    })
}

/// Asserts the view of a Model replayed from a record before `off` existed.
fn assert_legacy_thinking(state: &State, model: Id, expected: &[neha::surface::ThinkingLevel]) {
    let view = state.models.get(&model).expect("the replayed Model");
    assert_eq!(view.accepted_thinking(), expected, "accepted levels");
    assert_eq!(
        view.thinking_levels,
        {
            let mut old: Vec<neha::surface::ThinkingLevel> = expected
                .iter()
                .copied()
                .filter(|level| *level != neha::surface::ThinkingLevel::Off)
                .collect();
            if old.len() == super::LEGACY_THINKING_LEVELS.len() {
                old.clear();
            }
            old
        },
        "the older reader's level list"
    );
    if expected.is_empty() {
        assert!(!view.thinks);
        assert_eq!(view.thinking, None);
    } else {
        let thinking = view.thinking.as_ref().expect("a materialized mapping");
        assert!(!thinking.accepts(neha::surface::ThinkingLevel::Off));
    }
}

#[test]
fn a_replayed_provider_added_event_keeps_its_legacy_thinking_levels() {
    use neha::surface::{ThinkingApi, ThinkingLevel};

    let owner = Id::new();
    let provider = Id::new();
    let (restricted, every, plain) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    state
            .apply(&event(
                EventKind::ProviderAdded,
                Author::User(owner),
                serde_json::json!({
                    "provider": provider,
                    "protocol": "chat_completions",
                    "base_url": "http://127.0.0.1:9000/v1",
                    "models": [
                        legacy_model(restricted, "restricted", true, serde_json::json!(["low", "high"]), 1000),
                        legacy_model(every, "every", true, serde_json::json!([]), 1000),
                        legacy_model(plain, "plain", false, serde_json::json!([]), 1000),
                    ],
                    "default_model": restricted,
                }),
                1,
            ))
            .unwrap();

    // A list means exactly those levels; a thinking Model that lists none
    // means the five levels of its time, never `off`.
    assert_legacy_thinking(
        &state,
        restricted,
        &[ThinkingLevel::Low, ThinkingLevel::High],
    );
    assert_legacy_thinking(&state, every, &super::LEGACY_THINKING_LEVELS);
    assert_legacy_thinking(&state, plain, &[]);
    let restricted_view = &state.models[&restricted];
    assert_eq!(
        restricted_view
            .thinking
            .as_ref()
            .unwrap()
            .api_for(ThinkingLevel::Low),
        Some(Some(&ThinkingApi::Text("low".to_owned()))),
        "a materialized level sends the protocol's default value"
    );
    let every_view = &state.models[&every];
    assert_eq!(
        every_view
            .thinking
            .as_ref()
            .unwrap()
            .api_for(ThinkingLevel::Max),
        Some(Some(&ThinkingApi::Text("max".to_owned())))
    );
}

/// A Space with an owner, a Bot, its Computer, and the owner's Chat.
///
/// The owner is a joined User as well, so an event that names the owner of
/// a Vault entry can project.
fn vault_state() -> (State, Id, Id, Id) {
    let (mut state, owner, bot, chat) = bot_state(1);
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();

    (state, owner, bot, chat)
}

/// Queues one run of a known Bot and Chat.
fn queue_run(state: &mut State, owner: Id, bot: Id, chat: Id, run: Id, seq: i64) {
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": Id::new(),
                "message": Id::new(),
            }),
            seq,
        ))
        .unwrap();
}

#[test]
fn attendance_is_derived_from_the_source_message_author() {
    let (mut state, owner, bot, chat) = vault_state();
    let run = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    let message = state.runs[&run].message;
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": message,
                "chat": chat,
                "text": "start",
                "run": run,
            }),
            5,
        ))
        .unwrap();
    assert!(state.attended(&state.runs[&run]));

    state.messages.clear();
    state
        .apply(&acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "message": message,
                "chat": chat,
                "text": "handoff",
                "run": run,
            }),
            5,
        ))
        .unwrap();
    assert!(!state.attended(&state.runs[&run]));
}

#[test]
fn a_question_answer_message_must_belong_to_the_acting_user() {
    let (mut state, owner, bot, chat) = vault_state();
    let other = Id::new();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(other),
            serde_json::json!({"display_name": "Other", "is_admin": false}),
            1,
        ))
        .unwrap();
    let run = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 2);
    let question = Id::new();
    let card_message = Id::new();
    state
        .apply(&acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "message": card_message,
                "chat": chat,
                "text": "Continue?",
                "run": run,
                "card": {
                    "kind": "question",
                    "question": question,
                    "input": {"text": "Continue?"},
                },
            }),
            3,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::QuestionRequested,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "question": question,
                "message": card_message,
                "run": run,
                "chat": chat,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "call-1-0",
                "input": {"text": "Continue?"},
                "expires_at": null,
            }),
            4,
        ))
        .unwrap();
    let answer = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(other),
            serde_json::json!({
                "message": answer,
                "chat": chat,
                "text": "Not the acting User",
                "run": run,
            }),
            5,
        ))
        .unwrap();
    let decided = serde_json::json!({
        "question": question,
        "run": run,
        "user": owner,
        "message": answer,
        "decision": {"kind": "answered", "text": "Not the acting User"},
    });
    assert!(
        state
            .apply(&acted_event(
                EventKind::QuestionDecided,
                Author::User(owner),
                owner,
                decided,
                6,
            ))
            .is_err(),
        "the projection refuses another User's answer Message"
    );
}

/// One credential request as the record keeps it.
#[allow(clippy::too_many_arguments)]
fn vault_requested(
    request: Id,
    run: Id,
    chat: Id,
    bot: Id,
    acting: Id,
    name: &str,
    replace: Option<Id>,
) -> serde_json::Value {
    serde_json::json!({
        "request": request,
        "run": run,
        "chat": chat,
        "bot": bot,
        "acting": acting,
        "step": 1,
        "index": 0,
        "call": "call-1",
        "kind": "secret",
        "name": name,
        "label": "Site API key",
        "purpose": "Use it to call the site.",
        "replace": replace,
    })
}

/// One saved entry as the record keeps it.
fn vault_saved(
    entry: Id,
    owner: Id,
    name: &str,
    bots: VaultBots,
    request: Option<Id>,
    replaced: Option<Id>,
) -> serde_json::Value {
    serde_json::json!({
        "entry": entry,
        "owner": owner,
        "kind": "secret",
        "name": name,
        "label": "Site API key",
        "hint": "Use it to call the site.",
        "bots": bots,
        "request": request,
        "replaced": replaced,
    })
}

#[test]
fn a_replayed_models_updated_event_keeps_its_legacy_thinking_levels() {
    use neha::surface::ThinkingLevel;

    let owner = Id::new();
    let provider = Id::new();
    let (restricted, every, plain) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ProviderAdded,
            Author::User(owner),
            serde_json::json!({
                "provider": provider,
                "protocol": "anthropic_messages",
                "base_url": "http://127.0.0.1:9000/v1",
                "models": [],
                "default_model": null,
            }),
            1,
        ))
        .unwrap();

    state
            .apply(&event(
                EventKind::ProviderModelsUpdated,
                Author::User(owner),
                serde_json::json!({
                    "provider": provider,
                    "models": [
                        legacy_model(restricted, "restricted", true, serde_json::json!(["low", "high"]), 2000),
                        legacy_model(every, "every", true, serde_json::json!([]), 2000),
                        legacy_model(plain, "plain", false, serde_json::json!([]), 2000),
                    ],
                    "default_model": null,
                }),
                2,
            ))
            .unwrap();

    assert_eq!(
        state.models[&restricted].context_limit, 2000,
        "the update's Model fields are applied"
    );
    assert_legacy_thinking(
        &state,
        restricted,
        &[ThinkingLevel::Low, ThinkingLevel::High],
    );
    assert_legacy_thinking(&state, every, &super::LEGACY_THINKING_LEVELS);
    assert_legacy_thinking(&state, plain, &[]);
    // The Provider's recorded protocol decides the values.
    assert_eq!(
        state.models[&restricted]
            .thinking
            .as_ref()
            .unwrap()
            .api_for(ThinkingLevel::Low),
        Some(Some(&neha::surface::ThinkingApi::Tokens(2048)))
    );
}

/// One edit of an entry as the record keeps it.
///
/// A replacement names the sealed generation it activates; a metadata edit
/// names none, so the wire omits the key.
fn vault_updated(
    entry: Id,
    owner: Id,
    label: &str,
    hint: &str,
    bots: VaultBots,
    value_replaced: bool,
    sealed: Option<Id>,
) -> serde_json::Value {
    let mut data = serde_json::json!({
        "entry": entry,
        "owner": owner,
        "label": label,
        "hint": hint,
        "bots": bots,
        "value_replaced": value_replaced,
    });
    if let Some(sealed) = sealed {
        data["sealed"] = serde_json::json!(sealed);
    }
    data
}

/// Queues and starts one run of an existing Bot, returning the next seq.
fn start_run(state: &mut State, bot: Id, owner: Id, chat: Id, run: Id, seq: i64) -> i64 {
    apply_run(
        state,
        EventKind::RunQueued,
        bot,
        owner,
        run_data(chat, bot, run),
        seq,
    );
    apply_run(
        state,
        EventKind::RunStarted,
        bot,
        owner,
        run_data(chat, bot, run),
        seq + 1,
    );
    seq + 2
}

/// Applies the Computer, Bot, and Chat a run needs, and records them.
fn bot_chat_recorded(
    state: &mut State,
    record: &mut Vec<Event>,
    owner: Id,
    bot: Id,
    chat: Id,
    computer: Id,
) {
    let user = Author::User(owner);
    apply_recorded(
        state,
        record,
        event(
            EventKind::ComputerCreated,
            user,
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
    );
    apply_recorded(
        state,
        record,
        event(
            EventKind::BotCreated,
            user,
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ),
    );
    apply_recorded(
        state,
        record,
        event(
            EventKind::ChatCreated,
            user,
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ),
    );
}

#[test]
fn a_resumed_run_takes_a_later_approval_and_a_later_wait_when_it_replays() {
    let owner = Id::new();
    let (computer, bot, chat, run) = (Id::new(), Id::new(), Id::new(), Id::new());
    let mut record = Vec::new();
    let mut state = State::default();
    bot_chat_recorded(&mut state, &mut record, owner, bot, chat, computer);
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            4,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control"}),
            6,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            7,
        ),
    );
    let approval = Id::new();
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            approval_requested(chat, bot, computer, owner, run, approval),
            8,
        ),
    );
    assert_eq!(
        state.runs[&run].status,
        RunStatus::Waiting,
        "a resumed run takes a later approval"
    );
    assert_eq!(state.runs[&run].approval, Some(approval));
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            approval_decided(run, approval, true, owner),
            9,
        ),
    );
    // A second wait later in the same run replays too.
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control"}),
            10,
        ),
    );
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);

    let mut replayed = State::default();
    for stored in &record {
        replayed.apply(stored).expect("the resumed run replays");
    }
    assert_eq!(replayed.runs[&run].status, RunStatus::Waiting);
    assert_eq!(
        replayed.runs[&run].waiting.as_ref().map(|wait| wait.reason),
        Some(RunWaitReason::Control)
    );
    assert_eq!(replayed.runs[&run].approval, None);
}

#[test]
fn a_release_resumes_only_the_control_waits_of_its_own_screen() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let (other_computer, other_bot, other_chat) = (Id::new(), Id::new(), Id::new());
    let (first, second, third) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": other_computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/other",
            }),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": other_bot,
                "owner": owner,
                "name": "Scout",
                "computer": other_computer,
                "chat": other_chat,
            }),
            5,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": other_chat, "owner": owner, "bot": other_bot}),
            6,
        ))
        .unwrap();
    let mut next = start_run(&mut state, bot, owner, chat, first, 7);
    apply_run(
        &mut state,
        EventKind::RunWaiting,
        bot,
        owner,
        serde_json::json!({"run": first, "reason": "control"}),
        next,
    );
    next = start_run(&mut state, bot, owner, chat, second, next + 1);
    let request = Id::new();
    apply_run(
        &mut state,
        EventKind::RunWaiting,
        bot,
        owner,
        serde_json::json!({
            "run": second,
            "reason": "takeover",
            "text": "Sign in.",
            "request": request,
        }),
        next,
    );
    next = start_run(&mut state, other_bot, owner, other_chat, third, next + 1);
    apply_run(
        &mut state,
        EventKind::RunWaiting,
        other_bot,
        owner,
        serde_json::json!({"run": third, "reason": "control"}),
        next,
    );

    // A release of one Bot's screen resumes only that screen's waits for
    // control: an unanswered takeover and another Computer's run stay.
    let waiting = state.runs_waiting_for_control(computer, bot);
    assert_eq!(
        waiting.iter().map(|run| run.id).collect::<Vec<_>>(),
        vec![first]
    );
    assert!(state.accepted_takeovers(computer, bot, owner).is_empty());
    assert_eq!(
        state
            .runs_waiting_for_control(other_computer, other_bot)
            .iter()
            .map(|run| run.id)
            .collect::<Vec<_>>(),
        vec![third]
    );
    assert!(
        state
            .runs_waiting_for_control(computer, other_bot)
            .is_empty(),
        "a Bot's run on another Computer is not on this screen"
    );
}

#[test]
fn an_accepted_takeover_waits_for_the_claim_and_then_for_the_screen() {
    let owner = Id::new();
    let (computer, bot, chat, run) = (Id::new(), Id::new(), Id::new(), Id::new());
    let request = Id::new();
    let mut record = Vec::new();
    let mut state = State::default();
    bot_chat_recorded(&mut state, &mut record, owner, bot, chat, computer);
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            4,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in to the bank, then tell me.",
                "request": request,
            }),
            6,
        ),
    );
    // Accepting records the answer and keeps the request answerable.
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in to the bank, then tell me.",
                "answer": "take_control",
                "request": request,
            }),
            7,
        ),
    );
    let wait = state.runs[&run].waiting.clone().unwrap();
    assert_eq!(wait.reason, RunWaitReason::Takeover);
    assert_eq!(wait.answer, Some(TakeoverAnswer::TakeControl));
    assert_eq!(wait.request, Some(request));
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);
    assert_eq!(
        state
            .accepted_takeovers(computer, bot, owner)
            .iter()
            .map(|waiting| waiting.id)
            .collect::<Vec<_>>(),
        vec![run]
    );
    // The claim takes the screen: the request becomes a wait for control.
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "answer": "take_control",
                "request": request,
            }),
            8,
        ),
    );
    let wait = state.runs[&run].waiting.clone().unwrap();
    assert_eq!(wait.reason, RunWaitReason::Control);
    assert_eq!(wait.answer, Some(TakeoverAnswer::TakeControl));
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);
    assert!(state.accepted_takeovers(computer, bot, owner).is_empty());
    assert_eq!(
        state
            .runs_waiting_for_control(computer, bot)
            .iter()
            .map(|waiting| waiting.id)
            .collect::<Vec<_>>(),
        vec![run]
    );
    // The release resumes the run as the accepted takeover it was.
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "takeover_accepted",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            9,
        ),
    );
    let view = &state.runs[&run];
    assert_eq!(view.status, RunStatus::Running);
    assert!(view.waiting.is_none());
    assert!(state.is_recovering(view));
    assert!(state.is_handoff_resume(run));
    assert!(state.runs_waiting_for_control(computer, bot).is_empty());
    // Every one of those events replays: a restart reads the same state.
    let mut replayed = State::default();
    for stored in &record {
        replayed.apply(stored).expect("the waits replay");
    }
    assert_eq!(replayed.runs[&run].status, RunStatus::Running);
    assert!(replayed.runs[&run].waiting.is_none());
    assert!(replayed.is_handoff_resume(run));
}

#[test]
fn only_a_recorded_screenshot_of_the_built_in_tool_clears_the_handoff_guard() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control"}),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            7,
        ))
        .unwrap();
    assert!(state.is_handoff_resume(run));

    // A screenshot that only started does not clear the guard.
    let action = Id::new();
    let started = |action: Id, tool: &str, server: Option<Id>| {
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "server": server,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
            }),
            8,
        )
    };
    state.apply(&started(action, "screenshot", None)).unwrap();
    assert!(
        state.is_handoff_resume(run),
        "a started action is not an observation"
    );

    // A failed screenshot does not clear it, even beside a picture.
    let finished = |action: Id, tool: &str, status: &str, image: Option<&str>| {
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "server": null,
                "status": status,
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": image,
            }),
            9,
        )
    };
    state
        .apply(&finished(action, "screenshot", "failed", Some("digest")))
        .unwrap();
    assert!(
        state.is_handoff_resume(run),
        "a failed screenshot is no observation"
    );

    // A screenshot of the built-in tool with its picture is the
    // observation, but the reply that made it is still running: the guard
    // lasts the whole step.
    assert!(
        !state.observed_after_handoff(run),
        "the failed screenshot is no observation either"
    );
    state
        .apply(&finished(action, "screenshot", "succeeded", Some("digest")))
        .unwrap();
    assert!(
        state.is_handoff_resume(run),
        "the observation does not end the step's guard"
    );
    assert!(
        state.observed_after_handoff(run),
        "the picture recorded after the resume is the observation"
    );
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "step": 1, "tool_calls": 1}),
            10,
        ))
        .unwrap();
    assert!(
        !state.is_handoff_resume(run),
        "the completed step clears the guard"
    );
    assert!(
        !state.observed_after_handoff(run),
        "the step's own record clears the observation too"
    );
}

#[test]
fn a_reply_recorded_before_the_handoff_is_the_one_the_resume_skips() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, kind, data) in [
        (4, EventKind::RunQueued, run_data(chat, bot, run)),
        (5, EventKind::RunStarted, run_data(chat, bot, run)),
        (
            6,
            EventKind::RunReply,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{"call": "call-1", "tool": "shell", "arguments": {"command": "a"}}],
                "usage": null,
            }),
        ),
        (
            7,
            EventKind::RunWaiting,
            serde_json::json!({"run": run, "reason": "control"}),
        ),
        (
            8,
            EventKind::RunResumed,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
        ),
    ] {
        state
            .apply(&acted_event(kind, Author::Bot(bot), owner, data, seq))
            .unwrap();
    }
    assert!(
        state.is_pre_handoff_reply(run, 1),
        "the reply the run stood aside in was made before the handoff"
    );

    // The Model's next decision is made after the handoff: its reply is
    // not skipped wholesale, and the observation guard decides what it
    // may run.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "content": null,
                "calls": [{"call": "call-2", "tool": "shell", "arguments": {"command": "b"}}],
                "usage": null,
            }),
            9,
        ))
        .unwrap();
    assert!(!state.is_pre_handoff_reply(run, 2));
    // A run with no guard has no pre-handoff reply either.
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "step": 1, "tool_calls": 1, "skipped": []}),
            10,
        ))
        .unwrap();
    assert!(state.is_handoff_resume(run), "no observation yet");
}

#[test]
fn a_skipped_approval_call_is_no_longer_resumable() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let approval = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, kind, author, data) in [
        (
            4,
            EventKind::RunQueued,
            Author::Bot(bot),
            run_data(chat, bot, run),
        ),
        (
            5,
            EventKind::RunStarted,
            Author::Bot(bot),
            run_data(chat, bot, run),
        ),
        (
            6,
            EventKind::RunReply,
            Author::Bot(bot),
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{"call": "call-1", "tool": "shell", "arguments": {"command": "a"}}],
                "usage": null,
            }),
        ),
        (
            7,
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            approval_requested(chat, bot, computer, owner, run, approval),
        ),
        (
            8,
            EventKind::ApprovalDecided,
            Author::User(owner),
            serde_json::json!({
                "approval": approval,
                "run": run,
                "allow": true,
                "lasting": false,
                "user": owner,
            }),
        ),
    ] {
        state
            .apply(&acted_event(kind, author, owner, data, seq))
            .unwrap();
    }
    assert!(
        state.is_resumable(&state.runs[&run]),
        "the answer resumes it"
    );

    // The User took the screen before the approved call started: the wait
    // records the call as skipped, and the answer no longer selects the
    // approval path.
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "skipped": [{
                    "call": "call-1",
                    "text": "the screen was handed to the User, so it did not run",
                    "index": 0,
                }],
            }),
            9,
        ))
        .unwrap();
    assert!(state.runs[&run].actions.is_empty());
    assert!(
        !state.is_resumable(&state.runs[&run]),
        "an answer the run stood aside under is consumed"
    );

    // The release resumes the run through the handoff: the wait's interim
    // list still keeps the answer consumed.
    state
        .apply(&acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            10,
        ))
        .unwrap();
    assert_eq!(state.runs[&run].status, RunStatus::Running);
    assert!(!state.is_resumable(&state.runs[&run]));

    // The step then completes with the skip in its own record: a later
    // start reads the answer as consumed from the step, not the wait.
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "tool_calls": 1,
                "skipped": [{
                    "call": "call-1",
                    "text": "the screen was handed to the User, so it did not run",
                    "index": 0,
                }],
            }),
            11,
        ))
        .unwrap();
    assert!(
        state.wait_skips.is_empty(),
        "the step replaced the interim list"
    );
    assert!(
        !state.is_resumable(&state.runs[&run]),
        "the completed step keeps the approval consumed"
    );

    // A new approval in the next step is still eligible: the consumed one
    // does not cover a decision the run makes after its step completed.
    let next_approval = Id::new();
    let next_action = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "content": null,
                "calls": [{"call": "call-2", "tool": "shell", "arguments": {"command": "b"}}],
                "usage": null,
            }),
            12,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "approval": next_approval,
                "run": run,
                "bot": bot,
                "computer": computer,
                "chat": chat,
                "acting": owner,
                "action": next_action,
                "index": 0,
                "step": 2,
                "call": "call-2",
                "tool": "shell",
                "arguments": {"command": "b"},
                "summary": "shell: b",
                "reason": "rule",
                "rule": null,
                "lasting_scope": null,
                "undoable": "no",
            }),
            13,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            approval_decided(run, next_approval, true, owner),
            14,
        ))
        .unwrap();
    assert!(
        state.is_resumable(&state.runs[&run]),
        "a genuinely new approval resumes the run"
    );
}

#[test]
fn a_screenshot_without_a_picture_or_from_a_server_leaves_the_guard_on() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, kind, data) in [
        (4, EventKind::RunQueued, run_data(chat, bot, run)),
        (5, EventKind::RunStarted, run_data(chat, bot, run)),
        (
            6,
            EventKind::RunWaiting,
            serde_json::json!({"run": run, "reason": "control"}),
        ),
        (
            7,
            EventKind::RunResumed,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
        ),
    ] {
        state
            .apply(&acted_event(kind, Author::Bot(bot), owner, data, seq))
            .unwrap();
    }
    let action = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "screenshot",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
            }),
            8,
        ))
        .unwrap();
    // A succeeded screenshot whose picture never reached the record is no
    // observation.
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "screenshot",
                "server": null,
                "status": "succeeded",
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": null,
            }),
            9,
        ))
        .unwrap();
    assert!(state.is_handoff_resume(run), "no picture, no observation");

    // A server's tool that shares the built-in name clears nothing.
    let server_action = Id::new();
    let server = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": server_action,
                "tool": "screenshot",
                "server": server,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
            }),
            10,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": server_action,
                "tool": "screenshot",
                "server": server,
                "status": "succeeded",
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": "digest",
            }),
            11,
        ))
        .unwrap();
    assert!(
        state.is_handoff_resume(run),
        "only the built-in screenshot is an observation"
    );

    // A step that completed without one keeps the guard for the next step.
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "step": 1, "tool_calls": 2}),
            12,
        ))
        .unwrap();
    assert!(
        state.is_handoff_resume(run),
        "a step with no observation does not clear the guard"
    );

    // A later step's successful screenshot clears it once that step
    // completes.
    let observing = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "action": observing,
                "tool": "screenshot",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
            }),
            13,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "action": observing,
                "tool": "screenshot",
                "server": null,
                "status": "succeeded",
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": "digest",
            }),
            14,
        ))
        .unwrap();
    assert!(state.is_handoff_resume(run));
    state
        .apply(&acted_event(
            EventKind::RunStep,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "step": 2, "tool_calls": 1}),
            15,
        ))
        .unwrap();
    assert!(!state.is_handoff_resume(run));
}

#[test]
fn run_usage_counts_each_billed_model_call_once() {
    let run = Id::new();
    let mut state = State::default();
    let first = neha::usage::Usage {
        uncached_input: 10,
        output: 2,
        ..neha::usage::Usage::default()
    };
    let duplicate = neha::usage::Usage {
        uncached_input: 999,
        output: 999,
        ..neha::usage::Usage::default()
    };
    let second = neha::usage::Usage {
        uncached_input: 20,
        output: 3,
        ..neha::usage::Usage::default()
    };
    let failed_stream = neha::usage::Usage {
        uncached_input: 40,
        output: 12,
        ..neha::usage::Usage::default()
    };
    state.record_run_reply_usage(run, 1, Some(first));
    state.record_run_step_usage(run, 1, Some(first));
    state.record_run_reply_usage(run, 1, Some(duplicate));
    state.record_run_step_usage(run, 2, Some(second));
    state.record_run_finished_usage(run, Some(first + duplicate + second + failed_stream));

    assert_eq!(
        state.run_usage(run),
        first + duplicate + second + failed_stream
    );
}

/// Adds a Chat, a User's Message, and a queued-then-started Run.
fn a_working_run(state: &mut State, owner: Id, bot: Id, chat: Id, seq: i64) -> (Id, Id) {
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            chat_created(chat, owner, bot),
            seq,
        ))
        .unwrap();
    let message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": message, "chat": chat, "text": "first"}),
            seq + 1,
        ))
        .unwrap();
    let run = Id::new();
    let command = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command,
            }),
            seq + 2,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command,
            }),
            seq + 3,
        ))
        .unwrap();
    (run, message)
}

#[test]
fn a_steer_binds_to_its_working_run_and_only_its_acting_user() {
    let mut state = State::default();
    let owner = Id::new();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let chat = Id::new();
    let (run, _) = a_working_run(&mut state, owner, bot, chat, 4);
    let steer_message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": steer_message, "chat": chat, "text": "steer"}),
            8,
        ))
        .unwrap();
    let steer = |seq: i64| {
        event(
            EventKind::RunSteered,
            Author::User(owner),
            serde_json::json!({"run": run, "message": steer_message}),
            seq,
        )
    };
    state.apply(&steer(9)).unwrap();
    assert_eq!(state.unconsumed_steers(run), vec![steer_message]);
    assert!(!state.can_finish_run(run));

    // One Message steers one Run once.
    assert!(state.apply(&steer(10)).is_err());

    // A reply consumes what the request read.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "consumed_steers": [steer_message],
                "content": "read",
                "calls": [],
            }),
            11,
        ))
        .unwrap();
    assert!(state.unconsumed_steers(run).is_empty());
    assert!(state.can_finish_run(run));

    // A Message is consumed once, and only by a reply of its own Run.
    assert!(
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "consumed_steers": [steer_message],
                    "content": "again",
                    "calls": [],
                }),
                12,
            ))
            .is_err()
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "consumed_steers": [Id::new()],
                    "content": "unknown",
                    "calls": [],
                }),
                12,
            ))
            .is_err()
    );
}

#[test]
fn a_steer_refuses_another_user_a_bot_message_and_an_ended_run() {
    let mut state = State::default();
    let owner = Id::new();
    let other = Id::new();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    let bot = a_bot(&mut state, owner, 3);
    let chat = Id::new();
    let (run, _) = a_working_run(&mut state, owner, bot, chat, 5);
    let message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(other),
            serde_json::json!({"message": message, "chat": chat, "text": "not mine"}),
            10,
        ))
        .unwrap();

    // Another User cannot bind their Message to this Run.
    assert!(
        state
            .apply(&event(
                EventKind::RunSteered,
                Author::User(other),
                serde_json::json!({"run": run, "message": message}),
                11,
            ))
            .is_err()
    );

    // A Bot Message never steers.
    let bot_message = Id::new();
    state
        .apply(&acted_event(
            EventKind::MessageAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({"message": bot_message, "chat": chat, "text": "hello"}),
            12,
        ))
        .unwrap();
    assert!(
        state
            .apply(&event(
                EventKind::RunSteered,
                Author::User(owner),
                serde_json::json!({"run": run, "message": bot_message}),
                13,
            ))
            .is_err()
    );

    // A Message from another Conversation never steers; the Group path
    // covers it end to end.
    // An ended Run is never steered.
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "succeeded", "reply": null}),
            17,
        ))
        .unwrap();
    assert!(
        state
            .apply(&event(
                EventKind::RunSteered,
                Author::User(owner),
                serde_json::json!({"run": run, "message": message}),
                18,
            ))
            .is_err()
    );
}

#[test]
fn a_user_prefers_steer_until_their_own_event_says_queue() {
    let mut state = State::default();
    let owner = Id::new();
    let other = Id::new();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    assert_eq!(
        state.in_flight_mode(owner),
        neha::record::InFlightMode::Steer
    );
    state
        .apply(&event(
            EventKind::UserInFlightMode,
            Author::User(owner),
            serde_json::json!({"user": owner, "in_flight_mode": "queue"}),
            3,
        ))
        .unwrap();
    assert_eq!(
        state.in_flight_mode(owner),
        neha::record::InFlightMode::Queue
    );
    assert_eq!(
        state.in_flight_mode(other),
        neha::record::InFlightMode::Steer,
        "one User's preference never changes another's"
    );
    // The event may name only its author.
    assert!(
        state
            .apply(&event(
                EventKind::UserInFlightMode,
                Author::User(owner),
                serde_json::json!({"user": other, "in_flight_mode": "steer"}),
                4,
            ))
            .is_err()
    );
}
