//! Entity materialization and hydration tests for the workspace-folder
//! tombstones.

use neha::id::Id;
use neha::record::{Author, Event, EventKind, KIND_VERSION};
use neha::seq::Seq;
use neha::time::Timestamp;
use serde_json::{Value, json};

use crate::commit::CommitPlan;
use crate::entities::dto::SpaceSettingsDto;
use crate::entities::hydrate_hot_state;
use crate::projection::{BotRow, HotProjectionRows, SpaceSettingsRow};
use crate::state::{BotWorkspaceDirReservationWrite, State, WakeupState};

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

fn acted_event(kind: EventKind, author: Author, acting: Id, data: Value, seq: i64) -> Event {
    Event {
        acting: Some(acting),
        ..event(kind, author, data, seq)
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
    assert_eq!(
        plan.cold_delta()
            .bot_workspace_dir_reservations
            .get(&(computer, "scout".to_owned())),
        Some(&BotWorkspaceDirReservationWrite {
            owner: Some(bot),
            preserve_existing: false,
        }),
        "creating a Bot reserves its folder on its Computer"
    );
    assert!(plan.projection_mutations().iter().any(|mutation| matches!(
        mutation,
        crate::projection::ProjectionMutation::BotWorkspaceDirReservationUpsert {
            computer: target,
            folder,
            owner: Some(owner),
            preserve_existing: false,
        } if *target == computer && folder == "scout" && *owner == bot
    )));
    let mut state = State::default();
    plan.apply(Seq::ZERO, &mut state, &mut wakeup)
        .expect("the plan applies");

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
    assert_eq!(
        plan.cold_delta()
            .bot_workspace_dir_reservations
            .get(&(computer, "scout".to_owned())),
        Some(&BotWorkspaceDirReservationWrite {
            owner: Some(bot),
            preserve_existing: false,
        }),
        "deleting a Bot must keep its folder reserved as its tombstone owner"
    );
    plan.apply(cursor, &mut state, &mut wakeup)
        .expect("the plan applies");
    assert!(!state.bots.contains_key(&bot));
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
    assert_eq!(
        plan.cold_delta()
            .bot_workspace_dir_reservations
            .get(&(computer, bot.to_string().to_lowercase())),
        Some(&BotWorkspaceDirReservationWrite {
            owner: Some(bot),
            preserve_existing: false,
        }),
        "a Bot recorded without a folder reserves its identifier"
    );
    plan.apply(Seq::ZERO, &mut state, &mut wakeup)
        .expect("the plan applies");
    assert!(state.bots.contains_key(&bot));
}

#[test]
fn canonical_bot_rows_hydrate_and_keep_their_locked_folders() {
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
    assert_eq!(hydrated.bots[&bot].working_dir.as_deref(), Some("Scout"));
}

#[test]
fn old_settings_rows_with_a_retired_folder_list_still_decode() {
    // A row written before the folder reservations moved to their own table
    // still carries the retired key; deduplicating it must ignore the key and
    // never write it again.
    let decoded: SpaceSettingsDto = serde_json::from_value(json!({
        "used_bot_workspace_dirs": ["scout"],
        "used_bot_workspace_dirs_by_computer": {},
    }))
    .expect("an old settings row decodes");
    let encoded = serde_json::to_value(&decoded).expect("settings encode");
    assert!(
        encoded.get("used_bot_workspace_dirs").is_none(),
        "the retired folder list is no longer serialized: {encoded}"
    );
    assert!(
        encoded.get("used_bot_workspace_dirs_by_computer").is_none(),
        "the retired per-Computer list is no longer serialized: {encoded}"
    );
}

#[test]
fn hydrate_validates_and_normalizes_stored_space_limits() {
    let seq = Seq::from_i64(4).expect("sequence fits");
    let row = || SpaceSettingsRow::from_state(&State::default(), seq).expect("settings encode");

    let mut empty = row();
    empty.limits_json = Some("{}".to_owned());
    let hydrated = hydrate_hot_state(&HotProjectionRows {
        space_settings: vec![empty],
        ..Default::default()
    })
    .expect("an empty override hydrates");
    assert_eq!(
        hydrated.space_limits, None,
        "an empty override normalizes to no Space override"
    );

    for (bad, expected) in [
        ("{\"max_concurrent_runs_per_bot\":0}", "out-of-range"),
        ("{\"automations_concurrent\":101}", "out-of-range"),
        ("{\"unknown\":1}", "limits_json"),
    ] {
        let mut corrupt = row();
        corrupt.limits_json = Some(bad.to_owned());
        let error = hydrate_hot_state(&HotProjectionRows {
            space_settings: vec![corrupt],
            ..Default::default()
        })
        .expect_err("an invalid or out-of-range override fails closed");
        assert!(error.contains(expected), "{bad}: {error}");
    }

    let mut valid = row();
    valid.limits_json = Some("{\"max_concurrent_subagents\":6}".to_owned());
    let hydrated = hydrate_hot_state(&HotProjectionRows {
        space_settings: vec![valid],
        ..Default::default()
    })
    .expect("a valid override hydrates");
    assert_eq!(
        hydrated.space_limits,
        Some(neha::config::SpaceLimitsOverride {
            max_concurrent_runs_per_bot: None,
            max_concurrent_subagents: Some(6),
            automations_concurrent: None,
        })
    );
}

#[test]
fn bot_starter_prompts_round_trip_through_the_row_and_hydrate_fail_closed() {
    let owner = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut events = bot_events(owner, computer, bot, chat, Some("Scout"));
    let prompts = vec![
        "Find a laptop".to_owned(),
        "Compare prices".to_owned(),
        "Plan a purchase".to_owned(),
    ];
    events[2].data["starter_prompts"] = json!(prompts);
    let mut state = State::default();
    let mut wakeup = WakeupState::default();
    let plan = CommitPlan::build(
        &State::default(),
        Seq::ZERO,
        events,
        &wakeup,
        Timestamp::UNIX_EPOCH,
    )
    .expect("the creation batch applies");
    plan.apply(Seq::ZERO, &mut state, &mut wakeup)
        .expect("the plan applies");

    let mut row = BotRow::from_view(&state.bots[&bot]).expect("the Bot row encodes");
    assert_eq!(
        row.starter_prompts_json,
        Some(json!(prompts).to_string()),
        "a Bot with starter prompts stores their JSON"
    );
    let seq = Seq::from_i64(4).expect("sequence fits");
    let settings =
        |state: &State| SpaceSettingsRow::from_state(state, seq).expect("settings encode");
    let hot = HotProjectionRows {
        bots: vec![row.clone()],
        space_settings: vec![settings(&state)],
        ..Default::default()
    };
    let hydrated = hydrate_hot_state(&hot).expect("the canonical row hydrates");
    assert_eq!(hydrated.bots[&bot].starter_prompts, prompts);

    // An empty list is stored as NULL (absent) and an old row without the
    // column hydrates as no starter prompts.
    state.bots.get_mut(&bot).unwrap().starter_prompts = Vec::new();
    let empty = BotRow::from_view(&state.bots[&bot]).expect("the empty row encodes");
    assert_eq!(empty.starter_prompts_json, None);
    row.starter_prompts_json = None;
    let old = hydrate_hot_state(&HotProjectionRows {
        bots: vec![row.clone()],
        space_settings: vec![settings(&state)],
        ..Default::default()
    })
    .expect("an old Bot row hydrates");
    assert!(old.bots[&bot].starter_prompts.is_empty());

    // Malformed stored JSON is corruption, never silently empty.
    row.starter_prompts_json = Some("not-json".to_owned());
    let error = hydrate_hot_state(&HotProjectionRows {
        bots: vec![row],
        space_settings: vec![settings(&state)],
        ..Default::default()
    })
    .expect_err("corrupt starter prompts JSON fails closed");
    assert!(
        error.contains("starter_prompts_json"),
        "the error names the corrupt column: {error}"
    );
}

#[test]
fn legacy_standing_work_hot_dtos_decode_into_automation_fields() {
    use crate::entities::dto::ActiveRunDto;
    use neha::record::RunOrigin;

    let settings: SpaceSettingsDto = serde_json::from_value(json!({
        "standing_work_paused": true,
    }))
    .expect("legacy SpaceSettingsDto decodes");
    assert!(settings.automations_paused);

    let work = Id::new();
    let origin_work = Id::new();
    let scheduled_at = Timestamp::from_microseconds(1_735_000_000_000_000).unwrap();
    let run: ActiveRunDto = serde_json::from_value(json!({
        "origin": "standing_work",
        "standing_work": work,
        "origin_standing_work": origin_work,
        "standing_command": "echo ok",
        "standing_interval": 600,
        "standing_generation": 3,
        "standing_scheduled_at": scheduled_at,
        "standing_manual": true,
        "standing_instruction": "Check digest",
    }))
    .expect("legacy ActiveRunDto decodes");
    assert_eq!(run.origin, RunOrigin::Automation);
    assert_eq!(run.automation, Some(work));
    assert_eq!(run.origin_automation, Some(origin_work));
    assert_eq!(run.automation_command.as_deref(), Some("echo ok"));
    assert_eq!(run.automation_interval, Some(600));
    assert_eq!(run.automation_generation, Some(3));
    assert_eq!(run.automation_scheduled_at, Some(scheduled_at));
    assert!(run.automation_manual);
    assert_eq!(run.automation_instruction.as_deref(), Some("Check digest"));
}

/// Append-only golden fixture gate: historical persisted events and Bot rows
/// from earlier Neha releases (including retired `BotPicture::Dice` avatars in
/// both `neha.bot.created` and `neha.bot.updated`, plus legacy `standing_work`
/// settings/events) must always decode, replay cleanly from `Seq::ZERO`, and
/// hydrate from `BotRow` without errors.
#[test]
fn golden_persisted_events_and_bot_pictures_decode_and_replay_from_seq0() {
    use neha::record::{RunOrigin, RunStatus};
    use neha::surface::{BotPicture, GummyMaterial};

    let owner = Id::new();
    let computer = Id::new();
    let bot_cyan = Id::new();
    let chat_cyan = Id::new();
    let bot_red = Id::new();
    let chat_red = Id::new();
    let bot_gray = Id::new();
    let chat_gray = Id::new();
    let run = Id::new();
    let automation = Id::new();
    let command = Id::new();
    let message = Id::new();
    let declined_request = Id::new();
    let accepted_request = Id::new();

    let events = vec![
        event(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
            1,
        ),
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/var/lib/neha",
                "name": "Cloud",
                "sharing": "shared",
            }),
            2,
        ),
        // Historical Bots created with retired `engine: "dice"` pictures.
        event(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot_cyan,
                "owner": owner,
                "name": "Dev",
                "computer": computer,
                "chat": chat_cyan,
                "picture": {"engine": "dice", "colour": "cyan", "value": 17},
            }),
            3,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat_cyan, "owner": owner, "bot": bot_cyan}),
            4,
        ),
        event(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot_red,
                "owner": owner,
                "name": "Primary",
                "computer": computer,
                "chat": chat_red,
                "picture": {"engine": "dice", "colour": "red", "value": 6},
            }),
            5,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat_red, "owner": owner, "bot": bot_red}),
            6,
        ),
        event(
            EventKind::BotCreated,
            Author::User(owner),
            json!({
                "bot": bot_gray,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat_gray,
            }),
            7,
        ),
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            json!({"chat": chat_gray, "owner": owner, "bot": bot_gray}),
            8,
        ),
        // Historical `neha.bot.updated` carrying a retired `dice` avatar.
        event(
            EventKind::BotUpdated,
            Author::User(owner),
            json!({
                "bot": bot_gray,
                "picture": {"engine": "dice", "colour": "gray", "value": 4},
            }),
            9,
        ),
        // Historical `neha.space.updated` using the retired
        // `standing_work_paused` field name.
        event(
            EventKind::SpaceUpdated,
            Author::User(owner),
            json!({
                "standing_work_paused": true,
            }),
            10,
        ),
        // Historical `neha.run.queued` from an Automation: the retired
        // `standing_work` origin and field name must replay into the
        // current Run origin and Automation.
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot_gray),
            owner,
            json!({
                "run": run,
                "chat": chat_gray,
                "bot": bot_gray,
                "command": command,
                "message": message,
                "origin": "standing_work",
                "standing_work": automation,
            }),
            11,
        ),
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot_gray),
            owner,
            json!({
                "run": run,
                "chat": chat_gray,
                "bot": bot_gray,
                "command": command,
                "message": message,
            }),
            12,
        ),
        // Historical `neha.run.waiting`/`neha.run.resumed` records used
        // `takeover`, `takeover_declined`, and `takeover_accepted`.
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot_gray),
            owner,
            json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in, then tell me.",
                "request": declined_request,
            }),
            13,
        ),
        acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            json!({
                "run": run,
                "reason": "takeover",
                "text": "Sign in, then tell me.",
                "answer": "not_now",
                "request": declined_request,
            }),
            14,
        ),
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot_gray),
            owner,
            json!({
                "run": run,
                "reason": "takeover_declined",
                "instruction": "The User cannot take over; continue.",
            }),
            15,
        ),
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot_gray),
            owner,
            json!({
                "run": run,
                "reason": "takeover",
                "text": "Take over to continue.",
                "request": accepted_request,
            }),
            16,
        ),
        acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            json!({
                "run": run,
                "reason": "control",
                "answer": "take_control",
                "request": accepted_request,
            }),
            17,
        ),
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot_gray),
            owner,
            json!({
                "run": run,
                "reason": "takeover_accepted",
                "instruction": "The User has control; continue when released.",
            }),
            18,
        ),
        // Historical Space quotas keyed by their retired
        // `desktops_*` names.
        event(
            EventKind::SpaceQuotasUpdated,
            Author::User(owner),
            json!({
                "desktops_per_user": 3,
                "desktops_per_space": 9,
            }),
            19,
        ),
        event(
            EventKind::SpaceLimitsUpdated,
            Author::User(owner),
            json!({
                "max_concurrent_runs_per_bot": 5,
                "max_concurrent_subagents": 6,
            }),
            20,
        ),
    ];

    let mut state = State::default();
    let mut wakeup = WakeupState::default();
    let plan = CommitPlan::build(&state, Seq::ZERO, events, &wakeup, Timestamp::UNIX_EPOCH)
        .expect("golden historical event log must apply from seq 0");
    plan.apply(Seq::ZERO, &mut state, &mut wakeup)
        .expect("golden plan applies cleanly");

    assert!(
        state.automations_paused,
        "legacy standing_work_paused setting event replays into automations_paused"
    );
    assert_eq!(
        state.computers[&computer].working_dir, "/var/lib/neha",
        "a historical Computer event workspace replays into the Computer's working directory"
    );
    assert_eq!(
        state.runs[&run].origin,
        RunOrigin::Automation,
        "legacy standing_work Run origin replays as Automation"
    );
    assert_eq!(state.runs[&run].automation, Some(automation));
    assert_eq!(state.runs[&run].status, RunStatus::Running);
    assert!(
        state.runs[&run].waiting.is_none(),
        "the legacy takeover resumes end the wait"
    );
    assert_eq!(state.desktop_quotas, Some((3, 9)));
    assert_eq!(
        state.space_limits,
        Some(neha::config::SpaceLimitsOverride {
            max_concurrent_runs_per_bot: Some(5),
            max_concurrent_subagents: Some(6),
            automations_concurrent: None,
        })
    );
    assert_eq!(
        state.bots[&bot_cyan].picture,
        Some(BotPicture::Gummy {
            material: GummyMaterial::SeaSalt,
        })
    );
    assert_eq!(
        state.bots[&bot_red].picture,
        Some(BotPicture::Gummy {
            material: GummyMaterial::Raspberry,
        })
    );
    assert_eq!(
        state.bots[&bot_gray].picture,
        Some(BotPicture::Gummy {
            material: GummyMaterial::Galaxy,
        })
    );

    // Persisted `bots.picture_json` rows written before migration must also
    // hydrate cleanly on cold boot.
    let mut legacy_row = BotRow::from_view(&state.bots[&bot_cyan]).expect("bot row encodes");
    legacy_row.picture_json = Some(r#"{"engine":"dice","colour":"cyan","value":17}"#.to_owned());
    let seq = Seq::from_i64(20).expect("sequence fits");
    let hydrated = hydrate_hot_state(&HotProjectionRows {
        bots: vec![legacy_row],
        space_settings: vec![SpaceSettingsRow::from_state(&state, seq).expect("settings encode")],
        ..Default::default()
    })
    .expect("legacy dice BotRow hydrates cleanly");
    assert_eq!(
        hydrated.bots[&bot_cyan].picture,
        Some(BotPicture::Gummy {
            material: GummyMaterial::SeaSalt,
        })
    );
}

