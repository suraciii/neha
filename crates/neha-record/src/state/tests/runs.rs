//! Run projection, handoff, wait and resume replay tests.

use super::*;

/// Marks every active Run's prior-trace inheritance resolved, as the live Run
/// start path does. These replay-only tests exercise action and reply taint
/// without a record behind them.
fn resolve_prior_traces(state: &mut ReplayState) {
    for run in state.hot.runs.keys().copied().collect::<Vec<_>>() {
        state.hot.prior_trace_taint_resolved.insert(run);
    }
}

#[test]
fn a_queued_run_waits_its_turn() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (first, second) = (Id::new(), Id::new());
    let command = Id::new();
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);
    for (seq, run) in [(4, first), (5, second)] {
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                bot,
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot_id,
                    "command": command,
                    "message": Id::new(),
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&event(
            EventKind::RunStarted,
            bot,
            serde_json::json!({
                "run": first,
                "chat": chat,
                "bot": bot_id,
                "command": command,
                "message": Id::new(),
            }),
            6,
        ))
        .unwrap();

    let first = &state.runs[&first];
    assert_eq!(first.status, RunStatus::Running);
    assert_eq!(first.seq, Seq::from_i64(4).unwrap());
    let active = state.active_runs(bot_id);
    assert_eq!(
        active.iter().map(|run| run.seq).collect::<Vec<_>>(),
        [Seq::from_i64(4).unwrap(), Seq::from_i64(5).unwrap()]
    );
    assert_eq!(active[1].status, RunStatus::Queued);

    // A run queued for a Chat the record does not hold cannot be placed.
    let orphan = event(
        EventKind::RunQueued,
        bot,
        serde_json::json!({
            "run": Id::new(),
            "chat": Id::new(),
            "bot": bot_id,
            "command": command,
            "message": Id::new(),
        }),
        7,
    );
    assert!(state.apply(&orphan).is_err());
}

#[test]
fn a_queued_run_replays_its_ui_locale_and_old_records_have_none() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let bot_author = Author::Bot(bot);
    let localized = Id::new();
    let mut data = run_data(chat, bot, localized);
    data["locale"] = serde_json::json!("zh-CN");
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot_author,
            owner,
            data,
            4,
        ))
        .unwrap();
    assert_eq!(
        state.runs[&localized].locale.as_deref(),
        Some("zh-CN"),
        "the Run keeps the locale its queuing send recorded"
    );

    let old = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot_author,
            owner,
            run_data(chat, bot, old),
            5,
        ))
        .unwrap();
    assert_eq!(
        state.runs[&old].locale, None,
        "a record written before locale existed replays without one"
    );
}

#[test]
fn a_run_context_records_configuration_only_while_the_run_is_queued() {
    let owner = Id::new();
    let bot_id = Id::new();
    let computer = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    super::bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);
    let queued = |run: Id| {
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot_id,
            "command": Id::new(),
            "message": Id::new(),
        })
    };
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            queued(run),
            4,
        ))
        .unwrap();
    let mut configured_context = acted_event(
        EventKind::RunContext,
        bot,
        owner,
        serde_json::json!({
            "run": run,
            "working_dir": "/home/ada/project",
            "writable": false,
            "configured": true,
        }),
        5,
    );
    configured_context.version = 2;
    state.apply(&configured_context).unwrap();
    let view = &state.runs[&run];
    assert_eq!(view.cwd.as_deref(), Some("/home/ada/project"));
    assert!(view.cwd_configured);
    assert!(!view.cwd_writable);
    assert_eq!(view.status, RunStatus::Queued);

    state
        .apply(&acted_event(
            EventKind::RunStarted,
            bot,
            owner,
            queued(run),
            6,
        ))
        .unwrap();
    assert!(
        state
            .apply(&acted_event(
                EventKind::RunContext,
                bot,
                owner,
                serde_json::json!({
                    "run": run,
                    "working_dir": "/home/ada/later",
                    "configured": true,
                }),
                7,
            ))
            .is_err(),
        "a started Run does not take a new context"
    );
    assert_eq!(state.runs[&run].cwd.as_deref(), Some("/home/ada/project"));

    // A record written before the configured marker existed reads as an
    // explicit directory and never gains a configured source.
    let old = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            queued(old),
            8,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunContext,
            bot,
            owner,
            serde_json::json!({
                "run": old,
                "working_dir": "/home/ada/legacy",
                "writable": true,
            }),
            9,
        ))
        .unwrap();
    let view = &state.runs[&old];
    assert_eq!(view.cwd.as_deref(), Some("/home/ada/legacy"));
    assert!(!view.cwd_configured);
    assert!(view.cwd_writable);
}

#[test]
fn an_old_record_without_a_queued_event_still_replays() {
    // A record written before runs were queued holds only the start event;
    // the run it starts must still appear after a replay.
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (run, command, message) = (Id::new(), Id::new(), Id::new());
    let mut state = ReplayState::default();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            message_added(chat, "hello", None),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::RunStarted,
            Author::Bot(bot_id),
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot_id,
                "command": command,
                "message": message,
            }),
            5,
        ))
        .unwrap();

    let view = state.runs.get(&run).unwrap();
    assert_eq!(view.status, RunStatus::Running);
    assert_eq!(view.seq, Seq::from_i64(5).unwrap());
    assert_eq!(state.active_runs(bot_id), vec![view]);
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(run)),
        "an old record's started run makes its Chat work"
    );

    state
        .apply(&event(
            EventKind::RunFinished,
            Author::Bot(bot_id),
            serde_json::json!({"run": run, "status": "failed"}),
            6,
        ))
        .unwrap();
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Failed, None),
        "an old record's failed run leaves its Chat failed"
    );
}

#[test]
fn a_finished_run_releases_replay_only_state_but_keeps_history() {
    let (state, owner, bot, chat) = bot_state(1);
    let mut state = state;
    let computer = state.bots[&bot].computer;
    let (run, active) = (Id::new(), Id::new());
    let (command, message) = (Id::new(), Id::new());
    let (steer, active_steer) = (Id::new(), Id::new());
    let (action, reply) = (Id::new(), Id::new());
    let usage = neha::usage::Usage {
        uncached_input: 10,
        cache_read: 2,
        cache_write: 1,
        output: 3,
        reasoning: 4,

        web_search_requests: 0,
    };
    let plan = serde_json::json!([
        {"title": "Inspect the receipts", "state": "done"},
        {"title": "Buy the pass", "state": "doing"},
    ]);
    let run_data = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": command,
        "message": message,
    });
    let active_data = serde_json::json!({
        "run": active,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": Id::new(),
    });
    let mut record = Vec::new();
    let mut apply = |kind, author, data, seq| {
        let event = acted_event(kind, author, owner, data, seq);
        state.apply(&event).unwrap();
        record.push(event);
    };

    apply(EventKind::RunQueued, Author::Bot(bot), run_data.clone(), 4);
    apply(EventKind::RunStarted, Author::Bot(bot), run_data, 5);
    apply(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({
            "message": steer,
            "chat": chat,
            "text": "Use the train.",
            "mentions": [bot],
        }),
        6,
    );
    apply(
        EventKind::RunSteered,
        Author::User(owner),
        serde_json::json!({"run": run, "message": steer}),
        7,
    );
    apply(
        EventKind::RunReply,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "step": 1,
            "content": "Working.",
            "consumed_steers": [steer],
            "calls": [
                {"call": "plan-call", "tool": neha::tool::PLAN, "arguments": {"entries": plan}},
                {"call": "memory-call", "tool": neha::tool::REMEMBER, "arguments": {"text": "note"}},
                {"call": "vault-call", "tool": neha::tool::LIST_CREDENTIALS, "arguments": {}},
                {"call": "shell-call", "tool": "shell", "arguments": {"command": "true"}},
            ],
            "usage": usage,
        }),
        8,
    );
    apply(
        EventKind::ActionStarted,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "step": 1,
            "action": action,
            "tool": "shell",
            "arguments": {"command": "true"},
        }),
        9,
    );
    apply(
        EventKind::ActionFinished,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "step": 1,
            "action": action,
            "tool": "shell",
            "status": "succeeded",
            "output": "ok",
        }),
        10,
    );
    apply(
        EventKind::RunStep,
        Author::Bot(bot),
        serde_json::json!({"run": run, "step": 1, "tool_calls": 4}),
        11,
    );
    apply(
        EventKind::MemoryAnswered,
        Author::Bot(bot),
        serde_json::json!({"run": run, "step": 1, "call": "memory-call", "answer": "remembered"}),
        12,
    );
    apply(
        EventKind::VaultAnswered,
        Author::Bot(bot),
        serde_json::json!({"run": run, "step": 1, "call": "vault-call", "answer": "no entries"}),
        13,
    );
    apply(
        EventKind::RunPlanned,
        Author::Bot(bot),
        serde_json::json!({"run": run, "step": 1, "call": "plan-call", "entries": plan}),
        14,
    );
    apply(
        EventKind::RunWaiting,
        Author::Bot(bot),
        serde_json::json!({"run": run, "reason": "control"}),
        15,
    );

    // A waiting Run does not hold its Bot's queue, so the next Run works
    // while this one stands aside. Its replay state must survive the end.
    apply(
        EventKind::RunQueued,
        Author::Bot(bot),
        active_data.clone(),
        16,
    );
    apply(EventKind::RunStarted, Author::Bot(bot), active_data, 17);
    apply(
        EventKind::RunResumed,
        Author::Bot(bot),
        serde_json::json!({
            "run": run,
            "reason": "control",
            "instruction": AFTER_CONTROL_NOTE,
        }),
        18,
    );
    apply(
        EventKind::MessageAdded,
        Author::User(owner),
        serde_json::json!({"message": active_steer, "chat": chat, "text": "Keep going."}),
        19,
    );
    apply(
        EventKind::RunSteered,
        Author::User(owner),
        serde_json::json!({"run": active, "message": active_steer}),
        20,
    );
    apply(
        EventKind::RunReply,
        Author::Bot(bot),
        serde_json::json!({
            "run": active,
            "step": 1,
            "content": "Next.",
            "calls": [],
            "consumed_steers": [active_steer],
        }),
        21,
    );
    apply(
        EventKind::MemoryAnswered,
        Author::Bot(bot),
        serde_json::json!({"run": active, "step": 1, "call": "memory-call", "answer": "active memory"}),
        22,
    );
    apply(
        EventKind::VaultAnswered,
        Author::Bot(bot),
        serde_json::json!({"run": active, "step": 1, "call": "vault-call", "answer": "active vault"}),
        23,
    );
    apply(
        EventKind::MessageAdded,
        Author::Bot(bot),
        serde_json::json!({"message": reply, "chat": chat, "text": "Done.", "run": run}),
        24,
    );

    assert_eq!(state.run_replies(run).len(), 1);
    assert_eq!(state.run_steers[&run], [steer]);
    assert_eq!(
        state.memory_answer(run, 1, "memory-call"),
        Some("remembered")
    );
    assert_eq!(state.vault_answer(run, 1, "vault-call"), Some("no entries"));
    let mut expected_run = state.runs[&run].clone();
    expected_run.status = RunStatus::Succeeded;
    expected_run.reply = Some(reply);
    expected_run.usage = Some(usage);
    expected_run.usage_seq = Seq::from_i64(25).unwrap();

    let finished = acted_event(
        EventKind::RunFinished,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "run": run,
            "status": "succeeded",
            "reply": reply,
            "usage": usage,
        }),
        25,
    );
    expected_run.finished_at = Some(finished.at);
    state.apply(&finished).unwrap();
    record.push(finished);

    assert!(!state.replies.contains_key(&run));
    assert!(!state.run_steers.contains_key(&run));
    assert!(!state.addressed_by_steer_runs.contains(&run));
    assert_eq!(state.memory_answers.len(), 1);
    assert_eq!(state.vault_answers.len(), 1);
    assert_eq!(state.memory_answer(run, 1, "memory-call"), None);
    assert_eq!(state.vault_answer(run, 1, "vault-call"), None);
    assert_eq!(state.run_replies(active).len(), 1);
    assert_eq!(state.run_steers[&active], [active_steer]);
    assert_eq!(
        state.memory_answer(active, 1, "memory-call"),
        Some("active memory")
    );
    assert_eq!(
        state.vault_answer(active, 1, "vault-call"),
        Some("active vault")
    );

    assert_eq!(state.terminal_run(run), Some(&expected_run));
    assert!(
        !state.runs.contains_key(&run),
        "a finished Run leaves Hot state"
    );
    assert_eq!(state.run_usage(run), usage);
    assert_eq!(
        state
            .bot_usage(bot, Timestamp::from_microseconds(0).unwrap())
            .total,
        usage,
        "finished Run usage still contributes to BotUsage"
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(active)),
        "the Chat follows the Run that still works"
    );
    assert!(state.chats[&chat].waiting.is_none());
    assert_eq!(state.chats[&chat].plan, None);
    assert!(
        state
            .cold_snapshot()
            .messages
            .iter()
            .any(|message| message.id == reply && message.run == Some(run)),
        "the final Bot Message remains readable"
    );

    let mut replayed = ReplayState::default();
    bot_chat(&mut replayed, owner, bot, chat, computer);
    for event in &record {
        replayed.apply(event).unwrap();
    }
    assert_eq!(
        replayed, state,
        "replay releases the same state at the same end"
    );
}

