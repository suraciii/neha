//! The `present_action` navigation-only action Card tool.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{ActionCardInput, ActionTarget, Author, EventDraft, EventKind};
use serde_json::{Value, json};

use super::super::fixtures::TestSpace;
use super::test_support::{primary_bot_fixture, run_log_for, seed_board, seed_group, seed_run};
use crate::config::DeploymentMode;

fn input_with_label(target: Value, label: &str) -> ActionCardInput {
    let value = json!({"target": target, "label": label});
    let input: ActionCardInput = serde_json::from_value(value).expect("typed target");
    input
}

async fn present(
    space: &TestSpace,
    log: &neha_bot::run::RunLog<'_>,
    target: Value,
) -> Result<Value, crate::error::ApiError> {
    let input = input_with_label(target, "Open");
    let action = Id::new();
    let result =
        crate::commands::management::present_action(&space.plane, log, action, input).await;
    if result.is_ok() {
        log.cards.lock().unwrap().clear();
    }
    result
}

#[tokio::test]
async fn present_action_checks_every_target_against_the_space_state() {
    let space = TestSpace::open().await;
    let (owner, bot, chat, run, members) =
        primary_bot_fixture(&space, Id::new(), "Ada", true, &[("Grace", false)]).await;
    let other = members[0];
    let board = seed_board(&space, owner, "Launch", &[]).await;
    let shared_board = seed_board(&space, other, "Shared", &[(owner, "post")]).await;
    let group = seed_group(&space, owner, "Team", &[]).await;
    let (plugin, _digest) = space.install_package(owner, "acme").await;
    let log = run_log_for(&space, (owner, bot, chat, run));

    for target in [
        json!({"kind":"settings","section":"preferences"}),
        json!({"kind":"settings","section":"models"}),
        json!({"kind":"settings","section":"computers"}),
        json!({"kind":"settings","section":"computers","add":true}),
        json!({"kind":"settings","section":"channels"}),
        json!({"kind":"settings","section":"approvals"}),
        json!({"kind":"settings","section":"usage"}),
        json!({"kind":"settings","section":"vault"}),
        json!({"kind":"settings","section":"account"}),
        json!({"kind":"settings","section":"general"}),
        json!({"kind":"settings","section":"members"}),
        json!({"kind":"remote_access"}),
        json!({"kind":"plugins","tab":"discover"}),
        json!({"kind":"plugins","tab":"added"}),
        json!({"kind":"plugins","plugin":"linear"}),
        json!({"kind":"plugins","plugin":"gmail"}),
        json!({"kind":"plugins","plugin":"acme"}),
        json!({"kind":"plugins","plugin": plugin.to_string()}),
        json!({"kind":"automations"}),
        json!({"kind":"board","board_id": board}),
        json!({"kind":"board","board_id": board, "open":"view"}),
        json!({"kind":"board","board_id": board, "open":"share"}),
        json!({"kind":"group","group_id": group}),
        json!({"kind":"group","group_id": group, "open":"members"}),
    ] {
        let answer = present(&space, &log, target.clone())
            .await
            .unwrap_or_else(|error| panic!("{target} refused: {}", error.message()));
        assert_eq!(answer, json!({"presented": true}));
        assert!(
            log.cards.lock().unwrap().is_empty(),
            "each accepted case cleared its staged Card"
        );
    }

    for target in [
        json!({"kind":"plugins","plugin":"not-installed"}),
        json!({"kind":"board","board_id": Id::new()}),
        json!({"kind":"group","group_id": Id::new()}),
        json!({"kind":"board","board_id": shared_board, "open":"share"}),
    ] {
        let error = present(&space, &log, target.clone())
            .await
            .expect_err("invalid target is refused");
        assert!(
            matches!(
                error.code(),
                neha::error::ErrorCode::NotFound | neha::error::ErrorCode::Forbidden
            ),
            "{target}: {}",
            error.message()
        );
        assert!(
            log.cards.lock().unwrap().is_empty(),
            "a refused target stages no Card"
        );
    }
    // A readable Board where the acting User holds only Post refuses sharing.
    let _ = shared_board;
    // Invalid Card text is refused before any target check stages a Card.
    let input = ActionCardInput {
        target: ActionTarget::Automations,
        label: " ".to_owned(),
        description: None,
    };
    let error = crate::commands::management::present_action(&space.plane, &log, Id::new(), input)
        .await
        .expect_err("a blank label is refused");
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert!(log.cards.lock().unwrap().is_empty());
}

