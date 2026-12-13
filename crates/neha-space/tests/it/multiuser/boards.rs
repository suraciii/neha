//! Standalone Board permissions through the real command socket.

use super::*;
use neha::record::{GroupPrincipal, GroupRole, NotificationScope};

fn create(users: Vec<Id>, bots: Vec<Id>) -> CommandCall {
    CommandCall::BoardCreate {
        name: "Launch notes".to_owned(),
        users,
        bots,
        claimants: Vec::new(),
        tags: Vec::new(),
        public: false,
    }
}

fn read(board: Id) -> CommandCall {
    CommandCall::ConversationRead {
        conversation: board,
        from: None,
        thread: None,
    }
}

fn id(value: &Value) -> Id {
    serde_json::from_value(value.clone()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn attaching_a_standalone_board_does_not_grant_group_readers_access() {
    let (mut fixture, mut outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let board = id(&command(&mut fixture.owner, create(vec![], vec![])).await["board"]);
    crate::legacy_attachment(&fixture.running, fixture.group, board).await;
    let view = command(&mut fixture.owner, CommandCall::BoardShow { board }).await;
    assert_eq!(view["standalone"], true);
    assert_eq!(view["members"][0]["role"], "manage");
    assert_eq!(view["members"][0]["member"]["id"], json!(fixture.owner_id));
    for socket in [&mut fixture.member, &mut outsider] {
        assert_eq!(
            command(socket, CommandCall::BoardList { archived: false }).await,
            json!([])
        );
        assert_eq!(
            try_command(socket, CommandCall::BoardShow { board })
                .await
                .unwrap_err()
                .0,
            ErrorCode::NotFound
        );
        assert!(try_command(socket, read(board)).await.is_err());
    }
    let principal = GroupPrincipal::User {
        id: fixture.member_id,
    };
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantSet {
            board,
            principal,
            role: GroupRole::Read,
        },
    )
    .await;
    assert_eq!(command(&mut fixture.member, read(board)).await, json!([]));
    assert!(
        try_command(
            &mut fixture.member,
            CommandCall::MessageSend(group_message(board, "not allowed"))
        )
        .await
        .is_err()
    );
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantSet {
            board,
            principal,
            role: GroupRole::Post,
        },
    )
    .await;
    let root = group_send(
        &mut fixture.member,
        group_message(board, "ready for review"),
    )
    .await;
    let thread = id(&root["message"]);
    let mut reply = group_message(board, "done");
    reply.reply_to = Some(thread);
    group_send(&mut fixture.owner, reply).await;
    let history = command(&mut fixture.member, read(board)).await;
    assert_eq!(history[0]["thread_id"], json!(thread));
    assert_eq!(history[1]["thread_id"], json!(thread));
    let threads = command(
        &mut fixture.member,
        CommandCall::GroupThreadsList { group: board },
    )
    .await;
    assert_eq!(threads[0]["thread"]["reply_count"], 1);
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantRevoke { board, principal },
    )
    .await;
    assert!(try_command(&mut fixture.member, read(board)).await.is_err());
    assert!(
        try_command(&mut fixture.member, CommandCall::BoardOutputs { board })
            .await
            .is_err()
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn private_board_canvas_is_revisioned_and_archive_is_read_only_even_for_its_owner() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let board = id(&command(&mut fixture.member, create(vec![], vec![])).await["board"]);
    assert_eq!(
        command(
            &mut fixture.owner,
            CommandCall::BoardList { archived: false }
        )
        .await,
        json!([])
    );
    assert!(
        try_command(&mut fixture.owner, CommandCall::BoardShow { board })
            .await
            .is_err()
    );
    let save = |revision| CommandCall::BoardCanvasSave {
        board,
        doc: "Overview".to_owned(),
        expected_revision: revision,
        content: "ready to ship".to_owned(),
    };
    let saved = command(&mut fixture.member, save(0)).await;
    assert_eq!(saved["revision"], 1);
    let conflict = try_command(&mut fixture.member, save(0)).await.unwrap_err();
    assert_eq!(conflict.0, ErrorCode::Conflict);
    assert!(conflict.1.contains("revision 1"));
    let docs = command(
        &mut fixture.member,
        CommandCall::BoardCanvasRead { board, doc: None },
    )
    .await;
    assert_eq!(docs[0]["doc"], "Overview");
    assert_eq!(docs[0]["revision"], 1);
    assert!(docs[0].get("content").is_none());
    let mute = NotificationScope::Board { board };
    let mut subscriber = open_socket_with_capabilities(
        &fixture.running,
        &fixture.member_token,
        vec![neha::surface::NOTIFICATION_MUTE_CAPABILITY.to_owned()],
    )
    .await;
    command(
        &mut subscriber,
        CommandCall::NotificationMute {
            scope: mute,
            muted: true,
        },
    )
    .await;
    let mutes = command(&mut subscriber, CommandCall::NotificationList).await;
    drop(subscriber);
    assert!(
        mutes["mutes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["scope"] == json!(mute))
    );
    let shared = GroupPrincipal::User {
        id: fixture.owner_id,
    };
    command(
        &mut fixture.member,
        CommandCall::BoardGrantSet {
            board,
            principal: shared,
            role: GroupRole::Read,
        },
    )
    .await;
    command(
        &mut fixture.member,
        CommandCall::BoardArchive {
            board,
            archived: true,
        },
    )
    .await;
    assert!(try_command(&mut fixture.member, save(1)).await.is_err());
    assert!(
        try_command(
            &mut fixture.member,
            CommandCall::MessageSend(group_message(board, "blocked"))
        )
        .await
        .is_err()
    );
    assert_eq!(command(&mut fixture.member, read(board)).await, json!([]));
    // An archived Board still lets its manager revoke a Grant and rename it:
    // neither writes Board content, and revoking a leaked Grant is urgent.
    command(
        &mut fixture.member,
        CommandCall::BoardGrantRevoke {
            board,
            principal: shared,
        },
    )
    .await;
    assert!(
        try_command(&mut fixture.owner, read(board)).await.is_err(),
        "the revoked reader loses the archived Board at once"
    );
    command(
        &mut fixture.member,
        CommandCall::BoardUpdate {
            board,
            name: Some("Archived launch".to_owned()),
            claimants: None,
            tags: None,
        },
    )
    .await;
    assert_eq!(
        command(&mut fixture.member, CommandCall::BoardShow { board }).await["name"],
        json!("Archived launch")
    );
    let doc = command(
        &mut fixture.member,
        CommandCall::BoardCanvasRead {
            board,
            doc: Some("overview".to_owned()),
        },
    )
    .await;
    assert_eq!(doc["content"], "ready to ship");
    assert_eq!(
        command(
            &mut fixture.member,
            CommandCall::BoardList { archived: false }
        )
        .await,
        json!([])
    );
    let archived = command(
        &mut fixture.member,
        CommandCall::BoardList { archived: true },
    )
    .await;
    assert_eq!(archived[0]["board"], json!(board));
    assert_eq!(archived[0]["canvas_present"], true);
    assert!(!archived.to_string().contains("ready to ship"));
    assert!(
        group_search(&mut fixture.member, "ready to ship", false)
            .await
            .to_string()
            .contains(&board.to_string())
    );
    assert!(
        !group_search(&mut fixture.owner, "ready to ship", false)
            .await
            .to_string()
            .contains(&board.to_string())
    );
    command(
        &mut fixture.member,
        CommandCall::BoardArchive {
            board,
            archived: false,
        },
    )
    .await;
    assert_eq!(command(&mut fixture.member, save(1)).await["revision"], 2);
    command(&mut fixture.member, CommandCall::BoardDelete { board }).await;
    assert!(try_command(&mut fixture.member, read(board)).await.is_err());
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_public_board_needs_both_user_post_and_bot_access_to_write_memory() {
    let (mut fixture, mut outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let bot = fixture.bots[0];
    let board = id(&command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            name: "Public notes".to_owned(),
            users: Vec::new(),
            bots: vec![bot],
            claimants: Vec::new(),
            tags: Vec::new(),
            public: true,
        },
    )
    .await["board"]);
    assert!(
        command(&mut outsider, CommandCall::ConversationList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["kind"] == "board" && entry["board"] == json!(board))
    );
    let save = || CommandCall::MemorySave {
        bot,
        scope: neha::memory::MemoryScope::Board,
        scope_id: Some(board),
        kind: neha::memory::MemoryKind::Note,
        text: "Board notes".to_owned(),
        replaces: None,
    };
    assert!(try_command(&mut fixture.member, save()).await.is_err());
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantSet {
            board,
            principal: GroupPrincipal::User {
                id: fixture.member_id,
            },
            role: GroupRole::Post,
        },
    )
    .await;
    let saved = command(&mut fixture.member, save()).await;
    assert_eq!(saved["scope"], "board");
    assert_eq!(saved["scope_id"], json!(board));
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantRevoke {
            board,
            principal: GroupPrincipal::Bot { id: bot },
        },
    )
    .await;
    assert!(try_command(&mut fixture.member, save()).await.is_err());
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn promoting_to_a_board_writes_a_new_root_and_preserves_the_source_group() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let board =
        id(&command(&mut fixture.owner, create(vec![fixture.member_id], vec![])).await["board"]);
    let source = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "promotion root"),
    )
    .await;
    let message = id(&source["message"]);
    let before = group_history(&mut fixture).await;
    let promoted = command(
        &mut fixture.member,
        CommandCall::TaskPromote {
            message,
            board: Some(board),
            assignee: None,
            tags: vec![],
            needs: vec![],
        },
    )
    .await;
    assert_ne!(promoted["message"], json!(message));
    assert_eq!(before, group_history(&mut fixture).await);
    let history = command(&mut fixture.member, read(board)).await;
    assert_eq!(history[0]["text"], "promotion root");
    assert_eq!(history[0]["card"]["kind"], "promotion");
    assert_eq!(
        history[0]["card"]["input"],
        json!({"group": fixture.group, "message": message})
    );
    let tasks = command(
        &mut fixture.member,
        CommandCall::TaskList {
            group: None,
            board: Some(board),
        },
    )
    .await;
    assert_eq!(tasks[0]["group"], json!(board));
    assert_eq!(tasks[0]["root_message"], promoted["message"]);
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let created = events
        .iter()
        .find(|event| {
            event.kind == EventKind::TaskCreated && event.data["task"] == promoted["task"]
        })
        .unwrap();
    assert_eq!(created.data["source_group"], json!(fixture.group));
    assert_eq!(created.data["source_message"], json!(message));
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_member_edits_the_board_canvas() {
    let (mut fixture, mut outsider) = group_fixture(&[], Vec::new()).await;
    let board = id(&command(&mut fixture.member, create(vec![], vec![])).await["board"]);
    command(
        &mut fixture.member,
        CommandCall::BoardGrantSet {
            board,
            principal: GroupPrincipal::User {
                id: fixture.owner_id,
            },
            role: GroupRole::Post,
        },
    )
    .await;
    let save = |revision: u64| CommandCall::BoardCanvasSave {
        board,
        doc: "Overview".to_owned(),
        expected_revision: revision,
        content: "Plan".to_owned(),
    };
    let saved = command(&mut fixture.owner, save(0)).await;
    assert_eq!(saved["revision"], 1);
    assert!(
        try_command(&mut outsider, save(1)).await.is_err(),
        "a User without a Board Grant writes no Canvas"
    );
    let saved = command(&mut fixture.member, save(1)).await;
    assert_eq!(saved["revision"], 2);
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_bot_thread_reply_is_not_promoted_to_a_board_task() {
    let (mut fixture, _outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Text("bot reply".to_owned())]).await;
    let bot = fixture.bots[0];
    let board = id(&command(&mut fixture.owner, create(vec![], vec![bot])).await["board"]);
    let mut root = group_message(fixture.group, "thread root");
    root.mentions = vec![bot];
    let sent = group_send(&mut fixture.owner, root).await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;
    let history = command(&mut fixture.owner, read(fixture.group)).await;
    let reply = history
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["text"] == json!("bot reply"))
        .expect("the Bot replied in the Board Thread");
    assert!(
        reply["reply_to"].is_null(),
        "the Bot's reply names no parent Message"
    );
    assert_eq!(
        reply["thread_id"], history[0]["thread_id"],
        "the reply belongs to the Thread Root"
    );
    let reply = id(&reply["id"]);
    let refused = try_command(
        &mut fixture.owner,
        CommandCall::TaskPromote {
            message: reply,
            board: Some(board),
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await;
    assert!(
        refused.is_err(),
        "a non-root Thread Message cannot become a Task"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_removes_its_bot_from_a_board_it_does_not_manage() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let bot = fixture.bots[0];
    let board = id(&command(
        &mut fixture.member,
        CommandCall::BoardCreate {
            name: "Launch notes".to_owned(),
            users: Vec::new(),
            bots: vec![bot],
            claimants: vec![bot],
            tags: Vec::new(),
            public: false,
        },
    )
    .await["board"]);
    // The member manages the Board; the owner owns the Bot and deletes it.
    command(&mut fixture.owner, CommandCall::BotDelete { bot }).await;
    let view = command(&mut fixture.member, CommandCall::BoardShow { board }).await;
    assert!(
        !view["claimants"].as_array().unwrap().contains(&json!(bot)),
        "the deleted Bot leaves the claimant list"
    );
    assert!(
        !view["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|grant| grant["member"]["id"] == json!(bot)),
        "the deleted Bot loses its Grant"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_reader_learns_a_page_left_the_board_live() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let bot = fixture.bots[0];
    // The owner may post on the Board so the Bot can author a Page there.
    let board = id(&command(
        &mut fixture.member,
        create(vec![fixture.owner_id], vec![bot]),
    )
    .await["board"]);
    let (page_token, page_run) = delete_bot_token(&fixture, bot, board, Id::new());
    let saved: Value = reqwest::Client::new()
        .post(format!("{}/api/bot/pages", fixture.running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", "Board notes".to_owned()),
        ])
        .bearer_auth(&page_token)
        .body("<h1>Board notes</h1>")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page: Id = serde_json::from_value(saved["page"].clone()).unwrap();
    fixture.running.finish_run_for_test(page_run);

    // The Board Owner follows Page events live.
    let mut reader = open_socket_with_capabilities(
        &fixture.running,
        &fixture.member_token,
        vec![neha::surface::PAGE_CAPABILITY.to_owned()],
    )
    .await;
    reader
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: false,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { .. } =
        next_frame(&mut reader, Some(std::time::Duration::from_secs(10))).await
    else {
        panic!("a subscriber starts with a snapshot");
    };

    // The Page owner moves the Page from the Board to Private.
    command(
        &mut fixture.owner,
        CommandCall::PageSharing {
            page,
            access: neha::record::PageAccess::OwnerOnly,
        },
    )
    .await;
    let changed = wait_event(&mut reader, EventKind::PageAccessChanged).await;
    assert_eq!(changed["page"], json!(page));
    assert_eq!(changed["previous"], json!({"kind": "board"}));
    assert_eq!(changed["access"], json!({"kind": "owner_only"}));
    reader.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bot_file_download_follows_board_grants_not_global_bot_access() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let bot = fixture.bots[0];
    // Keep the Bot OwnerOnly globally, but grant it Post on a shared Board
    // where Member also holds Post.
    command(
        &mut fixture.owner,
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot,
            access: neha::record::BotAccess::OwnerOnly,
        }),
    )
    .await;
    let board = id(&command(
        &mut fixture.owner,
        create(vec![fixture.member_id], vec![bot]),
    )
    .await["board"]);
    let uploaded = delete_upload(
        &fixture,
        &fixture.owner_token,
        board,
        "spec.txt",
        b"board attachment bytes",
    )
    .await;
    let file_id = id(&uploaded["id"]);
    let run = fixture
        .running
        .queue_run_for_test(bot, board, fixture.member_id);
    let token = fixture
        .running
        .issue_bot_token_for_test(neha_space::state::BotToken {
            subagent: None,
            bot,
            chat: board,
            run,
            acting: fixture.member_id,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        });
    let client = reqwest::Client::new();
    let url = format!("{}/api/bot/files/{file_id}", fixture.running.url());
    let ok = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(
        ok.status(),
        reqwest::StatusCode::OK,
        "an OwnerOnly Bot on a shared Board must download Board Files for a non-owner acting User"
    );
    assert_eq!(ok.bytes().await.unwrap(), &b"board attachment bytes"[..]);

    // Revoking the acting User's Board Grant mid-Run must refuse further downloads.
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantRevoke {
            board,
            principal: GroupPrincipal::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    let denied = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(
        denied.status(),
        reqwest::StatusCode::NOT_FOUND,
        "revoking a User's Board Grant mid-Run must refuse bot_file_download"
    );
    fixture.running.finish_run_for_test(run);
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_task_cancel_revoked_bot_claimant_promote_oracle_and_board_tombstone() {
    let (mut fixture, mut outsider) = group_fixture(&["Scout", "Worker"], Vec::new()).await;
    let bot = fixture.bots[0];
    let other_bot = fixture.bots[1];
    let board = id(&command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            name: "Audit".to_owned(),
            users: Vec::new(),
            bots: vec![bot],
            claimants: vec![bot],
            tags: Vec::new(),
            public: false,
        },
    )
    .await["board"]);

    // 1. Revoking a Bot's Board Grant strips it from board.claimants too.
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantRevoke {
            board,
            principal: GroupPrincipal::Bot { id: bot },
        },
    )
    .await;
    let view = command(&mut fixture.owner, CommandCall::BoardShow { board }).await;
    assert_eq!(
        view["claimants"],
        json!([]),
        "revoking a Bot Grant must also clear the Bot from claimants"
    );

    // 2. Re-grant the Bot and verify BotDelete records a tombstone on the Board.
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantSet {
            board,
            principal: GroupPrincipal::Bot { id: bot },
            role: GroupRole::Post,
        },
    )
    .await;
    command(&mut fixture.owner, CommandCall::BotDelete { bot }).await;
    let view = command(&mut fixture.owner, CommandCall::BoardShow { board }).await;
    assert_eq!(
        view["deleted_bots"],
        json!([{"bot": bot, "name": "Scout"}]),
        "deleting a Board Bot must leave a tombstone on the Board"
    );

    // 3. A Failed Task can be canceled into Canceled. With an empty scripted
    // provider, assigning the Task to `other_bot` causes the real Run to fail
    // naturally through the server and commit reactor.
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantSet {
            board,
            principal: GroupPrincipal::Bot { id: other_bot },
            role: GroupRole::Post,
        },
    )
    .await;
    let created = command(
        &mut fixture.owner,
        CommandCall::TaskCreate {
            group: board,
            text: "broken task".to_owned(),
            assignee: Some(other_bot),
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await;
    let task = id(&created["task"]);
    for _ in 0..500 {
        let shown = command(&mut fixture.owner, CommandCall::TaskShow { task }).await;
        if shown["state"] == json!("failed") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        command(&mut fixture.owner, CommandCall::TaskShow { task }).await["state"],
        json!("failed")
    );
    command(&mut fixture.owner, CommandCall::TaskCancel { task }).await;
    assert_eq!(
        command(&mut fixture.owner, CommandCall::TaskShow { task }).await["state"],
        json!("canceled")
    );

    // 4. task_promote checks Group read access BEFORE revealing reply/root status.
    let group_root = id(&group_send(
        &mut fixture.owner,
        group_message(fixture.group, "secret root"),
    )
    .await["message"]);
    let mut reply = group_message(fixture.group, "secret reply");
    reply.reply_to = Some(group_root);
    let group_reply = id(&group_send(&mut fixture.owner, reply).await["message"]);
    let outsider_err = try_command(
        &mut outsider,
        CommandCall::TaskPromote {
            message: group_reply,
            board: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        outsider_err.0,
        ErrorCode::NotFound,
        "an unauthorized caller must receive NotFound before learning reply/root status: {outsider_err:?}"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn member_leave_deletes_solo_board_and_its_pages_while_keeping_shared_board() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let bot = fixture.bots[0];
    // Member owns a private solo Board and a shared Board (shared with Space Owner).
    let solo_board = id(&command(&mut fixture.member, create(vec![], vec![bot])).await["board"]);
    let shared_board = id(&command(
        &mut fixture.member,
        create(vec![fixture.owner_id], vec![bot]),
    )
    .await["board"]);

    // Create one PageAccess::Board Page on each Board owned by Member.
    let save_page = |board: Id, title: &str| {
        let running = &fixture.running;
        let member_id = fixture.member_id;
        let run = running.queue_run_for_test(bot, board, member_id);
        let token = running.issue_bot_token_for_test(neha_space::state::BotToken {
            subagent: None,
            bot,
            chat: board,
            run,
            acting: member_id,
            expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        });
        let url = format!("{}/api/bot/pages", running.url());
        let title = title.to_owned();
        async move {
            let saved: Value = reqwest::Client::new()
                .post(url)
                .query(&[("command", Id::new().to_string()), ("title", title)])
                .bearer_auth(&token)
                .body("<h1>Secret</h1>")
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            (id(&saved["page"]), run)
        }
    };
    let (solo_page, solo_run) = save_page(solo_board, "Private Solo Output").await;
    fixture.running.finish_run_for_test(solo_run);
    let (shared_page, shared_run) = save_page(shared_board, "Shared Team Output").await;
    fixture.running.finish_run_for_test(shared_run);

    // Check departure_impact_for_state counts before leaving.
    {
        let state = fixture.running.test_fields().state.read().unwrap();
        let impact = neha_space::test_support::server::departure_impact(&state, fixture.member_id);
        assert_eq!(
            impact.private_pages_deleted, 1,
            "solo Board Page must count as private_pages_deleted: {impact:?}"
        );
        assert_eq!(
            impact.shared_pages_to_archive, 1,
            "shared Board Page must count as shared_pages_to_archive: {impact:?}"
        );
        assert_eq!(
            impact.groups_needing_successor, 1,
            "shared standalone Board (and not solo Board) must count in groups_needing_successor: {impact:?}"
        );
    }

    let leaving = neha_space::identity::Account {
        id: fixture.member_id,
        display_name: "Member".to_owned(),
        role: neha::role::Role::Member,
        is_admin: false,
    };
    neha_space::test_support::server::remove_account(&fixture.running, &leaving, 1)
        .await
        .unwrap();

    // Solo Board and its Page must be deleted (never transferred to Space Owner).
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::BoardShow { board: solo_board }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::PageShow { page: solo_page }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );

    // Shared Board transfers cleanly to Space Owner (with its Post row promoted
    // to Manage), and its Page survives as a read-only archive owned by Owner.
    let kept = command(
        &mut fixture.owner,
        CommandCall::BoardShow {
            board: shared_board,
        },
    )
    .await;
    assert_eq!(kept["owner"], json!(fixture.owner_id));
    let owner_rows: Vec<&Value> = kept["members"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["member"]["id"] == json!(fixture.owner_id))
        .collect();
    assert_eq!(owner_rows.len(), 1);
    assert_eq!(owner_rows[0]["role"], json!("manage"));
    let kept_page = command(
        &mut fixture.owner,
        CommandCall::PageShow { page: shared_page },
    )
    .await;
    assert_eq!(kept_page["owner"], json!(fixture.owner_id));
    assert_eq!(kept_page["read_only"], json!(true));

    fixture.close().await;
}