#[test]
fn pruning_finished_replay_state_keeps_active_runs_and_history() {
    let (state, owner, bot, chat) = vault_state();
    let mut state = state;
    let computer = state.bots[&bot].computer;
    let usage = neha::usage::Usage {
        uncached_input: 10,
        cache_read: 2,
        cache_write: 1,
        output: 3,
        reasoning: 4,

        web_search_requests: 0,
    };
    let mut seq = 4;
    let mut runs = Vec::new();
    for status in [
        RunStatus::Succeeded,
        RunStatus::Failed,
        RunStatus::Cancelled,
        RunStatus::Queued,
        RunStatus::Running,
        RunStatus::Waiting,
    ] {
        let run = Id::new();
        queue_run(&mut state, owner, bot, chat, run, seq);
        seq += 1;
        if status != RunStatus::Queued {
            apply_run(
                &mut state,
                EventKind::RunStarted,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
        }

        // A finished Run can still own historical Cards. Build them while the
        // Run works, settling each wait before opening the next, then leave
        // them beside its terminal snapshot state.
        if status == RunStatus::Succeeded {
            let approval = Id::new();
            apply_run(
                &mut state,
                EventKind::ApprovalRequested,
                bot,
                owner,
                approval_requested(chat, bot, computer, owner, run, approval),
                seq,
            );
            seq += 1;
            state
                .apply(&acted_event(
                    EventKind::ApprovalDecided,
                    Author::User(owner),
                    owner,
                    approval_decided(run, approval, true, owner),
                    seq,
                ))
                .unwrap();
            seq += 1;
            let vault_req = Id::new();
            apply_run(
                &mut state,
                EventKind::VaultRequested,
                bot,
                owner,
                vault_requested(vault_req, run, chat, bot, owner, "site-api-key", None),
                seq,
            );
            seq += 1;
            apply_run(
                &mut state,
                EventKind::CredentialExpired,
                bot,
                owner,
                serde_json::json!({"request": vault_req, "run": run}),
                seq,
            );
            seq += 1;
            let question = Id::new();
            let card_message = Id::new();
            apply_run(
                &mut state,
                EventKind::MessageAdded,
                bot,
                owner,
                serde_json::json!({
                    "message": card_message,
                    "chat": chat,
                    "text": "Continue?",
                    "run": run,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": "Continue?"},
                    },
                }),
                seq,
            );
            seq += 1;
            apply_run(
                &mut state,
                EventKind::QuestionRequested,
                bot,
                owner,
                serde_json::json!({
                    "question": question,
                    "message": card_message,
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "question-call",
                    "input": {"text": "Continue?"},
                    "expires_at": null,
                }),
                seq,
            );
            seq += 1;
        }

        state.runs.get_mut(&run).unwrap().status = status;
        state.replies.insert(
            run,
            vec![neha::record::RunReply {
                consumed_deliveries: Vec::new(),
                run,
                step: 1,
                consumed_steers: Vec::new(),
                content: Some("answer".to_owned()),
                calls: Vec::new(),
                usage: Some(usage),
                decision: None,

                web_activities: Vec::new(),
            }],
        );
        state.run_steers.insert(run, vec![Id::new()]);
        state
            .vault_answers
            .insert((run, 1, "vault-call".to_owned()), "vault answer".to_owned());
        state.memory_answers.insert(
            (run, 1, "memory-call".to_owned()),
            "memory answer".to_owned(),
        );
        state.record_run_reply_usage(run, 1, Some(usage));
        state
            .refresh_run_usage(run, Seq::from_i64(seq).unwrap())
            .unwrap();
        runs.push((run, status));
    }

    assert_eq!(state.cold().approvals_iter().count(), 1);
    assert_eq!(state.questions.len(), 1);
    assert_eq!(state.cold().vault_requests_iter().count(), 1);
    let runs_before = state.runs.clone();
    let approvals_before = state.cold_snapshot().approvals;
    let questions_before = state.questions.clone();
    let vault_requests_before = state.cold_snapshot().vault_requests;
    state.prune_finished_replay_state();

    for (run, status) in runs {
        match status {
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::Cancelled => {
                assert!(!state.replies.contains_key(&run));
                assert!(!state.run_steers.contains_key(&run));
                assert!(
                    !state
                        .vault_answers
                        .keys()
                        .any(|(owner, _, _)| *owner == run)
                );
                assert!(
                    !state
                        .memory_answers
                        .keys()
                        .any(|(owner, _, _)| *owner == run)
                );
            }
            RunStatus::Queued | RunStatus::Running | RunStatus::Waiting => {
                assert_eq!(state.run_replies(run).len(), 1);
                assert_eq!(state.run_steers[&run].len(), 1);
                assert_eq!(
                    state.vault_answer(run, 1, "vault-call"),
                    Some("vault answer")
                );
                assert_eq!(
                    state.memory_answer(run, 1, "memory-call"),
                    Some("memory answer")
                );
            }
        }
        assert_eq!(state.run_usage(run), usage);
    }
    assert_eq!(state.runs, runs_before, "pruning keeps every RunView");
    assert_eq!(state.cold_snapshot().approvals, approvals_before);
    assert_eq!(state.questions, questions_before);
    assert_eq!(state.cold_snapshot().vault_requests, vault_requests_before);

    let once = state.clone();
    state.prune_finished_replay_state();
    assert_eq!(state, once, "pruning is idempotent");
}

#[test]
fn a_chat_projects_the_state_of_its_runs() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (first, second, third) = (Id::new(), Id::new(), Id::new());
    let first_ask = Id::new();
    let mut state = ReplayState::default();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Idle, None),
        "a new Chat follows no run"
    );

    // Queueing makes the Chat work, and the oldest queued run is the one
    // it follows.
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot_id,
        owner,
        run_data(chat, bot_id, first),
        4,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first))
    );
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot_id,
        owner,
        run_data(chat, bot_id, second),
        5,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first)),
        "a second queued run waits behind the first"
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, first),
        6,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first))
    );

    // An approval makes the Chat wait; allowing it resumes the work.
    apply_run(
        &mut state,
        EventKind::ApprovalRequested,
        bot_id,
        owner,
        approval_requested(chat, bot_id, computer, owner, first, first_ask),
        7,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(first))
    );
    apply_decision(
        &mut state,
        owner,
        approval_decided(first, first_ask, true, owner),
        8,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first))
    );

    // The next queued run is followed once the first ends.
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(first, "succeeded"),
        9,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(second))
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, second),
        10,
    );
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(second, "failed"),
        11,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Failed, None),
        "a failed latest run leaves the Chat failed"
    );

    // A new run clears the failure as soon as it queues.
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot_id,
        owner,
        run_data(chat, bot_id, third),
        12,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(third))
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, third),
        13,
    );
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(third, "succeeded"),
        14,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Idle, None),
        "a succeeded latest run leaves the Chat idle"
    );
}

#[test]
fn a_screen_handoff_generation_is_rebuilt_from_the_record() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = ReplayState::default();
    let mut events = Vec::new();
    let mut apply = |state: &mut ReplayState, event: Event| {
        state.apply(&event).unwrap();
        events.push(event);
    };
    // The Space's own events first, so the replay below rebuilds the same
    // Bot and Computer the generations name.
    apply(
        &mut state,
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": Id::new(), "chat": chat, "text": "look"}),
            4,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            6,
        ),
    );
    assert_eq!(state.screen_generation(computer, bot), 0);
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "a run that never looked has no stale picture"
    );

    // A claim and a release are two control transitions of the same
    // screen.
    let control = |action: &str, seq: i64| {
        acted_event(
            EventKind::ScreenControl,
            Author::User(owner),
            owner,
            serde_json::json!({
                "session": "session-1",
                "bot": bot,
                "controller": owner,
                "action": action,
            }),
            seq,
        )
    };
    apply(&mut state, control("claimed", 7));
    assert_eq!(state.screen_generation(computer, bot), 1);
    apply(&mut state, control("released", 8));
    assert_eq!(state.screen_generation(computer, bot), 2);

    // A successful built-in screenshot records the generation its picture
    // was taken at, and the reply after it binds the look the Model now
    // decides from.
    let reply = |decision: Option<u64>, seq: i64| {
        acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": decision,
            }),
            seq,
        )
    };
    let started = |action: Id, tool: &str, decision: Option<u64>, seq: i64| {
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": decision,
            }),
            seq,
        )
    };
    let finished = |action: Id, tool: &str, image: Option<&str>, seq: i64| {
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": tool,
                "server": null,
                "status": "succeeded",
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": image,
            }),
            seq,
        )
    };
    // The first decision saw no picture; its reply takes the first one.
    apply(&mut state, reply(None, 9));
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "a decision bound to no picture has no observation to be stale"
    );
    let first = Id::new();
    apply(&mut state, started(first, "screenshot", None, 10));
    apply(
        &mut state,
        finished(first, "screenshot", Some("digest"), 11),
    );
    // Only the next Model request binds the picture the screenshot took.
    apply(&mut state, reply(Some(2), 12));
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "the next decision binds the picture at the generation it was taken"
    );

    // A handoff after the picture makes it stale; another action's
    // picture never is a look at the screen.
    apply(&mut state, control("claimed", 13));
    assert!(state.screen_observation_is_stale(run, computer, bot));
    let read = Id::new();
    apply(&mut state, started(read, "read_file", Some(2), 14));
    apply(&mut state, finished(read, "read_file", Some("other"), 15));
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "only the built-in screenshot observes the screen"
    );
    // A screenshot the same reply takes does not refresh the decision it
    // was made without: only a later Model request binds the new look.
    let second = Id::new();
    apply(&mut state, started(second, "screenshot", Some(2), 16));
    apply(
        &mut state,
        finished(second, "screenshot", Some("fresh"), 17),
    );
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "the reply's own screenshot does not move the binding"
    );
    apply(&mut state, reply(Some(3), 18));
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "a later decision binds the fresh look"
    );

    // The release after that decision is the last change of control: the
    // picture the run held is stale, and the resume that ends the wait
    // moves no generation of its own. The Computer heard the release's
    // count with its control notice, so both judge an action by the same
    // number.
    apply(&mut state, control("released", 19));
    assert_eq!(state.screen_generation(computer, bot), 4);
    apply(
        &mut state,
        acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control", "decision": 3}),
            20,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            21,
        ),
    );
    assert_eq!(
        state.screen_generation(computer, bot),
        4,
        "a resume moves no generation: only control transitions do"
    );
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "the release moved the generation past the old picture"
    );

    // An `app_observe` on a granted Local Computer must never satisfy or
    // refresh the Home Computer's post-handoff observation requirement.
    let granted_local = Id::new();
    let granted_obs = Id::new();
    apply(
        &mut state,
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 21,
                "action": granted_obs,
                "tool": "app_observe",
                "arguments": {"app": "WeChat"},
                "computer": granted_local,
                "decision": 3,
            }),
            22,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 21,
                "action": granted_obs,
                "tool": "app_observe",
                "status": "succeeded",
                "output": "@obs-1:e1 button",
                "truncated": false,
                "omitted_bytes": 0,
            }),
            23,
        ),
    );
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "a granted Local app_observe must not satisfy the Home screen's post-handoff observation"
    );

    // The resumed run looks again, and a later decision binds that look.
    let third = Id::new();
    apply(&mut state, started(third, "screenshot", Some(3), 24));
    apply(
        &mut state,
        finished(third, "screenshot", Some("after resume"), 25),
    );
    apply(&mut state, reply(Some(4), 26));
    assert!(
        !state.screen_observation_is_stale(run, computer, bot),
        "the last change of control is behind the fresh picture"
    );

    // A move counts its control end against the screen the Bot left.
    let other = Id::new();
    apply(
        &mut state,
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": other,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/other",
            }),
            27,
        ),
    );
    let left = state.screen_generation(computer, bot);
    let arrived = state.screen_generation(other, bot);
    apply(
        &mut state,
        event(
            EventKind::BotMoved,
            Author::User(owner),
            serde_json::json!({"bot": bot, "from": computer, "to": other}),
            28,
        ),
    );
    apply(&mut state, control("moved", 27));
    assert_eq!(
        state.screen_generation(computer, bot),
        left + 1,
        "the end belongs to the screen the Bot left"
    );
    assert_eq!(
        state.screen_generation(other, bot),
        arrived,
        "the screen the Bot arrived on had no handoff"
    );

    // Replaying the same events derives the same generations at every
    // point.
    let mut replayed = ReplayState::default();
    for event in &events {
        replayed.apply(event).unwrap();
    }
    for pair in [(computer, bot), (other, bot)] {
        assert_eq!(
            replayed.screen_generation(pair.0, pair.1),
            state.screen_generation(pair.0, pair.1)
        );
    }
    assert!(replayed.screen_observation_is_stale(run, computer, bot));
}

#[test]
fn a_refused_input_leaves_a_requirement_the_record_replays_and_a_picture_ends() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = ReplayState::default();
    let mut events = Vec::new();
    let mut apply = |state: &mut ReplayState, event: Event| {
        state.apply(&event).unwrap();
        events.push(event);
    };
    apply(
        &mut state,
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "hosted",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            4,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    // The run's first decision binds the generation the request began at.
    state.begin_decision(run, computer, bot);
    assert_eq!(state.run_decision(run), Some(0));
    assert!(!state.screen_input_is_stale(run, computer, bot));

    // Dispatch refuses an input whose screen moved past that decision and
    // records the requirement with the result.
    let click = Id::new();
    apply(
        &mut state,
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": click,
                "tool": "screen_act",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": 0,
            }),
            6,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": click,
                "tool": "screen_act",
                "server": null,
                "status": "failed",
                "output": "the screen changed while this action was ready",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": null,
                "observation_required": true,
            }),
            7,
        ),
    );
    assert!(
        state.observation_required(run),
        "the record says the run owes a fresh screenshot"
    );
    // Asking the Model again keeps the picture-less baseline and does not
    // end the requirement.
    state.begin_decision(run, computer, bot);
    assert_eq!(state.run_decision(run), Some(0));
    assert!(
        state.screen_input_is_stale(run, computer, bot),
        "a new decision without a picture is not a look at the screen"
    );

    // A failed screenshot clears nothing.
    let failed = Id::new();
    apply(
        &mut state,
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "action": failed,
                "tool": "screenshot",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": 0,
            }),
            8,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "action": failed,
                "tool": "screenshot",
                "server": null,
                "status": "failed",
                "output": "no display",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": null,
            }),
            9,
        ),
    );
    state.begin_decision(run, computer, bot);
    assert!(
        state.observation_required(run),
        "a failed screenshot is no observation"
    );

    // A successful built-in screenshot recorded with its picture ends the
    // requirement when the next decision binds it.
    let picture = Id::new();
    apply(
        &mut state,
        acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 3,
                "action": picture,
                "tool": "screenshot",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": 0,
            }),
            10,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 3,
                "action": picture,
                "tool": "screenshot",
                "server": null,
                "status": "succeeded",
                "output": "screenshot",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": "digest",
                "observation_required": true,
            }),
            11,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 3,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": 0,
            }),
            12,
        ),
    );
    assert!(
        !state.observation_required(run),
        "the decision bound the fresh picture"
    );
    assert!(!state.screen_input_is_stale(run, computer, bot));

    // A replay derives the same requirement at the same points.
    let mut replayed = ReplayState::default();
    for (index, event) in events.iter().enumerate() {
        replayed.apply(event).unwrap();
        if index == 6 {
            assert!(
                replayed.observation_required(run),
                "the refusal's result replays the requirement"
            );
        }
    }
    assert!(
        !replayed.observation_required(run),
        "the replay ends it at the decision that bound the picture"
    );
    assert!(!replayed.screen_input_is_stale(run, computer, bot));
}

