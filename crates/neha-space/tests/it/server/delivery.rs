//! Push subscriptions and device delivery through the real service.

use super::*;

/// Adds the projection rows consumed by push while the test keeps its small
/// Hot fixture. Delivery still runs through the real append/publish/push path.
async fn seed_push_projection(
    running: &Running,
    account: Id,
    bot: Id,
    chat: Id,
    run: Id,
    message: Id,
    reply: Id,
) {
    let pool = sqlx::SqlitePool::connect(running.test_fields().home.db_path().to_str().unwrap())
        .await
        .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO space_entities (kind, entity_id, dto_version, data_json, updated_seq) \
         VALUES ('bot', ?, 1, ?, 0)",
    )
    .bind(bot.to_string())
    .bind(serde_json::json!({"entity": "bot", "id": bot, "name": "Scout"}).to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO proj_runs (\
             run_id, chat_id, bot_id, acting_id, command_id, message_id, origin, quiet,\
             status, seq, usage_seq, cwd_writable, usage_uncached_input, usage_cache_read,\
             usage_cache_write, usage_output, usage_reasoning, steps_json, actions_json,\
             plan_json, delivered\
         ) VALUES (?, ?, ?, ?, ?, ?, 'user', 0, 'running', 1, 0, 0, 0, 0, 0, 0, 0, \
                   '[]', '[]', '[]', 0)",
    )
    .bind(run.to_string())
    .bind(chat.to_string())
    .bind(bot.to_string())
    .bind(account.to_string())
    .bind(Id::new().to_string())
    .bind(message.to_string())
    .execute(&pool)
    .await
    .unwrap();
    for (id, author, text, seq) in [
        (message, Author::User(account), "hello", 1),
        (reply, Author::Bot(bot), "done", 2),
    ] {
        sqlx::query(
            "INSERT INTO proj_messages (\
                 message_id, chat_id, author, text, text_folded, at, seq, runs_json, \
                 mentions_json, all_bots, compacted\
             ) VALUES (?, ?, ?, ?, ?, 0, ?, '[]', '[]', 0, 0)",
        )
        .bind(id.to_string())
        .bind(chat.to_string())
        .bind(serde_json::to_string(&author).unwrap())
        .bind(text)
        .bind(text)
        .bind(seq)
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn push_subscriptions_are_stored_and_the_legacy_mute_routes_are_gone() {
    const P256DH: &str =
        "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
    const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let client = reqwest::Client::new();
    let status = client
        .get(format!("{}/api/push", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(status.status(), reqwest::StatusCode::OK);
    let status: serde_json::Value = status.json().await.unwrap();
    assert!(status["key"].as_str().unwrap().len() > 80);
    assert_eq!(status["space_muted"], false);

    let unauthorized = client
        .get(format!("{}/api/push", running.url()))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), reqwest::StatusCode::UNAUTHORIZED);

    let subscribe = |endpoint: &str, key: &str| {
        client
            .post(format!("{}/api/push/subscriptions", running.url()))
            .bearer_auth(token)
            .json(&serde_json::json!({
                "endpoint": endpoint,
                "keys": {"p256dh": key, "auth": AUTH},
            }))
            .send()
    };
    let stored = subscribe("https://push.example.com/a", P256DH)
        .await
        .unwrap();
    assert_eq!(stored.status(), reqwest::StatusCode::OK);
    let invalid = subscribe("https://push.example.com/b", "not-a-key")
        .await
        .unwrap();
    assert_eq!(invalid.status(), reqwest::StatusCode::BAD_REQUEST);

    let legacy_mute = client
        .post(format!("{}/api/push/mute", running.url()))
        .bearer_auth(token)
        .json(&serde_json::json!({"minutes": 60}))
        .send()
        .await
        .unwrap();
    assert_eq!(legacy_mute.status(), reqwest::StatusCode::NOT_FOUND);
    let legacy_unmute = client
        .post(format!("{}/api/push/unmute", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(legacy_unmute.status(), reqwest::StatusCode::NOT_FOUND);

    let removed = client
        .delete(format!("{}/api/push/subscriptions", running.url()))
        .bearer_auth(token)
        .json(&serde_json::json!({"endpoint": "https://push.example.com/a"}))
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), reqwest::StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_run_reaches_its_subscribed_device() {
    const P256DH: &str =
        "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
    const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let account: Id = session["account"]["id"].as_str().unwrap().parse().unwrap();
    let signed_in = signed_in_session(&running, token).await;
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let reply = Id::new();
    let computer = Id::new();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let device = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                .await
                .unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..read]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        tokio::io::AsyncWriteExt::write_all(
            &mut socket,
            b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
        )
        .await
        .unwrap();
        // A duplicate delivery would open a second connection. Give it a
        // short chance to arrive before the test decides.
        let duplicate =
            tokio::time::timeout(std::time::Duration::from_millis(300), listener.accept())
                .await
                .is_ok();
        (String::from_utf8_lossy(&request).to_lowercase(), duplicate)
    });

    neha_space::test_support::server::subscribe_push(
        &running,
        account,
        signed_in,
        format!("http://{address}/push"),
        P256DH.to_owned(),
        AUTH.to_owned(),
    )
    .await
    .unwrap();
    {
        let mut state = running.test_fields().state.write().unwrap();
        state.bots.insert(
            bot,
            neha_space::state::BotView {
                id: bot,
                owner: account,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer,
                chat,
                created: neha::time::Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),

                instructions: None,
                computer_access: Default::default(),
                granted_computers: Vec::new(),
            },
        );
        state.chats.insert(
            chat,
            neha_space::state::ChatView {
                id: chat,
                owner: account,
                bot,
                status: neha_space::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
            },
        );
        state.runs.insert(
            run,
            neha_space::state::RunView {
                result: None,
                delivered: false,
                tainted: None,
                subagent: None,
                subagent_title: None,
                subagent_parent: None,
                input: None,
                id: run,
                chat,
                bot,
                acting: account,
                command: Id::new(),
                settles_command: true,
                origin: neha::record::RunOrigin::User,
                standing_work: None,
                quiet: false,
                standing_command: None,
                standing_interval: None,
                standing_generation: None,
                standing_scheduled_at: None,
                standing_manual: false,
                standing_instruction: None,
                session_time_zone: None,
                budget_deadline: None,
                message,
                thread_id: None,
                seq: neha::seq::Seq::ZERO,
                started: None,
                started_at: None,
                finished_at: None,
                status: neha::record::RunStatus::Succeeded,
                reply: Some(reply),
                usage: None,
                usage_seq: neha::seq::Seq::ZERO,
                error: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                once_read_grant: None,
                computer: None,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
                allow_silent: false,
            },
        );
    }
    seed_push_projection(&running, account, bot, chat, run, message, reply).await;

    // Commit two real events, then publish the later one first. The push
    // task must recover the missing lower sequence from the ordered store
    // instead of advancing its cursor over it.
    let drafts = vec![
        neha::record::EventDraft::new(
            neha::record::EventKind::RunFinished,
            neha::record::Author::Bot(bot),
            serde_json::json!({"run": run, "status": "succeeded", "reply": reply}),
        )
        .acting(account),
        neha::record::EventDraft::new(
            neha::record::EventKind::RunStep,
            neha::record::Author::Bot(bot),
            serde_json::json!({"run": run, "step": 1, "tool_calls": 0}),
        )
        .acting(account),
    ];
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(Id::new(), "push-test", drafts))
        .await
        .unwrap();
    let finished = appended
        .events
        .iter()
        .find(|event| event.kind == neha::record::EventKind::RunFinished)
        .unwrap()
        .clone();
    let step = appended
        .events
        .iter()
        .find(|event| event.kind == neha::record::EventKind::RunStep)
        .unwrap()
        .clone();
    // Publish the higher, non-notification step first. The finish is lower
    // and must be recovered from the ordered record, or the device only
    // sees the step and the cursor skips the finish.
    for _ in 0..100 {
        if running.test_fields().events.send(step.clone()).is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    // Replaying both must not deliver a second time.
    let _ = running.test_fields().events.send(step);
    let _ = running.test_fields().events.send(finished);
    let (request, duplicate) = tokio::time::timeout(std::time::Duration::from_secs(2), device)
        .await
        .expect("the push request arrived")
        .unwrap();
    assert!(request.contains("authorization: vapid t="), "{request}");
    assert!(request.contains("content-encoding: aes128gcm"), "{request}");
    assert!(!duplicate, "the same finish must reach the device once");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mute_stops_the_next_device_in_the_same_event() {
    const P256DH: &str =
        "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
    const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let account: Id = session["account"]["id"].as_str().unwrap().parse().unwrap();
    let signed_in = signed_in_session(&running, token).await;
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let reply = Id::new();
    let computer = Id::new();

    let first = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first_address = first.local_addr().unwrap();
    let (accepted, wait_accepted) = tokio::sync::oneshot::channel();
    let (release, wait_release) = tokio::sync::oneshot::channel();
    let first_device = tokio::spawn(async move {
        let (mut socket, _) = first.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                .await
                .unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..read]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let _ = accepted.send(());
        let _ = wait_release.await;
        tokio::io::AsyncWriteExt::write_all(
            &mut socket,
            b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
        )
        .await
        .unwrap();
        String::from_utf8_lossy(&request).to_lowercase()
    });
    let second = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_address = second.local_addr().unwrap();

    neha_space::test_support::server::subscribe_push(
        &running,
        account,
        signed_in,
        format!("http://{first_address}/push"),
        P256DH.to_owned(),
        AUTH.to_owned(),
    )
    .await
    .unwrap();
    neha_space::test_support::server::subscribe_push(
        &running,
        account,
        signed_in,
        format!("http://{second_address}/push"),
        P256DH.to_owned(),
        AUTH.to_owned(),
    )
    .await
    .unwrap();
    {
        let mut state = running.test_fields().state.write().unwrap();
        state.bots.insert(
            bot,
            neha_space::state::BotView {
                id: bot,
                owner: account,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer,
                chat,
                created: neha::time::Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),

                instructions: None,
                computer_access: Default::default(),
                granted_computers: Vec::new(),
            },
        );
        state.chats.insert(
            chat,
            neha_space::state::ChatView {
                id: chat,
                owner: account,
                bot,
                status: neha_space::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
            },
        );
        state.runs.insert(
            run,
            neha_space::state::RunView {
                result: None,
                delivered: false,
                tainted: None,
                subagent: None,
                subagent_title: None,
                subagent_parent: None,
                input: None,
                id: run,
                chat,
                bot,
                acting: account,
                command: Id::new(),
                settles_command: true,
                origin: neha::record::RunOrigin::User,
                standing_work: None,
                quiet: false,
                standing_command: None,
                standing_interval: None,
                standing_generation: None,
                standing_scheduled_at: None,
                standing_manual: false,
                standing_instruction: None,
                session_time_zone: None,
                budget_deadline: None,
                message,
                thread_id: None,
                seq: neha::seq::Seq::ZERO,
                started: None,
                started_at: None,
                finished_at: None,
                status: neha::record::RunStatus::Succeeded,
                reply: Some(reply),
                usage: None,
                usage_seq: neha::seq::Seq::ZERO,
                error: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                once_read_grant: None,
                computer: None,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
                allow_silent: false,
            },
        );
    }
    seed_push_projection(&running, account, bot, chat, run, message, reply).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "mute-test",
            vec![
                neha::record::EventDraft::new(
                    neha::record::EventKind::RunFinished,
                    neha::record::Author::Bot(bot),
                    serde_json::json!({"run": run, "status": "succeeded", "reply": reply}),
                )
                .acting(account),
            ],
        ))
        .await
        .unwrap();
    let event = appended.events.first().unwrap().clone();
    for _ in 0..100 {
        if running.test_fields().events.send(event.clone()).is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    wait_accepted
        .await
        .expect("the first device received the first request");
    running
        .test_fields()
        .state
        .write()
        .unwrap()
        .notification_mutes
        .insert((account, neha::record::NotificationScope::Space), true);
    let _ = release.send(());
    let first_request = tokio::time::timeout(std::time::Duration::from_secs(2), first_device)
        .await
        .expect("the first device finished")
        .unwrap();
    assert!(first_request.contains("authorization: vapid t="));
    // The second accept now covers the window after the first response, so
    // a send that ignored the mute would be seen here.
    let second_device = tokio::spawn(async move {
        tokio::time::timeout(std::time::Duration::from_millis(700), second.accept()).await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), second_device)
            .await
            .expect("the second device check finished")
            .unwrap()
            .is_err(),
        "a muted Space must not start the next device"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_device_behind_a_slow_endpoint_receives_nothing() {
    const P256DH: &str =
        "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
    const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = joined["token"].as_str().unwrap();
    let account: Id = joined["account"]["id"].as_str().unwrap().parse().unwrap();
    let signed_in = signed_in_session(&running, token).await;
    let second = login_client(&running, "Ada", "cli", "phone").await;
    let second_token = second["token"].as_str().unwrap();
    let second_session = signed_in_session(&running, second_token).await;
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let message = Id::new();
    let reply = Id::new();
    let computer = Id::new();

    let first = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first_address = first.local_addr().unwrap();
    let (accepted, wait_accepted) = tokio::sync::oneshot::channel();
    let (release, wait_release) = tokio::sync::oneshot::channel();
    let first_device = tokio::spawn(async move {
        let (mut socket, _) = first.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                .await
                .unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..read]);
            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let _ = accepted.send(());
        let _ = wait_release.await;
        tokio::io::AsyncWriteExt::write_all(
            &mut socket,
            b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
        )
        .await
        .unwrap();
        String::from_utf8_lossy(&request).to_lowercase()
    });
    let second_endpoint = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_address = second_endpoint.local_addr().unwrap();

    neha_space::test_support::server::subscribe_push(
        &running,
        account,
        signed_in,
        format!("http://{first_address}/push"),
        P256DH.to_owned(),
        AUTH.to_owned(),
    )
    .await
    .unwrap();
    neha_space::test_support::server::subscribe_push(
        &running,
        account,
        second_session,
        format!("http://{second_address}/push"),
        P256DH.to_owned(),
        AUTH.to_owned(),
    )
    .await
    .unwrap();
    {
        let mut state = running.test_fields().state.write().unwrap();
        state.bots.insert(
            bot,
            neha_space::state::BotView {
                id: bot,
                owner: account,
                access: neha::record::BotAccess::OwnerOnly,
                manage_bots: false,
                name: "Scout".to_owned(),
                computer,
                chat,
                created: neha::time::Timestamp::UNIX_EPOCH,
                full_access: false,
                grants: Vec::new(),
                read_grants: Vec::new(),
                thinking: None,
                model: None,
                model_name: None,
                skills: Vec::new(),
                mcps: Vec::new(),
                picture: None,
                response_mode: neha::surface::BotResponseMode::Mentions,
                usage: Default::default(),

                instructions: None,
                computer_access: Default::default(),
                granted_computers: Vec::new(),
            },
        );
        state.chats.insert(
            chat,
            neha_space::state::ChatView {
                id: chat,
                owner: account,
                bot,
                status: neha_space::state::ChatStatus::Idle,
                active_run: None,
                plan: None,
                waiting: None,
                background: None,
            },
        );
        state.runs.insert(
            run,
            neha_space::state::RunView {
                result: None,
                delivered: false,
                tainted: None,
                subagent: None,
                subagent_title: None,
                subagent_parent: None,
                input: None,
                id: run,
                chat,
                bot,
                acting: account,
                command: Id::new(),
                settles_command: true,
                origin: neha::record::RunOrigin::User,
                standing_work: None,
                quiet: false,
                standing_command: None,
                standing_interval: None,
                standing_generation: None,
                standing_scheduled_at: None,
                standing_manual: false,
                standing_instruction: None,
                session_time_zone: None,
                budget_deadline: None,
                message,
                thread_id: None,
                seq: neha::seq::Seq::ZERO,
                started: None,
                started_at: None,
                finished_at: None,
                status: neha::record::RunStatus::Succeeded,
                reply: Some(reply),
                usage: None,
                usage_seq: neha::seq::Seq::ZERO,
                error: None,
                approval: None,
                vault_request: None,
                question: None,
                cwd: None,
                cwd_writable: false,
                once_grant: None,
                once_read_grant: None,
                computer: None,
                access: None,
                steps: Vec::new(),
                actions: Vec::new(),
                plan: Vec::new(),
                waiting: None,
                allow_silent: false,
            },
        );
    }
    seed_push_projection(&running, account, bot, chat, run, message, reply).await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "revoke-dispatch",
            vec![
                neha::record::EventDraft::new(
                    neha::record::EventKind::RunFinished,
                    neha::record::Author::Bot(bot),
                    serde_json::json!({"run": run, "status": "succeeded", "reply": reply}),
                )
                .acting(account),
            ],
        ))
        .await
        .unwrap();
    let event = appended.events.first().unwrap().clone();
    for _ in 0..100 {
        if running.test_fields().events.send(event.clone()).is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    wait_accepted
        .await
        .expect("the first device received the first request");
    // The second device sits behind the first endpoint. Ending its session
    // now must stop its queued send, not only the next notice.
    neha_space::test_support::server::revoke_session(&running, second_session, false).await;
    let _ = release.send(());
    let first_request = tokio::time::timeout(std::time::Duration::from_secs(2), first_device)
        .await
        .expect("the first device finished")
        .unwrap();
    assert!(first_request.contains("authorization: vapid t="));
    let second_device = tokio::spawn(async move {
        tokio::time::timeout(
            std::time::Duration::from_millis(700),
            second_endpoint.accept(),
        )
        .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), second_device)
            .await
            .expect("the second device check finished")
            .unwrap()
            .is_err(),
        "a session ended while its notice was queued starts no delivery"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_only_group_finish_uses_the_replied_bot_projection() {
    const P256DH: &str =
        "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY";
    const AUTH: &str = "_ordMnz7uTCmrpBTeUV4Bw";

    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let account: Id = session["account"]["id"].as_str().unwrap().parse().unwrap();
    let signed_in = signed_in_session(&running, token).await;
    let bot = Id::new();
    let chat = Id::new();
    let group = Id::new();
    let computer = Id::new();
    let root = Id::new();
    let source = Id::new();
    let run = Id::new();
    let reply = Id::new();
    let command = Id::new();
    running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "reply-only-group-seed",
            vec![
                neha::record::EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(account),
                    serde_json::json!({
                        "computer": computer,
                        "owner": account,
                        "kind": "managed",
                        "workspace": "/tmp/workspace",
                    }),
                ),
                neha::record::EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(account),
                    serde_json::json!({
                        "bot": bot,
                        "owner": account,
                        "name": "Scout",
                        "computer": computer,
                        "chat": chat,
                    }),
                ),
                neha::record::EventDraft::new(
                    EventKind::ChatCreated,
                    Author::User(account),
                    serde_json::json!({"chat": chat, "owner": account, "bot": bot}),
                ),
                neha::record::EventDraft::new(
                    EventKind::GroupCreated,
                    Author::User(account),
                    serde_json::json!({"group": group, "owner": account, "name": "Team"}),
                ),
                neha::record::EventDraft::new(
                    EventKind::GroupMemberAdded,
                    Author::User(account),
                    serde_json::json!({
                        "group": group,
                        "member": neha::record::GroupMemberRef::Bot { id: bot },
                        "added_by": account,
                    }),
                ),
                neha::record::EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    serde_json::json!({
                        "message": root,
                        "chat": group,
                        "text": "earlier Bot Message",
                    }),
                )
                .acting(account),
                neha::record::EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(account),
                    serde_json::json!({
                        "message": source,
                        "chat": group,
                        "text": "reply without a structured address",
                        "reply_to": root,
                        "runs": [run],
                    }),
                ),
                neha::record::EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": command,
                        "message": source,
                        "settles_command": false,
                    }),
                )
                .acting(account),
                neha::record::EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    serde_json::json!({
                        "run": run,
                        "chat": group,
                        "bot": bot,
                        "command": command,
                        "message": source,
                    }),
                )
                .acting(account),
            ],
        ))
        .await
        .unwrap();

    // Prove the old/N-1 shape reached SQL: no mentions, and the source Reply
    // names the earlier Bot Message that the finish must use as its fallback.
    let pool = sqlx::SqlitePool::connect(running.test_fields().home.db_path().to_str().unwrap())
        .await
        .unwrap();
    let (mentions, reply_to, author): (String, Option<String>, String) = sqlx::query_as(
        "SELECT s.mentions_json, s.reply_to_id, r.author \
         FROM proj_messages s \
         JOIN proj_messages r ON r.message_id = s.reply_to_id \
         WHERE s.message_id = ?",
    )
    .bind(source.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(mentions, "[]");
    assert_eq!(reply_to, Some(root.to_string()));
    assert_eq!(author, serde_json::to_string(&Author::Bot(bot)).unwrap());
    pool.close().await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let device = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut socket, &mut chunk)
                .await
                .unwrap();
            request.extend_from_slice(&chunk[..read]);
            if read == 0 || request.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        tokio::io::AsyncWriteExt::write_all(
            &mut socket,
            b"HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n",
        )
        .await
        .unwrap();
        String::from_utf8_lossy(&request).to_lowercase()
    });
    neha_space::test_support::server::subscribe_push(
        &running,
        account,
        signed_in,
        format!("http://{address}/push"),
        P256DH.to_owned(),
        AUTH.to_owned(),
    )
    .await
    .unwrap();

    let appended = running
        .append_for_test(AppendRequest::new(
            Id::new(),
            "reply-only-group-finish",
            vec![
                neha::record::EventDraft::new(
                    EventKind::MessageAdded,
                    Author::Bot(bot),
                    serde_json::json!({
                        "message": reply,
                        "chat": group,
                        "text": "done",
                        "run": run,
                        "reply_to": source,
                    }),
                )
                .acting(account),
                neha::record::EventDraft::new(
                    EventKind::RunFinished,
                    Author::Bot(bot),
                    serde_json::json!({"run": run, "status": "succeeded", "reply": reply}),
                )
                .acting(account),
            ],
        ))
        .await
        .unwrap();
    let finished = appended.events.last().unwrap().seq;
    neha_space::test_support::server::wait_push_processed(&running, finished).await;
    let request = tokio::time::timeout(std::time::Duration::from_secs(5), device)
        .await
        .expect("the reply-only Group finish reached the device")
        .unwrap();
    assert!(request.contains("authorization: vapid t="), "{request}");
    assert!(request.contains("content-encoding: aes128gcm"), "{request}");
    running.shutdown().await;
}
