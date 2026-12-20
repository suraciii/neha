//! Approval record compatibility and event visibility through the real service.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_approval_cannot_last() {
    let (_dir, running, invite) = running().await;
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "true"})),
            text("first"),
            tool("shell", json!({"command": "printf hi"})),
            text("second done"),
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
            None,
            None,
        ),
    )
    .await;
    let second = run_of(&submit(&mut local.socket, local.chat, "run it", None).await);
    let approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, second).await["approval"].clone(),
    )
    .unwrap();
    let refused = try_command(
        &mut local.socket,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval,
            allow: false,
            lasting: true,
            outgoing_draft: None,
        },
    )
    .await;
    assert!(matches!(
        refused,
        Err((ErrorCode::InvalidArgument, message))
            if message == "a lasting answer can only be an allow"
    ));
    decide_approval(&mut local.socket, approval, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded",
        "a denial rejects the action and the Run continues"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_shows_only_the_accounts_own_events() {
    let (_dir, running, invite) = running().await;
    let (mut a_socket, _a_token) = admin(&running, &invite).await;
    let (base, provider_task) =
        scripted_provider(vec![text("a done"), text("b done"), text("a again")]).await;
    command(&mut a_socket, Id::new(), provider_add(base)).await;
    let a_created = command(&mut a_socket, Id::new(), add_bot("Scout", None)).await;
    let a_bot: Id = serde_json::from_value(a_created["bot"]["id"].clone()).unwrap();
    let chat_a: Id = serde_json::from_value(a_created["chat"]["id"].clone()).unwrap();
    assert_eq!(
        send(&mut a_socket, chat_a, "a hello").await["status"],
        "succeeded"
    );

    // A second account signs in through the test-only account path.
    let b_token = add_joined_account(&running, "Grace").await;
    let mut b_socket = open_socket(&running, &b_token).await;
    let b_created = command(&mut b_socket, Id::new(), add_bot("Reader", None)).await;
    let _b_bot: Id = serde_json::from_value(b_created["bot"]["id"].clone()).unwrap();
    let chat_b: Id = serde_json::from_value(b_created["chat"]["id"].clone()).unwrap();
    assert_eq!(
        send(&mut b_socket, chat_b, "b hello").await["status"],
        "succeeded"
    );

    let (_a_cursor, a_events) = snapshot_events(&mut a_socket).await;
    let (b_cursor, b_events) = snapshot_events(&mut b_socket).await;

    // Every account sees the Space-wide events.
    for events in [&a_events, &b_events] {
        assert!(
            events
                .iter()
                .any(|event| event.kind == EventKind::UserJoined),
            "the joined User is Space-wide"
        );
        assert!(
            events
                .iter()
                .any(|event| event.kind == EventKind::ProviderAdded),
            "the Provider is Space-wide"
        );
    }
    // A sees its own Chat and not B's; B mirrors.
    assert!(
        a_events
            .iter()
            .any(|event| event.kind == EventKind::MessageAdded
                && event.data["chat"] == json!(chat_a))
    );
    assert!(
        a_events
            .iter()
            .all(|event| event.data["chat"] != json!(chat_b)),
        "a Client must not read another account's Chat"
    );
    assert!(
        b_events
            .iter()
            .any(|event| event.kind == EventKind::MessageAdded
                && event.data["chat"] == json!(chat_b))
    );
    assert!(
        b_events
            .iter()
            .all(|event| event.data["chat"] != json!(chat_a)),
        "another account's Chat leaked into the snapshot"
    );
    // The run's own records (reply and steps) stay with their account.
    assert!(
        b_events
            .iter()
            .all(|event| event.data.get("bot") != Some(&json!(a_bot))),
        "a Bot leaked into another account's snapshot"
    );
    snapshot_cursor_covers(&running, b_cursor).await;

    // A live event is filtered the same way as a snapshot.
    let _ = submit(&mut a_socket, chat_a, "a again", None).await;
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(400),
            next_frame(&mut b_socket, None)
        )
        .await
        .is_err(),
        "a live event of another account must not arrive"
    );

    // The first account keeps receiving its own live events.
    loop {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            next_frame(&mut a_socket, None),
        )
        .await
        .expect("the first account keeps its stream");
        if let ServerFrame::Event { event } = frame
            && event.kind == EventKind::MessageAdded
            && event.data["chat"] == json!(chat_a)
            && event.data["text"] == "a again"
        {
            break;
        }
    }

    b_socket.close(None).await.unwrap();
    a_socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_use_counts_per_local_computer() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool("shell", json!({"command": "pwd"})),
        text("on a"),
        tool("shell", json!({"command": "pwd"})),
        text("on b"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let (a, a_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(43)).await;
    let (b, b_machine) =
        paired_computer_with_token(&mut socket, &running, &machine_token_n(44)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", Some(a))).await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let mut a_device = connect_computer(&running, &a_machine, a).await;
    let mut b_device = connect_computer(&running, &b_machine, b).await;
    wait_online(&mut socket, a).await;
    wait_online(&mut socket, b).await;

    let first = run_of(&submit(&mut socket, chat, "run pwd", None).await);
    let first_approval = approval_for_run(&mut socket, first).await;
    assert_eq!(first_approval["reason"], "first_use_local");
    assert_eq!(first_approval["computer"], json!(a));
    let approval: Id = serde_json::from_value(first_approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    answer_next_action(&mut a_device, "o").await;
    assert_eq!(wait_run(&mut socket, first).await["status"], "succeeded");

    // The Bot moves to another machine: its first use there asks again.
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove { bot, computer: b },
    )
    .await;
    let second = run_of(&submit(&mut socket, chat, "run pwd again", None).await);
    let second_approval = approval_for_run(&mut socket, second).await;
    assert_eq!(
        second_approval["reason"], "first_use_local",
        "a move to another Local Computer starts a new first use"
    );
    assert_eq!(second_approval["computer"], json!(b));
    let approval: Id = serde_json::from_value(second_approval["approval"].clone()).unwrap();
    decide_approval(&mut socket, approval, true, false).await;
    answer_next_action(&mut b_device, "o").await;
    assert_eq!(wait_run(&mut socket, second).await["status"], "succeeded");

    a_device.close(None).await.unwrap();
    b_device.close(None).await.unwrap();
    provider_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approval_card_escapes_control_characters_and_keeps_long_commands() {
    let (_dir, running, invite) = running().await;
    let long: String = "x".repeat(5000);
    let evil = format!("printf \u{1b}[31mred\u{1b}[0m\nsecond line {long}");
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("shell", json!({"command": "printf hi"})),
            text("first"),
            tool("shell", json!({"command": evil})),
            text("second done"),
            tool("read_file", json!({"path": "logs/a.txt"})),
            text("third done"),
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
            None,
            None,
        ),
    )
    .await;
    let second = run_of(&submit(&mut local.socket, local.chat, "run it", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(approval["reason"], "rule");
    let summary = approval["summary"].as_str().unwrap();
    assert!(!summary.contains('\u{1b}'), "a card escapes ESC: {summary}");
    assert!(
        !summary.contains('\n'),
        "a card escapes a newline: {summary}"
    );
    assert!(
        summary.contains("\\u{001b}") && summary.contains("\\n"),
        "the escapes stay readable: {summary}"
    );
    assert!(
        summary.contains("bytes omitted"),
        "a long summary says what it left out: {summary}"
    );
    assert_eq!(approval["cautions"], json!(["not_undoable"]));
    assert_eq!(
        approval["lasting_scope"],
        Value::Null,
        "a command with a line break cannot become a lasting Allow rule"
    );
    assert_eq!(
        approval["arguments"]["command"], evil,
        "the card's summary never replaces the recorded arguments"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, false, false).await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded",
        "a denial rejects the action and the Run continues"
    );

    command(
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
    let third = run_of(&submit(&mut local.socket, local.chat, "read it", None).await);
    let approval = approval_for_run(&mut local.socket, third).await;
    assert_eq!(approval["reason"], "rule");
    assert_eq!(
        approval["lasting_scope"],
        json!({"files": {"path": "logs"}})
    );
    assert_eq!(approval["cautions"], json!([]));
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval_id, false, false).await;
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
async fn a_rule_keeps_the_raw_path_while_the_card_shows_escaped_text() {
    let (_dir, running, invite) = running().await;
    let raw = "logs/a\tb";
    let mut local = local_bot(
        &running,
        &invite,
        vec![
            tool("read_file", json!({"path": "logs/a.txt"})),
            text("first"),
            tool("read_file", json!({"path": format!("{raw}/file.txt")})),
            text("second"),
        ],
    )
    .await;
    let first = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let first_approval: Id = serde_json::from_value(
        approval_for_run(&mut local.socket, first).await["approval"].clone(),
    )
    .unwrap();
    decide_approval(&mut local.socket, first_approval, true, false).await;
    answer_next_action(&mut local.device, "read").await;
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
            "read_file",
            None,
            Some("logs"),
        ),
    )
    .await;

    let second = run_of(&submit(&mut local.socket, local.chat, "read", None).await);
    let card = approval_for_run(&mut local.socket, second).await;
    assert_eq!(card["reason"], "rule", "{card}");
    assert_eq!(card["lasting_scope"]["files"]["path"], json!(raw));
    assert_eq!(
        card["lasting_scope_display"]["files"]["path"],
        json!(r"logs/a\tb")
    );
    let approval: Id = serde_json::from_value(card["approval"].clone()).unwrap();
    decide_approval(&mut local.socket, approval, true, true).await;
    answer_next_action(&mut local.device, "read").await;
    assert_eq!(
        wait_run(&mut local.socket, second).await["status"],
        "succeeded"
    );

    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let added: Vec<&Value> = events
        .iter()
        .filter(|event| event.kind == EventKind::RuleAdded)
        .map(|event| &event.data)
        .collect();
    assert!(
        added.iter().any(|rule| rule["path_prefix"] == json!(raw)),
        "the rule stores the raw tab path: {added:?}"
    );
    assert!(
        added
            .iter()
            .all(|rule| rule["path_prefix"] != json!(r"logs/a\tb")),
        "the display escape never becomes a different directory: {added:?}"
    );

    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    running.shutdown().await;
}