#[test]
fn a_text_only_observation_ends_the_requirement_while_an_unobserved_batch_does_not() {
    for (tool, arguments, observed) in [
        ("screenshot", serde_json::json!({}), true),
        ("browser_snapshot", serde_json::json!({}), false),
        (
            "browser_navigate",
            serde_json::json!({"url": "https://example.com"}),
            false,
        ),
        (
            "screen_act",
            serde_json::json!({"actions": [], "observe": true}),
            true,
        ),
        (
            "screen_act",
            serde_json::json!({"actions": [], "observe": false}),
            false,
        ),
    ] {
        let owner = Id::new();
        let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
        let run = Id::new();
        let mut state = ReplayState::default();
        bot_chat(&mut state, owner, bot, chat, computer);
        apply_run(
            &mut state,
            EventKind::RunQueued,
            bot,
            owner,
            run_data(chat, bot, run),
            4,
        );
        apply_run(
            &mut state,
            EventKind::RunStarted,
            bot,
            owner,
            run_data(chat, bot, run),
            5,
        );
        let refused = Id::new();
        state
            .apply(&acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": refused,
                    "tool": "screen_act",
                    "server": null,
                    "arguments": {},
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                    "decision": 0,
                }),
                6,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": refused,
                    "tool": "screen_act",
                    "server": null,
                    "status": "failed",
                    "output": "the screen changed while this action was ready",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": null,
                    "observation_required": true,
                }),
                7,
            ))
            .unwrap();
        assert!(state.observation_required(run), "{tool} {arguments}");

        let action = Id::new();
        state
            .apply(&acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "action": action,
                    "tool": tool,
                    "server": null,
                    "arguments": arguments,
                    "skill": null,
                    "script": null,
                    "script_sha256": null,
                    "decision": 0,
                }),
                8,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "action": action,
                    "tool": tool,
                    "server": null,
                    "status": "succeeded",
                    "output": "Screen unchanged since previous screenshot; coordinates remain valid.",
                    "truncated": false,
                    "omitted_bytes": 0,
                    "error": null,
                    "image": null,
                }),
                9,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 2,
                    "content": null,
                    "calls": [],
                    "usage": null,
                    "decision": 0,
                }),
                10,
            ))
            .unwrap();
        assert_eq!(
            state.observation_required(run),
            !observed,
            "{tool} {arguments} must {}end the observation requirement",
            if observed { "" } else { "not " }
        );
    }
}

#[test]
fn a_screenshot_that_lands_after_a_handoff_keeps_the_look_it_took() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = ReplayState::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot,
        owner,
        run_data(chat, bot, run),
        4,
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot,
        owner,
        run_data(chat, bot, run),
        5,
    );
    let control = |action: &str, seq: i64| {
        acted_event(
            EventKind::ScreenControl,
            Author::User(owner),
            owner,
            serde_json::json!({
                "session": "session-1",
                "bot": bot,
                "controller": owner,
                "action": action,
            }),
            seq,
        )
    };
    state.apply(&control("claimed", 6)).unwrap();
    state.apply(&control("released", 7)).unwrap();
    // The decision saw no picture; its screenshot starts at generation 2.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": null,
            }),
            8,
        ))
        .unwrap();
    let action = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "screenshot",
                "server": null,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": null,
            }),
            9,
        ))
        .unwrap();
    // The result lands after another handoff, at generation 3.
    state.apply(&control("claimed", 10)).unwrap();
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "screenshot",
                "server": null,
                "status": "succeeded",
                "output": "",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": "digest",
            }),
            11,
        ))
        .unwrap();
    // The next request binds the look the run took (generation 2), not the
    // generation its result landed at (3): the picture is stale.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": 2,
            }),
            12,
        ))
        .unwrap();
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "the delayed result keeps the generation the screenshot started at"
    );
}

#[test]
fn a_decision_without_a_picture_binds_the_generation_it_started_at() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = ReplayState::default();
    let mut events = Vec::new();
    let mut apply = |state: &mut ReplayState, event: Event| {
        state.apply(&event).unwrap();
        events.push(event);
    };
    apply(
        &mut state,
        event(
            EventKind::ComputerCreated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "owner": owner,
                "kind": "managed",
                "workspace": "/tmp/workspace",
            }),
            1,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::BotCreated,
            Author::User(owner),
            serde_json::json!({
                "bot": bot,
                "owner": owner,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
            }),
            2,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ),
    );
    apply(
        &mut state,
        event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({"message": Id::new(), "chat": chat, "text": "click it"}),
            4,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ),
    );
    apply(
        &mut state,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            6,
        ),
    );

    // The run's first Model decision begins with no picture and no
    // handoff yet: the generation it starts at is the one its reply is
    // judged against.
    state.begin_decision(run, computer, bot);
    assert_eq!(state.run_decision(run), Some(0));
    assert!(!state.screen_observation_is_stale(run, computer, bot));

    // The User takes the screen, changes it, and gives it back while the
    // Model prepares the reply: the reply was decided from a screen that
    // changed hands.
    for (action, seq) in [("claimed", 7), ("released", 8)] {
        apply(
            &mut state,
            acted_event(
                EventKind::ScreenControl,
                Author::User(owner),
                owner,
                serde_json::json!({
                    "session": "session-1",
                    "bot": bot,
                    "controller": owner,
                    "action": action,
                }),
                seq,
            ),
        );
    }
    assert_eq!(state.screen_generation(computer, bot), 2);
    assert!(
        state.screen_observation_is_stale(run, computer, bot),
        "a handoff during the request makes the decision stale"
    );

    // The reply records the binding it was decided at, so a restart that
    // replays the record judges the same reply against the same screen.
    apply(
        &mut state,
        acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [],
                "usage": null,
                "decision": 0,
            }),
            9,
        ),
    );
    let mut replayed = ReplayState::default();
    for event in &events {
        replayed.apply(event).unwrap();
    }
    assert_eq!(replayed.run_decision(run), Some(0));
    assert!(
        replayed.screen_observation_is_stale(run, computer, bot),
        "the replay reads the reply's binding and calls it stale"
    );

    // A run whose screen never changed hands keeps today's behavior: its
    // first reply may act on the screen it decided from.
    let quiet = Id::new();
    replayed.begin_decision(quiet, computer, bot);
    assert_eq!(
        replayed.run_decision(quiet),
        Some(2),
        "a decision made after the handoff binds the generation it starts at"
    );
    assert!(
        !replayed.screen_observation_is_stale(quiet, computer, bot),
        "no later handoff leaves the decision fresh"
    );
}

#[test]
fn a_run_that_stands_aside_waits_and_resumes_from_the_record() {
    let owner = Id::new();
    let (computer, bot, chat) = (Id::new(), Id::new(), Id::new());
    let run = Id::new();
    let mut state = ReplayState::default();
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": Id::new(),
                "chat": chat,
                "text": "look at the screen",
            }),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            5,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            run_data(chat, bot, run),
            6,
        ))
        .unwrap();

    // The screen belongs to a User: the run stands aside with no action.
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "reason": "control"}),
            7,
        ))
        .unwrap();
    let view = &state.runs[&run];
    assert_eq!(view.status, RunStatus::Waiting);
    assert_eq!(
        view.waiting.as_ref().map(|wait| wait.reason),
        Some(neha::record::RunWaitReason::Control)
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(run))
    );
    assert_eq!(
        state.chats[&chat].waiting.as_ref().map(|wait| wait.reason),
        Some(neha::record::RunWaitReason::Control),
        "the Chat view says why its run waits"
    );

    // Control was given back: the record ends the wait, and the run is
    // ready and carries the sentence its first request reads.
    state
        .apply(&acted_event(
            EventKind::RunResumed,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control",
                "instruction": AFTER_CONTROL_NOTE,
            }),
            8,
        ))
        .unwrap();
    assert_eq!(state.runs[&run].status, RunStatus::Running);
    assert!(state.runs[&run].waiting.is_none());
    assert!(state.is_recovering(&state.runs[&run]));
    assert!(
        !state.is_startup_recovered(run),
        "a runtime screen resume never enters the startup-recovered set"
    );
    assert!(state.is_handoff_resume(run));
    assert_eq!(state.resume_note(run), Some(AFTER_CONTROL_NOTE));
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(run))
    );

    // A takeover request waits with its sentence and its identity, and a
    // decline ends the wait and leaves the run ready to continue.
    let request = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Sign in to the bank, then tell me.",
                "request": request,
            }),
            9,
        ))
        .unwrap();
    let view = &state.runs[&run];
    assert_eq!(view.status, RunStatus::Waiting);
    assert_eq!(
        view.waiting.as_ref().and_then(|wait| wait.text.as_deref()),
        Some("Sign in to the bank, then tell me.")
    );
    assert_eq!(
        view.waiting.as_ref().and_then(|wait| wait.request),
        Some(request)
    );
    // An answer to another request of the run changes nothing.
    let error = state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Sign in to the bank, then tell me.",
                "answer": "not_now",
                "request": Id::new(),
            }),
            10,
        ))
        .unwrap_err();
    assert_eq!(error, "a decline answers the request it names");
    state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Sign in to the bank, then tell me.",
                "answer": "not_now",
                "request": request,
            }),
            11,
        ))
        .unwrap();
    let view = &state.runs[&run];
    assert_eq!(view.status, RunStatus::Running);
    assert_eq!(
        view.waiting.as_ref().and_then(|wait| wait.answer),
        Some(neha::record::ControlAnswer::NotNow)
    );
    let resumed = acted_event(
        EventKind::RunResumed,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "run": run,
            "reason": "control_request_declined",
            "instruction": CONTROL_REQUEST_DECLINED_NOTE,
        }),
        12,
    );
    state.apply(&resumed).unwrap();
    assert!(state.runs[&run].waiting.is_none());

    // A wait cannot be recorded twice, and only the run's acting User
    // answers one.
    let second = state.runs[&run].clone();
    assert!(second.waiting.is_none());
    let error = state
        .apply(&acted_event(
            EventKind::RunWaiting,
            Author::User(owner),
            owner,
            serde_json::json!({
                "run": run,
                "reason": "control_request",
                "text": "Sign in.",
                "answer": "not_now",
                "request": request,
            }),
            13,
        ))
        .unwrap_err();
    assert_eq!(error, "a declined control request answers a request");
}

#[test]
fn a_waiting_chat_follows_its_oldest_approval() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (first, second) = (Id::new(), Id::new());
    let (first_ask, second_ask) = (Id::new(), Id::new());
    let mut state = ReplayState::default();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    for (seq, run) in [(4, first), (5, second)] {
        apply_run(
            &mut state,
            EventKind::RunQueued,
            bot_id,
            owner,
            run_data(chat, bot_id, run),
            seq,
        );
    }

    // A waiting run does not hold the Bot's queue, so a later run starts
    // and asks for its own approval too.
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, first),
        6,
    );
    apply_run(
        &mut state,
        EventKind::ApprovalRequested,
        bot_id,
        owner,
        approval_requested(chat, bot_id, computer, owner, first, first_ask),
        7,
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, second),
        8,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(first)),
        "a waiting run wins over a working one"
    );
    apply_run(
        &mut state,
        EventKind::ApprovalRequested,
        bot_id,
        owner,
        approval_requested(chat, bot_id, computer, owner, second, second_ask),
        9,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(first)),
        "the oldest approval is the one the Chat waits on"
    );

    // Answering the first leaves the Chat waiting on the second.
    apply_decision(
        &mut state,
        owner,
        approval_decided(first, first_ask, true, owner),
        10,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(second))
    );

    // Denying the second ends it, and the allowed first run works on.
    apply_decision(
        &mut state,
        owner,
        approval_decided(second, second_ask, false, owner),
        11,
    );
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(second, "failed"),
        12,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Working, Some(first))
    );
}

#[test]
fn a_denied_run_leaves_a_failed_chat() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (run, approval) = (Id::new(), Id::new());
    let mut state = ReplayState::default();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    apply_run(
        &mut state,
        EventKind::RunQueued,
        bot_id,
        owner,
        run_data(chat, bot_id, run),
        4,
    );
    apply_run(
        &mut state,
        EventKind::RunStarted,
        bot_id,
        owner,
        run_data(chat, bot_id, run),
        5,
    );
    apply_run(
        &mut state,
        EventKind::ApprovalRequested,
        bot_id,
        owner,
        approval_requested(chat, bot_id, computer, owner, run, approval),
        6,
    );
    assert_eq!(
        chat_projection(&state, chat),
        (ChatStatus::Waiting, Some(run))
    );

    // The answer and the run's failure are recorded together, so a reader
    // never sees a wait the User already answered.
    apply_decision(
        &mut state,
        owner,
        approval_decided(run, approval, false, owner),
        7,
    );
    apply_run(
        &mut state,
        EventKind::RunFinished,
        bot_id,
        owner,
        run_finished(run, "failed"),
        8,
    );
    assert_eq!(chat_projection(&state, chat), (ChatStatus::Failed, None));
}

#[test]
fn a_chat_view_crosses_the_wire_with_its_state() {
    for (status, slug) in [
        (ChatStatus::Idle, "idle"),
        (ChatStatus::Working, "working"),
        (ChatStatus::Waiting, "waiting"),
        (ChatStatus::Failed, "failed"),
    ] {
        assert_eq!(
            serde_json::to_value(status).unwrap(),
            serde_json::json!(slug)
        );
    }

    // A client written before the state existed reads a Chat as idle, and
    // an unknown state is an error rather than an idle Chat.
    let id = Id::new();
    let old = serde_json::json!({"id": id, "owner": Id::new(), "bot": Id::new()});
    let view: ChatView = serde_json::from_value(old).unwrap();
    assert_eq!(view.status, ChatStatus::Idle);
    assert_eq!(view.active_run, None);
    assert!(serde_json::from_str::<ChatStatus>("\"done\"").is_err());

    // The state a client receives is explicit, next to the old fields.
    let run = Id::new();
    let view = ChatView {
        id,
        owner: Id::new(),
        bot: Id::new(),
        status: ChatStatus::Working,
        active_run: Some(run),
        plan: Some(PlanProgress { done: 2, total: 5 }),
        waiting: None,
        background: None,
        last_message_preview: None,
        work_plan: None,
        work_plan_summary: None,
    };
    let value = serde_json::to_value(&view).unwrap();
    assert_eq!(value["id"], serde_json::json!(id));
    assert_eq!(value["status"], "working");
    assert_eq!(value["active_run"], serde_json::json!(run));
    assert_eq!(value["plan"], serde_json::json!({"done": 2, "total": 5}));
    // An old answer with no plan reads as a run that holds none.
    let old = serde_json::json!({
        "id": id,
        "owner": Id::new(),
        "bot": Id::new(),
        "status": "working",
        "active_run": run,
    });
    assert_eq!(serde_json::from_value::<ChatView>(old).unwrap().plan, None);
}

#[test]
fn a_run_view_carries_its_start_time_on_the_wire() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let data = run_data(chat, bot, run);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            data.clone(),
            5,
        ))
        .unwrap();
    let queued = serde_json::to_value(&state.runs[&run]).unwrap();
    assert!(
        queued.get("started_at").is_none(),
        "a queued Run names no start time: {queued}"
    );

    let mut started_event = acted_event(EventKind::RunStarted, Author::Bot(bot), owner, data, 6);
    started_event.at = Timestamp::from_microseconds(1_700_000_000_000_000).unwrap();
    state.apply(&started_event).unwrap();
    let started = serde_json::to_value(&state.runs[&run]).unwrap();
    assert_eq!(
        started["started_at"],
        serde_json::json!("2023-11-14T22:13:20Z"),
        "a started Run carries the RunStarted event time as RFC 3339"
    );
}

