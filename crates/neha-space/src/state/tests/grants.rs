//! Computer Grant replay and per-Computer access tests.

use super::*;

fn create_computer(state: &mut State, owner: Id, kind: &str, seq: i64) -> Id {
    let id = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": id,
                "owner": owner,
                "kind": kind,
                "workspace": "/tmp/workspace",
                "name": "Computer",
            }),
            seq,
        ))
        .unwrap();
    id
}

fn create_bot(state: &mut State, owner: Id, computer: Id, seq: i64) -> Id {
    let id = Id::new();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": id,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": Id::new(),
            }),
            seq,
        ))
        .unwrap();
    id
}

fn apply_grant(
    state: &mut State,
    owner: Id,
    computer: Id,
    bot: Id,
    seq: i64,
) -> Result<(), String> {
    state.apply(&event(
        EventKind::ComputerGrantAdded,
        Author::User(owner),
        serde_json::json!({"computer": computer, "bot": bot}),
        seq,
    ))
}

fn ungrant(state: &mut State, owner: Id, computer: Id, bot: Id, seq: i64) {
    state
        .apply(&event(
            EventKind::ComputerGrantRemoved,
            Author::User(owner),
            serde_json::json!({"computer": computer, "bot": bot}),
            seq,
        ))
        .unwrap();
}

#[test]
fn a_grant_projects_and_revokes() {
    let owner = Id::new();
    let mut state = State::default();
    let home = create_computer(&mut state, owner, "local", 1);
    let laptop = create_computer(&mut state, owner, "local", 2);
    let bot = create_bot(&mut state, owner, home, 3);

    apply_grant(&mut state, owner, laptop, bot, 4).unwrap();
    assert!(state.has_computer_grant(laptop, bot));
    assert_eq!(state.granted_computers(bot), vec![laptop]);
    assert_eq!(state.granted_bots(laptop), vec![bot]);

    // A second add is idempotent.
    apply_grant(&mut state, owner, laptop, bot, 5).unwrap();
    assert_eq!(state.granted_computers(bot), vec![laptop]);

    ungrant(&mut state, owner, laptop, bot, 6);
    assert!(!state.has_computer_grant(laptop, bot));
}

#[test]
fn a_foreign_user_cannot_grant() {
    let owner = Id::new();
    let mut state = State::default();
    let home = create_computer(&mut state, owner, "local", 1);
    let laptop = create_computer(&mut state, owner, "local", 2);
    let bot = create_bot(&mut state, owner, home, 3);
    let error = apply_grant(&mut state, Id::new(), laptop, bot, 4).unwrap_err();
    assert!(error.contains("owner of both"), "{error}");
    assert!(!state.has_computer_grant(laptop, bot));
}

#[test]
fn a_hosted_computer_cannot_be_granted() {
    let owner = Id::new();
    let mut state = State::default();
    let home = create_computer(&mut state, owner, "local", 1);
    let hosted = create_computer(&mut state, owner, "hosted", 2);
    let bot = create_bot(&mut state, owner, home, 3);
    let error = apply_grant(&mut state, owner, hosted, bot, 4).unwrap_err();
    assert!(error.contains("Local Computer"), "{error}");
}

#[test]
fn an_exclusive_computer_refuses_a_second_user() {
    let owner = Id::new();
    let mut state = State::default();
    let first = Id::new();
    state
        .apply(&event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": first,
                "owner": owner,
                "kind": "local",
                "workspace": "/tmp/exclusive",
                "name": "Exclusive",
                "sharing": "exclusive",
            }),
            1,
        ))
        .unwrap();
    let other = create_computer(&mut state, owner, "local", 2);
    let home_bot = create_bot(&mut state, owner, first, 3);
    let guest = create_bot(&mut state, owner, other, 4);
    let error = apply_grant(&mut state, owner, first, guest, 5).unwrap_err();
    assert!(error.contains("exclusive"), "{error}");

    // A grant to the Bot that already lives there would be redundant.
    let error = apply_grant(&mut state, owner, first, home_bot, 6).unwrap_err();
    assert!(error.contains("Home Computer"), "{error}");
}

#[test]
fn deleting_a_bot_or_computer_removes_its_grants() {
    let owner = Id::new();
    let mut state = State::default();
    let home = create_computer(&mut state, owner, "local", 1);
    let laptop = create_computer(&mut state, owner, "local", 2);
    let bot = create_bot(&mut state, owner, home, 3);
    let chat = state.bots.get(&bot).unwrap().chat;
    let spare = create_bot(&mut state, owner, home, 4);

    // Deleting a Computer that holds only granted Bots is allowed.
    apply_grant(&mut state, owner, laptop, bot, 5).unwrap();
    let laptop2 = create_computer(&mut state, owner, "local", 6);
    apply_grant(&mut state, owner, laptop2, spare, 7).unwrap();
    state
        .apply(&event(
            EventKind::ComputerDeleted,
            Author::User(owner),
            serde_json::json!({"computer": laptop2}),
            8,
        ))
        .unwrap();
    assert!(!state.has_computer_grant(laptop2, spare));

    // Deleting the Bot removes its remaining Grant and its Chat.
    state
        .apply(&event(
            EventKind::BotDeleted,
            Author::User(owner),
            serde_json::json!({"bot": bot, "deleted_by": owner, "groups": []}),
            9,
        ))
        .unwrap();
    assert!(!state.has_computer_grant(laptop, bot));
    assert!(!state.chats.contains_key(&chat));
}

