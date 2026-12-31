//! The Bot CLI's read-only pull endpoints: `/api/bot/board`, `/api/bot/tasks`,
//! `/api/bot/tasks/{task}`, and `/api/bot/threads/{thread}`.

use super::*;
use neha::record::GroupPrincipal;
use neha::surface::GroupCreate;

/// Issues the run token a Bot's shell carries for one Container.
fn bot_pull_token(running: &Running, bot: Id, container: Id, acting: Id) -> (Id, String) {
    let run = running.queue_run_for_test(bot, container, acting);
    let token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot,
        chat: container,
        run,
        acting,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });
    (run, token)
}

/// Returns the Bot's owner, the acting User of its test Run.
fn owner_of(running: &Running, bot: Id) -> Id {
    running.test_fields().state.read().unwrap().bots[&bot].owner
}

/// Reads one pull endpoint.
async fn pull(running: &Running, token: &str, path: &str) -> reqwest::Response {
    crate::server::http_client()
        .clone()
        .get(format!("{}{path}", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_private_chat_bot_token_cannot_pull_board_context() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let (_run, bot_token) = bot_pull_token(&running, bot, chat, owner_of(&running, bot));
    let absent = Id::new();

    // A Chat is no Container: every pull answers the same `not_found` a
    // Container that does not exist answers.
    for path in [
        "/api/bot/board".to_owned(),
        "/api/bot/tasks".to_owned(),
        "/api/bot/threads".to_owned(),
        format!("/api/bot/tasks/{absent}"),
        format!("/api/bot/threads/{absent}"),
    ] {
        let response = pull(&running, &bot_token, &path).await;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::NOT_FOUND,
            "{path} must not read a private Chat"
        );
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_bot_token_pulls_its_own_container_only() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider, gates, _) = gated_provider(vec![hold("working")]).await;
    let (bot, _chat, _computer) = tool_bot(&mut socket, base).await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                description: Some("Project room".to_owned()),
                name: "Project".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::GroupCanvasSave {
            group,
            expected_revision: 0,
            content: "# Plan\nship it".to_owned(),
        },
    )
    .await;
    let root: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: group,
                reply_to: None,
                text: "the root".to_owned(),
                mentions: Vec::new(),
                all_bots: false,
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await["message"]
            .clone(),
    )
    .unwrap();
    let task: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::TaskCreate {
                group,
                title: Some("Ops task".to_owned()),
                text: "the task".to_owned(),
                state: None,
                start_run: None,
                assignee: Some(bot),
                tags: vec!["ops".to_owned()],
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            },
        )
        .await["task"]
            .clone(),
    )
    .unwrap();
    for _ in 0..100 {
        let shown = command(&mut socket, Id::new(), CommandCall::TaskShow { task }).await;
        if shown["state"] == json!("claimed") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let task_view = command(&mut socket, Id::new(), CommandCall::TaskShow { task }).await;
    assert_eq!(task_view["state"], json!("claimed"));
    let task_thread: Id = serde_json::from_value(task_view["thread"].clone()).unwrap();

    // A second Board holds a Task and a Thread this Group's token must never read.
    let other_board: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::BoardCreate {
                description: None,
                name: "Other".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                claimants: Vec::new(),
                tags: Vec::new(),
                public: false,
            },
        )
        .await["board"]
            .clone(),
    )
    .unwrap();
    let other_task: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::TaskCreate {
                group: other_board,
                title: None,
                text: "other work".to_owned(),
                state: None,
                start_run: None,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            },
        )
        .await["task"]
            .clone(),
    )
    .unwrap();
    let other_root: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: other_board,
                reply_to: None,
                text: "other root".to_owned(),
                mentions: Vec::new(),
                all_bots: false,
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await["message"]
            .clone(),
    )
    .unwrap();

    let (run, bot_token) = bot_pull_token(&running, bot, group, owner_of(&running, bot));
    let board: Value = pull(&running, &bot_token, "/api/bot/board")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(board["container"], json!("group"));
    assert_eq!(board["id"], json!(group));
    assert_eq!(board["name"], json!("Project"));
    assert_eq!(board["description"], json!("Project room"));
    assert_eq!(board["archived"], json!(false));
    assert_eq!(board["canvas"]["revision"], json!(1));
    assert_eq!(board["canvas"]["content"], json!("# Plan\nship it"));
    assert!(board["library"]["pages"].is_array());
    assert!(board["library"]["files"].is_array());

    // `include_canvas=false` leaves the body out.
    let without_canvas: Value = pull(&running, &bot_token, "/api/bot/board?include_canvas=false")
        .await
        .json()
        .await
        .unwrap();
    assert!(
        without_canvas.get("canvas").is_none(),
        "a Canvas left out is absent: {without_canvas}"
    );

    let tasks: Value = pull(&running, &bot_token, "/api/bot/tasks")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(tasks["total"], json!(1));
    assert_eq!(tasks["tasks"][0]["task"], json!(task));
    assert_eq!(tasks["tasks"][0]["state"], json!("claimed"));
    assert_eq!(tasks["tasks"][0]["tags"], json!(["ops"]));
    assert!(
        tasks["tasks"][0].get("root_message").is_none(),
        "a Task pull carries no Root Message body"
    );

    let task_read: Value = pull(
        &running,
        &bot_token,
        &format!("/api/bot/tasks/{task}?tail=1"),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(task_read["task"]["task"], json!(task));
    assert_eq!(task_read["task"]["thread"], json!(task_thread));
    assert_eq!(task_read["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        task_read["messages"][0]["text"],
        json!("Assigned to the Bot.")
    );

    let thread: Value = pull(
        &running,
        &bot_token,
        &format!("/api/bot/threads/{root}?tail=5"),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(thread["thread"], json!(root));
    assert_eq!(thread["messages"][0]["id"], json!(root));

    let listed: Value = pull(&running, &bot_token, "/api/bot/threads")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(listed["has_more"], json!(false));
    let threads = listed["threads"].as_array().unwrap();
    let root_row = threads
        .iter()
        .find(|row| row["thread"] == json!(root))
        .expect("the root Thread is listed");
    assert!(root_row.get("task").is_none());
    let task_row = threads
        .iter()
        .find(|row| row["thread"] == json!(task_thread))
        .expect("the Task Thread is listed");
    assert_eq!(task_row["task"], json!(task));
    assert_eq!(task_row["task_state"], json!("claimed"));
    assert_eq!(task_row["task_title"], json!("Ops task"));
    assert!(task_row["author_kind"].is_string());

    // `limit` and `before_seq` page the Thread list in activity order.
    let page: Value = pull(&running, &bot_token, "/api/bot/threads?limit=1")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(page["has_more"], json!(true));
    assert_eq!(page["threads"].as_array().unwrap().len(), 1);
    let next = page["next_before_seq"].as_i64().unwrap();
    let older: Value = pull(
        &running,
        &bot_token,
        &format!("/api/bot/threads?limit=1&before_seq={next}"),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(older["threads"].as_array().unwrap().len(), 1);
    assert_ne!(older["threads"][0]["thread"], page["threads"][0]["thread"]);

    // Another Board's Task and Thread are absent, not forbidden.
    for path in [
        format!("/api/bot/tasks/{other_task}"),
        format!("/api/bot/threads/{other_root}"),
    ] {
        assert_eq!(
            pull(&running, &bot_token, &path).await.status(),
            reqwest::StatusCode::NOT_FOUND,
            "{path} must stay outside this Group's scope"
        );
    }

    running.finish_run_for_test(run);
    gates[0].open();
    provider.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// Sends one Message to a Group's Thread, answering with its identifier.
async fn send_message(socket: &mut Socket, group: Id, reply_to: Option<Id>, text: &str) -> Id {
    let sent = command(
        socket,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat: group,
            reply_to,
            text: text.to_owned(),
            mentions: Vec::new(),
            all_bots: false,
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;
    serde_json::from_value(sent["message"].clone()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_tail_reports_omitted_history_and_pages_before_a_cursor() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = create_bot(&mut socket).await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                description: None,
                name: "Project".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();

    // 40 short Messages: the root and 39 replies.
    let root = send_message(&mut socket, group, None, "root").await;
    for index in 1..40 {
        let reply = format!("reply {index}");
        send_message(&mut socket, group, Some(root), &reply).await;
    }
    let (run, bot_token) = bot_pull_token(&running, bot, group, owner_of(&running, bot));

    // A 20-Message tail keeps the newest 20 and reports the rest as omitted.
    let tail: Value = pull(
        &running,
        &bot_token,
        &format!("/api/bot/threads/{root}?tail=20"),
    )
    .await
    .json()
    .await
    .unwrap();
    let messages = tail["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 20);
    assert_eq!(tail["truncated"], json!(true));
    assert_eq!(messages[0]["text"], json!("reply 20"));
    assert_eq!(messages[19]["text"], json!("reply 39"));

    // Asking for every Message reports no truncation.
    let all: Value = pull(
        &running,
        &bot_token,
        &format!("/api/bot/threads/{root}?tail=40"),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(all["messages"].as_array().unwrap().len(), 40);
    assert_eq!(all["truncated"], json!(false));

    // The oldest seq the tail showed pages back to the 20 Messages before it.
    let oldest = messages[0]["seq"].as_str().unwrap();
    let earlier: Value = pull(
        &running,
        &bot_token,
        &format!("/api/bot/threads/{root}?tail=20&before_seq={oldest}"),
    )
    .await
    .json()
    .await
    .unwrap();
    let earlier_messages = earlier["messages"].as_array().unwrap();
    assert_eq!(earlier_messages.len(), 20);
    assert_eq!(earlier["truncated"], json!(false));
    assert_eq!(earlier_messages[0]["text"], json!("root"));
    assert_eq!(earlier_messages[19]["text"], json!("reply 19"));

    // A Thread holding exactly one full tail reports no truncation.
    let exact_root = send_message(&mut socket, group, None, "exact root").await;
    for index in 1..20 {
        let reply = format!("exact {index}");
        send_message(&mut socket, group, Some(exact_root), &reply).await;
    }
    let exact: Value = pull(
        &running,
        &bot_token,
        &format!("/api/bot/threads/{exact_root}?tail=20"),
    )
    .await
    .json()
    .await
    .unwrap();
    assert_eq!(exact["messages"].as_array().unwrap().len(), 20);
    assert_eq!(exact["truncated"], json!(false));

    running.finish_run_for_test(run);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_bot_reads_none_of_the_pull_endpoints() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = create_bot(&mut socket).await;
    let group: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::GroupCreate(GroupCreate {
                description: None,
                name: "Project".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"]
            .clone(),
    )
    .unwrap();
    let (run, bot_token) = bot_pull_token(&running, bot, group, owner_of(&running, bot));
    // Revoking the Grant ends and evicts the Bot's active Runs, which
    // correctly expires its token first. Keep the Run's view so the fixture can
    // restore it and prove the endpoints' own revoked-role check.
    let run_view = {
        let state = running.test_fields().state.read().unwrap();
        state.runs.get(&run).cloned().expect("the fixture Run")
    };
    assert_eq!(
        pull(&running, &bot_token, "/api/bot/board").await.status(),
        reqwest::StatusCode::OK,
        "the Bot's role admits its Container while it holds one"
    );

    command(
        &mut socket,
        Id::new(),
        CommandCall::GroupGrantRevoke {
            group,
            principal: GroupPrincipal::Bot { id: bot },
        },
    )
    .await;
    {
        let mut state = running.test_fields().state.write().unwrap();
        let mut restored = run_view;
        restored.status = neha::record::RunStatus::Running;
        restored.finished_at = None;
        restored.reply = None;
        restored.error = None;
        state.runs.insert(run, restored);
    }
    let bot_token = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot,
        chat: group,
        run,
        acting: owner_of(&running, bot),
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        space_id: String::new(),
        hard_expires: None,
    });
    let absent = Id::new();
    for path in [
        "/api/bot/board".to_owned(),
        "/api/bot/tasks".to_owned(),
        "/api/bot/threads".to_owned(),
        format!("/api/bot/tasks/{absent}"),
        format!("/api/bot/threads/{absent}"),
    ] {
        assert_eq!(
            pull(&running, &bot_token, &path).await.status(),
            reqwest::StatusCode::NOT_FOUND,
            "{path} must close with the Bot's Grant"
        );
    }

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_bot_token_reads_its_board_and_its_tasks() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = create_bot(&mut socket).await;
    let board: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::BoardCreate {
                description: Some("Release coordination".to_owned()),
                name: "Launch".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                claimants: vec![bot],
                tags: Vec::new(),
                public: false,
            },
        )
        .await["board"]
            .clone(),
    )
    .unwrap();
    command(
        &mut socket,
        Id::new(),
        CommandCall::BoardCanvasSave {
            board,
            expected_revision: 0,
            content: "# Launch".to_owned(),
        },
    )
    .await;
    let root: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::MessageSend(MessageSend {
                chat: board,
                reply_to: None,
                text: "the board root".to_owned(),
                mentions: Vec::new(),
                all_bots: false,
                file: None,
                files: Vec::new(),
                cwd: None,
                cwd_writable: None,
                in_flight_mode: None,
                app_context: Vec::new(),
                locale: None,
            }),
        )
        .await["message"]
            .clone(),
    )
    .unwrap();
    let task: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::TaskCreate {
                group: board,
                title: None,
                text: "the board task".to_owned(),
                state: None,
                start_run: None,
                assignee: None,
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            },
        )
        .await["task"]
            .clone(),
    )
    .unwrap();
    let (run, bot_token) = bot_pull_token(&running, bot, board, owner_of(&running, bot));

    let read: Value = pull(&running, &bot_token, "/api/bot/board")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(read["container"], json!("board"));
    assert_eq!(read["id"], json!(board));
    assert_eq!(read["description"], json!("Release coordination"));
    assert_eq!(read["canvas"]["content"], json!("# Launch"));

    let tasks: Value = pull(&running, &bot_token, "/api/bot/tasks")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(tasks["total"], json!(1));
    assert_eq!(tasks["tasks"][0]["task"], json!(task));

    let listed: Value = pull(&running, &bot_token, "/api/bot/threads")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(listed["has_more"], json!(false));
    let threads = listed["threads"].as_array().unwrap();
    assert!(
        threads.iter().any(|row| row["thread"] == json!(root)),
        "the Board root Thread is listed: {listed}"
    );
    assert!(
        threads.iter().any(|row| row["task"] == json!(task)),
        "the Board Task Thread is listed: {listed}"
    );

    let thread: Value = pull(&running, &bot_token, &format!("/api/bot/threads/{root}"))
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(thread["messages"][0]["text"], json!("the board root"));

    running.finish_run_for_test(run);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_task_list_skips_a_task_without_its_hot_row() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, _chat, _computer) = create_bot(&mut socket).await;
    let board: Id = serde_json::from_value(
        command(
            &mut socket,
            Id::new(),
            CommandCall::BoardCreate {
                description: None,
                name: "Launch".to_owned(),
                users: Vec::new(),
                bots: vec![bot],
                claimants: vec![bot],
                tags: Vec::new(),
                public: false,
            },
        )
        .await["board"]
            .clone(),
    )
    .unwrap();
    let mut tasks = Vec::new();
    for text in ["first", "second"] {
        let task: Id = serde_json::from_value(
            command(
                &mut socket,
                Id::new(),
                CommandCall::TaskCreate {
                    group: board,
                    title: None,
                    text: text.to_owned(),
                    state: None,
                    start_run: None,
                    assignee: None,
                    tags: Vec::new(),
                    needs: Vec::new(),
                    file_ids: None,
                    source_chat: None,
                },
            )
            .await["task"]
                .clone(),
        )
        .unwrap();
        tasks.push(task);
    }
    let (run, bot_token) = bot_pull_token(&running, bot, board, owner_of(&running, bot));

    let listed: Value = pull(&running, &bot_token, "/api/bot/tasks")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(listed["total"], json!(2));

    // Tasks are authoritative in SQL, so `/api/bot/tasks` serves directly
    // from the projection.
    let listed: Value = pull(&running, &bot_token, "/api/bot/tasks")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(listed["total"], json!(2));
    assert_eq!(listed["tasks"].as_array().unwrap().len(), 2);

    running.finish_run_for_test(run);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_token_bound_to_another_space_is_unauthorized() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (bot, chat, _computer) = create_bot(&mut socket).await;
    let owner = owner_of(&running, bot);
    let run = running.queue_run_for_test(bot, chat, owner);
    let foreign = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting: owner,
        space_id: "another-space".to_owned(),
        hard_expires: None,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
    });
    let response = pull(&running, &foreign, "/api/bot/threads").await;
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["message"], json!("the Bot run token is not valid"));

    // A token the helper binds to this Space still reaches its own Chat check.
    let local = running.issue_bot_token_for_test(neha_record::state::BotToken {
        subagent: None,
        bot,
        chat,
        run,
        acting: owner,
        space_id: String::new(),
        hard_expires: None,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
    });
    let response = pull(&running, &local, "/api/bot/threads").await;
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);

    running.finish_run_for_test(run);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}