/// Schema 81 Task transition wire shape: `InProgress` and the optional
/// `source` field must decode, replay, and encode together.
#[test]
fn task_status_honesty_wire_fixture_replays_from_seq0() {
    use neha::record::TaskStateChanged;
    let owner = Id::new();
    let group = Id::new();
    let root = Id::new();
    let task = Id::new();
    let events = vec![
        event(
            EventKind::UserJoined,
            Author::User(owner),
            json!({"display_name": "Ada", "is_admin": true}),
            1,
        ),
        event(
            EventKind::GroupCreated,
            Author::User(owner),
            json!({"group": group, "owner": owner, "name": "Team"}),
            2,
        ),
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            json!({"message": root, "chat": group, "text": "root"}),
            3,
        ),
        event(
            EventKind::TaskCreated,
            Author::User(owner),
            json!({
                "task": task,
                "group": group,
                "root_message": root,
                "owner": owner,
                "state": "ready",
            }),
            4,
        ),
        Event {
            version: 2,
            ..event(
                EventKind::TaskStateChanged,
                Author::Bot(Id::new()),
                json!({
                    "task": task,
                    "state": "in_progress",
                    "by": owner,
                    "source": "runtime",
                }),
                5,
            )
        },
    ];
    let decoded: TaskStateChanged = serde_json::from_value(events[4].data.clone()).unwrap();
    assert_eq!(
        decoded.source,
        Some(neha::record::TaskTransitionSource::Runtime)
    );
    let mut state = crate::state::ReplayState::default();
    for event in events {
        state
            .apply(&event)
            .expect("schema 81 fixture applies in order");
    }
    let view = state.task(task).unwrap();
    assert_eq!(view.state, neha::record::TaskState::InProgress);
    let last = view.state_history.as_ref().unwrap().last().unwrap();
    assert_eq!(last.source, neha::record::TaskTransitionSource::Runtime);
}

