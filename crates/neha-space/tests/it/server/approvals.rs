//! First-use approvals and lasting rules through the real service.

use super::*;
use neha::record::{ApprovalMode, QuestionAnswer};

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
async fn a_lasting_first_use_sets_the_machine_policy_and_ask_first_asks_again() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("first done"),
            tool("shell", json!({"command": "pwd"})),
            text("second done"),
        ],
    )
    .await;

    let first = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval = approval_for_run(&mut local.socket, first).await;
    assert_eq!(approval["reason"], "first_use_local");
    let decided =
        decide_approval(&mut local.socket, id_of(&approval["approval"]), true, true).await;
    assert_eq!(decided["status"], "allowed");
    let action = answer_next_action(&mut local.device, "/home/ada/.neha/workspace/scout").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd".to_owned()
        }
    );
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "first done"
    );

    // "Always allow all my Bots" is the machine's execution policy, so the
    // settings view already reads Allow.
    let listed = command(&mut local.socket, Id::new(), CommandCall::ComputerList).await;
    let computer = listed
        .as_array()
        .expect("a Computer list")
        .iter()
        .find(|view| view["id"] == json!(local.computer))
        .expect("the Local Computer");
    assert_eq!(computer["execution_policy"], "allow");

    // Switching back to "Ask once" asks the next Run right away: the retired
    // first use is gone with the policy that granted it.
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::ComputerExecutionPolicySet {
            computer: local.computer,
            policy: neha::record::LocalExecutionPolicy::AskFirst,
        },
    )
    .await;
    let second = run_of(&submit(&mut local.socket, local.chat, "run pwd again", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(
        approval["reason"], "first_use_local",
        "Ask once must ask the next Run again"
    );
    decide_approval(
        &mut local.socket,
        id_of(&approval["approval"]),
        false,
        false,
    )
    .await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "second done"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn minimal_prompts_skips_the_first_local_use_card() {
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
    // A paired Local Computer is the owner's own machine, and a person is
    // watching this private Chat: Minimal prompts skips the machine's
    // first-use question, and the shell reaches the Computer with no card.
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
    assert_eq!(
        last_message(&mut local.socket, local.chat).await["text"],
        "done"
    );
    assert!(
        requested_approvals(&running, run).await.is_empty(),
        "Minimal prompts raises no first-use card in the owner's private Chat"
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
async fn an_ambiguous_form_asks_before_the_first_use_card() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd; rm -rf /tmp/standard"})),
            tool("shell", json!({"command": "pwd"})),
            text("first done"),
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

    // The explicit Ask rule outranks the machine's first-use question: the
    // compound form cannot be judged by a prefix and must ask. It cannot make
    // a lasting prefix, so the card offers no Always allow and the answer
    // covers this one action only.
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(approval["ambiguous"], true);
    assert!(
        approval["lasting_scope"].is_null(),
        "a compound command offers no lasting scope: {approval}"
    );
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, false).await;
    let action = answer_next_action(&mut local.device, "/home/ada/.neha/workspace/scout").await;
    assert_eq!(
        action,
        WireAction::Shell {
            command: "pwd; rm -rf /tmp/standard".to_owned()
        }
    );

    // The next ordinary command meets the machine's first-use card, whose
    // lasting answer the owner may give.
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["reason"], "first_use_local");
    assert!(
        approval["lasting_scope"].get("local_computer").is_some(),
        "the owner still gets the all-my-Bots answer: {approval}"
    );
    decide_approval(&mut local.socket, id_of(&approval["approval"]), true, true).await;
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
            decision: QuestionAnswer::Answered {
                text: "yes".to_owned(),
                option: None,
                options: None,
                answers: None,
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
            outgoing_draft: None,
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
            outgoing_draft: None,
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
            outgoing_draft: None,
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
    drop(context);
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
    drop(context);
    drop(unknown_rule);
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
        outgoing_draft: None,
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
    answer_next_action(&mut local.device, "o").await;
    let finished = wait_run(&mut local.socket, third).await;
    assert_eq!(finished["status"], "succeeded");
    assert!(
        requested_approvals(&running, third).await.is_empty(),
        "a matching allow rule does not ask again"
    );

    // ...while other shell commands still ask.
    let fourth = run_of(&submit(&mut local.socket, local.chat, "rm build", None).await);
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
            outgoing_draft: None,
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
            actor_id: None,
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
            thread_read_clears: Vec::new(),
            deferred_wake_claim: None,
            at: None,
        })
        .await
        .unwrap();
    first
        .test_fields()
        .store
        .append(AppendRequest {
            command: started_command,
            actor_id: None,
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
            thread_read_clears: Vec::new(),
            deferred_wake_claim: None,
            at: None,
        })
        .await
        .unwrap();
    first.shutdown().await;
    rebuild_projections_offline(&home).await;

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
    let messages = read_messages(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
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
    answer_next_action(&mut device, "o").await;
    let finished = wait_run(&mut socket, second_run).await;
    assert_eq!(finished["status"], "succeeded");
    assert!(
        requested_approvals(&second, second_run).await.is_empty(),
        "the allowed first use replays, so the same Bot and User do not ask again"
    );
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
    let restart_home = test_home(&root);
    rebuild_projections_offline(&restart_home).await;

    // The restart reads the completed step: the approved action is consumed,
    // so the run continues at step 2 instead of running the old command.
    let restarted = start(restart_home, 0).await.unwrap();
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
            outgoing_draft: None,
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

/// Rule commands confirm one replayable answer for their owner, keep a
/// Hosted screen Allow under the first-use answer, and refuse lasting rules
/// for tools that can never ask.
#[tokio::test(flavor = "multi_thread")]
async fn rule_commands_enforce_replay_ownership_and_tool_limits() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (computer, _machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(52)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    // A recorded rule add confirms the same result on retry; a retry of a
    // confirmed duplicate survives the rule's deletion without recreating it.
    let command_id = Id::new();
    let call = add_rule(bot, neha::record::RuleEffect::Allow, "shell", None, None);
    let first = command(&mut socket, command_id, call.clone()).await;
    let second = command(&mut socket, command_id, call.clone()).await;
    assert_eq!(
        first, second,
        "a recorded rule add must confirm the same result on retry"
    );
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

    // One command identifier returns one removal confirmation naming its User,
    // and removes the rule once.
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

    // A Hosted Bot accepts Ask rules, but a screen Allow still comes from
    // consent, not from a rule command.
    let created = command(&mut socket, Id::new(), add_bot("HostedScout", None)).await;
    let hosted: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let before = running.test_fields().store.last_seq().await.unwrap();
    let added = command(
        &mut socket,
        Id::new(),
        add_rule(hosted, neha::record::RuleEffect::Ask, "shell", None, None),
    )
    .await;
    assert!(added["rule"].is_string(), "{added}");
    assert!(
        running.test_fields().store.last_seq().await.unwrap() > before,
        "the Ask rule is recorded"
    );
    let refused = try_command(
        &mut socket,
        Id::new(),
        add_rule(
            hosted,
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
    let added = command(
        &mut socket,
        Id::new(),
        add_rule(
            hosted,
            neha::record::RuleEffect::Ask,
            "screen_act",
            None,
            None,
        ),
    )
    .await;
    assert!(added["rule"].is_string(), "{added}");
    let rules = command(
        &mut socket,
        Id::new(),
        CommandCall::RuleList { bot: Some(hosted) },
    )
    .await;
    assert_eq!(rules.as_array().unwrap().len(), 2, "{rules}");

    // A lasting rule for a session tool that never asks is refused instead of
    // pretending it protects anything.
    for tool_name in [
        "process_read",
        "process_write",
        "process_stop",
        "process_list",
    ] {
        let refused = try_command(
            &mut socket,
            Id::new(),
            add_rule(bot, neha::record::RuleEffect::Ask, tool_name, None, None),
        )
        .await;
        assert!(
            matches!(refused, Err((ErrorCode::InvalidArgument, _))),
            "{tool_name} must not accept a lasting rule: {refused:?}"
        );
    }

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
async fn a_non_owner_in_a_private_chat_is_refused_with_local_owner_guidance() {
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
    // The machine's owner cannot read or answer another User's private Chat,
    // so the Local action is refused outright rather than hanging a dead card.
    assert_eq!(wait_run(&mut eve_socket, run).await["status"], "succeeded");
    assert!(
        approvals_in(&mut eve_socket, Some(chat)).await.is_empty(),
        "a private Chat never hangs an unanswerable Local card"
    );
    let events = live_record(&running).await;
    let refused = events
        .iter()
        .find(|event| {
            event.kind == neha::record::EventKind::ActionFinished && event.data["run"] == json!(run)
        })
        .expect("the refused action is recorded");
    assert!(
        refused.data["error"].as_str().is_some_and(|error| {
            error.contains("only the machine's owner can approve Local actions here")
        }),
        "the Model reads why the action cannot run: {}",
        refused.data["error"]
    );
    assert_eq!(
        last_message(&mut eve_socket, chat).await["text"],
        "done",
        "the Run continues after the refusal"
    );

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
async fn minimal_prompts_skips_a_solo_groups_first_local_use_and_keeps_a_shared_groups() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("solo done"),
            tool("shell", json!({"command": "pwd"})),
            text("shared done"),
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
    let bot = local.bot;
    let send_to = |group: Id, text: &str| {
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat: group,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        })
    };
    // A private Group whose only human is the owner carries the same trust as
    // the owner's Chat: its Run skips the first-use card under Minimal
    // prompts, and the shell reaches the Computer.
    let group: Id = serde_json::from_value(
        command(
            &mut local.socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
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
    let queued = command(&mut local.socket, Id::new(), send_to(group, "run pwd")).await;
    let run = run_of(&queued);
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
        "a Group only the owner sits in skips the first-use card too"
    );

    // A second human makes the Group shared, so nobody there chose the next
    // action: the same Run keeps its first-use card under Minimal prompts.
    let (member, _member_token) = add_joined_member(&running, "Grace").await;
    let shared: Id = serde_json::from_value(
        command(
            &mut local.socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Shared work".to_owned(),
                users: vec![member],
                bots: vec![local.bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let queued = command(&mut local.socket, Id::new(), send_to(shared, "run pwd")).await;
    let run = run_of(&queued);
    wait_status(&mut local.socket, run, "waiting").await;
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(
        approval["reason"], "first_use_local",
        "a shared Group keeps the Local first use's card under Minimal prompts"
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
    let history = read_messages(
        &mut local.socket,
        Id::new(),
        CommandCall::ConversationRead {
            conversation: shared,
            from: None,
            thread: None,
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        },
    )
    .await;
    assert_eq!(
        history.as_array().unwrap().last().unwrap()["text"],
        "shared done"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A Bot with full access has no file fence, and Minimal prompts still skips
/// the first-use card of the owner's paired Local Computer in the owner's
/// private Chat: the paired machine's policy, not the fence, decides.
#[tokio::test(flavor = "multi_thread")]
async fn minimal_prompts_skips_a_first_local_use_with_full_access() {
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
        "full access adds no first-use card under Minimal prompts in the owner's private Chat"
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
                    ui_preview: None,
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
