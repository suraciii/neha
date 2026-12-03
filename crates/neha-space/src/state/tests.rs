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
fn deleting_a_bot_removes_its_standing_work() {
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
                "name": "daily",
                "trigger": {"kind": "schedule", "every_seconds": 300},
                "prompt": "do it",
                "time_zone": "UTC"
            }),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            5,
        ))
        .unwrap();
    assert!(!state.standing_work.contains_key(&work));
}

#[test]
fn an_old_bot_deletion_still_removes_pages_without_an_archive_event() {
    let mut state = State::default();
    let owner = Id::new();
    let reader = Id::new();
    a_user(&mut state, owner, 1);
    a_user(&mut state, reader, 2);
    let bot = a_bot(&mut state, owner, 3);
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(reader),
            chat_created(chat, reader, bot),
            5,
        ))
        .unwrap();
    let page = Id::new();
    state
        .apply(&acted_event(
            EventKind::PageCreated,
            Author::Bot(bot),
            reader,
            serde_json::json!({
                "page": page,
                "owner": reader,
                "bot": bot,
                "source_chat": chat,
                "title": "Old shared Bot Page",
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::PageSaved,
            Author::Bot(bot),
            reader,
            serde_json::json!({
                "page": page,
                "version": 1,
                "media_type": neha::record::PAGE_MEDIA_TYPE,
                "size": 3,
                "sha256": "a".repeat(64),
            }),
            7,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            8,
        ))
        .unwrap();
    assert!(!state.pages.contains_key(&page));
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
fn a_chat_and_a_run_must_follow_their_bot_and_chat() {
    let owner = Id::new();
    let member = Id::new();
    let mut state = State::default();
    let bot = a_bot(&mut state, owner, 1);
    let chat = Id::new();

    // Another User's Chat needs the Bot shared with them.
    let refused = state.apply(&event(
        EventKind::ChatCreated,
        Author::User(member),
        serde_json::json!({"chat": chat, "owner": member, "bot": bot}),
        3,
    ));
    assert!(refused.is_err(), "an owner-only Bot allows no other Chat");

    // A Chat must name a Bot the record holds.
    let missing = state.apply(&event(
        EventKind::ChatCreated,
        Author::User(owner),
        serde_json::json!({"chat": Id::new(), "owner": owner, "bot": Id::new()}),
        3,
    ));
    assert!(missing.is_err(), "a Chat names an existing Bot");

    state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
            3,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(member),
            serde_json::json!({"chat": chat, "owner": member, "bot": bot}),
            4,
        ))
        .unwrap();

    // A Run acts for the User whose Chat it works in.
    let refused = state.apply(&event(
        EventKind::RunQueued,
        Author::Bot(bot),
        serde_json::json!({
            "run": Id::new(),
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
        }),
        5,
    ));
    assert!(refused.is_err(), "a Run acts for the Chat's User");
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
fn an_older_rule_shape_projects_and_grants_no_script_authority() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut state = State::default();
    let created = |kind, data, seq| event(kind, Author::User(owner), data, seq);
    state
        .apply(&created(
            EventKind::ComputerCreated,
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&created(
            EventKind::BotCreated,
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
        .apply(&created(
            EventKind::ChatCreated,
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();

    // A record written before skill rules named a script may hold a rule
    // for the whole tool. It must still project, and it must match no
    // script call: an upgrade never makes a Space unreadable.
    let legacy = Id::new();
    state
        .apply(&acted_event(
            EventKind::RuleAdded,
            Author::User(owner),
            owner,
            serde_json::json!({
                "rule": legacy,
                "bot": bot,
                "user": owner,
                "effect": "allow",
                "tool": "run_skill_script",
                "command_prefix": null,
                "path_prefix": null,
            }),
            4,
        ))
        .unwrap();
    assert_eq!(state.rules.len(), 1);
    assert!(state.rules[0].skill.is_none());

    // A call the Model got wrong, and a call to a skill the Bot does not
    // have, are recorded as actions without failing the projection and
    // without counting as a run.
    let run = Id::new();
    let run_data = serde_json::json!({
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
            run_data.clone(),
            5,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data,
            6,
        ))
        .unwrap();
    let start = |action, arguments, seq| {
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "run_skill_script",
                "arguments": arguments,
            }),
            seq,
        )
    };
    state
        .apply(&start(Id::new(), serde_json::json!({"surprise": true}), 7))
        .unwrap();
    state
        .apply(&start(
            Id::new(),
            serde_json::json!({"skill": "missing", "script": "s.sh"}),
            8,
        ))
        .unwrap();
    assert!(
        state.script_runs.is_empty(),
        "a call that never runs marks no first run"
    );
}

#[test]
fn a_screen_consent_is_rebuilt_from_its_decision() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let approval = Id::new();
    let mut record = Vec::new();
    let mut state = State::default();
    apply_recorded(
        &mut state,
        &mut record,
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
    );
    apply_recorded(
        &mut state,
        &mut record,
        event(
            EventKind::BotCreated,
            Author::User(owner),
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
        &mut state,
        &mut record,
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ),
    );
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
    let mut asked = approval_requested(chat, bot, computer, owner, run, approval);
    asked["reason"] = serde_json::json!("first_screen_use");
    asked["tool"] = serde_json::json!("screenshot");
    asked["lasting_scope"] = serde_json::json!("every action on this Bot's screen");
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            asked,
            6,
        ),
    );
    let mut decided = approval_decided(run, approval, true, owner);
    decided["lasting"] = serde_json::json!(true);
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            decided,
            7,
        ),
    );
    let screen_rule = Id::new();
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RuleAdded,
            Author::User(owner),
            owner,
            serde_json::json!({
                "rule": screen_rule,
                "bot": bot,
                "user": owner,
                "effect": "allow",
                "tool": "screenshot",
                "screen": true,
            }),
            8,
        ),
    );
    let plain_rule = Id::new();
    apply_recorded(
        &mut state,
        &mut record,
        acted_event(
            EventKind::RuleAdded,
            Author::User(owner),
            owner,
            serde_json::json!({
                "rule": plain_rule,
                "bot": bot,
                "user": owner,
                "effect": "allow",
                "tool": "screenshot",
            }),
            9,
        ),
    );

    assert!(
        state.screen_run_allowed(run),
        "the answer to the first screen use covers its run"
    );
    let tagged = state
        .rules
        .iter()
        .find(|rule| rule.rule == screen_rule)
        .unwrap();
    assert!(tagged.screen, "the consent's rule is tagged");
    let plain = state
        .rules
        .iter()
        .find(|rule| rule.rule == plain_rule)
        .unwrap();
    assert!(
        !plain.screen,
        "a rule that merely shares the tool name is no screen rule"
    );

    // A restart replays the same events into the same decisions.
    let mut rebuilt = State::default();
    for event in &record {
        rebuilt.apply(event).unwrap();
    }
    assert!(rebuilt.screen_run_allowed(run));
    assert_eq!(
        rebuilt
            .rules
            .iter()
            .map(|rule| (rule.rule, rule.screen))
            .collect::<Vec<_>>(),
        state
            .rules
            .iter()
            .map(|rule| (rule.rule, rule.screen))
            .collect::<Vec<_>>()
    );
}

#[test]
fn an_approval_must_name_its_runs_bot_and_chat() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let mut state = State::default();
    let created = |kind, data, seq| event(kind, Author::User(owner), data, seq);
    state
        .apply(&created(
            EventKind::ComputerCreated,
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&created(
            EventKind::BotCreated,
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
        .apply(&created(
            EventKind::ChatCreated,
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();
    let bot_author = Author::Bot(bot);
    let run_data = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": Id::new(),
    });
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot_author,
            owner,
            run_data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            bot_author,
            owner,
            run_data,
            5,
        ))
        .unwrap();
    let approval = Id::new();
    let action = Id::new();
    let requested = |named_bot: Id, named_chat: Id| {
        serde_json::json!({
            "approval": approval,
            "run": run,
            "bot": named_bot,
            "computer": computer,
            "chat": named_chat,
            "acting": owner,
            "action": action,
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
    };
    assert!(
        state
            .apply(&event(
                EventKind::ApprovalRequested,
                bot_author,
                requested(Id::new(), chat),
                6,
            ))
            .is_err(),
        "an approval for another Bot is refused"
    );
    assert!(
        state
            .apply(&event(
                EventKind::ApprovalRequested,
                bot_author,
                requested(bot, Id::new()),
                6,
            ))
            .is_err(),
        "an approval for another Chat is refused"
    );
    state
        .apply(&event(
            EventKind::ApprovalRequested,
            bot_author,
            requested(bot, chat),
            6,
        ))
        .unwrap();

    // The acting User answers; nobody else.
    let decided = serde_json::json!({
        "approval": approval,
        "run": run,
        "allow": true,
        "lasting": false,
        "user": Id::new(),
    });
    let other = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::ApprovalDecided,
                Author::User(other),
                other,
                decided,
                7,
            ))
            .is_err(),
        "only the acting User decides"
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::RuleAdded,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "rule": Id::new(),
                    "bot": Id::new(),
                    "user": owner,
                    "effect": "ask",
                    "tool": "shell",
                }),
                8,
            ))
            .is_err(),
        "a rule needs an existing Bot"
    );

    // An ambiguous approval is a guard, not a rule hit.
    let mut confused = requested(bot, chat);
    confused["approval"] = serde_json::json!(Id::new());
    confused["ambiguous"] = serde_json::json!(true);
    confused["rule"] = serde_json::json!(Id::new());
    assert!(
        state
            .apply(&event(
                EventKind::ApprovalRequested,
                bot_author,
                confused,
                9,
            ))
            .is_err(),
        "an ambiguous approval names no rule"
    );

    // First use never carries the ambiguity flag.
    let mut first_use = requested(bot, chat);
    first_use["approval"] = serde_json::json!(Id::new());
    first_use["reason"] = serde_json::json!("first_use_local");
    first_use["ambiguous"] = serde_json::json!(true);
    assert!(
        state
            .apply(&event(
                EventKind::ApprovalRequested,
                bot_author,
                first_use,
                10,
            ))
            .is_err(),
        "a first use is not an ambiguous rule ask"
    );
}

