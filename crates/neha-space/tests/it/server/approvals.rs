//! First-use approvals and lasting rules through the real service.

use super::*;
use neha::record::{ApprovalMode, QuestionDecision};

#[tokio::test(flavor = "multi_thread")]
async fn a_local_run_asks_before_its_first_action() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    let queued = submit(&mut local.socket, local.chat, "run pwd", None).await;
    let run = run_of(&queued);

    let shown = wait_status(&mut local.socket, run, "waiting").await;
    assert!(
        shown["approval"].is_string(),
        "RunShow names the approval a waiting run waits on"
    );
    let approvals = approvals_in(&mut local.socket, Some(local.chat)).await;
    assert_eq!(approvals.len(), 1);
    let approval = &approvals[0];
    assert_eq!(approval["approval"], shown["approval"]);
    assert_eq!(approval["run"], json!(run));
    assert_eq!(approval["bot"], json!(local.bot));
    assert_eq!(approval["acting"], shown["acting"]);
    assert_eq!(approval["tool"], "shell");
    assert_eq!(approval["reason"], "first_use_local");
    assert!(approval["decided"].is_null());
    assert!(approval["rule"].is_null());
    assert!(
        approval["cwd"].is_null(),
        "a run that named no directory has none to show: {approval}"
    );
    assert!(
        approval["summary"].as_str().unwrap().contains("pwd"),
        "the card names the command: {}",
        approval["summary"]
    );

    // A waiting action never reaches the Computer before the answer.
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(150),
            next_host_frame(&mut local.device)
        )
        .await
        .is_err(),
        "an action must not start before the User answers"
    );

    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, false).await;
    assert_eq!(decided["status"], "allowed");
    assert_eq!(decided["run"], json!(run));
    let action = answer_next_action(&mut local.device, "/home/ada/.neha/workspace/scout").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );

    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(finished["approval"], Value::Null);
    assert_eq!(started_actions(&running, run).await.len(), 1);
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );
    assert!(approvals_in(&mut local.socket, None).await.is_empty());

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_runs_the_first_local_action_without_a_card() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let action = answer_next_action(&mut local.device, "/home/ada/.neha/workspace/scout").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "never-ask mode skips a Local first use"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_the_grant_card_outside_the_workspace() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool(
                "write_file",
                json!({"path": "/tmp/outside.txt", "content": "one"}),
            ),
            text("done"),
        ],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "write", None).await);
    wait_status(&mut local.socket, run, "waiting").await;
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(
        approval["reason"], "grant",
        "the write fence stays a card in never-ask mode"
    );
    decide_approval(
        &mut local.socket,
        id_of(&approval["approval"]),
        false,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_an_ambiguous_local_ask_rule() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd; rm -rf /tmp/never"})),
            text("continued"),
        ],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("rm"),
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "clean", None).await);
    wait_status(&mut local.socket, run, "waiting").await;
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(
        approval["ambiguous"], true,
        "the compound form cannot be judged by the prefix and must ask"
    );
    decide_approval(
        &mut local.socket,
        id_of(&approval["approval"]),
        false,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
    assert!(started_actions(&running, run).await.is_empty());

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_an_explicit_ask_rule() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "rm -rf /tmp/never"})),
        text("continued"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        add_rule(
            bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("rm"),
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut socket, chat, "clean", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(
        approval["reason"], "rule",
        "an explicit Ask rule survives never-ask mode"
    );
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(started_actions(&running, run).await.is_empty());

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn standard_mode_keeps_the_first_use_card_for_an_ambiguous_form() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd; rm -rf /tmp/standard"})),
            text("done"),
            tool("shell", json!({"command": "pwd"})),
            text("second done"),
        ],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("rm"),
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "clean", None).await);
    wait_status(&mut local.socket, run, "waiting").await;
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(
        approval["reason"], "first_use_local",
        "standard mode keeps the machine's first-use card even for a form an Ask rule cannot judge"
    );
    assert!(
        approval["lasting_scope"].get("local_computer").is_some(),
        "the owner still gets the all-my-Bots answer: {approval}"
    );
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, true).await;
    let action = answer_next_action(&mut local.device, "/home/ada/.neha/workspace/scout").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd; rm -rf /tmp/standard".to_owned()
        }
    );
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );

    // The lasting owner answer covers the next ordinary Local call.
    let second = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let action = answer_next_action(&mut local.device, "/home/ada/.neha/workspace/scout").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    assert!(
        requested_approvals(&running, second).await.is_empty(),
        "the owner's lasting first use covers the next call"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn allowing_the_first_local_use_keeps_later_runs_unasked() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("first done"),
            text("second done"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "out").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    let second = run_of(&submit(&mut local.socket, local.chat, "hello again", None).await);
    let finished = wait_run(&mut local.socket, second).await;
    assert_eq!(finished["status"], "succeeded");
    assert!(
        started_actions(&running, second).await.is_empty(),
        "a text answer runs no action"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "second done"
    );
    assert!(
        approvals_in(&mut local.socket, None).await.is_empty(),
        "the allowed first use does not ask again"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denial_reaches_a_subscriber_in_record_order() {
    let (_dir, running, invite) = running().await;
    let (socket, token) = admin(&running, &invite).await;
    let mut local = local_bot_with(
        &running,
        socket,
        token.clone(),
        machine_token_n(40),
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("never reached"),
        ],
    )
    .await;
    let mut observer = open_socket(&running, &token).await;
    let _ = snapshot_events(&mut observer).await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval = approval_for_run(&mut local.socket, run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, false, false).await;

    let mut kinds = Vec::new();
    for _ in 0..200 {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            next_frame(&mut observer, None),
        )
        .await
        .expect("the subscriber receives the denial");
        if let ServerFrame::Event { event } = frame
            && event.data["run"] == json!(run)
        {
            kinds.push(event.kind);
            if event.kind == EventKind::RunFinished {
                break;
            }
        }
    }
    let decided = kinds
        .iter()
        .position(|kind| *kind == EventKind::ApprovalDecided);
    let said = decided.and_then(|at| {
        kinds
            .iter()
            .enumerate()
            .skip(at + 1)
            .find(|(_, kind)| **kind == EventKind::MessageAdded)
            .map(|(at, _)| at)
    });
    let finished = kinds
        .iter()
        .position(|kind| *kind == EventKind::RunFinished);
    assert!(
        decided < said && said < finished,
        "a subscriber sees decide, explain, finish in order: {kinds:?}"
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| **kind == EventKind::ApprovalDecided)
            .count(),
        1,
        "the decision is broadcast once: {kinds:?}"
    );
    assert!(
        started_actions(&running, run).await.is_empty(),
        "a denied action never starts"
    );

    observer.close(None).await.unwrap();
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn denying_a_local_action_continues_the_run_and_asks_again() {
    let (_dir, running, invite) = running().await;
    let (mut local, recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("I continued without it."),
            tool("shell", json!({"command": "pwd"})),
            text("I continued again."),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    let decided = decide_approval(&mut local.socket, approval, false, false).await;
    assert_eq!(decided["status"], "denied");
    assert!(
        decided.get("error").is_none() && decided.get("reply").is_none(),
        "a denial settles with the decision alone: {decided}"
    );

    // The Run resumes and the Model reads the denied call's result.
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "I continued without it."
    );
    assert!(
        started_actions(&running, first).await.is_empty(),
        "a denied action never starts"
    );
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(150),
            next_host_frame(&mut local.device)
        )
        .await
        .is_err(),
        "a denied action never reaches the Computer"
    );
    let resumed = recorded.lock().unwrap().last().cloned().unwrap();
    assert!(
        serde_json::to_string(&resumed)
            .unwrap()
            .contains("The user denied this action. Do not retry the exact same action"),
        "the Model reads the denial result: {resumed}"
    );

    // The denied first use was not allowed, so the next run asks again.
    let second = run_of(&submit(&mut local.socket, local.chat, "run pwd again", None).await);
    let again = wait_status(&mut local.socket, second, "waiting").await;
    assert_eq!(again["status"], "waiting");
    assert_eq!(
        approval_for_run(&mut local.socket, second).await["reason"],
        "first_use_local"
    );
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, second).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded",
        "the denied first use never allowed the action"
    );
    assert!(
        started_actions(&running, second).await.is_empty(),
        "the denied first use started no action"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_action_does_not_end_a_run_that_asks_its_own_question() {
    let (_dir, running, invite) = running().await;
    let (mut local, _recorded) = local_bot_recording(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            tool("ask_user", json!({"text": "Continue without it?"})),
            text("Done after the question."),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();
    decide_approval(&mut local.socket, approval, false, false).await;

    // The denial resumes the Run; the Model asks its own Question, and that
    // wait is not mistaken for the denied card the old pump used to fail.
    wait_status(&mut local.socket, run, "waiting").await;
    let requested = run_events(&running, run, EventKind::QuestionRequested).await;
    assert_eq!(requested.len(), 1, "the Run asked its own Question");
    let question: Id = serde_json::from_value(requested[0].data["question"].clone()).unwrap();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::QuestionDecide {
            question,
            decision: QuestionDecision::Answered {
                text: "yes".to_owned(),
                option: None,
            },
        },
    )
    .await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded",
        "the denied action never failed the Run behind the Question"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "Done after the question."
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_ask_rule_still_asks_for_an_ambiguous_command() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "shell",
            json!({"command": "ls; rm -rf /tmp/neha-approval-marker"}),
        ),
        text("continued without it"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        add_rule(
            bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("rm"),
            None,
        ),
    )
    .await;

    // The command misses the Ask rule's prefix, but its form can bypass the
    // rule: a Hosted Bot must ask instead of running it on the early allow.
    let run = run_of(&submit(&mut socket, chat, "clean up", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let approval = approval_for_run(&mut socket, run).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["ambiguous"], true);
    decide_approval(&mut socket, id_of(&approval["approval"]), false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    assert!(
        started_actions(&running, run).await.is_empty(),
        "the ambiguous shell command never ran"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_lets_the_next_run_finish_then_resumes_once() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("second done"),
            text("first done"),
        ],
    )
    .await;

    // The first request asks before its action, so it waits while the run
    // behind it answers: a waiting run does not hold its Bot's queue.
    let waiting = submit(&mut local.socket, local.chat, "run pwd", None).await;
    let waiting = run_of(&waiting);
    let approval = approval_for_run(&mut local.socket, waiting).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    assert_eq!(approval["reason"], "first_use_local");

    let later = submit(&mut local.socket, local.chat, "hello", None).await;
    let later = run_of(&later);
    let finished = wait_run(&mut local.socket, later).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "second done"
    );
    assert_eq!(
        wait_status(&mut local.socket, waiting, "waiting").await["status"],
        "waiting",
        "the first run still waits after the second finished"
    );

    // Answering resumes the first run; its action runs exactly once.
    decide_approval(&mut local.socket, approval_id, true, false).await;
    answer_next_action(&mut local.device, "out").await;
    let finished = wait_run(&mut local.socket, waiting).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "first done"
    );
    assert_eq!(started_actions(&running, waiting).await.len(), 1);
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(150),
            next_host_frame(&mut local.device)
        )
        .await
        .is_err(),
        "a resumed action never runs twice"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_acting_user_answers_once() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval = approval_for_run(&mut local.socket, run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();

    // The machine owner is offered "all my Bots on this Computer"; the card
    // names that scope, and the answer comes after the audience checks below.
    assert_eq!(
        approval["lasting_scope"],
        json!({"local_computer": {"computer": local.computer}})
    );

    // Only the User the Bot acts for answers.
    let context = running.command_context();
    let (stranger_id, _stranger_token) = add_joined_member(&running, "Eve").await;
    let stranger = neha_space::identity::Account {
        id: stranger_id,
        display_name: "Eve".to_owned(),
        is_admin: false,
        role: neha::role::Role::Member,
    };
    let error = neha_space::commands::execute(
        &context,
        &stranger,
        &test_session(),
        Id::new(),
        CommandCall::ApprovalList { chat: None },
    )
    .await
    .unwrap();
    assert_eq!(error.result, json!([]), "a stranger sees no approvals");
    let error = match neha_space::commands::execute(
        &context,
        &stranger,
        &test_session(),
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: true,
            lasting: false,
        },
    )
    .await
    {
        Ok(_) => panic!("only the acting User answers"),
        Err(error) => error,
    };
    assert_eq!(error.test_code(), ErrorCode::Forbidden);
    assert!(error.test_message().contains("acts for"));

    // An unknown approval is not found.
    let unknown = try_command(
        &mut local.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: Id::new(),
            allow: true,
            lasting: false,
        },
    )
    .await;
    assert!(matches!(unknown, Err((ErrorCode::NotFound, _))));

    // The acting User answers, once.
    decide_approval(&mut local.socket, approval_id, true, false).await;
    answer_next_action(&mut local.device, "out").await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
    let twice = try_command(
        &mut local.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
        },
    )
    .await;
    assert!(matches!(twice, Err((ErrorCode::InvalidArgument, _))));

    // A rule belongs to its Bot's owner...
    let rule = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            None,
        ),
    )
    .await;
    let rule_id: Id = serde_json::from_value(rule["rule"].clone()).unwrap();
    let context = command_context(&running);
    let not_owner = neha_space::commands::execute(
        &context,
        &stranger,
        &test_session(),
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            None,
        ),
    )
    .await;
    assert!(matches!(not_owner, Err(error) if error.test_code() == ErrorCode::NotFound));
    // ...and only its maker or that owner removes it.
    let not_maker = neha_space::commands::execute(
        &context,
        &stranger,
        &test_session(),
        Id::new(),
        CommandCall::RuleRemove { rule: rule_id },
    )
    .await;
    assert!(
        matches!(not_maker, Err(error) if error.test_code() == ErrorCode::NotFound),
        "another account's rule is not found, never forbidden"
    );
    // A rule that does not exist answers exactly the same way, so the
    // answer cannot tell whether the Space holds it.
    let unknown_rule = command_context(&running);
    let missing = neha_space::commands::execute(
        &unknown_rule,
        &stranger,
        &test_session(),
        Id::new(),
        CommandCall::RuleRemove { rule: Id::new() },
    )
    .await;
    assert!(
        matches!(missing, Err(error) if error.test_code() == ErrorCode::NotFound),
        "a missing rule is not found"
    );

    // A prefix only fits the tool kind that takes it.
    let wrong_prefix = try_command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            Some("git"),
            None,
        ),
    )
    .await;
    assert!(matches!(wrong_prefix, Err((ErrorCode::InvalidArgument, _))));
    let wrong_kind = try_command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            None,
            Some("logs"),
        ),
    )
    .await;
    assert!(matches!(wrong_kind, Err((ErrorCode::InvalidArgument, _))));
    // A blank prefix is an error, never a silent tool-wide rule.
    let blank_command = try_command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("   "),
            None,
        ),
    )
    .await;
    assert!(matches!(
        blank_command,
        Err((ErrorCode::InvalidArgument, message))
            if message == "a command prefix needs a command"
    ));
    let blank_path = try_command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            Some("  "),
        ),
    )
    .await;
    assert!(matches!(
        blank_path,
        Err((ErrorCode::InvalidArgument, message))
            if message == "a path prefix needs a path"
    ));

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_cannot_answer_one_approval_twice() {
    let (_dir, running, invite) = running().await;
    let (socket, token) = admin(&running, &invite).await;
    let mut local = local_bot_with(
        &running,
        socket,
        token.clone(),
        machine_token_n(40),
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    let mut other = open_socket(&running, &token).await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();

    let decide = CommandCall::ApprovalDecide {
        approval,
        allow: true,
        lasting: false,
    };
    let (first, second) = tokio::join!(
        try_command(&mut local.socket, Id::new(), decide.clone()),
        try_command(&mut other, Id::new(), decide),
    );
    let results = [first, second];
    assert_eq!(
        results.iter().filter(|result| result.is_ok()).count(),
        1,
        "exactly one answer is accepted: {results:?}"
    );
    assert!(
        results
            .iter()
            .any(|result| matches!(result, Err((ErrorCode::InvalidArgument, _)))),
        "the other answer is refused: {results:?}"
    );

    let decided = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .into_iter()
        .filter(|event| {
            event.kind == EventKind::ApprovalDecided && event.data["approval"] == json!(approval)
        })
        .count();
    assert_eq!(decided, 1, "the record holds one decision");

    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
    assert_eq!(started_actions(&running, run).await.len(), 1);

    other.close(None).await.unwrap();
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_specific_allow_rule_beats_a_wide_ask_rule() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf 1"})),
            text("first"),
            tool("shell", json!({"command": "printf 2"})),
            text("second"),
            tool("shell", json!({"command": "printf 3"})),
            text("third"),
            tool("shell", json!({"command": "rm -rf build"})),
            text("denied and done"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // A wide ask rule asks for every shell command...
    let ask = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            None,
            None,
        ),
    )
    .await;
    let ask_id: Id = serde_json::from_value(ask["rule"].clone()).unwrap();

    // ...until the User always allows one command.
    let second = run_of(&submit(&mut local.socket, local.chat, "printf again", None).await);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["rule"], json!(ask_id));
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    assert_eq!(decided["status"], "allowed");
    assert!(decided["rule"].is_string());
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );

    // The derived allow rule is narrower, so it wins over the wide ask:
    // the same command runs without asking...
    let third = run_of(&submit(&mut local.socket, local.chat, "printf once more", None).await);
    assert!(
        waits_without_approval(&mut local.socket, local.chat).await,
        "a matching allow rule does not ask again"
    );
    answer_next_action(&mut local.device, "o").await;
    let finished = wait_run(&mut local.socket, third).await;
    assert_eq!(finished["status"], "succeeded");

    // ...while other shell commands still ask.
    let fourth = run_of(&submit(&mut local.socket, local.chat, "rm build", None).await);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let approval = approval_for_run(&mut local.socket, fourth).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["rule"], json!(ask_id), "the wide ask rule stays");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, fourth).await["status"],
        "succeeded",
        "a denial rejects the action and the Run continues"
    );
    assert!(
        started_actions(&running, fourth).await.is_empty(),
        "a denied action never starts"
    );

    let rules = approvals_of(&mut local.socket, local.bot).await;
    assert_eq!(rules.len(), 2, "the wide ask and the derived allow rule");
    assert!(
        rules.iter().any(|rule| rule["rule"] == json!(ask_id)),
        "a wider ask rule stays for the commands it still covers"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_always_allowed_ask_rule_is_removed_with_its_decision() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf 1"})),
            text("first"),
            tool("shell", json!({"command": "printf 2"})),
            text("second"),
            tool("shell", json!({"command": "printf 3"})),
            text("third"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    let ask = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("printf"),
            None,
        ),
    )
    .await;
    let ask_id: Id = serde_json::from_value(ask["rule"].clone()).unwrap();

    // Always allow answers the ask with a rule as specific as it is, so
    // the decision and the rule change land in one command.
    let second = run_of(&submit(&mut local.socket, local.chat, "printf again", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "rule");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let command_id = Id::new();
    let (_, decided) = try_command(
        &mut local.socket,
        command_id,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: true,
            lasting: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(decided["status"], "allowed");
    let rule: Id = serde_json::from_value(decided["rule"].clone()).unwrap();
    assert_eq!(decided["overridden"], json!(ask_id));

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let decided_in = events
        .iter()
        .find(|event| {
            event.kind == EventKind::ApprovalDecided && event.data["approval"] == json!(approval_id)
        })
        .unwrap();
    let added_in = events
        .iter()
        .find(|event| event.kind == EventKind::RuleAdded && event.data["rule"] == json!(rule))
        .unwrap();
    let removed_in = events
        .iter()
        .find(|event| event.kind == EventKind::RuleRemoved && event.data["rule"] == json!(ask_id))
        .unwrap();
    assert_eq!(
        (decided_in.command, added_in.command, removed_in.command),
        (Some(command_id), Some(command_id), Some(command_id)),
        "the decision, the rule, and the removed ask share one command"
    );
    assert_eq!(
        decided_in.data["rule"],
        json!(rule),
        "a lasting decision names the rule it derives"
    );

    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );

    // The ask rule is gone and its allow replaces it.
    let rules = approvals_of(&mut local.socket, local.bot).await;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["rule"], json!(rule));
    assert_eq!(rules[0]["effect"], "allow");

    let third = run_of(&submit(&mut local.socket, local.chat, "printf once more", None).await);
    answer_next_action(&mut local.device, "o").await;
    let finished = wait_run(&mut local.socket, third).await;
    assert_eq!(finished["status"], "succeeded");
    assert!(approvals_in(&mut local.socket, None).await.is_empty());

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_only_asks_for_its_own_tool_and_path() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("write_file", json!({"path": "/tmp/a", "content": "x"})),
            text("first"),
            tool("write_file", json!({"path": "/tmp/b", "content": "x"})),
            text("second"),
            tool("write_file", json!({"path": "/etc/passwd", "content": "x"})),
            text("denied and done"),
        ],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            picture: None,
            bot: local.bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: Some(vec!["/tmp".to_owned(), "/etc".to_owned()]),
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,

            model: None,
            thinking: None,
            response_mode: None,
            manage_bots: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "write", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // A path rule only asks under its prefix.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "write_file",
            None,
            Some("/etc"),
        ),
    )
    .await;

    let second = run_of(&submit(&mut local.socket, local.chat, "write tmp", None).await);
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    assert!(approvals_in(&mut local.socket, None).await.is_empty());

    let third = run_of(&submit(&mut local.socket, local.chat, "write etc", None).await);
    let approval = approval_for_run(&mut local.socket, third).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["tool"], "write_file");

    // A rule on another tool does not ask for this one.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            None,
        ),
    )
    .await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
        "succeeded",
        "a denial rejects the action and the Run continues"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "denied and done"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ask_rule_wins_a_specificity_tie_with_an_allow_rule() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf 1"})),
            text("first"),
            tool("shell", json!({"command": "printf 2"})),
            text("denied and done"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // Same tool and same prefix: the cautious reading wins.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Allow,
            "shell",
            Some("printf"),
            None,
        ),
    )
    .await;
    let ask = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("printf"),
            None,
        ),
    )
    .await;
    let ask_id: Id = serde_json::from_value(ask["rule"].clone()).unwrap();

    let second = run_of(&submit(&mut local.socket, local.chat, "printf again", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["rule"], json!(ask_id));
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded",
        "a denial rejects the action and the Run continues"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "denied and done"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restored_run_without_a_directory_marker_keeps_its_directory_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let home = test_home(dir.path());
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = String::new();
    let mut socket = admin_socket(&first, &invite).await;
    command(
        &mut socket,
        Id::new(),
        provider_add("http://127.0.0.1:1/v1".to_owned()),
    )
    .await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let owner: Id = serde_json::from_value(created["bot"]["owner"].clone()).unwrap();
    socket.close(None).await.unwrap();

    // Two records written before the marker existed: a queued run and a
    // started run that named a working directory, each with no writer
    // flag and no access snapshot.
    let queued_message = Id::new();
    let queued = Id::new();
    let queued_command = Id::new();
    let started_message = Id::new();
    let started = Id::new();
    let started_command = Id::new();
    let legacy = |message: Id, run: Id, command: Id, started: bool| {
        let mut events = vec![
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner),
                json!({
                    "message": message,
                    "chat": chat,
                    "text": "work in the logs folder",
                    "run": run,
                }),
            ),
            EventDraft::new(
                EventKind::RunQueued,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "chat": chat,
                    "bot": bot,
                    "message": message,
                    "command": command,
                }),
            )
            .acting(owner),
            EventDraft::new(
                EventKind::RunContext,
                Author::Bot(bot),
                json!({"run": run, "working_dir": "/var/tmp/legacy-logs "}),
            )
            .acting(owner),
        ];
        if started {
            events.push(
                EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "message": message,
                        "command": command,
                    }),
                )
                .acting(owner),
            );
        }
        events
    };
    first
        .test_fields()
        .store
        .append(AppendRequest {
            command: queued_command,
            fingerprint: format!("legacy:{queued_command}"),
            events: legacy(queued_message, queued, queued_command, false),
            result: None,
            confirmations: Vec::new(),
            continuation: None,
            reasoning: None,
            run_metadata: None,
            vault_writes: Vec::new(),
            secret_writes: Vec::new(),
            quota_policy_write: None,
            at: None,
        })
        .await
        .unwrap();
    first
        .test_fields()
        .store
        .append(AppendRequest {
            command: started_command,
            fingerprint: format!("legacy:{started_command}"),
            events: legacy(started_message, started, started_command, true),
            result: None,
            confirmations: Vec::new(),
            continuation: None,
            reasoning: None,
            run_metadata: None,
            vault_writes: Vec::new(),
            secret_writes: Vec::new(),
            quota_policy_write: None,
            at: None,
        })
        .await
        .unwrap();
    first.shutdown().await;

    // The restore refuses to widen the old directory into a write root:
    // each run fails and the Bot asks the User to send the message again.
    let restarted = crate::start(home, 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    for run in [queued, started] {
        let shown = wait_run(&mut socket, run).await;
        assert_eq!(shown["status"], "failed", "{shown}");
        let error = shown["error"].as_str().unwrap_or_default();
        assert!(
            error.contains("send the message again"),
            "the failure asks for a new message: {shown}"
        );
    }
    let messages = command(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead { chat, from: None },
    )
    .await;
    assert!(
        messages
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["text"]
                .as_str()
                .is_some_and(|text| text.contains("send the message again"))),
        "the Chat shows the request to send the message again: {messages}"
    );
    // No run started with the old directory as a write root.
    let bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let scout = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == json!(bot))
        .expect("Scout is listed");
    assert_eq!(scout["grants"], json!([]));

    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_a_waiting_run_and_resumes_it_after_an_allow() {
    let dir = tempfile::tempdir().unwrap();
    let root = test_home(dir.path());
    let first = crate::start(root.clone(), 0).await.unwrap();
    let invite = String::new();
    let mut local = local_bot(
        &first,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("after restart"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    first.shutdown().await;
    assert!(
        !record(root.root())
            .await
            .iter()
            .any(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run)),
        "a waiting run does not end when the Space stops"
    );

    let second = crate::start(root.clone(), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    assert_eq!(
        wait_status(&mut socket, run, "waiting").await["status"],
        "waiting",
        "an undecided approval keeps its run waiting after a restart"
    );
    let approvals = approvals_in(&mut socket, Some(local.chat)).await;
    assert_eq!(approvals.len(), 1);
    assert_eq!(approvals[0]["approval"], json!(approval));

    let mut device = connect_computer(&second, &local.machine, local.computer).await;
    wait_online(&mut socket, local.computer).await;
    let decided = decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(decided["status"], "allowed");
    answer_next_action(&mut device, "o").await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, local.chat).await["text"],
        "after restart"
    );
    assert_eq!(
        started_actions(&second, run).await.len(),
        1,
        "the action resumed once, not again"
    );

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    second.shutdown().await;
    local.provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_an_allowed_first_use_and_a_rule() {
    let dir = tempfile::tempdir().unwrap();
    let root = test_home(dir.path());
    let first = crate::start(root.clone(), 0).await.unwrap();
    let invite = String::new();
    let mut local = local_bot(
        &first,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("first"),
            tool("shell", json!({"command": "pwd"})),
            text("second"),
        ],
    )
    .await;
    let first_run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first_run).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first_run).await["status"],
        "succeeded"
    );
    let rule = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            None,
        ),
    )
    .await;
    let rule_id: Id = serde_json::from_value(rule["rule"].clone()).unwrap();

    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    first.shutdown().await;

    let second = crate::start(root.clone(), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    let rules = approvals_of(&mut socket, local.bot).await;
    assert_eq!(rules.len(), 1, "a lasting rule replays");
    assert_eq!(rules[0]["rule"], json!(rule_id));

    let mut device = connect_computer(&second, &local.machine, local.computer).await;
    wait_online(&mut socket, local.computer).await;
    let second_run = run_of(&submit(&mut socket, local.chat, "run pwd again", None).await);
    assert!(
        waits_without_approval(&mut socket, local.chat).await,
        "the allowed first use replays, so the same Bot and User do not ask again"
    );
    answer_next_action(&mut device, "o").await;
    let finished = wait_run(&mut socket, second_run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, local.chat).await["text"],
        "second"
    );

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    second.shutdown().await;
    local.provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allowed_run_waits_for_its_offline_computer() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();

    // The answer is recorded while the Local Computer is away. The granted
    // Computer action cannot resume on a machine that cannot receive it, so
    // nothing starts there until it returns.
    local.device.close(None).await.unwrap();
    wait_offline(&mut local.socket, local.computer).await;
    decide_approval(&mut local.socket, approval, true, false).await;
    let shown = wait_status(&mut local.socket, run, "running").await;
    assert_eq!(shown["status"], "running");
    assert!(shown["error"].is_null());
    assert!(
        started_actions(&running, run).await.is_empty(),
        "the granted action does not reach the Computer that left"
    );

    // The Computer comes back and the run continues where it waited.
    let mut device = connect_computer(&running, &local.machine, local.computer).await;
    wait_online(&mut local.socket, local.computer).await;
    answer_next_action(&mut device, "o").await;
    let finished = wait_run(&mut local.socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(started_actions(&running, run).await.len(), 1);
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );

    device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_continues_a_denied_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = test_home(dir.path());
    let first = crate::start(root.clone(), 0).await.unwrap();
    let invite = String::new();
    let mut local = local_bot(
        &first,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("I continued after the restart."),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();
    // The Provider outlives the Space so the resumed Run can read its answer.
    let provider_task = local.provider_task;
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    first.shutdown().await;

    let second = crate::start(root.clone(), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    // The resumed Run needs its Computer online even though the denied action
    // starts nothing: the pump only continues a Run whose Computer is there.
    let mut device = connect_computer(&second, &local.machine, local.computer).await;
    wait_online(&mut socket, local.computer).await;
    assert_eq!(
        wait_status(&mut socket, run, "waiting").await["status"],
        "waiting"
    );
    let decided = decide_approval(&mut socket, approval, false, false).await;
    assert_eq!(decided["status"], "denied");
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert!(finished["error"].is_null());
    assert_eq!(
        last_message(&mut socket, local.chat).await["text"],
        "I continued after the restart."
    );
    assert_eq!(
        requested_approvals(&second, run).await.len(),
        1,
        "the restart never asks a second card for the denied call"
    );

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_does_not_dispatch_the_action_a_completed_step_skipped() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = scripted_provider_recording(vec![text("done")]).await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;
    let owner = {
        let state = running.test_fields().state.read().unwrap();
        *state.users.keys().next().expect("the Space has an Admin")
    };
    let root = running.server_home();

    // The record a previous process left: the User allowed the shell card
    // while holding the screen, the run yielded, the wait recorded the
    // approved call as skipped, the release resumed it, and the step completed
    // with the skip in its own record. No action ever started.
    let run = Id::new();
    let starting_command = Id::new();
    let message = Id::new();
    let approval = Id::new();
    let approved = Id::new();
    let bot_author = Author::Bot(bot);
    let skip_text = "The screen was handed to the User before this action ran, so it did not run. \
                     Take a fresh screenshot before you decide again.";
    running
        .test_fields()
        .store
        .append(AppendRequest::new(
            starting_command,
            "seed-consumed-approval",
            vec![
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner),
                    json!({"message": message, "chat": chat, "text": "run it", "run": run}),
                ),
                EventDraft::new(
                    EventKind::RunStarted,
                    bot_author,
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": starting_command,
                        "message": message,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunReply,
                    bot_author,
                    json!({
                        "run": run,
                        "step": 1,
                        "content": null,
                        "calls": [{
                            "call": "call-1",
                            "tool": "shell",
                            "arguments": {"command": "echo dispatched > dispatched.txt"},
                            "refused": null,
                        }],
                        "usage": null,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    bot_author,
                    json!({
                        "approval": approval,
                        "run": run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": owner,
                        "action": approved,
                        "index": 0,
                        "step": 1,
                        "call": "call-1",
                        "tool": "shell",
                        "arguments": {"command": "echo dispatched > dispatched.txt"},
                        "summary": "shell: echo dispatched",
                        "reason": "rule",
                        "rule": null,
                        "lasting_scope": null,
                        "undoable": "no",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::ApprovalDecided,
                    Author::User(owner),
                    json!({
                        "approval": approval,
                        "run": run,
                        "allow": true,
                        "lasting": false,
                        "user": owner,
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunWaiting,
                    bot_author,
                    json!({
                        "run": run,
                        "reason": "control",
                        "skipped": [{"call": "call-1", "text": skip_text, "index": 0}],
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunResumed,
                    bot_author,
                    json!({
                        "run": run,
                        "reason": "control",
                        "instruction": "The User is done with the screen; take a fresh screenshot.",
                    }),
                )
                .acting(owner),
                EventDraft::new(
                    EventKind::RunStep,
                    bot_author,
                    json!({
                        "run": run,
                        "step": 1,
                        "usage": null,
                        "tool_calls": 1,
                        "skipped": [{"call": "call-1", "text": skip_text, "index": 0}],
                    }),
                )
                .acting(owner),
            ],
        ))
        .await
        .unwrap();

    socket.close(None).await.unwrap();
    running.shutdown().await;

    // The restart reads the completed step: the approved action is consumed,
    // so the run continues at step 2 instead of running the old command.
    let restarted = start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(last_message(&mut socket, chat).await["text"], "done");
    let started = started_actions(&restarted, run).await;
    assert!(
        started.is_empty(),
        "the approved shell command never starts: {:?}",
        started
            .iter()
            .map(|event| event.data["tool"].clone())
            .collect::<Vec<_>>()
    );
    let steps = run_events(&restarted, run, EventKind::RunStep).await;
    assert_eq!(
        steps
            .iter()
            .filter(|event| event.data["step"] == json!(1))
            .count(),
        1,
        "the completed step is not recorded a second time: {steps:?}"
    );
    assert_eq!(steps[0].data["step"], json!(1));
    let skipped = steps[0].data["skipped"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        skipped.len(),
        1,
        "the approved call stayed skipped: {steps:?}"
    );
    assert!(
        skipped[0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("did not run")),
        "{steps:?}"
    );
    {
        // The restarted run read the skip the completed step recorded.
        let requests = recorded.lock().unwrap();
        let tool_texts: Vec<&str> = requests
            .last()
            .and_then(|request| request["messages"].as_array())
            .into_iter()
            .flatten()
            .filter(|message| message["role"] == json!("tool"))
            .filter_map(|message| message["content"].as_str())
            .collect();
        assert!(
            tool_texts.iter().any(|text| text.contains("did not run")),
            "the Model reads the approved call as not run: {tool_texts:?}"
        );
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_always_allow_covers_the_ask_rule_it_answered() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "git status"})),
            text("first"),
            tool("shell", json!({"command": "git status"})),
            text("second"),
            tool("shell", json!({"command": "git status"})),
            text("third"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // The ask is narrower than the derived allow, so answering it always
    // removes it: `git` covers `git status`.
    let ask = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("git status"),
            None,
        ),
    )
    .await;
    let ask_id: Id = serde_json::from_value(ask["rule"].clone()).unwrap();

    let second = run_of(&submit(&mut local.socket, local.chat, "git status", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["rule"], json!(ask_id));
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    assert_eq!(decided["status"], "allowed");
    assert_eq!(decided["overridden"], json!(ask_id));
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );

    let rules = approvals_of(&mut local.socket, local.bot).await;
    assert_eq!(rules.len(), 1, "the answered ask rule is gone");
    assert_eq!(rules[0]["effect"], "allow");
    assert_eq!(rules[0]["command_prefix"], "git");

    let third = run_of(&submit(&mut local.socket, local.chat, "git status", None).await);
    assert!(
        waits_without_approval(&mut local.socket, local.chat).await,
        "the derived `git` allow covers the same command"
    );
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_always_allow_of_a_bare_relative_file_covers_relative_paths() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("write_file", json!({"path": "notes.txt", "content": "one"})),
            text("first"),
            tool("write_file", json!({"path": "notes.txt", "content": "two"})),
            text("second"),
            tool(
                "write_file",
                json!({"path": "other.txt", "content": "three"}),
            ),
            text("third"),
            tool(
                "write_file",
                json!({"path": "/tmp/abs.txt", "content": "four"}),
            ),
            text("denied and done"),
        ],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            picture: None,
            bot: local.bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: Some(vec!["/tmp".to_owned()]),
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,

            model: None,
            thinking: None,
            response_mode: None,
            manage_bots: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "write one", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // A tool-wide ask keeps asking, and a bare relative file always-allows
    // the workspace root: `.`.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "write_file",
            None,
            None,
        ),
    )
    .await;
    let second = run_of(&submit(&mut local.socket, local.chat, "write two", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "rule");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    assert!(decided["rule"].is_string());
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );

    let rules = approvals_of(&mut local.socket, local.bot).await;
    assert_eq!(rules.len(), 2, "the wider ask rule stays");
    let derived = rules.iter().find(|rule| rule["effect"] == "allow").unwrap();
    assert_eq!(derived["path_prefix"], ".");

    // A relative path does not ask...
    let third = run_of(&submit(&mut local.socket, local.chat, "write three", None).await);
    assert!(
        waits_without_approval(&mut local.socket, local.chat).await,
        "`.` covers relative paths"
    );
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
        "succeeded"
    );

    // ...an absolute one still does.
    let fourth = run_of(&submit(&mut local.socket, local.chat, "write four", None).await);
    let approval = approval_for_run(&mut local.socket, fourth).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["tool"], "write_file");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, fourth).await["status"],
        "succeeded",
        "a denial rejects the action and the Run continues"
    );
    assert!(
        started_actions(&running, fourth).await.is_empty(),
        "a denied action never starts"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ambiguous_command_or_path_is_never_covered_by_a_rule() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "true"})),
            text("one"),
            tool("shell", json!({"command": "echo hi; rm x"})),
            text("second done"),
            tool("read_file", json!({"path": " logs/../secret"})),
            text("third done"),
            tool("shell", json!({"command": "echo hi; rm x"})),
            text("fourth done"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            Some("rm"),
            None,
        ),
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            Some("."),
        ),
    )
    .await;

    // An ask rule for `rm` cannot be bypassed with a second command.
    let second = run_of(&submit(&mut local.socket, local.chat, "run it", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["tool"], "shell");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    assert!(
        started_actions(&running, second).await.is_empty(),
        "the denied combined command never starts"
    );

    // A path with `..` is never judged by a relative prefix rule.
    let third = run_of(&submit(&mut local.socket, local.chat, "read it", None).await);
    let approval = approval_for_run(&mut local.socket, third).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["tool"], "read_file");
    assert!(
        approval["summary"]
            .as_str()
            .unwrap()
            .contains("logs/../secret"),
        "the card shows the executed path, without the leading blank"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let lasting = try_command(
        &mut local.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: true,
            lasting: true,
        },
    )
    .await;
    assert!(
        matches!(lasting, Err((ErrorCode::InvalidArgument, _))),
        "a path that leaves the Workspace cannot make a lasting rule"
    );
    decide_approval(&mut local.socket, approval_id, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
        "succeeded"
    );

    // Without a rule for the tool, a combined command keeps its default.
    let created = command(
        &mut local.socket,
        Id::new(),
        add_bot("Second", Some(local.computer)),
    )
    .await;
    let second_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let second_chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let fourth = run_of(&submit(&mut local.socket, second_chat, "run it", None).await);
    let approval = approval_for_run(&mut local.socket, fourth).await;
    assert_eq!(
        approval["reason"], "first_use_local",
        "the only ask is the first use, not a rule"
    );
    assert_eq!(approval["bot"], json!(second_bot));
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, true, false).await;
    let action = answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "echo hi; rm x".to_owned()
        }
    );
    assert_eq!(
        wait_run(&mut local.socket, fourth).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_rule_normalizes_relative_spellings() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("read_file", json!({"path": "./logs/a.txt"})),
            text("one"),
            tool("read_file", json!({"path": "logs//b.txt"})),
            text("two"),
            tool("read_file", json!({"path": "logs/./c.txt"})),
            text("three"),
            tool("read_file", json!({"path": "  ./logs/d.txt  "})),
            text("four"),
            tool("read_file", json!({"path": "./a.txt"})),
            text("five"),
            tool("read_file", json!({"path": "/a.txt"})),
            text("six"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "read", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    let ask = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            Some("logs"),
        ),
    )
    .await;
    let ask_id: Id = serde_json::from_value(ask["rule"].clone()).unwrap();

    // `logs//x`, `logs/./x`, and outer whitespace all name `logs`.
    for text in ["read double", "read dot", "read padded"] {
        let run = run_of(&submit(&mut local.socket, local.chat, text, None).await);
        let approval = approval_for_run(&mut local.socket, run).await;
        assert_eq!(approval["reason"], "rule", "{text}");
        assert_eq!(approval["rule"], json!(ask_id), "{text}");
        assert_eq!(approval["ambiguous"], false, "{text}");
        let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
        decide_approval(&mut local.socket, approval_id, false, false).await;
        assert_eq!(
            wait_run(&mut local.socket, run).await["status"],
            "succeeded",
            "{text}"
        );
    }

    // `.` is the Workspace root: it covers a relative spelling...
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Allow,
            "read_file",
            None,
            Some("."),
        ),
    )
    .await;
    let relative = run_of(&submit(&mut local.socket, local.chat, "read root", None).await);
    assert!(
        waits_without_approval(&mut local.socket, local.chat).await,
        "the Workspace root rule covers ./a.txt"
    );
    let action = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        answer_next_action(&mut local.device, "o"),
    )
    .await
    .expect("the root rule lets the action run");
    assert_eq!(
        action,
        WireAction::ReadFile {
            path: "./a.txt".to_owned()
        }
    );
    assert_eq!(
        wait_run(&mut local.socket, relative).await["status"],
        "succeeded"
    );

    // ...and still asks when the path is absolute.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            Some("/"),
        ),
    )
    .await;
    let absolute = run_of(&submit(&mut local.socket, local.chat, "read abs", None).await);
    let shown = wait_status(&mut local.socket, absolute, "waiting").await;
    assert_eq!(
        shown["status"], "waiting",
        "an absolute path is not the root"
    );
    let approval = approval_for_run(&mut local.socket, absolute).await;
    assert_eq!(approval["reason"], "rule");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, absolute).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ambiguous_approval_never_deletes_a_rule() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "true"})),
            text("one"),
            tool("shell", json!({"command": "echo hi; rm x"})),
            text("two"),
            tool("shell", json!({"command": "echo hi; rm x"})),
            text("three"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // An Allow rule alone never makes a form ask: a combined command is not
    // one the prefix judges, and no ask rule exists to be bypassed.
    let allow = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Allow,
            "shell",
            Some("rm"),
            None,
        ),
    )
    .await;
    let allow_id: Id = serde_json::from_value(allow["rule"].clone()).unwrap();
    let second = run_of(&submit(&mut local.socket, local.chat, "run it", None).await);
    assert!(
        requested_approvals(&running, second).await.is_empty(),
        "an Allow rule is never stricter than no rule"
    );
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    let rules = approvals_of(&mut local.socket, local.bot).await;
    assert!(
        rules.iter().any(|rule| rule["rule"] == json!(allow_id)),
        "the user's Allow rule survives"
    );

    // With an Ask rule, the same form asks, and its ambiguous answer names no
    // rule to remove.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "shell",
            None,
            None,
        ),
    )
    .await;
    let third = run_of(&submit(&mut local.socket, local.chat, "run it again", None).await);
    let approval = approval_for_run(&mut local.socket, third).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["ambiguous"], true);
    assert_eq!(approval["rule"], Value::Null, "no rule actually asked");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    assert_eq!(decided["status"], "allowed");
    assert!(decided["rule"].is_string(), "Always allow derives an allow");
    assert!(decided["overridden"].is_null(), "no trigger Ask to remove");
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(started_actions(&running, third).await.len(), 1);
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
        "succeeded"
    );

    let rules = approvals_of(&mut local.socket, local.bot).await;
    assert!(
        rules.iter().any(|rule| rule["rule"] == json!(allow_id)),
        "the user's Allow rule survives an ambiguous answer"
    );
    assert!(
        rules.iter().any(|rule| rule["effect"] == "ask"),
        "the tool-wide Ask rule stays: an ambiguous answer removes no rule"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_directory_names_that_differ_by_a_space_stay_apart() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("read_file", json!({"path": "logs/other.txt"})),
            text("one"),
            tool("read_file", json!({"path": "logs/other.txt"})),
            text("two"),
            tool("read_file", json!({"path": "logs /report.txt"})),
            text("three"),
            tool("read_file", json!({"path": "logs /other.txt"})),
            text("four"),
            tool("read_file", json!({"path": "logs/other.txt"})),
            text("five"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    let wide = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            None,
        ),
    )
    .await;
    let wide_id: Id = serde_json::from_value(wide["rule"].clone()).unwrap();

    // Always allowing `logs` derives exactly that directory.
    let second = run_of(&submit(&mut local.socket, local.chat, "logs plain", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["rule"], json!(wide_id));
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    let plain_rule: Id = serde_json::from_value(decided["rule"].clone()).unwrap();
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    let rules = approvals_of(&mut local.socket, local.bot).await;
    let plain = rules
        .iter()
        .find(|rule| rule["rule"] == json!(plain_rule))
        .expect("the derived rule");
    assert_eq!(plain["path_prefix"], "logs");

    // The `logs` allow does not cover the `logs ` directory, whose exact
    // trailing space the next answer keeps.
    let third = run_of(&submit(&mut local.socket, local.chat, "logs space", None).await);
    let approval = approval_for_run(&mut local.socket, third).await;
    assert_eq!(
        approval["rule"],
        json!(wide_id),
        "the `logs` allow does not cover the `logs ` directory"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    let spaced_rule: Id = serde_json::from_value(decided["rule"].clone()).unwrap();
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
        "succeeded"
    );
    assert_eq!(
        approval["lasting_scope"],
        json!({"files": {"path": "logs "}}),
        "the card shows the exact directory"
    );
    let rules = approvals_of(&mut local.socket, local.bot).await;
    let spaced = rules
        .iter()
        .find(|rule| rule["rule"] == json!(spaced_rule))
        .expect("the derived rule");
    assert_eq!(spaced["path_prefix"], "logs ");

    // Each derived allow covers its own directory only.
    let fourth = run_of(&submit(&mut local.socket, local.chat, "logs space again", None).await);
    assert!(
        waits_without_approval(&mut local.socket, local.chat).await,
        "the `logs ` allow covers `logs /other.txt`"
    );
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, fourth).await["status"],
        "succeeded"
    );
    let fifth = run_of(&submit(&mut local.socket, local.chat, "logs plain again", None).await);
    assert!(
        waits_without_approval(&mut local.socket, local.chat).await,
        "the `logs` allow covers `logs/other.txt`"
    );
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, fifth).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_all_space_path_is_not_the_workspace_root() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("read_file", json!({"path": "a.txt"})),
            text("one"),
            tool("read_file", json!({"path": "   "})),
            text("two"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // The Workspace root allows relative paths; a name made of spaces is no
    // path any rule can judge, so with an Ask rule it asks instead.
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Allow,
            "read_file",
            None,
            Some("."),
        ),
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            None,
        ),
    )
    .await;
    let second = run_of(&submit(&mut local.socket, local.chat, "space name", None).await);
    let shown = wait_status(&mut local.socket, second, "waiting").await;
    assert_eq!(shown["status"], "waiting", "the path is not the root");
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["ambiguous"], true);
    assert_eq!(approval["rule"], Value::Null);
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();

    // Such a path cannot make a lasting rule either.
    let lasting = try_command(
        &mut local.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: true,
            lasting: true,
        },
    )
    .await;
    assert!(matches!(
        lasting,
        Err((ErrorCode::InvalidArgument, message))
            if message == "the approval records no path scope to make a rule from"
    ));
    let decided = decide_approval(&mut local.socket, approval_id, false, false).await;
    assert_eq!(decided["status"], "denied");
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded",
        "the denial rejects the action and the Run continues"
    );

    let rules = approvals_of(&mut local.socket, local.bot).await;
    assert_eq!(rules.len(), 2, "no derived rule for an all-space path");
    assert!(rules.iter().any(|rule| rule["effect"] == "allow"));
    assert!(rules.iter().any(|rule| rule["effect"] == "ask"));

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_leading_space_action_derives_the_executed_directory() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("read_file", json!({"path": " logs/report.txt"})),
            text("one"),
            tool("read_file", json!({"path": " logs/other.txt"})),
            text("two"),
            tool("read_file", json!({"path": "logs/report2.txt"})),
            text("three"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    assert_eq!(
        answer_next_action(&mut local.device, "o").await,
        WireAction::ReadFile {
            path: " logs/report.txt".to_owned()
        },
        "the daemon's action keeps the model's spelling"
    );
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    let wide = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "read_file",
            None,
            None,
        ),
    )
    .await;
    let wide_id: Id = serde_json::from_value(wide["rule"].clone()).unwrap();
    let second = run_of(&submit(&mut local.socket, local.chat, "logs rest", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["rule"], json!(wide_id));
    assert_eq!(
        approval["summary"], "read_file: logs/other.txt",
        "the card shows the path the daemon will read"
    );
    assert_eq!(
        approval["lasting_scope"],
        json!({"files": {"path": "logs"}}),
        "the derived directory is where the action runs"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    assert!(decided["rule"].is_string());
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );

    // The derived `logs` rule covers the next action that runs in `logs`,
    // with or without a leading blank.
    let rules = approvals_of(&mut local.socket, local.bot).await;
    assert!(
        rules.iter().any(|rule| rule["path_prefix"] == "logs"),
        "the derived rule names the executed directory: {rules:?}"
    );
    let third = run_of(&submit(&mut local.socket, local.chat, "logs again", None).await);
    let action = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        answer_next_action(&mut local.device, "o"),
    )
    .await
    .expect("the derived logs rule lets the action run");
    assert_eq!(
        action,
        WireAction::ReadFile {
            path: "logs/report2.txt".to_owned()
        }
    );
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
        "succeeded"
    );
    assert_eq!(started_actions(&running, third).await.len(), 1);

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_remove_replays_one_confirmation() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (computer, _machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(52)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let made = command(
        &mut socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Allow, "shell", None, None),
    )
    .await;
    let rule: Id = serde_json::from_value(made["rule"].clone()).unwrap();
    let call = CommandCall::RuleRemove { rule };
    let command_id = Id::new();
    let mut retry = open_socket(&running, &token).await;
    let (first, second) = tokio::join!(
        try_command(&mut socket, command_id, call.clone()),
        try_command(&mut retry, command_id, call.clone())
    );
    retry.close(None).await.unwrap();
    let (_, first) = first.expect("the first removal");
    let (_, second) = second.expect("the concurrent retry");
    assert_eq!(
        first, second,
        "one command identifier returns one confirmation"
    );
    assert!(
        first["user"].is_string(),
        "the confirmation says who removed the rule"
    );
    let rules = approvals_of(&mut socket, bot).await;
    assert!(
        rules.iter().all(|view| view["rule"] != json!(rule)),
        "the rule is removed once"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_names_a_declared_tool() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (computer, _machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(71)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    // A misspelt tool would be recorded and never match.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Ask, "reed_file", None, None),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message == "there is no tool named reed_file"),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );

    let made = command(
        &mut socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Ask, "read_file", None, None),
    )
    .await;
    assert!(made["rule"].is_string());
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_bot_accepts_ask_rules_but_no_screen_allow() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    // A Hosted Computer runs its sandbox actions without asking, so an Ask
    // rule is exactly how the User tightens one of them.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let added = command(
        &mut socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Ask, "shell", None, None),
    )
    .await;
    assert!(added["rule"].is_string(), "{added}");
    assert!(
        running.test_fields().store.last_seq().await.unwrap() > before,
        "the Ask rule is recorded"
    );
    // A screen Allow rule still comes from consent, not from a rule command.
    let refused = try_command(
        &mut socket,
        Id::new(),
        add_rule(
            bot,
            neha::record::RuleEffect::Allow,
            "screen_act",
            None,
            None,
        ),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("screen rule comes from the answer")),
        "{refused:?}"
    );

    // An Ask rule for a screen tool is accepted too.
    let added = command(
        &mut socket,
        Id::new(),
        add_rule(bot, neha::record::RuleEffect::Ask, "screen_act", None, None),
    )
    .await;
    assert!(added["rule"].is_string(), "{added}");
    let rules = command(
        &mut socket,
        Id::new(),
        CommandCall::RuleList { bot: Some(bot) },
    )
    .await;
    assert_eq!(rules.as_array().unwrap().len(), 2, "{rules}");
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rule_add_replays_its_recorded_result() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (computer, _machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(53)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let command_id = Id::new();
    let call = add_rule(bot, neha::record::RuleEffect::Allow, "shell", None, None);
    let first = command(&mut socket, command_id, call.clone()).await;
    let second = command(&mut socket, command_id, call.clone()).await;
    assert_eq!(
        first, second,
        "a recorded rule add must confirm the same result on retry"
    );

    // Adding the same rule under another command is idempotent; a retry
    // after that rule is deleted must not create a new rule.
    let duplicate_id = Id::new();
    let duplicate = command(&mut socket, duplicate_id, call.clone()).await;
    assert_eq!(duplicate["rule"], first["rule"]);
    let rule: Id = serde_json::from_value(duplicate["rule"].clone()).unwrap();
    command(&mut socket, Id::new(), CommandCall::RuleRemove { rule }).await;
    let retried = command(&mut socket, duplicate_id, call).await;
    assert_eq!(
        retried["rule"], duplicate["rule"],
        "a confirmed duplicate rule add survives the rule's deletion"
    );
    let rules = approvals_of(&mut socket, bot).await;
    assert!(
        rules.iter().all(|view| view["rule"] != json!(rule)),
        "the retry must not recreate a deleted rule: {rules:?}"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_windows_rule_scope_survives_a_restart_without_a_hello() {
    let dir = tempfile::tempdir().unwrap();
    let root = test_home(dir.path());
    let first = crate::start(root.clone(), 0).await.unwrap();
    let invite = String::new();
    let (socket, token) = admin(&first, &invite).await;
    let mut local = local_bot_with_access(
        &first,
        socket,
        token,
        machine_token_n(94),
        vec![
            tool(
                "write_file",
                json!({"path": "inside.txt", "content": "one"}),
            ),
            text("first"),
            tool(
                "write_file",
                json!({"path": r"C:\Work\Repo\file.txt", "content": "two"}),
            ),
            text("second"),
        ],
        windows_access(true, false),
    )
    .await;
    let first_run = run_of(&submit(&mut local.socket, local.chat, "inside", None).await);
    let first_approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first_run).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, first_approval, true, false).await;
    answer_next_action(&mut local.device, "wrote").await;
    assert_eq!(
        wait_run(&mut local.socket, first_run).await["status"],
        "succeeded"
    );
    command(
        &mut local.socket,
        Id::new(),
        bot_update(local.bot, None, None, Some(r"C:\Work\Repo"), None),
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "write_file",
            None,
            Some(r"C:\Work\Repo"),
        ),
    )
    .await;
    let waiting = run_of(&submit(&mut local.socket, local.chat, "outside", None).await);
    let card = approval_for_run(&mut local.socket, waiting).await;
    assert_eq!(card["reason"], "rule");
    assert_eq!(card["path_style"], "windows");
    assert_eq!(
        card["lasting_scope"]["files"]["path"],
        json!(r"C:\Work\Repo")
    );
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();

    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    local.provider_task.abort();
    first.shutdown().await;

    let second = crate::start(root, 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    let decided = decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(decided["status"], "allowed");
    let rules = approvals_of(&mut socket, local.bot).await;
    assert_eq!(rules.len(), 1, "{rules:?}");
    assert_eq!(rules[0]["path_prefix"], json!(r"C:\Work\Repo"));

    socket.close(None).await.unwrap();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_grant_cannot_outlive_a_cross_style_move() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool(
                "write_file",
                json!({"path": "inside.txt", "content": "one"}),
            ),
            text("first"),
            tool(
                "write_file",
                json!({"path": "/tmp/outside.txt", "content": "two"}),
            ),
            text("second"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "inside", None).await);
    let first_approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, first_approval, true, false).await;
    answer_next_action(&mut local.device, "wrote").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    let waiting = run_of(&submit(&mut local.socket, local.chat, "outside", None).await);
    let card = approval_for_run(&mut local.socket, waiting).await;
    assert_eq!(card["reason"], "grant");
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    let (windows, machine) =
        paired_computer_with_token(&mut local.socket, &running, &machine_token_n(95)).await;
    let mut windows_device =
        connect_computer_with(&running, &machine, windows, windows_access(true, false)).await;
    wait_online(&mut local.socket, windows).await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotMove {
            bot: local.bot,
            computer: windows,
        },
    )
    .await;

    let refused = try_command(
        &mut local.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval,
            allow: true,
            lasting: true,
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
            if message.contains("moved to another Computer")),
        "{refused:?}"
    );
    let shown = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotShow { bot: local.bot },
    )
    .await;
    assert_eq!(shown["bot"]["grants"], json!([]));
    let decided = decide_approval(&mut local.socket, approval, true, false).await;
    assert_eq!(decided["status"], "allowed");

    windows_device.close(None).await.unwrap();
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn uncertain_windows_file_paths_reach_the_real_approval_gate() {
    let (_dir, running, invite) = running().await;
    let (socket, token) = admin(&running, &invite).await;
    let mut local = local_bot_with_access(
        &running,
        socket,
        token,
        machine_token_n(96),
        vec![
            tool(
                "write_file",
                json!({"path": "inside.txt", "content": "one"}),
            ),
            text("first"),
            tool(
                "write_file",
                json!({"path": r" C:\Work\notes.txt", "content": "two"}),
            ),
            text("second"),
            tool(
                "write_file",
                json!({"path": r"C:\Work\notes.txt ", "content": "three"}),
            ),
            text("third"),
            tool(
                "write_file",
                json!({"path": r"c:\äfile.txt", "content": "four"}),
            ),
            text("fourth"),
            tool(
                "write_file",
                json!({"path": r"C:\work\file.txt", "content": "five"}),
            ),
            text("fifth"),
        ],
        windows_access(true, false),
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "inside", None).await);
    let first_approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, first_approval, true, false).await;
    answer_next_action(&mut local.device, "wrote").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );
    command(
        &mut local.socket,
        Id::new(),
        bot_update(local.bot, None, None, Some(r"C:\Work"), None),
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "write_file",
            None,
            Some(r"C:\ÄWork"),
        ),
    )
    .await;

    for message in [
        "leading space",
        "trailing space",
        "unicode case",
        "ascii action",
    ] {
        let run = run_of(&submit(&mut local.socket, local.chat, message, None).await);
        let card = approval_for_run(&mut local.socket, run).await;
        assert_eq!(card["reason"], "rule", "{message}: {card}");
        assert_eq!(card["ambiguous"], true, "{message}: {card}");
        let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
        decide_approval(&mut local.socket, approval, true, false).await;
        answer_next_action(&mut local.device, "wrote").await;
        assert_eq!(
            wait_run(&mut local.socket, run).await["status"],
            "succeeded",
            "{message}"
        );
    }

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_owners_first_use_covers_their_other_bots() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool(
                "run_skill_script",
                json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
            ),
            text("first done"),
            tool(
                "run_skill_script",
                json!({"skill": "hello", "script": "hello.sh", "arguments": []}),
            ),
            text("second done"),
        ],
    )
    .await;
    let added = command(
        &mut local.socket,
        Id::new(),
        add_skill(
            None,
            "---\nname: hello\ndescription: Say hello.\n---\nRun it.",
            &[("hello.sh", "printf 'hello'")],
        ),
    )
    .await;
    let skill: Id = serde_json::from_value(added["skill"].clone()).unwrap();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotSkillEnable {
            bot: local.bot,
            skill,
        },
    )
    .await;

    // The owner answers the machine's first use for every Bot of theirs.
    let first = run_of(&submit(&mut local.socket, local.chat, "run it", None).await);
    let approval = approval_for_run(&mut local.socket, first).await;
    assert_eq!(approval["reason"], "first_use_local");
    assert_eq!(
        approval["lasting_scope"],
        json!({"local_computer": {"computer": local.computer}})
    );
    let approval: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval, true, true).await;
    answer_next_action(&mut local.device, "hello").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // A second Bot of the same owner runs on the machine without a card: the
    // first use is answered for every Bot, and the script's first run was
    // recorded for the acting User rather than for one Bot.
    let created = command(
        &mut local.socket,
        Id::new(),
        add_bot("Second", Some(local.computer)),
    )
    .await;
    let second_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let second_chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotSkillEnable {
            bot: second_bot,
            skill,
        },
    )
    .await;
    let second = run_of(&submit(&mut local.socket, second_chat, "run it again", None).await);
    answer_next_action(&mut local.device, "hello").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    assert_eq!(
        last_message(&mut local.socket, second_chat).await["text"],
        "second done"
    );
    assert!(
        requested_approvals(&running, second).await.is_empty(),
        "the machine owner's answer covers their other Bots"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_non_owner_first_use_offers_no_always_allow() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    let session = join(&running, "", "Eve", "correct horse battery").await;
    let eve: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: local.bot,
            access: neha::record::BotAccess::Named { users: vec![eve] },
        }),
    )
    .await;
    let mut eve_socket = open_socket(&running, session["token"].as_str().unwrap()).await;
    let opened = command(
        &mut eve_socket,
        Id::new(),
        CommandCall::ChatOpen { bot: local.bot },
    )
    .await;
    let chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();

    let run = run_of(&submit(&mut eve_socket, chat, "run pwd", None).await);
    let approval = approval_for_run(&mut eve_socket, run).await;
    assert_eq!(approval["reason"], "first_use_local");
    assert_eq!(approval["acting"], json!(eve));
    assert!(
        approval["lasting_scope"].is_null(),
        "another User's first use offers no Always allow: {approval}"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let refused = try_command(
        &mut eve_socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: true,
            lasting: true,
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "only the machine owner allows every Bot"
    );
    decide_approval(&mut eve_socket, approval_id, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(wait_run(&mut eve_socket, run).await["status"], "succeeded");

    eve_socket.close(None).await.unwrap();
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_denied_call_is_refused_without_a_second_card() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            // The Model repeats the exact call the User denied.
            tool("shell", json!({"command": "pwd"})),
            text("done"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();
    decide_approval(&mut local.socket, approval, false, false).await;

    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );
    assert_eq!(
        requested_approvals(&running, run).await.len(),
        1,
        "the repeated call never asks a second card"
    );
    let events = live_record(&running).await;
    assert!(
        events.iter().all(|event| {
            event.kind != EventKind::ActionFinished
                || event.data["run"] != json!(run)
                || event.data["status"] != json!("succeeded")
        }),
        "neither the denied call nor its repeat runs"
    );
    let refused = events.iter().any(|event| {
        event.kind == EventKind::ActionFinished
            && event.data["run"] == json!(run)
            && event.data["tool"] == json!("shell")
            && event.data["error"]
                .as_str()
                .is_some_and(|error| error.contains("already tried this action"))
    });
    assert!(refused, "the repeat is recorded as a refusal");

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_a_first_local_use_in_a_group() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    let group: Id = serde_json::from_value(
        command(
            &mut local.socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Work".to_owned(),
                users: Vec::new(),
                bots: vec![local.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let queued = command(
        &mut local.socket,
        Id::new(),
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat: group,
            text: "run pwd".to_owned(),
            file: None,
            cwd: None,
            cwd_writable: None,
            mentions: vec![local.bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
        }),
    )
    .await;
    let run = run_of(&queued);
    wait_status(&mut local.socket, run, "waiting").await;
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(
        approval["reason"], "first_use_local",
        "a Group Run keeps the Local first use's card under Minimal prompts"
    );
    decide_approval(
        &mut local.socket,
        id_of(&approval["approval"]),
        false,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn never_ask_keeps_a_first_local_use_with_full_access() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![tool("shell", json!({"command": "pwd"})), text("done")],
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        bot_update(local.bot, Some(true), None, None, None),
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    wait_status(&mut local.socket, run, "waiting").await;
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(
        approval["reason"], "first_use_local",
        "full access has no file fence, so Minimal prompts keeps the first use"
    );
    decide_approval(
        &mut local.socket,
        id_of(&approval["approval"]),
        false,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// What a granted Local Computer reports it lets a Bot read.
fn read_isolation() -> neha_computer::channel::ReadIsolationReport {
    neha_computer::channel::ReadIsolationReport {
        workspace: Some(MACHINE_WORKSPACE.to_owned()),
        home: Some("/home/ada".to_owned()),
        toolchain: vec!["/home/ada/.rustup/toolchains".to_owned()],
        system: vec!["/usr".to_owned(), "/etc".to_owned()],
        denied: vec![
            "/home/ada/.ssh".to_owned(),
            "/home/ada/.config/neha".to_owned(),
        ],
        case_insensitive: false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_outside_the_allowlist_asks_and_a_lasting_answer_grants_read_only() {
    let (_dir, running, invite) = running().await;
    let (mut local, _recorded, _gates) = local_bot_recording_gated_report(
        &running,
        &invite,
        vec![
            tool("read_file", json!({"path": "/srv/notes.txt"})),
            text("I read the notes."),
            tool("read_file", json!({"path": "/srv/notes.txt"})),
            text("I read the notes again."),
        ],
        Some(read_isolation()),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "read the notes", None).await);
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["reason"], "read_grant");
    assert_eq!(approval["read_grant_folder"], json!("/srv"));
    assert_eq!(
        approval["lasting_scope"],
        json!({"read_grant": {"folder": "/srv"}}),
        "the lasting answer is a read-only grant of the folder that holds the file"
    );
    let approval: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval, true, true).await;
    assert_eq!(decided["read_grant"], json!("/srv"));

    // The resumed action reaches the Computer with the folder as a read root,
    // never as a write root.
    let (action, _, access) = answer_next_action_with_access(&mut local.device, "notes").await;
    assert!(matches!(action, WireAction::ReadFile { .. }), "{action:?}");
    assert!(access.read_roots.iter().any(|root| root == "/srv"));
    assert!(!access.write_roots.iter().any(|root| root == "/srv"));
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );

    let shown = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotShow { bot: local.bot },
    )
    .await;
    assert_eq!(shown["bot"]["read_grants"], json!(["/srv"]));
    assert_eq!(shown["bot"]["grants"], json!([]));

    // The lasting grant covers the next run: the same read asks no card.
    let second = run_of(&submit(&mut local.socket, local.chat, "read again", None).await);
    let (action, _, access) = answer_next_action_with_access(&mut local.device, "notes").await;
    assert!(matches!(action, WireAction::ReadFile { .. }), "{action:?}");
    assert!(access.read_roots.iter().any(|root| root == "/srv"));
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_one_time_read_reaches_the_action_and_leaves_no_grant() {
    let (_dir, running, invite) = running().await;
    let (mut local, _recorded, _gates) = local_bot_recording_gated_report(
        &running,
        &invite,
        vec![
            tool("read_file", json!({"path": "/home/ada/notes.txt"})),
            text("I read it once."),
            tool("read_file", json!({"path": "/home/ada/notes.txt"})),
            text("I asked again."),
        ],
        Some(read_isolation()),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "read the notes", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();
    let decided = decide_approval(&mut local.socket, approval, true, false).await;
    assert!(
        decided.get("read_grant").is_none(),
        "a one-time answer writes no grant: {decided}"
    );
    let (action, _, access) = answer_next_action_with_access(&mut local.device, "notes").await;
    assert!(matches!(action, WireAction::ReadFile { .. }), "{action:?}");
    assert!(
        access.read_roots.iter().any(|root| root == "/home/ada"),
        "the answered read carries its folder for this action alone"
    );
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );

    let shown = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotShow { bot: local.bot },
    )
    .await;
    assert_eq!(shown["bot"]["read_grants"], json!([]));

    // The next run asks again: a one-time answer grants nothing later.
    let second = run_of(&submit(&mut local.socket, local.chat, "read again", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "read_grant");

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_card_over_a_folder_holding_a_protected_store_never_offers_always() {
    let (_dir, running, invite) = running().await;
    let (mut local, _recorded, _gates) = local_bot_recording_gated_report(
        &running,
        &invite,
        vec![
            tool(
                "write_file",
                json!({"path": "inside.txt", "content": "one"}),
            ),
            text("first"),
            tool(
                "write_file",
                json!({"path": "/home/ada/notes.txt", "content": "two"}),
            ),
            text("second"),
        ],
        Some(read_isolation()),
    )
    .await;
    // The first use of the machine asks; allowing it once leaves the next
    // action to the folder card.
    let first = run_of(&submit(&mut local.socket, local.chat, "inside", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    let second = run_of(&submit(&mut local.socket, local.chat, "outside", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "grant");
    assert_eq!(approval["grant_folder"], json!("/home/ada"));
    assert_eq!(
        approval["lasting_scope"],
        Value::Null,
        "the folder holds ~/.ssh, so it can only be allowed once"
    );
    let approval: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval, true, false).await;
    assert!(
        decided.get("grant").is_none(),
        "a one-time answer writes no grant: {decided}"
    );
    let action = answer_next_action(&mut local.device, "w").await;
    assert!(matches!(action, WireAction::WriteFile { .. }), "{action:?}");
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    let shown = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotShow { bot: local.bot },
    )
    .await;
    assert_eq!(shown["bot"]["grants"], json!([]));

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_protected_read_is_refused_without_a_card() {
    let (_dir, running, invite) = running().await;
    let (mut local, recorded, _gates) = local_bot_recording_gated_report(
        &running,
        &invite,
        vec![
            tool("read_file", json!({"path": "/home/ada/.ssh/id_ed25519"})),
            text("I could not read it."),
        ],
        Some(read_isolation()),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "read the key", None).await);
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
    assert!(
        approvals_in(&mut local.socket, Some(local.chat))
            .await
            .is_empty(),
        "a protected path never offers a card"
    );
    // The Run finished, so nothing is in flight: the record itself says the
    // read failed without an action ever starting on the Computer.
    let shown = command(&mut local.socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["status"], "succeeded", "{shown}");
    let refused = shown["actions"]
        .as_array()
        .expect("the Run lists its actions")
        .iter()
        .find(|action| action["tool"] == "read_file")
        .expect("the refused read is recorded");
    assert_eq!(refused["status"], "failed", "{shown}");
    assert!(
        shown["actions"]
            .as_array()
            .expect("the Run lists its actions")
            .iter()
            .all(|action| action["status"] != "unknown"),
        "a protected read never starts on the Computer: {shown}"
    );
    let resumed = recorded.lock().unwrap().last().cloned().unwrap();
    assert!(
        serde_json::to_string(&resumed)
            .unwrap()
            .contains("the path is hidden from this Computer"),
        "the Model reads the file tools' hidden refusal: {resumed}"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A hand-written Ask rule for a managed start is stored as the `shell` rule
/// the approval path reads, so the same command the User guarded asks again.
/// Stored under the tool's own name it could never match and would run
/// silently once the Local first use was answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_hand_written_managed_start_rule_asks_the_same_command() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("read_file", json!({"path": "notes.txt"})),
            tool(
                "process_start",
                json!({"command": "npm run dev", "wait_ms": 0}),
            ),
            text("done"),
        ],
    )
    .await;
    let added = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "process_start",
            None,
            None,
        ),
    )
    .await;
    assert_eq!(
        added["tool"], "shell",
        "the rule is stored as the shell rule the Run reads: {added}"
    );

    let run = run_of(&submit(&mut local.socket, local.chat, "start it", None).await);
    // The machine's first use still asks; a one-off answer covers this Run.
    let first = approval_for_run(&mut local.socket, run).await;
    assert_eq!(first["reason"], "first_use_local");
    decide_approval(&mut local.socket, id_of(&first["approval"]), true, false).await;
    answer_next_action(&mut local.device, "").await;

    // The managed start now meets the hand-written Ask rule, not silence.
    let second = approval_for_run(&mut local.socket, run).await;
    assert_eq!(second["tool"], "process_start");
    assert_eq!(
        second["reason"], "rule",
        "the explicit Ask rule the User wrote for this command asks: {second}"
    );
    decide_approval(&mut local.socket, id_of(&second["approval"]), true, false).await;
    match next_host_frame(&mut local.device).await {
        HostFrame::ProcessStart { id, .. } => {
            let reply = json!({
                "session": "process-1",
                "stdout": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
                "stderr": {"cursor": 0, "next_cursor": 0, "text": "", "lost_bytes": 0},
                "exited": false,
                "exit_code": null,
                "signal": null,
                "pty": false,
                "written": 0,
                "note": null
            });
            send_device(
                &mut local.device,
                DeviceFrame::Result {
                    id,
                    status: ActionStatus::Succeeded,
                    output: ToolOutput::full(serde_json::to_string(&reply).unwrap()),
                    picture: None,
                },
            )
            .await;
        }
        other => panic!("expected a process start, got {other:?}"),
    }
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A lasting rule for a session tool that never asks could never match, so the
/// Space refuses to record it instead of pretending it protects anything.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_for_a_process_tool_that_never_asks_is_refused() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(&running, &invite, vec![text("done")]).await;
    for tool_name in [
        "process_read",
        "process_write",
        "process_stop",
        "process_list",
    ] {
        let refused = try_command(
            &mut local.socket,
            Id::new(),
            add_rule(
                local.bot,
                neha::record::RuleEffect::Ask,
                tool_name,
                None,
                None,
            ),
        )
        .await;
        assert!(
            matches!(refused, Err((ErrorCode::InvalidArgument, _))),
            "{tool_name} must not accept a lasting rule: {refused:?}"
        );
    }

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}
