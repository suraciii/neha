//! Entity materialization and hydration tests for the workspace-folder
//! tombstones.

use neha::id::Id;
use neha::record::{Author, Event, EventKind, KIND_VERSION};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::{Value, json};

use crate::commit::CommitPlan;
use crate::entities::dto::{BotDto, ENTITY_DTO_VERSION, SpaceSettingsDto};
use crate::entities::{EntityChange, EntityKindName, hydrate_hot_state};
use crate::projection::{BotRow, HotProjectionRows, StoredEntityRow};
use crate::state::BotView;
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

fn row(kind: &str, entity_id: String, data_json: String, updated_seq: i64) -> StoredEntityRow {
    StoredEntityRow {
        kind: kind.to_owned(),
        entity_id,
        dto_version: 1,
        data_json,
        updated_seq,
    }
}

#[test]
fn a_deleted_bot_folder_materializes_and_hydrates() {
    assert_eq!(ENTITY_DTO_VERSION, 1);
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let events = vec![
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
        event(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
                "workspace_dir": "Scout",
            }),
            3,
        ),
    ];
    let mut wakeup = WakeupState::default();
    let plan = CommitPlan::build(
        &State::default(),
        Seq::ZERO,
        events,
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .expect("the creation batch applies");
    let settings = plan
        .entity_mutations()
        .iter()
        .find(|mutation| mutation.kind == EntityKindName::SpaceSettings)
        .expect("creating a Bot rewrites the Space settings row");
    assert_eq!(settings.dto_version, 1);
    let EntityChange::Upsert {
        data_json,
        updated_seq,
    } = &settings.change
    else {
        panic!("the settings row is an upsert");
    };
    assert_eq!(*updated_seq, Seq::from_i64(3).expect("sequence fits"));
    let value: Value = serde_json::from_str(data_json).expect("settings JSON");
    assert_eq!(value["used_bot_workspace_dirs"], json!(["scout"]));
    let dto: SpaceSettingsDto = serde_json::from_str(data_json).expect("settings DTO");
    assert_eq!(dto.used_bot_workspace_dirs, vec!["scout".to_owned()]);
    let stored_settings = data_json.clone();

    let mut state = State::default();
    plan.apply(Seq::ZERO, &mut state, &mut wakeup)
        .expect("the plan applies");
    assert!(state.used_bot_workspace_dirs.contains("scout"));

    // Deleting the Bot leaves the stored tombstone alone.
    let deleted = event(
        EventKind::BotDeleted,
        Author::User(owner),
        json!({"bot": bot, "deleted_by": owner, "groups": []}),
        4,
    );
    let cursor = Seq::from_i64(3).expect("sequence fits");
    let plan = CommitPlan::build(
        &state,
        cursor,
        vec![deleted],
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .expect("the deletion applies");
    assert!(
        plan.entity_mutations()
            .iter()
            .all(|mutation| mutation.kind != EntityKindName::SpaceSettings),
        "deleting a Bot must not clear its recorded folder"
    );
    plan.apply(cursor, &mut state, &mut wakeup)
        .expect("the plan applies");
    assert!(!state.bots.contains_key(&bot));
    assert!(state.used_bot_workspace_dirs.contains("scout"));

    // Hydration restores the tombstone from the stored settings row.
    let rows = vec![row(
        "space_settings",
        "singleton".to_owned(),
        stored_settings,
        3,
    )];
    let hydrated =
        hydrate_hot_state(&rows, &HotProjectionRows::default()).expect("the settings row hydrates");
    assert!(hydrated.used_bot_workspace_dirs.contains("scout"));
}

#[test]
fn an_old_settings_row_hydrates_and_keeps_existing_bot_folders() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    // A stored row written before the tombstone field existed has no key.
    let settings = row("space_settings", "singleton".to_owned(), "{}".to_owned(), 1);
    let bot_dto: BotDto = serde_json::from_value(json!({
        "entity": "bot",
        "id": bot,
        "owner": owner,
        "name": "Scout",
        "computer": computer,
        "chat": chat,
        "workspace_dir": "Scout",
    }))
    .expect("a Bot row decodes with serde defaults");
    // Bots are Batch 1 core entities: they hydrate from their dedicated
    // projection row, not from the retired `space_entities` copy.
    let bot_view = BotView::from(bot_dto);
    let bot_row = BotRow::from_view(&bot_view).expect("the Bot projection row encodes");
    let hot = HotProjectionRows {
        bots: vec![bot_row],
        ..Default::default()
    };
    let hydrated = hydrate_hot_state(&[settings], &hot).expect("the old rows hydrate");
    assert_eq!(hydrated.bots[&bot].workspace_dir.as_deref(), Some("Scout"));
    assert!(
        hydrated.used_bot_workspace_dirs.contains("scout"),
        "a live Bot's folder stays reserved even when the old settings row has no tombstones"
    );

    // An empty tombstone list keeps the old stored shape, and a historical
    // row carrying the retired `working_dir` still decodes.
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
        "id": bot,
        "working_dir": "/home/ada/project",
    }))
    .expect("a historical Bot row decodes");
    assert_eq!(legacy.workspace_dir, None);
}
