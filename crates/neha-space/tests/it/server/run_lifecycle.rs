//! Run stopping, queueing, steering, and restart recovery.

use super::*;
use neha::record::ApprovalMode;

#[tokio::test(flavor = "multi_thread")]
async fn a_fatal_post_commit_append_stops_the_runtime_before_the_next_action() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tool("shell", json!({"command": "printf ran > fatal-marker.txt"})),
        text("must not be requested"),
    ])
    .await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    let marker = workspace.join("fatal-marker.txt");
    let run = run_of(&submit(&mut socket, chat, "run the action", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    neha_space::test_support::server::fail_next_append_after_apply_for_test(&running);
    let failure = running
        .command_context()
        .store()
        .append(AppendRequest::new(
            Id::new(),
            "fatal:append".to_owned(),
            vec![EventDraft::new(
                EventKind::InvitationChanged,
                Author::User(Id::new()),
                json!({}),
            )],
        ))
        .await;
    assert!(
        matches!(failure, Err(neha_space::StoreError::FatalProjection(_))),
        "{failure:?}"
    );
    running.wait_closed().await;
    tokio::time::timeout(Duration::from_secs(1), async {
        neha_space::test_support::server::join_run_pumps_for_test(&running).await;
        running.join_background_tasks_for_test().await;
    })
    .await
    .expect("fatal close aborts the active pump and background tasks");
    assert!(!neha_space::test_support::server::run_is_active_for_test(
        &running, run
    ));
    assert_eq!(running.background_tasks_running_for_test(), 0);

    gates[0].open();
    let rejected = running
        .command_context()
        .store()
        .append(AppendRequest::new(
            Id::new(),
            "after-fatal".to_owned(),
            vec![EventDraft::new(
                EventKind::InvitationChanged,
                Author::User(Id::new()),
                json!({}),
            )],
        ))
        .await;
    assert!(matches!(rejected, Err(neha_space::StoreError::Closed)));
    assert!(
        !marker.exists(),
        "the aborted pump must not execute its action"
    );
    assert_eq!(recorded.lock().unwrap().len(), 1);

    let _ = socket.close(None).await;
    running.shutdown().await;
    assert!(!marker.exists());
    provider_task.abort();
    drop(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_a_working_run_and_records_the_stopped_end() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("the interrupted reply"), text("the next answer")]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let first = run_of(&submit(&mut socket, chat, "write the report", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, first, "running").await;

    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run: first }).await;
    assert_eq!(stopped["run"], json!(first));
    assert_eq!(stopped["status"], "cancelled");
    let shown = show_run(&mut socket, first).await;
    assert_eq!(shown["status"], "cancelled", "{shown}");
    let view = chat_view(&mut socket, chat).await;
    assert_eq!(view["status"], "idle", "a stopped run leaves the Chat idle");
    assert_eq!(view["active_run"], Value::Null);

    // The held provider reply arrives after the stop. It must not revive the
    // run: the pump moves on to the next Message once the interrupted call
    // returns, and the stopped run writes no reply, no step, and no action.
    gates[0].open();
    let queued = submit(&mut socket, chat, "do it again", None).await;
    let second = run_of(&queued);
    let finished = wait_run(&mut socket, second).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(
        recorded.lock().unwrap().len(),
        2,
        "the stopped run asked the Provider once and the next run once"
    );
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
    let listed = messages.as_array().unwrap();
    assert!(
        !listed
            .iter()
            .any(|message| message["run"] == json!(first) && message["author"]["kind"] == "bot"),
        "a stopped run leaves no Bot Message: {messages}"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    let events = record(dir.path()).await;
    assert_eq!(
        stopped_run_finished(&events, first).as_deref(),
        Some("cancelled")
    );
    assert!(
        events_of_run(&events, EventKind::RunStep, first).is_empty(),
        "the stopped run recorded no step"
    );
    assert!(
        events_of_run(&events, EventKind::RunReply, first).is_empty(),
        "the stopped run recorded no reply"
    );
    assert_eq!(
        stopped_run_finished(&events, second).as_deref(),
        Some("succeeded")
    );
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_stop_answers_cancelled_and_a_stop_after_the_end_is_refused() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("held"), text("answered")]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let first = run_of(&submit(&mut socket, chat, "start", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, first, "running").await;

    let once = command(&mut socket, Id::new(), CommandCall::RunStop { run: first }).await;
    assert_eq!(once["status"], "cancelled");
    // A second stop of the same run, from a client that did not see the first
    // answer, reads the run's end and answers the same way.
    let twice = command(&mut socket, Id::new(), CommandCall::RunStop { run: first }).await;
    assert_eq!(twice["status"], "cancelled");

    gates[0].open();
    let second = run_of(&submit(&mut socket, chat, "again", None).await);
    let finished = wait_run(&mut socket, second).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    let refused = try_command(&mut socket, Id::new(), CommandCall::RunStop { run: second }).await;
    assert!(
        matches!(
            refused,
            Err((ErrorCode::InvalidArgument, ref message))
                if message.contains("already finished")
        ),
        "{refused:?}"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    let events = record(dir.path()).await;
    let ends = events_of_run(&events, EventKind::RunFinished, first);
    assert_eq!(ends.len(), 1, "one run records one end: {ends:?}");
    assert_eq!(ends[0].data["status"], "cancelled");
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_while_a_run_works_queues_behind_it() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("the first reply"), text("the queued reply")]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let first = run_of(&submit(&mut socket, chat, "first request", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, first, "running").await;

    let second = submit_mode(
        &mut socket,
        chat,
        "changed request",
        None,
        Some(InFlightMode::Queue),
    )
    .await;
    assert_eq!(second["status"], "queued");
    assert_eq!(
        second["position"], 2,
        "the working run keeps the first place: {second}"
    );
    assert_eq!(
        show_run(&mut socket, first).await["status"],
        "running",
        "the sent Message leaves the old run working"
    );

    gates[0].open();
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    let finished = wait_run(&mut socket, run_of(&second)).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");
    assert_eq!(
        recorded.lock().unwrap().len(),
        2,
        "each run asks for its own reply"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    let events = record(dir.path()).await;
    let replies: Vec<&str> = events_of_run(&events, EventKind::MessageAdded, run_of(&second))
        .iter()
        .filter(|event| matches!(event.author, Author::Bot(_)))
        .filter_map(|event| event.data["text"].as_str())
        .collect();
    assert_eq!(replies, ["the queued reply"]);
    assert_eq!(
        stopped_run_finished(&events, first).as_deref(),
        Some("succeeded")
    );
    assert_eq!(
        stopped_run_finished(&events, run_of(&second)).as_deref(),
        Some("succeeded")
    );
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_while_a_credential_request_waits_queues_behind_it() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "site-api-key",
            }),
        ),
        text("the queued run answered"),
        text("the waiting run finished"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let first = run_of(&submit(&mut socket, chat, "deploy", None).await);
    wait_status(&mut socket, first, "waiting").await;
    let request = id_of(&pending_credential(&mut socket).await["request"]);

    let second = submit(&mut socket, chat, "never mind", None).await;
    let second_run = run_of(&second);
    assert_eq!(second["position"], 1, "{second}");
    assert_eq!(
        show_run(&mut socket, first).await["status"],
        "waiting",
        "a sent Message leaves the waiting run alone"
    );
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert!(
        listed["requests"].as_array().unwrap().len() == 1,
        "the waiting run's request keeps waiting: {listed}"
    );
    // A Waiting Run holds no execution place, so the new Run can answer now.
    assert_eq!(
        wait_run(&mut socket, second_run).await["status"],
        "succeeded"
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "typed-while-waiting".to_owned().into(),
        },
    )
    .await;

    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    let finished = finish(&mut socket, chat, second.clone()).await;
    assert_eq!(finished["status"], "succeeded", "{finished}");

    socket.close(None).await.unwrap();
    running.shutdown().await;
    let events = record(dir.path()).await;
    let replies: Vec<&str> = events_of_run(&events, EventKind::MessageAdded, second_run)
        .iter()
        .filter(|event| matches!(event.author, Author::Bot(_)))
        .filter_map(|event| event.data["text"].as_str())
        .collect();
    assert_eq!(replies, ["the queued run answered"]);
    let first_replies: Vec<&str> = events_of_run(&events, EventKind::MessageAdded, first)
        .iter()
        .filter(|event| matches!(event.author, Author::Bot(_)))
        .filter_map(|event| event.data["text"].as_str())
        .collect();
    assert_eq!(first_replies, ["the waiting run finished"]);
    assert_eq!(
        stopped_run_finished(&events, first).as_deref(),
        Some("succeeded")
    );
    assert_eq!(
        stopped_run_finished(&events, second_run).as_deref(),
        Some("succeeded")
    );
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_a_waiting_run_and_ends_its_request() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "request_credential",
            json!({
                "label": "API key",
                "purpose": "Call the service",
                "kind": "secret",
                "name": "service-key",
            }),
        ),
        text("unused"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "call the service", None).await);
    wait_status(&mut socket, run, "waiting").await;
    let request = id_of(&pending_credential(&mut socket).await["request"]);

    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["status"], "cancelled");
    assert_eq!(shown["approval"], Value::Null);
    let view = chat_view(&mut socket, chat).await;
    assert_eq!(view["status"], "idle");
    let listed = command(
        &mut socket,
        Id::new(),
        CommandCall::VaultList { chat: None },
    )
    .await;
    assert!(
        listed["requests"].as_array().unwrap().is_empty(),
        "{listed}"
    );
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::VaultSubmit {
            request,
            value: "typed-too-late".to_owned().into(),
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::Conflict, _))),
        "{refused:?}"
    );
    // A decline written after the stop must be refused too, not fail the run a
    // second time: the status and the gate are checked again under the gate.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::VaultDecline { request },
    )
    .await;
    assert!(
        matches!(
            refused,
            Err((ErrorCode::Conflict, ref message))
                if message.contains("no longer waiting")
        ),
        "{refused:?}"
    );
    assert_eq!(
        show_run(&mut socket, run).await["status"],
        "cancelled",
        "a refused answer leaves the stopped run stopped"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    let events = record(dir.path()).await;
    assert_eq!(
        stopped_run_finished(&events, run).as_deref(),
        Some("cancelled")
    );
    assert_eq!(
        events_of_run(&events, EventKind::RunFinished, run).len(),
        1,
        "a stopped run ends once"
    );
    assert!(
        events_of_run(&events, EventKind::VaultDeclined, run).is_empty(),
        "the refused decline is not recorded"
    );
    assert!(
        events_of_run(&events, EventKind::VaultSaved, run).is_empty(),
        "the refused save is not recorded"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::MessageAdded
                && event.data["run"] == json!(run)
                && matches!(event.author, Author::Bot(_))),
        "a refused answer writes no Bot Message"
    );
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_finds_a_queued_run_joins_the_queue() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![text("first answer"), text("second answer")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    // Hold the Bot's pump before it takes the admit lock, so the first
    // request stays queued and the Chat can receive another one behind it.
    let pause = neha_space::test_support::server::pause_work_for_test(bot);
    let first = submit(&mut socket, chat, "first", None).await;
    let first_run = run_of(&first);
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches its pre-admission pause");
    assert_eq!(first["status"], "queued");
    assert_eq!(show_run(&mut socket, first_run).await["status"], "queued");

    // The Chat already holds a queued request, so this Message keeps the queue
    // without stopping it: its Run takes the place behind.
    let second = submit(&mut socket, chat, "second", None).await;
    let second_run = run_of(&second);
    assert_eq!(second["status"], "queued");
    assert_eq!(second["position"], 2, "{second}");
    assert_eq!(
        show_run(&mut socket, first_run).await["status"],
        "queued",
        "a request that found a queue leaves it in place"
    );
    assert_eq!(
        chat_view(&mut socket, chat).await["active_run"],
        json!(first_run)
    );

    // The pump resumes: the queue drains in the record's order, and each
    // request asks the Provider once.
    pause.release();
    assert_eq!(
        wait_run(&mut socket, first_run).await["status"],
        "succeeded"
    );
    assert_eq!(
        wait_run(&mut socket, second_run).await["status"],
        "succeeded"
    );

    provider_task.abort();
    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_queued_run_cancels_the_queued_backlog_in_its_lane_without_a_model_call() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![text("after stop answer")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut socket, &running).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut device = connect_computer(&running, &machine, computer).await;
    wait_online(&mut socket, computer).await;

    // Hold the Bot's pump before it takes the admit lock, so both requests
    // only wait in the queue and neither has called the Model.
    let pause = neha_space::test_support::server::pause_work_for_test(bot);
    let first = submit(&mut socket, chat, "first", None).await;
    let first_run = run_of(&first);
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump reaches its pre-admission pause");
    let second = submit(&mut socket, chat, "second", None).await;
    let second_run = run_of(&second);
    assert_eq!(first["status"], "queued");
    assert_eq!(second["status"], "queued");
    assert_eq!(second["position"], 2, "{second}");

    let cancelled = command(
        &mut socket,
        Id::new(),
        CommandCall::RunStop { run: first_run },
    )
    .await;
    assert_eq!(cancelled["run"], json!(first_run));
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(
        show_run(&mut socket, first_run).await["status"],
        "cancelled"
    );
    assert_eq!(
        show_run(&mut socket, second_run).await["status"],
        "cancelled",
        "the queued successor in the same lane ends with the stop"
    );
    assert!(
        recorded.lock().unwrap().is_empty(),
        "cancelling a queued Run calls no Model"
    );

    // Releasing the pump starts no old backlog: the lane stays quiet until a
    // new Message arrives.
    pause.release();
    let fresh = submit(&mut socket, chat, "after stop", None).await;
    let fresh_run = run_of(&fresh);
    assert_eq!(
        wait_run(&mut socket, fresh_run).await["status"],
        "succeeded"
    );
    assert_eq!(recorded.lock().unwrap().len(), 1);
    let events = record(dir.path()).await;
    assert_eq!(
        stopped_run_finished(&events, first_run).as_deref(),
        Some("cancelled")
    );
    let second_end = events_of_run(&events, EventKind::RunFinished, second_run);
    assert_eq!(second_end.len(), 1, "{second_end:?}");
    assert_eq!(second_end[0].data["status"], json!("cancelled"));
    assert_eq!(second_end[0].data["stop_cause"], json!("user_stop"));
    assert!(
        events_of_run(&events, EventKind::RunStep, first_run).is_empty(),
        "a cancelled queued Run records no step"
    );
    assert!(
        events_of_run(&events, EventKind::RunReply, first_run).is_empty(),
        "a cancelled queued Run records no reply"
    );
    assert!(
        events_of_run(&events, EventKind::RunStep, second_run).is_empty(),
        "the cancelled queued successor records no step"
    );
    assert!(
        events_of_run(&events, EventKind::RunReply, second_run).is_empty(),
        "the cancelled queued successor records no reply"
    );

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_elsewhere_queued_thread_run_cancels_for_its_owner_only_and_traces_its_reason() {
    let (dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 1\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let eve_session = join(&running, "", "Eve", "correct horse battery").await;
    let eve_id: Id = id_of(&eve_session["account"]["id"]);
    let eve_token = eve_session["token"].as_str().unwrap().to_owned();
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("group answer"), text("after stop answer")]).await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot,
            access: neha::record::BotAccess::Named {
                users: vec![eve_id],
            },
        }),
    )
    .await;
    let group: Id = id_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Busy Elsewhere".to_owned(),
                users: vec![eve_id],
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"],
    );

    // One held Group Run fills the Bot's single slot.
    let active = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "hold the slot"),
        )
        .await,
    );
    wait_status(&mut socket, active, "running").await;
    wait_for_requests(&recorded, 1).await;

    // A new Group Thread root queues at place 1 because the Bot is busy
    // elsewhere; its reply queues behind it in the same Thread lane.
    let thread_send = command(
        &mut socket,
        Id::new(),
        group_root_message(group, bot, "thread queued"),
    )
    .await;
    let thread_root = id_of(&thread_send["message"]);
    let queued = run_of(&thread_send);
    assert_eq!(thread_send["status"], "queued", "{thread_send}");
    assert_eq!(thread_send["position"], 1, "{thread_send}");
    let shown = show_run(&mut socket, queued).await;
    assert_eq!(shown["status"], "queued");
    assert_eq!(shown["position"], 1, "{shown}");
    assert_eq!(shown["busy_elsewhere"], json!(true), "{shown}");
    let trace = command(
        &mut socket,
        Id::new(),
        CommandCall::RunTrace(neha::surface::RunTrace {
            run: queued,
            step_cursor: None,
            action_cursor: None,
            direction: None,
            limit: None,
            include_internal: false,
        }),
    )
    .await;
    assert_eq!(trace["position"], json!(1), "{trace}");
    assert_eq!(trace["busy_elsewhere"], json!(true), "{trace}");

    let follow_send = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "thread follow".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            reply_to: Some(thread_root),
            in_flight_mode: Some(InFlightMode::Queue),
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let follow = run_of(&follow_send);
    assert_eq!(follow_send["status"], "queued", "{follow_send}");
    assert_eq!(show_run(&mut socket, follow).await["position"], 2);

    // Another member who can read the Thread still cannot stop Ada's queue
    // entry.
    let mut eve_socket = open_socket(&running, &eve_token).await;
    let denied = try_command(
        &mut eve_socket,
        Id::new(),
        CommandCall::RunStop { run: queued },
    )
    .await;
    assert_eq!(denied.unwrap_err().0, ErrorCode::NotFound);
    assert_eq!(show_run(&mut socket, queued).await["status"], "queued");

    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run: queued }).await;
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(show_run(&mut socket, queued).await["status"], "cancelled");
    assert_eq!(
        show_run(&mut socket, follow).await["status"],
        "cancelled",
        "the Thread successor in the same lane ends with the stop"
    );
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "cancelling the queued Thread Run made no Model call"
    );

    // Freeing the held Group slot starts no old backlog; a new Message in the
    // Thread runs once the slot is free.
    gates[0].open();
    assert_eq!(wait_run(&mut socket, active).await["status"], "succeeded");
    assert_eq!(recorded.lock().unwrap().len(), 1);
    let fresh_send = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "thread after stop".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            reply_to: Some(thread_root),
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let fresh = run_of(&fresh_send);
    assert_eq!(wait_run(&mut socket, fresh).await["status"], "succeeded");
    assert_eq!(recorded.lock().unwrap().len(), 2);
    let events = record(dir.path()).await;
    let follow_ends = events_of_run(&events, EventKind::RunFinished, follow);
    assert_eq!(follow_ends.len(), 1, "{follow_ends:?}");
    assert_eq!(follow_ends[0].data["status"], json!("cancelled"));
    assert_eq!(
        follow_ends[0].data["stop_cause"],
        json!("user_stop"),
        "the cancelled Thread successor names the User's Stop"
    );

    eve_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn run_list_concurrency_counts_are_read_scoped_for_a_member() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 2\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let eve_session = join(&running, "", "Eve", "correct horse battery").await;
    let eve_id: Id = id_of(&eve_session["account"]["id"]);
    let eve_token = eve_session["token"].as_str().unwrap().to_owned();
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![hold("ada chat"), hold("shared group")]).await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot,
            access: neha::record::BotAccess::Named {
                users: vec![eve_id],
            },
        }),
    )
    .await;
    let shared = id_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Shared".to_owned(),
                users: vec![eve_id],
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"],
    );
    let private = id_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Private".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"],
    );

    let ada_chat_run = run_of(&submit(&mut socket, chat, "ada active", None).await);
    wait_status(&mut socket, ada_chat_run, "running").await;
    wait_for_requests(&recorded, 1).await;
    let shared_run = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(shared, bot, "shared active"),
        )
        .await,
    );
    wait_status(&mut socket, shared_run, "running").await;
    wait_for_requests(&recorded, 2).await;
    let private_queued = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(private, bot, "private queued"),
        )
        .await,
    );
    assert_eq!(
        show_run(&mut socket, private_queued).await["status"],
        "queued"
    );
    let chat_queued = run_of(
        &submit_mode(
            &mut socket,
            chat,
            "ada queued",
            None,
            Some(InFlightMode::Queue),
        )
        .await,
    );
    assert_eq!(show_run(&mut socket, chat_queued).await["status"], "queued");

    let list = |bot: Id| {
        CommandCall::RunList(neha::surface::RunList {
            bot: Some(bot),
            chat: None,
            thread: None,
            before_seq: None,
            limit: None,
        })
    };
    let owner_list = command(&mut socket, Id::new(), list(bot)).await;
    assert_eq!(
        owner_list["concurrency"],
        json!({"active_main": 2, "queued_main": 2, "effective_limit": 2}),
        "{owner_list}"
    );

    let mut eve_socket = open_socket(&running, &eve_token).await;
    let eve_list = command(&mut eve_socket, Id::new(), list(bot)).await;
    assert_eq!(
        eve_list["concurrency"],
        json!({"active_main": 1, "queued_main": 0, "effective_limit": 2}),
        "a member sees only the conversations they may read: {eve_list}"
    );

    eve_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_mid_action_pairs_the_action_and_the_run() {
    let (dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![tool("shell", json!({"command": "printf hi"})), text("done")],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    // The first use asks before the action runs; allowing it dispatches the
    // action to the Computer, which does not answer it yet.
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    for _ in 0..500 {
        if started_actions(&running, run).await.len() == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(started_actions(&running, run).await.len(), 1);

    // The stop lands while the action runs: the record pairs the action's end
    // first, then the stopped end.
    let stopped = command(&mut local.socket, Id::new(), CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    let events = live_record(&running).await;
    let started = events_of_run(&events, EventKind::ActionStarted, run);
    let finished = events_of_run(&events, EventKind::ActionFinished, run);
    assert_eq!(started.len(), 1, "the action started once");
    assert_eq!(finished.len(), 1, "a stopped action has a recorded end");
    assert_eq!(finished[0].data["action"], started[0].data["action"]);
    assert_eq!(finished[0].data["status"], "unknown");
    assert!(
        finished[0].seq < events_of_run(&events, EventKind::RunFinished, run)[0].seq,
        "the action's end is recorded before the run's stopped end"
    );
    assert_eq!(
        stopped_run_finished(&events, run).as_deref(),
        Some("cancelled")
    );

    // The action's late answer is discarded: it records no second action end
    // and no reply.
    let id = match next_host_frame(&mut local.device).await {
        HostFrame::Action { id, .. } => id,
        other => panic!("expected the running action, got {other:?}"),
    };
    reply_action(
        &mut local.device,
        id,
        ActionStatus::Succeeded,
        "late answer",
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let events = live_record(&running).await;
    assert_eq!(
        events_of_run(&events, EventKind::ActionFinished, run).len(),
        1,
        "the late action answer is discarded"
    );
    assert_eq!(
        events_of_run(&events, EventKind::RunFinished, run).len(),
        1,
        "the stopped run keeps one end"
    );
    let end = events_of_run(&events, EventKind::RunFinished, run);
    assert_eq!(
        end[0].data["reply"],
        Value::Null,
        "a stopped run ends without a reply"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::MessageAdded
                && event.data["run"] == json!(run)
                && matches!(event.author, Author::Bot(_))),
        "a stopped run leaves no Bot Message"
    );

    let _ = dir;
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
    local.provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_records_the_message_and_its_queue_place_without_settling_the_old_run() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("the interrupted reply"), text("the next answer")]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let first = run_of(&submit(&mut socket, chat, "first", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, first, "running").await;

    let send = Id::new();
    let second = command(
        &mut socket,
        send,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "second".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: Some(InFlightMode::Queue),
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let second_run = run_of(&second);
    assert_eq!(second["status"], "queued", "{second}");
    assert_eq!(second["position"], 2, "{second}");

    let events = live_record(&running).await;
    assert!(
        events_of_run(&events, EventKind::RunFinished, first).is_empty(),
        "the send records no end for the old run"
    );
    let message = events
        .iter()
        .find(|event| {
            event.kind == EventKind::MessageAdded && event.data["run"] == json!(second_run)
        })
        .expect("the new Message");
    let queued = events
        .iter()
        .find(|event| event.kind == EventKind::RunQueued && event.data["run"] == json!(second_run))
        .expect("the new run's queue place");
    for (what, event) in [("Message", message), ("place", queued)] {
        assert_eq!(
            event.command,
            Some(send),
            "the {what} belongs to the send command"
        );
    }
    assert!(message.seq < queued.seq);
    let first_queued = events
        .iter()
        .find(|event| event.kind == EventKind::RunQueued && event.data["run"] == json!(first))
        .expect("the old run was queued");
    let first_command: Id = serde_json::from_value(first_queued.data["command"].clone()).unwrap();
    let settled = running
        .test_fields()
        .store
        .command(first_command)
        .await
        .unwrap()
        .expect("the old run's start command");
    assert_eq!(
        settled.result.expect("the start command settles")["targets"][0]["kind"],
        "queued"
    );

    // The old Run finishes its own reply before the queued Run answers.
    gates[0].open();
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    assert_eq!(
        wait_run(&mut socket, second_run).await["status"],
        "succeeded"
    );

    let _ = dir;
    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_holds_the_bot_gate_until_its_transaction_commits() {
    // Pause a send after it takes the Bot's gate. Its queued Run must not
    // become visible before the Message and RunQueued commit together.
    let attempts = 5;
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let mut script = Vec::new();
    for attempt in 0..attempts {
        script.push(hold(&format!("the first reply {attempt}")));
        script.push(text("the next answer"));
    }
    let (base, provider_task, gates, recorded) = gated_provider(script).await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;

    for (attempt, gate) in gates.iter().enumerate().take(attempts) {
        let first = run_of(&submit(&mut socket, chat, "first", None).await);
        wait_for_requests(&recorded, 2 * attempt + 1).await;
        wait_status(&mut socket, first, "running").await;

        let send = Id::new();
        let pause = neha_space::test_support::commands::send_pause::pause_for_test(send);
        let mut send_socket = open_socket(&running, &token).await;
        let sending = tokio::spawn(async move {
            let sent = command(
                &mut send_socket,
                send,
                CommandCall::MessageSend(MessageSend {
                    chat,
                    text: "second".to_owned(),
                    file: None,
                    files: Vec::new(),
                    cwd: None,
                    cwd_writable: None,
                    mentions: Vec::new(),
                    all_bots: false,
                    reply_to: None,
                    in_flight_mode: Some(InFlightMode::Queue),
                    app_context: Vec::new(),
                    locale: None,
                }),
            )
            .await;
            (send_socket, sent)
        });
        pause.reached().await;

        // The held Model reply arrives, and its writer parks on the Bot's gate,
        // which the paused send holds until its transaction commits. Wait until
        // it is there before asserting anything: the request count above was
        // already reached before the send paused, so only the gate says the
        // writer is now blocked.
        gate.open();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while neha_space::test_support::server::gate_waiters(bot) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the Run's writer waits on the paused send's gate");
        let events = live_record(&running).await;
        assert_eq!(
            events_of_run(&events, EventKind::RunFinished, first).len(),
            0,
            "attempt {attempt}: the send holds the gate before its transaction"
        );
        assert!(
            events.iter().all(|event| event.command != Some(send)),
            "attempt {attempt}: the paused send writes nothing before its transaction"
        );

        pause.release();
        let (mut send_socket, second) = sending.await.unwrap();
        let second_run = run_of(&second);
        assert_eq!(second["status"], "queued", "attempt {attempt}: {second}");
        assert_eq!(second["position"], 2, "attempt {attempt}: {second}");

        // The old Run keeps its work and finishes its own reply.
        assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
        let events = live_record(&running).await;
        assert_eq!(
            stopped_run_finished(&events, first).as_deref(),
            Some("succeeded")
        );
        let queued = events
            .iter()
            .find(|event| {
                event.kind == EventKind::RunQueued && event.data["run"] == json!(second_run)
            })
            .expect("the new run's place");
        let send_command = queued.command.expect("the send command");
        for (what, event) in [
            (
                "Message",
                events
                    .iter()
                    .find(|event| {
                        event.kind == EventKind::MessageAdded
                            && event.data["run"] == json!(second_run)
                    })
                    .expect("the new Message"),
            ),
            ("place", queued),
        ] {
            assert_eq!(
                event.command,
                Some(send_command),
                "attempt {attempt}: the {what} belongs to the send command"
            );
        }
        // The send committed under the gate it held, so its events stream
        // before the end its Run blocked. An end that slipped in earlier would
        // have been written while the send still held the gate.
        let ended = events_of_run(&events, EventKind::RunFinished, first)
            .first()
            .copied()
            .expect("the old Run's end");
        assert!(
            queued.seq < ended.seq,
            "attempt {attempt}: the send commits before the old Run ends"
        );

        // The start command keeps its settled enqueue snapshot; the send
        // does not overwrite it.
        let first_queued = events
            .iter()
            .find(|event| event.kind == EventKind::RunQueued && event.data["run"] == json!(first))
            .expect("the old run was queued");
        let first_command: Id =
            serde_json::from_value(first_queued.data["command"].clone()).unwrap();
        let settled = running
            .test_fields()
            .store
            .command(first_command)
            .await
            .unwrap()
            .expect("the old run's start command");
        assert_eq!(
            settled.result.expect("the start command settles")["targets"][0]["kind"],
            "queued"
        );

        // The queued Run gets its turn and answers before the next attempt.
        assert_eq!(
            wait_run(&mut socket, second_run).await["status"],
            "succeeded"
        );
        send_socket.close(None).await.unwrap();
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steer_joins_the_bots_one_working_run() {
    let (dir, running, invite) = running().await;
    let (mut local, recorded, gates) = local_bot_recording_gated(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf hi"})),
            hold("the second answer"),
            text("the answer after the steer"),
            text("the first answer"),
        ],
    )
    .await;
    let chat = local.chat;

    // Run A asks for the first Local use, so it waits without holding the
    // pump. Run B starts behind it and stays in flight.
    let first = run_of(&submit(&mut local.socket, chat, "first", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut local.socket, first, "waiting").await;
    let second = run_of(&submit(&mut local.socket, chat, "second", None).await);
    wait_for_requests(&recorded, 2).await;
    wait_status(&mut local.socket, second, "running").await;

    // Allowing A makes it Running while the pump still executes B. Only B is
    // the Bot's working Run, so a Message steers B and not the half-resumed A.
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    wait_status(&mut local.socket, first, "running").await;
    assert_eq!(
        show_run(&mut local.socket, second).await["status"],
        "running",
        "B is the Run the pump executes"
    );

    let steered = submit(&mut local.socket, chat, "steer me", None).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    assert_eq!(steered["run"], json!(second), "{steered}");
    let steer_message: Id =
        serde_json::from_value(steered["message"].clone()).expect("the steered Message");
    assert_eq!(
        show_run(&mut local.socket, first).await["status"],
        "running",
        "the steer leaves A working"
    );

    // B's held final answer arrives after the steer. The finish guard keeps
    // the Run alive so its next request reads the Message.
    gates[0].open();
    wait_for_requests(&recorded, 3).await;
    let third = {
        let recorded = recorded.lock().unwrap();
        request_texts(&recorded[2]).join("\n")
    };
    assert!(
        third.contains("steer me"),
        "B's next request reads the steer: {third}"
    );

    // The resumed A runs its approved action; the test's daemon answers it.
    let action = match next_host_frame(&mut local.device).await {
        HostFrame::Action { id, .. } => id,
        other => panic!("expected the resumed action, got {other:?}"),
    };
    reply_action(&mut local.device, action, ActionStatus::Succeeded, "hi").await;
    wait_for_requests(&recorded, 4).await;

    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    assert_eq!(
        wait_run(&mut local.socket, first).await["status"],
        "succeeded"
    );

    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
    local.provider_task.abort();

    let events = record(dir.path()).await;
    let steers: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::RunSteered)
        .collect();
    assert_eq!(steers.len(), 1, "one Message steered one Run: {steers:?}");
    assert_eq!(steers[0].data["run"], json!(second));
    assert_eq!(steers[0].data["message"], json!(steer_message));
    assert_eq!(
        events_of_run(&events, EventKind::RunQueued, second).len(),
        1,
        "B was queued once and the steer queued nothing"
    );
    let second_replies = replies_of_run(&events, second);
    assert_eq!(second_replies.len(), 2, "{second_replies:?}");
    assert_eq!(
        second_replies[0].data.get("consumed_steers"),
        None,
        "the held reply was decided before the steer"
    );
    assert_eq!(
        second_replies[1].data["consumed_steers"],
        json!([steer_message])
    );
    let first_replies = replies_of_run(&events, first);
    assert!(
        first_replies
            .iter()
            .all(|reply| reply.data.get("consumed_steers").is_none()),
        "the steer belongs to B: {first_replies:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_that_finds_no_working_run_queues_a_new_one() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("the first answer"), text("the next answer")]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let first = run_of(&submit(&mut socket, chat, "first", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, first, "running").await;

    // The Run finishes before the next Message is accepted: the finish clears
    // the Bot's working marker under its gate, so the send finds no target to
    // steer and queues exactly as it did before the mode existed.
    gates[0].open();
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    let second = submit(&mut socket, chat, "second", None).await;
    assert_eq!(second["status"], "queued", "{second}");
    let second_run = run_of(&second);
    assert_eq!(
        wait_run(&mut socket, second_run).await["status"],
        "succeeded"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
    let events = record(dir.path()).await;
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::RunSteered),
        "a Run that already ended is never steered"
    );
    assert_eq!(
        events_of_run(&events, EventKind::RunStarted, second_run).len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_steer_joins_the_run_through_its_continuation() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold("the first answer"),
        hold("the second answer"),
        text("the answer after both"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "first", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    // The first steer races the first final answer and keeps the Run alive.
    let first = submit(&mut socket, chat, "steer one", None).await;
    assert_eq!(first["status"], "steered", "{first}");
    assert_eq!(first["run"], json!(run));
    let first_message: Id = serde_json::from_value(first["message"].clone()).unwrap();
    gates[0].open();
    wait_for_requests(&recorded, 2).await;
    let second_request = {
        let recorded = recorded.lock().unwrap();
        request_texts(&recorded[1])
    };
    assert_eq!(
        second_request.last().map(String::as_str),
        Some("steer one"),
        "the continuation reads the first steer: {second_request:?}"
    );

    // The second steer lands while the continuation's request is in flight.
    // The Run keeps the Bot's execution place, so this must join the same Run
    // instead of queueing behind it.
    let second = submit(&mut socket, chat, "steer two", None).await;
    assert_eq!(second["status"], "steered", "{second}");
    assert_eq!(second["run"], json!(run), "the same Run continues");
    let second_message: Id = serde_json::from_value(second["message"].clone()).unwrap();
    gates[1].open();
    wait_for_requests(&recorded, 3).await;
    let third_request = {
        let recorded = recorded.lock().unwrap();
        request_texts(&recorded[2])
    };
    assert_eq!(
        third_request.last().map(String::as_str),
        Some("steer two"),
        "the next continuation reads the second steer: {third_request:?}"
    );

    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");
    let events = record(dir.path()).await;
    assert_eq!(
        events_of_run(&events, EventKind::RunQueued, run).len(),
        1,
        "both steers joined the one queued Run"
    );
    let steers: Vec<&neha::record::Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::RunSteered)
        .collect();
    assert_eq!(steers.len(), 2, "{steers:?}");
    assert!(
        steers.iter().all(|event| event.data["run"] == json!(run)),
        "both steers name the same Run: {steers:?}"
    );
    let replies = replies_of_run(&events, run);
    assert_eq!(replies.len(), 3, "{replies:?}");
    assert_eq!(replies[1].data["consumed_steers"], json!([first_message]));
    assert_eq!(replies[2].data["consumed_steers"], json!([second_message]));

    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_users_recorded_preference_makes_the_next_send_queue() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("the first answer"), text("the next answer")]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    // A User starts on the default, and the command reads that default.
    let listed = command(&mut socket, Id::new(), CommandCall::PreferenceList).await;
    assert_eq!(listed["in_flight_mode"], "steer");
    let set = Id::new();
    let saved = command(
        &mut socket,
        set,
        CommandCall::PreferenceSet {
            in_flight_mode: InFlightMode::Queue,
        },
    )
    .await;
    assert_eq!(saved["in_flight_mode"], "queue");
    let listed = command(&mut socket, Id::new(), CommandCall::PreferenceList).await;
    assert_eq!(listed["in_flight_mode"], "queue");

    // The recorded preference is what a send without an override uses.
    let first = run_of(&submit(&mut socket, chat, "first", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, first, "running").await;
    let second = submit(&mut socket, chat, "second", None).await;
    assert_eq!(second["status"], "queued", "{second}");

    // A replay of the setting answers with the recorded answer.
    let replayed = command(
        &mut socket,
        set,
        CommandCall::PreferenceSet {
            in_flight_mode: InFlightMode::Queue,
        },
    )
    .await;
    assert_eq!(replayed["in_flight_mode"], "queue");

    gates[0].open();
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");
    assert_eq!(
        wait_run(&mut socket, run_of(&second)).await["status"],
        "succeeded"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
    let events = record(dir.path()).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::UserInFlightMode)
            .count(),
        1,
        "the replayed setting writes no second Event"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steer_that_races_a_wait_is_read_after_the_resume() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tool("ask_user", json!({"text": "Continue?"})),
        text("I read your steer after the answer"),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "start", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;

    // The steer lands while the request that turns into a wait is in flight.
    // It binds to the Run, survives the wait, and is read only at the next new
    // request after the resumed step.
    let steered = submit(&mut socket, chat, "steer me", None).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    let steer_message: Id = serde_json::from_value(steered["message"].clone()).unwrap();
    gates[0].open();
    wait_status(&mut socket, run, "waiting").await;
    let question: Id = {
        let events = live_record(&running).await;
        let requested = events_of_run(&events, EventKind::QuestionRequested, run);
        serde_json::from_value(requested.last().unwrap().data["question"].clone()).unwrap()
    };
    command(
        &mut socket,
        Id::new(),
        CommandCall::QuestionDecide {
            question,
            decision: neha::record::QuestionAnswer::Answered {
                text: "yes".to_owned(),
                option: None,
                options: None,
                answers: None,
            },
        },
    )
    .await;
    wait_for_requests(&recorded, 2).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "succeeded");

    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();

    let second_request = {
        let recorded = recorded.lock().unwrap();
        request_texts(&recorded[1]).join("\n")
    };
    assert!(
        second_request.contains("steer me"),
        "the resumed Run reads the steer at its next request: {second_request}"
    );
    let events = record(dir.path()).await;
    let replies = replies_of_run(&events, run);
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_eq!(replies[0].data.get("consumed_steers"), None);
    assert_eq!(replies[1].data["consumed_steers"], json!([steer_message]));
    assert_eq!(
        events_of_run(&events, EventKind::RunFinished, run)[0].data["status"],
        "succeeded"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steer_from_another_conversation_or_user_queues() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold("the chat answer"),
        hold("the group answer"),
        text("the other user's answer"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Work".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();

    let first = run_of(&submit(&mut socket, chat, "chat request", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, first, "running").await;

    // The same User and Bot, but another Conversation: no steer, and the
    // Group lane starts at position 1 concurrently with the Chat Run.
    let from_group = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "group request".to_owned(),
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
        }),
    )
    .await;
    assert_eq!(from_group["status"], "queued", "{from_group}");
    assert_eq!(from_group["position"], 1, "{from_group}");
    let owner_group_run = run_of(&from_group);
    wait_for_requests(&recorded, 2).await;
    wait_status(&mut socket, owner_group_run, "running").await;

    // Another User in the same Group: the owner's Run is the Bot's working
    // Run in this Group, acting for someone else, so Grace's Message queues.
    let (grace, grace_token) = add_joined_member(&running, "Grace").await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot,
            access: neha::record::BotAccess::Everyone,
        }),
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::GroupMemberAdd {
            group,
            member: neha::record::GroupMemberRef::User { id: grace },
        },
    )
    .await;
    gates[0].open();
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");

    let mut grace_socket = open_socket(&running, &grace_token).await;
    let owner_group_message = id_of(&from_group["message"]);
    let from_grace = command(
        &mut grace_socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "grace request".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            reply_to: Some(owner_group_message),
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    assert_eq!(from_grace["status"], "queued", "{from_grace}");
    assert_eq!(
        from_grace["position"], 2,
        "the owner's Thread Run holds the place before it: {from_grace}"
    );
    let grace_run = run_of(&from_grace);
    assert_eq!(
        show_run(&mut grace_socket, grace_run).await["acting"],
        json!(grace),
        "the queued Run acts for the User who sent it"
    );

    // Both group Runs answer in their own order.
    gates[1].open();
    assert_eq!(
        wait_run(&mut socket, owner_group_run).await["status"],
        "succeeded"
    );
    assert_eq!(
        wait_run(&mut grace_socket, grace_run).await["status"],
        "succeeded"
    );

    grace_socket.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
    let events = record(dir.path()).await;
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::RunSteered),
        "a Message from another Conversation or User never steers"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_a_run_that_holds_a_pending_steer() {
    let (dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("the held answer"), text("never asked")]).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let run = run_of(&submit(&mut socket, chat, "start", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run, "running").await;
    let steered = submit(&mut socket, chat, "steer me", None).await;
    assert_eq!(steered["status"], "steered", "{steered}");

    let stopped = command(&mut socket, Id::new(), CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    gates[0].open();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "a stopped Run reads no steer"
    );
    assert_eq!(show_run(&mut socket, run).await["status"], "cancelled");

    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
    let events = record(dir.path()).await;
    assert_eq!(
        stopped_run_finished(&events, run).as_deref(),
        Some("cancelled")
    );
    assert!(
        events_of_run(&events, EventKind::RunReply, run).is_empty(),
        "the late answer records no reply"
    );
    assert!(
        events_of_run(&events, EventKind::RunFinished, run).len() == 1,
        "one end"
    );
    assert!(
        events
            .iter()
            .all(|event| event.kind != EventKind::RunSteered || event.data["run"] == json!(run)),
        "the steer stays bound to the stopped Run"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_reads_a_steer_that_raced_a_recorded_answer() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![text("the answer after the steer")]).await;
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let provider = Id::new();
    let model = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let steer_message = Id::new();
    let run = Id::new();
    let command_id = Id::new();
    neha_space::secrets::Secrets::for_test(&home)
        .await
        .unwrap()
        .store_provider_key(provider, "sk-test")
        .await
        .unwrap();
    std::fs::create_dir_all(home.bot_workspace_dir(computer, bot)).unwrap();
    let store = Store::open_fast_for_test(&home).await.unwrap();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ProviderAdded,
            Author::User(user),
            json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": base,
                "models": [{
                    "id": model,
                    "name": "test-model",
                    "context_limit": 128_000,
                    "max_output": 8_192,
                    "reads_images": false,
                }],
                "default_model": model,
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({"computer": computer, "owner": user, "kind": "managed", "workspace": home.workspace_dir(computer).to_string_lossy()}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "first request", "run": run}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command_id,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command_id,
                "message": message,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "usage": {"uncached_input": 1, "cache_read": 0, "cache_write": 0, "output": 1, "reasoning": 0},
                "tool_calls": 0,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "content": "the recorded answer",
                "calls": [],
                "usage": null,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": steer_message, "chat": chat, "text": "steer me"}),
        ),
        EventDraft::new(
            EventKind::RunSteered,
            Author::User(user),
            json!({"run": run, "message": steer_message}),
        ),
    ];
    store
        .append(AppendRequest::new(command_id, "seed", drafts))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::start(home, 0).await.unwrap();
    for _ in 0..500 {
        let done = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .is_some_and(|view| {
                matches!(
                    view.status,
                    neha_record::state::RunStatus::Succeeded
                        | neha_record::state::RunStatus::Failed
                )
            });
        if done {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    {
        let view = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(view.status, neha_record::state::RunStatus::Succeeded);
        let messages = running
            .test_fields()
            .store
            .reader()
            .messages_after(view.chat, None, Seq::ZERO, None)
            .await
            .unwrap();
        assert_eq!(messages.last().unwrap().text, "the answer after the steer");
        let state = running.test_fields().state.read().unwrap();
        assert!(state.unconsumed_steers(run).is_empty());
    }
    let request = {
        let recorded = recorded.lock().unwrap();
        assert_eq!(recorded.len(), 1, "the recovered Run asks once");
        request_texts(&recorded[0])
    };
    assert!(
        request.iter().any(|text| text == "the recorded answer"),
        "the replay keeps the recorded answer: {request:?}"
    );
    assert!(
        request.iter().any(|text| text == "steer me"),
        "the replay adds the steer after it: {request:?}"
    );
    assert!(
        request
            .iter()
            .position(|text| text == "the recorded answer")
            .unwrap()
            < request.iter().position(|text| text == "steer me").unwrap(),
        "the steer follows the answer it raced: {request:?}"
    );
    running.shutdown().await;
    provider_task.abort();
    let events = record(directory.path()).await;
    let replies = replies_of_run(&events, run);
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_eq!(replies[1].data["consumed_steers"], json!([steer_message]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_replays_a_consumed_steer_before_its_answer() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![text("the answer after both")]).await;
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let provider = Id::new();
    let model = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let first_steer = Id::new();
    let second_steer = Id::new();
    let run = Id::new();
    let command_id = Id::new();
    neha_space::secrets::Secrets::for_test(&home)
        .await
        .unwrap()
        .store_provider_key(provider, "sk-test")
        .await
        .unwrap();
    std::fs::create_dir_all(home.bot_workspace_dir(computer, bot)).unwrap();
    let store = Store::open_fast_for_test(&home).await.unwrap();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ProviderAdded,
            Author::User(user),
            json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": base,
                "models": [{
                    "id": model,
                    "name": "test-model",
                    "context_limit": 128_000,
                    "max_output": 8_192,
                    "reads_images": false,
                }],
                "default_model": model,
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({"computer": computer, "owner": user, "kind": "managed", "workspace": home.workspace_dir(computer).to_string_lossy()}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "first request", "run": run}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command_id,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command_id,
                "message": message,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "usage": {"uncached_input": 1, "cache_read": 0, "cache_write": 0, "output": 1, "reasoning": 0},
                "tool_calls": 0,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": first_steer, "chat": chat, "text": "steer one"}),
        ),
        EventDraft::new(
            EventKind::RunSteered,
            Author::User(user),
            json!({"run": run, "message": first_steer}),
        ),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "content": "the recorded answer",
                "calls": [],
                "usage": null,
                "consumed_steers": [first_steer],
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": second_steer, "chat": chat, "text": "steer two"}),
        ),
        EventDraft::new(
            EventKind::RunSteered,
            Author::User(user),
            json!({"run": run, "message": second_steer}),
        ),
    ];
    store
        .append(AppendRequest::new(command_id, "seed", drafts))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::start(home, 0).await.unwrap();
    for _ in 0..500 {
        let done = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .is_some_and(|view| {
                matches!(
                    view.status,
                    neha_record::state::RunStatus::Succeeded
                        | neha_record::state::RunStatus::Failed
                )
            });
        if done {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    {
        let request = {
            let recorded = recorded.lock().unwrap();
            assert_eq!(recorded.len(), 1, "the recovered Run asks once");
            request_texts(&recorded[0])
        };
        let first = request
            .iter()
            .position(|text| text == "steer one")
            .expect("the consumed steer replays");
        let answer = request
            .iter()
            .position(|text| text == "the recorded answer")
            .expect("the recorded answer replays");
        let second = request
            .iter()
            .position(|text| text == "steer two")
            .expect("the pending steer is the next turn");
        assert!(
            first < answer,
            "the consumed steer precedes its answer: {request:?}"
        );
        assert!(
            answer < second,
            "the pending steer follows the answer: {request:?}"
        );
        assert_eq!(
            request.iter().filter(|text| *text == "steer one").count(),
            1,
            "a consumed steer is replayed once, never read again: {request:?}"
        );
    }
    let events = record(directory.path()).await;
    let replies = replies_of_run(&events, run);
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_eq!(replies[0].data["consumed_steers"], json!([first_steer]));
    assert_eq!(replies[1].data["consumed_steers"], json!([second_steer]));
    assert_eq!(
        events_of_run(&events, EventKind::RunFinished, run)[0].data["status"],
        "succeeded"
    );

    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_users_approval_mode_is_recorded_and_read_back() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;

    let listed = command(&mut socket, Id::new(), CommandCall::PreferenceList).await;
    assert_eq!(listed["approval_mode"], "standard");
    let set = Id::new();
    let saved = command(
        &mut socket,
        set,
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    assert_eq!(saved["approval_mode"], "never_ask");
    let listed = command(&mut socket, Id::new(), CommandCall::PreferenceList).await;
    assert_eq!(listed["approval_mode"], "never_ask");

    // A replay of the setting answers with the recorded answer.
    let replayed = command(
        &mut socket,
        set,
        CommandCall::PreferenceApprovalModeSet {
            approval_mode: ApprovalMode::NeverAsk,
        },
    )
    .await;
    assert_eq!(replayed["approval_mode"], "never_ask");

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_never_ends_a_recorded_answer_while_a_steer_arrives() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![text("the answer after the steer")]).await;
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let provider = Id::new();
    let model = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let command_id = Id::new();
    neha_space::secrets::Secrets::for_test(&home)
        .await
        .unwrap()
        .store_provider_key(provider, "sk-test")
        .await
        .unwrap();
    std::fs::create_dir_all(home.bot_workspace_dir(computer, bot)).unwrap();
    let store = Store::open_fast_for_test(&home).await.unwrap();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ProviderAdded,
            Author::User(user),
            json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": base,
                "models": [{
                    "id": model,
                    "name": "test-model",
                    "context_limit": 128_000,
                    "max_output": 8_192,
                    "reads_images": false,
                }],
                "default_model": model,
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({"computer": computer, "owner": user, "kind": "managed", "workspace": home.workspace_dir(computer).to_string_lossy()}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "first request", "run": run}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command_id,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command_id,
                "message": message,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunStep,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "usage": {"uncached_input": 1, "cache_read": 0, "cache_write": 0, "output": 1, "reasoning": 0},
                "tool_calls": 0,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "content": "the recorded answer",
                "calls": [],
                "usage": null,
            }),
        )
        .acting(user),
    ];
    store
        .append(AppendRequest::new(command_id, "seed", drafts))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    // Hold the recovery after it planned the recorded answer's end and before
    // its gated write, then commit a steer in that interval.
    let pause = neha_space::test_support::server::pause_recovered_final_for_test(bot);
    let running = crate::start(home, 0).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the pump plans the recovered final answer");
    let mut socket = open_socket(
        &running,
        login_client(&running, "Ada", "cli", "race").await["token"]
            .as_str()
            .unwrap(),
    )
    .await;
    let steered = submit(&mut socket, chat, "steer me", None).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    let steer_message: Id =
        serde_json::from_value(steered["message"].clone()).expect("the steered Message");
    assert_eq!(
        recorded.lock().unwrap().len(),
        0,
        "planning a recovered final answer asks the Provider nothing"
    );
    pause.release();

    for _ in 0..500 {
        let done = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .is_some_and(|view| {
                matches!(
                    view.status,
                    neha_record::state::RunStatus::Succeeded
                        | neha_record::state::RunStatus::Failed
                )
            });
        if done {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    {
        let request = {
            let recorded = recorded.lock().unwrap();
            assert_eq!(recorded.len(), 1, "the replanned Run asks once");
            request_texts(&recorded[0])
        };
        assert!(
            request.iter().any(|text| text == "the recorded answer"),
            "the replay keeps the recorded answer: {request:?}"
        );
        assert_eq!(
            request.last().map(String::as_str),
            Some("steer me"),
            "the steer is the last turn the replayed Run reads: {request:?}"
        );
    }
    let events = record(directory.path()).await;
    assert_eq!(
        events_of_run(&events, EventKind::RunFinished, run)[0].data["status"],
        "succeeded"
    );
    let replies = replies_of_run(&events, run);
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_eq!(replies[1].data["consumed_steers"], json!([steer_message]));

    socket.close(None).await.unwrap();
    running.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_reads_a_steer_whose_reply_never_landed() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let (base, provider_task, _gates, recorded) =
        gated_provider(vec![text("the answer after the restart")]).await;
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let provider = Id::new();
    let model = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let steer_message = Id::new();
    let run = Id::new();
    let command_id = Id::new();
    neha_space::secrets::Secrets::for_test(&home)
        .await
        .unwrap()
        .store_provider_key(provider, "sk-test")
        .await
        .unwrap();
    std::fs::create_dir_all(home.bot_workspace_dir(computer, bot)).unwrap();
    let store = Store::open_fast_for_test(&home).await.unwrap();
    let drafts = vec![
        EventDraft::new(
            EventKind::UserJoined,
            Author::User(user),
            json!({"display_name": "Ada", "is_admin": true}),
        ),
        EventDraft::new(
            EventKind::ProviderAdded,
            Author::User(user),
            json!({
                "provider": provider,
                "protocol": "chat_completions",
                "base_url": base,
                "models": [{
                    "id": model,
                    "name": "test-model",
                    "context_limit": 128_000,
                    "max_output": 8_192,
                    "reads_images": false,
                }],
                "default_model": model,
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({"computer": computer, "owner": user, "kind": "managed", "workspace": home.workspace_dir(computer).to_string_lossy()}),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({"bot": bot, "owner": user, "name": "Scout", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "first request", "run": run}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "message": message,
                "command": command_id,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command_id,
                "message": message,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": steer_message, "chat": chat, "text": "steer me"}),
        ),
        EventDraft::new(
            EventKind::RunSteered,
            Author::User(user),
            json!({"run": run, "message": steer_message}),
        ),
    ];
    store
        .append(AppendRequest::new(command_id, "seed", drafts))
        .await
        .unwrap();
    store.close().await.unwrap();
    rebuild_projections_offline(&home).await;

    let running = crate::start(home, 0).await.unwrap();
    for _ in 0..500 {
        let done = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .is_some_and(|view| {
                matches!(
                    view.status,
                    neha_record::state::RunStatus::Succeeded
                        | neha_record::state::RunStatus::Failed
                )
            });
        if done {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    {
        let view = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(view.status, neha_record::state::RunStatus::Succeeded);
        let messages = running
            .test_fields()
            .store
            .reader()
            .messages_after(view.chat, None, Seq::ZERO, None)
            .await
            .unwrap();
        assert_eq!(
            messages.last().unwrap().text,
            "the answer after the restart"
        );
    }
    let request = {
        let recorded = recorded.lock().unwrap();
        assert_eq!(recorded.len(), 1, "the interrupted step asks once");
        request_texts(&recorded[0])
    };
    assert!(
        request.iter().any(|text| text == "steer me"),
        "a request that never recorded its reply re-reads the steer: {request:?}"
    );
    running.shutdown().await;
    provider_task.abort();
    let events = record(directory.path()).await;
    let replies = replies_of_run(&events, run);
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0].data["consumed_steers"], json!([steer_message]));
}

#[tokio::test(flavor = "multi_thread")]
async fn per_bot_concurrency_cap_queues_with_busy_elsewhere_and_wakes_on_waiting() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    // Slot 1 asks for a shell Approval (transitions from Running to Waiting),
    // Slots 2 and 3 hold on provider gates, and Slot 4 completes as soon as
    // Slot 1 enters Waiting (Waiting Runs do not occupy a concurrency slot).
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold_tool("shell", json!({"command": "printf slot1"})),
        hold("slot 2 done"),
        hold("slot 3 done"),
        text("slot 4 done"),
        text("slot 1 after approval"),
    ])
    .await;
    let (bot, chat, _) = tool_bot(&mut socket, base).await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::RuleAdd {
            bot,
            effect: neha::record::RuleEffect::Ask,
            tool: "shell".to_owned(),
            command_prefix: None,
            path_prefix: None,
            skill: None,
            script: None,
            server: None,
            computer: None,
        },
    )
    .await;
    let group1 = super::board::create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let group2 = super::board::create_group_with_bot(&mut socket, bot, Vec::new()).await;
    let group3 = super::board::create_group_with_bot(&mut socket, bot, Vec::new()).await;

    let send_group = |chat: Id, text: &str| {
        CommandCall::MessageSend(MessageSend {
            chat,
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

    // Fill all 3 concurrent Main slots (default cap = 3).
    let run1 = run_of(&submit(&mut socket, chat, "slot 1", None).await);
    wait_for_requests(&recorded, 1).await;
    wait_status(&mut socket, run1, "running").await;

    let run2 = run_of(&command(&mut socket, Id::new(), send_group(group1, "slot 2")).await);
    wait_for_requests(&recorded, 2).await;
    wait_status(&mut socket, run2, "running").await;

    let run3 = run_of(&command(&mut socket, Id::new(), send_group(group2, "slot 3")).await);
    wait_for_requests(&recorded, 3).await;
    wait_status(&mut socket, run3, "running").await;

    // 4th conversation queues at position 1 with busy_elsewhere = true.
    let fourth = command_wire(&mut socket, Id::new(), send_group(group3, "slot 4")).await;
    assert_eq!(fourth["targets"][0]["kind"], "queued", "{fourth}");
    assert_eq!(fourth["targets"][0]["position"], 1, "{fourth}");
    assert_eq!(
        fourth["targets"][0]["busy_elsewhere"],
        json!(true),
        "send receipt reports busy_elsewhere when at the per-Bot cap: {fourth}"
    );
    let run4 = id_of(&fourth["targets"][0]["run"]);
    let shown4 = show_run(&mut socket, run4).await;
    assert_eq!(shown4["status"], "queued", "{shown4}");
    assert_eq!(shown4["position"], 1, "{shown4}");
    assert_eq!(
        shown4["busy_elsewhere"],
        json!(true),
        "run_show reports busy_elsewhere while parked at the cap: {shown4}"
    );

    // Release gate 0 so run1 requests an Approval and enters `waiting`.
    // Waiting Runs release their concurrency slot, so run4 runs and finishes
    // while run2 and run3 are still held!
    gates[0].open();
    wait_status(&mut socket, run1, "waiting").await;
    assert_eq!(wait_run(&mut socket, run4).await["status"], "succeeded");
    assert_eq!(show_run(&mut socket, run2).await["status"], "running");
    assert_eq!(show_run(&mut socket, run3).await["status"], "running");

    // Clean up remaining Runs.
    gates[1].open();
    gates[2].open();
    assert_eq!(wait_run(&mut socket, run2).await["status"], "succeeded");
    assert_eq!(wait_run(&mut socket, run3).await["status"], "succeeded");
    command(&mut socket, Id::new(), CommandCall::RunStop { run: run1 }).await;
    wait_status(&mut socket, run1, "cancelled").await;

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subagent_delivery_runs_exactly_once_while_bot_runs_concurrent_conversation() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _owner) = admin(&running, &invite).await;
    let (base, provider_task, gates, _child_gates, recorded) = subagent_gated_provider(
        vec![
            hold("group stays running"),
            tool(
                neha_loop::tools::SUBAGENT_SPAWN,
                json!({"title": "Finder", "prompt": "Look up fact"}),
            ),
            text("parent done"),
            text("delivered finding"),
        ],
        vec![text("child finding")],
    )
    .await;
    let (bot, chat, _) = tool_bot(&mut socket, base).await;
    let group = super::board::create_group_with_bot(&mut socket, bot, Vec::new()).await;

    // Hold a concurrent Main Run in `group` on gates[0].
    let group_run = run_of(
        &command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group,
                text: "hold group".to_owned(),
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
            }),
        )
        .await,
    );
    wait_status(&mut socket, group_run, "running").await;
    wait_for_requests(&recorded, 1).await;

    // Concurrently run in 1:1 Chat, spawning a Subagent whose delivery must
    // arrive cleanly while `group_run` stays running.
    let chat_run = run_of(&submit(&mut socket, chat, "spawn helper", None).await);
    assert_eq!(wait_run(&mut socket, chat_run).await["status"], "succeeded");

    // Wait for the Subagent delivery Run to finish in `chat` while `group_run`
    // is still held running.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let deliveries: Vec<neha::record::Event> = live_record(&running)
            .await
            .into_iter()
            .filter(|event| {
                event.kind == EventKind::RunQueued
                    && event.data["origin"] == json!("subagent_delivery")
                    && event.data["chat"] == json!(chat)
            })
            .collect();
        if let Some(first) = deliveries.first() {
            let delivery_run = id_of(&first.data["run"]);
            assert_eq!(
                wait_run(&mut socket, delivery_run).await["status"],
                "succeeded"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "subagent delivery Run was never queued while another container ran"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(show_run(&mut socket, group_run).await["status"], "running");
    gates[0].open();
    assert_eq!(
        wait_run(&mut socket, group_run).await["status"],
        "succeeded"
    );

    let delivery_count = live_record(&running)
        .await
        .into_iter()
        .filter(|event| {
            event.kind == EventKind::RunQueued && event.data["origin"] == json!("subagent_delivery")
        })
        .count();
    assert_eq!(
        delivery_count, 1,
        "Subagent delivery must run exactly once even with concurrent Main lanes"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn same_bot_runs_sibling_group_threads_concurrently_and_wakes_parked_thread() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 2\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold("thread 1 answer"),
        hold("thread 2 answer"),
        text("thread 3 answer"),
        text("thread 1 follow-up"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Parallel Threads".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();

    // Thread 1 root message starts immediately at position 1.
    let send_root = |text: &str, reply_to: Option<Id>, mode: Option<InFlightMode>| {
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            reply_to,
            in_flight_mode: mode,
            app_context: Vec::new(),
            locale: None,
        })
    };
    let t1_send = command(&mut socket, Id::new(), send_root("thread 1", None, None)).await;
    let t1_root = id_of(&t1_send["message"]);
    let t1_run = run_of(&t1_send);
    assert_eq!(t1_send["position"], 1, "{t1_send}");
    wait_status(&mut socket, t1_run, "running").await;
    wait_for_requests(&recorded, 1).await;

    // A second brand-new Group Root message opens Thread 2 and runs in
    // parallel with Thread 1 on the same Bot (no collision on thread=None).
    let t2_send = command(&mut socket, Id::new(), send_root("thread 2", None, None)).await;
    let t2_root = id_of(&t2_send["message"]);
    let t2_run = run_of(&t2_send);
    assert_eq!(t2_send["position"], 1, "{t2_send}");
    wait_status(&mut socket, t2_run, "running").await;
    wait_for_requests(&recorded, 2).await;

    // Group projection exposes both active Runs tagged with their Thread IDs.
    let shown_group = command(&mut socket, Id::new(), CommandCall::GroupShow { group }).await;
    let active_runs = shown_group["active_runs"].as_array().unwrap();
    assert!(
        active_runs
            .iter()
            .any(|s| s["run"] == json!(t1_run) && s["thread_id"] == json!(t1_root)),
        "active_runs should tag Thread 1's Run: {active_runs:?}"
    );
    assert!(
        active_runs
            .iter()
            .any(|s| s["run"] == json!(t2_run) && s["thread_id"] == json!(t2_root)),
        "active_runs should tag Thread 2's Run: {active_runs:?}"
    );

    // Same-Thread follow-up still serializes behind Thread 1 at position 2.
    let t1_followup = command(
        &mut socket,
        Id::new(),
        send_root("thread 1 queued", Some(t1_root), Some(InFlightMode::Queue)),
    )
    .await;
    let t1_followup_run = run_of(&t1_followup);
    assert_eq!(t1_followup["position"], 2, "{t1_followup}");

    // Thread 3 opens a new Thread lane (position 1) but parks behind
    // `max_concurrent_runs_per_bot = 2`.
    let t3_send = command(&mut socket, Id::new(), send_root("thread 3", None, None)).await;
    let t3_run = run_of(&t3_send);
    assert_eq!(t3_send["position"], 1, "{t3_send}");
    assert_eq!(show_run(&mut socket, t3_run).await["status"], "queued");

    // Finishing Thread 2 frees one concurrency slot and wakes parked sibling
    // Thread 3 in the same Group automatically.
    gates[1].open();
    assert_eq!(wait_run(&mut socket, t2_run).await["status"], "succeeded");
    assert_eq!(wait_run(&mut socket, t3_run).await["status"], "succeeded");

    // Finishing Thread 1 advances Thread 1's queued follow-up.
    gates[0].open();
    assert_eq!(wait_run(&mut socket, t1_run).await["status"], "succeeded");
    assert_eq!(
        wait_run(&mut socket, t1_followup_run).await["status"],
        "succeeded"
    );

    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

fn space_limits_update_call(
    max_concurrent_runs_per_bot: neha::surface::SpaceLimitPatch,
    max_concurrent_subagents: neha::surface::SpaceLimitPatch,
    automations_concurrent: neha::surface::SpaceLimitPatch,
) -> CommandCall {
    CommandCall::SpaceLimitsUpdate(neha::surface::SpaceLimitsUpdate {
        max_concurrent_runs_per_bot,
        max_concurrent_subagents,
        automations_concurrent,
    })
}

fn group_root_message(group: Id, bot: Id, text: &str) -> CommandCall {
    CommandCall::MessageSend(MessageSend {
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
}

async fn group_with_bot(socket: &mut Socket, bot: Id) -> Id {
    let created = command(
        socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Concurrency".to_owned(),
            users: Vec::new(),
            bots: vec![bot],
            public: false,
        }),
    )
    .await;
    id_of(&created["group"])
}

#[tokio::test(flavor = "multi_thread")]
async fn raising_space_concurrency_limit_wakes_a_parked_main_run() {
    use neha::surface::SpaceLimitPatch;

    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 1\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) =
        gated_provider(vec![hold("first answer"), hold("second answer")]).await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = group_with_bot(&mut socket, bot).await;

    let first = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "first"),
        )
        .await,
    );
    wait_status(&mut socket, first, "running").await;
    wait_for_requests(&recorded, 1).await;
    let second = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "second"),
        )
        .await,
    );
    assert_eq!(show_run(&mut socket, second).await["status"], "queued");

    let updated = command(
        &mut socket,
        Id::new(),
        space_limits_update_call(
            SpaceLimitPatch::Set(2),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        ),
    )
    .await;
    assert_eq!(
        updated["limits"]["max_concurrent_runs_per_bot"]["value"],
        json!(2)
    );
    assert_eq!(
        updated["limits"]["max_concurrent_runs_per_bot"]["source"],
        json!("space")
    );
    wait_status(&mut socket, second, "running").await;
    wait_for_requests(&recorded, 2).await;

    gates[0].open();
    gates[1].open();
    assert_eq!(
        wait_run(&mut socket, first).await["status"],
        json!("succeeded")
    );
    assert_eq!(
        wait_run(&mut socket, second).await["status"],
        json!("succeeded")
    );
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lowering_space_concurrency_limit_keeps_active_runs_and_queues_new_work() {
    use neha::surface::SpaceLimitPatch;

    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 2\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold("first answer"),
        hold("second answer"),
        hold("third answer"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = group_with_bot(&mut socket, bot).await;

    let first = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "first"),
        )
        .await,
    );
    wait_status(&mut socket, first, "running").await;
    wait_for_requests(&recorded, 1).await;
    let second = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "second"),
        )
        .await,
    );
    wait_status(&mut socket, second, "running").await;
    wait_for_requests(&recorded, 2).await;
    let third = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "third"),
        )
        .await,
    );
    assert_eq!(show_run(&mut socket, third).await["status"], "queued");

    let lowered = command(
        &mut socket,
        Id::new(),
        space_limits_update_call(
            SpaceLimitPatch::Set(1),
            SpaceLimitPatch::Keep,
            SpaceLimitPatch::Keep,
        ),
    )
    .await;
    assert_eq!(lowered["active_above_limit"], json!(true));
    assert_eq!(show_run(&mut socket, first).await["status"], "running");
    assert_eq!(show_run(&mut socket, second).await["status"], "running");
    assert_eq!(show_run(&mut socket, third).await["status"], "queued");

    // Finishing one active Run leaves one active Run against the new limit of
    // one, so the queued third Run must stay queued.
    gates[0].open();
    assert_eq!(
        wait_run(&mut socket, first).await["status"],
        json!("succeeded")
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(show_run(&mut socket, third).await["status"], "queued");

    // Finishing the second active Run finally frees the slot.
    gates[1].open();
    assert_eq!(
        wait_run(&mut socket, second).await["status"],
        json!("succeeded")
    );
    wait_status(&mut socket, third, "running").await;
    wait_for_requests(&recorded, 3).await;
    gates[2].open();
    assert_eq!(
        wait_run(&mut socket, third).await["status"],
        json!("succeeded")
    );
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn freed_main_slot_wakes_the_earliest_queued_lane_only() {
    let (_dir, running, invite) =
        running_with_config("[limits]\nmax_concurrent_runs_per_bot = 1\n").await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, gates, recorded) = gated_provider(vec![
        hold("active answer"),
        hold("older queued answer"),
        hold("younger queued answer"),
    ])
    .await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group = group_with_bot(&mut socket, bot).await;

    let active = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "active"),
        )
        .await,
    );
    wait_status(&mut socket, active, "running").await;
    wait_for_requests(&recorded, 1).await;
    let older = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "older"),
        )
        .await,
    );
    let younger = run_of(
        &command(
            &mut socket,
            Id::new(),
            group_root_message(group, bot, "younger"),
        )
        .await,
    );
    assert_eq!(show_run(&mut socket, older).await["status"], "queued");
    assert_eq!(show_run(&mut socket, younger).await["status"], "queued");

    gates[0].open();
    assert_eq!(
        wait_run(&mut socket, active).await["status"],
        json!("succeeded")
    );
    wait_status(&mut socket, older, "running").await;
    wait_for_requests(&recorded, 2).await;
    assert_eq!(
        show_run(&mut socket, younger).await["status"],
        "queued",
        "the younger lane must not steal the single freed slot"
    );

    gates[1].open();
    assert_eq!(
        wait_run(&mut socket, older).await["status"],
        json!("succeeded")
    );
    wait_status(&mut socket, younger, "running").await;
    wait_for_requests(&recorded, 3).await;
    gates[2].open();
    assert_eq!(
        wait_run(&mut socket, younger).await["status"],
        json!("succeeded")
    );
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}
