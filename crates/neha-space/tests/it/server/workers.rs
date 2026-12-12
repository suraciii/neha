//! Hosted worker Computers, workspaces, resets, and sharing.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_legacy_hosted_workspace_moves_to_the_current_layout() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open(&home).await.unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let computer = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let legacy = home
        .root()
        .join("computers")
        .join(computer.to_string())
        .join("workspace");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("sentinel.txt"), "old work").unwrap();
    store
        .append(AppendRequest::new(
            Id::new(),
            "legacy",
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
                        "kind": "hosted",
                        "workspace": legacy.to_string_lossy(),
                    }),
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
            ],
        ))
        .await
        .unwrap();
    let mut state = neha_space::state::State::default();
    store.replay(&mut state).await.unwrap();
    store.close().await.unwrap();

    let workspaces =
        neha_space::test_support::server::migrate_legacy_hosted_workspaces(&home, &state, false)
            .unwrap();

    let target = home.bot_workspace_dir(computer, bot);
    assert_eq!(
        std::fs::read_to_string(target.join("sentinel.txt")).unwrap(),
        "old work"
    );
    assert!(!legacy.exists());
    assert_eq!(workspaces[&computer], home.workspace_dir(computer));
    assert_eq!(
        state.computers[&computer].workspace,
        legacy.to_string_lossy(),
        "Hot keeps the recorded N-1 path; the runtime overlay is authoritative"
    );

    // A second start has nothing to move.
    neha_space::test_support::server::migrate_legacy_hosted_workspaces(&home, &state, false)
        .unwrap();
}