#[test]
fn an_approval_carries_the_directory_its_run_works_in() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut state = State::default();
    let created = |kind, data, seq| event(kind, Author::User(owner), data, seq);
    state
        .apply(&created(
            EventKind::ComputerCreated,
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&created(
            EventKind::BotCreated,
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
        .apply(&created(
            EventKind::ChatCreated,
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();

    let bot_author = Author::Bot(bot);
    // Queues one run, records the directory it works in when the run named
    // one, starts it, and asks for an approval inside it.
    let ask = |state: &mut State, run: Id, working_dir: Option<&str>, seq: i64| {
        let run_data = serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
        });
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                bot_author,
                owner,
                run_data.clone(),
                seq,
            ))
            .unwrap();
        if let Some(working_dir) = working_dir {
            state
                .apply(&acted_event(
                    EventKind::RunContext,
                    bot_author,
                    owner,
                    serde_json::json!({
                        "run": run,
                        "working_dir": working_dir,
                        "writable": true,
                    }),
                    seq + 1,
                ))
                .unwrap();
        }
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                bot_author,
                owner,
                run_data,
                seq + 2,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::ApprovalRequested,
                bot_author,
                owner,
                serde_json::json!({
                    "approval": Id::new(),
                    "run": run,
                    "bot": bot,
                    "computer": computer,
                    "chat": chat,
                    "acting": owner,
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
                }),
                seq + 3,
            ))
            .unwrap();
    };

    // A record from before runs named a directory has none to project.
    ask(&mut state, Id::new(), None, 4);
    assert_eq!(state.approvals[0].cwd, None);

    // The directory the run named is the one its card shows.
    ask(&mut state, Id::new(), Some("/work/logs"), 8);
    assert_eq!(
        state.approvals[1].cwd.as_deref(),
        Some("/work/logs"),
        "the card names where the run works"
    );
}

#[test]
fn a_rule_can_be_removed_by_its_bots_owner() {
    let owner = Id::new();
    let maker = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let rule = Id::new();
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
            1,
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
            2,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();
    // Another User made the rule; the Bot's owner removes it. The removal
    // names the remover, so it need not equal the maker.
    state
        .apply(&acted_event(
            EventKind::RuleAdded,
            Author::User(maker),
            maker,
            serde_json::json!({
                "rule": rule,
                "bot": bot,
                "user": maker,
                "effect": "ask",
                "tool": "shell",
            }),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RuleRemoved,
            Author::User(owner),
            owner,
            serde_json::json!({"rule": rule, "bot": bot, "user": owner}),
            5,
        ))
        .unwrap();
    assert!(state.rules.iter().all(|view| view.rule != rule));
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

#[test]
fn a_compaction_marks_the_message_its_span_ends_at() {
    let owner = Id::new();
    let bot = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, (author, text)) in [
        (4, (Author::User(owner), "first")),
        (5, (Author::Bot(bot), "second")),
        (6, (Author::User(owner), "third")),
    ] {
        state
            .apply(&acted_event(
                EventKind::MessageAdded,
                author,
                owner,
                message_added(chat, text, None),
                seq,
            ))
            .unwrap();
    }
    assert!(state.compaction(chat).is_none());
    state
        .apply(&acted_event(
            EventKind::ChatCompacted,
            Author::Bot(bot),
            owner,
            compaction(chat, bot, 5, "the first two"),
            7,
        ))
        .unwrap();

    let messages = state.messages_of(chat, None);
    assert_eq!(messages.len(), 3, "the record keeps every Message");
    assert_eq!(
        messages
            .iter()
            .map(|message| message.compacted)
            .collect::<Vec<_>>(),
        [Some(false), Some(true), Some(false)],
        "the boundary Message is the one the summary ends at"
    );
    assert_eq!(
        messages
            .iter()
            .map(|message| message.compacted_summary.as_deref())
            .collect::<Vec<_>>(),
        [None, Some("the first two"), None],
        "only the boundary Message carries the summary"
    );
    assert_eq!(
        state.compaction(chat).unwrap().up_to_seq,
        Seq::from_i64(5).unwrap()
    );

    // A later compaction advances the boundary; the earlier one stays in
    // the record but no longer marks a Message.
    state
        .apply(&acted_event(
            EventKind::ChatCompacted,
            Author::Bot(bot),
            owner,
            compaction(chat, bot, 6, "the first three"),
            8,
        ))
        .unwrap();
    assert_eq!(
        state.compaction(chat).unwrap().up_to_seq,
        Seq::from_i64(6).unwrap()
    );
    assert_eq!(
        state
            .messages_of(chat, None)
            .iter()
            .map(|message| message.compacted)
            .collect::<Vec<_>>(),
        [Some(false), Some(false), Some(true)]
    );
    assert_eq!(
        state
            .messages_of(chat, None)
            .iter()
            .map(|message| message.compacted_summary.as_deref())
            .collect::<Vec<_>>(),
        [None, None, Some("the first three")],
        "a later boundary moves the summary with it"
    );

    // A replay of the same events projects the same state.
    let mut replayed = State::default();
    bot_chat(&mut replayed, owner, bot, chat, computer);
    for (seq, (author, text)) in [
        (4, (Author::User(owner), "first")),
        (5, (Author::Bot(bot), "second")),
        (6, (Author::User(owner), "third")),
    ] {
        replayed
            .apply(&acted_event(
                EventKind::MessageAdded,
                author,
                owner,
                message_added(chat, text, None),
                seq,
            ))
            .unwrap();
    }
    for (seq, up_to_seq, summary) in [(7, 5, "the first two"), (8, 6, "the first three")] {
        replayed
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                owner,
                compaction(chat, bot, up_to_seq, summary),
                seq,
            ))
            .unwrap();
    }
    assert_eq!(
        replayed
            .messages_of(chat, None)
            .iter()
            .map(|message| (message.seq, message.compacted))
            .collect::<Vec<_>>(),
        state
            .messages_of(chat, None)
            .iter()
            .map(|message| (message.seq, message.compacted))
            .collect::<Vec<_>>()
    );
    assert_eq!(replayed.compaction(chat), state.compaction(chat));
}

#[test]
fn a_compaction_must_advance_the_chat_boundary() {
    let owner = Id::new();
    let bot = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    for (seq, text) in [(4, "first"), (5, "second")] {
        state
            .apply(&acted_event(
                EventKind::MessageAdded,
                Author::User(owner),
                owner,
                message_added(chat, text, None),
                seq,
            ))
            .unwrap();
    }
    let applied = |state: &mut State, data: serde_json::Value| {
        state
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                owner,
                data,
                6,
            ))
            .is_ok()
    };

    // The Chat must exist, name its own Bot, and end at one of its
    // Messages.
    assert!(!applied(&mut state, compaction(chat, Id::new(), 5, "x")));
    assert!(!applied(&mut state, compaction(chat, bot, 99, "x")));
    assert!(!applied(&mut state, compaction(Id::new(), bot, 5, "x")));
    // The Bot's own author and the Chat's owner acting for it are what
    // make a compaction: a User, or another acting User, writes none.
    assert!(
        !state
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::User(owner),
                owner,
                compaction(chat, bot, 5, "x"),
                6,
            ))
            .is_ok()
    );
    assert!(
        !state
            .apply(&acted_event(
                EventKind::ChatCompacted,
                Author::Bot(bot),
                Id::new(),
                compaction(chat, bot, 5, "x"),
                6,
            ))
            .is_ok()
    );
    assert!(applied(&mut state, compaction(chat, bot, 5, "x")));
    // A boundary only moves forward.
    assert!(!applied(&mut state, compaction(chat, bot, 5, "again")));
    assert!(!applied(&mut state, compaction(chat, bot, 4, "back")));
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

#[test]
fn a_group_compaction_belongs_to_its_thread() {
    let owner = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
                "role": "post",
            }),
            5,
        ))
        .unwrap();
    let root = Id::new();
    let reply = Id::new();
    for (id, text, reply_to, seq) in [(root, "root", None, 6), (reply, "reply", Some(root), 7)] {
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": id,
                    "chat": group,
                    "text": text,
                    "reply_to": reply_to,
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&acted_event(
            EventKind::ChatCompacted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "chat": group,
                "thread": root,
                "bot": bot,
                "up_to_seq": Seq::from_i64(7).unwrap(),
                "summary": "the first exchange",
            }),
            8,
        ))
        .unwrap();
    assert!(state.compaction(group).is_none());
    assert_eq!(
        state.thread_compaction(group, root, bot).unwrap().up_to_seq,
        Seq::from_i64(7).unwrap()
    );
    let other = a_bot(&mut state, owner, 9);
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "bot", "id": other},
                "role": "post",
            }),
            10,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ChatCompacted,
            Author::Bot(other),
            owner,
            serde_json::json!({
                "chat": group,
                "thread": root,
                "bot": other,
                "up_to_seq": Seq::from_i64(7).unwrap(),
                "summary": "the other Bot's first exchange",
            }),
            11,
        ))
        .unwrap();
    assert_eq!(
        state
            .thread_compaction(group, root, other)
            .unwrap()
            .up_to_seq,
        Seq::from_i64(7).unwrap()
    );
    assert_eq!(
        state.thread_compaction(group, root, bot).unwrap().summary,
        "the first exchange"
    );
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
fn a_queued_run_waits_its_turn() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (first, second) = (Id::new(), Id::new());
    let command = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);
    for (seq, run) in [(4, first), (5, second)] {
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                bot,
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot_id,
                    "command": command,
                    "message": Id::new(),
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::RunStarted,
            bot,
            serde_json::json!({
                "run": first,
                "chat": chat,
                "bot": bot_id,
                "command": command,
                "message": Id::new(),
            }),
            6,
        ))
        .unwrap();

    let first = &state.runs[&first];
    assert_eq!(first.status, RunStatus::Running);
    assert_eq!(first.seq, Seq::from_i64(4).unwrap());
    let active = state.active_runs(bot_id);
    assert_eq!(
        active.iter().map(|run| run.seq).collect::<Vec<_>>(),
        [Seq::from_i64(4).unwrap(), Seq::from_i64(5).unwrap()]
    );
    assert_eq!(active[1].status, RunStatus::Queued);

    // A run queued for a Chat the record does not hold cannot be placed.
    let orphan = event(
        EventKind::RunQueued,
        bot,
        serde_json::json!({
            "run": Id::new(),
            "chat": Id::new(),
            "bot": bot_id,
            "command": command,
            "message": Id::new(),
        }),
        7,
    );
    assert!(state.apply(&orphan).is_err());
}

#[test]
fn an_old_record_without_a_queued_event_still_replays() {
    // A record written before runs were queued holds only the start event;
    // the run it starts must still appear after a replay.
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (run, command, message) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            message_added(chat, "hello", None),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::RunStarted,
            Author::Bot(bot_id),
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot_id,
                "command": command,
                "message": message,
            }),
            5,
        ))
        .unwrap();

    let view = state.runs.get(&run).unwrap();
    assert_eq!(view.status, RunStatus::Running);
    assert_eq!(view.seq, Seq::from_i64(5).unwrap());
    assert_eq!(state.active_runs(bot_id), vec![view]);
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(run)),
        "an old record's started run makes its Chat work"
    );

    state
        .apply(&event(
            EventKind::RunFinished,
            Author::Bot(bot_id),
            serde_json::json!({"run": run, "status": "failed"}),
            6,
        ))
        .unwrap();
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Failed, None),
        "an old record's failed run leaves its Chat failed"
    );
}

