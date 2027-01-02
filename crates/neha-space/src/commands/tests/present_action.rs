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

async fn read_group_thread_context(
    space: &TestSpace,
    log: &neha_bot::run::RunLog<'_>,
    group: Id,
    thread: Id,
) -> Value {
    crate::commands::management::tool(
        &space.plane,
        log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::ReadContext(
            neha_loop::tools::ReadContextArguments {
                board: group,
                thread: Some(thread),
                page: None,
                tail: Some(10),
                before_seq: None,
            },
        ),
    )
    .await
    .expect("space_read_context reads the Group Thread")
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
async fn space_read_context_hides_page_titles_the_acting_user_cannot_read() {
    let space = TestSpace::open().await;
    let (owner, owner_bot, owner_chat, owner_run, members) = primary_bot_fixture(
        &space,
        Id::new(),
        "Ada",
        true,
        &[("Grace", false), ("Lin", false)],
    )
    .await;
    let member = members[0];
    let other = members[1];
    let owner_log = run_log_for(&space, (owner, owner_bot, owner_chat, owner_run));

    let member_computer = Id::new();
    let member_bot = Id::new();
    let member_chat = Id::new();
    space
        .record(
            Id::new(),
            "member-primary-bot",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(member),
                    json!({
                        "computer": member_computer,
                        "owner": member,
                        "kind": "hosted",
                        "workspace": "/tmp/member",
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(member),
                    json!({
                        "bot": member_bot,
                        "owner": member,
                        "name": "Member Bot",
                        "computer": member_computer,
                        "chat": member_chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(member),
                    json!({"chat": member_chat, "owner": member, "bot": member_bot}),
                ),
            ],
            json!({}),
        )
        .await;
    let member_run = seed_run(&space, member, member_bot, member_chat).await;
    let member_log = run_log_for(&space, (member, member_bot, member_chat, member_run));

    let group = seed_group(&space, owner, "Team", &[(member, "read")]).await;
    let page = Id::new();
    let thread = Id::new();
    let card_message = Id::new();
    space
        .record(
            Id::new(),
            "group-thread-page",
            vec![
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(owner_bot),
                    json!({
                        "page": page,
                        "owner": owner,
                        "bot": owner_bot,
                        "source_chat": group,
                        "title": "Private plan",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(owner_bot),
                    json!({
                        "page": page,
                        "version": 1,
                        "sha256": "a".repeat(64),
                        "size": 12,
                        "media_type": "text/html",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": thread, "chat": group, "text": "Thread root"}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({
                        "message": card_message,
                        "chat": group,
                        "text": "",
                        "reply_to": thread,
                        "card": {
                            "kind": neha::record::PAGE_CARD_KIND,
                            "input": {"page": page, "version": 1},
                        },
                    }),
                ),
                EventDraft::new(
                    EventKind::PageAccessChanged,
                    Author::User(owner),
                    json!({
                        "page": page,
                        "previous": neha::record::PageAccess::Group,
                        "access": neha::record::PageAccess::OwnerOnly,
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    let page_row = |read: &Value| {
        read["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|row| row["page"].as_object().map(|_| row["page"].clone()))
            .expect("the Page Card row")
    };

    let as_member = read_group_thread_context(&space, &member_log, group, thread).await;
    assert_eq!(page_row(&as_member), json!({"page": page, "version": 1}));
    let as_owner = read_group_thread_context(&space, &owner_log, group, thread).await;
    assert_eq!(
        page_row(&as_owner),
        json!({"page": page, "version": 1, "title": "Private plan"})
    );

    space
        .record(
            Id::new(),
            "group-thread-page-people",
            vec![EventDraft::new(
                EventKind::PageAccessChanged,
                Author::User(owner),
                json!({
                    "page": page,
                    "previous": neha::record::PageAccess::OwnerOnly,
                    "access": neha::record::PageAccess::People { users: vec![other] },
                }),
            )],
            json!({}),
        )
        .await;
    let as_member = read_group_thread_context(&space, &member_log, group, thread).await;
    assert_eq!(page_row(&as_member), json!({"page": page, "version": 1}));

    space
        .record(
            Id::new(),
            "group-thread-page-member",
            vec![EventDraft::new(
                EventKind::PageAccessChanged,
                Author::User(owner),
                json!({
                    "page": page,
                    "previous": neha::record::PageAccess::People { users: vec![other] },
                    "access": neha::record::PageAccess::People { users: vec![member] },
                }),
            )],
            json!({}),
        )
        .await;
    let as_member = read_group_thread_context(&space, &member_log, group, thread).await;
    assert_eq!(
        page_row(&as_member),
        json!({"page": page, "version": 1, "title": "Private plan"})
    );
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
        neha_loop::tools::SelfContainerCall::ListMyGroups {
            include_archived: false,
        },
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
                file_ids: Vec::new(),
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
            file_ids: Vec::new(),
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
                file_ids: Vec::new(),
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

#[tokio::test]
async fn task_context_tracks_draft_alignment_parked_draft_and_claimed_delivery() {
    let space = TestSpace::open().await;
    let (owner, _primary, _primary_chat, _primary_run, _members) =
        primary_bot_fixture(&space, Id::new(), "Ada", true, &[]).await;

    let specialist_computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    space
        .record(
            Id::new(),
            "seed-specialist-bot-task-ctx",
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
                        "bot": bot,
                        "owner": owner,
                        "name": "Neha Dev",
                        "computer": specialist_computer,
                        "chat": chat,
                    }),
                ),
                EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(owner),
                    json!({
                        "chat": chat,
                        "owner": owner,
                        "bot": bot,
                    }),
                ),
            ],
            json!({}),
        )
        .await;
    let run_id = seed_run(&space, owner, bot, chat).await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&run_id)
        .unwrap()
        .origin_attended = true;
    let log = run_log_for(&space, (owner, bot, chat, run_id));

    // Scenario 1: a 1:1 Chat Run never gets a Task context anchor.
    let (chat_snapshot, guard) = neha_bot::run::load_history_snapshot(
        space.plane.store.as_ref(),
        &space.plane.state,
        run_id,
    )
    .await
    .unwrap();
    drop(guard);
    assert_eq!(
        neha_bot::run::load_task_context(space.plane.store.backend(), &chat_snapshot).await,
        None
    );

    let project_group = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateGroup(
            neha_loop::tools::SelfCreateGroupArguments {
                name: "Neha Dev".to_owned(),
                description: Some("Core app design and delivery".to_owned()),
                canvas: Some("# Goals\nUnify Group and Board.".to_owned()),
            },
        ),
    )
    .await
    .unwrap();
    let group_id: Id = project_group["group"].as_str().unwrap().parse().unwrap();

    // Scenario 4: deferred backlog idea (`draft`, `start_run=false`) queues no Run.
    let parked = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateTask(
            neha_loop::tools::SelfCreateTaskArguments {
                group: group_id,
                title: Some("Remember to audit dark mode contrast".to_owned()),
                text: "Check contrast ratios later.".to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: false,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: Vec::new(),
            },
        ),
    )
    .await
    .unwrap();
    let parked_id: Id = parked["task"].as_str().unwrap().parse().unwrap();
    let parked_task = space
        .plane
        .store
        .reader()
        .task_by_id(parked_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(parked_task.state, neha::record::TaskState::Draft);
    assert_eq!(parked_task.active_run, None);
    let runs_after_park = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .filter(|r| r.chat == group_id)
        .count();
    assert_eq!(runs_after_park, 0);

    // Scenario 3 & 5: multi-turn design (`draft`, `start_run=true`) queues an alignment
    // Run without claiming and injects the `[Task context]` Draft anchor.
    let active_draft = crate::commands::runs::self_containers::execute(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateTask(
            neha_loop::tools::SelfCreateTaskArguments {
                group: group_id,
                title: Some("Mobile run details redesign".to_owned()),
                text: "Analyze the attached mobile run details screenshot and propose options."
                    .to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: true,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: Vec::new(),
            },
        ),
    )
    .await
    .unwrap();
    let draft_task_id: Id = active_draft["task"].as_str().unwrap().parse().unwrap();
    let draft_task = space
        .plane
        .store
        .reader()
        .task_by_id(draft_task_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(draft_task.state, neha::record::TaskState::Draft);
    assert_eq!(draft_task.active_run, None);

    let draft_run_id = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .find(|r| r.chat == group_id && r.thread_id == Some(draft_task.thread))
        .map(|r| r.id)
        .expect("start_run=true queued an alignment Run on the Draft Thread");
    let (draft_snapshot, guard) = neha_bot::run::load_history_snapshot(
        space.plane.store.as_ref(),
        &space.plane.state,
        draft_run_id,
    )
    .await
    .unwrap();
    drop(guard);
    let draft_ctx = neha_bot::run::load_task_context(space.plane.store.backend(), &draft_snapshot)
        .await
        .expect("Draft alignment Run gets Task context");
    assert!(draft_ctx.contains("\"Mobile run details redesign\""));
    assert!(draft_ctx.contains("`draft` (not started)"));
    assert!(draft_ctx.contains(&format!(
        "task_set_state(task=\"{draft_task_id}\", state=\"in_progress\")"
    )));

    // Recovery/resume keeps the `[Task context]` anchor intact on a recovered Run.
    let recovery_run_id = Id::new();
    let recovery_cmd = Id::new();
    space
        .record(
            Id::new(),
            "seed-draft-recovery-run",
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": recovery_run_id,
                        "bot": bot,
                        "chat": group_id,
                        "command": recovery_cmd,
                        "message": draft_task.root_message,
                        "origin": "user",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": recovery_run_id,
                        "bot": bot,
                        "chat": group_id,
                        "command": recovery_cmd,
                        "message": draft_task.root_message,
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let draft_run_view = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .get(&recovery_run_id)
        .cloned()
        .unwrap();
    let recovered = neha_bot::run::prepare_recovery_snapshot_with_memory_cutoff(
        space.plane.store.as_ref(),
        &space.plane.state,
        &draft_run_view,
        &neha_bot::run::McpCatalog::default(),
        &std::collections::HashMap::new(),
        None,
        None,
        &[],
        neha_bot::run::HostedComputerAvailability::Available,
    )
    .await
    .expect("recovery snapshot succeeds for Draft alignment Run");
    let recovered_history = match recovered {
        neha_bot::run::RecoveryPlan::Continue(plan) => plan.history,
        _ => panic!("expected Continue recovery plan"),
    };
    assert!(
        recovered_history
            .last()
            .and_then(|msg| msg.content.as_deref())
            .is_some_and(|text| text.contains("`draft` (not started)")),
        "recovered Draft Run history retains `[Task context]`"
    );

    // Subagent Runs inside the same Draft Thread receive no Task context.
    let mut sub_snapshot = draft_snapshot.clone();
    sub_snapshot.runs.get_mut(&draft_run_id).unwrap().subagent = Some(Id::new());
    assert_eq!(
        neha_bot::run::load_task_context(space.plane.store.backend(), &sub_snapshot).await,
        None
    );

    // Scenario 6 & 7: moving the idle Draft Task to Ready claims it immediately
    // and switches the anchor from Draft to Claimed.
    let owner_account = crate::identity::Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let context = space.context();
    let _ = crate::commands::board::task_set_state(
        crate::commands::CommandEnvelope {
            context: &context.board_env(),
            account: &owner_account,
            command_id: Id::new(),
            fingerprint: String::new(),
        },
        parked_id,
        neha::record::TaskState::Ready,
        None,
        None,
    )
    .await
    .unwrap();
    let claimed_task = space
        .plane
        .store
        .reader()
        .task_by_id(parked_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed_task.state, neha::record::TaskState::Claimed);
    let claimed_run_id = claimed_task
        .active_run
        .expect("Ready Group Task with an idle assignee is claimed onto a Run");
    let (claimed_snapshot, guard) = neha_bot::run::load_history_snapshot(
        space.plane.store.as_ref(),
        &space.plane.state,
        claimed_run_id,
    )
    .await
    .unwrap();
    drop(guard);
    let claimed_ctx =
        neha_bot::run::load_task_context(space.plane.store.backend(), &claimed_snapshot)
            .await
            .expect("Claimed delivery Run gets Task context");
    assert!(claimed_ctx.contains("\"Remember to audit dark mode contrast\""));
    assert!(claimed_ctx.contains("is in progress."));
    assert!(claimed_ctx.contains("Ending this turn does not complete the Task"));
    assert!(claimed_ctx.contains(&format!("task_complete(task=\"{parked_id}\")")));
    assert!(claimed_ctx.contains(&format!(
        "task_set_state(task=\"{parked_id}\", state=\"draft\")"
    )));
}

#[tokio::test]
async fn primary_bot_cold_start_creates_group_with_canvas_draft_task_and_chat_card() {
    let space = TestSpace::open().await;
    let (owner, primary, primary_chat, primary_run, _members) =
        primary_bot_fixture(&space, Id::new(), "Ada", true, &[]).await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&primary_run)
        .unwrap()
        .origin_attended = true;
    let log = run_log_for(&space, (owner, primary, primary_chat, primary_run));

    // Primary Bot sets up a private project Group with an initial Canvas.
    let created_group = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::CreateGroup(
            neha_loop::tools::CreateGroupArguments {
                name: "Phoenix".to_owned(),
                description: Some("Phoenix app roadmap and delivery".to_owned()),
                users: Vec::new(),
                bots: vec![primary],
                public: false,
                canvas: Some("# Phoenix\n- Repo: github.com/acme/phoenix\n".to_owned()),
            },
        ),
    )
    .await
    .expect("Primary Bot creates project Group with Canvas");
    assert_eq!(created_group["canvas_saved"], json!(true));
    let group_id: Id = created_group["group"].as_str().unwrap().parse().unwrap();
    {
        let state = space.plane.state.read().unwrap();
        let canvas = state
            .groups
            .get(&group_id)
            .and_then(|group| group.canvas.as_ref())
            .expect("Group Canvas was saved");
        assert!(canvas.content.contains("github.com/acme/phoenix"));
    }

    // Primary Bot routes a Draft alignment Task into that Group from Chat,
    // posting a clickable `task_ref` Card back into the Chat and queuing an
    // alignment Run with `[Task context]`.
    let routed = crate::commands::management::tool(
        &space.plane,
        &log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::RouteToBoard(
            neha_loop::tools::RouteToBoardArguments {
                board: group_id,
                canvas: None,
                task: Some(neha_loop::tools::BoardTaskArguments {
                    title: Some("Design billing export feature".to_owned()),
                    text: "Align on CSV export schema and permissions for Phoenix.".to_owned(),
                    state: Some(neha::record::TaskState::Draft),
                    start_run: true,
                    assignee: Some(primary),
                    tags: vec!["billing".to_owned()],
                    needs: Vec::new(),
                    file_ids: Vec::new(),
                }),
            },
        ),
    )
    .await
    .expect("Primary Bot routes Draft Task into project Group");
    assert_eq!(routed["state"], json!("draft"));
    let task_id: Id = routed["task"].as_str().unwrap().parse().unwrap();
    let card_msg_id: Id = routed["card_message"]
        .as_str()
        .expect("Primary Bot route from Chat posts a clickable Task Card")
        .parse()
        .unwrap();
    let card_msg = space
        .plane
        .store
        .reader()
        .message_by_id(card_msg_id)
        .await
        .unwrap()
        .expect("Task Card Message exists in Primary Bot Chat");
    assert_eq!(card_msg.chat, primary_chat);
    let card = card_msg.card.expect("Task Card payload");
    assert_eq!(card.kind, neha::record::TASK_CARD_KIND);
    let card_ref =
        neha::record::TaskCardReference::from_json_value(card.input.as_ref().unwrap()).unwrap();
    assert_eq!(card_ref.task, task_id);
    assert_eq!(card_ref.group, group_id);
    assert_eq!(card_ref.title, "Design billing export feature");
    assert_eq!(card_ref.state, neha::record::TaskState::Draft);

    // The queued alignment Run in the Group Thread sees the Draft `[Task context]`.
    let task_view = space
        .plane
        .store
        .reader()
        .task_by_id(task_id)
        .await
        .unwrap()
        .unwrap();
    let draft_run_id = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .find(|r| r.chat == group_id && r.thread_id == Some(task_view.thread))
        .map(|r| r.id)
        .expect("start_run=true queued alignment Run in Group Thread");
    let (snapshot, guard) = neha_bot::run::load_history_snapshot(
        space.plane.store.as_ref(),
        &space.plane.state,
        draft_run_id,
    )
    .await
    .unwrap();
    drop(guard);
    let ctx = neha_bot::run::load_task_context(space.plane.store.backend(), &snapshot)
        .await
        .expect("Primary Bot Group Draft Run gets Task context");
    assert!(ctx.contains("\"Design billing export feature\""));
    assert!(ctx.contains(&format!(
        "task_set_state(task=\"{task_id}\", state=\"in_progress\")"
    )));
}

#[tokio::test]
async fn hardening_forwards_files_fixes_self_root_enriches_cards_and_unifies_group_reads() {
    let space = TestSpace::open().await;
    let (owner, primary, primary_chat, primary_run, _members) =
        primary_bot_fixture(&space, Id::new(), "Ada", true, &[]).await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&primary_run)
        .unwrap()
        .origin_attended = true;

    let specialist_computer = Id::new();
    let specialist = Id::new();
    let specialist_chat = Id::new();
    let chat_file = Id::new();
    let other_file = Id::new();
    let sha = "a".repeat(64);
    let other_sha = "b".repeat(64);
    space
        .record(
            Id::new(),
            "seed-hardening-fixture",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": specialist_computer,
                        "owner": owner,
                        "name": "venus",
                        "kind": "hosted",
                        "workspace": "/tmp/venus",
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
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": chat_file,
                        "chat": specialist_chat,
                        "name": "mobile.png",
                        "media_type": "image/png",
                        "size": 128,
                        "sha256": sha,
                    }),
                ),
                EventDraft::new(
                    EventKind::FileAdded,
                    Author::User(owner),
                    json!({
                        "file": other_file,
                        "chat": primary_chat,
                        "name": "secret.png",
                        "media_type": "image/png",
                        "size": 64,
                        "sha256": other_sha,
                    }),
                ),
            ],
            json!({}),
        )
        .await;

    let specialist_run = seed_run(&space, owner, specialist, specialist_chat).await;
    space
        .plane
        .state
        .write()
        .unwrap()
        .runs
        .get_mut(&specialist_run)
        .unwrap()
        .origin_attended = true;
    let specialist_log = run_log_for(&space, (owner, specialist, specialist_chat, specialist_run));
    let primary_log = run_log_for(&space, (owner, primary, primary_chat, primary_run));

    // Create both a Group (with Canvas) and a standalone Board so `list_my_groups` covers both.
    let created_group = crate::commands::runs::self_containers::execute(
        &space.plane,
        &specialist_log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateGroup(
            neha_loop::tools::SelfCreateGroupArguments {
                name: "Neha Dev".to_owned(),
                description: Some("Core app".to_owned()),
                canvas: Some("# Neha Dev\nCanvas body".to_owned()),
            },
        ),
    )
    .await
    .unwrap();
    let group_id: Id = created_group["group"].as_str().unwrap().parse().unwrap();

    let created_board = crate::commands::runs::self_containers::execute(
        &space.plane,
        &specialist_log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateBoard(
            neha_loop::tools::SelfCreateBoardArguments {
                name: "Standalone Ops".to_owned(),
                description: Some("Ops".to_owned()),
                canvas: None,
                tags: Vec::new(),
            },
        ),
    )
    .await
    .unwrap();
    let board_id: Id = created_board["board"].as_str().unwrap().parse().unwrap();

    let listed = crate::commands::runs::self_containers::execute(
        &space.plane,
        &specialist_log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::ListMyGroups {
            include_archived: false,
        },
    )
    .await
    .unwrap();
    let entries = listed["groups"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|g| g["group"] == json!(group_id) && g["kind"] == json!("group")),
        "list_my_groups includes active Groups"
    );
    assert!(
        entries
            .iter()
            .any(|g| g["group"] == json!(board_id) && g["kind"] == json!("board")),
        "list_my_groups includes active standalone Boards"
    );

    // Bot `create_task` rejects Files from another Conversation (fail closed).
    assert!(
        crate::commands::runs::self_containers::execute(
            &space.plane,
            &specialist_log,
            Id::new(),
            neha_loop::tools::SelfContainerCall::CreateTask(
                neha_loop::tools::SelfCreateTaskArguments {
                    group: group_id,
                    title: Some("Exfil attempt".to_owned()),
                    text: "Should fail".to_owned(),
                    state: Some(neha::record::TaskState::Draft),
                    start_run: false,
                    assignee: None,
                    tags: Vec::new(),
                    needs: Vec::new(),
                    file_ids: vec![other_file],
                },
            ),
        )
        .await
        .is_err()
    );

    // Bot `create_task` with `file_ids` clones the screenshot into the Group,
    // attaches it to the Task root Message, skips the synthetic "Assigned to the Bot."
    // reply, and maps the self-authored Group Thread root to a User turn for the LLM.
    let created = crate::commands::runs::self_containers::execute(
        &space.plane,
        &specialist_log,
        Id::new(),
        neha_loop::tools::SelfContainerCall::CreateTask(
            neha_loop::tools::SelfCreateTaskArguments {
                group: group_id,
                title: Some("Mobile layout polish".to_owned()),
                text: "Review the attached mobile screenshot.".to_owned(),
                state: Some(neha::record::TaskState::Draft),
                start_run: true,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: vec![chat_file],
            },
        ),
    )
    .await
    .unwrap();
    let task_id: Id = created["task"].as_str().unwrap().parse().unwrap();
    let thread_id: Id = created["thread"].as_str().unwrap().parse().unwrap();
    let card_msg_id: Id = created["card_message"].as_str().unwrap().parse().unwrap();

    let thread_msgs = space
        .plane
        .store
        .reader()
        .message_page(neha_record::store::read::MessagePageQuery {
            chat: group_id,
            thread: Some(thread_id),
            roots_only: false,
            after: None,
            before: None,
            message: None,
            limit: 10,
        })
        .await
        .unwrap()
        .messages;
    assert_eq!(
        thread_msgs.len(),
        1,
        "self-assigned Draft Task must not append synthetic 'Assigned to the Bot.' reply"
    );
    let cloned_file_ids = thread_msgs[0].file_ids();
    assert_eq!(cloned_file_ids.len(), 1);
    let cloned_file = space
        .plane
        .store
        .reader()
        .file_by_id(cloned_file_ids[0])
        .await
        .unwrap()
        .expect("cloned Group File exists");
    assert_eq!(cloned_file.chat, group_id);
    assert_eq!(cloned_file.sha256, sha);

    let draft_run_id = space
        .plane
        .state
        .read()
        .unwrap()
        .runs
        .values()
        .find(|r| r.chat == group_id && r.thread_id == Some(thread_id))
        .map(|r| r.id)
        .expect("Draft alignment Run queued");
    let history = {
        let (draft_snapshot, guard) = neha_bot::run::load_history_snapshot(
            space.plane.store.as_ref(),
            &space.plane.state,
            draft_run_id,
        )
        .await
        .unwrap();
        neha_bot::run::history_messages_from_snapshot(
            &draft_snapshot,
            &guard,
            Some(thread_id),
            &std::collections::HashMap::new(),
        )
    };
    assert_eq!(
        history.first().map(|m| m.role),
        Some(neha_loop::Role::User),
        "self-authored Group Thread root must map to User role for Anthropic compatibility"
    );

    // Finish the Draft alignment Run so moving the Task to Ready can claim it
    // deterministically without relying on a background Run pump.
    space
        .record(
            Id::new(),
            "finish-draft-alignment-run",
            vec![
                EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(specialist),
                    json!({"run": draft_run_id, "status": "succeeded", "subagents_pending": false}),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;

    // Move Task to Ready with a new title and verify `conversation_read` enriches
    // the 1:1 Chat `task_ref` Card in place with live state + title.
    let owner_account = crate::identity::Account {
        id: owner,
        display_name: "Ada".to_owned(),
        is_admin: true,
        role: neha::role::Role::Owner,
    };
    let context = space.context();
    crate::commands::board::task_set_state(
        crate::commands::CommandEnvelope {
            context: &context.board_env(),
            account: &owner_account,
            command_id: Id::new(),
            fingerprint: String::new(),
        },
        task_id,
        neha::record::TaskState::Ready,
        Some("Mobile layout v2".to_owned()),
        None,
    )
    .await
    .unwrap();
    let page = crate::commands::conversation_read(
        &context.chats_env(),
        &owner_account,
        specialist_chat,
        None,
        None,
        None,
        Some(20),
        false,
        None,
    )
    .await
    .unwrap();
    let card_row = page.result["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == json!(card_msg_id))
        .expect("task_ref Card returned in conversation_read");
    assert_eq!(
        card_row["card"]["input"]["title"],
        json!("Mobile layout v2")
    );
    assert_eq!(card_row["card"]["input"]["state"], json!("claimed"));

    // `chat_read` also enriches embedded `task_ref` Cards in place.
    let chat_page = crate::commands::chat_read(
        &context.chats_env(),
        &owner_account,
        specialist_chat,
        None,
        None,
        Some(20),
        None,
    )
    .await
    .unwrap();
    let chat_card_row = chat_page.result["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == json!(card_msg_id))
        .expect("task_ref Card returned in chat_read");
    assert_eq!(
        chat_card_row["card"]["input"]["title"],
        json!("Mobile layout v2")
    );
    assert_eq!(chat_card_row["card"]["input"]["state"], json!("claimed"));

    // User creates an unassigned Draft Task in a plain Group forwarding a screenshot
    // and posting a `task_ref` Card into `source_chat` atomically; idempotent replay
    // returns the exact same `card_message`, and setting it to Ready without an
    // assignee is refused instead of stranding the Task.
    let user_task_cmd = Id::new();
    let user_task_fp = "unassigned-draft-with-card".to_owned();
    let unassigned = crate::commands::board::task_create(
        crate::commands::CommandEnvelope {
            context: &context.board_env(),
            account: &owner_account,
            command_id: user_task_cmd,
            fingerprint: user_task_fp.clone(),
        },
        group_id,
        "Unassigned backlog idea".to_owned(),
        None,
        Vec::new(),
        Vec::new(),
        crate::commands::TaskCreateOptions {
            title: Some("Idea".to_owned()),
            state: Some(neha::record::TaskState::Draft),
            start_run: false,
            file_ids: vec![chat_file],
            source_chat: Some(specialist_chat),
        },
    )
    .await
    .expect("plain Group accepts unassigned Draft Task");
    assert!(unassigned.result.get("card_message").is_some());
    assert!(
        unassigned.events.iter().any(|event| {
            event.kind == EventKind::MessageAdded
                && event.data["chat"] == json!(specialist_chat)
                && event.data["card"]["kind"] == json!(neha::record::TASK_CARD_KIND)
        }),
        "source_chat task_ref Card must commit atomically inside outcome.events"
    );
    let replayed = crate::commands::board::task_create(
        crate::commands::CommandEnvelope {
            context: &context.board_env(),
            account: &owner_account,
            command_id: user_task_cmd,
            fingerprint: user_task_fp,
        },
        group_id,
        "Unassigned backlog idea".to_owned(),
        None,
        Vec::new(),
        Vec::new(),
        crate::commands::TaskCreateOptions {
            title: Some("Idea".to_owned()),
            state: Some(neha::record::TaskState::Draft),
            start_run: false,
            file_ids: vec![chat_file],
            source_chat: Some(specialist_chat),
        },
    )
    .await
    .expect("idempotent replay succeeds");
    assert_eq!(
        replayed.result["card_message"],
        unassigned.result["card_message"]
    );
    let unassigned_id: Id = unassigned.result["task"].as_str().unwrap().parse().unwrap();
    assert!(
        crate::commands::board::task_set_state(
            crate::commands::CommandEnvelope {
                context: &context.board_env(),
                account: &owner_account,
                command_id: Id::new(),
                fingerprint: String::new(),
            },
            unassigned_id,
            neha::record::TaskState::Ready,
            None,
            None
        )
        .await
        .is_err(),
        "moving an unassigned plain-Group Draft to Ready must fail instead of stranding it"
    );

    // Primary Bot discovery & read parity on unified Groups:
    // `space_list_groups` omits full Canvas bodies and includes `canvas_present` + `tasks`,
    // `space_read_board` and `space_read_context` read Groups, and `space_update_group` archives/restores.
    let report_page = Id::new();
    space
        .record(
            Id::new(),
            "seed-group-page-card",
            vec![
                EventDraft::new(
                    EventKind::PageCreated,
                    Author::Bot(specialist),
                    json!({
                        "page": report_page,
                        "owner": owner,
                        "bot": specialist,
                        "source_chat": group_id,
                        "title": "Mobile layout report",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::PageSaved,
                    Author::Bot(specialist),
                    json!({
                        "page": report_page,
                        "version": 1,
                        "sha256": "c".repeat(64),
                        "size": 12,
                        "media_type": "text/html",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(specialist),
                    json!({
                        "message": Id::new(),
                        "chat": group_id,
                        "reply_to": thread_id,
                        "text": "",
                        "card": {
                            "kind": neha::record::PAGE_CARD_KIND,
                            "input": {"page": report_page, "version": 1},
                        },
                    }),
                )
                .acting(owner),
            ],
            json!({}),
        )
        .await;
    let groups_summary = crate::commands::management::tool(
        &space.plane,
        &primary_log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::ListGroups,
    )
    .await
    .unwrap();
    let group_row = groups_summary["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == json!(group_id))
        .expect("Group listed");
    assert_eq!(group_row["canvas_present"], json!(true));
    assert!(group_row.get("canvas").is_none());
    assert_eq!(group_row["tasks"]["total"], json!(2));

    let read_group = crate::commands::management::tool(
        &space.plane,
        &primary_log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::ReadBoard(neha_loop::tools::ReadBoardArguments {
            board: group_id,
            include_canvas: Some(true),
        }),
    )
    .await
    .expect("space_read_board reads unified Group");
    assert_eq!(read_group["board"]["kind"], json!("group"));
    assert_eq!(read_group["tasks_total"], json!(2));
    let read_tasks = read_group["tasks"].as_array().unwrap();
    let read_task = read_tasks
        .iter()
        .find(|row| row["task"] == json!(task_id))
        .expect("the Group read lists the Task");
    assert_eq!(read_task["title"], json!("Mobile layout v2"));
    let read_idea = read_tasks
        .iter()
        .find(|row| row["task"] == json!(unassigned_id))
        .expect("the Group read lists the unassigned Task");
    assert_eq!(read_idea["title"], json!("Idea"));
    assert!(
        read_group["canvas"]["content"]
            .as_str()
            .unwrap()
            .contains("Canvas body")
    );

    let read_thread = crate::commands::management::tool(
        &space.plane,
        &primary_log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::ReadContext(
            neha_loop::tools::ReadContextArguments {
                board: group_id,
                thread: Some(thread_id),
                page: None,
                tail: Some(10),
                before_seq: None,
            },
        ),
    )
    .await
    .expect("space_read_context reads Group Thread");
    let read_msgs = read_thread["messages"].as_array().unwrap();
    assert!(!read_msgs.is_empty());
    assert_eq!(read_msgs[0]["message"], json!(thread_id));
    assert_eq!(
        read_msgs[0]["text"],
        json!("Review the attached mobile screenshot.")
    );
    assert_eq!(read_msgs[0]["author_kind"], json!("bot"));
    assert_eq!(read_msgs[0]["author_name"], json!("Neha Dev"));
    assert_eq!(read_msgs[0]["files"].as_array().unwrap().len(), 1);
    let page_row = read_msgs
        .iter()
        .find(|row| row["page"].is_object())
        .expect("the Page Card Message carries its Page reference");
    assert_eq!(
        page_row["page"],
        json!({
            "page": report_page,
            "version": 1,
            "title": "Mobile layout report",
        })
    );
    assert_eq!(page_row["author_kind"], json!("bot"));
    assert_eq!(page_row["author_name"], json!("Neha Dev"));

    let archived = crate::commands::management::tool(
        &space.plane,
        &primary_log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::UpdateGroup(
            neha_loop::tools::UpdateGroupArguments {
                group: group_id,
                name: None,
                description: None,
                clear_description: false,
                archived: Some(true),
            },
        ),
    )
    .await
    .expect("space_update_group archives Group");
    assert_eq!(archived["archived"], json!(true));
    assert!(space.plane.state.read().unwrap().groups[&group_id].archived);

    // Restoring and renaming an archived Group in a single `space_update_group` call succeeds.
    let restored = crate::commands::management::tool(
        &space.plane,
        &primary_log,
        Id::new(),
        neha_loop::tools::SpaceManagementCall::UpdateGroup(
            neha_loop::tools::UpdateGroupArguments {
                group: group_id,
                name: Some("Neha Dev v2".to_owned()),
                description: None,
                clear_description: false,
                archived: Some(false),
            },
        ),
    )
    .await
    .expect("space_update_group restores and renames archived Group in one call");
    assert_eq!(restored["archived"], json!(false));
    {
        let state = space.plane.state.read().unwrap();
        let group = &state.groups[&group_id];
        assert!(!group.archived);
        assert_eq!(group.name, "Neha Dev v2");
    }
}