#[tokio::test]
async fn present_action_honours_the_solo_local_and_deployment_boundaries() {
    // A personal Local Space: one Member.
    let space = TestSpace::open().await;
    let (owner, bot, chat, run, _) = primary_bot_fixture(&space, Id::new(), "Ada", true, &[]).await;
    let board = seed_board(&space, owner, "Launch", &[]).await;
    let group = seed_group(&space, owner, "Team", &[]).await;
    let log = run_log_for(&space, (owner, bot, chat, run));
    for target in [
        json!({"kind":"settings","section":"general"}),
        json!({"kind":"settings","section":"members"}),
        json!({"kind":"board","board_id": board, "open":"share"}),
    ] {
        let error = present(&space, &log, target.clone())
            .await
            .expect_err("a soloLocal Space refuses this target");
        assert_eq!(error.code(), neha::error::ErrorCode::Forbidden, "{target}");
    }
    for target in [
        json!({"kind":"settings","section":"models"}),
        json!({"kind":"settings","section":"account"}),
        json!({"kind":"settings","section":"computers","add":true}),
        json!({"kind":"remote_access"}),
        json!({"kind":"board","board_id": board}),
        json!({"kind":"group","group_id": group, "open":"members"}),
        json!({"kind":"automations"}),
        json!({"kind":"plugins","tab":"discover"}),
    ] {
        present(&space, &log, target.clone())
            .await
            .unwrap_or_else(|error| panic!("{target} refused in Local: {}", error.message()));
    }

    // A Hosted deployment refuses remote access but allows Space settings and
    // Board sharing.
    let hosted = TestSpace::builder()
        .deployment(DeploymentMode::Standalone)
        .directory(Arc::new(crate::server::test_support::TestSpaceDirectory))
        .open()
        .await;
    let (owner, bot, chat, run, _) =
        primary_bot_fixture(&hosted, Id::new(), "Ada", true, &[("Grace", false)]).await;
    let board = seed_board(&hosted, owner, "Launch", &[]).await;
    let log = run_log_for(&hosted, (owner, bot, chat, run));
    let error = present(&hosted, &log, json!({"kind":"remote_access"}))
        .await
        .expect_err("remote access is Local-only");
    assert_eq!(error.code(), neha::error::ErrorCode::Forbidden);
    present(
        &hosted,
        &log,
        json!({"kind":"settings","section":"general"}),
    )
    .await
    .expect("a Hosted Space opens general settings");
    present(
        &hosted,
        &log,
        json!({"kind":"board","board_id": board, "open":"share"}),
    )
    .await
    .expect("a Hosted Board manager may open the share sheet");
}