#[test]
fn a_chat_projects_the_state_of_its_runs() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (first, second, third) = (Id::new(), Id::new(), Id::new());
    let first_ask = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Idle, None),
        "a new Chat follows no run"
    );

    // Queueing makes the Chat work, and the oldest queued run is the one
    // it follows.
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot_id,
        owner,
        run_data(chat, bot_id, first),
        4,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first))
    );
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot_id,
        owner,
        run_data(chat, bot_id, second),
        5,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first)),
        "a second queued run waits behind the first"
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, first),
        6,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first))
    );

    // An approval makes the Chat wait; allowing it resumes the work.
    apply_run(
        &mut state,
        EventKind::ApprovalRequested,
        bot_id,
        owner,
        approval_requested(chat, bot_id, computer, owner, first, first_ask),
        7,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(first))
    );
    apply_decision(
        &mut state,
        owner,
        approval_decided(first, first_ask, true, owner),
        8,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first))
    );

    // The next queued run is followed once the first ends.
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(first, "succeeded"),
        9,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(second))
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, second),
        10,
    );
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(second, "failed"),
        11,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Failed, None),
        "a failed latest run leaves the Chat failed"
    );

    // A new run clears the failure as soon as it queues.
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot_id,
        owner,
        run_data(chat, bot_id, third),
        12,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(third))
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, third),
        13,
    );
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(third, "succeeded"),
        14,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Idle, None),
        "a succeeded latest run leaves the Chat idle"
    );
}

#[test]
fn a_screen_handoff_generation_is_rebuilt_from_the_record() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    let mut events = Vec::new();
    let mut apply = |state: &mut State, event: Event| {
        state.apply(&event).unwrap();
        events.push(event);
    };
    // The Space's own events first, so the replay below rebuilds the same
    // Bot and Computer the generations name.
    apply(
        &mut state,
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::BotCreated,
            Author::User(owner),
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
    apply(
        &mut state,
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": Id::new(), "chat": chat, "text": "look"}),
            4,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            6,
        ),
    );
    assert_eq!(state.screen_generation(computer, bot), 0);
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "a run that never looked has no stale picture"
    );

    // A claim and a release are two control transitions of the same
    // screen.
    let control = |action: &str, seq: i64| {
        acted_event(
            EventKind::ScreenControl,
            Author::User(owner),
            owner,
            serde_json::json!({
                "session": "session-1",
                "bot": bot,
                "controller": owner,
                "action": action,
            }),
            seq,
        )
    };
    apply(&mut state, control("claimed", 7));
    assert_eq!(state.screen_generation(computer, bot), 1);
    apply(&mut state, control("released", 8));
    assert_eq!(state.screen_generation(computer, bot), 2);

    // A successful built-in screenshot records the generation its picture
    // was taken at, and the reply after it binds the look the Model now
    // decides from.
    let reply = |decision: Option<u64>, seq: i64| {
        acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": decision,
            }),
            seq,
        )
    };
    let started = |action: Id, tool: &str, decision: Option<u64>, seq: i64| {
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": decision,
            }),
            seq,
        )
    };
    let finished = |action: Id, tool: &str, image: Option<&str>, seq: i64| {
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
                "status": "succeeded",
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": image,
            }),
            seq,
        )
    };
    // The first decision saw no picture; its reply takes the first one.
    apply(&mut state, reply(None, 9));
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "a decision bound to no picture has no observation to be stale"
    );
    let first = Id::new();
    apply(&mut state, started(first, "screenshot", None, 10));
    apply(
        &mut state,
        finished(first, "screenshot", Some("digest"), 11),
    );
    // Only the next Model request binds the picture the screenshot took.
    apply(&mut state, reply(Some(2), 12));
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "the next decision binds the picture at the generation it was taken"
    );

    // A handoff after the picture makes it stale; another action's
    // picture never is a look at the screen.
    apply(&mut state, control("claimed", 13));
    assert!(state.screen_observation_is_stale(run, computer, bot));
    let read = Id::new();
    apply(&mut state, started(read, "read_file", Some(2), 14));
    apply(&mut state, finished(read, "read_file", Some("other"), 15));
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "only the built-in screenshot observes the screen"
    );
    // A screenshot the same reply takes does not refresh the decision it
    // was made without: only a later Model request binds the new look.
    let second = Id::new();
    apply(&mut state, started(second, "screenshot", Some(2), 16));
    apply(
        &mut state,
        finished(second, "screenshot", Some("fresh"), 17),
    );
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "the reply's own screenshot does not move the binding"
    );
    apply(&mut state, reply(Some(3), 18));
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "a later decision binds the fresh look"
    );

    // The release after that decision is the last change of control: the
    // picture the run held is stale, and the resume that ends the wait
    // moves no generation of its own. The Computer heard the release's
    // count with its control notice, so both judge an action by the same
    // number.
    apply(&mut state, control("released", 19));
    assert_eq!(state.screen_generation(computer, bot), 4);
    apply(
        &mut state,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control", "decision": 3}),
            20,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            21,
        ),
    );
    assert_eq!(
        state.screen_generation(computer, bot),
        4,
        "a resume moves no generation: only control transitions do"
    );
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "the release moved the generation past the old picture"
    );

    // The resumed run looks again, and a later decision binds that look.
    let third = Id::new();
    apply(&mut state, started(third, "screenshot", Some(3), 22));
    apply(
        &mut state,
        finished(third, "screenshot", Some("after resume"), 23),
    );
    apply(&mut state, reply(Some(4), 24));
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "the last change of control is behind the fresh picture"
    );

    // A move counts its control end against the screen the Bot left.
    let other = Id::new();
    apply(
        &mut state,
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": other,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/other",
            }),
            25,
        ),
    );
    let left = state.screen_generation(computer, bot);
    let arrived = state.screen_generation(other, bot);
    apply(
        &mut state,
        event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": bot, "from": computer, "to": other}),
            26,
        ),
    );
    apply(&mut state, control("moved", 27));
    assert_eq!(
        state.screen_generation(computer, bot),
        left + 1,
        "the end belongs to the screen the Bot left"
    );
    assert_eq!(
        state.screen_generation(other, bot),
        arrived,
        "the screen the Bot arrived on had no handoff"
    );

    // Replaying the same events derives the same generations at every
    // point.
    let mut replayed = State::default();
    for event in &events {
        replayed.apply(event).unwrap();
    }
    for pair in [(computer, bot), (other, bot)] {
        assert_eq!(
            replayed.screen_generation(pair.0, pair.1),
            state.screen_generation(pair.0, pair.1)
        );
    }
    assert!(replayed.screen_observation_is_stale(run, computer, bot));
}

#[test]
fn a_refused_input_leaves_a_requirement_the_record_replays_and_a_picture_ends() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    let mut events = Vec::new();
    let mut apply = |state: &mut State, event: Event| {
        state.apply(&event).unwrap();
        events.push(event);
    };
    apply(
        &mut state,
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::BotCreated,
            Author::User(owner),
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
    apply(
        &mut state,
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            4,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    // The run's first decision binds the generation the request began at.
    state.begin_decision(run, computer, bot);
    assert_eq!(state.run_decision(run), Some(0));
    assert!(!state.screen_input_is_stale(run, computer, bot));

    // Dispatch refuses an input whose screen moved past that decision and
    // records the requirement with the result.
    let click = Id::new();
    apply(
        &mut state,
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": click,
                "tool": "left_click",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": 0,
            }),
            6,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": click,
                "tool": "left_click",
                "server": null,
                "status": "failed",
                "output": "the screen changed while this action was ready",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": null,
                "observation_required": true,
            }),
            7,
        ),
    );
    assert!(
        state.observation_required(run),
        "the record says the run owes a fresh screenshot"
    );
    // Asking the Model again keeps the picture-less baseline and does not
    // end the requirement.
    state.begin_decision(run, computer, bot);
    assert_eq!(state.run_decision(run), Some(0));
    assert!(
        state.screen_input_is_stale(run, computer, bot),
        "a new decision without a picture is not a look at the screen"
    );

    // A failed screenshot clears nothing.
    let failed = Id::new();
    apply(
        &mut state,
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "action": failed,
                "tool": "screenshot",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": 0,
            }),
            8,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "action": failed,
                "tool": "screenshot",
                "server": null,
                "status": "failed",
                "output": "no display",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": null,
            }),
            9,
        ),
    );
    state.begin_decision(run, computer, bot);
    assert!(
        state.observation_required(run),
        "a failed screenshot is no observation"
    );

    // A successful built-in screenshot recorded with its picture ends the
    // requirement when the next decision binds it.
    let picture = Id::new();
    apply(
        &mut state,
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 3,
                "action": picture,
                "tool": "screenshot",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": 0,
            }),
            10,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 3,
                "action": picture,
                "tool": "screenshot",
                "server": null,
                "status": "succeeded",
                "output": "screenshot",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": "digest",
                "observation_required": true,
            }),
            11,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 3,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": 0,
            }),
            12,
        ),
    );
    assert!(
        !state.observation_required(run),
        "the decision bound the fresh picture"
    );
    assert!(!state.screen_input_is_stale(run, computer, bot));

    // A replay derives the same requirement at the same points.
    let mut replayed = State::default();
    for (index, event) in events.iter().enumerate() {
        replayed.apply(event).unwrap();
        if index == 6 {
            assert!(
                replayed.observation_required(run),
                "the refusal's result replays the requirement"
            );
        }
    }
    assert!(
        !replayed.observation_required(run),
        "the replay ends it at the decision that bound the picture"
    );
    assert!(!replayed.screen_input_is_stale(run, computer, bot));
}

#[test]
fn a_screenshot_that_lands_after_a_handoff_keeps_the_look_it_took() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot,
        owner,
        run_data(chat, bot, run),
        4,
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot,
        owner,
        run_data(chat, bot, run),
        5,
    );
    let control = |action: &str, seq: i64| {
        acted_event(
            EventKind::ScreenControl,
            Author::User(owner),
            owner,
            serde_json::json!({
                "session": "session-1",
                "bot": bot,
                "controller": owner,
                "action": action,
            }),
            seq,
        )
    };
    state.apply(&control("claimed", 6)).unwrap();
    state.apply(&control("released", 7)).unwrap();
    // The decision saw no picture; its screenshot starts at generation 2.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": null,
            }),
            8,
        ))
        .unwrap();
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
                "decision": null,
            }),
            9,
        ))
        .unwrap();
    // The result lands after another handoff, at generation 3.
    state.apply(&control("claimed", 10)).unwrap();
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
                "image": "digest",
            }),
            11,
        ))
        .unwrap();
    // The next request binds the look the run took (generation 2), not the
    // generation its result landed at (3): the picture is stale.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": 2,
            }),
            12,
        ))
        .unwrap();
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "the delayed result keeps the generation the screenshot started at"
    );
}

