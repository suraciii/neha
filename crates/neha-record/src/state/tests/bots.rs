//! Bot lifecycle, move, update and access tests.

use super::*;

#[test]
fn a_deleted_bot_keeps_its_used_workspace_folder() {
    let owner = Id::new();
    let home = Id::new();
    let scout = Id::new();
    let legacy = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": home,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/Laptop",
                "name": "Laptop",
                "sharing": "shared",
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": scout,
                "owner": owner,
                "name": "Scout",
                "computer": home,
                "chat": Id::new(),
                "workspace_dir": "Scout",
            }),
            2,
        ))
        .unwrap();
    assert!(state.used_bot_workspace_dirs.contains("scout"));
    // A historical Bot without a locked folder occupies its id as its folder.
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": legacy,
                "owner": owner,
                "name": "Legacy",
                "computer": home,
                "chat": Id::new(),
            }),
            3,
        ))
        .unwrap();
    assert!(state.used_bot_workspace_dirs.contains(&legacy.to_string()));

    // The tombstone outlives the Bot: its directory may still hold files.
    state
        .apply(&event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": scout, "deleted_by": owner, "groups": []}),
            4,
        ))
        .unwrap();
    assert!(!state.bots.contains_key(&scout));
    assert!(state.used_bot_workspace_dirs.contains("scout"));
}

#[test]
fn a_bot_workspace_folder_is_locked_at_creation_and_survives_rename_and_move() {
    let owner = Id::new();
    let home = Id::new();
    let other = Id::new();
    let bot = Id::new();
    let mut state = State::default();
    for (computer, seq, name) in [(home, 1, "Laptop"), (other, 2, "Other")] {
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "local",
                    "workspace": format!("/tmp/{name}"),
                    "name": name,
                    "sharing": "shared",
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": home,
                "chat": Id::new(),
                "workspace_dir": "Scout",
                "working_dir": "/home/ada/project",
            }),
            3,
        ))
        .unwrap();
    {
        let view = &state.bots[&bot];
        assert_eq!(view.workspace_dir.as_deref(), Some("Scout"));
        assert_eq!(view.effective_workspace_dir(), "Scout");
    }

    // A historical working-folder update neither sets nor clears the locked
    // folder name: the retired keys replay and are ignored.
    for (seq, data) in [
        (
            4,
            serde_json::json!({"bot": bot, "working_dir": "/home/ada/other"}),
        ),
        (
            5,
            serde_json::json!({"bot": bot, "clear_working_dir": true}),
        ),
    ] {
        state
            .apply(&event(
                EventKind::BotUpdated,
                Author::User(owner),
                data,
                seq,
            ))
            .unwrap();
        assert_eq!(state.bots[&bot].workspace_dir.as_deref(), Some("Scout"));
    }

    // A rename does not change the folder name the Bot locked.
    state
        .apply(&event(
            EventKind::BotRenamed,
            Author::User(owner),
            serde_json::json!({"bot": bot, "name": "Renamed"}),
            6,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].name, "Renamed");
    assert_eq!(state.bots[&bot].workspace_dir.as_deref(), Some("Scout"));

    // A move to another Computer keeps the folder name as well.
    state
        .apply(&event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": bot, "from": home, "to": other}),
            7,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].computer, other);
    assert_eq!(state.bots[&bot].workspace_dir.as_deref(), Some("Scout"));
}