#[test]
fn a_later_failure_outlives_an_earlier_success() {
    // A waiting run does not hold the Bot's queue, so this order is
    // reachable: the first run waits for its approval, a later run starts
    // and succeeds, and only then is the first denied.
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (first, second, third) = (Id::new(), Id::new(), Id::new());
    let first_ask = Id::new();
    let mut live = ReplayState::default();
    bot_chat(&mut live, owner, bot_id, chat, computer);
    let mut record = Vec::new();

    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, first),
            4,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, first),
            5,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::ApprovalRequested,
            Author::Bot(bot_id),
            owner,
            approval_requested(chat, bot_id, computer, owner, first, first_ask),
            6,
        ),
    );
    assert_eq!(
        chat_projection(&live, chat),
        (ChatStatus::Waiting, Some(first))
    );

    // The newer run starts and succeeds while the first run waits.
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, second),
            7,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunStarted,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, second),
            8,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot_id),
            owner,
            run_finished(second, "succeeded"),
            9,
        ),
    );
    assert_eq!(
        chat_projection(&live, chat),
        (ChatStatus::Waiting, Some(first)),
        "the wait outranks the newer run"
    );

    // The first run is denied and fails. Its end is the latest event that
    // ended a run, so the Chat stays failed even though the run with the
    // larger queue cursor succeeded.
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::ApprovalDecided,
            Author::User(owner),
            owner,
            approval_decided(first, first_ask, false, owner),
            10,
        ),
    );
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunFinished,
            Author::Bot(bot_id),
            owner,
            run_finished(first, "failed"),
            11,
        ),
    );
    assert_eq!(
        chat_projection(&live, chat),
        (ChatStatus::Failed, None),
        "the later failure keeps the Chat failed"
    );

    // A replay of the same record shows the same state.
    let mut replay = ReplayState::default();
    bot_chat(&mut replay, owner, bot_id, chat, computer);
    for event in &record {
        replay.apply(event).unwrap();
    }
    assert_eq!(chat_projection(&replay, chat), (ChatStatus::Failed, None));
    assert_eq!(replay.chats[&chat], live.chats[&chat]);

    // The next run clears the failure when it queues.
    apply_recorded(
        &mut live,
        &mut record,
        acted_event(
            EventKind::RunQueued,
            Author::Bot(bot_id),
            owner,
            run_data(chat, bot_id, third),
            12,
        ),
    );
    assert_eq!(
        chat_projection(&live, chat),
        (ChatStatus::Working, Some(third))
    );
}

#[test]
fn the_chat_projection_reads_its_index_not_the_record_history() {
    // A record long enough that a projection walking the runs would visit
    // tens of thousands of them: 128 Chats, each with 20 finished runs.
    const CHATS: usize = 128;
    const RUNS: usize = 20;

    let owner = Id::new();
    let user = Author::User(owner);
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            user,
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    let mut seq = 1_i64;
    let mut chats: Vec<(Id, (ChatStatus, Option<Id>))> = Vec::with_capacity(CHATS);
    for index in 0..CHATS {
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        state
            .apply(&event(
                EventKind::ComputerCreated,
                user,
                serde_json::json!({
                    "computer": computer,
                    "owner": owner,
                    "kind": "hosted",
                    "workspace": "/tmp/workspace",
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
        state
            .apply(&event(
                EventKind::BotCreated,
                user,
                serde_json::json!({
                    "bot": bot,
                    "owner": owner,
                    "name": "Scout",
                    "computer": computer,
                    "chat": chat,
                }),
                seq,
            ))
            .unwrap();
        seq += 1;
        state
            .apply(&event(
                EventKind::ChatCreated,
                user,
                serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
                seq,
            ))
            .unwrap();
        seq += 1;

        // Every Chat finishes 20 runs; an even Chat fails its last one.
        let mut last_ended = "succeeded";
        for run_index in 0..RUNS {
            let run = Id::new();
            apply_run(
                &mut state,
                EventKind::RunQueued,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            apply_run(
                &mut state,
                EventKind::RunStarted,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            let ended = if index % 2 == 0 && run_index + 1 == RUNS {
                "failed"
            } else {
                "succeeded"
            };
            apply_run(
                &mut state,
                EventKind::RunFinished,
                bot,
                owner,
                run_finished(run, ended),
                seq,
            );
            last_ended = ended;
            seq += 1;
        }

        // Two Chats end with a live run, so the index keeps one waiting
        // and one working run.
        let mut active = None;
        if index == 0 {
            let run = Id::new();
            apply_run(
                &mut state,
                EventKind::RunQueued,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            apply_run(
                &mut state,
                EventKind::RunStarted,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            apply_run(
                &mut state,
                EventKind::ApprovalRequested,
                bot,
                owner,
                approval_requested(chat, bot, computer, owner, run, Id::new()),
                seq,
            );
            seq += 1;
            active = Some((ChatStatus::Waiting, Some(run)));
        } else if index == 1 {
            let run = Id::new();
            apply_run(
                &mut state,
                EventKind::RunQueued,
                bot,
                owner,
                run_data(chat, bot, run),
                seq,
            );
            seq += 1;
            active = Some((ChatStatus::Working, Some(run)));
        }
        let expected = active.unwrap_or_else(|| {
            if last_ended == "failed" {
                (ChatStatus::Failed, None)
            } else {
                (ChatStatus::Idle, None)
            }
        });
        chats.push((chat, expected));
    }

    // The projection keeps one index entry per Chat and only the live
    // runs, not one entry per run the record ever held.
    assert_eq!(state.chat_runs.len(), CHATS);
    let mut live = 0;
    for (index, (chat, expected)) in chats.iter().enumerate() {
        let view = &state.chats[chat];
        assert_eq!(
            (view.status, view.active_run),
            *expected,
            "Chat {index} projects its state"
        );
        let runs = state.chat_runs.get(chat).unwrap();
        live += runs.waiting.len() + runs.working.len();
        assert_eq!(
            runs.failed,
            matches!(expected.0, ChatStatus::Failed),
            "the failure flag follows the latest ended run of Chat {index}"
        );
    }
    assert_eq!(live, 2, "the index keeps only the live runs");

    // The state comes from the index. With the run history gone, the same
    // Chats project the same state; a projection that walked the runs
    // would fall back to idle here.
    let before: Vec<(ChatStatus, Option<Id>)> = chats
        .iter()
        .map(|(chat, _)| (state.chats[chat].status, state.chats[chat].active_run))
        .collect();
    state.runs.clear();
    for (chat, _) in &chats {
        state.project_chat_view(*chat).unwrap();
    }
    let after: Vec<(ChatStatus, Option<Id>)> = chats
        .iter()
        .map(|(chat, _)| (state.chats[chat].status, state.chats[chat].active_run))
        .collect();
    assert_eq!(before, after);
}

#[test]
fn a_quiet_watcher_run_never_enters_chat_state_or_failure_count() {
    let mut state = ReplayState::default();
    let owner = Id::new();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            chat_created(chat, owner, bot),
            3,
        ))
        .unwrap();
    let work = Id::new();
    state
        .apply(&acted_event(
            EventKind::AutomationAdded,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "work": work,
                "bot": bot,
                "conversation": chat,
                "creator": owner,
                "name": "watch",
                "trigger": {"kind": "watch", "command": "true", "every_seconds": 300},
                "prompt": "explain a change",
                "time_zone": "UTC"
            }),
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
                "settles_command": false,
                "origin": "automation",
                "automation": work,
                "quiet": true,
                "automation_scheduled_at": "1970-01-01T00:05:00Z"
            }),
            5,
        ))
        .unwrap();
    let duplicate = acted_event(
        EventKind::RunQueued,
        Author::Bot(bot),
        owner,
        serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot,
            "command": Id::new(),
            "message": Id::new(),
            "settles_command": false,
            "origin": "automation",
            "automation": work,
            "quiet": true,
            "automation_scheduled_at": "1970-01-01T00:05:00Z"
        }),
        6,
    );
    assert!(state.apply(&duplicate).is_err());
    assert_eq!(state.chats[&chat].status, ChatStatus::Idle);
    assert_eq!(state.chats[&chat].active_run, None);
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
                "message": Id::new()
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "failed", "error": "check failed"}),
            7,
        ))
        .unwrap();
    assert_eq!(state.chats[&chat].status, ChatStatus::Idle);
    assert_eq!(state.automation[&work].failures, 0);
    assert!(state.cold().automation_firing_history(&work).is_none());
}

#[test]
fn only_a_live_run_receives_a_token() {
    let owner = Id::new();
    let mut state = ReplayState::default();
    a_user(&mut state, owner, 1);
    let bot = a_bot(&mut state, owner, 2);
    let chat = Id::new();
    state
        .apply(&event(
            EventKind::ChatCreated,
            Author::User(owner),
            serde_json::json!({"chat": chat, "owner": owner, "bot": bot}),
            3,
        ))
        .unwrap();
    let run = Id::new();
    let queued = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": Id::new(),
    });
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            queued.clone(),
            4,
        ))
        .unwrap();
    // A run that has not started can still act: its environment is minted
    // as it starts.
    assert!(state.run_accepts_actions(run), "queued");
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            queued,
            5,
        ))
        .unwrap();
    assert!(state.run_accepts_actions(run), "running");

    // A start that crosses a stop mints nothing: the run has ended.
    state
        .apply(&event(
            EventKind::RunFinished,
            Author::Bot(bot),
            serde_json::json!({"run": run, "status": "cancelled"}),
            6,
        ))
        .unwrap();
    assert!(!state.run_accepts_actions(run), "cancelled");
    assert!(!state.run_accepts_actions(Id::new()), "a record lost it");
}

#[test]
fn a_started_action_is_unknown_until_it_finishes() {
    let bot = Author::Bot(Id::new());
    let run = Id::new();
    let action = Id::new();
    let mut state = ReplayState::default();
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
fn a_finished_subagent_is_delivered_to_its_parent_once() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (parent, child, subagent) = (Id::new(), Id::new(), Id::new());
    let message = Id::new();
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);

    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            serde_json::json!({
                "run": parent,
                "chat": chat,
                "bot": bot_id,
                "command": parent,
                "message": message,
            }),
            2,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            serde_json::json!({
                "run": child,
                "chat": chat,
                "bot": bot_id,
                "command": child,
                "message": message,
                "origin": "subagent",
                "subagent": subagent,
                "subagent_title": "Research",
                "subagent_parent": parent,
                "input": "Find X",
            }),
            3,
        ))
        .unwrap();
    for (seq, run, subagent_field) in [(4, parent, None), (5, child, Some(subagent))] {
        let mut data = serde_json::json!({
            "run": run,
            "chat": chat,
            "bot": bot_id,
            "command": run,
            "message": message,
        });
        if let Some(subagent) = subagent_field {
            data["subagent"] = serde_json::json!(subagent);
        }
        state
            .apply(&acted_event(EventKind::RunStarted, bot, owner, data, seq))
            .unwrap();
    }
    resolve_prior_traces(&mut state);

    // A child Run works beside the Chat: it never becomes its Working run.
    let background = state.background_for_chat(chat, Some(owner));
    assert_eq!(
        background
            .iter()
            .map(|view| (
                view.subagent,
                view.title.as_str(),
                view.status,
                view.can_stop
            ))
            .collect::<Vec<_>>(),
        [(subagent, "Research", RunStatus::Running, Some(true))]
    );
    assert_eq!(
        state
            .background_for_chat(chat, Some(Id::new()))
            .iter()
            .map(|view| view.can_stop)
            .collect::<Vec<_>>(),
        [Some(false)],
        "a reader who is not the Acting User or owner sees can_stop=false"
    );
    assert!(
        state
            .background_for_thread(chat, Id::new(), Some(owner))
            .is_empty(),
        "a Chat-level Subagent is not listed under a Group Thread"
    );
    assert_eq!(
        state
            .active_runs(bot_id)
            .iter()
            .map(|run| run.id)
            .collect::<Vec<_>>(),
        [parent]
    );
    assert_eq!(
        state
            .chat_active_runs(chat)
            .iter()
            .map(|run| run.id)
            .collect::<Vec<_>>(),
        [parent]
    );

    state
        .apply(&acted_event(
            EventKind::RunReply,
            bot,
            owner,
            serde_json::json!({
                "run": child,
                "step": 1,
                "content": "X is 42.",
                "calls": [],
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            bot,
            owner,
            serde_json::json!({"run": child, "status": "succeeded"}),
            7,
        ))
        .unwrap();

    let pending = state.unconsumed_deliveries(parent);
    assert_eq!(
        pending.iter().map(|run| run.id).collect::<Vec<_>>(),
        [child]
    );
    assert!(
        !crate::state::taint::run_tainted_hot(&state, parent),
        "a finished child that the parent has not read taints nothing"
    );
    assert_eq!(
        state.run_record(child).unwrap().result.as_deref(),
        Some("X is 42."),
        "RunFinished prunes replies but keeps the child result"
    );
    assert!(
        state.background_for_chat(chat, Some(owner)).is_empty(),
        "a finished Subagent leaves the background status"
    );
    assert_eq!(pending[0].result.as_deref(), Some("X is 42."));
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            bot,
            owner,
            serde_json::json!({"run": child, "status": "cancelled"}),
            8,
        ))
        .unwrap();
    assert_eq!(
        state.run_record(child).unwrap().status,
        RunStatus::Succeeded,
        "a repeated end keeps the first end"
    );
    assert!(state.can_finish_run(parent));

    state
        .apply(&acted_event(
            EventKind::RunReply,
            bot,
            owner,
            serde_json::json!({
                "run": parent,
                "step": 1,
                "content": "The child found 42.",
                "calls": [],
                "consumed_deliveries": [child],
            }),
            8,
        ))
        .unwrap();
    assert!(state.unconsumed_deliveries(parent).is_empty());
    assert!(state.run_record(child).unwrap().delivered);
    assert_eq!(
        state.run_record(child).unwrap().result.as_deref(),
        Some("X is 42.")
    );
    // The reply records the delivery it read, so the record rebuilds the
    // parent's taint even after the child leaves Hot on a restart.
    assert!(
        crate::state::taint::run_tainted_hot(&state, parent),
        "reading a Subagent delivery taints the parent Run"
    );

    // The finished parent's reply history is pruned; the child keeps both the
    // result and the fact that it was delivered.
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            bot,
            owner,
            serde_json::json!({"run": parent, "status": "succeeded"}),
            9,
        ))
        .unwrap();
    assert!(state.run_record(child).unwrap().delivered);
    assert_eq!(
        state.run_record(child).unwrap().result.as_deref(),
        Some("X is 42.")
    );
    assert!(state.unconsumed_deliveries(parent).is_empty());
}