#[test]
fn a_decision_without_a_picture_binds_the_generation_it_started_at() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    let mut events = Vec::new();
    let mut apply = |state: &mut State, event: Event| {
        state.apply(&event).unwrap();
        events.push(event);
    };
    apply(
        &mut state,
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::BotCreated,
            Author::User(owner),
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
    apply(
        &mut state,
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": Id::new(), "chat": chat, "text": "click it"}),
            4,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            6,
        ),
    );

    // The run's first Model decision begins with no picture and no
    // handoff yet: the generation it starts at is the one its reply is
    // judged against.
    state.begin_decision(run, computer, bot);
    assert_eq!(state.run_decision(run), Some(0));
    assert!(!state.screen_observation_is_stale(run, computer, bot));

    // The User takes the screen, changes it, and gives it back while the
    // Model prepares the reply: the reply was decided from a screen that
    // changed hands.
    for (action, seq) in [("claimed", 7), ("released", 8)] {
        apply(
            &mut state,
            acted_event(
                EventKind::ScreenControl,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "session": "session-1",
                    "bot": bot,
                    "controller": owner,
                    "action": action,
                }),
                seq,
            ),
        );
    }
    assert_eq!(state.screen_generation(computer, bot), 2);
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "a handoff during the request makes the decision stale"
    );

    // The reply records the binding it was decided at, so a restart that
    // replays the record judges the same reply against the same screen.
    apply(
        &mut state,
        acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": 0,
            }),
            9,
        ),
    );
    let mut replayed = State::default();
    for event in &events {
        replayed.apply(event).unwrap();
    }
    assert_eq!(replayed.run_decision(run), Some(0));
    assert!(
        replayed.screen_observation_is_stale(run, computer, bot),
        "the replay reads the reply's binding and calls it stale"
    );

    // A run whose screen never changed hands keeps today's behavior: its
    // first reply may act on the screen it decided from.
    let quiet = Id::new();
    replayed.begin_decision(quiet, computer, bot);
    assert_eq!(
        replayed.run_decision(quiet),
        Some(2),
        "a decision made after the handoff binds the generation it starts at"
    );
    assert!(
        !replayed.screen_observation_is_stale(quiet, computer, bot),
        "no later handoff leaves the decision fresh"
    );
}

#[test]
fn a_run_that_stands_aside_waits_and_resumes_from_the_record() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": "look at the screen",
            }),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            6,
        ))
        .unwrap();

    // The screen belongs to a User: the run stands aside with no action.
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control"}),
            7,
        ))
        .unwrap();
    let view = &state.runs[&run];
    assert_eq!(view.status, RunStatus::Waiting);
    assert_eq!(
        view.waiting.as_ref().map(|wait| wait.reason),
        Some(neha::record::RunWaitReason::Control)
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(run))
    );
    assert_eq!(
        state.chats[&chat].waiting.as_ref().map(|wait| wait.reason),
        Some(neha::record::RunWaitReason::Control),
        "the Chat view says why its run waits"
    );

    // Control was given back: the record ends the wait, and the run is
    // ready and carries the sentence its first request reads.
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
            8,
        ))
        .unwrap();
    assert_eq!(state.runs[&run].status, RunStatus::Running);
    assert!(state.runs[&run].waiting.is_none());
    assert!(state.is_recovering(&state.runs[&run]));
    assert!(state.is_handoff_resume(run));
    assert_eq!(
        state.take_resume_note(run),
        Some(AFTER_CONTROL_NOTE.to_owned())
    );
    assert_eq!(state.take_resume_note(run), None, "the note is read once");
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(run))
    );

    // A takeover request waits with its sentence and its identity, and a
    // decline ends the wait and leaves the run ready to continue.
    let request = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in to the bank, then tell me.",
                "request": request,
            }),
            9,
        ))
        .unwrap();
    let view = &state.runs[&run];
    assert_eq!(view.status, RunStatus::Waiting);
    assert_eq!(
        view.waiting.as_ref().and_then(|wait| wait.text.as_deref()),
        Some("Sign in to the bank, then tell me.")
    );
    assert_eq!(
        view.waiting.as_ref().and_then(|wait| wait.request),
        Some(request)
    );
    // An answer to another request of the run changes nothing.
    let error = state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in to the bank, then tell me.",
                "answer": "not_now",
                "request": Id::new(),
            }),
            10,
        ))
        .unwrap_err();
    assert_eq!(error, "a decline answers the request it names");
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in to the bank, then tell me.",
                "answer": "not_now",
                "request": request,
            }),
            11,
        ))
        .unwrap();
    let view = &state.runs[&run];
    assert_eq!(view.status, RunStatus::Running);
    assert_eq!(
        view.waiting.as_ref().and_then(|wait| wait.answer),
        Some(neha::record::TakeoverAnswer::NotNow)
    );
    state
        .apply(&acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "takeover_declined",
                "instruction": TAKEOVER_DECLINED_NOTE,
            }),
            12,
        ))
        .unwrap();
    assert!(state.runs[&run].waiting.is_none());
    assert_eq!(
        state.take_resume_note(run),
        Some(TAKEOVER_DECLINED_NOTE.to_owned())
    );

    // A wait cannot be recorded twice, and only the run's acting User
    // answers one.
    let second = state.runs[&run].clone();
    assert!(second.waiting.is_none());
    let error = state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in.",
                "answer": "not_now",
                "request": request,
            }),
            13,
        ))
        .unwrap_err();
    assert_eq!(error, "a declined takeover answers a request");
}

#[test]
fn a_waiting_chat_follows_its_oldest_approval() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (first, second) = (Id::new(), Id::new());
    let (first_ask, second_ask) = (Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    for (seq, run) in [(4, first), (5, second)] {
        apply_run(
            &mut state,
            EventKind::RunQueued,
            bot_id,
            owner,
            run_data(chat, bot_id, run),
            seq,
        );
    }

    // A waiting run does not hold the Bot's queue, so a later run starts
    // and asks for its own approval too.
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, first),
        6,
    );
    apply_run(
        &mut state,
        EventKind::ApprovalRequested,
        bot_id,
        owner,
        approval_requested(chat, bot_id, computer, owner, first, first_ask),
        7,
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, second),
        8,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(first)),
        "a waiting run wins over a working one"
    );
    apply_run(
        &mut state,
        EventKind::ApprovalRequested,
        bot_id,
        owner,
        approval_requested(chat, bot_id, computer, owner, second, second_ask),
        9,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(first)),
        "the oldest approval is the one the Chat waits on"
    );

    // Answering the first leaves the Chat waiting on the second.
    apply_decision(
        &mut state,
        owner,
        approval_decided(first, first_ask, true, owner),
        10,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(second))
    );

    // Denying the second ends it, and the allowed first run works on.
    apply_decision(
        &mut state,
        owner,
        approval_decided(second, second_ask, false, owner),
        11,
    );
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(second, "failed"),
        12,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first))
    );
}

#[test]
fn a_denied_run_leaves_a_failed_chat() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (run, approval) = (Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot_id,
        owner,
        run_data(chat, bot_id, run),
        4,
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, run),
        5,
    );
    apply_run(
        &mut state,
        EventKind::ApprovalRequested,
        bot_id,
        owner,
        approval_requested(chat, bot_id, computer, owner, run, approval),
        6,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(run))
    );

    // The answer and the run's failure are recorded together, so a reader
    // never sees a wait the User already answered.
    apply_decision(
        &mut state,
        owner,
        approval_decided(run, approval, false, owner),
        7,
    );
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(run, "failed"),
        8,
    );
    assert_eq!(chat_projection(&state, chat), (ChatStatus::Failed, None));
}

#[test]
fn a_chat_view_crosses_the_wire_with_its_state() {
    for (status, slug) in [
        (ChatStatus::Idle, "idle"),
        (ChatStatus::Working, "working"),
        (ChatStatus::Waiting, "waiting"),
        (ChatStatus::Failed, "failed"),
    ] {
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            serde_json::json!(slug)
        );
    }

    // A client written before the state existed reads a Chat as idle, and
    // an unknown state is an error rather than an idle Chat.
    let id = Id::new();
    let old = serde_json::json!({"id": id, "owner": Id::new(), "bot": Id::new()});
    let view: ChatView = serde_json::from_value(old).unwrap();
    assert_eq!(view.status, ChatStatus::Idle);
    assert_eq!(view.active_run, None);
    assert!(serde_json::from_str::<ChatStatus>("\"done\"").is_err());

    // The state a client receives is explicit, next to the old fields.
    let run = Id::new();
    let view = ChatView {
        id,
        owner: Id::new(),
        bot: Id::new(),
        status: ChatStatus::Working,
        active_run: Some(run),
        plan: Some(PlanProgress { done: 2, total: 5 }),
        waiting: None,
    };
    let value = serde_json::to_value(&view).unwrap();
    assert_eq!(value["id"], serde_json::json!(id));
    assert_eq!(value["status"], "working");
    assert_eq!(value["active_run"], serde_json::json!(run));
    assert_eq!(value["plan"], serde_json::json!({"done": 2, "total": 5}));
    // An old answer with no plan reads as a run that holds none.
    let old = serde_json::json!({
        "id": id,
        "owner": Id::new(),
        "bot": Id::new(),
        "status": "working",
        "active_run": run,
    });
    assert_eq!(serde_json::from_value::<ChatView>(old).unwrap().plan, None);
}

#[test]
fn a_later_failure_outlives_an_earlier_success() {
    // A waiting run does not hold the Bot's queue, so this order is
    // reachable: the first run waits for its approval, a later run starts
    // and succeeds, and only then is the first denied.
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (first, second, third) = (Id::new(), Id::new(), Id::new());
    let first_ask = Id::new();
    let mut live = State::default();
    bot_chat(&mut live, owner, bot_id, chat, computer);
    let mut record = Vec::new();

    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, first),
            4,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, first),
            5,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot_id),
            owner,
            approval_requested(chat, bot_id, computer, owner, first, first_ask),
            6,
        ),
    );
    assert_eq!(
        chat_projection(&live, chat),
        (ChatStatus::Waiting, Some(first))
    );

    // The newer run starts and succeeds while the first run waits.
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, second),
            7,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, second),
            8,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot_id),
            owner,
            run_finished(second, "succeeded"),
            9,
        ),
    );
    assert_eq!(
        chat_projection(&live, chat),
        (ChatStatus::Waiting, Some(first)),
        "the wait outranks the newer run"
    );

    // The first run is denied and fails. Its end is the latest event that
    // ended a run, so the Chat stays failed even though the run with the
    // larger queue cursor succeeded.
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            approval_decided(first, first_ask, false, owner),
            10,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot_id),
            owner,
            run_finished(first, "failed"),
            11,
        ),
    );
    assert_eq!(
        chat_projection(&live, chat),
        (ChatStatus::Failed, None),
        "the later failure keeps the Chat failed"
    );

    // A replay of the same record shows the same state.
    let mut replay = State::default();
    bot_chat(&mut replay, owner, bot_id, chat, computer);
    for event in &record {
        replay.apply(event).unwrap();
    }
    assert_eq!(chat_projection(&replay, chat), (ChatStatus::Failed, None));
    assert_eq!(replay.chats[&chat], live.chats[&chat]);

    // The next run clears the failure when it queues.
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, third),
            12,
        ),
    );
    assert_eq!(
        chat_projection(&live, chat),
        (ChatStatus::Working, Some(third))
    );
}