#[test]
fn bot_workspace_folders_are_reserved_per_computer_and_follow_a_move() {
    let owner = Id::new();
    let first = Id::new();
    let second = Id::new();
    let third = Id::new();
    let one = Id::new();
    let two = Id::new();
    let mut state = State::default();
    for (computer, seq, name) in [
        (first, 1, "First"),
        (second, 2, "Second"),
        (third, 3, "Third"),
    ] {
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "local",
                    "workspace": format!("/tmp/{name}"),
                    "name": name,
                    "sharing": "shared",
                }),
                seq,
            ))
            .unwrap();
    }
    // Two Computers each lock their own `Scout` folder without colliding.
    for (bot, computer, seq) in [(one, first, 4), (two, second, 5)] {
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
                    "workspace_dir": "Scout",
                }),
                seq,
            ))
            .unwrap();
    }
    assert!(
        state
            .used_bot_workspace_dirs_for_computer(first)
            .contains("scout")
    );
    assert!(
        state
            .used_bot_workspace_dirs_for_computer(second)
            .contains("scout")
    );
    assert!(
        !state
            .used_bot_workspace_dirs_for_computer(third)
            .contains("scout")
    );
    assert!(state.used_bot_workspace_dirs.contains("scout"));

    // Moving a Bot to a free Computer reserves the folder there. The command
    // refuses a folder collision; the reducer deliberately accepts a recorded
    // BotMoved so an event from an N-1 writer remains replayable.
    state
        .apply(&event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": one, "from": first, "to": third}),
            7,
        ))
        .unwrap();
    assert!(
        state
            .used_bot_workspace_dirs_for_computer(third)
            .contains("scout")
    );
    // The folder the Bot left stays reserved on the Computer it left.
    assert!(
        state
            .used_bot_workspace_dirs_for_computer(first)
            .contains("scout")
    );

    // Deleting a Bot keeps its tombstone under its Computer.
    state
        .apply(&event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": one, "deleted_by": owner, "groups": []}),
            8,
        ))
        .unwrap();
    assert!(state.used_bot_workspace_dirs_by_computer[&third].contains("scout"));
    assert!(!state.bots.contains_key(&one));
    // A deleted Bot's folder stays reserved for the new-command path (which
    // refuses a same-named move). Replay itself stays tolerant: the reducer
    // records the committed legacy event rather than making a mixed-version
    // record unreadable.
    state
        .apply(&event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": two, "from": second, "to": third}),
            9,
        ))
        .unwrap();
    assert!(
        state
            .used_bot_workspace_dirs_for_computer(third)
            .contains("scout")
    );
}

#[test]
fn legacy_flat_folder_reservations_expand_over_existing_computers() {
    let owner = Id::new();
    let first = Id::new();
    let second = Id::new();
    let bot = Id::new();
    let mut state = State::default();
    for (computer, seq, name) in [(first, 1, "First"), (second, 2, "Second")] {
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "local",
                    "workspace": format!("/tmp/{name}"),
                    "name": name,
                    "sharing": "shared",
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": second,
                "chat": Id::new(),
                "workspace_dir": "Scout",
            }),
            3,
        ))
        .unwrap();
    // Simulate a pre-per-Computer record: only the flat reservation survived.
    state.used_bot_workspace_dirs_by_computer.clear();
    state.used_bot_workspace_dir_owners_by_computer.clear();
    state.reserve_legacy_bot_workspace_dirs();
    assert!(
        state
            .used_bot_workspace_dirs_for_computer(first)
            .contains("scout"),
        "the moved Bot's former Computer must stay reserved"
    );
    assert_eq!(
        state.workspace_folder_owner(first, "scout"),
        Some(bot),
        "the uniquely named live Bot can still return to its former folder"
    );
    // A new Bot cannot reuse the former folder.
    assert!(
        state
            .apply(&event(
                EventKind::BotCreated,
                Author::User(owner),
                serde_json::json!({
                    "bot": Id::new(),
                    "owner": owner,
                    "name": "Scout",
                    "computer": first,
                    "chat": Id::new(),
                    "workspace_dir": "Scout",
                }),
                4,
            ))
            .is_err(),
        "a legacy moved folder must refuse a new same-named Bot"
    );
}

