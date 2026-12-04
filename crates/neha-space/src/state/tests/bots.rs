//! Bot lifecycle, move, update and access tests.

use super::*;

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