#[tokio::test]
async fn present_action_allows_two_cards_per_run_and_stages_nothing_on_refusal() {
    let space = TestSpace::open().await;
    let (owner, bot, chat, run, _) =
        primary_bot_fixture(&space, Id::new(), "Ada", true, &[("Grace", false)]).await;
    let log = run_log_for(&space, (owner, bot, chat, run));
    let first = Id::new();
    let second = Id::new();
    let third = Id::new();
    for action in [first, second] {
        crate::commands::management::present_action(
            &space.plane,
            &log,
            action,
            input_with_label(json!({"kind":"automations"}), "Open"),
        )
        .await
        .expect("the first two action Cards are accepted");
    }
    let error = crate::commands::management::present_action(
        &space.plane,
        &log,
        third,
        input_with_label(json!({"kind":"automations"}), "Open"),
    )
    .await
    .expect_err("the third action Card in one Run is refused");
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    {
        let cards = log.cards.lock().unwrap();
        assert_eq!(cards.len(), 2);
        assert!(cards.contains_key(&first));
        assert!(cards.contains_key(&second));
        assert!(
            !cards.contains_key(&third),
            "the refused third Card is not staged"
        );
        let draft = &cards[&first][0];
        let card: neha::record::CardData =
            serde_json::from_value(draft.data["card"].clone()).unwrap();
        assert_eq!(card.kind, neha::record::ACTION_CARD_KIND);
        assert!(card.validate().is_ok());
        assert_eq!(draft.data["run"], json!(run));
        let input = &draft.data["card"]["input"];
        assert_eq!(input["label"], "Open");
        assert_eq!(input["target"]["kind"], "automations");
    }

    // Another Run has its own two-Card budget.
    let second_run = seed_run(&space, owner, bot, chat).await;
    let second_log = run_log_for(&space, (owner, bot, chat, second_run));
    for _ in 0..2 {
        crate::commands::management::present_action(
            &space.plane,
            &second_log,
            Id::new(),
            input_with_label(json!({"kind":"automations"}), "Open"),
        )
        .await
        .expect("a fresh Run may present two action Cards");
    }
    let error = crate::commands::management::present_action(
        &space.plane,
        &second_log,
        Id::new(),
        input_with_label(json!({"kind":"automations"}), "Open"),
    )
    .await
    .expect_err("the fresh Run refuses a third Card too");
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert_eq!(second_log.cards.lock().unwrap().len(), 2);

    // Recorded action Cards of the same Run count toward the budget too.
    let third_run = seed_run(&space, owner, bot, chat).await;
    let recorded_message = Id::new();
    let card_input = json!({
        "target": {"kind": "automations"},
        "label": "Open",
    });
    space
        .record(
            Id::new(),
            "seed-action-card",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    json!({
                        "message": recorded_message,
                        "chat": chat,
                        "text": "",
                        "run": third_run,
                        "card": {"kind": "action", "input": card_input},
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let third_log = run_log_for(&space, (owner, bot, chat, third_run));
    crate::commands::management::present_action(
        &space.plane,
        &third_log,
        Id::new(),
        input_with_label(json!({"kind":"automations"}), "Open"),
    )
    .await
    .expect("one Card with one recorded Card still fits");
    let error = crate::commands::management::present_action(
        &space.plane,
        &third_log,
        Id::new(),
        input_with_label(json!({"kind":"automations"}), "Open"),
    )
    .await
    .expect_err("two Cards with one recorded Card do not fit");
    assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    assert_eq!(third_log.cards.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn present_action_stores_its_normalized_target_and_never_submits_a_write() {
    let space = TestSpace::open().await;
    let (owner, bot, chat, run, _) =
        primary_bot_fixture(&space, Id::new(), "Ada", true, &[("Grace", false)]).await;
    let board = seed_board(&space, owner, "Launch", &[]).await;
    let log = run_log_for(&space, (owner, bot, chat, run));
    let action = Id::new();
    let input: ActionCardInput = serde_json::from_value(json!({
        "target": {"kind": "board", "board_id": board, "open": "share"},
        "label": " 打开看板设置 ",
        "description": " 与同事分享这个看板 ",
    }))
    .unwrap();
    let granted_before = {
        let state = space.plane.state.read().unwrap();
        serde_json::to_value(state.boards[&board].members.clone()).unwrap()
    };
    crate::commands::management::present_action(&space.plane, &log, action, input)
        .await
        .expect("a Board manager presents the share sheet action");
    let cards = log.cards.lock().unwrap();
    let draft = &cards[&action][0];
    let card: neha::record::CardData = serde_json::from_value(draft.data["card"].clone()).unwrap();
    assert!(card.validate().is_ok());
    assert_eq!(
        card.input.as_ref().unwrap(),
        &json!({
            "target": {"kind": "board", "board_id": board, "open": "share"},
            "label": "打开看板设置",
            "description": "与同事分享这个看板",
        })
    );
    drop(cards);
    let granted_after = {
        let state = space.plane.state.read().unwrap();
        serde_json::to_value(state.boards[&board].members.clone()).unwrap()
    };
    assert_eq!(granted_before, granted_after, "presenting never writes");
}

#[tokio::test]
async fn concurrent_present_action_calls_in_one_run_still_cap_at_two_cards() {
    let space = TestSpace::open().await;
    let (owner, bot, chat, run, _) =
        primary_bot_fixture(&space, Id::new(), "Ada", true, &[("Grace", false)]).await;
    let log = run_log_for(&space, (owner, bot, chat, run));
    let call = |action| {
        crate::commands::management::present_action(
            &space.plane,
            &log,
            action,
            input_with_label(json!({"kind": "automations"}), "Open"),
        )
    };
    let (first, second, third, fourth) = tokio::join!(
        call(Id::new()),
        call(Id::new()),
        call(Id::new()),
        call(Id::new())
    );
    let results = [first, second, third, fourth];
    let accepted = results.iter().filter(|result| result.is_ok()).count();
    let refused: Vec<_> = results.into_iter().filter_map(Result::err).collect();
    assert_eq!(accepted, 2, "exactly two concurrent calls stage Cards");
    assert_eq!(refused.len(), 2, "the remaining calls are refused");
    for error in refused {
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(
            error.message().contains("at most two"),
            "{}",
            error.message()
        );
    }
    assert_eq!(
        log.cards.lock().unwrap().len(),
        2,
        "no third Card is staged"
    );
}

#[tokio::test]
async fn non_primary_bot_in_owner_chat_creates_solo_board_group_and_presents_action() {
    let space = TestSpace::open().await;
    let (owner, primary, primary_chat, primary_run, members) =
        primary_bot_fixture(&space, Id::new(), "Ada", true, &[("Grace", false)]).await;
    let other = members[0];

    // Seed a non-Primary specialist Bot owned by Ada and its 1:1 Chat.
    let specialist_computer = Id::new();
    let specialist = Id::new();
    let specialist_chat = Id::new();
    space
        .record(
            Id::new(),
            "seed-specialist-bot",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": specialist_computer,
                        "owner": owner,
                        "name": "pluto",
                        "kind": "hosted",
                        "workspace": "/tmp/specialist",
                        "sharing": "exclusive",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(owner),
                    json!({
                        "bot": specialist,
                        "owner": owner,
                        "name": "Neha Dev",
                        "computer": specialist_computer,
                        "chat": specialist_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({
                        "chat": specialist_chat,
                        "owner": owner,
                        "bot": specialist,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let specialist_run = seed_run(&space, owner, specialist, specialist_chat).await;
    let log = run_log_for(&space, (owner, specialist, specialist_chat, specialist_run));

    // Unattended run (`origin_attended == false`) is refused by the gate.
    assert!(
        crate::commands::runs::self_containers::execute(
            &space.plane,
            &log,
            Id::new(),
            neha_loop::tools::SelfContainerCall::CreateGroup(
                neha_loop::tools::SelfCreateGroupArguments {
                    name: "unattended".to_owned(),
                    description: None,
                    canvas: None,
                },
            ),
        )
        .await
        .is_err(),
        "unattended Run cannot create containers"
    );

    // Mark the 1:1 owner Run attended (matching a live user-sent message).
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&specialist_run)
        .unwrap()
        .origin_attended = true;

    // 1. Eligible non-Primary Bot creates a private solo Board with Canvas.
    let board_result = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateBoard(
            neha_loop::tools::SelfCreateBoardArguments {
                name: "Neha Roadmap".to_owned(),
                description: Some("Track delivery".to_owned()),
                canvas: Some("# Goals\nShip cleanly".to_owned()),
                tags: vec!["rust".to_owned()],
            },
        ),
    )
    .await
    .expect("eligible non-Primary Bot creates solo Board");
    let board_id: Id = board_result["board"].as_str().unwrap().parse().unwrap();
    assert_eq!(board_result["canvas_saved"], json!(true));
    {
        let state = space.plane.state.read().unwrap();
        let board = &state.boards[&board_id];
        assert_eq!(board.owner, owner);
        assert_eq!(board.claimants, vec![specialist]);
        assert!(board.everyone.is_none(), "solo Board stays private");
    }

    // 2. Eligible non-Primary Bot creates a private solo Group containing owner + self.
    let group_result = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateGroup(
            neha_loop::tools::SelfCreateGroupArguments {
                name: "neha-dev".to_owned(),
                description: Some("Dev threads".to_owned()),
                canvas: None,
            },
        ),
    )
    .await
    .expect("eligible non-Primary Bot creates solo Group");
    let group_id: Id = group_result["group"].as_str().unwrap().parse().unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let group = &state.groups[&group_id];
        assert_eq!(group.owner, owner);
        assert!(group.everyone.is_none(), "solo Group stays private");
        let bot_members: Vec<_> = group
            .members
            .iter()
            .filter_map(|entry| match entry.member {
                neha::record::GroupMemberRef::Bot { id } => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(bot_members, vec![specialist]);
    }

    // 3. Eligible non-Primary Bot can follow up with `present_action` opening the new Group/Board.
    present(
        &space,
        &log,
        json!({"kind": "group", "group_id": group_id, "open": "members"}),
    )
    .await
    .expect("eligible non-Primary Bot presents action Card");

    // 4. Gate refuses Primary Bot (uses space_*), shared Group runs, and non-owner runs.
    let primary_log = run_log_for(&space, (owner, primary, primary_chat, primary_run));
    let err = crate::commands::runs::self_containers::execute(
        &space.plane,
        &primary_log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateGroup(
            neha_loop::tools::SelfCreateGroupArguments {
                name: "nope".to_owned(),
                description: None,
                canvas: None,
            },
        ),
    )
    .await
    .expect_err("Primary Bot uses space_* rather than self-container tools");
    assert_eq!(err.code(), neha::error::ErrorCode::Forbidden);

    let group_run = seed_run(&space, owner, specialist, group_id).await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&group_run)
        .unwrap()
        .origin_attended = true;
    let mut group_log = run_log_for(&space, (owner, specialist, specialist_chat, specialist_run));
    group_log.chat = group_id;
    group_log.run = group_run;
    assert!(
        crate::commands::runs::self_containers::execute(
            &space.plane,
            &group_log,
            Id::new(),
            neha_loop::tools::SelfContainerCall::CreateGroup(
                neha_loop::tools::SelfCreateGroupArguments {
                    name: "from-group".to_owned(),
                    description: None,
                    canvas: None,
                },
            ),
        )
        .await
        .is_err(),
        "Group runs cannot create containers"
    );
    assert!(
        present(
            &space,
            &group_log,
            json!({"kind": "group", "group_id": group_id}),
        )
        .await
        .is_err(),
        "non-Primary Bot cannot present_action from a Group"
    );

    let other_chat = Id::new();
    space
        .record(
            Id::new(),
            "seed-other-chat",
            vec![
                EventDraft::new(
                    EventKind::BotAccessChanged,
                    Author::User(owner),
                    json!({
                        "bot": specialist,
                        "access": {"kind": "everyone"},
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(other),
                    json!({
                        "chat": other_chat,
                        "owner": other,
                        "bot": specialist,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let non_owner_run = seed_run(&space, other, specialist, other_chat).await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&non_owner_run)
        .unwrap()
        .origin_attended = true;
    let non_owner_log = run_log_for(&space, (other, specialist, other_chat, non_owner_run));
    assert!(
        crate::commands::runs::self_containers::execute(
            &space.plane,
            &non_owner_log,
            Id::new(),
            neha_loop::tools::SelfContainerCall::CreateGroup(
                neha_loop::tools::SelfCreateGroupArguments {
                    name: "from-other".to_owned(),
                    description: None,
                    canvas: None,
                },
            ),
        )
        .await
        .is_err(),
        "non-owner cannot create containers"
    );

    // 4. Eligible non-Primary Bot creates a Group with Canvas, lists its active
    //    Groups, and creates a Draft Task in that Group posting a task_ref Card
    //    back into the 1:1 Chat.
    let project_group = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateGroup(
            neha_loop::tools::SelfCreateGroupArguments {
                name: "neha-product".to_owned(),
                description: Some("Unified Group/Board project".to_owned()),
                canvas: Some("# Goals\n- Ship unified Group/Board".to_owned()),
            },
        ),
    )
    .await
    .expect("create_group with canvas succeeds");
    assert_eq!(project_group["canvas_saved"], json!(true));
    let project_group_id: Id = project_group["group"].as_str().unwrap().parse().unwrap();

    let listed = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::ListMyGroups,
    )
    .await
    .expect("list_my_groups succeeds");
    assert!(
        listed["groups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["group"] == project_group["group"] && g["task_count"] == json!(0))
    );

    let created = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateTask(
            neha_loop::tools::SelfCreateTaskArguments {
                group: project_group_id,
                title: Some("Design onboarding".to_owned()),
                text: "Let's align on the onboarding flow.".to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: false,
                assignee: None,
                tags: vec!["ux".to_owned()],
                needs: Vec::new(),
            },
        ),
    )
    .await
    .expect("create_task from 1:1 Chat succeeds");
    assert_eq!(created["state"], json!("draft"));
    assert_eq!(created["title"], json!("Design onboarding"));
    let card_msg_id: Id = created["card_message"].as_str().unwrap().parse().unwrap();
    let card_msg = space
        .plane
        .store
        .reader()
        .message_by_id(card_msg_id)
        .await
        .unwrap()
        .expect("task_ref Card Message exists in 1:1 Chat");
    assert_eq!(card_msg.chat, specialist_chat);
    let card = card_msg.card.expect("Message carries a task_ref Card");
    assert_eq!(card.kind, neha::record::TASK_CARD_KIND);
    let card_ref = neha::record::TaskCardReference::from_json_value(card.input.as_ref().unwrap())
        .expect("task_ref Card input decodes cleanly");
    assert_eq!(card_ref.group, project_group_id);
    assert_eq!(card_ref.title, "Design onboarding");
    assert_eq!(card_ref.state, neha::record::TaskState::Draft);

    // 5. Fallback title skips bare @mention lines and retries with the same
    //    action id return the original task and card_message without duplicates.
    let retry_action = Id::new();
    let mention_args = || {
        neha_loop::tools::SelfContainerCall::CreateTask(neha_loop::tools::SelfCreateTaskArguments {
            group: project_group_id,
            title: None,
            text: "@neha-dev\nImplement dark mode".to_owned(),
            state: Some(neha::record::TaskState::Draft),
            start_run: false,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
        })
    };
    let first = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        retry_action,
        mention_args(),
    )
    .await
    .expect("bare-mention fallback succeeds");
    let second = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        retry_action,
        mention_args(),
    )
    .await
    .expect("idempotent retry succeeds");
    assert_eq!(first["task"], second["task"]);
    assert_eq!(first["card_message"], second["card_message"]);
    let fallback_card_id: Id = first["card_message"].as_str().unwrap().parse().unwrap();
    let fallback_card = space
        .plane
        .store
        .reader()
        .message_by_id(fallback_card_id)
        .await
        .unwrap()
        .unwrap()
        .card
        .unwrap();
    let fallback_ref =
        neha::record::TaskCardReference::from_json_value(fallback_card.input.as_ref().unwrap())
            .unwrap();
    assert_eq!(fallback_ref.title, "Implement dark mode");

    let bare_only = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateTask(
            neha_loop::tools::SelfCreateTaskArguments {
                group: project_group_id,
                title: None,
                text: "@neha-dev".to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: false,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
            },
        ),
    )
    .await
    .expect("all-mention fallback uses default title");
    let bare_card_id: Id = bare_only["card_message"].as_str().unwrap().parse().unwrap();
    let bare_card = space
        .plane
        .store
        .reader()
        .message_by_id(bare_card_id)
        .await
        .unwrap()
        .unwrap()
        .card
        .unwrap();
    let bare_ref =
        neha::record::TaskCardReference::from_json_value(bare_card.input.as_ref().unwrap())
            .unwrap();
    assert_eq!(bare_ref.title, "Task");
}