#[test]
fn the_chat_projection_reads_its_index_not_the_record_history() {
    // A record long enough that a projection walking the runs would visit
    // tens of thousands of them: 128 Chats, each with 20 finished runs.
    const CHATS: usize = 128;
    const RUNS: usize = 20;

    let owner = Id::new();
    let user = Author::User(owner);
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            user,
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    let mut seq = 1_i64;
    let mut chats: Vec<(Id, (ChatStatus, Option<Id>))> = Vec::with_capacity(CHATS);
    for index in 0..CHATS {
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                user,
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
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
                seq,
            ))
            .unwrap();
        seq += 1;
        state
            .apply(&event(
                EventKind::ChatCreated,
                user,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                seq,
            ))
            .unwrap();
        seq += 1;

        // Every Chat finishes 20 runs; an even Chat fails its last one.
        let mut last_ended = "succeeded";
        for run_index in 0..RUNS {
            let run = Id::new();
            apply_run(
                &mut state,
                EventKind::RunQueued,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            apply_run(
                &mut state,
                EventKind::RunStarted,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            let ended = if index % 2 == 0 && run_index + 1 == RUNS {
                "failed"
            } else {
                "succeeded"
            };
            apply_run(
                &mut state,
                EventKind::RunFinished,
                bot,
                owner,
                run_finished(run, ended),
                seq,
            );
            last_ended = ended;
            seq += 1;
        }

        // Two Chats end with a live run, so the index keeps one waiting
        // and one working run.
        let mut active = None;
        if index == 0 {
            let run = Id::new();
            apply_run(
                &mut state,
                EventKind::RunQueued,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            apply_run(
                &mut state,
                EventKind::RunStarted,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            apply_run(
                &mut state,
                EventKind::ApprovalRequested,
                bot,
                owner,
                approval_requested(chat, bot, computer, owner, run, Id::new()),
                seq,
            );
            seq += 1;
            active = Some((ChatStatus::Waiting, Some(run)));
        } else if index == 1 {
            let run = Id::new();
            apply_run(
                &mut state,
                EventKind::RunQueued,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            active = Some((ChatStatus::Working, Some(run)));
        }
        let expected = active.unwrap_or_else(|| {
            if last_ended == "failed" {
                (ChatStatus::Failed, None)
            } else {
                (ChatStatus::Idle, None)
            }
        });
        chats.push((chat, expected));
    }

    // The projection keeps one index entry per Chat and only the live
    // runs, not one entry per run the record ever held.
    assert_eq!(state.chat_runs.len(), CHATS);
    let mut live = 0;
    for (index, (chat, expected)) in chats.iter().enumerate() {
        let view = &state.chats[chat];
        assert_eq!(
            (view.status, view.active_run),
            *expected,
            "Chat {index} projects its state"
        );
        let runs = state.chat_runs.get(chat).unwrap();
        live += runs.waiting.len() + runs.working.len();
        assert_eq!(
            runs.failed,
            matches!(expected.0, ChatStatus::Failed),
            "the failure flag follows the latest ended run of Chat {index}"
        );
    }
    assert_eq!(live, 2, "the index keeps only the live runs");

    // The state comes from the index. With the run history gone, the same
    // Chats project the same state; a projection that walked the runs
    // would fall back to idle here.
    let before: Vec<(ChatStatus, Option<Id>)> = chats
        .iter()
        .map(|(chat, _)| (state.chats[chat].status, state.chats[chat].active_run))
        .collect();
    state.runs.clear();
    for (chat, _) in &chats {
        state.project_chat_view(*chat);
    }
    let after: Vec<(ChatStatus, Option<Id>)> = chats
        .iter()
        .map(|(chat, _)| (state.chats[chat].status, state.chats[chat].active_run))
        .collect();
    assert_eq!(before, after);
}

#[test]
fn a_move_changes_the_bots_computer() {
    let owner = Id::new();
    let (from, to, bot, chat) = (Id::new(), Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, from);
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": to,
                "owner": owner,
                "kind": "real",
                "workspace": "/home/ada/neha",
            }),
            4,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].computer, from);

    state
        .apply(&event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": bot, "from": from, "to": to}),
            5,
        ))
        .unwrap();

    assert_eq!(state.bots[&bot].computer, to);
    assert_eq!(state.bots[&bot].id, bot);
}

#[test]
fn a_moved_bot_must_exist() {
    let owner = Id::new();
    let mut state = State::default();
    let error = state
        .apply(&event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": Id::new(), "from": Id::new(), "to": Id::new()}),
            1,
        ))
        .unwrap_err();

    assert_eq!(error, "a moved Bot must exist");
}

#[test]
fn a_move_starts_from_the_bots_computer() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    let other = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": other,
                "owner": owner,
                "kind": "real",
                "workspace": "/home/ada/neha",
            }),
            4,
        ))
        .unwrap();

    let error = state
        .apply(&event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": bot, "from": other, "to": other}),
            5,
        ))
        .unwrap_err();

    assert_eq!(error, "a move starts from the Bot's Computer");
    assert_eq!(state.bots[&bot].computer, computer);
}

#[test]
fn a_move_goes_to_an_existing_computer() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    let missing = Id::new();

    let error = state
        .apply(&event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": bot, "from": computer, "to": missing}),
            4,
        ))
        .unwrap_err();

    assert_eq!(error, "a move goes to an existing Computer");
    assert_eq!(state.bots[&bot].computer, computer);
}

#[test]
fn a_created_bot_keeps_its_chosen_picture() {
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
            1,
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
                "picture": {"shape": "sparkle", "colour": "violet", "value": 20},
            }),
            2,
        ))
        .unwrap();

    assert_eq!(
        state.bots[&bot].picture,
        Some(neha::surface::BotPicture {
            shape: neha::surface::BotPictureShape::Sparkle,
            colour: neha::surface::BotPictureColour::Violet,
            value: Some(20),
        })
    );
}

#[test]
fn a_bot_rename_changes_only_its_name() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    assert_eq!(
        state.bots[&bot].name, "Scout",
        "the Bot keeps the name it was created with"
    );

    state
        .apply(&event(
            EventKind::BotRenamed,
            Author::User(owner),
            serde_json::json!({"bot": bot, "name": "Scout the Second"}),
            4,
        ))
        .unwrap();

    assert_eq!(state.bots[&bot].name, "Scout the Second");
    assert_eq!(state.bots[&bot].owner, owner);
    assert_eq!(state.bots[&bot].chat, chat);
}

#[test]
fn a_bot_access_change_projects_and_only_its_owner_writes_it() {
    let (mut state, owner, bot, _chat) = bot_state(1);

    state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
            4,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].access, BotAccess::Everyone);

    let other = Id::new();
    let error = state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(other),
            serde_json::json!({"bot": bot, "access": {"kind": "owner_only"}}),
            5,
        ))
        .unwrap_err();
    assert_eq!(error, "only a Bot's owner changes its access");
}

#[test]
fn a_chat_with_a_shared_bot_belongs_to_the_allowed_user_only() {
    let (mut state, owner, bot, _chat) = bot_state(1);
    let member = Id::new();
    state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
            4,
        ))
        .unwrap();
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(member),
            serde_json::json!({"chat": chat, "owner": member, "bot": bot}),
            5,
        ))
        .unwrap();
    assert_eq!(state.chats[&chat].owner, member);
    assert_eq!(state.chats[&chat].bot, bot);

    // One Chat for one User and Bot, however it is opened.
    let error = state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(member),
            serde_json::json!({"chat": Id::new(), "owner": member, "bot": bot}),
            6,
        ))
        .unwrap_err();
    assert_eq!(error, "a User has at most one Chat with a Bot");
}

#[test]
fn a_renamed_bot_must_exist() {
    let mut state = State::default();
    let error = state
        .apply(&event(
            EventKind::BotRenamed,
            Author::User(Id::new()),
            serde_json::json!({"bot": Id::new(), "name": "Scout"}),
            1,
        ))
        .unwrap_err();

    assert_eq!(error, "a renamed Bot must exist");
}

#[test]
fn a_bot_update_resets_the_choices_it_names() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let model = Id::new();
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    let user = Author::User(owner);
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({"bot": bot, "model": model, "thinking": "low"}),
            4,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].model, Some(model));
    assert_eq!(
        state.bots[&bot].thinking,
        Some(neha::surface::ThinkingLevel::Low)
    );

    // An old update without the reset fields never clears a choice.
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({"bot": bot, "grants": []}),
            5,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].model, Some(model));
    assert!(state.bots[&bot].thinking.is_some());

    // A reset names the one field it clears.
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({"bot": bot, "reset_model": true}),
            6,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].model, None);
    assert!(
        state.bots[&bot].thinking.is_some(),
        "a Model reset leaves the level alone"
    );

    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({"bot": bot, "reset_thinking": true}),
            7,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].thinking, None);
}

#[test]
fn a_bot_update_changes_only_what_it_names() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);

    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "full_access": true,
                "full_access_version": FULL_ACCESS_CONSENT_VERSION,
                "grants": ["/data/shared"],
            }),
            4,
        ))
        .unwrap();
    assert!(state.bots[&bot].full_access);
    assert_eq!(state.bots[&bot].grants, vec!["/data/shared".to_owned()]);

    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({"bot": bot, "grants": []}),
            5,
        ))
        .unwrap();
    assert!(
        state.bots[&bot].full_access,
        "an update leaves other fields"
    );
    assert!(state.bots[&bot].grants.is_empty());
}