#[test]
fn moving_a_bot_onto_a_granted_computer_drops_the_grant_and_rehomes_access() {
    let owner = Id::new();
    let mut state = State::default();
    let home = create_computer(&mut state, owner, "local", 1);
    let laptop = create_computer(&mut state, owner, "local", 2);
    let bot = create_bot(&mut state, owner, home, 3);
    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "computer": laptop,
                "grants": ["/data/notes"],
            }),
            4,
        ))
        .unwrap();
    apply_grant(&mut state, owner, laptop, bot, 5).unwrap();
    assert!(state.has_computer_grant(laptop, bot));

    state
        .apply(&event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": bot, "from": home, "to": laptop}),
            6,
        ))
        .unwrap();
    let view = state.bots.get(&bot).unwrap();
    assert_eq!(view.computer, laptop);
    assert!(!state.has_computer_grant(laptop, bot));
    assert_eq!(view.grants, vec!["/data/notes".to_owned()]);
}

#[test]
fn an_update_without_a_computer_keeps_writing_home() {
    let owner = Id::new();
    let mut state = State::default();
    let home = create_computer(&mut state, owner, "local", 1);
    let laptop = create_computer(&mut state, owner, "local", 2);
    let bot = create_bot(&mut state, owner, home, 3);
    apply_grant(&mut state, owner, laptop, bot, 4).unwrap();

    state
        .apply(&event(
            EventKind::BotUpdated,
            Author::User(owner),
            serde_json::json!({"bot": bot, "grants": ["/data/home"]}),
            5,
        ))
        .unwrap();
    let view = state.bots.get(&bot).unwrap();
    assert_eq!(view.grants, vec!["/data/home".to_owned()]);
    assert_eq!(
        view.computer_access
            .get(&laptop)
            .map(|access| access.grants.clone())
            .unwrap_or_default(),
        Vec::<String>::new()
    );
}

#[test]
fn a_run_access_event_scopes_each_computer() {
    let owner = Id::new();
    let mut state = State::default();
    let home = create_computer(&mut state, owner, "local", 1);
    let laptop = create_computer(&mut state, owner, "local", 2);
    let bot = create_bot(&mut state, owner, home, 3);
    let chat = state.bots[&bot].chat;
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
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
            }),
            5,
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
                "command": Id::new(),
                "message": Id::new(),
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunAccess,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "full_access": false,
                "grants": ["/home/data"],
                "read_grants": [],
                "cwd_writable": false,
                "computers": [
                    {
                        "computer": home,
                        "full_access": false,
                        "grants": ["/home/data"],
                        "read_grants": [],
                        "cwd_writable": false,
                    },
                    {
                        "computer": laptop,
                        "full_access": true,
                        "grants": [],
                        "read_grants": ["/laptop/read"],
                        "cli_bridges": ["codex"],
                        "cwd_writable": false,
                    }
                ],
            }),
            7,
        ))
        .unwrap();
    let access = state.runs[&run].access.as_ref().unwrap();
    assert_eq!(
        access.access_for(home, home).grants,
        vec!["/home/data".to_owned()]
    );
    assert!(access.access_for(home, laptop).full_access);
    assert_eq!(
        access.access_for(home, laptop).read_grants,
        vec!["/laptop/read".to_owned()]
    );
    // A Bridge is per Computer: only the laptop carries the one the record
    // pinned, and the Home Computer never inherits it.
    assert_eq!(
        access.access_for(home, laptop).cli_bridges,
        std::collections::BTreeSet::from([neha::surface::CliBridge::Codex])
    );
    assert!(access.access_for(home, home).cli_bridges.is_empty());
    // A Computer the record never named gets no grants.
    let other = access.access_for(home, Id::new());
    assert!(!other.full_access);
    assert!(other.grants.is_empty());
}

#[test]
fn an_approval_may_name_a_granted_computer() {
    let owner = Id::new();
    let mut state = State::default();
    let home = create_computer(&mut state, owner, "local", 1);
    let laptop = create_computer(&mut state, owner, "local", 2);
    let bot = create_bot(&mut state, owner, home, 3);
    let chat = state.bots[&bot].chat;
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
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
            }),
            5,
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
                "command": Id::new(),
                "message": Id::new(),
            }),
            6,
        ))
        .unwrap();
    apply_grant(&mut state, owner, laptop, bot, 7).unwrap();
    let approval = Id::new();
    let data = super::approval_requested(chat, bot, laptop, owner, run, approval);
    state
        .apply(&acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot),
            owner,
            data,
            8,
        ))
        .unwrap();
    assert!(
        state
            .approvals
            .iter()
            .any(|view| view.approval == approval && view.computer == laptop)
    );
}