#[test]
fn space_reads_leave_a_run_clean_and_an_external_result_taints_it() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat, group) = (Id::new(), Id::new(), Id::new());
    let (chat_run, group_run) = (Id::new(), Id::new());
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Team"}),
            4,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::GroupGrantSet,
            Author::User(owner),
            serde_json::json!({
                "group": group,
                "principal": {"kind": "bot", "id": bot_id},
                "role": "post",
            }),
            5,
        ))
        .unwrap();

    // 1:1 Chat `list_memories` whose answer text contains `"scope":"group"`
    // must not taint the Run on replay.
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            serde_json::json!({
                "run": chat_run,
                "chat": chat,
                "bot": bot_id,
                "command": Id::new(),
                "message": Id::new(),
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunReply,
            bot,
            owner,
            serde_json::json!({
                "run": chat_run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "c1",
                    "tool": "list_memories",
                    "arguments": {},
                }],
            }),
            7,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAnswered,
            bot,
            owner,
            serde_json::json!({
                "run": chat_run,
                "step": 1,
                "call": "c1",
                "answer": "{\"entries\":[{\"text\":\"literal \\\"scope\\\":\\\"group\\\" note\"}]}",
            }),
            8,
        ))
        .unwrap();
    resolve_prior_traces(&mut state);
    assert!(
        !crate::state::taint::run_tainted_hot(&state, chat_run),
        "1:1 list_memories answer text must not trigger substring taint"
    );

    // Group `search_history` reads only the Group's own conversation. A Space
    // is a circle of trust, so it taints nothing on replay.
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            serde_json::json!({
                "run": group_run,
                "chat": group,
                "bot": bot_id,
                "command": Id::new(),
                "message": Id::new(),
            }),
            9,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunReply,
            bot,
            owner,
            serde_json::json!({
                "run": group_run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "c2",
                    "tool": "search_history",
                    "arguments": {"query": "deploy"},
                }],
            }),
            10,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAnswered,
            bot,
            owner,
            serde_json::json!({
                "run": group_run,
                "step": 1,
                "call": "c2",
                "answer": "{\"scope\":\"group\",\"matches\":[]}",
            }),
            11,
        ))
        .unwrap();
    resolve_prior_traces(&mut state);
    assert!(
        !crate::state::taint::run_tainted_hot(&state, group_run),
        "Group search_history reads trusted Space text and taints nothing"
    );

    // Group `read_history` reads the same trusted circle.
    let read_run = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            serde_json::json!({
                "run": read_run,
                "chat": group,
                "bot": bot_id,
                "command": Id::new(),
                "message": Id::new(),
            }),
            12,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunReply,
            bot,
            owner,
            serde_json::json!({
                "run": read_run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "c3",
                    "tool": "read_history",
                    "arguments": {"around_seq": 5, "limit": 5},
                }],
            }),
            13,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAnswered,
            bot,
            owner,
            serde_json::json!({
                "run": read_run,
                "step": 1,
                "call": "c3",
                "answer": "{\"scope\":\"group\",\"messages\":[]}",
            }),
            14,
        ))
        .unwrap();
    resolve_prior_traces(&mut state);
    assert!(
        !crate::state::taint::run_tainted_hot(&state, read_run),
        "Group read_history reads trusted Space text and taints nothing"
    );

    // A finished external `shell` action still taints the Run.
    let action = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            bot,
            owner,
            serde_json::json!({
                "run": chat_run,
                "step": 2,
                "action": action,
                "tool": "shell",
                "arguments": {"command": "echo hi"},
            }),
            15,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            bot,
            owner,
            serde_json::json!({
                "run": chat_run,
                "step": 2,
                "action": action,
                "tool": "shell",
                "status": "succeeded",
                "output": "hi",
            }),
            16,
        ))
        .unwrap();
    assert!(
        crate::state::taint::run_tainted_hot(&state, chat_run),
        "a finished shell action marks the Run tainted"
    );
}

#[test]
fn a_home_computer_mcp_action_is_aggregate_taint_but_not_external() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat, run) = (Id::new(), Id::new(), Id::new());
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);
    for (seq, kind, data) in [
        (
            4,
            EventKind::RunQueued,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot_id,
                "command": Id::new(),
                "message": Id::new(),
            }),
        ),
        (
            5,
            EventKind::RunStarted,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot_id,
                "command": Id::new(),
                "message": Id::new(),
            }),
        ),
    ] {
        state
            .apply(&acted_event(kind, bot, owner, data, seq))
            .unwrap();
    }
    resolve_prior_traces(&mut state);
    let server = neha::computer::computer_mcp_server_id(computer, "fake");
    let own = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            bot,
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": own,
                "tool": "echo",
                "server": server,
                "computer": computer,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": null,
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            bot,
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": own,
                "tool": "echo",
                "server": server,
                "status": "succeeded",
                "output": "own answer",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": null,
            }),
            7,
        ))
        .unwrap();
    assert!(
        crate::state::taint::run_tainted_hot(&state, run),
        "a Home Computer MCP answer is still untrusted text for durable writes and Subagent inheritance"
    );
    assert!(
        !crate::state::taint::run_external_tainted_hot(&state, run),
        "a Home Computer MCP answer adds no Local mutation or cross-Computer card"
    );

    let external = Id::new();
    let other_computer = Id::new();
    state
        .apply(&acted_event(
            EventKind::ActionStarted,
            bot,
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": external,
                "tool": "echo",
                "server": server,
                "computer": other_computer,
                "arguments": {},
                "skill": null,
                "script": null,
                "script_sha256": null,
                "decision": null,
            }),
            8,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::ActionFinished,
            bot,
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "action": external,
                "tool": "echo",
                "server": server,
                "status": "succeeded",
                "output": "answer from another Computer",
                "truncated": false,
                "omitted_bytes": 0,
                "error": null,
                "image": null,
            }),
            9,
        ))
        .unwrap();
    assert!(
        crate::state::taint::run_tainted_hot(&state, run),
        "a Computer MCP answer read on another Computer is untrusted text"
    );
    assert!(
        crate::state::taint::run_external_tainted_hot(&state, run),
        "a Computer MCP answer read on another Computer is external text"
    );
}

#[test]
fn a_queued_subagent_turn_does_not_hide_a_waiting_one() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let (parent, first, second, subagent) = (Id::new(), Id::new(), Id::new(), Id::new());
    let message = Id::new();
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            serde_json::json!({
                "run": parent,
                "chat": chat,
                "bot": bot_id,
                "command": parent,
                "message": message,
            }),
            2,
        ))
        .unwrap();
    for (run, seq) in [(first, 3), (second, 4)] {
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                bot,
                owner,
                serde_json::json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot_id,
                    "command": run,
                    "message": message,
                    "origin": "subagent",
                    "subagent": subagent,
                    "subagent_title": "Research",
                    "subagent_parent": parent,
                    "input": "Find X",
                }),
                seq,
            ))
            .unwrap();
    }
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            bot,
            owner,
            serde_json::json!({
                "run": first,
                "chat": chat,
                "bot": bot_id,
                "command": first,
                "message": message,
                "subagent": subagent,
            }),
            5,
        ))
        .unwrap();
    state.runs.get_mut(&first).unwrap().status = RunStatus::Waiting;
    let background = state.background_for_chat(chat, Some(owner));
    assert_eq!(background.len(), 1);
    assert_eq!(background[0].run, first, "waiting outranks the queued turn");
    assert_eq!(background[0].status, RunStatus::Waiting);
    assert_eq!(background[0].can_stop, Some(true));

    let (other_conversation, other_run) = (Id::new(), Id::new());
    let mut queued = state.runs[&second].clone();
    queued.chat = other_conversation;
    queued.id = other_run;
    state.runs.insert(other_run, queued);
    let backgrounds = state.background_for_chats(Some(owner));
    assert_eq!(backgrounds.len(), 2);
    assert_eq!(backgrounds[&chat][0].run, first);
    assert_eq!(
        backgrounds[&other_conversation][0].run, other_run,
        "each Conversation keeps its own Subagents"
    );
}

#[test]
fn a_reply_is_written_by_its_runs_bot_and_acting_user() {
    let owner = Id::new();
    let bot = Id::new();
    let (computer, chat, run, message) = (Id::new(), Id::new(), Id::new(), Id::new());
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot, chat, computer);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run, "chat": chat, "bot": bot, "command": run, "message": message,
            }),
            2,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run, "chat": chat, "bot": bot, "command": run, "message": message,
            }),
            3,
        ))
        .unwrap();
    let reply = |author: Author, acting: Id| {
        acted_event(
            EventKind::RunReply,
            author,
            acting,
            serde_json::json!({
                "run": run, "step": 1, "content": "hello", "calls": [], "usage": null,
            }),
            4,
        )
    };
    assert!(
        state.apply(&reply(Author::Bot(Id::new()), owner)).is_err(),
        "another Bot cannot write this Run's reply"
    );
    assert!(
        state.apply(&reply(Author::Bot(bot), Id::new())).is_err(),
        "another User cannot act for this Run"
    );
    assert!(state.apply(&reply(Author::Bot(bot), owner)).is_ok());
}

#[test]
fn a_cancelled_child_is_not_a_reconcile_candidate() {
    let bot = Id::new();
    let chat = Id::new();
    let acting = Id::new();
    let view = |run: Id, status: RunStatus| -> crate::state::RunView {
        serde_json::from_value(serde_json::json!({
            "id": run,
            "chat": chat,
            "bot": bot,
            "acting": acting,
            "command": run,
            "message": Id::new(),
            "seq": "1",
            "status": status,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
            "subagent": Id::new(),
        }))
        .unwrap()
    };
    let cancelled = Id::new();
    let succeeded = Id::new();
    let mut state = ReplayState::default();
    state
        .runs
        .insert(cancelled, view(cancelled, RunStatus::Cancelled));
    state
        .runs
        .insert(succeeded, view(succeeded, RunStatus::Succeeded));
    let candidates = state.unconsumed_subagent_runs(bot);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].id, succeeded);
}

#[test]
fn a_resumed_run_rebuilds_its_taint_from_its_finished_actions() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let data = run_data(chat, bot, run);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            data,
            5,
        ))
        .unwrap();
    resolve_prior_traces(&mut state);
    let mut seq = 6;

    // The Run's own state — a plan write — never taints it; a shell result may
    // carry external text, so the record rebuilds the taint a resume keeps.
    for (index, tool) in ["plan", "shell"].into_iter().enumerate() {
        let action = Id::new();
        state
            .apply(&acted_event(
                EventKind::ActionStarted,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": tool,
                    "arguments": {},
                }),
                seq,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::ActionFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": tool,
                    "status": "succeeded",
                    "output": "answer",
                }),
                seq + 1,
            ))
            .unwrap();
        seq += 2;
        assert_eq!(
            crate::state::taint::run_tainted_hot(&state, run),
            index == 1,
            "{tool}"
        );
    }
}

#[test]
fn a_subagent_detail_refusal_is_not_external_text() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let data = run_data(chat, bot, run);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            data,
            5,
        ))
        .unwrap();
    resolve_prior_traces(&mut state);
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "detail-1",
                    "tool": neha::tool::SUBAGENT_LIST,
                    "arguments": {"subagent": Id::new()},
                }],
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::SubagentAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "detail-1",
                "answer": "No such Subagent belongs to this Conversation.",
            }),
            7,
        ))
        .unwrap();
    assert!(
        !crate::state::taint::run_tainted_hot(&state, run),
        "a definite no-such-Subagent refusal carries no external text"
    );
}

#[test]
fn a_subagent_detail_answer_replays_its_children_taint() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let detail = |tainted: bool| {
        serde_json::json!({
            "subagent": Id::new().to_string(),
            "title": "Research",
            "status": "succeeded",
            "run": Id::new().to_string(),
            "started_at": null,
            "error": null,
            "steps": 1,
            "plan": [],
            "runs": 1,
            "output": "the child found 42",
            "tainted": tainted,
        })
    };
    let legacy = serde_json::json!({
        "subagent": Id::new().to_string(),
        "title": "Research",
        "status": "succeeded",
        "run": Id::new().to_string(),
        "started_at": null,
        "error": null,
        "steps": 1,
        "plan": [],
        "runs": 1,
        "output": "the child found 42",
    });
    for (index, (answer, expected)) in
        [(detail(false), false), (detail(true), true), (legacy, true)]
            .into_iter()
            .enumerate()
    {
        let run = Id::new();
        let data = run_data(chat, bot, run);
        let seq = 10 + index as i64 * 3;
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                data.clone(),
                seq,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                data,
                seq + 1,
            ))
            .unwrap();
        resolve_prior_traces(&mut state);
        state
            .apply(&acted_event(
                EventKind::RunReply,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "content": null,
                    "calls": [{
                        "call": "detail-1",
                        "tool": neha::tool::SUBAGENT_LIST,
                        "arguments": {"subagent": Id::new()},
                    }],
                }),
                seq + 2,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::SubagentAnswered,
                Author::Bot(bot),
                owner,
                serde_json::json!({
                    "run": run,
                    "step": 1,
                    "call": "detail-1",
                    "answer": answer.to_string(),
                }),
                seq + 3,
            ))
            .unwrap();
        assert_eq!(
            crate::state::taint::run_tainted_hot(&state, run),
            expected,
            "detail answer {index}"
        );
    }
}

#[test]
fn an_ended_run_without_a_taint_flag_fails_closed() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let data = run_data(chat, bot, run);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            data,
            5,
        ))
        .unwrap();
    // A record written before the field existed has no taint value.
    state
        .apply(&acted_event(
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            serde_json::json!({"run": run, "status": "succeeded"}),
            6,
        ))
        .unwrap();
    assert_eq!(state.run_record(run).unwrap().tainted, None);
    assert!(
        crate::state::taint::run_tainted_hot_with_cold(&state, state.cold(), run),
        "an end that cannot prove itself clean reads as tainted"
    );
}

