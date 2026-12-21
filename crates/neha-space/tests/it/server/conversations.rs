//! Chats, messages, send receipts, and conversation projections.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_round_trip_writes_messages_and_a_run() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = fake_provider().await;

    let provider = command(&mut socket, Id::new(), provider_add(base)).await;
    let provider_id: Id = serde_json::from_value(provider["provider"].clone()).unwrap();
    assert!(
        provider["models"]
            .as_array()
            .is_some_and(|models| models.len() == 1)
    );

    let models = command(&mut socket, Id::new(), CommandCall::ModelList).await;
    assert_eq!(models.as_array().unwrap().len(), 1);
    assert_eq!(models[0]["is_default"], true);
    assert_eq!(models[0]["provider"], serde_json::json!(provider_id));

    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let bot_id: Id = serde_json::from_value(bot["bot"]["id"].clone()).unwrap();
    assert_eq!(bot["computer"]["kind"], "hosted");

    let sent = send(&mut socket, chat, "hello").await;
    assert_eq!(sent["status"], "succeeded");
    assert_eq!(sent["text"], "Hello from fake");
    let run = run_of(&sent);

    let messages = command(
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
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert_eq!(messages[1]["text"], "Hello from fake");

    let shown = command(&mut socket, Id::new(), CommandCall::RunShow { run }).await;
    assert_eq!(shown["status"], "succeeded");
    assert_eq!(shown["bot"], serde_json::json!(bot_id));

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_keeps_the_record_and_the_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::open(dir.path()).unwrap();
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = String::new();
    let mut socket = admin_socket(&first, &invite).await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: Some(neha::surface::BotPicture::Dice {
                colour: neha::surface::BotPictureColour::Magenta,
                value: 7,
            }),

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    socket.close(None).await.unwrap();
    first.shutdown().await;

    let second = crate::start(home, 0).await.unwrap();
    let signed_in = neha_space::test_support::server::sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, signed_in["token"].as_str().unwrap()).await;
    let messages = command(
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
    assert_eq!(messages.as_array().unwrap().len(), 0);
    let bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let scout = bots
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "Scout")
        .expect("Scout survives restart");
    assert_eq!(
        scout["picture"],
        serde_json::json!({"engine": "dice", "colour": "magenta", "value": 7})
    );
    socket.close(None).await.unwrap();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_list_projects_a_working_chat_and_an_idle_one() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, gates, _recorded) = gated_provider(vec![hold("done")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();

    // A Chat with no run is idle, in the list and under its Bot.
    let view = chat_view(&mut socket, chat).await;
    assert_eq!(view["status"], "idle");
    assert!(
        view["active_run"].is_null(),
        "an idle Chat follows no run: {view}"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["chat"]["status"], "idle");
    assert!(shown["chat"]["active_run"].is_null());

    // A queued run makes the Chat work before the Model answers.
    let queued = submit(&mut socket, chat, "hello", None).await;
    let run = run_of(&queued);
    let view = chat_view(&mut socket, chat).await;
    assert_eq!(view["status"], "working", "a queued run works: {view}");
    assert_eq!(view["active_run"], json!(run));
    wait_status(&mut socket, run, "running").await;
    assert_eq!(chat_view(&mut socket, chat).await["status"], "working");

    // The reply ends the run, and the Chat settles back to idle.
    gates[0].open();
    let finished = wait_run(&mut socket, run).await;
    assert_eq!(finished["status"], "succeeded");
    let view = chat_view(&mut socket, chat).await;
    assert_eq!(view["status"], "idle");
    assert!(
        view["active_run"].is_null(),
        "an ended Chat follows no run: {view}"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_replays_the_chat_status() {
    let dir = tempfile::tempdir().unwrap();
    let root = test_home(dir.path());
    let first = crate::start(root.clone(), 0).await.unwrap();
    let invite = String::new();
    let mut local = local_bot(
        &first,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            ScriptedReply::StreamError {
                code: "invalid_request_error".to_owned(),
                message: "the denied step cannot continue".to_owned(),
            },
            hold("new done"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "run pwd", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();
    let view = chat_view(&mut local.socket, local.chat).await;
    assert_eq!(view["status"], "waiting");
    assert_eq!(view["active_run"], json!(run));

    let provider_task = local.provider_task;
    local.device.close(None).await.unwrap();
    local.socket.close(None).await.unwrap();
    first.shutdown().await;

    // A fresh start projects the same state from the record again.
    let second = crate::start(root.clone(), 0).await.unwrap();
    let token = sign_in(&second, "Ada").await;
    let mut socket = open_socket(&second, &token).await;
    // The resumed Run needs its Computer online even though the denied action
    // starts nothing.
    let mut device = connect_computer(&second, &local.machine, local.computer).await;
    wait_online(&mut socket, local.computer).await;
    let view = chat_view(&mut socket, local.chat).await;
    assert_eq!(
        view["status"], "waiting",
        "a restart projects the waiting run: {view}"
    );
    assert_eq!(view["active_run"], json!(run));

    // The denial resumes the Run, whose next Model request fails; the
    // projection follows.
    decide_approval(&mut socket, approval, false, false).await;
    assert_eq!(wait_run(&mut socket, run).await["status"], "failed");
    let view = chat_view(&mut socket, local.chat).await;
    assert_eq!(view["status"], "failed");
    assert!(
        view["active_run"].is_null(),
        "a failed Chat follows no run: {view}"
    );

    // A new run in the Chat works again as soon as it queues; here it reads
    // the scripted answer and ends, so the Chat no longer fails.
    let next = run_of(&submit(&mut socket, local.chat, "run pwd again", None).await);
    assert_eq!(wait_run(&mut socket, next).await["status"], "succeeded");
    assert_eq!(
        last_message(&mut socket, local.chat).await["text"],
        "new done"
    );
    let view = chat_view(&mut socket, local.chat).await;
    assert_ne!(view["status"], "failed");
    assert!(view["active_run"].is_null());

    device.close(None).await.unwrap();
    provider_task.abort();
    socket.close(None).await.unwrap();
    second.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_list_keeps_the_later_failure_after_an_earlier_success() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "pwd"})),
            text("second done"),
            ScriptedReply::StreamError {
                code: "invalid_request_error".to_owned(),
                message: "the denied step cannot continue".to_owned(),
            },
        ],
    )
    .await;

    // The first request asks before its action and waits. The second request
    // behind it answers instead of waiting: a waiting run does not hold its
    // Bot's queue.
    let first = submit(&mut local.socket, local.chat, "run pwd", None).await;
    let first = run_of(&first);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    let second = submit(&mut local.socket, local.chat, "second", None).await;
    let second = run_of(&second);
    assert_eq!(
        chat_view(&mut local.socket, local.chat).await["status"],
        "waiting"
    );

    // A waiting run does not hold the run behind it, so the second succeeds
    // while the first one waits.
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );
    let view = chat_view(&mut local.socket, local.chat).await;
    assert_eq!(
        view["status"], "waiting",
        "the wait outranks the newer run: {view}"
    );
    assert_eq!(view["active_run"], json!(first));

    // Denying the first action resumes it, and its next Model request fails.
    // Its end is the latest event that ended a run, so the Chat stays failed;
    // the newer success must not hide it.
    decide_approval(&mut local.socket, approval, false, false).await;
    assert_eq!(wait_run(&mut local.socket, first).await["status"], "failed");
    let view = chat_view(&mut local.socket, local.chat).await;
    assert_eq!(
        view["status"], "failed",
        "the later failure outlives the earlier success: {view}"
    );
    assert!(view["active_run"].is_null());

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_send_returns_the_target_receipt() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = fake_provider().await;
    command(&mut socket, Id::new(), provider_base(base)).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let receipt = command_wire(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "hello".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;

    // The receipt names the Message, its sender, and the Run; it has exactly
    // those keys and deserializes into the wire type.
    let mut keys = receipt
        .as_object()
        .expect("a receipt object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(keys, ["message", "sender", "targets"], "{receipt}");
    let parsed: neha::surface::MessageSendResult =
        serde_json::from_value(receipt.clone()).expect("a valid Message result");
    let neha::surface::DispatchTarget::Queued {
        bot: target_bot,
        run,
        position,
        cwd,
        busy_elsewhere,
    } = parsed.targets.first().expect("one target")
    else {
        panic!("a queued target: {receipt}");
    };
    assert_eq!(*target_bot, bot);
    assert_eq!(*position, 1);
    assert!(cwd.is_none());
    assert!(busy_elsewhere.is_none());
    assert_eq!(wait_run(&mut socket, *run).await["status"], "succeeded");

    // A Group Message that addresses no Bot still has a receipt.
    let group = command(
        &mut socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Empty".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(group["group"].clone()).unwrap();
    let receipt = command_wire(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "hello".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let parsed: neha::surface::MessageSendResult =
        serde_json::from_value(receipt.clone()).expect("a valid Message result");
    assert!(parsed.targets.is_empty(), "{receipt}");

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_send_replay_changes_nothing() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = fake_provider().await;
    command(&mut socket, Id::new(), provider_base(base)).await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let send = Id::new();
    let message = CommandCall::MessageSend(MessageSend {
        chat,
        text: "hello".to_owned(),
        file: None,
        files: Vec::new(),

        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
        locale: None,
    });

    let first = command(&mut socket, send, message.clone()).await;
    assert_eq!(first["status"], "queued");
    let run = run_of(&first);
    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded");

    // A replay answers with the settled enqueue snapshot and never queues a
    // second run, even after the run has ended.
    let second = command(&mut socket, send, message).await;
    assert_eq!(second["run"], first["run"]);
    assert_eq!(second["status"], "queued");
    let messages = command(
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
    assert_eq!(messages.as_array().unwrap().len(), 2);
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_while_the_run_works_returns_the_snapshot() {
    let (_dir, running, invite) = running().await;
    let (mut first_socket, token) = admin(&running, &invite).await;
    let (base, provider_task, gates, _recorded) =
        gated_provider(vec![hold("Hello from fake")]).await;
    command(&mut first_socket, Id::new(), provider_base(base)).await;
    let bot = command(
        &mut first_socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let command_id = Id::new();
    let queued = command(
        &mut first_socket,
        command_id,
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "hello".to_owned(),
            file: None,
            files: Vec::new(),

            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    assert_eq!(queued["status"], "queued");
    let run = run_of(&queued);
    wait_status(&mut first_socket, run, "running").await;

    // The run still works; a replay of its command returns the settled
    // enqueue snapshot without waiting for the run.
    let mut second_socket = open_socket(&running, &token).await;
    second_socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: command_id,
                command: CommandCall::MessageSend(MessageSend {
                    chat,
                    text: "hello".to_owned(),
                    file: None,
                    files: Vec::new(),

                    cwd: None,
                    cwd_writable: None,
                    mentions: Vec::new(),
                    all_bots: false,
                    reply_to: None,
                    in_flight_mode: None,
                    app_context: Vec::new(),
                    locale: None,
                }),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        match next_frame(&mut second_socket, None).await {
            ServerFrame::Accepted { id } => {
                assert_eq!(id, command_id);
                break;
            }
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
    let result = loop {
        match next_frame(&mut second_socket, None).await {
            ServerFrame::Confirmed { id, result } => {
                assert_eq!(id, command_id);
                break result;
            }
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Event { .. }
            | ServerFrame::Snapshot { .. }
            | ServerFrame::Accepted { .. }
            | ServerFrame::Committed { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    };
    assert_eq!(result["targets"][0]["kind"], "queued");
    gates[0].open();
    assert_eq!(
        wait_status(&mut first_socket, run, "succeeded").await["status"],
        "succeeded"
    );

    let messages = command(
        &mut first_socket,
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
    assert_eq!(messages.as_array().unwrap().len(), 2);
    first_socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_provider_leaves_a_failure_message_and_run() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = failing_provider().await;
    command(&mut socket, Id::new(), provider_base(base)).await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();

    let result = send(&mut socket, chat, "hello").await;

    assert_eq!(result["status"], "failed");
    let messages = command(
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
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert!(
        messages[1]["text"]
            .as_str()
            .unwrap()
            .contains("could not answer")
    );
    let run = run_of(&result);
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["status"], "failed");
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_provider_key_fails_the_next_run() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = fake_provider().await;
    let added = command(&mut socket, Id::new(), provider_base(base)).await;
    let provider: Id = serde_json::from_value(added["provider"].clone()).unwrap();
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let database = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        running.server_home().join("db/neha.sqlite3").display()
    ))
    .await
    .unwrap();
    sqlx::query("DELETE FROM space_secrets WHERE name = ?")
        .bind(format!("provider:{provider}"))
        .execute(&database)
        .await
        .unwrap();
    database.close().await;

    // The Message is recorded; the Run fails before a Model call and the Bot
    // says why.
    let result = send(&mut socket, chat, "hello").await;
    assert_eq!(result["status"], "failed");
    let shown = show_run(&mut socket, run_of(&result)).await;
    assert_eq!(shown["status"], "failed");
    let messages = command(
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
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert!(
        messages[1]["text"]
            .as_str()
            .unwrap()
            .contains("key is missing"),
        "{}",
        messages[1]["text"]
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn message_pagination_capability_negotiation_and_frame_budget() {
    let (_dir, running, invite) = running().await;
    let (mut legacy_socket, token) = admin(&running, &invite).await;
    let bot = command(
        &mut legacy_socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let owner_id: Id = serde_json::from_value(bot["bot"]["owner"].clone()).unwrap();

    // Seed 220 messages in the Chat.
    let drafts = (0..220usize)
        .map(|idx| {
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner_id),
                json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": format!("history-{idx}"),
                }),
            )
        })
        .collect::<Vec<_>>();
    running
        .append_for_test(AppendRequest::new(Id::new(), "seed-220", drafts))
        .await
        .unwrap();

    // 1) Legacy socket without `message_pagination_v1` receives a bare Array capped at 200 newest messages.
    let legacy_res = command(
        &mut legacy_socket,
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
    let legacy_arr = legacy_res
        .as_array()
        .expect("legacy client receives a bare array");
    assert_eq!(legacy_arr.len(), neha::surface::MAX_MESSAGE_PAGE_LIMIT);
    assert_eq!(legacy_arr[0]["text"], json!("history-20"));
    assert_eq!(legacy_arr[199]["text"], json!("history-219"));

    // 2) Capable socket with `message_pagination_v1` receives `MessagePage` defaulting to 50 newest messages.
    let mut paged_socket = open_socket_with(
        &running,
        &token,
        &[neha::surface::MESSAGE_PAGINATION_CAPABILITY],
    )
    .await;
    let page = command(
        &mut paged_socket,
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
    let page_msgs = page["messages"].as_array().unwrap();
    assert_eq!(page_msgs.len(), neha::surface::DEFAULT_MESSAGE_PAGE_LIMIT);
    assert_eq!(page_msgs[0]["text"], json!("history-170"));
    assert_eq!(page_msgs[49]["text"], json!("history-219"));
    assert_eq!(page["has_more"], json!(true));
    let older_cursor: Seq = serde_json::from_value(page["older_cursor"].clone()).unwrap();

    let prev = command(
        &mut paged_socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: Some(older_cursor),
            limit: Some(50),
            message: None,
        },
    )
    .await;
    let prev_msgs = prev["messages"].as_array().unwrap();
    assert_eq!(prev_msgs.len(), 50);
    assert_eq!(prev_msgs[0]["text"], json!("history-120"));
    assert_eq!(prev_msgs[49]["text"], json!("history-169"));
    assert_eq!(prev["has_more"], json!(true));

    // 3) Frame-budget trimmer keeps oversized message pages below `MAX_FRAME_BYTES` without killing the socket.
    let big_text = "x".repeat(400_000);
    let big_drafts = (0..4usize)
        .map(|idx| {
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner_id),
                json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": format!("big-{idx}:{big_text}"),
                }),
            )
        })
        .collect::<Vec<_>>();
    running
        .append_for_test(AppendRequest::new(Id::new(), "seed-big", big_drafts))
        .await
        .unwrap();
    let trimmed = command(
        &mut paged_socket,
        Id::new(),
        CommandCall::ChatRead {
            chat,
            from: None,
            before_seq: None,
            limit: Some(50),
            message: None,
        },
    )
    .await;
    let trimmed_bytes = serde_json::to_vec(&trimmed).unwrap().len();
    assert!(
        trimmed_bytes < neha::surface::MAX_FRAME_BYTES,
        "trimmed page {trimmed_bytes} must fit under MAX_FRAME_BYTES"
    );
    let trimmed_msgs = trimmed["messages"].as_array().unwrap();
    assert!(!trimmed_msgs.is_empty() && trimmed_msgs.len() <= 2);
    assert_eq!(trimmed["has_more"], json!(true));
    assert!(trimmed.get("older_cursor").is_some());
    assert!(
        trimmed_msgs.last().unwrap()["text"]
            .as_str()
            .unwrap()
            .starts_with("big-3:")
    );

    legacy_socket.close(None).await.unwrap();
    paged_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn large_message_chat_opens_with_bounded_frame() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Bench".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let owner_id: Id = serde_json::from_value(bot["bot"]["owner"].clone()).unwrap();

    // Seed 1,000 messages (20x the 50-message default page limit) to verify
    // ChatRead returns only the latest page within the frame budget.
    for batch in 0..2usize {
        let drafts = (0..500usize)
            .map(|offset| {
                let idx = batch * 500 + offset;
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(owner_id),
                    json!({
                        "message": Id::new(),
                        "chat": chat,
                        "text": format!("message #{idx}: steady conversation history payload"),
                    }),
                )
            })
            .collect::<Vec<_>>();
        running
            .append_for_test(AppendRequest::new(
                Id::new(),
                format!("seed-1k-{batch}"),
                drafts,
            ))
            .await
            .unwrap();
    }

    let mut paged = open_socket_with(
        &running,
        &token,
        &[neha::surface::MESSAGE_PAGINATION_CAPABILITY],
    )
    .await;
    let page = command(
        &mut paged,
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
    let frame_bytes = serde_json::to_vec(&page).unwrap().len();
    let msgs = page["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), neha::surface::DEFAULT_MESSAGE_PAGE_LIMIT);
    assert_eq!(page["has_more"], json!(true));
    assert!(
        msgs[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("message #950:")
    );
    assert!(
        msgs[49]["text"]
            .as_str()
            .unwrap()
            .starts_with("message #999:")
    );
    assert!(
        frame_bytes < 200 * 1024,
        "large-chat open frame was {frame_bytes} bytes (limit 200 KiB)"
    );

    socket.close(None).await.unwrap();
    paged.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_send_carries_several_files_and_refuses_unscoped_or_too_many() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task) = fake_provider().await;
    command(&mut socket, Id::new(), provider_base(base)).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let first: Value = upload(
        &running,
        &token,
        chat,
        "first.png",
        "image/png",
        b"one".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let second: Value = upload(
        &running,
        &token,
        chat,
        "second.pdf",
        "application/pdf",
        b"two".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let first: Id = serde_json::from_value(first["id"].clone()).unwrap();
    let second: Id = serde_json::from_value(second["id"].clone()).unwrap();

    let sent = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "both".to_owned(),
            file: None,
            files: vec![first, second],
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    wait_run(&mut socket, run_of(&sent)).await;
    let messages = command(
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
    let carrier = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "both")
        .expect("the multi-file Message");
    assert_eq!(carrier["file"], json!(first));
    assert_eq!(carrier["files"], json!([first, second]));

    // A Client that predates `files` still sends its single `file`.
    let legacy = command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "legacy".to_owned(),
            file: Some(second),
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    wait_run(&mut socket, run_of(&legacy)).await;
    let messages = command(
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
    let carrier = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "legacy")
        .expect("the legacy Message");
    assert_eq!(carrier["file"], json!(second));
    assert_eq!(carrier["files"], json!([second]));

    // A second Conversation's File cannot ride on this Chat's Message.
    let other = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Writer".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let other_chat: Id = serde_json::from_value(other["chat"]["id"].clone()).unwrap();
    let foreign: Value = upload(
        &running,
        &token,
        other_chat,
        "foreign.txt",
        "text/plain",
        b"foreign".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let foreign: Id = serde_json::from_value(foreign["id"].clone()).unwrap();
    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "bad".to_owned(),
            file: None,
            files: vec![first, foreign],
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .unwrap_err();
    assert!(
        error.1.contains("File must belong to the Chat"),
        "a foreign File must be refused: {error:?}"
    );

    // More Files than one Message carries are refused before any write.
    let too_many: Vec<Id> = (0..=neha::record::MAX_MESSAGE_FILES)
        .map(|_| Id::new())
        .collect();
    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "too many".to_owned(),
            file: None,
            files: too_many,
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .unwrap_err();
    assert!(
        error.1.contains("at most 10 Files"),
        "more than ten Files must be refused: {error:?}"
    );

    // A caller that did not declare the multi-File capability is refused
    // instead of being narrowed silently to the first File.
    let mut legacy = super::open_socket_with(&running, &token, &[]).await;
    let (code, message) = try_command(
        &mut legacy,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "legacy client".to_owned(),
            file: None,
            files: vec![first, second],
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(code, ErrorCode::Forbidden);
    assert!(
        message.contains(neha::surface::MESSAGE_FILES_CAPABILITY),
        "the refusal names the capability: {message}"
    );
    legacy.close(None).await.unwrap();

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_send_requires_every_file_to_belong_to_the_group() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Files".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();
    let first: Value = upload(
        &running,
        &token,
        group,
        "one.txt",
        "text/plain",
        b"one".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let second: Value = upload(
        &running,
        &token,
        group,
        "two.txt",
        "text/plain",
        b"two".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let first: Id = serde_json::from_value(first["id"].clone()).unwrap();
    let second: Id = serde_json::from_value(second["id"].clone()).unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "both".to_owned(),
            file: None,
            files: vec![first, second],
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    let history = command(
        &mut socket,
        Id::new(),
        CommandCall::ConversationRead {
            conversation: group,
            from: None,
            thread: None,
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        },
    )
    .await;
    let carrier = history
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "both")
        .expect("the Group Message");
    assert_eq!(carrier["file"], json!(first));
    assert_eq!(carrier["files"], json!([first, second]));

    let other_group = command(
        &mut socket,
        Id::new(),
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "OtherFiles".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
        }),
    )
    .await;
    let other_group: Id = serde_json::from_value(other_group["group"].clone()).unwrap();
    let foreign: Value = upload(
        &running,
        &token,
        other_group,
        "foreign.txt",
        "text/plain",
        b"foreign".to_vec(),
    )
    .await
    .json()
    .await
    .unwrap();
    let foreign: Id = serde_json::from_value(foreign["id"].clone()).unwrap();
    let error = try_command(
        &mut socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            text: "bad".to_owned(),
            file: None,
            files: vec![first, foreign],
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await
    .unwrap_err();
    assert!(
        error.1.contains("Group File must belong to the same Group"),
        "a File from another Group must be refused: {error:?}"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}
