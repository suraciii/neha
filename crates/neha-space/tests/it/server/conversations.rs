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
            working_dir: None,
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
        CommandCall::ChatRead { chat, from: None },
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
async fn a_bot_without_a_provider_cannot_work() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            working_dir: None,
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

    // The Message is accepted, and the Run fails before a Model call with the
    // reason the Bot can tell the User.
    failed_send(&mut socket, chat, "hello", "no default Model").await;
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_command_id_is_not_run_twice() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let command_id = Id::new();
    let create = CommandCall::BotCreate(BotCreate {
        working_dir: None,
        description: None,
        name: "Scout".to_owned(),
        computer: None,
        thinking: None,

        model: None,
        picture: None,

        instructions: None,
    });

    let (first_seq, first) = try_command(&mut socket, command_id, create.clone())
        .await
        .unwrap();
    let (second_seq, second) = try_command(&mut socket, command_id, create).await.unwrap();

    assert_eq!(first, second);
    assert_eq!(first_seq, second_seq);
    let bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    assert_eq!(
        bots.as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["name"] == "Scout")
            .count(),
        1
    );
    socket.close(None).await.unwrap();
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
            working_dir: None,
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
        CommandCall::ChatRead { chat, from: None },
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
            working_dir: None,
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
            working_dir: None,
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
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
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
    } = parsed.targets.first().expect("one target")
    else {
        panic!("a queued target: {receipt}");
    };
    assert_eq!(*target_bot, bot);
    assert_eq!(*position, 1);
    assert!(cwd.is_none());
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
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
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
            working_dir: None,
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

        cwd: None,
        cwd_writable: None,
        mentions: Vec::new(),
        all_bots: false,
        reply_to: None,
        in_flight_mode: None,
        app_context: Vec::new(),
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
        CommandCall::ChatRead { chat, from: None },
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
            working_dir: None,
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

            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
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

                    cwd: None,
                    cwd_writable: None,
                    mentions: Vec::new(),
                    all_bots: false,
                    reply_to: None,
                    in_flight_mode: None,
                    app_context: Vec::new(),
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
        CommandCall::ChatRead { chat, from: None },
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
            working_dir: None,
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
        CommandCall::ChatRead { chat, from: None },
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
            working_dir: None,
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
        CommandCall::ChatRead { chat, from: None },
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