#[test]
fn an_old_bot_moved_event_into_an_occupied_folder_still_replays() {
    let owner = Id::new();
    let first = Id::new();
    let second = Id::new();
    let one = Id::new();
    let two = Id::new();
    let mut state = State::default();
    for (computer, seq, name) in [(first, 1, "First"), (second, 2, "Second")] {
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "local",
                    "workspace": format!("/tmp/{name}"),
                    "name": name,
                    "sharing": "shared",
                }),
                seq,
            ))
            .unwrap();
    }
    for (bot, computer, seq) in [(one, first, 3), (two, second, 4)] {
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
                    "workspace_dir": "Scout",
                }),
                seq,
            ))
            .unwrap();
    }
    // Simulate an N-1 writer that left only the flat marker for the moving
    // Bot's source Computer.
    state
        .used_bot_workspace_dirs_by_computer
        .get_mut(&first)
        .unwrap()
        .remove("scout");
    state
        .used_bot_workspace_dir_owners_by_computer
        .get_mut(&first)
        .unwrap()
        .remove("scout");
    // An N-1 Pod's BotMove had no per-Computer collision check. Its event is
    // already committed, so the newer reducer must project it rather than
    // leaving the record unreadable; new commands still refuse the move.
    state
        .apply(&event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": one, "from": first, "to": second}),
            5,
        ))
        .unwrap();
    assert_eq!(state.bots[&one].computer, second);
    assert!(
        state
            .used_bot_workspace_dirs_for_computer(second)
            .contains("scout")
    );
    assert!(
        state.used_bot_workspace_dirs_by_computer[&first].contains("scout"),
        "a replaying move records the source Computer's flat reservation"
    );
    assert_eq!(
        state.used_bot_workspace_dir_owners_by_computer[&first].get("scout"),
        Some(&one)
    );
}

#[test]
fn a_hydrated_record_keeps_unclaimed_legacy_tombstones_per_computer() {
    let owner = Id::new();
    let computer = Id::new();
    let other = Id::new();
    let bot = Id::new();
    let mut state = State::default();
    for (id, seq, name) in [(computer, 1, "Laptop"), (other, 2, "Other")] {
        state
            .apply(&event(
                EventKind::ComputerCreated,
                Author::User(owner),
                serde_json::json!({
                    "computer": id,
                    "owner": owner,
                    "kind": "local",
                    "workspace": format!("/tmp/{name}"),
                    "name": name,
                    "sharing": "shared",
                }),
                seq,
            ))
            .unwrap();
    }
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
            3,
        ))
        .unwrap();
    // Hydration backfills the live Bot into the per-Computer map. A legacy
    // flat name no map claims is still a reservation on every Computer; a
    // name the map does claim belongs only to its Computer. This is also the
    // shape an N-1 writer leaves when it adds only the flat key.
    state.used_bot_workspace_dirs.insert("old-bot".to_owned());
    assert!(
        state
            .used_bot_workspace_dirs_for_computer(other)
            .contains("old-bot"),
        "a hydrated record keeps legacy names no map claims"
    );
    assert!(
        state
            .used_bot_workspace_dirs_for_computer(computer)
            .contains(&bot.to_string())
    );
    assert!(
        !state
            .used_bot_workspace_dirs_for_computer(other)
            .contains("scout"),
        "a name claimed by one Computer's map is free on another Computer"
    );
    assert!(
        !state
            .used_bot_workspace_dirs_for_computer(other)
            .contains(&bot.to_string()),
        "the live Bot's folder stays with its own Computer"
    );
}

#[test]
fn a_bot_recorded_without_a_workspace_folder_uses_its_id() {
    let owner = Id::new();
    let home = Id::new();
    let bot = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": home,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/Laptop",
                "name": "Laptop",
                "sharing": "shared",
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
                "computer": home,
                "chat": Id::new(),
            }),
            2,
        ))
        .unwrap();
    let view = &state.bots[&bot];
    assert_eq!(view.workspace_dir, None);
    assert_eq!(view.effective_workspace_dir(), bot.to_string());
    assert!(matches!(
        view.effective_workspace_dir(),
        std::borrow::Cow::Owned(_)
    ));
}

