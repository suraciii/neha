//! Bot access grants and filesystem authorization through the real service.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_lasting_grant_checks_the_computers_access() {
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
    // The first use of the machine asks; allowing it once is enough for
    // the next outside write to offer a lasting grant.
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
    assert!(approval["lasting_scope"]["grant"]["folder"].is_string());
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();

    // The Bot moves to a machine that has not declared access yet.
    let (unsupported, _machine) =
        paired_computer_with_token(&mut local.socket, &running, &machine_token_n(90)).await;
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotMove {
            bot: local.bot,
            computer: unsupported,
        },
    )
    .await;

    // A lasting answer writes a permanent grant, so it needs the access a
    // grant needs: refused, with the approval still pending.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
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
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("moved to another Computer")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "a refused lasting answer writes nothing"
    );
    let approvals = approvals_in(&mut local.socket, Some(local.chat)).await;
    assert!(
        approvals
            .iter()
            .any(|view| view["approval"] == json!(approval_id)),
        "the approval stays pending"
    );
    let shown = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotShow { bot: local.bot },
    )
    .await;
    assert_eq!(shown["bot"]["grants"], json!([]), "no grant was written");

    // Back on the machine that serves granted folders, the answer works.
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotMove {
            bot: local.bot,
            computer: local.computer,
        },
    )
    .await;
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    assert_eq!(decided["grant"], "/tmp");
    answer_next_action(&mut local.device, "o").await;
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
    assert_eq!(shown["bot"]["grants"], json!(["/tmp"]));

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_grant_of_the_owner_can_last() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool(
                "write_file",
                json!({"path": "/tmp/first-grant.txt", "content": "x"}),
            ),
            text("done"),
            tool(
                "write_file",
                json!({"path": "/tmp/second-grant.txt", "content": "y"}),
            ),
            text("again"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "write", None).await);
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["reason"], "grant");
    assert!(approval["grant_folder"].is_string());
    assert_eq!(
        approval["lasting_scope"],
        json!({"grant": {"folder": "/tmp"}}),
        "the owner answers the first use and the grant in one click: {approval}"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    assert_eq!(decided["grant"], "/tmp");
    answer_next_action(&mut local.device, "o").await;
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
    assert_eq!(shown["bot"]["grants"], json!(["/tmp"]));

    // The same Bot writes under the grant without a card; the machine's first
    // use is answered for good.
    let second = run_of(&submit(&mut local.socket, local.chat, "write again", None).await);
    answer_next_action(&mut local.device, "o").await;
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
async fn a_write_outside_the_grants_asks_the_owner() {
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
            tool(
                "write_file",
                json!({"path": "/tmp/outside.txt", "content": "three"}),
            ),
            text("third"),
            tool(
                "write_file",
                json!({"path": "/tmp/outside.txt", "content": "four"}),
            ),
            text("fourth"),
        ],
    )
    .await;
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

    // A write outside the Workspace and its grants asks the owner.
    let second = run_of(&submit(&mut local.socket, local.chat, "outside", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "grant");
    assert_eq!(
        approval["lasting_scope"],
        json!({"grant": {"folder": "/tmp"}})
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );

    // One allow does not last: the next write asks again, and a lasting
    // answer adds the folder to the Bot.
    let third = run_of(&submit(&mut local.socket, local.chat, "outside again", None).await);
    let approval = approval_for_run(&mut local.socket, third).await;
    assert_eq!(approval["reason"], "grant");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, true).await;
    assert_eq!(decided["grant"], "/tmp");
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
        "succeeded"
    );
    let shown = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotShow { bot: local.bot },
    )
    .await;
    assert_eq!(shown["bot"]["grants"], json!(["/tmp"]));

    let fourth = run_of(&submit(&mut local.socket, local.chat, "granted", None).await);
    assert!(
        waits_without_approval(&mut local.socket, local.chat).await,
        "the lasting grant covers the next write"
    );
    answer_next_action(&mut local.device, "o").await;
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
async fn a_write_inside_the_runs_directory_asks_no_grant() {
    let (_dir, running, invite) = running().await;
    let work = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let cwd = work.path().to_string_lossy().into_owned();
    let outside = elsewhere.path().join("out.txt");
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("write_file", json!({"path": "in.txt", "content": "one"})),
            text("first"),
            tool("write_file", json!({"path": "in.txt", "content": "two"})),
            text("second"),
            tool(
                "write_file",
                json!({"path": outside.to_string_lossy(), "content": "three"}),
            ),
            text("third"),
        ],
    )
    .await;

    // The first use of the Computer asks whatever the action writes; the
    // directory the run names is not a grant to ask for.
    let first = run_of(&submit_in(&mut local.socket, local.chat, "write", &cwd).await);
    let approval = approval_for_run(&mut local.socket, first).await;
    assert_eq!(approval["reason"], "first_use_local");
    assert_eq!(
        approval["cwd"],
        json!(cwd),
        "the card names the directory the run works in: {approval}"
    );
    assert!(
        approval["grant_folder"].is_null(),
        "a write inside the run's directory asks for no folder: {approval}"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, true, false).await;
    let (action, working_dir, access) =
        answer_next_action_with_access(&mut local.device, "wrote").await;
    assert_eq!(
        action,
        WireAction::WriteFile {
            path: "in.txt".to_owned(),
            content: "one".to_owned()
        }
    );
    assert_eq!(working_dir.as_deref(), Some(cwd.as_str()));
    assert!(
        access.write_roots.iter().any(|root| root == &cwd),
        "the run's directory travels as a write root: {:?}",
        access.write_roots
    );
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // A write inside the directory asks for no grant.
    let second = run_of(&submit_in(&mut local.socket, local.chat, "again", &cwd).await);
    assert!(
        waits_without_approval(&mut local.socket, local.chat).await,
        "a write inside the run's directory needs no approval"
    );
    answer_next_action(&mut local.device, "wrote").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );

    // A write outside it still asks for the folder, and one allow opens it
    // for that action only.
    let third = run_of(&submit_in(&mut local.socket, local.chat, "elsewhere", &cwd).await);
    let approval = approval_for_run(&mut local.socket, third).await;
    assert_eq!(approval["reason"], "grant");
    assert_eq!(
        approval["grant_folder"],
        json!(elsewhere.path().to_str().unwrap())
    );
    assert_eq!(
        approval["lasting_scope"],
        json!({
            "grant": {"folder": elsewhere.path().to_str().unwrap()}
        })
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let decided = decide_approval(&mut local.socket, approval_id, true, false).await;
    assert_eq!(decided["status"], "allowed");
    answer_next_action(&mut local.device, "wrote").await;
    assert_eq!(
        wait_run(&mut local.socket, third).await["status"],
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
async fn a_hosted_run_never_asks_for_a_folder() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let work = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let cwd = work.path().to_string_lossy().into_owned();
    let outside = elsewhere.path().join("out.txt");
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "write_file",
            json!({"path": outside.to_string_lossy(), "content": "x"}),
        ),
        text("done"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    // A Hosted Computer works only in its Workspace: a run that names a
    // host directory fails before it starts, and never asks for a folder.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "write".to_owned(),
            file: None,
            cwd: Some(cwd),
            cwd_writable: Some(true),
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
        }),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
            if message.contains("works only in its Workspace")),
        "{refused:?}"
    );
    assert!(
        approvals_in(&mut socket, None).await.is_empty(),
        "a Hosted Computer never asks for a folder"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restored_run_keeps_its_directory_as_a_write_root() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let first = crate::start(home, 0).await.unwrap();
    let invite = String::new();
    let work = tempfile::tempdir().unwrap();
    let cwd = work.path().to_string_lossy().into_owned();
    let mut local = local_bot(
        &first,
        &invite,
        vec![
            tool("write_file", json!({"path": "in.txt", "content": "one"})),
            text("done"),
        ],
    )
    .await;
    let run = run_of(&submit_in(&mut local.socket, local.chat, "write", &cwd).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();

    // The Space stops while the run still waits for its answer; the
    // Computer's channel goes with it.
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    let root = first.server_home();
    first.shutdown().await;

    let second = crate::start(test_home(&root), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    assert_eq!(
        wait_status(&mut socket, run, "waiting").await["status"],
        "waiting",
        "the run waits where the record left it"
    );
    // The replay projects the run's directory onto the card again.
    let restored = approval_for_run(&mut socket, run).await;
    assert_eq!(
        restored["cwd"],
        json!(cwd),
        "the restored card still names the directory: {restored}"
    );
    let mut device = connect_computer(&second, &local.machine, local.computer).await;
    wait_online(&mut socket, local.computer).await;

    let decided = decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(decided["status"], "allowed");
    let (action, working_dir, access) = answer_next_action_with_access(&mut device, "wrote").await;
    assert_eq!(
        action,
        WireAction::WriteFile {
            path: "in.txt".to_owned(),
            content: "one".to_owned()
        }
    );
    assert_eq!(working_dir.as_deref(), Some(cwd.as_str()));
    assert!(
        access.write_roots.iter().any(|root| root == &cwd),
        "the restored run still writes in the directory it began in: {:?}",
        access.write_roots
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    device.close(None).await.unwrap();
    local.provider_task.abort();
    socket.close(None).await.unwrap();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_keeps_the_access_it_started_with() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool(
                "write_file",
                json!({"path": "/tmp/outside.txt", "content": "one"}),
            ),
            text("first done"),
            tool(
                "write_file",
                json!({"path": "/tmp/outside.txt", "content": "two"}),
            ),
            text("second done"),
        ],
    )
    .await;
    // The run starts with the owner's grants.
    command(
        &mut local.socket,
        Id::new(),
        bot_update(
            local.bot,
            None,
            Some(vec!["/data/shared".to_owned()]),
            None,
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "write", None).await);
    let access = run_access_event(&running, run).await;
    assert_eq!(access.data["full_access"], json!(false));
    assert_eq!(access.data["grants"], json!(["/data/shared"]));
    let approval = approval_for_run(&mut local.socket, run).await;
    assert_eq!(approval["reason"], "grant");
    let approval: Id = serde_json::from_value(approval["approval"].clone()).unwrap();

    // The owner changes the Bot while the run waits: full access on and
    // the grants gone. The run keeps what it began with.
    let changed = command(
        &mut local.socket,
        Id::new(),
        bot_update(local.bot, Some(true), Some(Vec::new()), None, None),
    )
    .await;
    assert_eq!(changed["full_access"], json!(true));
    assert_eq!(changed["grants"], json!([]));

    let decided = decide_approval(&mut local.socket, approval, true, false).await;
    assert_eq!(decided["status"], "allowed");
    let (action, working_dir, access) =
        answer_next_action_with_access(&mut local.device, "wrote").await;
    assert_eq!(
        action,
        WireAction::WriteFile {
            path: "/tmp/outside.txt".to_owned(),
            content: "one".to_owned()
        }
    );
    assert_eq!(working_dir, None);
    assert_eq!(
        access,
        neha_computer::channel::AccessFrame {
            // Every Local Action carries the Bot's current lists: the owner
            // cleared the grants while this run waited.
            current_grants: Some(Vec::new()),
            current_read_grants: Some(Vec::new()),
            full_access: false,
            // The pinned grant, then the one-time grant that answers the
            // card for the action the User allowed.
            write_roots: vec!["/data/shared".to_owned(), "/tmp".to_owned()],
            read_roots: Vec::new(),
        },
        "a waiting run executes with the access it started with"
    );
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );

    // A run that starts after the change uses the new access.
    let second = run_of(&submit(&mut local.socket, local.chat, "write again", None).await);
    let (_, _, access) = answer_next_action_with_access(&mut local.device, "wrote").await;
    assert_eq!(
        access,
        neha_computer::channel::AccessFrame {
            current_grants: Some(Vec::new()),
            current_read_grants: Some(Vec::new()),
            full_access: true,
            write_roots: Vec::new(),
            read_roots: Vec::new(),
        },
        "the next run starts with the Bot's current access"
    );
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
async fn a_restored_run_replays_its_pinned_access() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let first = crate::start(home, 0).await.unwrap();
    let invite = String::new();
    let mut local = local_bot(
        &first,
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
        bot_update(
            local.bot,
            None,
            Some(vec!["/data/shared".to_owned()]),
            None,
            None,
        ),
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "write", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();
    // The Bot turns full access on while the run waits, and the Space
    // stops before the User answers.
    command(
        &mut local.socket,
        Id::new(),
        bot_update(local.bot, Some(true), None, None, None),
    )
    .await;
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    let root = first.server_home();
    first.shutdown().await;

    let second = crate::start(test_home(&root), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    assert_eq!(
        wait_status(&mut socket, run, "waiting").await["status"],
        "waiting",
        "the run waits where the record left it"
    );
    // The replay restores the pinned access, not today's Bot.
    let restored = run_access_event(&second, run).await;
    assert_eq!(restored.data["full_access"], json!(false));
    assert_eq!(restored.data["grants"], json!(["/data/shared"]));
    let shown = command(
        &mut socket,
        Id::new(),
        CommandCall::BotShow { bot: local.bot },
    )
    .await;
    assert_eq!(shown["bot"]["full_access"], json!(true));

    let mut device = connect_computer(&second, &local.machine, local.computer).await;
    wait_online(&mut socket, local.computer).await;
    let decided = decide_approval(&mut socket, approval, true, false).await;
    assert_eq!(decided["status"], "allowed");
    let (_, _, access) = answer_next_action_with_access(&mut device, "wrote").await;
    assert_eq!(
        access,
        neha_computer::channel::AccessFrame {
            current_grants: Some(vec!["/data/shared".to_owned()]),
            current_read_grants: Some(Vec::new()),
            full_access: false,
            write_roots: vec!["/data/shared".to_owned(), "/tmp".to_owned()],
            read_roots: Vec::new(),
        },
        "a restored run keeps the access it started with"
    );
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    device.close(None).await.unwrap();
    local.provider_task.abort();
    socket.close(None).await.unwrap();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoke_waits_for_the_run_start_it_races() {
    let (_dir, running, invite) = running().await;
    let (socket, token) = admin(&running, &invite).await;
    let mut local = local_bot_with(
        &running,
        socket,
        token.clone(),
        machine_token_n(40),
        vec![text("one"), text("two")],
    )
    .await;
    let bot = local.bot;
    // The run begins with a grant the owner takes away while it starts.
    command(
        &mut local.socket,
        Id::new(),
        bot_update(bot, None, Some(vec!["/data/shared".to_owned()]), None, None),
    )
    .await;

    // The pump reads the access, then pauses before recording the start.
    let (reached, release) = neha_space::test_support::server::pause_start_for_test(bot);
    let first = run_of(&submit(&mut local.socket, local.chat, "one", None).await);
    reached.notified().await;

    // The revoke arrives while the start holds the Bot's admit lock: it
    // must queue behind the start instead of recording first.
    let mut revoke_socket = open_socket(&running, &token).await;
    let revoke = tokio::spawn(async move {
        try_command(
            &mut revoke_socket,
            Id::new(),
            bot_update(bot, None, None, None, Some("/data/shared")),
        )
        .await
    });
    loop {
        if neha_space::test_support::server::admit_waiters(bot) > 0 {
            break;
        }
        assert!(
            !revoke.is_finished(),
            "the revoke must wait for the run start, not run beside it"
        );
        tokio::task::yield_now().await;
    }
    release.notify_one();
    let revoked = revoke.await.unwrap();
    assert!(revoked.is_ok(), "{revoked:?}");
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // The start recorded the access it read before the revoke, and the
    // record's order puts the start first.
    let access = run_access_event(&running, first).await;
    assert_eq!(access.data["grants"], json!(["/data/shared"]));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let revoked_event = events
        .iter()
        .rfind(|event| event.kind == EventKind::BotUpdated)
        .expect("the revoke is recorded");
    assert_eq!(revoked_event.data["grants"], json!([]));
    assert!(
        access.seq < revoked_event.seq,
        "the run start is recorded before the revoke it raced"
    );

    // A run that starts after the revoke cannot recover the grant.
    let second = run_of(&submit(&mut local.socket, local.chat, "two", None).await);
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    let access = run_access_event(&running, second).await;
    assert_eq!(
        access.data["grants"],
        json!([]),
        "a later run pins the revoked access"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsafe_folder_cannot_become_a_lasting_grant() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("first done"),
            tool(
                "write_file",
                json!({"path": "/var/tmp/escape/../escaped.txt", "content": "x"}),
            ),
            text("second done"),
        ],
    )
    .await;
    // Answer the Computer's first use, so the next card judges only its
    // own folder.
    let first = run_of(&submit(&mut local.socket, local.chat, "first", None).await);
    let approval = approval_for_run(&mut local.socket, first).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, true, false).await;
    answer_next_action(&mut local.device, "/home/ada").await;
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // A write whose parent climbs with `..` still asks, but its folder
    // cannot become a grant: the card offers no Always allow.
    let second = run_of(&submit(&mut local.socket, local.chat, "write", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "grant");
    assert!(
        approval["grant_folder"]
            .as_str()
            .is_some_and(|folder| folder.contains("..")),
        "the card names the folding parent: {approval}"
    );
    assert!(
        approval["lasting_scope"].is_null(),
        "an unsafe folder offers no Always allow: {approval}"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    let refused = try_command(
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
        matches!(
            refused,
            Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("cannot become lasting")
        ),
        "{refused:?}"
    );
    // The refused answer recorded nothing: the run still waits and no
    // grant was written.
    assert_eq!(
        wait_status(&mut local.socket, second, "waiting").await["status"],
        "waiting"
    );
    let shown = command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotShow { bot: local.bot },
    )
    .await;
    assert_eq!(shown["bot"]["grants"], json!([]));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::BotUpdated),
        "a refused lasting answer records no grant"
    );

    // The one action may still be allowed.
    decide_approval(&mut local.socket, approval_id, true, false).await;
    answer_next_action(&mut local.device, "wrote").await;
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
async fn a_bot_update_adds_and_removes_grants_atomically() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // Grants belong to a Local Computer; a Hosted Bot has none to change.
    // The machine greets first, so its access capability is known.
    let (_computer, _device) = paired_computer_online(&mut socket, &running).await;
    let created = command(
        &mut socket,
        Id::new(),
        add_bot_on("Scout", Some(BotComputer::Local)),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let add = |grant: &str| bot_update(bot, None, None, Some(grant), None);
    let remove = |grant: &str| bot_update(bot, None, None, None, Some(grant));

    // An add joins the current list; the stored spelling is normalized.
    let added = command(&mut socket, Id::new(), add("/data/shared")).await;
    assert_eq!(added["grants"], json!(["/data/shared"]));
    let folded = command(&mut socket, Id::new(), add("/data//team/./notes")).await;
    assert_eq!(
        folded["grants"],
        json!(["/data/shared", "/data/team/notes"])
    );

    // Adding a grant the Bot already has, and removing one it lacks, are
    // refused where the whole list would otherwise be written.
    let duplicate = try_command(&mut socket, Id::new(), add("/data/shared")).await;
    assert!(
        matches!(
            duplicate,
            Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("already has a grant")
        ),
        "{duplicate:?}"
    );
    let missing = try_command(&mut socket, Id::new(), remove("/data/never")).await;
    assert!(
        matches!(
            missing,
            Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("has no grant")
        ),
        "{missing:?}"
    );
    // A replacement and a one-grant change cannot share one command.
    let mixed = try_command(
        &mut socket,
        Id::new(),
        bot_update(
            bot,
            None,
            Some(vec!["/data/replaced".to_owned()]),
            Some("/data/added"),
            None,
        ),
    )
    .await;
    assert!(
        matches!(mixed, Err((ErrorCode::InvalidArgument, _))),
        "{mixed:?}"
    );

    // A remove takes exactly the folder it names, and the record still
    // holds the complete list in the event's existing shape.
    let removed = command(&mut socket, Id::new(), remove("/data/shared")).await;
    assert_eq!(removed["grants"], json!(["/data/team/notes"]));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let updates: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::BotUpdated)
        .collect();
    assert_eq!(updates.len(), 3, "each accepted change records one event");
    for event in updates {
        let data = event.data.as_object().expect("an object");
        assert!(
            data.keys()
                .all(|key| ["bot", "full_access", "grants"].contains(&key.as_str())),
            "the event keeps its shape: {data:?}"
        );
        assert!(
            data.get("grants").is_some_and(Value::is_array),
            "the event writes the complete list: {data:?}"
        );
    }
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["grants"], json!(["/data/team/notes"]));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_working_directory_needs_the_requests_write_authorization() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (chat, _computer, _machine, _device) = paired_queued_bot(
        &mut socket,
        &running,
        machine_token_n(97),
        "http://127.0.0.1:1/v1".to_owned(),
    )
    .await;
    let before = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .len();

    // A Client written before the field existed sends the directory and no
    // authorization; a request that says the directory is not writable
    // cannot be honored either. Both are refused before any run exists.
    for consent in [None, Some(false)] {
        let refused = try_command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat,
                text: "work in the folder".to_owned(),
                file: None,
                cwd: Some("/var/tmp/legacy-logs /.".to_owned()),
                cwd_writable: consent,
                mentions: Vec::new(),
                all_bots: false,
                reply_to: None,
                in_flight_mode: None,
                app_context: Vec::new(),
            }),
        )
        .await;
        assert!(
            matches!(
                refused,
                Err((ErrorCode::InvalidArgument, ref message))
                    if message.contains("cwd_writable")
            ),
            "{refused:?}"
        );
    }
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(events.len(), before, "a refused request records no run");
    let messages = command(
        &mut socket,
        Id::new(),
        CommandCall::ChatRead { chat, from: None },
    )
    .await;
    assert_eq!(messages, json!([]), "a refused request adds no Message");

    // This build's Client names the directory and its authorization; the
    // record keeps both, so a restore knows what the run may write.
    let accepted = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "work in the folder".to_owned(),
            file: None,
            cwd: Some("/var/tmp/legacy-logs /.".to_owned()),
            cwd_writable: Some(true),
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
        }),
    )
    .await;
    let run = run_of(&accepted);
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let context = events
        .iter()
        .find(|event| event.kind == EventKind::RunContext && event.data["run"] == json!(run))
        .expect("the accepted run records its directory");
    assert_eq!(context.data["working_dir"], json!("/var/tmp/legacy-logs "));
    assert_eq!(context.data["writable"], json!(true));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_directory_is_a_write_root_for_one_run_only() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf one"})),
            text("one done"),
            tool("shell", json!({"command": "printf two"})),
            text("two done"),
        ],
    )
    .await;
    let cwd = "/var/tmp/neha-one-run ";
    let spelling = "/var/tmp/neha-one-run /.";

    // The first use asks; the directory is a write root for this run.
    let first = run_of(&submit_in(&mut local.socket, local.chat, "one", spelling).await);
    allow_first_use(&mut local.socket, local.chat).await;
    let (action, working_dir, access) =
        answer_next_action_with_access(&mut local.device, "one").await;
    assert!(matches!(action, WireAction::Shell { .. }));
    assert_eq!(working_dir.as_deref(), Some(cwd));
    assert_eq!(access.write_roots, vec![cwd.to_owned()]);
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // A later run that names no directory inherits no write root.
    let second = run_of(&submit(&mut local.socket, local.chat, "two", None).await);
    let (_, working_dir, access) = answer_next_action_with_access(&mut local.device, "two").await;
    assert_eq!(working_dir, None);
    assert!(
        access.write_roots.is_empty(),
        "a run's directory belongs to the run that named it"
    );
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    let shown = show_run(&mut local.socket, second).await;
    assert_eq!(shown["cwd"], json!(null));

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_directory_that_ends_in_a_space_keeps_its_identity() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf first"})),
            text("first done"),
            tool("write_file", json!({"path": "notes.txt", "content": "x"})),
            text("rule done"),
            tool("write_file", json!({"path": "notes.txt", "content": "y"})),
            text("folder done"),
        ],
    )
    .await;
    let spaced = "/var/tmp/neha-cwd-logs ";
    // The raw spelling keeps the space inside the string while the User
    // types it: the Space trims the boundary once and folds the `.` away,
    // so the recorded directory is the one whose name ends in a space.
    let spelling = "/var/tmp/neha-cwd-logs /.";

    // Answer the Computer's first use on a harmless shell command.
    let first = run_of(&submit(&mut local.socket, local.chat, "first", None).await);
    allow_first_use(&mut local.socket, local.chat).await;
    let action = answer_next_action(&mut local.device, "first").await;
    assert!(matches!(action, WireAction::Shell { .. }));
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    // An Ask rule for the recorded directory must match a relative path
    // the run resolves against it, and the card must show that target.
    let rule = command(
        &mut local.socket,
        Id::new(),
        add_rule(
            local.bot,
            neha::record::RuleEffect::Ask,
            "write_file",
            None,
            Some(spelling),
        ),
    )
    .await;
    let rule_id: Id = serde_json::from_value(rule["rule"].clone()).unwrap();
    let ruled = run_of(&submit_in(&mut local.socket, local.chat, "write notes", spelling).await);
    let approval = approval_for_run(&mut local.socket, ruled).await;
    assert_eq!(approval["reason"], "rule", "{approval}");
    assert_eq!(approval["cwd"], json!(spaced), "{approval}");
    let summary = approval["summary"].as_str().unwrap_or_default();
    assert!(
        summary.contains("/var/tmp/neha-cwd-logs /notes.txt"),
        "the card shows the directory the run works in: {summary}"
    );

    // The Ask rule is hit before the daemon is sent the action: no step
    // and no action is recorded while the run waits.
    {
        let state = running.test_fields().state.read().unwrap();
        let run = state.runs.get(&ruled).expect("the run exists");
        assert_eq!(run.status, neha_space::state::RunStatus::Waiting);
        assert!(
            run.steps.is_empty() && run.actions.is_empty(),
            "an action the User must answer is not sent to the Computer"
        );
    }

    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, true, false).await;
    let (action, working_dir, access) =
        answer_next_action_with_access(&mut local.device, "wrote").await;
    assert!(
        matches!(&action, WireAction::WriteFile { path, .. } if path == "notes.txt"),
        "{action:?}"
    );
    assert_eq!(working_dir.as_deref(), Some(spaced));
    assert_eq!(
        access.write_roots,
        vec![spaced.to_owned()],
        "the daemon receives the directory name exactly as recorded"
    );
    assert_eq!(
        wait_run(&mut local.socket, ruled).await["status"],
        "succeeded"
    );

    // A relative write in that recorded directory needs no folder card:
    // the directory is a write root for the run, and trimming it would ask
    // for the folder next to it instead.
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::RuleRemove { rule: rule_id },
    )
    .await;
    let folder =
        run_of(&submit_in(&mut local.socket, local.chat, "write more notes", spelling).await);
    let (action, working_dir, access) =
        answer_next_action_with_access(&mut local.device, "wrote").await;
    assert!(
        matches!(&action, WireAction::WriteFile { path, .. } if path == "notes.txt"),
        "{action:?}"
    );
    assert_eq!(working_dir.as_deref(), Some(spaced));
    assert_eq!(access.write_roots, vec![spaced.to_owned()]);
    // The hot projection applies deltas after the action was already sent,
    // so a loaded machine can answer the action before the Run is visible
    // here. Wait for the projection instead of indexing it immediately.
    let mut seen = false;
    for _ in 0..300 {
        {
            let state = running.test_fields().state.read().unwrap();
            if let Some(run) = state.runs.get(&folder) {
                assert!(
                    run.approval.is_none(),
                    "a write in the run's directory asks no card"
                );
                seen = true;
            }
        }
        if seen {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(seen, "run {folder} never reached the hot projection");
    assert_eq!(
        wait_run(&mut local.socket, folder).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_grant_name_that_ends_in_a_space_survives_the_grant_table() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // Grants belong to a Local Computer; a Hosted Bot has none to change.
    // The machine greets first, so its access capability is known.
    let (_computer, _device) = paired_computer_online(&mut socket, &running).await;
    let created = command(
        &mut socket,
        Id::new(),
        add_bot_on("Scout", Some(BotComputer::Local)),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let add = |grant: &str| bot_update(bot, None, None, Some(grant), None);

    // `logs` and `logs ` are two folders: a fold keeps them apart, and a
    // grant that ends in a space keeps its name when another is added.
    let folded = command(&mut socket, Id::new(), add("/data/logs/")).await;
    assert_eq!(folded["grants"], json!(["/data/logs"]));
    let spaced = command(&mut socket, Id::new(), add("/data/logs ")).await;
    assert_eq!(spaced["grants"], json!(["/data/logs", "/data/logs "]));
    let both = command(&mut socket, Id::new(), add("/data/archive")).await;
    assert_eq!(
        both["grants"],
        json!(["/data/archive", "/data/logs", "/data/logs "])
    );

    // A remove drops exactly the named folder, and the event keeps both
    // of the remaining names exactly.
    let removed = command(
        &mut socket,
        Id::new(),
        bot_update(bot, None, None, None, Some("/data/logs ")),
    )
    .await;
    assert_eq!(removed["grants"], json!(["/data/archive", "/data/logs"]));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let last = events
        .iter()
        .rfind(|event| event.kind == EventKind::BotUpdated)
        .expect("the update is recorded");
    assert_eq!(last.data["grants"], json!(["/data/archive", "/data/logs"]));

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_bot_updates_do_not_lose_each_other() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    // Grants belong to a Local Computer; a Hosted Bot has none to change.
    // The machine greets first, so its access capability is known.
    let (_computer, _device) = paired_computer_online(&mut socket, &running).await;
    let created = command(
        &mut socket,
        Id::new(),
        add_bot_on("Scout", Some(BotComputer::Local)),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    // Four commands from four connections arrive together; every grant
    // must survive, because each add joins the list the Space holds.
    let mut sockets = Vec::new();
    for _ in 0..4 {
        sockets.push(open_socket(&running, &token).await);
    }
    let mut pending = Vec::new();
    for (position, connection) in sockets.iter_mut().enumerate() {
        let grant = format!("/data/folder-{position}");
        pending.push(try_command(
            connection,
            Id::new(),
            bot_update(bot, None, None, Some(&grant), None),
        ));
    }
    let outcomes = futures_util::future::join_all(pending).await;
    for outcome in outcomes {
        assert!(outcome.is_ok(), "{outcome:?}");
    }
    let listed = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let mut grants: Vec<String> = listed["bot"]["grants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|grant| grant.as_str().unwrap().to_owned())
        .collect();
    grants.sort();
    assert_eq!(
        grants,
        vec![
            "/data/folder-0".to_owned(),
            "/data/folder-1".to_owned(),
            "/data/folder-2".to_owned(),
            "/data/folder-3".to_owned(),
        ]
    );

    // An add and a remove that arrive together keep the other grants too.
    let mut adding = open_socket(&running, &token).await;
    let mut removing = open_socket(&running, &token).await;
    let (added, removed) = tokio::join!(
        try_command(
            &mut adding,
            Id::new(),
            bot_update(bot, None, None, Some("/data/added"), None)
        ),
        try_command(
            &mut removing,
            Id::new(),
            bot_update(bot, None, None, None, Some("/data/folder-0"))
        )
    );
    assert!(added.is_ok(), "{added:?}");
    assert!(removed.is_ok(), "{removed:?}");
    let listed = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    let grants = listed["bot"]["grants"].clone();
    assert!(
        grants.as_array().unwrap().contains(&json!("/data/added")),
        "the add survives the remove: {grants}"
    );
    assert!(
        !grants
            .as_array()
            .unwrap()
            .contains(&json!("/data/folder-0")),
        "the remove survives the add: {grants}"
    );
    for kept in ["/data/folder-1", "/data/folder-2", "/data/folder-3"] {
        assert!(
            grants.as_array().unwrap().contains(&json!(kept)),
            "{kept} survives: {grants}"
        );
    }

    for mut connection in sockets {
        connection.close(None).await.unwrap();
    }
    adding.close(None).await.unwrap();
    removing.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runs_directory_is_normalized_and_cannot_climb() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = fake_provider().await;
    let (chat, _computer, _machine, _device) =
        paired_queued_bot(&mut socket, &running, machine_token_n(98), base).await;
    let send = |cwd: Option<&str>| {
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "where".to_owned(),
            file: None,
            cwd_writable: cwd.is_some().then_some(true),
            cwd: cwd.map(ToOwned::to_owned),
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
        })
    };

    // A `..` component, a relative path, and a NUL name no directory the
    // Space can grant as the run's write root.
    for refused in ["/tmp/../etc", "relative/dir", "/tmp/dir\u{0}"] {
        let outcome = try_command(&mut socket, Id::new(), send(Some(refused))).await;
        assert!(
            matches!(outcome, Err((ErrorCode::InvalidArgument, _))),
            "{refused:?}: {outcome:?}"
        );
    }

    // An accepted directory is recorded in its one lexical form, so the
    // User sees the directory the run actually works in.
    let queued = command(&mut socket, Id::new(), send(Some("/tmp//run/./dir"))).await;
    assert_eq!(
        queued["cwd"],
        json!("/tmp/run/dir"),
        "the command names the granted directory"
    );
    let run = run_of(&queued);
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["cwd"], json!("/tmp/run/dir"));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let context = events
        .iter()
        .find(|event| event.kind == EventKind::RunContext && event.data["run"] == json!(run))
        .expect("the run records its directory");
    assert_eq!(context.data["working_dir"], json!("/tmp/run/dir"));

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_update_sets_full_access_and_grants_for_its_owner() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (_computer, _device) = paired_computer_online(&mut socket, &running).await;
    let created = command(
        &mut socket,
        Id::new(),
        add_bot_on("Scout", Some(BotComputer::Local)),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let command_id = Id::new();
    let update = CommandCall::BotUpdate(neha::surface::BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot,
        name: None,
        reset_model: false,
        reset_thinking: false,
        full_access: Some(true),
        full_access_consent: Some(neha::record::FULL_ACCESS_CONSENT_VERSION),
        grants: Some(vec!["/data/shared".to_owned(), "/data/team".to_owned()]),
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
    });
    let first = command(&mut socket, command_id, update.clone()).await;
    assert_eq!(first["full_access"], json!(true));
    assert_eq!(first["grants"], json!(["/data/shared", "/data/team"]));
    assert!(
        first["user"].is_string(),
        "the result names the User it belongs to"
    );
    // The answer that widens access is versioned in the record, so an old
    // record can never restore full access by itself.
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let widened = events
        .iter()
        .find(|event| event.kind == EventKind::BotUpdated)
        .expect("the update is recorded");
    assert_eq!(
        widened.data["full_access_version"],
        json!(neha::record::FULL_ACCESS_CONSENT_VERSION)
    );
    let retried = command(&mut socket, command_id, update).await;
    assert_eq!(
        first["id"], retried["id"],
        "a retry replays the confirmation"
    );

    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: Some(vec!["relative/folder".to_owned()]),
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
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "a relative grant is refused: {refused:?}"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["full_access"], json!(true));

    // The versioned answer replays: a restart keeps full access on.
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(
        shown["bot"]["full_access"],
        json!(true),
        "a versioned full-access answer replays"
    );
    assert_eq!(
        shown["bot"]["grants"],
        json!(["/data/shared", "/data/team"])
    );
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_full_access_on_needs_the_current_answer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // Full access applies to a Local Computer; a Hosted Bot has only its
    // Workspace and refuses the update before the answer is considered.
    // The machine greets first, so its access capability is known.
    let (_computer, _device) = paired_computer_online(&mut socket, &running).await;
    let created = command(
        &mut socket,
        Id::new(),
        add_bot_on("Scout", Some(BotComputer::Local)),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let request = |consent: Option<u16>| {
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: Some(true),
            full_access_consent: consent,
            grants: None,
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
        })
    };

    // A request without the answer - what a CLI written before the answer
    // was versioned sends - cannot widen access.
    let refused = try_command(&mut socket, Id::new(), request(None)).await;
    assert!(
        matches!(
            refused,
            Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("current answer")
        ),
        "{refused:?}"
    );
    // An answer this build does not know cannot widen it either.
    let stale = try_command(
        &mut socket,
        Id::new(),
        request(Some(neha::record::FULL_ACCESS_CONSENT_VERSION + 1)),
    )
    .await;
    assert!(
        matches!(stale, Err((ErrorCode::InvalidArgument, _))),
        "{stale:?}"
    );
    // Neither refusal recorded anything or changed the Bot.
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["full_access"], json!(false));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::BotUpdated),
        "a refused request records no Bot update"
    );

    // The current answer is recorded and turns full access on.
    let on = command(
        &mut socket,
        Id::new(),
        request(Some(neha::record::FULL_ACCESS_CONSENT_VERSION)),
    )
    .await;
    assert_eq!(on["full_access"], json!(true));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let widened = events
        .iter()
        .rfind(|event| event.kind == EventKind::BotUpdated)
        .expect("the answer is recorded");
    assert_eq!(
        widened.data["full_access_version"],
        json!(neha::record::FULL_ACCESS_CONSENT_VERSION)
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_grant_is_recorded_apart_from_write_grants() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(&running, &invite, vec![text("hi")]).await;
    let update = |read_grants: Option<Vec<String>>,
                  read_add: Option<String>,
                  read_remove: Option<String>| {
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot: local.bot,
            name: None,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            grant_remove: None,
            read_grants,
            read_grant_add: read_add,
            read_grant_remove: read_remove,
            model: None,
            thinking: None,
            response_mode: None,
            manage_bots: None,
            instructions: None,
            clear_instructions: false,
            computer: None,
        })
    };

    // A read-only grant is its own list: the Bot may read the folder and the
    // write list stays empty.
    let added = command(
        &mut local.socket,
        Id::new(),
        update(None, Some("/tmp/library".to_owned()), None),
    )
    .await;
    assert_eq!(added["read_grants"], json!(["/tmp/library"]));
    assert_eq!(added["grants"], json!([]));

    // The same folder cannot be both writable and read-only, in either
    // direction, so a client cannot silently widen a read grant.
    let write_add = CommandCall::BotUpdate(BotUpdate {
        description: None,
        clear_description: false,
        picture: None,
        bot: local.bot,
        name: None,
        reset_model: false,
        reset_thinking: false,
        full_access: None,
        full_access_consent: None,
        grants: None,
        grant_add: Some("/tmp/library".to_owned()),
        grant_remove: None,
        read_grants: None,
        read_grant_add: None,
        read_grant_remove: None,
        model: None,
        thinking: None,
        response_mode: None,
        manage_bots: None,
        instructions: None,
        clear_instructions: false,
        computer: None,
    });
    let refused = try_command(&mut local.socket, Id::new(), write_add).await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("only read")),
        "{refused:?}"
    );

    // Removing it leaves no read-only grant and keeps the rest.
    let removed = command(
        &mut local.socket,
        Id::new(),
        update(None, None, Some("/tmp/library".to_owned())),
    )
    .await;
    assert_eq!(removed["read_grants"], json!([]));

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_renames_its_bot() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let update = |name: Option<String>| {
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name,
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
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
        })
    };

    // The Space trims the name, exactly as `bot create` trims one.
    let command_id = Id::new();
    let renamed = command(
        &mut socket,
        command_id,
        update(Some("  Pathfinder  ".to_owned())),
    )
    .await;
    assert_eq!(renamed["id"], json!(bot));
    assert_eq!(renamed["name"], json!("Pathfinder"));
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["name"], json!("Pathfinder"));

    // The rename is one event of its own and changes nothing else.
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let renames: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::BotRenamed)
        .collect();
    assert_eq!(renames.len(), 1, "the rename is recorded once");
    assert_eq!(
        renames[0].data,
        json!({"bot": bot, "name": "Pathfinder"}),
        "a rename names its Bot and new name"
    );
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::BotUpdated),
        "a rename records no access update"
    );

    // A retried command replays its confirmation and records nothing.
    let last = running.test_fields().store.last_seq().await.unwrap();
    let retried = command(
        &mut socket,
        command_id,
        update(Some("  Pathfinder  ".to_owned())),
    )
    .await;
    assert_eq!(retried, renamed);
    assert_eq!(running.test_fields().store.last_seq().await.unwrap(), last);

    // A name is required: a blank one is refused and records nothing.
    let blank = try_command(&mut socket, Id::new(), update(Some("   ".to_owned()))).await;
    assert!(
        matches!(blank, Err((ErrorCode::InvalidArgument, ref message)) if message.contains("needs a name")),
        "{blank:?}"
    );
    assert_eq!(running.test_fields().store.last_seq().await.unwrap(), last);

    // A rename and a selection change in one command record both events.
    let combined = command(
        &mut socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: Some("Pathfinder II".to_owned()),
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
            grant_add: None,
            read_grants: None,
            read_grant_add: None,
            read_grant_remove: None,
            grant_remove: None,
            model: None,
            thinking: Some(ThinkingLevel::Low),
            response_mode: None,
            manage_bots: None,

            instructions: None,
            clear_instructions: false,
            computer: None,
        }),
    )
    .await;
    assert_eq!(combined["name"], json!("Pathfinder II"));
    assert_eq!(combined["thinking"], json!("low"));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::BotRenamed)
            .count(),
        2,
        "a combined update records its rename as its own event"
    );
    let updates: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::BotUpdated)
        .collect();
    assert_eq!(updates.len(), 1, "the selection change is one update");
    assert_eq!(
        updates[0].data,
        json!({"bot": bot, "thinking": "low"}),
        "the update event carries only its own change"
    );

    // A rename replays from the record after a restart.
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(
        shown["bot"]["name"],
        json!("Pathfinder II"),
        "the record replays the renamed Bot"
    );
    assert_eq!(shown["bot"]["thinking"], json!("low"));
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_bots_owner_renames_it() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    let grace_token = add_joined_account(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace_token).await;

    // Another account cannot rename a Bot it does not own, and nothing is
    // recorded for the refusal.
    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut grace_socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot,
            name: Some("Hijacked".to_owned()),
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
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
    assert!(
        matches!(refused, Err((ErrorCode::NotFound, _))),
        "a Bot the account does not own is not found: {refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["name"], json!("Scout"));

    // The same account renames the Bot it does own.
    let created = command(&mut grace_socket, Id::new(), add_bot("Helper", None)).await;
    let helper: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let renamed = command(
        &mut grace_socket,
        Id::new(),
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            picture: None,
            bot: helper,
            name: Some("Reader".to_owned()),
            reset_model: false,
            reset_thinking: false,
            full_access: None,
            full_access_consent: None,
            grants: None,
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
    assert_eq!(renamed["name"], json!("Reader"));

    grace_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_bot_refuses_file_access_changes() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    // The answer a Local Computer needs is sent too: this Bot is Hosted,
    // so the refusal must name the Computer rather than the answer.
    let refused = try_command(
        &mut socket,
        Id::new(),
        bot_update(bot, Some(true), None, None, None),
    )
    .await;
    match refused {
        Err((ErrorCode::InvalidArgument, message)) => assert!(
            message.contains("Hosted Computer works only in its Workspace"),
            "{message}"
        ),
        other => panic!("a Hosted Bot has no file access to change: {other:?}"),
    }
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn windows_actions_refresh_persistent_grants_during_a_run() {
    let (_dir, running, invite) = running().await;
    let (socket, token) = admin(&running, &invite).await;
    let grant = r"C:\Shared";
    let cwd = r"C:\Work";
    let mut local = local_bot_with_access(
        &running,
        socket,
        token,
        machine_token_n(97),
        vec![
            tool("write_file", json!({"path": "one.txt", "content": "1"})),
            tool(
                "write_file",
                json!({"path": r"C:\Once\two.txt", "content": "2"}),
            ),
            text("done"),
        ],
        windows_access(true, true),
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        bot_update(local.bot, None, None, Some(grant), None),
    )
    .await;
    let run = run_of(&submit_in(&mut local.socket, local.chat, "write", cwd).await);
    let first = approval_for_run(&mut local.socket, run).await;
    let approval = serde_json::from_value(first["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    let (_, _, first) = answer_next_action_with_access(&mut local.device, "wrote").await;
    assert_eq!(first.current_grants, Some(vec![grant.to_owned()]));

    let once = approval_for_run(&mut local.socket, run).await;
    assert_eq!(once["reason"], "grant");
    // File transfers on the same channel carry no persistent-grant update.
    let link = running.test_fields().links.link(local.computer).unwrap();
    let delivery = neha_computer::channel::AccessFrame::default();
    tokio::join!(
        async {
            link.read(100, local.bot, "one.txt", None, &delivery).await;
            link.write(101, local.bot, "copy.txt", Vec::new(), &delivery)
                .await;
        },
        async {
            for _ in 0..2 {
                let (id, access) = match next_host_frame(&mut local.device).await {
                    HostFrame::Read { id, access, .. } | HostFrame::Write { id, access, .. } => {
                        (id, access)
                    }
                    other => panic!("expected a File transfer, got {other:?}"),
                };
                assert_eq!(access.current_grants, None);
                send_device(
                    &mut local.device,
                    DeviceFrame::Bytes {
                        id,
                        bytes: String::new(),
                    },
                )
                .await;
            }
        }
    );
    let approval = serde_json::from_value(once["approval"].clone()).unwrap();
    command(
        &mut local.socket,
        Id::new(),
        bot_update(local.bot, None, None, None, Some(grant)),
    )
    .await;
    decide_approval(&mut local.socket, approval, true, false).await;
    let (_, _, second) = answer_next_action_with_access(&mut local.device, "wrote").await;
    assert_eq!(second.write_roots, [grant, cwd, r"C:\Once"]);
    assert_eq!(second.current_grants, Some(Vec::new()));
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
async fn a_managed_windows_computer_refuses_cwd_without_grant_cards() {
    let (_dir, running, invite) = running().await;
    let (socket, token) = admin(&running, &invite).await;
    let mut local = local_bot_with_access(
        &running,
        socket,
        token,
        machine_token_n(91),
        vec![
            tool(
                "write_file",
                json!({"path": r"C:\Outside\file.txt", "content": "x"}),
            ),
            text("unused"),
        ],
        windows_access(false, false),
    )
    .await;

    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut local.socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: local.chat,
            text: "work elsewhere".to_owned(),
            file: None,
            cwd: Some(r"C:\Repo".to_owned()),
            cwd_writable: Some(true),
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
        }),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, ref message))
            if message.contains("does not support a run working directory")),
        "{refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );

    let run = run_of(&submit(&mut local.socket, local.chat, "write", None).await);
    let card = approval_for_run(&mut local.socket, run).await;
    assert_eq!(card["reason"], "first_use_local", "{card}");
    assert!(
        card["grant_folder"].is_null(),
        "an unknown Workspace path must not become a Grant card: {card}"
    );
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    let (_, _, access) = answer_next_action_with_access(&mut local.device, "wrote").await;
    assert_eq!(access.current_grants, Some(Vec::new()));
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
async fn a_queued_run_rechecks_its_final_computers_directory_capability() {
    let (_dir, running, invite) = running().await;
    let (socket, token) = admin(&running, &invite).await;
    let mut local = local_bot_with_access(
        &running,
        socket,
        token,
        machine_token_n(92),
        vec![text("unused")],
        windows_access(true, true),
    )
    .await;
    let (reached, release) = neha_space::test_support::server::pause_start_for_test(local.bot);
    let run = run_of(&submit_in(&mut local.socket, local.chat, "work", r"C:\Repo").await);
    tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
        .await
        .unwrap();

    local.device.close(None).await.unwrap();
    wait_offline(&mut local.socket, local.computer).await;
    local.device = connect_computer_with(
        &running,
        &local.machine,
        local.computer,
        windows_access(false, false),
    )
    .await;
    wait_online(&mut local.socket, local.computer).await;
    release.notify_one();

    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], "failed", "{shown}");
    assert!(
        shown["error"]
            .as_str()
            .is_some_and(|error| error.contains("does not support a run working directory")),
        "{shown}"
    );
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::RunStarted && event.data["run"] == json!(run)),
        "a refused directory writes no start event"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_run_rejects_a_directory_from_another_path_style() {
    let (_dir, running, invite) = running().await;
    let (socket, token) = admin(&running, &invite).await;
    let mut local = local_bot_with_access(
        &running,
        socket,
        token,
        machine_token_n(99),
        vec![text("unused")],
        AccessCapabilities::SUPPORTED,
    )
    .await;
    let (windows, machine) =
        paired_computer_with_token(&mut local.socket, &running, &machine_token_n(100)).await;
    let mut windows_device =
        connect_computer_with(&running, &machine, windows, windows_access(true, true)).await;
    wait_online(&mut local.socket, windows).await;

    let (reached, release) = neha_space::test_support::server::pause_work_for_test(local.bot);
    let run = run_of(&submit_in(&mut local.socket, local.chat, "work", "/var/tmp/repo").await);
    tokio::time::timeout(std::time::Duration::from_secs(5), reached.notified())
        .await
        .unwrap();
    command(
        &mut local.socket,
        Id::new(),
        CommandCall::BotMove {
            bot: local.bot,
            computer: windows,
        },
    )
    .await;
    release.notify_one();

    let shown = wait_run(&mut local.socket, run).await;
    assert_eq!(shown["status"], "failed", "{shown}");
    assert!(
        shown["error"]
            .as_str()
            .is_some_and(|error| error.contains("absolute")),
        "{shown}"
    );
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::RunStarted && event.data["run"] == json!(run)),
        "a cross-style directory writes no start event"
    );

    windows_device.close(None).await.unwrap();
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_windows_grant_can_be_revoked_before_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let root = test_home(dir.path());
    let first = crate::start(root.clone(), 0).await.unwrap();
    let invite = String::new();
    let (socket, token) = admin(&first, &invite).await;
    let mut local = local_bot_with_access(
        &first,
        socket,
        token,
        machine_token_n(93),
        vec![text("unused")],
        windows_access(true, false),
    )
    .await;
    command(
        &mut local.socket,
        Id::new(),
        bot_update(local.bot, None, None, Some(r"C:\Work\Repo"), None),
    )
    .await;
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    local.provider_task.abort();
    first.shutdown().await;

    let restarted = crate::start(root, 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let removed = command(
        &mut socket,
        Id::new(),
        bot_update(local.bot, None, None, None, Some(r"C:\Work\Repo")),
    )
    .await;
    assert_eq!(removed["grants"], json!([]));

    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cluster_account_freeze_stops_runs_inside_the_lock_order_root() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let acting = {
        let state = running.test_fields().state.read().unwrap();
        state.bots[&bot].owner
    };
    let run = running.record_active_run_for_test(bot, chat, acting).await;

    // The cluster control endpoint and its retry task apply an Account freeze
    // from a task that entered no root. The shared stop entry must seed one
    // before it takes the Bots' admits and gates; the test build asserts that
    // from inside `stop_runs`.
    running
        .stop_account_runs_for_test(acting)
        .await
        .expect("the freeze stops the Account's Runs");
    assert_eq!(
        running.run_status_for_test(run).await,
        Some(neha_space::RunStatus::Cancelled)
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}