#[test]
fn a_run_access_is_pinned_when_it_starts() {
    let owner = Id::new();
    let (computer, bot_id, chat) = (Id::new(), Id::new(), Id::new());
    let (run, command, message) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);
    let run_data = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot_id,
        "command": command,
        "message": message,
    });
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            run_data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&event(EventKind::RunStarted, bot, run_data, 5))
        .unwrap();
    state
        .apply(&event(
            EventKind::RunAccess,
            bot,
            serde_json::json!({
                "run": run,
                "full_access": false,
                "grants": ["/data/shared"],
            }),
            6,
        ))
        .unwrap();

    // A change to the Bot after the start applies to the next run.
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot_id,
                "full_access": true,
                "full_access_version": FULL_ACCESS_CONSENT_VERSION,
                "grants": ["/etc"],
            }),
            7,
        ))
        .unwrap();
    assert!(state.bots[&bot_id].full_access);
    assert_eq!(
        state.runs[&run].access,
        Some(AccessView {
            full_access: false,
            grants: vec!["/data/shared".to_owned()],
            cwd_writable: false,
        }),
        "the run keeps the access it started with"
    );

    // The access is recorded once, and only after the run starts.
    assert!(
        state
            .apply(&event(
                EventKind::RunAccess,
                bot,
                serde_json::json!({"run": run, "full_access": true, "grants": []}),
                8,
            ))
            .is_err(),
        "a run's access is recorded once"
    );
    assert!(
        state
            .apply(&event(
                EventKind::RunAccess,
                bot,
                serde_json::json!({"run": Id::new(), "full_access": true, "grants": []}),
                9,
            ))
            .is_err(),
        "a run's access needs a run that started"
    );
}

#[test]
fn a_full_access_from_an_old_record_replays_as_granted() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    let user = Author::User(owner);

    // A record written before the owner's answer was versioned never
    // widens access on replay: the Bot restores as granted.
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({"bot": bot, "full_access": true}),
            4,
        ))
        .unwrap();
    assert!(
        !state.bots[&bot].full_access,
        "an unversioned full access restores as granted"
    );

    // Only a versioned answer turns it on.
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({
                "bot": bot,
                "full_access": true,
                "full_access_version": FULL_ACCESS_CONSENT_VERSION + 1,
            }),
            5,
        ))
        .unwrap();
    assert!(
        !state.bots[&bot].full_access,
        "a consent this build does not know restores as granted"
    );
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({
                "bot": bot,
                "full_access": true,
                "full_access_version": FULL_ACCESS_CONSENT_VERSION,
            }),
            6,
        ))
        .unwrap();
    assert!(
        state.bots[&bot].full_access,
        "the versioned answer allows it"
    );
    state
        .apply(&event(
            EventKind::BotUpdated,
            user,
            serde_json::json!({"bot": bot, "full_access": false}),
            7,
        ))
        .unwrap();
    assert!(
        !state.bots[&bot].full_access,
        "turning it off needs no consent"
    );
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
fn an_old_hosted_computer_replays_as_exclusive_and_a_local_one_shared() {
    let owner = Id::new();
    let mut state = State::default();
    let hosted = Id::new();
    let local = Id::new();
    for (computer, kind) in [(hosted, "managed"), (local, "real")] {
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": kind,
                    "workspace": "/tmp/workspace",
                }),
                1,
            ))
            .unwrap();
    }
    assert_eq!(state.computers[&hosted].sharing, ComputerSharing::Exclusive);
    assert_eq!(state.computers[&local].sharing, ComputerSharing::Shared);
    assert_eq!(state.computers[&hosted].name, "Computer");
    assert!(!state.computers[&hosted].space);
}

#[test]
fn a_computer_update_changes_sharing() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
                "name": "Build Box",
                "sharing": "exclusive",
                "space": false,
            }),
            4,
        ))
        .unwrap();
    assert_eq!(
        state.computers[&computer].sharing,
        ComputerSharing::Exclusive
    );
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "shared"}),
            5,
        ))
        .unwrap();
    assert_eq!(state.computers[&computer].sharing, ComputerSharing::Shared);
}

#[test]
fn a_second_bot_on_an_exclusive_computer_is_refused_on_replay() {
    let owner = Id::new();
    let (computer, first, second) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, first, Id::new(), computer);
    let error = state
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
            4,
        ))
        .unwrap_err();
    assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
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

#[test]
fn a_space_computer_cannot_become_exclusive_on_replay() {
    let owner = Id::new();
    let computer = Id::new();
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
                "name": "Space Computer",
                "sharing": "shared",
                "space": true,
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "exclusive"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(error, "the Space Computer stays shared");
}

#[test]
fn a_computer_update_comes_from_its_owner_on_replay() {
    let owner = Id::new();
    let stranger = Id::new();
    let computer = Id::new();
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
                "name": "Box",
                "sharing": "exclusive",
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(stranger),
            serde_json::json!({"computer": computer, "sharing": "shared"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(error, "a Computer update comes from its owner");
}

#[test]
fn a_local_computer_cannot_change_sharing_on_replay() {
    let owner = Id::new();
    let computer = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/workspace",
            }),
            1,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "exclusive"}),
            2,
        ))
        .unwrap_err();
    assert_eq!(error, "only a Hosted Computer changes sharing");
}

#[test]
fn an_old_computer_kind_replays_as_the_current_name() {
    let owner = Id::new();
    let mut state = State::default();
    for (seq, recorded, expected) in [(1, "real", "local"), (2, "managed", "hosted")] {
        let computer = Id::new();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": recorded,
                    "workspace": "/tmp/workspace",
                }),
                seq,
            ))
            .unwrap();
        assert_eq!(state.computers[&computer].kind, expected, "{recorded}");
    }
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
fn a_memory_entry_projects_and_a_write_supersedes_what_it_replaces() {
    let (mut state, owner, bot, _chat) = bot_state(1);
    let rule = Id::new();
    let note = Id::new();
    // The owner's words gave a rule; the Bot wrote a note acting for the
    // owner. The note replaces the rule.
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                rule,
                bot,
                "rule",
                "owner",
                None,
                owner,
                false,
                owner,
                "Keep the deploy notes current.",
                &[],
            ),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                note,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "The deploy lives in eng/deploy.md.",
                &[rule],
            ),
            5,
        ))
        .unwrap();

    let memories = state.memories_of(bot);
    assert_eq!(memories.len(), 2);
    assert!(
        memories[0].superseded,
        "the replaced rule no longer applies"
    );
    assert_eq!(memories[0].superseded_by, Some(note));
    assert!(memories[1].superseded_by.is_none());
    assert_eq!(
        state.active_memories_of(bot).len(),
        1,
        "a replaced entry applies to nothing"
    );
    assert_eq!(
        state.memory_used(bot, MemoryKind::Note),
        "The deploy lives in eng/deploy.md.".len()
    );
    assert_eq!(state.memory_used(bot, MemoryKind::Rule), 0);
}

#[test]
fn a_memory_entry_removal_leaves_no_entry_behind() {
    let (mut state, owner, bot, _chat) = bot_state(1);
    let memory = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                memory,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "note",
                &[],
            ),
            4,
        ))
        .unwrap();
    // The owner removes any entry; the removal event is the owner's.
    state
        .apply(&acted_event(
            EventKind::MemoryRemoved,
            Author::User(owner),
            owner,
            serde_json::json!({"memory": memory}),
            5,
        ))
        .unwrap();

    assert!(state.memories.is_empty());
    assert!(state.active_memories_of(bot).is_empty());
}

#[test]
fn a_memory_write_replaces_only_entries_the_acting_user_can_remove() {
    let (mut state, owner, bot, _chat) = bot_state(1);
    let alice = Id::new();
    let bob = Id::new();
    // The Bot is shared, so another User may hold a Chat with it.
    state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Everyone;
    // A User's rule in that User's Chat; Bob acts for nobody.
    let chat = Id::new();
    let rule = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(alice),
            serde_json::json!({"chat": chat, "owner": alice, "bot": bot}),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            alice,
            memory_added(
                rule,
                bot,
                "rule",
                "user",
                Some(chat),
                alice,
                false,
                alice,
                "Alice's rule",
                &[],
            ),
            5,
        ))
        .unwrap();

    // Bob does not write in Alice's Chat; the owner replaces Alice's rule
    // with an owner entry. A refused write leaves the projection as it
    // was.
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                bob,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "user",
                    Some(chat),
                    bot,
                    true,
                    bob,
                    "replacement",
                    &[rule]
                ),
                6,
            ))
            .is_err()
    );
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                Id::new(),
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "replacement",
                &[rule],
            ),
            7,
        ))
        .unwrap();
    assert!(
        state
            .memories
            .iter()
            .any(|entry| entry.memory == rule && entry.superseded),
        "the owner's write replaced the rule"
    );
}

#[test]
fn a_memory_answer_projects_and_reads_by_its_call() {
    let (mut state, owner, bot, chat) = bot_state(1);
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
    // The Bot records the answer of its second step's first call.
    state
        .apply(&acted_event(
            EventKind::MemoryAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "call": "call-1",
                "answer": "{\"removed\": []}",
            }),
            5,
        ))
        .unwrap();

    assert_eq!(
        state.memory_answer(run, 2, "call-1"),
        Some("{\"removed\": []}")
    );
    assert_eq!(state.memory_answer(run, 2, "call-2"), None);
    assert_eq!(state.memory_answer(run, 1, "call-1"), None);

    // The run's Bot writes the answer, for the User the run acts for.
    let other = Id::new();
    let answer = |author: Author, acting: Id| {
        acted_event(
            EventKind::MemoryAnswered,
            author,
            acting,
            serde_json::json!({
                "run": run,
                "step": 3,
                "call": "call-3",
                "answer": "{}",
            }),
            6,
        )
    };
    assert!(state.apply(&answer(Author::User(owner), owner)).is_err());
    assert!(state.apply(&answer(Author::Bot(other), other)).is_err());
    assert!(state.apply(&answer(Author::Bot(bot), other)).is_err());
    // A duplicated answer is refused: one call answers once.
    assert!(state.apply(&answer(Author::Bot(bot), owner)).is_ok());
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAnswered,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 3,
                    "call": "call-3",
                    "answer": "{}",
                }),
                7,
            ))
            .is_err()
    );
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

#[test]
fn a_memory_entry_scope_follows_the_conversation() {
    let (mut state, owner, bot, chat) = bot_state(1);
    // The Bot is shared, so another User's Chat may exist.
    state.bots.get_mut(&bot).unwrap().access = neha::record::BotAccess::Everyone;
    // The owner writes owner entries; another User's entry lives in that
    // User's own Chat with the Bot.
    let note = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    note,
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    owner,
                    "owner's note",
                    &[],
                ),
                4,
            ))
            .is_ok()
    );

    let alice = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                alice,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "user",
                    Some(chat),
                    bot,
                    true,
                    alice,
                    "not Alice's Chat",
                    &[],
                ),
                5,
            ))
            .is_err(),
        "the owner's Chat is not the acting User's Chat"
    );

    let alice_chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(alice),
            serde_json::json!({"chat": alice_chat, "owner": alice, "bot": bot}),
            6,
        ))
        .unwrap();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                alice,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "user",
                    Some(alice_chat),
                    bot,
                    true,
                    alice,
                    "Alice's note",
                    &[],
                ),
                7,
            ))
            .is_ok()
    );
    // The owner does not write a user entry in Alice's Chat.
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                owner,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "user",
                    Some(alice_chat),
                    bot,
                    true,
                    owner,
                    "owner's user entry",
                    &[],
                ),
                8,
            ))
            .is_err()
    );
    // A non-owner never writes an owner entry.
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryAdded,
                Author::Bot(bot),
                alice,
                memory_added(
                    Id::new(),
                    bot,
                    "note",
                    "owner",
                    None,
                    bot,
                    true,
                    alice,
                    "Alice's owner entry",
                    &[],
                ),
                9,
            ))
            .is_err()
    );
}

