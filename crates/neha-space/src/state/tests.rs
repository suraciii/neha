
#[test]
fn board_task_waiting_replay_matches_blocking_and_passive_control_rules() {
    use neha::record::TaskState;

    let mut state = State::default();
    let owner = Id::new();
    let computer_id = Id::new();
    let bot = Id::new();
    let group = Id::new();
    bot_chat(&mut state, owner, bot, Id::new(), computer_id);
    a_user(&mut state, owner, 4);
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "owner": owner,
                "name": "Ops",
            }),
            5,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot},
                "role": "post",
            }),
            6,
        ))
        .unwrap();

    let mut seq = 7_i64;
    let start_task = |state: &mut State, seq: &mut i64| -> (Id, Id) {
        let root = Id::new();
        let task = Id::new();
        let run = Id::new();
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": root,
                    "chat": group,
                    "text": "work item",
                    "mentions": [],
                    "all_bots": false,
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        state
            .apply(&event(
                EventKind::TaskCreated,
                Author::User(owner),
                serde_json::json!({
                    "task": task,
                    "group": group,
                    "root_message": root,
                    "owner": owner,
                    "state": "ready",
                    "tags": [],
                    "needs": [],
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        state
            .apply(&acted_event(
                EventKind::TaskStateChanged,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "task": task,
                    "state": "claimed",
                    "run": run,
                    "bot": bot,
                    "by": owner,
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        let command = Id::new();
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "message": root,
                    "command": command,
                    "origin": "board_task",
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": group,
                    "bot": bot,
                    "command": command,
                    "message": root,
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        (task, run)
    };

    // 1. Passive Take control never blocks the Task; historical replay without
    // TaskStateChanged stays Claimed and completes cleanly.
    let (passive_task, passive_run) = start_task(&mut state, &mut seq);
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": passive_run, "reason": "control"}),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&passive_task].state, TaskState::Claimed);
    state
        .apply(&acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": passive_run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&passive_task].state, TaskState::Claimed);
    state
        .apply(&acted_event(
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "task": passive_task,
                "state": "completed",
                "run": null,
                "bot": null,
                "by": owner,
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": passive_run, "status": "succeeded", "reply": null}),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&passive_task].state, TaskState::Completed);

    // 2. Historical Control request replay without explicit TaskStateChanged:
    // RunWaiting(Takeover) blocks, TakeControl keeps blocked, and RunResumed
    // heals Blocked -> Claimed so TaskStateChanged(Completed) succeeds.
    let (takeover_task, takeover_run) = start_task(&mut state, &mut seq);
    let takeover_request = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": takeover_run,
                "reason": "takeover",
                "text": "Sign in, then tell me.",
                "request": takeover_request,
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&takeover_task].state, TaskState::Blocked);
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": takeover_run,
                "reason": "takeover",
                "text": "Sign in, then tell me.",
                "answer": "take_control",
                "request": takeover_request,
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&takeover_task].state, TaskState::Blocked);
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": takeover_run,
                "reason": "control",
                "answer": "take_control",
                "request": takeover_request,
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&takeover_task].state, TaskState::Blocked);
    state
        .apply(&acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": takeover_run,
                "reason": "takeover_accepted",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&takeover_task].state, TaskState::Claimed);
    state
        .apply(&acted_event(
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "task": takeover_task,
                "state": "completed",
                "run": null,
                "bot": null,
                "by": owner,
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": takeover_run, "status": "succeeded", "reply": null}),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&takeover_task].state, TaskState::Completed);

    // 3. Historical Credential request replay without explicit TaskStateChanged:
    // VaultRequested blocks and VaultSaved restores Claimed so completion commits.
    let (vault_task, vault_run) = start_task(&mut state, &mut seq);
    let vault_request = Id::new();
    state
        .apply(&acted_event(
            EventKind::VaultRequested,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "request": vault_request,
                "run": vault_run,
                "chat": group,
                "bot": bot,
                "acting": owner,
                "step": 1,
                "index": 0,
                "call": "call-0",
                "kind": "secret",
                "name": "deploy-key",
                "label": "Deploy key",
                "purpose": "Ship release",
                "replace": null,
                "expires_at": null,
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&vault_task].state, TaskState::Blocked);
    state
        .apply(&acted_event(
            EventKind::VaultSaved,
            Author::User(owner),
            owner,
            serde_json::json!({
                "entry": vault_request,
                "owner": owner,
                "kind": "secret",
                "name": "deploy-key",
                "label": "Deploy key",
                "hint": "Ship release",
                "bots": {"chosen": [bot]},
                "request": vault_request,
                "replaced": null,
                "sealed": Id::new(),
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    assert_eq!(state.tasks[&vault_task].state, TaskState::Claimed);
    state
        .apply(&acted_event(
            EventKind::TaskStateChanged,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "task": vault_task,
                "state": "completed",
                "run": null,
                "bot": null,
                "by": owner,
            }),
            seq,
        ))
        .unwrap();
    assert_eq!(state.tasks[&vault_task].state, TaskState::Completed);
}


#[test]
fn a_user_asks_until_their_own_event_says_never_ask() {
    let mut state = State::default();
    let owner = Id::new();
    let other = Id::new();
    a_user(&mut state, owner, 1);
    a_user(&mut state, other, 2);
    assert_eq!(
        state.approval_mode(owner),
        neha::record::ApprovalMode::Standard
    );
    state
        .apply(&event(
            EventKind::UserApprovalMode,
            Author::User(owner),
            serde_json::json!({"user": owner, "approval_mode": "never_ask"}),
            3,
        ))
        .unwrap();
    assert_eq!(
        state.approval_mode(owner),
        neha::record::ApprovalMode::NeverAsk
    );
    assert_eq!(
        state.approval_mode(other),
        neha::record::ApprovalMode::Standard,
        "one User's approval mode never changes another's"
    );
    // The event may name only its author.
    assert!(
        state
            .apply(&event(
                EventKind::UserApprovalMode,
                Author::User(owner),
                serde_json::json!({"user": other, "approval_mode": "never_ask"}),
                4,
            ))
            .is_err()
    );
}