/// A database written before schema version 12 holds an approval's lasting
/// scope as one sentence. Startup migrates the database and then replays its
/// events, so the decoder has to read that sentence: an old answered approval
/// must not stop a Space from starting after the upgrade.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_eleven_approval_scope_replays_after_the_upgrade() {
    use sqlx::Connection as _;
    use sqlx::sqlite::SqliteConnectOptions;

    let dir = tempfile::tempdir().unwrap();
    let home = neha_space::Home::open(dir.path()).unwrap();
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = String::new();
    let mut local = local_bot(
        &first,
        &invite,
        vec![
            tool("shell", json!({"command": "printf hi"})),
            text("done"),
            tool("shell", json!({"command": "printf hi"})),
            text("again"),
        ],
    )
    .await;
    let run = run_of(&submit(&mut local.socket, local.chat, "start", None).await);
    let approval: Id =
        serde_json::from_value(approval_for_run(&mut local.socket, run).await["approval"].clone())
            .unwrap();
    decide_approval(&mut local.socket, approval, true, false).await;
    answer_next_action(&mut local.device, "o").await;
    assert_eq!(
        wait_run(&mut local.socket, run).await["status"],
        "succeeded"
    );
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
    let second = run_of(&submit(&mut local.socket, local.chat, "again", None).await);
    let approval = approval_for_run(&mut local.socket, second).await;
    assert_eq!(
        approval["lasting_scope"],
        json!({"shell": {"prefix": "printf"}})
    );
    local.device.close(None).await.unwrap();
    local.provider_task.abort();
    local.socket.close(None).await.unwrap();
    first.shutdown().await;

    // Rewrite the recorded approval into the version-11 vocabulary and mark
    // the database as version 11, as an upgrade finds it.
    let mut connection =
        sqlx::SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(home.db_path()))
            .await
            .unwrap();
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT seq, data FROM events WHERE kind = 'neha.approval.requested'")
            .fetch_all(&mut connection)
            .await
            .unwrap();
    let (seq, data) = rows.last().expect("the approval event");
    let mut data: Value = serde_json::from_str(data).unwrap();
    data.as_object_mut().unwrap().remove("cautions");
    data.as_object_mut().unwrap().remove("cwd");
    data["undoable"] = json!("no");
    data["lasting_scope"] = json!("shell commands starting with \"printf\"");
    sqlx::query("UPDATE events SET data = ? WHERE seq = ?")
        .bind(data.to_string())
        .bind(seq)
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("DROP TABLE vault_values")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 11")
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();

    // Opening the database migrates it to the current version and replays it: a scope
    // recorded as an old sentence is read back into the range it named.
    let restarted = crate::start(home.clone(), 0).await.unwrap();
    restarted.shutdown().await;
}