#[test]
fn a_bot_removes_its_notes_but_never_a_rule() {
    let (mut state, owner, bot, _chat) = bot_state(1);
    let rule = Id::new();
    let note = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                rule,
                bot,
                "rule",
                "owner",
                None,
                owner,
                false,
                owner,
                "rule",
                &[],
            ),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                note,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "note",
                &[],
            ),
            5,
        ))
        .unwrap();

    // A Bot's removal of a rule is refused, even for its owner.
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryRemoved,
                Author::Bot(bot),
                owner,
                serde_json::json!({"memory": rule}),
                6,
            ))
            .is_err()
    );
    // The Bot removes its own note for the User it acts for.
    state
        .apply(&acted_event(
            EventKind::MemoryRemoved,
            Author::Bot(bot),
            owner,
            serde_json::json!({"memory": note}),
            7,
        ))
        .unwrap();
    assert!(state.memories.iter().all(|entry| entry.memory != note));
}

#[test]
fn a_memory_removal_belongs_to_a_user_who_may_clear_it() {
    let (mut state, owner, bot, _chat) = bot_state(1);
    let memory = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                memory,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "owner's note",
                &[],
            ),
            4,
        ))
        .unwrap();

    let stranger = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryRemoved,
                Author::User(stranger),
                stranger,
                serde_json::json!({"memory": memory}),
                5,
            ))
            .is_err(),
        "a stranger never removes another User's note"
    );
    state
        .apply(&acted_event(
            EventKind::MemoryRemoved,
            Author::User(owner),
            owner,
            serde_json::json!({"memory": memory}),
            6,
        ))
        .unwrap();
    assert!(state.memories.is_empty());
}

#[test]
fn a_replaced_memory_entry_cannot_be_removed() {
    let (mut state, owner, bot, _chat) = bot_state(1);
    let first = Id::new();
    let second = Id::new();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                first,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "first",
                &[],
            ),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAdded,
            Author::Bot(bot),
            owner,
            memory_added(
                second,
                bot,
                "note",
                "owner",
                None,
                bot,
                true,
                owner,
                "second",
                &[first],
            ),
            5,
        ))
        .unwrap();
    assert!(
        state
            .apply(&acted_event(
                EventKind::MemoryRemoved,
                Author::User(owner),
                owner,
                serde_json::json!({"memory": first}),
                6,
            ))
            .is_err(),
        "an entry that no longer applies cannot be removed"
    );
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
fn a_vault_request_waits_and_its_save_resumes_the_run() {
    let (mut state, owner, bot, chat) = vault_state();
    let run = Id::new();
    let request = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "site-api-key", None),
            5,
        ))
        .unwrap();

    let view = state
        .vault_requests
        .get(&request)
        .expect("a recorded request");
    assert_eq!(view.run, run);
    assert_eq!(view.kind, VaultKind::Secret);
    assert!(view.pending());
    assert_eq!(state.vault_requests_for(owner), vec![view]);
    assert_eq!(state.vault_requests_for(Id::new()).len(), 0);
    assert_eq!(state.runs[&run].status, RunStatus::Waiting);
    assert_eq!(state.runs[&run].vault_request, Some(request));
    assert_eq!(
        state.chats[&chat].status,
        ChatStatus::Waiting,
        "the Chat waits on the card"
    );
    assert!(!state.is_resumable(&state.runs[&run]));

    // The User saves the entry: the run continues, and the request waits
    // for the Bot's answer while it does not wait for the User.
    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                request,
                owner,
                "site-api-key",
                VaultBots::Chosen(vec![bot]),
                Some(request),
                None,
            ),
            6,
        ))
        .unwrap();
    let entry = state.vault_entry(request).expect("the saved entry");
    assert_eq!(entry.owner, owner);
    assert_eq!(entry.bots, VaultBots::Chosen(vec![bot]));
    assert!(state.vault_requests[&request].saved);
    assert_eq!(state.runs[&run].status, RunStatus::Running);
    assert_eq!(state.runs[&run].vault_request, Some(request));
    assert_eq!(
        state.saved_vault_request(run),
        state.vault_requests.get(&request)
    );
    assert_eq!(
        state.vault_request_for(run),
        state.vault_requests.get(&request)
    );
    assert_eq!(
        state.vault_requests_for(owner).len(),
        0,
        "a saved request is not pending"
    );
    assert!(
        state.is_resumable(&state.runs[&run]),
        "a saved request is what a run resumes from"
    );

    // The Bot records its answer and no longer waits.
    state
        .apply(&acted_event(
            EventKind::VaultAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-1",
                "answer": "Saved the Vault entry \"site-api-key\".",
            }),
            7,
        ))
        .unwrap();
    assert_eq!(
        state.vault_answer(run, 1, "call-1"),
        Some("Saved the Vault entry \"site-api-key\".")
    );
    assert_eq!(state.vault_answer(run, 2, "call-1"), None);
    assert!(state.vault_requests[&request].answered);
    assert_eq!(state.runs[&run].vault_request, None);
    assert_eq!(state.saved_vault_request(run), None);
    assert!(!state.is_resumable(&state.runs[&run]));
    assert_eq!(state.chats[&chat].status, ChatStatus::Working);
}

#[test]
fn a_vault_request_names_its_run_and_what_it_replaces() {
    let (mut state, owner, bot, chat) = vault_state();
    let run = Id::new();
    let other_run = Id::new();
    let request = Id::new();
    let existing = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    queue_run(&mut state, owner, bot, chat, other_run, 5);
    // The owner already holds the entry the request names.
    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(existing, owner, "site-api-key", VaultBots::All, None, None),
            6,
        ))
        .unwrap();
    let requested = |run: Id, request: Id, replace: Option<Id>| {
        vault_requested(request, run, chat, bot, owner, "site-api-key", replace)
    };
    // A request that names a taken name without replacing it, or replaces
    // an entry its owner does not hold, is refused.
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                requested(run, request, None),
                7,
            ))
            .is_err(),
        "the name is taken"
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                requested(run, request, Some(Id::new())),
                8,
            ))
            .is_err(),
        "the replacement names another entry"
    );
    // The same request twice, a request from another Bot, and a request
    // that names a run another Bot works are refused too.
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                requested(run, request, Some(existing)),
                9,
            ))
            .is_ok()
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                owner,
                requested(run, request, Some(existing)),
                10,
            ))
            .is_err(),
        "a request is recorded once"
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(Id::new()),
                owner,
                requested(other_run, Id::new(), Some(existing)),
                11,
            ))
            .is_err(),
        "another Bot writes no request of this run"
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRequested,
                Author::Bot(bot),
                Id::new(),
                vault_requested(Id::new(), other_run, chat, bot, owner, "other-key", None,),
                12,
            ))
            .is_err(),
        "the request names the User the run acts for"
    );
    assert_eq!(state.vault_requests.len(), 1);
    assert_eq!(state.runs[&other_run].status, RunStatus::Queued);

    // Saving over the taken name without the replacement is refused, and
    // so is a save that does not keep what its request asked for.
    let new = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultSaved,
                Author::User(owner),
                owner,
                vault_saved(
                    new,
                    owner,
                    "site-api-key",
                    VaultBots::All,
                    Some(request),
                    None
                ),
                13,
            ))
            .is_err()
    );
    let mut wrong_kind = vault_saved(
        new,
        owner,
        "site-api-key",
        VaultBots::All,
        Some(request),
        Some(existing),
    );
    wrong_kind["kind"] = serde_json::json!("key");
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultSaved,
                Author::User(owner),
                owner,
                wrong_kind,
                14,
            ))
            .is_err(),
        "a save keeps the kind its request asked for"
    );
    // The replacement the request named is the one the save removes.
    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                new,
                owner,
                "site-api-key",
                VaultBots::All,
                Some(request),
                Some(existing),
            ),
            15,
        ))
        .unwrap();
    assert!(
        state.vault_entry(existing).is_none(),
        "the old entry is gone"
    );
    assert!(state.vault_entry(new).is_some());
    assert_eq!(state.vault_entries_of(owner).len(), 1);
    assert_eq!(state.vault_count(owner), 1);
    assert_eq!(
        state
            .vault_entry_named(owner, "site-api-key")
            .unwrap()
            .entry,
        new
    );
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

#[test]
fn a_vault_use_is_only_recorded_for_a_known_bot_and_computer() {
    let (mut state, owner, bot, _chat) = vault_state();
    let computer = state.bots[&bot].computer;
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let used = |bot: Id, computer: Id| {
        acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
            5,
        )
    };

    assert!(state.apply(&used(bot, computer)).is_ok());
    assert!(state.vault_entry(entry).is_some(), "a use changes no entry");
    assert!(state.apply(&used(Id::new(), computer)).is_err());
    assert!(state.apply(&used(bot, Id::new())).is_err());
}

#[test]
fn a_vault_use_keeps_the_latest_use_of_an_entry() {
    let (mut state, owner, bot, _chat) = vault_state();
    let computer = state.bots[&bot].computer;
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let used_at = |at: i64, seq: i64| {
        let mut use_event = acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
            seq,
        );
        use_event.at = Timestamp::from_microseconds(at).unwrap();
        use_event
    };

    assert_eq!(
        state.vault_last_use(entry),
        None,
        "an entry that was never used has no last use"
    );
    state.apply(&used_at(1_000_000, 5)).unwrap();
    assert_eq!(
        state.vault_last_use(entry),
        Some((Timestamp::from_microseconds(1_000_000).unwrap(), bot))
    );
    // A later use replaces the earlier timestamp.
    state.apply(&used_at(2_000_000, 6)).unwrap();
    assert_eq!(
        state.vault_last_use(entry),
        Some((Timestamp::from_microseconds(2_000_000).unwrap(), bot))
    );
}

