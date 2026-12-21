//! Model tool calls, continuations, shell actions, and write safety.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_writes_and_reads_a_file_with_tools() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "write_file",
            json!({"path": "hello.txt", "content": "hello neha"}),
        ),
        tool("read_file", json!({"path": "hello.txt"})),
        text("The file says hello neha."),
    ])
    .await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "write hello.txt and read it back").await;

    assert_eq!(result["status"], "succeeded");
    assert!(result["text"].as_str().unwrap().contains("hello neha"));
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    assert_eq!(
        std::fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "hello neha"
    );
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded");
    assert_eq!(shown["steps"].as_array().unwrap().len(), 3);
    let actions = shown["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0]["tool"], "write_file");
    assert_eq!(actions[0]["status"], "succeeded");
    assert_eq!(actions[1]["tool"], "read_file");
    assert!(
        actions[1]["output"]
            .as_str()
            .unwrap()
            .contains("hello neha"),
        "{}",
        actions[1]["output"]
    );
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
    let messages = messages.as_array().unwrap();
    let user = messages
        .iter()
        .find(|message| message["author"]["kind"] == "user")
        .unwrap();
    let bot_message = messages
        .iter()
        .find(|message| message["author"]["kind"] == "bot")
        .unwrap();
    assert_eq!(bot_message["acting"], user["author"]["id"]);

    // A restart rebuilds the same run from the record.
    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    let shown_again = show_run(&mut socket, run).await;
    assert_eq!(shown_again["steps"], shown["steps"]);
    assert_eq!(shown_again["actions"], shown["actions"]);
    let _ = bot;
    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_sends_its_thinking_level_to_each_protocol() {
    let (_dir1, running1, invite1) = running().await;
    let (mut socket, _token) = admin(&running1, &invite1).await;

    let (base, provider_task, recorded) = protocol_provider(
        ProviderProtocol::OpenAiResponses,
        vec![responses_text_reply(), responses_text_reply()],
    )
    .await;
    let (_bot, chat, _computer) = tool_bot_on(
        &mut socket,
        base,
        ProviderProtocol::OpenAiResponses,
        true,
        Some(ThinkingLevel::High),
    )
    .await;
    send(&mut socket, chat, "answer").await;
    let low = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Low".to_owned(),
            computer: None,
            thinking: Some(ThinkingLevel::Low),

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let low_chat: Id = serde_json::from_value(low["chat"]["id"].clone()).unwrap();
    send(&mut socket, low_chat, "answer").await;
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["reasoning"]["effort"], "high");
        assert_eq!(requests[1]["reasoning"]["effort"], "low");
    }
    socket.close(None).await.unwrap();
    provider_task.abort();
    running1.shutdown().await;

    let (_dir2, running2, invite2) = running().await;
    let (mut socket2, _token2) = admin(&running2, &invite2).await;
    let (base2, provider_task2, recorded2) = protocol_provider(
        ProviderProtocol::AnthropicMessages,
        vec![anthropic_text_reply()],
    )
    .await;
    let (_bot2, chat2, _computer2) = tool_bot_on(
        &mut socket2,
        base2,
        ProviderProtocol::AnthropicMessages,
        true,
        Some(ThinkingLevel::High),
    )
    .await;
    send(&mut socket2, chat2, "answer").await;
    {
        let requests2 = recorded2.lock().unwrap();
        assert_eq!(requests2.len(), 1);
        assert_eq!(requests2[0]["thinking"]["type"], "enabled");
        assert_eq!(requests2[0]["thinking"]["budget_tokens"], 6144);
    }
    socket2.close(None).await.unwrap();
    provider_task2.abort();
    running2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovered_unknown_write_reloads_its_own_continuation() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open(&home).await.unwrap();
    let (base, provider_task, recorded) = protocol_provider(
        ProviderProtocol::OpenAiResponses,
        vec![responses_text_reply()],
    )
    .await;

    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let provider = Id::new();
    let model = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let command = Id::new();
    let action = Id::new();
    let workspace = std::path::PathBuf::from(&home.bot_workspace_dir(computer, bot));
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("note.txt"), "hello").unwrap();
    let continuation = neha_loop::Continuation {
        protocol: "openai_responses".to_owned(),
        provider: provider.to_string(),
        model: "test-model".to_owned(),
        state: json!({"items": [{"type": "reasoning", "id": "rs_recovered"}]}),
    };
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
                "protocol": "openai_responses",
                "base_url": base,
                "models": [{
                    "id": model,
                    "name": "test-model",
                    "context_limit": 128000,
                    "max_output": 8192,
                    "reads_images": false,
                    "thinks": true,
                }],
                "default_model": model,
                "thinking": "high",
            }),
        ),
        EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(user),
            json!({
                "computer": computer,
                "owner": user,
                "kind": "hosted",
                "workspace": workspace.to_string_lossy(),
            }),
        ),
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(user),
            json!({
                "bot": bot,
                "owner": user,
                "name": "Scout",
                "computer": computer,
                "chat": chat,
                "thinking": null,
            }),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(user),
            json!({"chat": chat, "owner": user, "bot": bot}),
        ),
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(user),
            json!({"message": message, "chat": chat, "text": "write it", "run": run}),
        ),
        EventDraft::new(
            EventKind::RunQueued,
            Author::Bot(bot),
            json!({
                "run": run,
                "chat": chat,
                "bot": bot,
                "command": command,
                "message": message,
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
                "command": command,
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
                "usage": {"uncached_input": 1, "cache_read": 0,
                    "cache_write": 0, "output": 1, "reasoning": 0},
                "tool_calls": 1,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::RunReply,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "content": null,
                "calls": [{
                    "call": "call-1",
                    "tool": "write_file",
                    "arguments": {"path": "note.txt", "content": "hello"},
                    "refused": null,
                }],
                "usage": null,
            }),
        )
        .acting(user),
        EventDraft::new(
            EventKind::ActionStarted,
            Author::Bot(bot),
            json!({
                "run": run,
                "step": 1,
                "action": action,
                "tool": "write_file",
                "arguments": {"path": "note.txt", "content": "hello"},
            }),
        )
        .acting(user),
    ];
    store
        .append(
            AppendRequest::new(command, "seed-unknown-write", drafts).with_continuation(
                ContinuationWrite {
                    run,
                    step: 1,
                    continuation: Some(continuation),
                },
            ),
        )
        .await
        .unwrap();
    Secrets::for_test(&home)
        .await
        .unwrap()
        .store_provider_key(provider, "sk-test")
        .await
        .unwrap();
    store.close().await.unwrap();

    let running = crate::start(home, 0).await.unwrap();
    for _ in 0..500 {
        let status = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .map(|run| run.status);
        if matches!(
            status,
            Some(neha_record::state::RunStatus::Succeeded | neha_record::state::RunStatus::Failed)
        ) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    {
        let finished = running
            .test_fields()
            .store
            .reader()
            .run_by_id(run)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            finished.status,
            neha_record::state::RunStatus::Succeeded,
            "the verified write lets the run continue: {:?}",
            finished.error
        );
    }
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0]["input"].to_string().contains("rs_recovered"),
            "the recovered step loads its own continuation: {}",
            requests[0]
        );
    }
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovered_run_reuses_the_native_continuation() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let running = crate::start(home, 0).await.unwrap();
    let invite = String::new();
    let (mut socket, token) = admin(&running, &invite).await;

    let (sender, _receiver) = tokio::sync::watch::channel(false);
    let gate = Gate(std::sync::Arc::new(sender));
    let (base, provider_task, recorded) = gated_protocol_provider(
        ProviderProtocol::OpenAiResponses,
        vec![
            (responses_write_file_reply(), None),
            (responses_text_reply(), Some(gate.clone())),
            (responses_text_reply(), None),
        ],
    )
    .await;
    let (_bot, chat, _computer) = tool_bot_on(
        &mut socket,
        base,
        ProviderProtocol::OpenAiResponses,
        false,
        None,
    )
    .await;

    let queued = submit(&mut socket, chat, "write note.txt", None).await;
    let run = run_of(&queued);
    for _ in 0..500 {
        if recorded.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the step asks for its next reply");
        assert!(
            requests[1]["input"].to_string().contains("rs_1"),
            "the live next step replays the reasoning item: {}",
            requests[1]
        );
    }

    // Stop the Space while the second request is in flight. The first
    // step and its native state are already recorded.
    let root = running.server_home();
    socket.close(None).await.unwrap();
    running.shutdown().await;

    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    gate.open();
    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded");
    {
        let requests = recorded.lock().unwrap();
        assert!(requests.len() >= 3);
        assert!(
            requests[2]["input"].to_string().contains("rs_1"),
            "the recovered step reloads the reasoning item: {}",
            requests[2]
        );
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_writes_a_file_over_openai_responses() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = protocol_provider(
        ProviderProtocol::OpenAiResponses,
        vec![responses_write_file_reply(), responses_text_reply()],
    )
    .await;
    let (bot, chat, computer) = tool_bot_on(
        &mut socket,
        base,
        ProviderProtocol::OpenAiResponses,
        false,
        None,
    )
    .await;

    let result = send(&mut socket, chat, "write note.txt").await;

    assert_eq!(result["status"], "succeeded");
    assert_eq!(result["text"], "done");
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded");
    assert_eq!(shown["steps"].as_array().unwrap().len(), 2);
    let actions = shown["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["tool"], "write_file");
    assert_eq!(actions[0]["status"], "succeeded");
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    assert_eq!(
        std::fs::read_to_string(workspace.join("note.txt")).unwrap(),
        "hello"
    );
    assert_eq!(shown["usage"]["uncached_input"], 245);
    assert_eq!(shown["usage"]["cache_read"], 20);
    assert_eq!(shown["usage"]["cache_write"], 5);
    assert_eq!(shown["usage"]["output"], 42);
    assert_eq!(shown["usage"]["reasoning"], 10);

    // The protocol the Admin named is the one the Space records.
    let providers = command(&mut socket, Id::new(), CommandCall::ProviderList).await;
    assert_eq!(providers.as_array().unwrap().len(), 1);
    assert_eq!(providers[0]["protocol"], "openai_responses");

    // The second call replays the Provider's native output, its reasoning
    // item included, and does not repeat the normalized function call.
    let bodies = recorded.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2, "one call per step");
    let tools = bodies[0]["tools"].as_array().unwrap();
    let write = tools
        .iter()
        .find(|tool| tool["name"] == "write_file")
        .expect("write_file is offered");
    assert_eq!(write["type"], "function");
    assert!(write["parameters"]["properties"]["content"].is_object());
    let input = bodies[1]["input"].as_array().unwrap();
    let reasoning = input
        .iter()
        .find(|item| item["type"] == "reasoning")
        .expect("the reasoning item reaches the next call");
    assert_eq!(reasoning["id"], "rs_1");
    let calls = input
        .iter()
        .filter(|item| item["type"] == "function_call" && item["call_id"] == "call_1")
        .count();
    assert_eq!(calls, 1, "the native call replaces the normalized one");
    assert!(
        input
            .iter()
            .any(|item| item["type"] == "function_call_output" && item["call_id"] == "call_1"),
        "the tool result reaches the next call"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_writes_a_file_over_anthropic_messages() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = protocol_provider(
        ProviderProtocol::AnthropicMessages,
        vec![anthropic_write_file_reply(), anthropic_text_reply()],
    )
    .await;
    let (bot, chat, computer) = tool_bot_on(
        &mut socket,
        base,
        ProviderProtocol::AnthropicMessages,
        true,
        Some(ThinkingLevel::Medium),
    )
    .await;

    let result = send(&mut socket, chat, "write note.txt").await;

    assert_eq!(result["status"], "succeeded");
    assert_eq!(result["text"], "done");
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded");
    assert_eq!(shown["steps"].as_array().unwrap().len(), 2);
    let actions = shown["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["tool"], "write_file");
    assert_eq!(actions[0]["status"], "succeeded");
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    assert_eq!(
        std::fs::read_to_string(workspace.join("note.txt")).unwrap(),
        "hello"
    );
    assert_eq!(shown["usage"]["uncached_input"], 240);
    assert_eq!(shown["usage"]["cache_read"], 40);
    assert_eq!(shown["usage"]["cache_write"], 8);
    assert_eq!(shown["usage"]["output"], 32);
    assert_eq!(shown["usage"]["reasoning"], 8);

    // The protocol the Admin named is the one the Space records.
    let providers = command(&mut socket, Id::new(), CommandCall::ProviderList).await;
    assert_eq!(providers.as_array().unwrap().len(), 1);
    assert_eq!(providers[0]["protocol"], "anthropic_messages");

    let bodies = recorded.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2, "one call per step");
    assert_eq!(bodies[0]["thinking"]["type"], "enabled");
    let tools = bodies[1]["tools"].as_array().unwrap();
    let write = tools
        .iter()
        .find(|tool| tool["name"] == "write_file")
        .expect("write_file is offered");
    assert!(write["input_schema"]["properties"]["content"].is_object());
    // The second call replays the Provider's native assistant blocks, so
    // the thinking block keeps the signature that proves its provenance.
    let messages = bodies[1]["messages"].as_array().unwrap();
    let assistant = messages
        .iter()
        .find(|message| message["role"] == "assistant")
        .expect("the assistant turn reaches the next call");
    let blocks = assistant["content"].as_array().unwrap();
    let thinking = blocks
        .iter()
        .find(|block| block["type"] == "thinking")
        .expect("the thinking block reaches the next call");
    assert_eq!(thinking["thinking"], "I should write the note.");
    assert_eq!(thinking["signature"], "sig-abc");
    assert!(
        blocks
            .iter()
            .any(|block| block["type"] == "tool_use" && block["id"] == "toolu_1"),
        "the native tool_use block replaces the normalized call"
    );
    assert!(
        messages.iter().any(|message| {
            message["content"].as_array().is_some_and(|blocks| {
                blocks.iter().any(|block| {
                    block["type"] == "tool_result" && block["tool_use_id"] == "toolu_1"
                })
            })
        }),
        "the tool result reaches the next call"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_runs_a_shell_command() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "printf 42"})),
        text("The command printed 42."),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "run printf 42").await;

    assert_eq!(result["status"], "succeeded");
    assert!(result["text"].as_str().unwrap().contains("42"));
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    let actions = shown["actions"].as_array().unwrap();
    assert_eq!(actions[0]["tool"], "shell");
    assert_eq!(actions[0]["status"], "succeeded");
    assert!(
        actions[0]["output"].as_str().unwrap().contains("42"),
        "{}",
        actions[0]["output"]
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blank_tool_call_id_gets_a_stable_fallback_and_replays() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    // A Provider that sends a whitespace tool-call identifier.
    let (base, provider_task, _gates, recorded) = gated_provider(vec![
        tool_with_id(
            "   ",
            "remember",
            json!({"kind": "note", "scope": "owner", "text": "A"}),
        ),
        text("done"),
    ])
    .await;
    let (bot, chat, _computer) = tool_bot(&mut socket, base).await;
    let first = send(&mut socket, chat, "remember A").await;
    assert_eq!(first["status"], "succeeded");

    // The next request to the Provider pairs the assistant's tool call and
    // the tool result under the one normalized identifier.
    {
        let requests = recorded.lock().unwrap();
        let messages = requests[1]["messages"]
            .as_array()
            .expect("the next request");
        let assistant = messages
            .iter()
            .find(|message| message["role"] == "assistant" && message["tool_calls"].is_array())
            .expect("the live assistant turn is in the next request");
        assert_eq!(assistant["tool_calls"][0]["id"], "call-1-0");
        let tool = messages
            .iter()
            .find(|message| message["role"] == "tool")
            .expect("the tool result is in the next request");
        assert_eq!(tool["tool_call_id"], "call-1-0");
    }

    // The record keeps the stable fallback identifier in the reply and in the
    // answer, so the projection accepts it and a replay lines them up.
    let mut reader = open_socket_with(&running, &token, &[neha::surface::MEMORY_CAPABILITY]).await;
    let (_cursor, events) = snapshot_events(&mut reader).await;
    let reply = events
        .iter()
        .find(|event| event.kind == neha::record::EventKind::RunReply)
        .expect("the reply is recorded");
    assert_eq!(reply.data["calls"][0]["call"], "call-1-0");
    let answered = events
        .iter()
        .find(|event| event.kind == neha::record::EventKind::MemoryAnswered)
        .expect("the answer is recorded");
    assert_eq!(answered.data["call"], "call-1-0");

    // Reopening the Space replays the record without a blank call id.
    let root = running.server_home();
    reader.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut socket = open_socket(&restarted, &token).await;
    let listed = command(&mut socket, Id::new(), CommandCall::MemoryList { bot }).await;
    assert_eq!(listed["entries"].as_array().unwrap().len(), 1, "{listed}");
    let run = run_of(&first);
    let shown = wait_run(&mut socket, run).await;
    assert_eq!(shown["status"], "succeeded", "{shown}");

    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blank_call_id_drops_the_native_continuation_on_responses() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task, recorded) = gated_protocol_provider(
        ProviderProtocol::OpenAiResponses,
        vec![
            (responses_blank_call_id_reply(), None),
            (responses_text_reply(), None),
        ],
    )
    .await;
    let (_bot, chat, _computer) = tool_bot_on(
        &mut socket,
        base,
        ProviderProtocol::OpenAiResponses,
        false,
        None,
    )
    .await;

    let result = send(&mut socket, chat, "remember A").await;
    assert_eq!(result["status"], "succeeded");

    // The second request carries the normalized assistant call and its result
    // under one id. It does not replay the Provider's native turn, which still
    // pairs the raw blank id.
    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 2, "the next step asked the Model");
        let input = requests[1]["input"].as_array().expect("the request input");
        assert!(
            input
                .iter()
                .any(|item| { item["type"] == "function_call" && item["call_id"] == "call-1-0" }),
            "the assistant call uses the normalized id: {input:?}"
        );
        assert!(
            input.iter().any(|item| {
                item["type"] == "function_call_output" && item["call_id"] == "call-1-0"
            }),
            "the tool result uses the normalized id: {input:?}"
        );
        assert!(
            !input
                .iter()
                .any(|item| item["call_id"].as_str() == Some("   ")),
            "the raw blank id is not replayed: {input:?}"
        );
        assert!(
            !input.iter().any(|item| {
                item.get("id").and_then(serde_json::Value::as_str) == Some("rs_blank")
            }),
            "the native reasoning turn is dropped: {input:?}"
        );
    }

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tool_cannot_leave_the_workspace() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("read_file", json!({"path": "../../outside.txt"})),
        text("The read was blocked."),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;
    std::fs::write(running.server_home().join("outside.txt"), "secret").unwrap();

    let result = send(&mut socket, chat, "read outside.txt").await;

    assert_eq!(result["status"], "succeeded");
    assert!(!result["text"].as_str().unwrap().contains("secret"));
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    let action = &shown["actions"][0];
    assert_eq!(action["tool"], "read_file");
    assert_eq!(action["status"], "failed");
    assert!(
        action["output"].as_str().unwrap().contains("escapes"),
        "{}",
        action["output"]
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_write_is_still_inspectable() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let content = "x".repeat(60 * 1024);
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "write_file",
            json!({"path": "large.txt", "content": content}),
        ),
        text("I wrote the large file."),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "write a large file").await;

    assert_eq!(result["status"], "succeeded");
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    let action = &shown["actions"][0];
    assert_eq!(action["tool"], "write_file");
    assert_eq!(action["arguments"]["truncated"], true);
    assert!(
        action["arguments"]["bytes"].as_u64().unwrap() >= 60 * 1024,
        "{}",
        action["arguments"]
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_truncated_tool_call_does_not_run() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    // Every attempt truncates so in-run recovery exhausts cleanly without
    // ever executing the cut tool call.
    let (base, provider_task) = scripted_provider(vec![truncated_tool(
        "write_file",
        json!({"path": "truncated.txt", "content": "never written"}),
    )])
    .await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "write a file").await;

    assert_eq!(result["status"], "failed");
    assert!(
        result["text"].as_str().unwrap().contains("output limit"),
        "{}",
        result["text"]
    );
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    assert_eq!(shown["status"], "failed");
    assert_eq!(shown["usage"]["uncached_input"], 120);
    assert_eq!(shown["usage"]["output"], 36);
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    assert!(!workspace.join("truncated.txt").exists());
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn write_file_append_builds_a_file_in_chunks_across_steps() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "write_file",
            json!({"path": "chunked.txt", "content": "part 1\n"}),
        ),
        tool(
            "write_file",
            json!({"path": "chunked.txt", "content": "part 2\n", "append": true}),
        ),
        text("wrote in two chunks"),
    ])
    .await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "write two parts").await;
    assert_eq!(result["status"], "succeeded", "{result}");
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    assert_eq!(
        std::fs::read_to_string(workspace.join("chunked.txt")).unwrap(),
        "part 1\npart 2\n"
    );
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unicode_write_arguments_are_recorded_in_full() {
    use neha::record::EventKind;

    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let content = "漢".repeat(21_800);
    let padding = " ".repeat(500);
    let raw = format!(
        "{{{padding}\"path\":\"unicode.txt\",\"content\":\"{}\"}}",
        "\\u6f22".repeat(21_800)
    );
    assert!(
        raw.len() > 131_072,
        "the test must exceed the old summary threshold: {}",
        raw.len()
    );
    let (base, provider_task) = scripted_provider(vec![
        raw_tool("write_file", raw),
        text("I wrote the unicode file."),
    ])
    .await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "write unicode text").await;

    assert_eq!(result["status"], "succeeded");
    let workspace = hosted_workspace(&mut socket, &running, computer, bot).await;
    assert_eq!(
        std::fs::read(workspace.join("unicode.txt")).unwrap().len(),
        65_400
    );
    let root = running.server_home();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
    let home = Home::open(&root).unwrap();
    let store = Store::open(&home).await.unwrap();
    let page = store.events_from(Seq::ZERO, 1000).await.unwrap();
    let started = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::ActionStarted)
        .expect("an action event");
    assert_eq!(
        started.data["arguments"]["content"].as_str(),
        Some(content.as_str()),
        "a running action must keep its real arguments"
    );
    store.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_huge_path_is_recorded_bounded() {
    use neha::record::EventKind;

    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let raw = format!("{{\"path\":\"{}\"}}", "x".repeat(1_100_000));
    let (base, provider_task) = scripted_provider(vec![
        raw_tool("read_file", raw),
        text("The read was blocked."),
    ])
    .await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    let result = send(&mut socket, chat, "read a huge path").await;

    assert_eq!(result["status"], "succeeded");
    assert_eq!(result["text"], "The read was blocked.");
    let run: Id = serde_json::from_value(result["run"].clone()).unwrap();
    let shown = show_run(&mut socket, run).await;
    let action = &shown["actions"][0];
    assert_eq!(action["tool"], "read_file");
    assert_eq!(action["status"], "failed");
    assert_eq!(action["arguments"]["truncated"], true);

    let root = running.server_home();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
    let home = Home::open(&root).unwrap();
    let store = Store::open(&home).await.unwrap();
    let page = store.events_from(Seq::ZERO, 1000).await.unwrap();
    let started = page
        .events
        .iter()
        .find(|event| event.kind == EventKind::ActionStarted)
        .expect("an action event");
    let arguments = serde_json::to_string(&started.data["arguments"]).unwrap();
    assert!(
        arguments.len() < 4096,
        "the refused call must be summarized, got {} bytes",
        arguments.len()
    );
    store.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_windows_local_ticket_computer_sends_powershell_prompt_and_tools_to_the_model() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let http = crate::server::http_client().clone();
    let issued: Value = http
        .post(format!("{}/api/computer/ticket", running.url()))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let paired: Value = http
        .post(format!("{}/api/computer/pair", running.url()))
        .json(&json!({ "ticket": issued["ticket"] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let computer: Id = serde_json::from_value(paired["computer"].clone()).unwrap();
    let credential = paired["credential"].as_str().unwrap().to_owned();
    assert_eq!(
        running
            .test_fields()
            .state
            .read()
            .unwrap()
            .computers
            .get(&computer)
            .unwrap()
            .workspace,
        "",
        "local ticket pairing leaves the recorded workspace empty"
    );

    let mut device = connect_computer_with(
        &running,
        &credential,
        computer,
        AccessCapabilities {
            grants: false,
            full_access: true,
            supports_cwd: true,
            path_style: neha::folder::PathStyle::Windows,
            sandboxed: false,
        },
    )
    .await;
    wait_online(&mut socket, computer).await;

    let (base, provider_task, recorded) = protocol_provider(
        ProviderProtocol::OpenAiResponses,
        vec![responses_text_reply()],
    )
    .await;
    command(
        &mut socket,
        Id::new(),
        provider_add_on(base, ProviderProtocol::OpenAiResponses, false, None),
    )
    .await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Windows Bot".to_owned(),
            computer: Some(neha::surface::BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();

    let result = send(&mut socket, chat, "check the workspace").await;
    assert_eq!(result["status"], "succeeded");

    {
        let requests = recorded.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let instructions = requests[0]["instructions"].as_str().unwrap_or("");
        assert!(
            instructions.contains("PowerShell on Windows")
                && instructions.contains("do not use POSIX/bash syntax")
                && !instructions.contains("POSIX shell (sh)"),
            "model instructions must specify PowerShell on Windows: {instructions}"
        );
        let tools = requests[0]["tools"].as_array().expect("tools array");
        let shell_desc = tools
            .iter()
            .find(|tool| tool["name"] == "shell")
            .and_then(|tool| tool["description"].as_str())
            .expect("shell tool");
        assert!(
            shell_desc.contains("PowerShell") && !shell_desc.contains("Run a POSIX shell command"),
            "shell tool schema must advertise PowerShell: {shell_desc}"
        );
        let process_desc = tools
            .iter()
            .find(|tool| tool["name"] == "process_start")
            .and_then(|tool| tool["description"].as_str())
            .expect("process_start tool");
        assert!(
            process_desc.contains("PowerShell"),
            "process_start tool schema must advertise PowerShell: {process_desc}"
        );
    }

    let _ = device.close(None).await;
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