/// A record written at schema version 12 replays when the Space migrates it:
/// the finished run keeps its status, and a stopped end reads back as the
/// vocabulary version 13 carries.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_twelve_record_replays_after_the_upgrade() {
    use sqlx::Connection as _;
    use sqlx::sqlite::SqliteConnectOptions;

    let dir = tempfile::tempdir().unwrap();
    let home = neha_space::Home::open(dir.path()).unwrap();
    let first = crate::start(home.clone(), 0).await.unwrap();
    let invite = String::new();
    let (base, provider_task, gates, _recorded) =
        gated_provider(vec![text("done"), hold("the interrupted reply")]).await;
    let mut socket = admin_socket(&first, &invite).await;
    let (_bot, chat, _computer) = tool_bot(&mut socket, base).await;

    // One run answers and one is stopped while its Model request waits.
    let succeeded = run_of(&submit(&mut socket, chat, "one", None).await);
    assert_eq!(
        wait_run(&mut socket, succeeded).await["status"],
        "succeeded"
    );
    let stopped = run_of(&submit(&mut socket, chat, "two", None).await);
    wait_status(&mut socket, stopped, "running").await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::RunStop { run: stopped },
    )
    .await;
    let shown = wait_status(&mut socket, stopped, "cancelled").await;
    assert_eq!(shown["status"], "cancelled");
    gates[0].open();
    socket.close(None).await.unwrap();
    first.shutdown().await;

    // Mark the database as version 12, as the upgrade finds it.
    let mut connection =
        sqlx::SqliteConnection::connect_with(&SqliteConnectOptions::new().filename(home.db_path()))
            .await
            .unwrap();
    sqlx::query("DROP TABLE vault_values")
        .execute(&mut connection)
        .await
        .unwrap();
    sqlx::query("PRAGMA user_version = 12")
        .execute(&mut connection)
        .await
        .unwrap();
    connection.close().await.unwrap();

    // Opening the database migrates it and replays the record.
    let restarted = crate::start(home, 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let shown = show_run(&mut socket, succeeded).await;
    assert_eq!(shown["status"], "succeeded", "{shown}");
    let shown = show_run(&mut socket, stopped).await;
    assert_eq!(shown["status"], "cancelled", "{shown}");
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn historical_events_without_a_scope_stay_their_authors() {
    let (_dir, running, invite) = running().await;
    let mut admin_socket = admin_socket(&running, &invite).await;
    let admin = running
        .test_fields()
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the Space has an Admin");
    let member_token = add_joined_account(&running, "Grace").await;
    let mut member_socket = open_socket(&running, &member_token).await;

    // A record written before the events carried a scope or a library: it
    // says nothing about the Space, so a member must not read it.
    let server = Id::new();
    let skill = Id::new();
    let plugin = Id::new();
    running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "old-record".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::McpServerUpdated,
                    Author::User(admin.id),
                    json!({
                        "server": server,
                        "url": null,
                        "credential": true,
                        "by": admin.id,
                    }),
                ),
                EventDraft::new(
                    EventKind::McpServerRemoved,
                    Author::User(admin.id),
                    json!({"server": server}),
                ),
                EventDraft::new(
                    EventKind::SkillRemoved,
                    Author::User(admin.id),
                    json!({"skill": skill}),
                ),
                EventDraft::new(
                    EventKind::PluginInstalled,
                    Author::User(admin.id),
                    json!({
                        "plugin": plugin,
                        "name": "reports",
                        "digest": "a".repeat(64),
                        "source": "https://example.com/reports",
                    }),
                ),
            ],
        ))
        .await
        .unwrap();

    // The author reads the old shaped events back.
    let (_cursor, admin_events) = snapshot_events(&mut admin_socket).await;
    assert!(admin_events.iter().any(|event| {
        event.kind == EventKind::McpServerUpdated
            && event.data.get("scope").is_none()
            && event.data["server"] == json!(server)
    }));
    assert!(admin_events.iter().any(|event| {
        event.kind == EventKind::McpServerRemoved
            && event.data.get("scope").is_none()
            && event.data["server"] == json!(server)
    }));
    assert!(admin_events.iter().any(|event| {
        event.kind == EventKind::SkillRemoved
            && event.data.get("library").is_none()
            && event.data["skill"] == json!(skill)
    }));
    assert!(
        admin_events
            .iter()
            .any(|event| event.kind == EventKind::PluginInstalled)
    );

    // A member receives none of them, and still receives what belongs to
    // the Space itself.
    let (_cursor, member_events) = snapshot_events(&mut member_socket).await;
    assert!(
        member_events.iter().all(|event| {
            event.data.get("server") != Some(&json!(server))
                && event.data.get("skill") != Some(&json!(skill))
                && event.data.get("plugin") != Some(&json!(plugin))
        }),
        "the historical events stay their author's"
    );
    assert!(
        member_events
            .iter()
            .any(|event| event.kind == EventKind::UserJoined),
        "a Space-wide event still reaches a member"
    );

    member_socket.close(None).await.unwrap();
    admin_socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_v18_grant_card_answers_once_against_a_daemon_without_grants() {
    let directory = tempfile::tempdir().unwrap();
    let home = neha_space::Home::open(directory.path()).unwrap();
    let user = Id::new();
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let message = Id::new();
    let run = Id::new();
    let approval = Id::new();
    let command_id = Id::new();
    seed_account(&home, user, "Ada").await;
    let store = Store::open(&home).await.unwrap();
    store
        .append(AppendRequest::new(
            command_id,
            "seed-v18-grant".to_owned(),
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(user),
                    json!({
                        "computer": computer,
                        "owner": user,
                        "kind": "local",
                        "workspace": "/home/ada/Neha",
                        "name": "Laptop",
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
                    json!({
                        "message": message,
                        "chat": chat,
                        "text": "write the note",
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
                // A v18 card: the write fence asked for a folder grant.
                EventDraft::new(
                    EventKind::ApprovalRequested,
                    Author::Bot(bot),
                    json!({
                        "approval": approval,
                        "run": run,
                        "bot": bot,
                        "computer": computer,
                        "chat": chat,
                        "acting": user,
                        "action": Id::new(),
                        "index": 0,
                        "step": 1,
                        "call": "call-1",
                        "tool": "write_file",
                        "arguments": {"path": "/tmp/legacy.txt", "content": "x"},
                        "summary": "write /tmp/legacy.txt",
                        "reason": "grant",
                        "ambiguous": false,
                        "rule": null,
                        "lasting_scope": {"grant": {"folder": "/tmp"}},
                        "lasting_scope_display": {"grant": {"folder": "/tmp"}},
                        "grant_folder": "/tmp",
                        "path_style": "posix",
                        "cautions": ["not_undoable"],
                        "decision": null,
                        "expires_at": null,
                    }),
                )
                .acting(user),
            ],
        ))
        .await
        .unwrap();
    store.close().await.unwrap();

    let restarted = crate::start(home, 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let pending = approval_for_run(&mut socket, run).await;
    assert_eq!(pending["reason"], "grant");
    assert_eq!(pending["grant_folder"], json!("/tmp"));
    let approval_seq = {
        let (_cursor, events) = snapshot_events(&mut socket).await;
        events
            .iter()
            .find(|event| {
                event.kind == EventKind::ApprovalRequested
                    && event.data["approval"] == json!(approval)
            })
            .map(|event| event.seq)
            .expect("the pending card is in the record")
    };

    // The connected Local daemon reports no grant support (all v19 daemons
    // do), so the lasting answer degrades to one time and still succeeds.
    let decided = decide_approval(&mut socket, approval, true, true).await;
    assert_eq!(decided["status"], "allowed");
    assert!(
        decided.get("grant").is_none(),
        "no grant is written: {decided}"
    );
    let (_cursor, events) = snapshot_events(&mut socket).await;
    assert!(
        events.iter().all(|event| {
            event.seq <= approval_seq
                || event.kind != EventKind::BotUpdated
                || event.data.get("grants").is_none()
        }),
        "a demoted answer appends no BotUpdated grants"
    );
    let shown = command(&mut socket, Id::new(), CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["grants"], json!([]));

    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}