#[test]
fn removing_a_vault_entry_clears_its_last_use() {
    let (mut state, owner, bot, _chat) = vault_state();
    let computer = state.bots[&bot].computer;
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
            5,
        ))
        .unwrap();
    assert!(state.vault_last_use(entry).is_some());

    state
        .apply(&event(
            EventKind::VaultRemoved,
            Author::User(owner),
            serde_json::json!({"entry": entry}),
            6,
        ))
        .unwrap();

    assert_eq!(
        state.vault_last_use(entry),
        None,
        "a removed entry takes its use with it"
    );
}

#[test]
fn a_replacement_save_clears_the_replaced_entrys_last_use() {
    let (mut state, owner, bot, chat) = vault_state();
    let computer = state.bots[&bot].computer;
    let old = Id::new();
    let new = Id::new();
    let run = Id::new();
    let request = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(old, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    queue_run(&mut state, owner, bot, chat, run, 5);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "site-api-key", Some(old)),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": old, "bot": bot, "computer": computer}),
            7,
        ))
        .unwrap();
    assert!(state.vault_last_use(old).is_some());

    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                new,
                owner,
                "site-api-key",
                VaultBots::All,
                Some(request),
                Some(old),
            ),
            8,
        ))
        .unwrap();

    assert!(
        state.vault_entry(old).is_none(),
        "the old entry is replaced"
    );
    assert_eq!(
        state.vault_last_use(old),
        None,
        "a replaced-away entry leaves no history"
    );
    assert_eq!(
        state.vault_last_use(new),
        None,
        "the replacement was never used"
    );
    // The replacement starts its own history only when a Bot uses it.
    state
        .apply(&acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": new, "bot": bot, "computer": computer}),
            9,
        ))
        .unwrap();
    assert!(state.vault_last_use(new).is_some());
}

#[test]
fn a_use_of_a_removed_entry_leaves_no_last_use() {
    let (mut state, owner, bot, _chat) = vault_state();
    let computer = state.bots[&bot].computer;
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::VaultRemoved,
            Author::User(owner),
            serde_json::json!({"entry": entry}),
            5,
        ))
        .unwrap();
    assert!(state.vault_entry(entry).is_none());

    // A use admitted after the removal (between selection and audit) is
    // still evidence of the Computer's exposure, but it is not history for
    // an entry that no longer exists.
    state
        .apply(&acted_event(
            EventKind::VaultUsed,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry, "bot": bot, "computer": computer}),
            6,
        ))
        .unwrap();

    assert_eq!(state.vault_last_use(entry), None);
    assert!(
        state.vault_use_seen(entry, computer),
        "the Computer's exposure is still recorded"
    );
}

#[test]
fn a_vault_entry_is_removed_by_its_owner_alone() {
    let (mut state, owner, bot, _chat) = vault_state();
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let stranger = Id::new();
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRemoved,
                Author::User(stranger),
                stranger,
                serde_json::json!({"entry": entry}),
                5,
            ))
            .is_err(),
        "a stranger removes nothing"
    );
    // The Bot removes an entry for the User it acts for.
    state
        .apply(&acted_event(
            EventKind::VaultRemoved,
            Author::Bot(bot),
            owner,
            serde_json::json!({"entry": entry}),
            6,
        ))
        .unwrap();
    assert!(state.vault_entry(entry).is_none());
    assert!(state.vault_entries_of(owner).is_empty());
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultRemoved,
                Author::User(owner),
                owner,
                serde_json::json!({"entry": entry}),
                7,
            ))
            .is_err(),
        "a removed entry cannot be removed again"
    );
}

#[test]
fn a_declined_vault_request_clears_the_wait_and_answers_nothing() {
    let (mut state, owner, bot, chat) = vault_state();
    let run = Id::new();
    let request = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "site-api-key", None),
            5,
        ))
        .unwrap();
    let declined = |user: Id, seq: i64| {
        acted_event(
            EventKind::VaultDeclined,
            Author::User(user),
            user,
            serde_json::json!({"request": request, "run": run, "user": user}),
            seq,
        )
    };

    // Only the acting User declines, and only once.
    let stranger = Id::new();
    assert!(state.apply(&declined(stranger, 6)).is_err());
    state.apply(&declined(owner, 7)).unwrap();
    assert!(state.vault_requests[&request].declined);
    assert!(!state.vault_requests[&request].pending());
    assert_eq!(state.vault_requests_for(owner).len(), 0);
    assert_eq!(state.runs[&run].vault_request, None);
    assert!(state.apply(&declined(owner, 8)).is_err());
    // A declined request takes no answer.
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultAnswered,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "call": "call-1",
                    "answer": "no",
                }),
                9,
            ))
            .is_err()
    );
    // The Bot's own failed end decides what the run became.
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "failed", "error": "declined"}),
            10,
        ))
        .unwrap();
    assert_eq!(state.runs[&run].status, RunStatus::Failed);
    assert!(state.vault.is_empty(), "a decline saves no entry");
}

#[test]
fn a_vault_answer_needs_the_runs_bot_and_a_saved_request() {
    let (mut state, owner, bot, chat) = vault_state();
    let run = Id::new();
    let request = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            vault_requested(request, run, chat, bot, owner, "site-api-key", None),
            5,
        ))
        .unwrap();
    let answer = |author: Author, acting: Id, seq: i64| {
        acted_event(
            EventKind::VaultAnswered,
            author,
            acting,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-1",
                "answer": "waiting",
            }),
            seq,
        )
    };
    // The request is not saved yet, and only the run's Bot answers.
    assert!(state.apply(&answer(Author::Bot(bot), owner, 6)).is_err());
    assert!(state.apply(&answer(Author::User(owner), owner, 7)).is_err());
    assert!(
        state
            .apply(&answer(Author::Bot(Id::new()), owner, 8))
            .is_err()
    );
    assert_eq!(state.vault_answer(run, 1, "call-1"), None);

    // Once the User saved the entry, the Bot's answer lands.
    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            vault_saved(
                request,
                owner,
                "site-api-key",
                VaultBots::Chosen(vec![bot]),
                Some(request),
                None,
            ),
            9,
        ))
        .unwrap();
    state.apply(&answer(Author::Bot(bot), owner, 10)).unwrap();
    assert_eq!(state.vault_answer(run, 1, "call-1"), Some("waiting"));
    assert!(state.vault_requests[&request].answered);
    assert_eq!(state.runs[&run].vault_request, None);
}

#[test]
fn a_vault_call_without_a_card_still_records_its_answer() {
    let (mut state, owner, bot, chat) = vault_state();
    let run = Id::new();
    queue_run(&mut state, owner, bot, chat, run, 4);
    // `list_vault` and `forget_credential` answer without asking a card,
    // and so does a refused request.
    state
        .apply(&acted_event(
            EventKind::VaultAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "call-2",
                "answer": "The Vault holds no entry I may use.",
            }),
            5,
        ))
        .unwrap();
    assert_eq!(
        state.vault_answer(run, 1, "call-2"),
        Some("The Vault holds no entry I may use.")
    );
    assert_eq!(state.runs[&run].vault_request, None);
}

#[test]
fn a_vault_update_is_authored_by_its_owner() {
    let (mut state, owner, _bot, _chat) = vault_state();
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let before = state.vault_entry(entry).cloned().unwrap();
    let stranger = Id::new();
    let update = vault_updated(
        entry,
        owner,
        "Stolen key",
        "Never.",
        VaultBots::All,
        true,
        Some(Id::new()),
    );

    // The payload names the real owner, but the author is another User:
    // the record's author rule admits any User, so the projection decides.
    assert!(
        state
            .apply(&event(
                EventKind::VaultUpdated,
                Author::User(stranger),
                update.clone(),
                5,
            ))
            .is_err(),
        "a foreign author may not edit the owner's entry"
    );
    assert!(
        state
            .apply(&acted_event(
                EventKind::VaultUpdated,
                Author::User(stranger),
                stranger,
                update,
                6,
            ))
            .is_err(),
        "a foreign User acting for themselves may not edit it either"
    );
    assert_eq!(
        state.vault_entry(entry).unwrap(),
        &before,
        "a refused update leaves the metadata and the cursor as they were"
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

#[test]
fn a_vault_update_changes_what_the_user_reads_and_who_may_use_it() {
    let (mut state, owner, bot, _chat) = vault_state();
    let entry = Id::new();
    state
        .apply(&event(
            EventKind::VaultSaved,
            Author::User(owner),
            vault_saved(entry, owner, "site-api-key", VaultBots::All, None, None),
            4,
        ))
        .unwrap();
    let other_bot = Id::new();
    let sealed = Id::new();
    state
        .apply(&event(
            EventKind::VaultUpdated,
            Author::User(owner),
            vault_updated(
                entry,
                owner,
                "Production key",
                "Use it for deploys.",
                VaultBots::Chosen(vec![bot]),
                true,
                Some(sealed),
            ),
            5,
        ))
        .unwrap();

    let view = state.vault_entry(entry).expect("the edited entry");
    assert_eq!(view.label, "Production key");
    assert_eq!(view.hint, "Use it for deploys.");
    assert_eq!(view.bots, VaultBots::Chosen(vec![bot]));
    assert_eq!(view.kind, VaultKind::Secret, "the kind never changes");
    assert_eq!(view.name, "site-api-key", "the name never changes");
    assert_eq!(view.owner, owner);
    assert_eq!(
        view.sealed,
        Some(sealed),
        "a replacement selects the sealed generation it names"
    );
    assert_eq!(
        view.seq,
        Seq::from_i64(5).unwrap(),
        "the last change's cursor is what a client reads"
    );
    assert_eq!(
        state.usable_vault_entries(owner, bot).len(),
        1,
        "the new Bots decide the next action"
    );
    assert!(
        state.usable_vault_entries(owner, other_bot).is_empty(),
        "a Bot the edit no longer names may not use the entry"
    );

    // An update that names no entry, another User's entry, or an owner
    // that is no User is refused and changes nothing.
    let before = state.vault_entry(entry).cloned().unwrap();
    let stranger = Id::new();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(stranger),
            serde_json::json!({"display_name": "Eve", "is_admin": false}),
            6,
        ))
        .unwrap();
    for (data, seq) in [
        (
            vault_updated(
                Id::new(),
                owner,
                "Nowhere",
                "Nothing.",
                VaultBots::All,
                false,
                None,
            ),
            7,
        ),
        (
            vault_updated(
                entry,
                stranger,
                "Stolen",
                "Never.",
                VaultBots::All,
                false,
                None,
            ),
            8,
        ),
        (
            vault_updated(
                entry,
                Id::new(),
                "Unknown",
                "Nowhere.",
                VaultBots::All,
                false,
                None,
            ),
            9,
        ),
    ] {
        assert!(
            state
                .apply(&event(
                    EventKind::VaultUpdated,
                    Author::User(owner),
                    data,
                    seq,
                ))
                .is_err(),
            "a refused update leaves the projection as it was"
        );
    }
    assert_eq!(state.vault_entry(entry).unwrap(), &before);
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
