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
    let seq = Seq::from_i64(19).expect("sequence fits");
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