#[test]
fn the_external_level_is_recorded_and_a_missing_one_fails_closed() {
    for (ended, tainted, external, hot_external) in [
        // Records written before the external field existed fail closed on
        // the external axis even when their aggregate flag is clean.
        (serde_json::json!({"status": "succeeded"}), None, None, true),
        (
            serde_json::json!({"status": "succeeded", "tainted": false}),
            Some(false),
            None,
            true,
        ),
        (
            serde_json::json!({"status": "succeeded", "tainted": true}),
            Some(true),
            None,
            true,
        ),
        (
            serde_json::json!({
                "status": "succeeded", "tainted": false, "external_taint": false,
            }),
            Some(false),
            Some(false),
            false,
        ),
        // Own-Computer reads are aggregate taint only, never external.
        (
            serde_json::json!({
                "status": "succeeded", "tainted": true, "external_taint": false,
            }),
            Some(true),
            Some(false),
            false,
        ),
        (
            serde_json::json!({
                "status": "succeeded", "tainted": false, "external_taint": true,
            }),
            Some(false),
            Some(true),
            true,
        ),
    ] {
        let (mut state, owner, bot, chat) = bot_state(1);
        let run = Id::new();
        let data = run_data(chat, bot, run);
        state
            .apply(&acted_event(
                EventKind::RunQueued,
                Author::Bot(bot),
                owner,
                data.clone(),
                4,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::RunStarted,
                Author::Bot(bot),
                owner,
                data,
                5,
            ))
            .unwrap();
        let mut finished = ended;
        finished["run"] = serde_json::json!(run);
        state
            .apply(&acted_event(
                EventKind::RunFinished,
                Author::Bot(bot),
                owner,
                finished,
                6,
            ))
            .unwrap();
        assert_eq!(state.run_record(run).unwrap().tainted, tainted);
        assert_eq!(state.run_record(run).unwrap().external_taint, external);
        assert_eq!(
            crate::state::taint::run_external_tainted_hot_with_cold(&state, state.cold(), run),
            hot_external
        );
    }
}

#[test]
fn an_own_computer_read_is_aggregate_taint_but_an_open_web_read_is_external() {
    let (mut state, owner, bot_id, chat) = bot_state(1);
    let run = Id::new();
    let data = run_data(chat, bot_id, run);
    let bot = Author::Bot(bot_id);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(EventKind::RunStarted, bot, owner, data, 5))
        .unwrap();
    resolve_prior_traces(&mut state);
    for (seq, tool) in [
        (6, "read_file"),
        (9, "app_observe"),
        (12, "browser_snapshot"),
    ] {
        let action = Id::new();
        state
            .apply(&acted_event(
                EventKind::ActionStarted,
                bot,
                owner,
                serde_json::json!({
                    "run": run, "step": 1, "action": action, "tool": tool,
                    "server": null, "arguments": {},
                    "skill": null, "script": null, "script_sha256": null,
                    "decision": null,
                }),
                seq,
            ))
            .unwrap();
        state
            .apply(&acted_event(
                EventKind::ActionFinished,
                bot,
                owner,
                serde_json::json!({
                    "run": run, "step": 1, "action": action, "tool": tool,
                    "server": null, "status": "succeeded", "output": "output",
                    "error": null,
                }),
                seq + 1,
            ))
            .unwrap();
        assert!(
            crate::state::taint::run_tainted_hot(&state, run),
            "{tool} still taints the aggregate level"
        );
        assert_eq!(
            crate::state::taint::run_external_tainted_hot(&state, run),
            tool == "browser_snapshot",
            "{tool} must be external only when it read the open web"
        );
    }
}

#[test]
fn a_parents_external_level_is_recorded_and_missing_external_ends_fail_closed() {
    for (end, expected_tainted, expected_external) in [
        // A new clean end records both levels.
        (
            serde_json::json!({
                "status": "succeeded", "tainted": false, "external_taint": false,
            }),
            false,
            false,
        ),
        // A new own-Computer-read parent is aggregate taint only.
        (
            serde_json::json!({
                "status": "succeeded", "tainted": true, "external_taint": false,
            }),
            true,
            false,
        ),
        // A legacy clean end without the external field fails closed.
        (
            serde_json::json!({"status": "succeeded", "tainted": false}),
            false,
            true,
        ),
        // A parent that read outside content is tainted on both levels.
        (
            serde_json::json!({
                "status": "succeeded", "tainted": true, "external_taint": true,
            }),
            true,
            true,
        ),
    ] {
        let (mut state, owner, bot_id, chat) = bot_state(1);
        let parent = Id::new();
        let bot = Author::Bot(bot_id);
        let parent_data = run_data(chat, bot_id, parent);
        for (seq, kind, data) in [
            (4, EventKind::RunQueued, parent_data.clone()),
            (5, EventKind::RunStarted, parent_data.clone()),
        ] {
            state
                .apply(&acted_event(kind, bot, owner, data, seq))
                .unwrap();
        }
        let mut end = end;
        end["run"] = serde_json::json!(parent);
        state
            .apply(&acted_event(EventKind::RunFinished, bot, owner, end, 6))
            .unwrap();
        assert_eq!(
            crate::state::taint::parent_hot_taint_with_cold(&state, state.cold(), parent).0,
            expected_tainted
        );
        assert_eq!(
            crate::state::taint::parent_hot_external_taint_with_cold(&state, state.cold(), parent)
                .0,
            expected_external
        );
    }
}

#[test]
fn a_resumed_run_does_not_rebuild_canvas_taint() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let data = run_data(chat, bot, run);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            data,
            5,
        ))
        .unwrap();
    resolve_prior_traces(&mut state);
    // A Canvas read is trusted Space text. Even a refusal carries no external
    // text, so a restart rebuilds no taint.
    state
        .apply(&acted_event(
            EventKind::MemoryAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "canvas-1",
                "answer": "This tool reads a Group's Canvas; this Run works in a Chat.",
            }),
            6,
        ))
        .unwrap();
    assert!(!crate::state::taint::run_tainted_hot(&state, run));
}

#[test]
fn loading_tool_schemas_has_no_visible_effect() {
    assert!(
        State::action_has_no_visible_effect(neha::tool::LOAD_TOOLS),
        "the loader only loads tool schemas"
    );
    assert!(
        State::action_has_no_visible_effect(neha::tool::REQUEST_CONTROL),
        "request_control asks the User directly"
    );
    assert!(
        State::action_has_no_visible_effect("request_takeover"),
        "historical request_takeover actions stay recognized as no-visible-effect"
    );
}

#[test]
fn an_mcp_catalog_load_does_not_taint_the_resumed_run() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let data = run_data(chat, bot, run);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            data,
            5,
        ))
        .unwrap();
    resolve_prior_traces(&mut state);
    // The loader lists another party's tool descriptions. Their words are
    // data the Model reads, not text this Run wrote or read from a Group.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "load-1",
                    "tool": neha::tool::LOAD_TOOLS,
                    "arguments": {"query": "issues"},
                }],
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::MemoryAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "load-1",
                "answer": "the tool description says \"scope\":\"group\"",
            }),
            7,
        ))
        .unwrap();
    assert!(
        !crate::state::taint::run_tainted_hot(&state, run),
        "an MCP catalog answer taints nothing"
    );

    // The same words in another Memory answer taint nothing either: reading
    // the record is not reading external untrusted text.
    state
        .apply(&acted_event(
            EventKind::MemoryAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 2,
                "call": "group-1",
                "answer": "the search answer says \"scope\":\"group\"",
            }),
            8,
        ))
        .unwrap();
    assert!(
        !crate::state::taint::run_tainted_hot(&state, run),
        "a Memory answer's words never taint a Run"
    );
}

#[test]
fn a_deleted_credential_keeps_a_silent_run_audible() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let data = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot,
        "command": Id::new(),
        "message": Id::new(),
    });
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::RunStarted,
            Author::Bot(bot),
            owner,
            data,
            5,
        ))
        .unwrap();
    state.runs.get_mut(&run).unwrap().allow_silent = true;
    assert!(
        state.run_may_end_silently(run),
        "an unaddressed silent Run starts out silent"
    );

    // The Vault records the removal as an answer, not an Action.
    state
        .apply(&acted_event(
            EventKind::RunReply,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "delete-1",
                    "tool": neha::tool::DELETE_CREDENTIAL,
                    "arguments": {"name": "site-api-key"},
                }],
            }),
            6,
        ))
        .unwrap();
    state
        .apply(&acted_event(
            EventKind::VaultAnswered,
            Author::Bot(bot),
            owner,
            serde_json::json!({
                "run": run,
                "step": 1,
                "call": "delete-1",
                "answer": "Deleted site-api-key.",
            }),
            7,
        ))
        .unwrap();

    assert!(
        state.run_has_visible_side_effect(run),
        "a deleted credential is a visible effect"
    );
    assert!(
        !state.run_may_end_silently(run),
        "a Run that deleted a credential must answer"
    );
}

#[test]
fn a_handoff_suppresses_a_trailing_reply_until_a_newer_steer() {
    let (mut state, owner, first, _chat) = bot_state(1);
    // The Handoffs and the steers below arrive as record events: only the
    // projection writes the Hot State a completion reads.
    let second = a_bot(&mut state, owner, 4);
    let third = a_bot(&mut state, owner, 6);
    a_user(&mut state, owner, 12);
    let group = Id::new();
    state
        .apply(&event(
            EventKind::GroupCreated,
            Author::User(owner),
            serde_json::json!({"group": group, "owner": owner, "name": "Launch"}),
            8,
        ))
        .unwrap();
    for (at, bot) in [(9, first), (10, second), (11, third)] {
        state
            .apply(&event(
                EventKind::GroupMemberAdded,
                Author::User(owner),
                serde_json::json!({
                    "group": group,
                    "member": {"kind": "bot", "id": bot},
                    "added_by": owner,
                }),
                at,
            ))
            .unwrap();
    }
    let run_view = |run: Id, bot: Id, message: Id| -> crate::state::RunView {
        serde_json::from_value(serde_json::json!({
            "id": run,
            "chat": group,
            "bot": bot,
            "acting": owner,
            "command": Id::new(),
            "message": message,
            "seq": "1",
            "status": RunStatus::Running,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap()
    };
    let user_message = |state: &mut ReplayState, message: Id, text: &str, at: i64| {
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({"message": message, "chat": group, "text": text}),
                at,
            ))
            .unwrap();
    };
    // One User Message that steers the Run, and the steer binding.
    let steer = |state: &mut ReplayState, run: Id, message: Id, mentions: Vec<Id>, at: i64| {
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": message,
                    "chat": group,
                    "text": "steer",
                    "run": run,
                    "mentions": mentions,
                }),
                at,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::RunSteered,
                Author::User(owner),
                serde_json::json!({"run": run, "message": message}),
                at + 1,
            ))
            .unwrap();
    };
    // One Handoff Message the source Bot writes for its Run.
    let handoff = |state: &mut ReplayState,
                   source: Id,
                   run: Id,
                   root: Id,
                   hop: u8,
                   path: Vec<Id>,
                   target: Id,
                   target_run: Id,
                   message: Id,
                   at: i64| {
        state
            .apply(&acted_event(
                EventKind::MessageAdded,
                Author::Bot(source),
                owner,
                serde_json::json!({
                    "message": message,
                    "chat": group,
                    "text": "please help",
                    "run": run,
                    "runs": [target_run],
                    "mentions": [target],
                    "handoff": {
                        "root": root,
                        "hop": hop,
                        "path": path,
                        "command": Id::new(),
                    },
                }),
                at,
            ))
            .unwrap();
    };

    // handoff -> true. The projection records the Handoff, and the entry
    // alone keeps the reply suppressed after the eviction.
    let root1 = Id::new();
    let run1 = Id::new();
    state.runs.insert(run1, run_view(run1, first, root1));
    user_message(&mut state, root1, "start", 20);
    handoff(
        &mut state,
        first,
        run1,
        root1,
        1,
        vec![first, second],
        second,
        Id::new(),
        Id::new(),
        21,
    );
    assert!(
        state.run_handed_off_without_later_steer(run1),
        "a Handoff keeps the reply suppressed"
    );

    // steer -> handoff -> true. A steer before the Handoff must not reopen the
    // reply, whatever the Run's steer history holds.
    let root2 = Id::new();
    let run2 = Id::new();
    state.runs.insert(run2, run_view(run2, first, root2));
    user_message(&mut state, root2, "start", 30);
    steer(&mut state, run2, Id::new(), Vec::new(), 31);
    handoff(
        &mut state,
        first,
        run2,
        root2,
        1,
        vec![first, second],
        second,
        Id::new(),
        Id::new(),
        33,
    );
    assert!(
        state.run_handed_off_without_later_steer(run2),
        "a steer before the Handoff keeps the reply suppressed"
    );
    assert!(
        !state.run_addressed_by_steer(run2),
        "an unaddressed steer leaves the silence permission alone"
    );

    // handoff -> steer -> false. A newer steer reopens the reply, and an
    // explicit address survives the eviction.
    let root3 = Id::new();
    let run3 = Id::new();
    state.runs.insert(run3, run_view(run3, first, root3));
    user_message(&mut state, root3, "start", 40);
    handoff(
        &mut state,
        first,
        run3,
        root3,
        1,
        vec![first, second],
        second,
        Id::new(),
        Id::new(),
        41,
    );
    steer(&mut state, run3, Id::new(), vec![first], 42);
    assert!(
        !state.run_handed_off_without_later_steer(run3),
        "a steer after the Handoff reopens the reply"
    );
    assert!(
        state.run_addressed_by_steer(run3),
        "the addressed steer stays resident"
    );

    // handoff -> steer -> handoff -> true. The later Handoff of a Run the
    // first Handoff queued continues its chain: the same root, the next hop,
    // and a path that extends the initiating one. It arrives while the
    // initiating Message is resident, as the write path cold-reads that row.
    let root4 = Id::new();
    let source_run4 = Id::new();
    let target_run4 = Id::new();
    let first_handoff4 = Id::new();
    state
        .runs
        .insert(source_run4, run_view(source_run4, first, root4));
    state
        .runs
        .insert(target_run4, run_view(target_run4, second, first_handoff4));
    user_message(&mut state, root4, "start", 50);
    handoff(
        &mut state,
        first,
        source_run4,
        root4,
        1,
        vec![first, second],
        second,
        target_run4,
        first_handoff4,
        51,
    );
    handoff(
        &mut state,
        second,
        target_run4,
        root4,
        2,
        vec![first, second, third],
        third,
        Id::new(),
        Id::new(),
        52,
    );
    assert!(
        state.run_handed_off_without_later_steer(source_run4),
        "the source Run keeps its own Handoff permission"
    );
    assert!(
        state.run_handed_off_without_later_steer(target_run4),
        "a chained Handoff suppresses its Run"
    );
    steer(&mut state, target_run4, Id::new(), Vec::new(), 53);
    assert!(
        !state.run_handed_off_without_later_steer(target_run4),
        "the steer reopens the chained Run's reply"
    );
    handoff(
        &mut state,
        second,
        target_run4,
        root4,
        2,
        vec![first, second, third],
        third,
        Id::new(),
        Id::new(),
        55,
    );
    assert!(
        state.run_handed_off_without_later_steer(target_run4),
        "a later Handoff restores the suppression"
    );
    assert!(
        state.run_handed_off_without_later_steer(source_run4),
        "the earlier Handoff entry survives"
    );

    // A terminal Run releases both entries with the rest of its replay state.
    for (run, bot) in [(run3, first), (target_run4, second)] {
        state
            .apply(&acted_event(
                EventKind::RunFinished,
                Author::Bot(bot),
                owner,
                serde_json::json!({"run": run, "status": "succeeded"}),
                60,
            ))
            .unwrap();
    }
    assert!(
        !state.addressed_by_steer_runs.contains(&run3),
        "a finished Run releases the addressed entry"
    );
    assert!(
        !state.handed_off_runs.contains(&target_run4),
        "a finished Run releases the handoff entry"
    );
}