#[test]
fn a_historical_bot_update_with_cli_bridges_replays_cleanly() {
    let mut state = State::default();
    let owner = Id::new();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    // Historical `neha.bot.updated` records may still carry the retired
    // `cli_bridges` field; decoding and applying them must succeed cleanly.
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "cli_bridges": ["codex", "pi"],
            }),
            3,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "cli_bridges": ["codex"],
                "grants": ["/tmp/shared"],
            }),
            4,
        ))
        .unwrap();
    assert_eq!(state.bots[&bot].grants, vec!["/tmp/shared".to_owned()]);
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
    let mut state = ReplayState::default();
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
    assert!(state.page(page).is_none());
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
fn user_removal_cleans_named_bot_access_and_replays_idempotently() {
    let owner = Id::new();
    let departing = Id::new();
    let remaining = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
            1,
        ))
        .unwrap();
    a_user(&mut state, departing, 2);
    a_user(&mut state, remaining, 3);
    let shared = a_bot(&mut state, owner, 4);
    let last = a_bot(&mut state, owner, 6);
    let untouched = a_bot(&mut state, owner, 8);
    for (bot, users, seq) in [
        (shared, vec![remaining, departing], 10),
        (last, vec![departing], 11),
        (untouched, vec![remaining], 12),
    ] {
        state
            .apply(&event(
                EventKind::BotAccessChanged,
                Author::User(owner),
                serde_json::json!({"bot": bot, "access": {"kind": "named", "users": users}}),
                seq,
            ))
            .unwrap();
    }
    let untouched_before = state.bots[&untouched].clone();
    let before_removal = state.clone();
    let removal = event(
        EventKind::UserRemoved,
        Author::User(departing),
        serde_json::json!({"user": departing, "owner": owner}),
        13,
    );

    state.apply(&removal).unwrap();

    assert_eq!(
        state.bots[&shared].access,
        BotAccess::Named {
            users: vec![remaining]
        }
    );
    assert_eq!(state.bots[&last].access, BotAccess::OwnerOnly);
    assert_eq!(state.bots[&untouched], untouched_before);
    assert!(!state.users.contains_key(&departing));
    assert!(state.can_use_bot(shared, departing).is_none());

    let mut replayed = before_removal;
    replayed.apply(&removal).unwrap();
    assert_eq!(
        state, replayed,
        "the same removal replays deterministically"
    );

    let after_removal = state.clone();
    assert!(
        state
            .apply(&event(
                EventKind::UserRemoved,
                Author::User(departing),
                serde_json::json!({"user": departing, "owner": owner}),
                14,
            ))
            .is_err()
    );
    assert_eq!(state, after_removal, "a repeated removal changes nothing");
}

#[test]
fn stale_bot_access_changes_drop_departed_users_and_empty_access_becomes_owner_only() {
    let owner = Id::new();
    let first = Id::new();
    let second = Id::new();
    let departing = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Owner", "is_admin": true}),
            1,
        ))
        .unwrap();
    a_user(&mut state, first, 2);
    a_user(&mut state, second, 3);
    a_user(&mut state, departing, 4);
    let bot = a_bot(&mut state, owner, 5);
    state
        .apply(&event(
            EventKind::BotAccessChanged,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "access": {"kind": "named", "users": [second, departing, first]}
            }),
            7,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::UserRemoved,
            Author::User(departing),
            serde_json::json!({"user": departing, "owner": owner}),
            8,
        ))
        .unwrap();
    assert_eq!(
        state.bots[&bot].access,
        BotAccess::Named {
            users: vec![second, first]
        },
        "departure removes a named User from the middle without reordering"
    );
    let stale = event(
        EventKind::BotAccessChanged,
        Author::User(owner),
        serde_json::json!({
            "bot": bot,
            "access": {"kind": "named", "users": [second, departing, first]}
        }),
        9,
    );

    state.apply(&stale).unwrap();
    assert_eq!(
        state.bots[&bot].access,
        BotAccess::Named {
            users: vec![second, first]
        },
        "a stale share cannot restore the departed User or reorder the survivors"
    );

    let empty = event(
        EventKind::BotAccessChanged,
        Author::User(owner),
        serde_json::json!({
            "bot": bot,
            "access": {"kind": "named", "users": [departing]}
        }),
        10,
    );
    state.apply(&empty).unwrap();
    assert_eq!(state.bots[&bot].access, BotAccess::OwnerOnly);
    assert!(state.can_use_bot(bot, owner).is_some());
    assert!(state.can_use_bot(bot, departing).is_none());
    assert!(state.can_use_bot(bot, first).is_none());

    let after_empty = state.clone();
    state.apply(&empty).unwrap();
    assert_eq!(state, after_empty, "repeating the stale share is stable");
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