/// Static first-version wire payloads for every event kind.
///
/// Each payload is a literal historical record, not a serialization of the
/// current payload structs. They intentionally use the oldest accepted wire
/// shape where one differs from today's writer: legacy aliases and retired
/// fields, omitted optional fields that predate the field, and only the fields
/// version 1 carried. A field rename, removal, or newly required field in any
/// event payload must fail this table instead of silently breaking stored
/// records.
fn historical_event_fixtures() -> Vec<(EventKind, &'static str, Value)> {
    const OWNER: &str = "01900000-0000-7000-8000-000000000001";
    const OTHER_USER: &str = "01900000-0000-7000-8000-000000000002";
    const BOT: &str = "01900000-0000-7000-8000-000000000003";
    const COMPUTER: &str = "01900000-0000-7000-8000-000000000004";
    const OTHER_COMPUTER: &str = "01900000-0000-7000-8000-000000000005";
    const CHAT: &str = "01900000-0000-7000-8000-000000000006";
    const GROUP: &str = "01900000-0000-7000-8000-000000000007";
    const BOARD: &str = "01900000-0000-7000-8000-000000000008";
    const TASK: &str = "01900000-0000-7000-8000-000000000009";
    const ROOT_MESSAGE: &str = "01900000-0000-7000-8000-000000000010";
    const PAGE: &str = "01900000-0000-7000-8000-000000000011";
    const FILE: &str = "01900000-0000-7000-8000-000000000012";
    const PROVIDER: &str = "01900000-0000-7000-8000-000000000013";
    const MODEL: &str = "01900000-0000-7000-8000-000000000014";
    const RUN: &str = "01900000-0000-7000-8000-000000000015";
    const ACTION: &str = "01900000-0000-7000-8000-000000000016";
    const MESSAGE: &str = "01900000-0000-7000-8000-000000000017";
    const APPROVAL: &str = "01900000-0000-7000-8000-000000000018";
    const RULE: &str = "01900000-0000-7000-8000-000000000019";
    const SKILL: &str = "01900000-0000-7000-8000-000000000020";
    const SERVER: &str = "01900000-0000-7000-8000-000000000021";
    const PLUGIN: &str = "01900000-0000-7000-8000-000000000022";
    const MEMORY: &str = "01900000-0000-7000-8000-000000000023";
    const REQUEST: &str = "01900000-0000-7000-8000-000000000024";
    const VAULT_ENTRY: &str = "01900000-0000-7000-8000-000000000025";
    const AUTOMATION: &str = "01900000-0000-7000-8000-000000000026";
    const QUESTION: &str = "01900000-0000-7000-8000-000000000027";
    const COMMAND: &str = "01900000-0000-7000-8000-000000000028";
    const SUMMON: &str = "01900000-0000-7000-8000-000000000029";
    const SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    vec![
        (
            EventKind::UserJoined,
            "neha.user.joined",
            json!({"display_name": "Ada", "is_admin": false}),
        ),
        (
            EventKind::UserRemoved,
            "neha.user.removed",
            json!({"user": OTHER_USER, "owner": OWNER}),
        ),
        (
            EventKind::UserUpdated,
            "neha.user.updated",
            json!({"user": OTHER_USER, "role": "admin"}),
        ),
        (
            EventKind::UserTransferred,
            "neha.user.transferred",
            json!({"to": OTHER_USER}),
        ),
        (
            EventKind::InvitationChanged,
            "neha.invitation.changed",
            json!({}),
        ),
        (
            EventKind::SpaceUpdated,
            "neha.space.updated",
            json!({"standing_work_paused": true}),
        ),
        (
            EventKind::SpaceQuotasUpdated,
            "neha.space.quotas_updated",
            json!({"desktops_per_user": 3, "desktops_per_space": 9}),
        ),
        (
            EventKind::SpaceLimitsUpdated,
            "neha.space.limits_updated",
            json!({
                "max_concurrent_runs_per_bot": 5,
                "max_concurrent_subagents": 6,
                "automations_concurrent": 4,
            }),
        ),
        (
            EventKind::SpaceReviewModel,
            "neha.space.review_model",
            json!({"model": null}),
        ),
        (
            EventKind::ProviderAdded,
            "neha.provider.added",
            json!({
                "provider": PROVIDER,
                "protocol": "openai",
                "base_url": "https://api.example/v1",
                "models": [{
                    "id": MODEL,
                    "name": "gpt-5",
                    "context_limit": 128000,
                    "max_output": 4096,
                    "reads_images": false,
                }],
            }),
        ),
        (
            EventKind::ProviderModelsUpdated,
            "neha.provider.models_updated",
            json!({
                "provider": PROVIDER,
                "models": [{
                    "id": MODEL,
                    "name": "gpt-5",
                    "context_limit": 128000,
                    "max_output": 4096,
                    "reads_images": false,
                }],
            }),
        ),
        (
            EventKind::ProviderUpdated,
            "neha.provider.updated",
            json!({"provider": PROVIDER, "name": "Primary", "enabled": true}),
        ),
        (
            EventKind::ProviderKeyReplaced,
            "neha.provider.key_replaced",
            json!({"provider": PROVIDER}),
        ),
        (
            EventKind::ProviderRemoved,
            "neha.provider.removed",
            json!({"provider": PROVIDER}),
        ),
        (
            EventKind::BotCreated,
            "neha.bot.created",
            json!({
                "bot": BOT,
                "owner": OWNER,
                "name": "Scout",
                "computer": COMPUTER,
                "chat": CHAT,
                "working_dir": "Scout",
            }),
        ),
        (
            EventKind::BotMoved,
            "neha.bot.moved",
            json!({"bot": BOT, "from": COMPUTER, "to": OTHER_COMPUTER}),
        ),
        (
            EventKind::BotUpdated,
            "neha.bot.updated",
            json!({"bot": BOT, "working_dir": "Scout"}),
        ),
        (
            EventKind::BotRenamed,
            "neha.bot.renamed",
            json!({"bot": BOT, "name": "Scout"}),
        ),
        (
            EventKind::BotAccessChanged,
            "neha.bot.access.changed",
            json!({"bot": BOT, "access": {"kind": "owner_only"}}),
        ),
        (
            EventKind::BotDeleted,
            "neha.bot.deleted",
            json!({"bot": BOT, "deleted_by": OWNER, "groups": []}),
        ),
        (
            EventKind::BotTemplateLinkPublished,
            "neha.bot.template_link_published",
            json!({"bot": BOT, "token_hash": SHA256}),
        ),
        (
            EventKind::BotTemplateLinkRevoked,
            "neha.bot.template_link_revoked",
            json!({"bot": BOT}),
        ),
        (
            EventKind::ComputerCreated,
            "neha.computer.created",
            json!({
                "computer": COMPUTER,
                "owner": OWNER,
                "kind": "real",
                "workspace": "/home/ada/Neha",
            }),
        ),
        (
            EventKind::ComputerUpdated,
            "neha.computer.updated",
            json!({
                "computer": COMPUTER,
                "sharing": "shared",
                "default_working_dir": "/home/ada/Neha",
            }),
        ),
        (
            EventKind::ComputerRenamed,
            "neha.computer.renamed",
            json!({"computer": COMPUTER, "name": "Laptop"}),
        ),
        (
            EventKind::ComputerDeleted,
            "neha.computer.deleted",
            json!({"computer": COMPUTER}),
        ),
        (
            EventKind::ComputerGrantAdded,
            "neha.computer.grant.added",
            json!({"computer": OTHER_COMPUTER, "bot": BOT}),
        ),
        (
            EventKind::ComputerGrantRemoved,
            "neha.computer.grant.removed",
            json!({"computer": OTHER_COMPUTER, "bot": BOT}),
        ),
        (
            EventKind::LocalExecutionPolicySet,
            "neha.computer.execution_policy",
            json!({"computer": COMPUTER, "policy": "disabled"}),
        ),
        (
            EventKind::ComputerAppGrantSet,
            "neha.computer.app_grant_set",
            json!({
                "computer": COMPUTER,
                "app_id": "com.example.notes",
                "app_name": "Notes",
                "allow_foreground": true,
            }),
        ),
        (
            EventKind::ComputerAppGrantRevoked,
            "neha.computer.app_grant_revoked",
            json!({"computer": COMPUTER, "app_id": "com.example.notes"}),
        ),
        (
            EventKind::ComputerAppForegroundPolicySet,
            "neha.computer.foreground_policy_set",
            json!({"computer": COMPUTER, "require_foreground_consent": false}),
        ),
        (
            EventKind::ChatCreated,
            "neha.chat.created",
            json!({"chat": CHAT, "owner": OWNER, "bot": BOT}),
        ),
        (
            EventKind::GroupCreated,
            "neha.group.created",
            json!({"group": GROUP, "owner": OWNER, "name": "Team"}),
        ),
        (
            EventKind::GroupUpdated,
            "neha.group.updated",
            json!({"group": GROUP, "name": "Team Two"}),
        ),
        (
            EventKind::GroupMemberAdded,
            "neha.group.member_added",
            json!({
                "group": GROUP,
                "member": {"kind": "user", "id": OTHER_USER},
                "added_by": OWNER,
            }),
        ),
        (
            EventKind::GroupMemberRemoved,
            "neha.group.member_removed",
            json!({
                "group": GROUP,
                "member": {"kind": "user", "id": OTHER_USER},
                "removed_by": OWNER,
            }),
        ),
        (
            EventKind::GroupArchived,
            "neha.group.archived",
            json!({"group": GROUP, "archived": true}),
        ),
        (
            EventKind::ThreadArchived,
            "neha.thread.archived",
            json!({
                "chat": GROUP,
                "thread": ROOT_MESSAGE,
                "archived": true,
                "source": "manual",
            }),
        ),
        (
            EventKind::GroupDeleted,
            "neha.group.deleted",
            json!({"group": GROUP, "deleted_by": OWNER, "members": [OTHER_USER]}),
        ),
        (
            EventKind::GroupGrantSet,
            "neha.group.grant_set",
            json!({
                "group": GROUP,
                "principal": {"kind": "user", "id": OTHER_USER},
                "role": "read",
            }),
        ),
        (
            EventKind::GroupGrantRevoked,
            "neha.group.grant_revoked",
            json!({"group": GROUP, "principal": {"kind": "everyone"}}),
        ),
        (
            EventKind::GroupBotSubscriptionSet,
            "neha.group.bot_subscription_set",
            json!({"group": GROUP, "bot": BOT, "subscription": "mentions"}),
        ),
        (
            EventKind::GroupStateChanged,
            "neha.group.state_changed",
            json!({"group": GROUP}),
        ),
        (
            EventKind::GroupBoardSet,
            "neha.group.board_set",
            json!({"group": GROUP, "board": null}),
        ),
        (
            EventKind::GroupCanvasSaved,
            "neha.group.canvas_saved",
            json!({"group": GROUP, "revision": 1, "content": "## Goals\n\n- ship it"}),
        ),
        (
            EventKind::TaskCreated,
            "neha.task.created",
            json!({
                "task": TASK,
                "group": GROUP,
                "root_message": ROOT_MESSAGE,
                "owner": OWNER,
                "state": "ready",
            }),
        ),
        (
            EventKind::TaskUpdated,
            "neha.task.updated",
            json!({"task": TASK, "tags": ["bug"]}),
        ),
        (
            EventKind::TaskStateChanged,
            "neha.task.state_changed",
            json!({"task": TASK, "state": "claimed", "by": OWNER}),
        ),
        (
            EventKind::BoardCreated,
            "neha.board.created",
            json!({
                "board": BOARD,
                "owner": OWNER,
                "name": "Roadmap",
                "claimants": [],
                "tags": [],
            }),
        ),
        (
            EventKind::BoardUpdated,
            "neha.board.updated",
            json!({"board": BOARD, "name": "Roadmap Two"}),
        ),
        (
            EventKind::BoardGrantSet,
            "neha.board.grant_set",
            json!({
                "board": BOARD,
                "principal": {"kind": "user", "id": OTHER_USER},
                "role": "manage",
            }),
        ),
        (
            EventKind::BoardGrantRevoked,
            "neha.board.grant_revoked",
            json!({"board": BOARD, "principal": {"kind": "user", "id": OTHER_USER}}),
        ),
        (
            EventKind::BoardArchived,
            "neha.board.archived",
            json!({"board": BOARD, "archived": true}),
        ),
        (
            EventKind::BoardCanvasSaved,
            "neha.board.canvas_saved",
            json!({
                "board": BOARD,
                "doc": "Overview",
                "revision": 1,
                "content": "# Roadmap",
            }),
        ),
        (
            EventKind::BoardDeleted,
            "neha.board.deleted",
            json!({"board": BOARD}),
        ),
        (
            EventKind::MessageAdded,
            "neha.message.added",
            json!({"message": MESSAGE, "chat": CHAT, "text": "See attached", "file": FILE}),
        ),
        (
            EventKind::FileAdded,
            "neha.file.added",
            json!({
                "file": FILE,
                "chat": CHAT,
                "name": "notes.txt",
                "media_type": "text/plain",
                "size": 5,
                "sha256": SHA256,
            }),
        ),
        (
            EventKind::FileDeleted,
            "neha.file.deleted",
            json!({"file": FILE, "chat": BOARD}),
        ),
        (
            EventKind::PageCreated,
            "neha.page.created",
            json!({
                "page": PAGE,
                "owner": OWNER,
                "bot": BOT,
                "source_chat": CHAT,
                "title": "Guide",
            }),
        ),
        (
            EventKind::PageSaved,
            "neha.page.saved",
            json!({
                "page": PAGE,
                "version": 1,
                "sha256": SHA256,
                "size": 12,
                "media_type": "text/html",
            }),
        ),
        (
            EventKind::PageRenamed,
            "neha.page.renamed",
            json!({"page": PAGE, "title": "Guide Two"}),
        ),
        (
            EventKind::PageAccessChanged,
            "neha.page.access.changed",
            json!({
                "page": PAGE,
                "previous": {"kind": "owner_only"},
                "access": {"kind": "space"},
            }),
        ),
        (
            EventKind::PageDeleted,
            "neha.page.deleted",
            json!({"page": PAGE, "access": {"kind": "owner_only"}}),
        ),
        (
            EventKind::PageTransferred,
            "neha.page.transferred",
            json!({
                "page": PAGE,
                "from": OWNER,
                "to": OTHER_USER,
                "access": {"kind": "space"},
            }),
        ),
        (
            EventKind::PageArchived,
            "neha.page.archived",
            json!({"page": PAGE, "bot": BOT, "archived_by": OWNER}),
        ),
        (
            EventKind::PagePublicLinkEnabled,
            "neha.page.public_link_enabled",
            json!({"page": PAGE, "token_hash": SHA256}),
        ),
        (
            EventKind::PagePublicLinkRevoked,
            "neha.page.public_link_revoked",
            json!({"page": PAGE, "token_hash": SHA256}),
        ),
        (
            EventKind::RunQueued,
            "neha.run.queued",
            json!({
                "run": RUN,
                "chat": CHAT,
                "bot": BOT,
                "command": COMMAND,
                "message": MESSAGE,
            }),
        ),
        (
            EventKind::RunStarted,
            "neha.run.started",
            json!({
                "run": RUN,
                "chat": CHAT,
                "bot": BOT,
                "command": COMMAND,
                "message": MESSAGE,
            }),
        ),
        (
            EventKind::RunContext,
            "neha.run.context",
            json!({"run": RUN, "working_dir": "/home/ada/Neha"}),
        ),
        (
            EventKind::RunAccess,
            "neha.run.access",
            json!({"run": RUN, "full_access": false, "grants": []}),
        ),
        (
            EventKind::RunFinished,
            "neha.run.finished",
            json!({"run": RUN, "status": "succeeded"}),
        ),
        (
            EventKind::RunStep,
            "neha.run.step",
            json!({"run": RUN, "step": 1, "tool_calls": 0}),
        ),
        (
            EventKind::ActionStarted,
            "neha.action.started",
            json!({
                "run": RUN,
                "step": 1,
                "action": ACTION,
                "tool": "shell",
                "arguments": {"command": "pwd"},
            }),
        ),
        (
            EventKind::ActionFinished,
            "neha.action.finished",
            json!({
                "run": RUN,
                "step": 1,
                "action": ACTION,
                "tool": "shell",
                "status": "succeeded",
                "output": "ok",
            }),
        ),
        (
            EventKind::RunReply,
            "neha.run.reply",
            json!({
                "run": RUN,
                "step": 1,
                "content": "Done",
                "calls": [{
                    "call": "call-1-0",
                    "tool": "shell",
                    "arguments": {"command": "pwd"},
                }],
            }),
        ),
        (
            EventKind::RunSteered,
            "neha.run.steered",
            json!({"run": RUN, "message": MESSAGE}),
        ),
        (
            EventKind::SubagentAnswered,
            "neha.subagent.answered",
            json!({"run": RUN, "step": 1, "call": "call-1-0", "answer": "ok"}),
        ),
        (
            EventKind::ApprovalRequested,
            "neha.approval.requested",
            json!({
                "approval": APPROVAL,
                "run": RUN,
                "bot": BOT,
                "computer": COMPUTER,
                "chat": CHAT,
                "acting": OWNER,
                "action": ACTION,
                "index": 0,
                "step": 1,
                "call": "call-1-0",
                "tool": "shell",
                "arguments": {"command": "pwd"},
                "summary": "Run pwd",
                "reason": "first_use_local",
                "ambiguous": false,
                "lasting_scope": null,
                "undoable": "no",
            }),
        ),
        (
            EventKind::ApprovalDecided,
            "neha.approval.decided",
            json!({
                "approval": APPROVAL,
                "run": RUN,
                "allow": true,
                "lasting": false,
                "user": OWNER,
            }),
        ),
        (
            EventKind::ApprovalExpired,
            "neha.approval.expired",
            json!({"approval": APPROVAL, "run": RUN}),
        ),
        (
            EventKind::RuleAdded,
            "neha.rule.added",
            json!({
                "rule": RULE,
                "bot": BOT,
                "user": OWNER,
                "effect": "allow",
                "tool": "shell",
            }),
        ),
        (
            EventKind::RuleRemoved,
            "neha.rule.removed",
            json!({"rule": RULE, "bot": BOT, "user": OWNER}),
        ),
        (
            EventKind::SkillAdded,
            "neha.skill.added",
            json!({
                "skill": SKILL,
                "library": "space",
                "name": "deploy",
                "description": "Deploy the app.",
                "body": "# Deploy",
                "scripts": [{"name": "run.sh", "sha256": SHA256}],
            }),
        ),
        (
            EventKind::SkillUpdated,
            "neha.skill.updated",
            json!({
                "skill": SKILL,
                "library": "space",
                "name": "deploy",
                "description": "Deploy the app.",
                "body": "# Deploy again",
                "scripts": [{"name": "run.sh", "sha256": SHA256}],
            }),
        ),
        (
            EventKind::SkillRemoved,
            "neha.skill.removed",
            json!({"skill": SKILL}),
        ),
        (
            EventKind::BotSkillEnabled,
            "neha.bot.skill.enabled",
            json!({"bot": BOT, "skill": SKILL}),
        ),
        (
            EventKind::BotSkillDisabled,
            "neha.bot.skill.disabled",
            json!({"bot": BOT, "skill": SKILL}),
        ),
        (
            EventKind::McpServerAdded,
            "neha.mcp.server.added",
            json!({
                "server": SERVER,
                "name": "alpha",
                "url": "https://mcp.example/mcp",
                "scope": "space",
                "by": OWNER,
            }),
        ),
        (
            EventKind::McpServerUpdated,
            "neha.mcp.server.updated",
            json!({
                "server": SERVER,
                "url": "https://mcp.example/v2",
                "credential": false,
                "by": OWNER,
            }),
        ),
        (
            EventKind::McpServerRemoved,
            "neha.mcp.server.removed",
            json!({"server": SERVER}),
        ),
        (
            EventKind::McpServerAuthRequired,
            "neha.mcp.server.auth_required",
            json!({"server": SERVER, "auth_required": true, "scope": "space"}),
        ),
        (
            EventKind::McpOAuthClientSet,
            "neha.mcp.oauth_client.set",
            json!({
                "server": SERVER,
                "client_id": "client-123",
                "has_secret": false,
                "auth_method": "none",
                "by": OWNER,
                "scope": "space",
            }),
        ),
        (
            EventKind::McpOAuthClientCleared,
            "neha.mcp.oauth_client.cleared",
            json!({"server": SERVER, "by": OWNER, "scope": "space"}),
        ),
        (
            EventKind::BotMcpEnabled,
            "neha.bot.mcp.enabled",
            json!({"bot": BOT, "server": SERVER}),
        ),
        (
            EventKind::BotMcpDisabled,
            "neha.bot.mcp.disabled",
            json!({"bot": BOT, "server": SERVER}),
        ),
        (
            EventKind::PluginInstalled,
            "neha.plugin.installed",
            json!({
                "plugin": PLUGIN,
                "name": "alpha",
                "digest": SHA256,
                "source": "https://example.com/alpha.git",
                "servers": [],
                "skills": [],
            }),
        ),
        (
            EventKind::PluginUpdated,
            "neha.plugin.updated",
            json!({
                "plugin": PLUGIN,
                "name": "alpha",
                "version": "1.1.0",
                "digest": SHA256,
                "source": "https://example.com/alpha.git",
                "servers": [],
                "skills": [],
            }),
        ),
        (
            EventKind::PluginRemoved,
            "neha.plugin.removed",
            json!({"plugin": PLUGIN}),
        ),
        (
            EventKind::PluginEnabled,
            "neha.plugin.enabled",
            json!({"plugin": PLUGIN}),
        ),
        (
            EventKind::PluginDisabled,
            "neha.plugin.disabled",
            json!({"plugin": PLUGIN}),
        ),
        (
            EventKind::PluginReported,
            "neha.plugin.reported",
            json!({"plugin": PLUGIN, "skipped": ["optional skill skipped"]}),
        ),
        (
            EventKind::MemoryAdded,
            "neha.memory.added",
            json!({
                "memory": MEMORY,
                "bot": BOT,
                "kind": "rule",
                "scope": "owner",
                "author": OWNER,
                "author_bot": false,
                "acting": OWNER,
                "source": COMMAND,
                "source_kind": "command",
                "text": "Always run the tests before pushing.",
            }),
        ),
        (
            EventKind::MemoryRemoved,
            "neha.memory.removed",
            json!({"memory": MEMORY}),
        ),
        (
            EventKind::MemoryAnswered,
            "neha.memory.answered",
            json!({
                "run": RUN,
                "step": 1,
                "call": "call-1-0",
                "answer": "Removed.",
            }),
        ),
        (
            EventKind::ChatCompacted,
            "neha.chat.compacted",
            json!({
                "chat": CHAT,
                "bot": BOT,
                "up_to_seq": "7",
                "summary": "The deploy notes live in eng/deploy.md.",
            }),
        ),
        (
            EventKind::RunPlanned,
            "neha.run.planned",
            json!({
                "run": RUN,
                "step": 1,
                "call": "call-1-0",
                "entries": [{"title": "Ship the fix", "state": "pending"}],
            }),
        ),
        (
            EventKind::PlanUpdated,
            "neha.work_plan.updated",
            json!({
                "chat": CHAT,
                "thread": ROOT_MESSAGE,
                "run": RUN,
                "step": 1,
                "call": "call-1-0",
                "entries": [{
                    "title": "Ship the fix",
                    "state": "doing",
                    "note": "gates green",
                }],
            }),
        ),
        (
            EventKind::VaultRequested,
            "neha.vault.requested",
            json!({
                "request": REQUEST,
                "run": RUN,
                "chat": CHAT,
                "bot": BOT,
                "acting": OWNER,
                "step": 1,
                "index": 0,
                "call": "call-1-0",
                "kind": "secret",
                "name": "deploy-token",
                "label": "Deploy token",
                "purpose": "Sign in to the deploy service.",
            }),
        ),
        (
            EventKind::VaultSaved,
            "neha.vault.saved",
            json!({
                "entry": VAULT_ENTRY,
                "owner": OWNER,
                "kind": "secret",
                "name": "deploy-token",
                "label": "Deploy token",
                "hint": "Use for deploys.",
                "bots": "all",
            }),
        ),
        (
            EventKind::VaultAnswered,
            "neha.vault.answered",
            json!({
                "run": RUN,
                "step": 1,
                "call": "call-1-0",
                "answer": "Saved deploy-token.",
            }),
        ),
        (
            EventKind::VaultDeclined,
            "neha.vault.declined",
            json!({"request": REQUEST, "run": RUN, "user": OWNER}),
        ),
        (
            EventKind::CredentialExpired,
            "neha.credential.expired",
            json!({"request": REQUEST, "run": RUN}),
        ),
        (
            EventKind::VaultRemoved,
            "neha.vault.removed",
            json!({"entry": VAULT_ENTRY}),
        ),
        (
            EventKind::VaultUsed,
            "neha.vault.used",
            json!({"entry": VAULT_ENTRY, "bot": BOT, "computer": COMPUTER}),
        ),
        (
            EventKind::VaultUpdated,
            "neha.vault.updated",
            json!({
                "entry": VAULT_ENTRY,
                "owner": OWNER,
                "label": "Deploy token",
                "hint": "Use for staging deploys.",
                "bots": "all",
                "value_replaced": false,
            }),
        ),
        (
            EventKind::VaultRequestGranted,
            "neha.vault.request_granted",
            json!({
                "request": REQUEST,
                "run": RUN,
                "entry": VAULT_ENTRY,
                "bot": BOT,
                "persistent": true,
            }),
        ),
        (
            EventKind::ScreenControl,
            "neha.computer.control",
            json!({
                "session": "session-1",
                "bot": BOT,
                "controller": OWNER,
                "action": "claimed",
            }),
        ),
        (
            EventKind::RunWaiting,
            "neha.run.waiting",
            json!({
                "run": RUN,
                "reason": "takeover",
                "text": "Sign in, then tell me.",
            }),
        ),
        (
            EventKind::RunResumed,
            "neha.run.resumed",
            json!({
                "run": RUN,
                "reason": "takeover_declined",
                "instruction": "The User cannot take over; continue.",
            }),
        ),
        (
            EventKind::QuestionRequested,
            "neha.question.requested",
            json!({
                "question": QUESTION,
                "message": MESSAGE,
                "run": RUN,
                "chat": CHAT,
                "bot": BOT,
                "acting": OWNER,
                "step": 1,
                "index": 0,
                "call": "call-1-0",
                "input": {
                    "text": "Which environment?",
                    "options": ["Staging", "Production"],
                },
            }),
        ),
        (
            EventKind::QuestionDecided,
            "neha.question.decided",
            json!({
                "question": QUESTION,
                "run": RUN,
                "user": OWNER,
                "message": MESSAGE,
                "decision": {"kind": "answered", "text": "Staging", "option": 0},
            }),
        ),
        (
            EventKind::QuestionExpired,
            "neha.question.expired",
            json!({"question": QUESTION, "run": RUN}),
        ),
        (
            EventKind::AutomationAdded,
            "neha.automation.added",
            json!({
                "work": AUTOMATION,
                "bot": BOT,
                "conversation": CHAT,
                "creator": OWNER,
                "name": "Daily digest",
                "trigger": {"kind": "schedule", "daily": {"time": "09:00"}},
                "prompt": "Summarize the new issues.",
                "time_zone": "UTC",
            }),
        ),
        (
            EventKind::AutomationUpdated,
            "neha.automation.updated",
            json!({"work": AUTOMATION, "paused": true}),
        ),
        (
            EventKind::AutomationRemoved,
            "neha.automation.removed",
            json!({"work": AUTOMATION}),
        ),
        (
            EventKind::AutomationFired,
            "neha.automation.fired",
            json!({
                "work": AUTOMATION,
                "scheduled_at": "2025-01-01T00:00:00Z",
                "outcome": {"kind": "started", "run": RUN},
            }),
        ),
        (
            EventKind::AutomationFingerprint,
            "neha.automation.fingerprint",
            json!({"work": AUTOMATION, "fingerprint": SHA256}),
        ),
        (
            EventKind::AutomationAutoPaused,
            "neha.automation.auto_paused",
            json!({"work": AUTOMATION, "failures": 3}),
        ),
        (
            EventKind::AutomationStopped,
            "neha.automation.stopped",
            json!({
                "work": AUTOMATION,
                "bot": BOT,
                "creator": OWNER,
                "conversation": CHAT,
            }),
        ),
        (
            EventKind::NotificationMuted,
            "neha.notification.muted",
            json!({"user": OWNER, "scope": {"kind": "space"}, "muted": true}),
        ),
        (
            EventKind::SummonAdded,
            "neha.summon.added",
            json!({
                "summon": SUMMON,
                "message": MESSAGE,
                "chat": CHAT,
                "bot": BOT,
                "run": RUN,
                "acting": OWNER,
                "kind": "decision",
                "reason": "Pick the launch day",
            }),
        ),
        (
            EventKind::SummonDismissed,
            "neha.summon.dismissed",
            json!({"summon": SUMMON, "user": OWNER, "chat": CHAT}),
        ),
        (
            EventKind::UserInFlightMode,
            "neha.user.in_flight_mode",
            json!({"user": OWNER, "in_flight_mode": "steer"}),
        ),
        (
            EventKind::UserApprovalMode,
            "neha.user.approval_mode",
            json!({"user": OWNER, "approval_mode": "standard"}),
        ),
        (
            EventKind::UserWebSearchSet,
            "neha.user.web_search_set",
            json!({"user": OWNER, "web_search": {"mode": "off", "provider": "auto"}}),
        ),
        (
            EventKind::UserPrimaryBotSet,
            "neha.user.primary_bot_set",
            json!({"user": OWNER, "bot": BOT}),
        ),
        (
            EventKind::ApprovalExceptionAdded,
            "neha.approval_exception.added",
            json!({
                "user": OWNER,
                "id": "rule-1",
                "effect": "ask",
                "text": "Ask before emailing anyone outside the team",
                "enabled": true,
                "created_at": 1_700_000_000_000_000_i64,
            }),
        ),
        (
            EventKind::ApprovalExceptionRemoved,
            "neha.approval_exception.removed",
            json!({"user": OWNER, "id": "rule-1"}),
        ),
        (
            EventKind::ApprovalExceptionToggled,
            "neha.approval_exception.toggled",
            json!({"user": OWNER, "id": "builtin:payments", "enabled": false}),
        ),
        (
            EventKind::LabsFlagSet,
            "neha.labs.set",
            json!({"key": "space_experiment", "scope": "space", "enabled": true}),
        ),
    ]
}

