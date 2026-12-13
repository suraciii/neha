//! Bot lifecycle, move, update and access tests.

use super::*;

#[test]
fn a_bot_update_bridges_cli_logins_per_computer() {
    let mut state = State::default();
    let owner = Id::new();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let computer = state.bots[&bot].computer;
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "cli_bridges": ["codex", "pi", "codex"],
            }),
            3,
        ))
        .unwrap();
    // The record holds a list; the projection keeps the set the daemon stages,
    // so one preset is staged once.
    assert_eq!(
        state.bots[&bot].computer_access[&computer].cli_bridges,
        std::collections::BTreeSet::from([
            neha::surface::CliBridge::Codex,
            neha::surface::CliBridge::Pi,
        ])
    );

    // An empty list removes every bridge.
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({"bot": bot, "cli_bridges": []}),
            4,
        ))
        .unwrap();
    assert!(
        state.bots[&bot].computer_access[&computer]
            .cli_bridges
            .is_empty()
    );

    // An update that names no bridges leaves the set unchanged.
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({"bot": bot, "cli_bridges": ["claude-code"]}),
            5,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({"bot": bot, "full_access": false}),
            6,
        ))
        .unwrap();
    assert_eq!(
        state.bots[&bot].computer_access[&computer].cli_bridges,
        std::collections::BTreeSet::from([neha::surface::CliBridge::ClaudeCode])
    );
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
    assert!(
        !state.chat_runs.contains_key(&chat),
        "a deleted Bot leaves no Chat Run guard behind"
    );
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
fn retained_chat_history_is_owner_only_but_acting_still_requires_bot_access() {
    let owner = Id::new();
    let member = Id::new();
    let stranger = Id::new();
    let mut state = State::default();
    a_user(&mut state, owner, 1);
    a_user(&mut state, member, 2);
    a_user(&mut state, stranger, 3);
    let bot = a_bot(&mut state, owner, 4);
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": bot, "access": {"kind": "everyone"}}),
            6,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(member),
            chat_created(chat, member, bot),
            7,
        ))
        .unwrap();
    assert!(state.owned_chat(chat, member).is_some());
    assert!(state.reads_chat(chat, member).is_some());

    state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({"bot": bot, "access": {"kind": "owner_only"}}),
            8,
        ))
        .unwrap();
    assert!(state.owned_chat(chat, member).is_some());
    assert!(state.reads_chat(chat, member).is_none());
    assert!(state.owned_chat(chat, owner).is_none());
    assert!(state.owned_chat(chat, stranger).is_none());
    assert!(state.reads_chat(chat, stranger).is_none());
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
                "picture": {"engine": "dice", "colour": "violet", "value": 20},
            }),
            2,
        ))
        .unwrap();

    assert_eq!(
        state.bots[&bot].picture,
        Some(neha::surface::BotPicture::Dice {
            colour: neha::surface::BotPictureColour::Violet,
            value: 20,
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
    assert!(
        state.bots[&bot].read_grants.is_empty(),
        "an update that names grants leaves read-only grants alone"
    );

    // A read-only grant is recorded and projected separately from the
    // read-write list, so a later write-grant update keeps it.
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({"bot": bot, "read_grants": ["/data/library"]}),
            6,
        ))
        .unwrap();
    assert_eq!(
        state.bots[&bot].read_grants,
        vec!["/data/library".to_owned()]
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
            cli_bridges: Default::default(),
            read_grants: Vec::new(),
            full_access: false,
            grants: vec!["/data/shared".to_owned()],
            cwd_writable: false,
            computers: Vec::new(),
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
