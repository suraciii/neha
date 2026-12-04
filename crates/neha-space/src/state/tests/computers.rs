//! Desktop action and computer update replay tests.

use super::*;

#[test]
fn a_started_action_is_unknown_until_it_finishes() {
    let bot = Author::Bot(Id::new());
    let run = Id::new();
    let action = Id::new();
    let mut state = State::default();
    state
        .apply(&event(
            EventKind::RunStarted,
            bot,
            serde_json::json!({
                "run": run,
                "chat": Id::new(),
                "bot": Id::new(),
                "command": Id::new(),
                "message": Id::new(),
            }),
            1,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::RunStep,
            bot,
            serde_json::json!({"run": run, "step": 1, "tool_calls": 1}),
            2,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::ActionStarted,
            bot,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "shell",
                "arguments": {"command": "true"},
            }),
            3,
        ))
        .unwrap();

    let view = state.runs.get(&run).unwrap();
    assert_eq!(view.steps.len(), 1);
    assert_eq!(view.actions.len(), 1);
    assert_eq!(view.actions[0].status, ActionStatus::Unknown);

    state
        .apply(&event(
            EventKind::ActionFinished,
            bot,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "shell",
                "status": "succeeded",
                "output": "ok",
            }),
            4,
        ))
        .unwrap();

    let view = state.runs.get(&run).unwrap();
    assert_eq!(view.actions[0].status, ActionStatus::Succeeded);
    assert_eq!(view.actions[0].output, "ok");
}

#[test]
fn an_exclusive_update_with_two_bots_is_refused_on_replay() {
    let owner = Id::new();
    let (computer, first, second) = (Id::new(), Id::new(), Id::new());
    let mut state = State::default();
    bot_chat(&mut state, owner, first, Id::new(), computer);
    // The old Hosted Computer starts exclusive; make it shared before a
    // second Bot can join, then try to take sharing back.
    state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "shared"}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": second,
                "owner": owner,
                "name": "Other",
                "computer": computer,
                "chat": Id::new(),
            }),
            5,
        ))
        .unwrap();
    let error = state
        .apply(&event(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({"computer": computer, "sharing": "exclusive"}),
            6,
        ))
        .unwrap_err();
    assert_eq!(error, "an exclusive Computer cannot hold more than one Bot");
}