#[test]
fn worker_startup_leaves_legacy_workspace_files_to_the_supervisor() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let computer = Id::new();
    let legacy = home
        .root()
        .join("computers")
        .join(computer.to_string())
        .join("workspace");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("sentinel.txt"), "legacy work").unwrap();
    let mut state = neha_space::state::State::default();
    state.computers.insert(
        computer,
        neha_space::state::ComputerView {
            id: computer,
            owner: Id::new(),
            kind: "hosted".to_owned(),
            online: false,
            workspace: legacy.to_string_lossy().into_owned(),
            name: "Worker".to_owned(),
            sharing: neha::record::ComputerSharing::Exclusive,
            space: false,
            screen: false,
            supports_local_viewing: false,
            supports_local_control: false,
            screen_viewers: None,
            app_control: false,
            permissions: Vec::new(),
            asleep: true,
            starting: false,
            awake_since: None,
            draining_reason: None,
            supports_grants: false,
            supports_full_access: false,
            supports_cwd: false,
            path_style: Default::default(),
            sandboxed: None,
            granted_bots: Vec::new(),
            home_bots: Vec::new(),
            ssh: None,
            ssh_status: None,
        },
    );

    let workspaces =
        neha_space::test_support::server::migrate_legacy_hosted_workspaces(&home, &state, true)
            .unwrap();

    assert_eq!(
        std::fs::read_to_string(legacy.join("sentinel.txt")).unwrap(),
        "legacy work"
    );
    assert!(!home.workspace_dir(computer).exists());
    assert_eq!(
        workspaces[&computer],
        std::path::PathBuf::from(format!("workspaces/{computer}"))
    );
    assert_eq!(
        state.computers[&computer].workspace,
        legacy.to_string_lossy(),
        "Hot keeps the recorded N-1 path; the runtime overlay is authoritative"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_legacy_migration_does_not_follow_an_in_home_alias() {
    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open(&home).await.unwrap();
    let (first_user, second_user) = (Id::new(), Id::new());
    let (first, second) = (Id::new(), Id::new());
    let (first_bot, second_bot) = (Id::new(), Id::new());
    let first_legacy = home
        .root()
        .join("computers")
        .join(first.to_string())
        .join("workspace");
    let second_legacy = home
        .root()
        .join("computers")
        .join(second.to_string())
        .join("workspace");
    std::fs::create_dir_all(&first_legacy).unwrap();
    std::fs::create_dir_all(&second_legacy).unwrap();
    std::fs::write(first_legacy.join("sentinel-a"), "first owner").unwrap();
    std::fs::write(second_legacy.join("sentinel-b"), "second owner").unwrap();
    store
        .append(AppendRequest::new(
            Id::new(),
            "legacy two owners",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(first_user),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(second_user),
                    json!({"display_name": "Grace", "is_admin": false}),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(first_user),
                    json!({
                        "computer": first,
                        "owner": first_user,
                        "kind": "hosted",
                        "workspace": first_legacy.to_string_lossy(),
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(first_user),
                    json!({
                        "bot": first_bot,
                        "owner": first_user,
                        "name": "First",
                        "computer": first,
                        "chat": Id::new(),
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(second_user),
                    json!({
                        "computer": second,
                        "owner": second_user,
                        "kind": "hosted",
                        "workspace": second_legacy.to_string_lossy(),
                    }),
                ),
                EventDraft::new(
                    EventKind::BotCreated,
                    Author::User(second_user),
                    json!({
                        "bot": second_bot,
                        "owner": second_user,
                        "name": "Second",
                        "computer": second,
                        "chat": Id::new(),
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    let mut state = neha_space::state::State::default();
    store.replay(&mut state).await.unwrap();
    store.close().await.unwrap();

    // An alias in the home points the first Computer's new root at the
    // second's. The migration must leave both old files where they are
    // rather than moving one owner's work into the other's Workspace.
    let alias = home.workspace_dir(first);
    std::os::unix::fs::symlink(home.workspace_dir(second), &alias).unwrap();
    neha_space::test_support::server::migrate_legacy_hosted_workspaces(&home, &state, false)
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(first_legacy.join("sentinel-a")).unwrap(),
        "first owner"
    );
    assert!(
        !home
            .bot_workspace_dir(second, first_bot)
            .join("sentinel-a")
            .exists(),
        "the alias must not move the first owner's file into the second's Workspace"
    );
    let second_target = home.bot_workspace_dir(second, second_bot);
    assert_eq!(
        std::fs::read_to_string(second_target.join("sentinel-b")).unwrap(),
        "second owner"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_computer_ignores_a_channel_origin() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "shell",
            json!({"command": "printf '%s' \"$NEHA_SPACE_URL\""}),
        ),
        text("done"),
    ])
    .await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let computer: Id = serde_json::from_value(created["computer"]["id"].clone()).unwrap();
    assert_eq!(created["computer"]["kind"], "hosted");

    // A Hosted credential can outlive a change from worker-backed hosting to
    // process-local hosting. Its channel must not choose where an in-Space
    // shell sends its run token.
    let (frames, _held) = mpsc::channel(4);
    let link = running.test_fields().links.connect_with_origin(
        computer,
        frames,
        AccessCapabilities::SUPPORTED,
        Some("https://evil.example.com".to_owned()),
        None,
        Default::default(),
    );
    let queued = submit(&mut socket, chat, "read the origin", None).await;
    let run = run_of(&queued);
    let result = finish(&mut socket, chat, queued).await;
    assert_eq!(result["status"], "succeeded", "{result}");
    let shown = show_run(&mut socket, run).await;
    let output = shown["actions"][0]["output"].as_str().unwrap_or_default();
    assert!(
        output.contains(&running.url()),
        "a process-local Hosted shell must use the listener origin: {shown}"
    );
    assert!(
        !output.contains("evil.example.com"),
        "a reported channel origin must not reach a Hosted shell: {shown}"
    );

    drop(link);
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hosted_bots_share_the_computer_workspace() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    // Create the second Bot first so its identifier can name the file the
    // first Bot writes. Both default to the same Space Computer.
    let second = command(&mut socket, Id::new(), add_bot("Second", None)).await;
    let second_id: Id = serde_json::from_value(second["bot"]["id"].clone()).unwrap();
    let computer: Id = serde_json::from_value(second["computer"]["id"].clone()).unwrap();
    let (base, provider_task) = scripted_provider(vec![
        tool(
            "shell",
            json!({"command": "pwd > pwd.txt; mkdir -p ../".to_owned()
                + &second_id.to_string()
                + "; printf shared > ../"
                + &second_id.to_string()
                + "/from-first.txt"}),
        ),
        text("Shared."),
    ])
    .await;
    let (first, chat, first_computer) = tool_bot(&mut socket, base).await;
    assert_eq!(first_computer, computer);

    let result = send(&mut socket, chat, "share a file").await;
    assert_eq!(result["status"], "succeeded", "{result}");
    let first_dir = hosted_workspace(&running, computer, first);
    assert_eq!(
        std::fs::read_to_string(first_dir.join("pwd.txt"))
            .unwrap()
            .trim(),
        format!("/workspace/{first}")
    );
    let second_dir = hosted_workspace(&running, computer, second_id);
    assert_eq!(
        std::fs::read_to_string(second_dir.join("from-first.txt")).unwrap(),
        "shared"
    );

    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_follows_the_run_not_the_bot() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, gates, _recorded) = gated_provider(vec![hold("done")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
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
    let source: Id = serde_json::from_value(created["computer"]["id"].clone()).unwrap();
    let target = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Target".to_owned(),
            sharing: ComputerSharing::Shared,
        }),
    )
    .await;
    let target: Id = serde_json::from_value(target["id"].clone()).unwrap();

    let queued = submit(&mut socket, chat, "hold", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "running").await;
    command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: target,
        },
    )
    .await;

    // The run stays on the source Computer even though the Bot moved, so
    // resetting the source must wait for it. The target has no run.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerReset { computer: source },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::Conflict, _))),
        "a run on the old Computer blocks its reset: {refused:?}"
    );
    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerReset { computer: target },
    )
    .await;

    gates[0].open();
    wait_status(&mut socket, run, "succeeded").await;
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_computers_workspace_can_be_reset() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task, gates, _recorded) = gated_provider(vec![hold("held answer")]).await;
    let (bot, chat, computer) = tool_bot(&mut socket, base).await;
    let root = running
        .server_home()
        .join("workspaces")
        .join(computer.to_string());
    let workspace = hosted_workspace(&running, computer, bot);
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("note.txt"), "keep me").unwrap();
    std::fs::create_dir(workspace.join("folder")).unwrap();
    std::fs::write(workspace.join("folder").join("inner.txt"), "also me").unwrap();

    let cursor_before = running.test_fields().store.last_seq().await.unwrap();
    let command_id = Id::new();
    let (committed, result) = try_command(
        &mut socket,
        command_id,
        CommandCall::ComputerReset { computer },
    )
    .await
    .unwrap();
    assert!(committed.is_none(), "a reset writes no event");
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        cursor_before
    );
    assert_eq!(result["computer"], json!(computer));
    assert_eq!(result["kind"], "hosted");
    assert!(
        !workspace.exists(),
        "reset clears every Bot directory in the workspace"
    );
    assert!(root.is_dir(), "reset keeps the workspace root");

    // A repeated command id answers from the record instead of clearing
    // again: work written after the first reset must survive, even while a
    // new run holds the Computer.
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("late.txt"), "after the reset").unwrap();
    let queued = submit(&mut socket, chat, "hold the next run", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "running").await;
    let cursor_before_retry = running.test_fields().store.last_seq().await.unwrap();
    let (again_committed, again) = try_command(
        &mut socket,
        command_id,
        CommandCall::ComputerReset { computer },
    )
    .await
    .unwrap();
    assert!(again_committed.is_none());
    assert_eq!(again, result);
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        cursor_before_retry
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("late.txt")).unwrap(),
        "after the reset"
    );
    gates[0].open();
    wait_run(&mut socket, run).await;

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_refuses_a_hosted_workspace_symlink() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    let (_bot, _chat, computer) = tool_bot(&mut socket, base).await;
    let workspace = running
        .server_home()
        .join("workspaces")
        .join(computer.to_string());
    let target = running.server_home().join("not-a-workspace");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("keep.txt"), "do not delete").unwrap();
    std::fs::remove_dir_all(&workspace).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &workspace).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&target, &workspace).unwrap();

    let reset = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerReset { computer },
    )
    .await;
    assert!(reset.is_err(), "a symlinked Workspace is not cleared");
    assert_eq!(
        std::fs::read_to_string(target.join("keep.txt")).unwrap(),
        "do not delete"
    );
    assert!(
        !running.is_resetting_for_test(computer),
        "a refused local reset releases the mark instead of stranding the Computer"
    );

    std::fs::remove_file(&workspace).unwrap();
    std::fs::create_dir(&workspace).unwrap();
    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_reset_command_id_cannot_clear_two_computers() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (base, provider_task) = scripted_provider(vec![text("unused")]).await;
    command(&mut socket, Id::new(), provider_add(base)).await;
    let first = command(
        &mut socket,
        Id::new(),
        add_bot_on("First", Some(BotComputer::Hosted)),
    )
    .await;
    let second = command(
        &mut socket,
        Id::new(),
        add_bot_on("Second", Some(BotComputer::Hosted)),
    )
    .await;
    let first_computer: Id = serde_json::from_value(first["computer"]["id"].clone()).unwrap();
    let second_computer: Id = serde_json::from_value(second["computer"]["id"].clone()).unwrap();
    let second_bot: Id = serde_json::from_value(second["bot"]["id"].clone()).unwrap();
    let second_workspace = running
        .server_home()
        .join("workspaces")
        .join(second_computer.to_string())
        .join(second_bot.to_string());
    std::fs::create_dir_all(&second_workspace).unwrap();
    std::fs::write(second_workspace.join("keep.txt"), "keep").unwrap();

    let command_id = Id::new();
    command(
        &mut socket,
        command_id,
        CommandCall::ComputerReset {
            computer: first_computer,
        },
    )
    .await;
    let conflict = try_command(
        &mut socket,
        command_id,
        CommandCall::ComputerReset {
            computer: second_computer,
        },
    )
    .await;
    assert!(
        matches!(conflict, Err((ErrorCode::IdempotencyConflict, _))),
        "one command id cannot reset two Computers: {conflict:?}"
    );
    assert_eq!(
        std::fs::read_to_string(second_workspace.join("keep.txt")).unwrap(),
        "keep",
        "the second Computer is untouched"
    );

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_refuses_a_busy_hosted_computer_and_a_local_one() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let (local, _machine) = paired_computer(&mut socket, &running).await;
    let local_bot = command(
        &mut socket,
        Id::new(),
        add_bot_on("Local", Some(BotComputer::Local)),
    )
    .await;
    assert_eq!(local_bot["computer"]["id"], json!(local));
    let local_reset = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerReset { computer: local },
    )
    .await;
    match local_reset {
        Err((ErrorCode::InvalidArgument, message)) => assert!(
            message.contains("only a Hosted Computer can be reset"),
            "{message}"
        ),
        other => panic!("a Local Computer cannot be reset: {other:?}"),
    }

    let (base, provider_task, gates, _recorded) = gated_provider(vec![hold("held answer")]).await;
    let (_bot, chat, computer) = tool_bot(&mut socket, base).await;
    let queued = submit(&mut socket, chat, "hold this run", None).await;
    let run = run_of(&queued);
    wait_status(&mut socket, run, "running").await;

    let busy = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerReset { computer },
    )
    .await;
    match busy {
        Err((ErrorCode::Conflict, message)) => {
            assert!(message.contains("run in progress"), "{message}")
        }
        other => panic!("a busy Hosted Computer is not reset: {other:?}"),
    }

    gates[0].open();
    wait_run(&mut socket, run).await;
    let reset = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerReset { computer },
    )
    .await;
    assert_eq!(reset["computer"], json!(computer));

    socket.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_defaults_to_hosted_and_takes_choices() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    // No Local Computer: the default is a fresh Hosted Computer, and the
    // Local choice names the command that makes one.
    let hosted = command(&mut socket, Id::new(), add_bot("First", None)).await;
    assert_eq!(hosted["computer"]["kind"], "hosted");
    let missing = try_command(
        &mut socket,
        Id::new(),
        add_bot_on("Local", Some(BotComputer::Local)),
    )
    .await;
    match missing {
        Err((ErrorCode::InvalidArgument, message)) => assert!(
            message.contains("there is no Local Computer; run `neha computer pair`"),
            "{message}"
        ),
        other => panic!("a missing Local Computer is named: {other:?}"),
    }

    // Pairing a machine does not change the default: an unnamed Bot
    // joins the owner's shared Space Computer. Choosing Local stays
    // explicit.
    let (computer, _machine) = paired_computer(&mut socket, &running).await;
    let default = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    assert_eq!(default["computer"]["kind"], "hosted");
    assert_eq!(default["computer"]["space"], true);
    assert_ne!(default["computer"]["id"], json!(computer));
    let second_default = command(&mut socket, Id::new(), add_bot("Second", None)).await;
    assert_eq!(
        second_default["computer"]["id"], default["computer"]["id"],
        "default Hosted Bots share the Space Computer"
    );
    let explicit = command(
        &mut socket,
        Id::new(),
        add_bot_on("Explicit", Some(BotComputer::Local)),
    )
    .await;
    assert_eq!(explicit["computer"]["id"], json!(computer));
    let named = command(&mut socket, Id::new(), add_bot("Named", Some(computer))).await;
    assert_eq!(named["computer"]["id"], json!(computer));

    // An explicit Hosted Computer is exclusive to one Bot.
    let own = command(
        &mut socket,
        Id::new(),
        add_bot_on("Own", Some(BotComputer::Hosted)),
    )
    .await;
    assert_eq!(own["computer"]["kind"], "hosted");
    assert_eq!(own["computer"]["sharing"], "exclusive");
    let hosted_id: Id = serde_json::from_value(own["computer"]["id"].clone()).unwrap();
    let rejected = try_command(&mut socket, Id::new(), add_bot("Join", Some(hosted_id))).await;
    match rejected {
        Err((ErrorCode::InvalidArgument, message)) => assert!(
            message.contains("exclusive and already has a Bot"),
            "{message}"
        ),
        other => panic!("a Bot cannot join an exclusive Computer: {other:?}"),
    }

    let views = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let views = views.as_array().unwrap();
    assert!(views.iter().any(|view| view["kind"] == "local"));
    assert!(views.iter().any(|view| view["kind"] == "hosted"));
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_computer_takes_several_bots() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Build Box".to_owned(),
            sharing: ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    assert_eq!(created["sharing"], "shared");

    let first = command(&mut socket, Id::new(), add_bot("First", Some(computer))).await;
    let second = command(&mut socket, Id::new(), add_bot("Second", Some(computer))).await;
    assert_eq!(first["computer"]["id"], json!(computer));
    assert_eq!(second["computer"]["id"], json!(computer));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exclusive_computer_can_be_made_shared() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Private Box".to_owned(),
            sharing: ComputerSharing::Exclusive,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    command(&mut socket, Id::new(), add_bot("First", Some(computer))).await;
    let refused = try_command(&mut socket, Id::new(), add_bot("Second", Some(computer))).await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "an exclusive Computer refuses a second Bot: {refused:?}"
    );

    let shared = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer,
            sharing: ComputerSharing::Shared,
        }),
    )
    .await;
    assert_eq!(shared["sharing"], "shared");
    command(&mut socket, Id::new(), add_bot("Second", Some(computer))).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_space_computer_stays_shared() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(&mut socket, Id::new(), add_bot("Scout", None)).await;
    let computer: Id = serde_json::from_value(created["computer"]["id"].clone()).unwrap();
    assert_eq!(created["computer"]["space"], true);
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer,
            sharing: ComputerSharing::Exclusive,
        }),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "the Space Computer cannot be made exclusive: {refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reset_clears_every_bot_on_a_shared_computer() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Shared Box".to_owned(),
            sharing: ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    let first = command(&mut socket, Id::new(), add_bot("First", Some(computer))).await;
    let second = command(&mut socket, Id::new(), add_bot("Second", Some(computer))).await;
    let first_id: Id = serde_json::from_value(first["bot"]["id"].clone()).unwrap();
    let second_id: Id = serde_json::from_value(second["bot"]["id"].clone()).unwrap();
    let first_dir = hosted_workspace(&running, computer, first_id);
    let second_dir = hosted_workspace(&running, computer, second_id);
    std::fs::create_dir_all(&first_dir).unwrap();
    std::fs::create_dir_all(&second_dir).unwrap();
    std::fs::write(first_dir.join("first.txt"), "first").unwrap();
    std::fs::write(second_dir.join("second.txt"), "second").unwrap();
    let shared_dir = first_dir.parent().unwrap().join("shared");
    std::fs::create_dir_all(&shared_dir).unwrap();
    std::fs::write(shared_dir.join("intermediate.txt"), "shared").unwrap();

    command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerReset { computer },
    )
    .await;

    assert!(!first_dir.exists());
    assert!(!second_dir.exists());
    assert!(
        running
            .server_home()
            .join("workspaces")
            .join(computer.to_string())
            .is_dir()
    );
    assert!(
        shared_dir.is_dir(),
        "a reset recreates the shared directory"
    );
    assert_eq!(
        std::fs::read_dir(&shared_dir).unwrap().count(),
        0,
        "the recreated directory is empty"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_bot_moves_to_another_hosted_computer() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let first = command(
        &mut socket,
        Id::new(),
        add_bot_on("First", Some(BotComputer::Hosted)),
    )
    .await;
    let bot: Id = serde_json::from_value(first["bot"]["id"].clone()).unwrap();
    let target = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Move Target".to_owned(),
            sharing: ComputerSharing::Shared,
        }),
    )
    .await;
    let target: Id = serde_json::from_value(target["id"].clone()).unwrap();

    let moved = command(
        &mut socket,
        Id::new(),
        CommandCall::BotMove {
            bot,
            computer: target,
        },
    )
    .await;
    assert_eq!(moved["bot"]["id"], json!(bot));
    assert_eq!(moved["to"]["id"], json!(target));
    assert_eq!(moved["from"]["id"], first["computer"]["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_computer_with_two_bots_cannot_become_exclusive() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let created = command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerCreate(ComputerCreate {
            name: "Shared Box".to_owned(),
            sharing: ComputerSharing::Shared,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(created["id"].clone()).unwrap();
    command(&mut socket, Id::new(), add_bot("First", Some(computer))).await;
    command(&mut socket, Id::new(), add_bot("Second", Some(computer))).await;
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::ComputerUpdate(ComputerUpdate {
            computer,
            sharing: ComputerSharing::Exclusive,
        }),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "a shared Computer with two Bots cannot become exclusive: {refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_record_with_old_computer_kinds_replays() {
    let (dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let owner: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let old_local = Id::new();
    let old_hosted = Id::new();
    running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "an old record",
            vec![
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": old_local,
                        "owner": owner,
                        "kind": "real",
                        "workspace": "/home/ada/neha",
                    }),
                ),
                EventDraft::new(
                    EventKind::ComputerCreated,
                    Author::User(owner),
                    json!({
                        "computer": old_hosted,
                        "owner": owner,
                        "kind": "managed",
                        "workspace": "/space/workspace",
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    running.shutdown().await;

    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    let token = sign_in(&restarted, "Ada").await;
    let mut socket = open_socket(&restarted, &token).await;
    let views = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let views = views.as_array().unwrap();
    assert!(
        views
            .iter()
            .any(|view| view["id"] == json!(old_local) && view["kind"] == "local")
    );
    assert!(
        views
            .iter()
            .any(|view| view["id"] == json!(old_hosted) && view["kind"] == "hosted")
    );
    let named = command(&mut socket, Id::new(), add_bot("Scout", Some(old_local))).await;
    assert_eq!(named["computer"]["id"], json!(old_local));
    assert_eq!(named["computer"]["kind"], "local");
    socket.close(None).await.unwrap();
    restarted.shutdown().await;
}