#[test]
fn a_silent_run_stops_being_silent_when_a_steer_addresses_it_or_it_acts() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let run_view = || -> crate::state::RunView {
        let mut view: crate::state::RunView = serde_json::from_value(serde_json::json!({
            "id": run,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": RunStatus::Running,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap();
        view.allow_silent = true;
        view
    };
    state.runs.insert(run, run_view());
    let steer = |state: &mut ReplayState, id: Id, at: i64, mentions: Vec<Id>, all_bots: bool| {
        state
            .apply(&event(
                EventKind::MessageAdded,
                Author::User(owner),
                serde_json::json!({
                    "message": id,
                    "chat": chat,
                    "text": "steer",
                    "run": run,
                    "mentions": mentions,
                    "all_bots": all_bots,
                }),
                at,
            ))
            .unwrap();
        state
            .apply(&event(
                EventKind::RunSteered,
                Author::User(owner),
                serde_json::json!({"run": run, "message": id}),
                at + 1,
            ))
            .unwrap();
    };
    assert!(
        state.run_may_end_silently(run),
        "an unaddressed silent Run may end silently"
    );

    steer(&mut state, Id::new(), 2, Vec::new(), false);
    assert!(
        state.run_may_end_silently(run),
        "an unaddressed steer keeps the permission"
    );

    steer(&mut state, Id::new(), 4, vec![bot], false);
    assert!(
        !state.run_may_end_silently(run),
        "a steer that names the Bot must be answered"
    );

    // `@all` and a Reply are explicit addresses too.
    state.addressed_by_steer_runs.remove(&run);
    steer(&mut state, Id::new(), 6, Vec::new(), true);
    assert!(
        !state.run_may_end_silently(run),
        "@all addresses every Bot in the Group"
    );
    state.addressed_by_steer_runs.remove(&run);
    let root = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": root,
                "chat": chat,
                "text": "root",
            }),
            8,
        ))
        .unwrap();
    let reply = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": reply,
                "chat": chat,
                "text": "reply to the root",
                "reply_to": root,
            }),
            9,
        ))
        .unwrap();
    state
        .apply(&event(
            EventKind::RunSteered,
            Author::User(owner),
            serde_json::json!({"run": run, "message": reply}),
            10,
        ))
        .unwrap();
    assert!(
        !state.run_may_end_silently(run),
        "a Reply is an explicit address"
    );

    // A visible Action also removes the permission, whatever the steer says.
    state.addressed_by_steer_runs.remove(&run);
    let action: crate::state::ActionView = serde_json::from_value(serde_json::json!({
        "id": Id::new(),
        "step": 1,
        "tool": "shell",
        "arguments": {"command": "true"},
        "status": "succeeded",
        "output": "ok",
        "truncated": false,
        "omitted_bytes": 0,
    }))
    .unwrap();
    state.runs.get_mut(&run).unwrap().actions.push(action);
    assert!(
        !state.run_may_end_silently(run),
        "a side-effecting Action must stay audible"
    );
}

#[test]
fn a_process_wake_names_its_thread_in_the_recorded_input() {
    // Hot state keeps no Message history, so the wake's anchor Message cannot
    // supply its Thread. The marker line in the recorded input does, and it
    // must replay identically after a restart.
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let run = Id::new();
    let thread = Id::new();
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot_id),
            owner,
            serde_json::json!({
                "run": run,
                "chat": chat,
                "bot": bot_id,
                "command": Id::new(),
                "message": Id::new(),
                "origin": "process_event",
                "allow_silent": true,
                "input": format!("[neha-wake] thread={thread}\nA process exited."),
            }),
            4,
        ))
        .unwrap();
    assert_eq!(state.runs[&run].thread_id, Some(thread));
    assert_eq!(
        state.runs[&run].origin,
        neha::record::RunOrigin::ProcessEvent
    );

    // Only a process wake reads the marker; every other Run keeps the Thread
    // of its anchor Message.
    let other = Id::new();
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot_id),
            owner,
            serde_json::json!({
                "run": other,
                "chat": chat,
                "bot": bot_id,
                "command": Id::new(),
                "message": Id::new(),
                "input": format!("[neha-wake] thread={thread}\nnot a wake"),
            }),
            5,
        ))
        .unwrap();
    assert_eq!(state.runs[&other].thread_id, None);
}

#[test]
fn run_finished_moves_the_terminal_run_and_all_questions_to_the_cold_snapshot() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let run = Id::new();
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);
    let data = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot_id,
        "command": Id::new(),
        "message": Id::new(),
    });
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(EventKind::RunStarted, bot, owner, data, 5))
        .unwrap();
    let mut seq = 6;
    let ask = |state: &mut ReplayState, question: Id, seq: &mut i64| {
        let message = Id::new();
        state
            .apply(&acted_event(
                EventKind::MessageAdded,
                bot,
                owner,
                serde_json::json!({
                    "message": message,
                    "chat": chat,
                    "text": "Continue?",
                    "run": run,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": "Continue?"},
                    },
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
        state
            .apply(&acted_event(
                EventKind::QuestionRequested,
                bot,
                owner,
                serde_json::json!({
                    "question": question,
                    "message": message,
                    "run": run,
                    "chat": chat,
                    "bot": bot_id,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "question-call",
                    "input": {"text": "Continue?"},
                    "expires_at": null,
                }),
                *seq,
            ))
            .unwrap();
        *seq += 1;
    };
    let decided = Id::new();
    ask(&mut state, decided, &mut seq);
    state
        .apply(&acted_event(
            EventKind::QuestionDecided,
            Author::User(owner),
            owner,
            serde_json::json!({
                "question": decided,
                "run": run,
                "user": owner,
                "message": null,
                "decision": {"kind": "skipped"},
            }),
            seq,
        ))
        .unwrap();
    seq += 1;
    let expired = Id::new();
    ask(&mut state, expired, &mut seq);
    state
        .apply(&acted_event(
            EventKind::QuestionExpired,
            bot,
            owner,
            serde_json::json!({"question": expired, "run": run}),
            seq,
        ))
        .unwrap();
    seq += 1;
    let pending = Id::new();
    ask(&mut state, pending, &mut seq);
    assert!(state.hot().questions.contains_key(&pending));
    assert!(
        state
            .question(decided)
            .is_some_and(|question| question.decision.is_some())
    );
    assert!(
        state
            .question(expired)
            .is_some_and(|question| question.expired)
    );
    assert!(state.hot().runs.contains_key(&run));

    state
        .apply(&acted_event(
            EventKind::RunFinished,
            bot,
            owner,
            serde_json::json!({"run": run, "status": "succeeded"}),
            seq,
        ))
        .unwrap();

    assert!(!state.hot().runs.contains_key(&run));
    assert_eq!(
        state.terminal_run(run).map(|run| run.status),
        Some(RunStatus::Succeeded)
    );
    assert!(state.hot().questions.is_empty());
    for question in [decided, expired, pending] {
        assert!(!state.hot().questions.contains_key(&question));
        assert!(state.cold().question_value(&question).is_some());
    }
    assert!(state.question(decided).unwrap().decision.is_some());
    assert!(!state.question(decided).unwrap().closed);
    assert!(state.question(expired).unwrap().expired);
    assert!(!state.question(expired).unwrap().closed);
    assert!(state.question(pending).unwrap().closed);
    assert!(!state.question(pending).unwrap().pending());

    // Hot state only ever holds active Runs and pending or active-Run Questions.
    assert!(state.hot().runs.values().all(|run| run.status.is_active()));
    assert!(
        state
            .hot()
            .questions
            .values()
            .all(|question| question.pending() || state.hot().runs.contains_key(&question.run))
    );
}

/// Replays one Run of `bot_chat` to its start.
fn started_run(state: &mut ReplayState, owner: Id, bot_id: Id, chat: Id, run: Id) {
    let bot = Author::Bot(bot_id);
    let data = serde_json::json!({
        "run": run,
        "chat": chat,
        "bot": bot_id,
        "command": Id::new(),
        "message": Id::new(),
    });
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            bot,
            owner,
            data.clone(),
            4,
        ))
        .unwrap();
    state
        .apply(&acted_event(EventKind::RunStarted, bot, owner, data, 5))
        .unwrap();
}

#[test]
fn a_run_end_keeps_the_failure_class_it_records() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    for (index, (end, code)) in [
        (
            serde_json::json!({
                "status": "failed",
                "error": "I could not answer: the request is larger than the Model's context",
                "error_code": "context_too_long",
            }),
            Some("context_too_long"),
        ),
        // An end written before the class existed keeps only its sentence.
        (
            serde_json::json!({
                "status": "failed",
                "error": "I could not answer: the Provider filtered the reply",
            }),
            Some("filtered"),
        ),
        // A failure outside the vocabulary reads by its text alone.
        (
            serde_json::json!({
                "status": "failed",
                "error": "I could not finish the run: the shell tool is unavailable",
            }),
            None,
        ),
        (serde_json::json!({"status": "cancelled"}), None),
    ]
    .into_iter()
    .enumerate()
    {
        let run = Id::new();
        started_run(&mut state, owner, bot_id, chat, run);
        let mut end = end;
        end["run"] = serde_json::json!(run);
        state
            .apply(&acted_event(
                EventKind::RunFinished,
                Author::Bot(bot_id),
                owner,
                end,
                6 + i64::try_from(index).unwrap(),
            ))
            .unwrap();
        assert_eq!(
            state
                .terminal_run(run)
                .and_then(|run| run.error_code.clone()),
            code.map(str::to_owned),
            "the Run the {index}th end finished"
        );
    }
}