/// Append-only gate: every event kind has one static historical payload that
/// passes the production decode and version checks.
///
/// The table pins each wire name and payload independently of today's writer,
/// so a renamed or removed field, a newly required field, a changed default or
/// alias, or a forgotten fixture for a new kind fails here with the wire name.
#[test]
fn every_event_kind_decodes_its_historical_payload_fixture() {
    use std::collections::HashSet;

    let fixtures = historical_event_fixtures();
    let mut covered = HashSet::new();
    let mut wire_names = HashSet::new();

    for (kind, wire, payload) in fixtures {
        assert_eq!(
            kind.as_str(),
            wire,
            "EventKind wire name changed for {kind:?}"
        );
        assert!(
            covered.insert(kind),
            "duplicate historical payload fixture for `{wire}`"
        );
        assert!(
            wire_names.insert(wire),
            "two historical payload fixtures share the wire name `{wire}`"
        );
        assert_eq!(
            wire.parse::<EventKind>()
                .unwrap_or_else(|error| panic!("`{wire}` must parse back to its kind: {error}")),
            kind,
            "`{wire}` must parse back to {kind:?}"
        );

        let decoded = kind.decode(&payload).unwrap_or_else(|error| {
            panic!("historical `{wire}` payload must decode: {error}\npayload: {payload}")
        });
        let encoded = serde_json::to_value(&decoded).expect("a decoded payload encodes");
        assert_eq!(
            encoded.get("kind").and_then(Value::as_str),
            Some(wire),
            "the decoded `{wire}` payload must carry its wire name"
        );

        kind.check_version(1, &payload).unwrap_or_else(|error| {
            panic!("historical `{wire}` payload must stay valid at version 1: {error}")
        });
        let supported = kind.supported_version();
        kind.check_version(supported, &payload)
            .unwrap_or_else(|error| {
                panic!(
                    "historical `{wire}` payload must stay valid at supported version {supported}: {error}"
                )
            });
    }

    let missing: Vec<&str> = EventKind::ALL
        .iter()
        .filter(|kind| !covered.contains(kind))
        .map(|kind| kind.as_str())
        .collect();
    assert!(
        missing.is_empty(),
        "historical payload fixtures are missing for event kinds: {missing:?}"
    );
    assert_eq!(
        EventKind::ALL.len(),
        142,
        "update the historical payload fixture table when EventKind changes"
    );
    assert_eq!(
        covered.len(),
        EventKind::ALL.len(),
        "every event kind must have exactly one historical payload fixture"
    );
}
