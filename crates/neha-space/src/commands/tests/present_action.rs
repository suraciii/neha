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
    let hosted = TestSpace::open_with_directory(
        DeploymentMode::Standalone,
        Arc::new(crate::server::test_support::TestSpaceDirectory),
    )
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