#[test]
fn a_run_that_stops_or_fails_closes_the_question_its_end_expired_first() {
    let owner = Id::new();
    let bot_id = Id::new();
    let (computer, chat) = (Id::new(), Id::new());
    let mut state = ReplayState::default();
    state
        .apply(&event(
            EventKind::UserJoined,
            Author::User(owner),
            serde_json::json!({"display_name": "Ada", "is_admin": true}),
            0,
        ))
        .unwrap();
    bot_chat(&mut state, owner, bot_id, chat, computer);
    let bot = Author::Bot(bot_id);
    for (index, (status, closed)) in [
        ("failed", true),
        ("cancelled", true),
        // A Run that answered keeps an expired Question open, as before.
        ("succeeded", false),
    ]
    .into_iter()
    .enumerate()
    {
        let run = Id::new();
        let question = Id::new();
        let message = Id::new();
        let seq = 10 * index;
        started_run(&mut state, owner, bot_id, chat, run);
        for (offset, (kind, data)) in [
            (
                EventKind::MessageAdded,
                serde_json::json!({
                    "message": message,
                    "chat": chat,
                    "text": "Continue?",
                    "run": run,
                    "card": {
                        "kind": "question",
                        "question": question,
                        "input": {"text": "Continue?"},
                    },
                }),
            ),
            (
                EventKind::QuestionRequested,
                serde_json::json!({
                    "question": question,
                    "message": message,
                    "run": run,
                    "chat": chat,
                    "bot": bot_id,
                    "acting": owner,
                    "step": 1,
                    "index": 0,
                    "call": "question-call",
                    "input": {"text": "Continue?"},
                    "expires_at": null,
                }),
            ),
            // A stop or a failure expires the pending Question in the same
            // batch, before the Run's end.
            (
                EventKind::QuestionExpired,
                serde_json::json!({"question": question, "run": run}),
            ),
            (
                EventKind::RunFinished,
                serde_json::json!({"run": run, "status": status}),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            state
                .apply(&acted_event(
                    kind,
                    bot,
                    owner,
                    data,
                    i64::try_from(seq + offset).unwrap(),
                ))
                .unwrap();
        }
        assert_eq!(
            state.question(question).map(|question| question.closed),
            Some(closed),
            "the Question of a Run that ended {status}"
        );
        assert!(state.question(question).unwrap().expired);
    }
}

#[test]
fn a_cold_run_read_resolves_the_class_of_a_legacy_failure_sentence() {
    use crate::state::runs::{legacy_error_code, recorded_error_code};

    assert_eq!(
        recorded_error_code(Some("truncated"), Some("any other text")),
        Some("truncated".to_owned()),
        "the class the end carries wins over its text"
    );
    assert_eq!(
        recorded_error_code(
            None,
            Some("I could not answer: the Provider filtered the reply")
        ),
        Some("filtered".to_owned())
    );
    assert_eq!(
        recorded_error_code(None, Some("I could not finish the run: x")),
        None
    );
    assert_eq!(recorded_error_code(None, None), None);
    assert_eq!(legacy_error_code("I could not answer: "), None);
}

#[test]
fn legacy_failure_sentences_name_their_class_and_other_text_names_none() {
    use crate::state::runs::legacy_error_code;
    use neha::billing::QuotaRefusal;
    use neha::model::RunFailureCode;
    use neha::time::Timestamp;

    let resets_at = Timestamp::from_microseconds(1_767_225_600_000_000).unwrap();
    let mut sentences: Vec<(String, &str)> = [
        (
            "I could not answer: the Provider cut the reply at its output limit",
            "truncated",
        ),
        (
            "I could not answer: the Provider filtered the reply",
            "filtered",
        ),
        (
            "I could not answer: the Provider closed the stream before the reply was complete",
            "stream_ended",
        ),
        ("The Model returned an empty reply.", "empty_reply"),
        (
            "I could not answer: the Model returned an empty reply",
            "empty_reply",
        ),
        (
            "I could not answer: the request is larger than the Model's context",
            "context_too_long",
        ),
        (
            "I could not answer: the Provider rate-limited the call (HTTP 429): Too many requests",
            "rate_limited",
        ),
        (
            "I could not answer: the Provider rejected the credential (HTTP 401): Unauthorized",
            "auth_failed",
        ),
        (
            "I could not answer: the Provider rejected the request (HTTP 400): Bad request",
            "request_rejected",
        ),
        (
            "I could not answer: the Provider failed (HTTP 500): Internal Server Error",
            "provider_unavailable",
        ),
        (
            "I could not answer: the Provider could not be reached (connection_refused): dns error",
            "provider_unavailable",
        ),
        (
            "I could not answer: the Provider reported an error: overloaded",
            "provider_unavailable",
        ),
        (
            "I could not answer: the Provider's reply did not fit the protocol",
            "provider_unavailable",
        ),
        (
            "I could not answer: the Deployment's hosted Model service is temporarily unavailable; \
             ask your Deployment Operator to check upstream status",
            "provider_unavailable",
        ),
        (
            "I stopped this run at its next safe point because it reached its Action limit: \
             actions used: 24 (limit: 24).",
            "budget_exceeded",
        ),
        (
            "I could not answer: I stopped this run at its next safe point because it reached its \
             wall-clock limit: 3600s elapsed (limit: 86400s).",
            "budget_exceeded",
        ),
        (
            "I stopped this run at its next safe point because it reached its wall-clock limit: \
             0.500s elapsed (limit: 1.500s).",
            "budget_exceeded",
        ),
        (
            "I stopped this run at its next safe point because it reached its Action limit.",
            "budget_exceeded",
        ),
        (
            "I stopped this run at its next safe point because it reached its wall-clock limit.",
            "budget_exceeded",
        ),
    ]
    .into_iter()
    .map(|(sentence, code)| (sentence.to_owned(), code))
    .collect();
    // The Deployment's safe refusal is a library constant; read it there.
    sentences.push((
        format!(
            "I could not answer: {}",
            neha::billing::DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE
        ),
        "provider_unavailable",
    ));
    // The quota gate writes its own sentences: read them from it.
    for refusal in [
        QuotaRefusal::MemberLimitExceeded {
            spent_micro_usd: 12_500_000,
            limit_micro_usd: 20_000_000,
            resets_at,
            for_owner: true,
        },
        QuotaRefusal::MemberLimitExceeded {
            spent_micro_usd: 12_500_000,
            limit_micro_usd: 20_000_000,
            resets_at,
            for_owner: false,
        },
        QuotaRefusal::UnpricedModelBlocked {
            model_name: "glm-5.4".to_owned(),
        },
        QuotaRefusal::AccountCreditExhausted {
            granted_micro_usd: 10_000_000,
            spent_micro_usd: 10_000_000,
            for_owner: true,
        },
        QuotaRefusal::AccountCreditExhausted {
            granted_micro_usd: 10_000_000,
            spent_micro_usd: 10_000_000,
            for_owner: false,
        },
        QuotaRefusal::AccountCreditSuspended { for_owner: true },
        QuotaRefusal::AccountCreditSuspended { for_owner: false },
        QuotaRefusal::DeploymentPaused,
        QuotaRefusal::StoreUnavailable,
    ] {
        sentences.push((
            format!("I could not answer: {}", refusal.message()),
            "quota_exceeded",
        ));
    }
    // `LowBudgetSkipped` is the one quota refusal that never becomes a Run
    // sentence: an optional assist call turns it into silence, so no User reads
    // it and it names no failure class. This keeps the internal signal out of
    // the User-visible vocabulary when a variant is added.
    assert_eq!(
        legacy_error_code(&format!(
            "I could not answer: {}",
            QuotaRefusal::LowBudgetSkipped.message()
        )),
        None,
        "the internal low-budget skip must never read as a User-visible failure"
    );
    let classes: Vec<&str> = [
        RunFailureCode::Truncated,
        RunFailureCode::Filtered,
        RunFailureCode::StreamEnded,
        RunFailureCode::EmptyReply,
        RunFailureCode::ContextTooLong,
        RunFailureCode::RateLimited,
        RunFailureCode::AuthFailed,
        RunFailureCode::ProviderUnavailable,
        RunFailureCode::RequestRejected,
        RunFailureCode::BudgetExceeded,
        RunFailureCode::QuotaExceeded,
        RunFailureCode::Interrupted,
    ]
    .into_iter()
    .map(RunFailureCode::as_str)
    .collect();
    for (sentence, code) in &sentences {
        assert!(
            classes.contains(code),
            "{code} is not a class a client knows: {sentence}"
        );
        assert_eq!(legacy_error_code(sentence), Some(*code), "{sentence}");
    }
    // A reply that quotes a failure phrase, or a failure outside the
    // vocabulary, is none of these sentences and names nothing.
    for text in [
        "The Model returned an empty reply. Let me try a shorter answer.",
        "The Provider rate-limited the call (HTTP 429), so I retried later.",
        "I could not answer: the request is larger than the Model's context, so I shortened it.",
        "I could not finish the run: I could not answer: the Provider filtered the reply",
        "I could not answer: ",
        "I could not answer: the Provider could not be reached (carrier pigeon): lost",
        "I could not answer: the Provider could not be reached (timeout):x",
        "I could not answer: the Provider could not be reached timeout: x",
        "I could not answer: the Deployment's hosted Model service is temporarily unavailable",
        "I could not answer: the Provider rejected the credential (HTTP 401)",
        "I could not answer: the Provider reported an error: ",
        "I could not answer: the Provider rejected the credential (HTTP 401): ",
        "I stopped this run at its next safe point because it reached its Action limit: \
         actions used: 24 (limit: 24)",
        "I stopped this run at its next safe point because it reached its Action limit: \
         actions used: 024 (limit: 24).",
        "I could not answer: your monthly Space Model spending limit is reached ($12.50 / $20.00, \
         resets 2026-01-01); ask a Space Admin to adjust your limit or switch a private Bot to a \
         Personal Model!",
        "I could not answer: the monthly Space Model spending limit was reached (resets 2026-01-01); \
         ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model",
        "I could not answer: the Provider could not be reached (timeout): ",
        "I could not answer: cannot verify Space spending quota right now; please try again later",
        "I could not answer: this Space enforces monthly spending limits, and Model \"\" has no \
         configured price; ask a Space Admin to set its price or mark it Free ($0) in Settings -> Models",
        "",
    ] {
        assert_eq!(legacy_error_code(text), None, "{text}");
    }
}

#[test]
fn legacy_interrupted_sentences_name_interrupted_and_other_text_names_none() {
    use crate::state::runs::{legacy_error_code, recorded_error_code};

    for sentence in [
        "I could not continue after the interruption: step 35's shell action never returned and cannot be verified.",
        "I could not continue after the interruption: another action's result is unknown.",
        "the Space stopped before the run finished: step 35's shell action never returned and cannot be verified",
        "I stopped while an action was running. Its result is unknown: its recorded arguments cannot be read: bad json. I did not run it again.",
    ] {
        assert_eq!(
            legacy_error_code(sentence),
            Some("interrupted"),
            "{sentence}"
        );
        assert_eq!(
            recorded_error_code(None, Some(sentence)),
            Some("interrupted".to_owned()),
            "{sentence}"
        );
    }

    for text in [
        "I could not continue after the interruption: ",
        "I could not continue after the interruption:    ",
        "the Space stopped before the run finished: ",
        "the Space stopped before the run finished:   ",
        "I stopped while an action was running. Its result is unknown:  I did not run it again.",
        "I stopped while an action was running. Its result is unknown: detail.",
        "Earlier I saw: I could not continue after the interruption: something",
        "我刚刚说 I could not continue after the interruption: something",
        "The Space stopped before the run finished: something",
        "",
    ] {
        assert_eq!(legacy_error_code(text), None, "{text}");
    }
}

#[test]
fn an_automation_run_may_end_silently_after_shell_actions_but_not_after_a_steer() {
    let (mut state, owner, bot, chat) = bot_state(1);
    let run = Id::new();
    let view = || {
        let mut view: crate::state::RunView = serde_json::from_value(serde_json::json!({
            "id": run,
            "chat": chat,
            "bot": bot,
            "acting": owner,
            "command": Id::new(),
            "message": Id::new(),
            "seq": "1",
            "status": RunStatus::Running,
            "reply": null,
            "usage": null,
            "error": null,
            "approval": null,
            "vault_request": null,
            "question": null,
            "cwd": null,
            "cwd_writable": false,
            "once_grant": null,
            "steps": [],
            "actions": [],
            "plan": [],
        }))
        .unwrap();
        view.allow_silent = true;
        view
    };
    let action: crate::state::ActionView = serde_json::from_value(serde_json::json!({
        "id": Id::new(),
        "step": 1,
        "tool": "shell",
        "arguments": {"command": "true"},
        "status": "succeeded",
        "output": "ok",
        "truncated": false,
        "omitted_bytes": 0,
    }))
    .unwrap();
    for (origin, expected) in [
        (neha::record::RunOrigin::Automation, true),
        (neha::record::RunOrigin::ProcessEvent, true),
        (neha::record::RunOrigin::User, false),
    ] {
        let mut run_view = view();
        run_view.origin = origin;
        run_view.actions.push(action.clone());
        state.runs.insert(run, run_view);
        assert!(
            state.run_has_visible_side_effect(run),
            "the shell action is a visible side effect"
        );
        assert_eq!(
            state.run_may_end_silently(run),
            expected,
            "Automation and ProcessEvent checks ignore the tool side effect"
        );
    }
    // An explicit steer still makes an Automation or ProcessEvent check audible.
    for origin in [
        neha::record::RunOrigin::Automation,
        neha::record::RunOrigin::ProcessEvent,
    ] {
        let mut run_view = view();
        run_view.origin = origin;
        run_view.actions.push(action.clone());
        state.runs.insert(run, run_view);
        state.addressed_by_steer_runs.insert(run);
        assert!(!state.run_may_end_silently(run));
        state.addressed_by_steer_runs.remove(&run);
    }
}

#[test]
fn queued_runs_capture_watched_and_schedule_origins_and_pre_taint() {
    use neha::record::{AutomationTrigger, RunOrigin};

    let (mut state, owner, bot, chat) = bot_state(1);
    let message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": message,
                "chat": chat,
                "text": "look at this",
                "run": Id::new(),
            }),
            10,
        ))
        .unwrap();
    let parent = Id::new();
    let mut data = run_data(chat, bot, parent);
    data["message"] = serde_json::json!(message);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            data,
            11,
        ))
        .unwrap();
    assert!(state.hot.runs[&parent].origin_attended);
    assert!(state.hot.attended_runs.contains(&parent));

    let child = Id::new();
    let mut child_data = run_data(chat, bot, child);
    child_data["origin"] = serde_json::json!("subagent");
    child_data["subagent"] = serde_json::json!(Id::new());
    child_data["subagent_parent"] = serde_json::json!(parent);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            child_data,
            12,
        ))
        .unwrap();
    assert!(state.hot.runs[&child].origin_attended);

    // A Schedule owner's Automation is captured at enqueue and inherited
    // through the Subagent chain.
    let work = Id::new();
    state.hot.automation.insert(
        work,
        crate::state::AutomationView {
            work,
            bot,
            conversation: chat,
            creator: owner,
            name: "Daily".to_owned(),
            trigger: AutomationTrigger::Schedule(neha::record::AutomationSchedule {
                at: None,
                every_seconds: Some(300),
                daily: None,
                weekly: None,
                monthly: None,
                workdays: None,
            }),
            prompt: "check".to_owned(),
            prompt_author: Some(owner),
            time_zone: "UTC".to_owned(),
            paused: false,
            done: false,
            next_due: None,
            failures: 0,
            seq: Seq::from_i64(13).unwrap(),
            trigger_generation: 0,
            last_failed_run: None,
            fingerprint: None,
            can_manage: None,
            workday_calendar_known: None,
            webhook_secret_configured: false,
            webhook_queued_count: 0,
        },
    );
    let schedule_run = Id::new();
    let mut schedule_data = run_data(chat, bot, schedule_run);
    schedule_data["origin"] = serde_json::json!("automation");
    schedule_data["automation"] = serde_json::json!(work);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            schedule_data,
            13,
        ))
        .unwrap();
    assert_eq!(state.hot.runs[&schedule_run].origin_automation, Some(work));
    assert!(!state.hot.runs[&schedule_run].origin_attended);

    let schedule_child = Id::new();
    let mut schedule_child_data = run_data(chat, bot, schedule_child);
    schedule_child_data["origin"] = serde_json::json!("subagent");
    schedule_child_data["subagent"] = serde_json::json!(Id::new());
    schedule_child_data["subagent_parent"] = serde_json::json!(schedule_run);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            schedule_child_data,
            14,
        ))
        .unwrap();
    assert_eq!(
        state.hot.runs[&schedule_child].origin_automation,
        Some(work)
    );

    // An ordinary delivery carrying a Schedule lineage stays unattended even
    // if its anchor message is User-authored.
    let user_message = Id::new();
    state
        .apply(&event(
            EventKind::MessageAdded,
            Author::User(owner),
            serde_json::json!({
                "message": user_message,
                "chat": chat,
                "text": "hello",
            }),
            15,
        ))
        .unwrap();
    let schedule_delivery = Id::new();
    let mut delivery_data = run_data(chat, bot, schedule_delivery);
    delivery_data["message"] = serde_json::json!(user_message);
    delivery_data["origin"] = serde_json::json!("subagent_delivery");
    delivery_data["origin_automation"] = serde_json::json!(work);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            delivery_data,
            16,
        ))
        .unwrap();
    assert!(!state.hot.runs[&schedule_delivery].origin_attended);
    assert_eq!(
        state.hot.runs[&schedule_delivery].origin_automation,
        Some(work)
    );

    // A Watcher Automation ID passed in origin_automation is rejected
    // from scheduled trust while keeping the delivery unattended.
    let watcher_work = Id::new();
    state.hot.automation.insert(
        watcher_work,
        crate::state::AutomationView {
            work: watcher_work,
            bot,
            conversation: chat,
            creator: owner,
            name: "Watch".to_owned(),
            trigger: AutomationTrigger::Watch(neha::record::AutomationWatch {
                command: "true".to_owned(),
                every_seconds: 300,
            }),
            prompt: "report changes".to_owned(),
            prompt_author: Some(owner),
            time_zone: "UTC".to_owned(),
            paused: false,
            done: false,
            next_due: None,
            failures: 0,
            seq: Seq::from_i64(17).unwrap(),
            trigger_generation: 0,
            last_failed_run: None,
            fingerprint: None,
            can_manage: None,
            workday_calendar_known: None,
            webhook_secret_configured: false,
            webhook_queued_count: 0,
        },
    );
    let watcher_child = Id::new();
    let mut watcher_child_data = run_data(chat, bot, watcher_child);
    watcher_child_data["origin"] = serde_json::json!("subagent");
    watcher_child_data["subagent"] = serde_json::json!(Id::new());
    watcher_child_data["origin_automation"] = serde_json::json!(watcher_work);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            watcher_child_data,
            17,
        ))
        .unwrap();
    assert_eq!(state.hot.runs[&watcher_child].origin_automation, None);
    assert!(!state.hot.runs[&watcher_child].origin_attended);

    // A Board Task created in a tainted Run starts its claiming Run external
    // and tainted from enqueue on.
    let tainted_run = Id::new();
    let mut tainted_data = run_data(chat, bot, tainted_run);
    tainted_data["origin"] = serde_json::json!("board_task");
    tainted_data["external_taint"] = serde_json::json!(true);
    state
        .apply(&acted_event(
            EventKind::RunQueued,
            Author::Bot(bot),
            owner,
            tainted_data,
            18,
        ))
        .unwrap();
    let queued = &state.hot.runs[&tainted_run];
    assert_eq!(queued.origin, RunOrigin::BoardTask);
    assert_eq!(queued.tainted, Some(true));
    assert_eq!(queued.external_taint, Some(true));
    assert!(queued.origin_attended);
}
