//! Entity materialization and hydration tests for the workspace-folder
//! tombstones.

use neha::id::Id;
use neha::record::{Author, Event, EventKind, KIND_VERSION};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::{Value, json};

use crate::commit::CommitPlan;
use crate::entities::dto::{BotDto, ENTITY_DTO_VERSION, SpaceSettingsDto};
use crate::entities::hydrate_hot_state;
use crate::projection::{BotRow, HotProjectionRows, SpaceSettingsRow};
use crate::state::{State, WakeupState};

fn event(kind: EventKind, author: Author, data: Value, seq: i64) -> Event {
    Event {
        seq: Seq::from_i64(seq).expect("a test sequence fits"),
        kind,
        version: KIND_VERSION,
        at: Timestamp::UNIX_EPOCH,
        author,
        acting: None,
        command: Some(Id::new()),
        data,
    }
}

fn bot_events(owner: Id, computer: Id, bot: Id, chat: Id, folder: Option<&str>) -> Vec<Event> {
    let mut created = json!({
        "bot": bot,
        "owner": owner,
        "name": "Scout",
        "computer": computer,
        "chat": chat,
    });
    if let Some(folder) = folder {
        created["workspace_dir"] = json!(folder);
    }
    vec![
        event(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": false}),
            1,
        ),
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "local",
                "workspace": "/home/ada/Neha",
                "name": "Laptop",
                "sharing": "shared",
            }),
            2,
        ),
        event(EventKind::BotCreated, Author::User(owner), created, 3),
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat, "owner": owner, "bot": bot}),
            4,
        ),
    ]
}

#[test]
fn a_deleted_bot_folder_stays_reserved_in_the_plan_and_state() {
    assert_eq!(ENTITY_DTO_VERSION, 1);
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut wakeup = WakeupState::default();
    let plan = CommitPlan::build(
        &State::default(),
        Seq::ZERO,
        bot_events(owner, computer, bot, chat, Some("Scout")),
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .expect("the creation batch applies");
    assert!(
        plan.used_bot_workspace_dirs()
            .is_some_and(|dirs| dirs.contains("scout")),
        "creating a Bot reserves its folder for the marker write"
    );
    let mut state = State::default();
    plan.apply(Seq::ZERO, &mut state, &mut wakeup)
        .expect("the plan applies");
    assert!(state.used_bot_workspace_dirs.contains("scout"));

    // Deleting the Bot leaves the tombstone in the next plan's marker write.
    let deleted = event(
        EventKind::BotDeleted,
        Author::User(owner),
        json!({"bot": bot, "deleted_by": owner, "groups": []}),
        5,
    );
    let cursor = Seq::from_i64(4).expect("sequence fits");
    let plan = CommitPlan::build(
        &state,
        cursor,
        vec![deleted],
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .expect("the deletion applies");
    assert!(
        plan.used_bot_workspace_dirs()
            .is_some_and(|dirs| dirs.contains("scout")),
        "deleting a Bot must keep its recorded folder in the marker write"
    );
    plan.apply(cursor, &mut state, &mut wakeup)
        .expect("the plan applies");
    assert!(!state.bots.contains_key(&bot));
    assert!(state.used_bot_workspace_dirs.contains("scout"));
}

#[test]
fn an_old_bot_without_a_folder_keeps_its_identifier_reserved() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut state = State::default();
    let mut wakeup = WakeupState::default();
    let plan = CommitPlan::build(
        &State::default(),
        Seq::ZERO,
        bot_events(owner, computer, bot, chat, None),
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .expect("the legacy creation batch applies");
    assert!(
        plan.used_bot_workspace_dirs()
            .is_some_and(|dirs| dirs.contains(&bot.to_string().to_ascii_lowercase()))
    );
    plan.apply(Seq::ZERO, &mut state, &mut wakeup)
        .expect("the plan applies");
    assert!(state.used_bot_workspace_dirs.contains(&bot.to_string()));
}

#[test]
fn canonical_bot_rows_hydrate_and_keep_their_folders_reserved() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut state = State::default();
    let mut wakeup = WakeupState::default();
    let plan = CommitPlan::build(
        &State::default(),
        Seq::ZERO,
        bot_events(owner, computer, bot, chat, Some("Scout")),
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .expect("the creation batch applies");
    plan.apply(Seq::ZERO, &mut state, &mut wakeup)
        .expect("the plan applies");
    let seq = Seq::from_i64(4).expect("sequence fits");
    let hot = HotProjectionRows {
        bots: vec![BotRow::from_view(&state.bots[&bot]).expect("the Bot row encodes")],
        space_settings: vec![SpaceSettingsRow::from_state(&state, seq).expect("settings encode")],
        ..Default::default()
    };
    let hydrated = hydrate_hot_state(&hot).expect("the canonical rows hydrate");
    assert_eq!(hydrated.bots[&bot].workspace_dir.as_deref(), Some("Scout"));
    assert!(
        hydrated.used_bot_workspace_dirs.contains("scout"),
        "a live Bot's folder stays reserved after a cold open"
    );
}

#[test]
fn old_settings_rows_without_tombstones_still_decode() {
    // A row written before the tombstone field existed has no key.
    let empty: SpaceSettingsDto =
        serde_json::from_value(json!({})).expect("an old settings row decodes");
    assert!(empty.used_bot_workspace_dirs.is_empty());
    let encoded = serde_json::to_value(&empty).expect("settings encode");
    assert!(
        encoded.get("used_bot_workspace_dirs").is_none(),
        "an empty tombstone list is omitted: {encoded}"
    );
    let legacy: BotDto = serde_json::from_value(json!({
        "entity": "bot",
        "id": Id::new(),
        "working_dir": "/home/ada/project",
    }))
    .expect("a historical Bot row decodes");
    assert_eq!(legacy.workspace_dir, None);
}
