//! Bot sharing, file uploads, membership leaving/removal and Bot deletion.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_member_saves_and_edits_a_private_memory_entry() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _, _) = owner_socket(&running, &invite).await;
    let (mut member, _, _) = member_socket(&running, "Eve").await;
    let created = try_command(
        &mut owner,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "PrivateScout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .unwrap_or_else(|error| panic!("bot create failed: {error:?}"));
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    try_command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Everyone,
        }),
    )
    .await
    .unwrap_or_else(|error| panic!("bot sharing failed: {error:?}"));
    let opened = try_command(&mut member, CommandCall::ChatOpen { bot })
        .await
        .unwrap_or_else(|error| panic!("chat open failed: {error:?}"));
    let chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();

    let saved = try_command(
        &mut member,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::User,
            scope_id: None,
            text: "Keep my notes private.".to_owned(),
            replaces: None,
        },
    )
    .await
    .unwrap_or_else(|error| panic!("private save failed: {error:?}"));
    let memory: Id = serde_json::from_value(saved["memory"].clone()).unwrap();
    assert_eq!(saved["scope"], "user");
    assert_eq!(saved["scope_id"], json!(chat));

    // The same text under a new command id is a successful no-op that names
    // the existing entry, not an error.
    let unchanged = command(
        &mut member,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::User,
            scope_id: None,
            text: "Keep my notes private.".to_owned(),
            replaces: None,
        },
    )
    .await;
    assert_eq!(unchanged["memory"], json!(memory));

    let edited = command(
        &mut member,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::User,
            scope_id: Some(chat),
            text: "Keep my notes private and concise.".to_owned(),
            replaces: Some(memory),
        },
    )
    .await;
    let edited_memory: Id = serde_json::from_value(edited["memory"].clone()).unwrap();
    assert_eq!(edited["replaced"], json!([memory]));
    let listed = command(&mut member, CommandCall::MemoryList { bot }).await;
    assert!(
        listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["memory"] == json!(edited_memory)
                && entry["text"] == "Keep my notes private and concise.")
    );
    let noop = Id::new();
    let first = try_command_with_id(
        &mut member,
        noop,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::User,
            scope_id: Some(chat),
            text: "Keep my notes private and concise.".to_owned(),
            replaces: None,
        },
    )
    .await
    .expect("a same-text save is a no-op");
    let second = try_command_with_id(
        &mut member,
        noop,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::User,
            scope_id: Some(chat),
            text: "Keep my notes private and concise.".to_owned(),
            replaces: None,
        },
    )
    .await
    .expect("the recorded no-op replays");
    assert_eq!(first, second);
    assert_eq!(first["memory"], json!(edited_memory));

    let empty = try_command(
        &mut member,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Note,
            scope: neha::memory::MemoryScope::User,
            scope_id: None,
            text: "  ".to_owned(),
            replaces: None,
        },
    )
    .await;
    assert_eq!(empty.unwrap_err().0, ErrorCode::InvalidArgument);

    let owner_scope = try_command(
        &mut member,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::Owner,
            scope_id: None,
            text: "Not mine.".to_owned(),
            replaces: None,
        },
    )
    .await;
    assert_eq!(owner_scope.unwrap_err().0, ErrorCode::Forbidden);

    let oversized = try_command(
        &mut member,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::User,
            scope_id: Some(chat),
            text: "x".repeat(neha::memory::MAX_RULE_CHARS + 1),
            replaces: None,
        },
    )
    .await;
    assert_eq!(oversized.unwrap_err().0, ErrorCode::InvalidArgument);
    let after = command(&mut member, CommandCall::MemoryList { bot }).await;
    assert!(
        after["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["memory"] == json!(edited_memory)),
        "a refused write leaves the existing entry"
    );

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_changes_its_picture_and_a_member_cannot() {
    use neha::surface::{BotPicture, BotPictureColour, BotResponseMode};

    let (_dir, running, invite) = running().await;
    let (mut owner, _, _) = owner_socket(&running, &invite).await;
    let (mut member, _, _) = member_socket(&running, "Eve").await;
    let (bot, _) = bot_of(&mut owner, "Scout").await;
    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;

    let picture = BotPicture::Dice {
        colour: BotPictureColour::Cyan,
        value: 7,
    };
    let request = |picture, response_mode| {
        CommandCall::BotUpdate(neha::surface::BotUpdate {
            description: None,
            clear_description: false,
            bot,
            picture,
            name: None,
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
            reset_model: false,
            reset_thinking: false,
            response_mode,

            instructions: None,
            clear_instructions: false,
            computer: None,
        })
    };
    let update = |picture| request(picture, None);
    let changed = command(&mut owner, update(Some(picture))).await;
    assert_eq!(
        changed["picture"],
        json!({"engine": "dice", "colour": "cyan", "value": 7})
    );
    let shown = command(&mut member, CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["picture"], changed["picture"]);

    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(
        &mut member,
        update(Some(BotPicture::Dice {
            colour: BotPictureColour::Cyan,
            value: 0,
        })),
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::NotFound, _))),
        "a non-owner is refused before picture validation: {refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );

    let before = running.test_fields().store.last_seq().await.unwrap();
    let refused = try_command(&mut member, update(Some(picture))).await;
    assert!(
        matches!(refused, Err((ErrorCode::NotFound, _))),
        "a member cannot change the picture: {refused:?}"
    );
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before
    );

    for value in [0, 21] {
        let refused = try_command(
            &mut owner,
            update(Some(BotPicture::Dice {
                colour: BotPictureColour::Cyan,
                value,
            })),
        )
        .await;
        assert!(
            matches!(refused, Err((ErrorCode::InvalidArgument, ref message)) if message.contains("picture") && message.contains("1 through 20")),
            "a d20 result of {value} is refused: {refused:?}"
        );
    }

    let before = running.test_fields().store.last_seq().await.unwrap();
    let unchanged = command(&mut owner, update(Some(picture))).await;
    assert_eq!(unchanged["picture"], changed["picture"]);
    assert_eq!(
        running.test_fields().store.last_seq().await.unwrap(),
        before,
        "the same picture writes no event"
    );

    let before = running.test_fields().store.last_seq().await.unwrap();
    let mixed = command(
        &mut owner,
        request(Some(picture), Some(BotResponseMode::All)),
    )
    .await;
    assert_eq!(mixed["response_mode"], json!("all"));
    let events = running
        .test_fields()
        .store
        .events_from(before, 100_000)
        .await
        .unwrap()
        .events;
    let updated = events
        .iter()
        .find(|event| event.kind == EventKind::BotUpdated)
        .expect("the mixed update records its other change");
    assert_eq!(updated.data["response_mode"], json!("all"));
    assert!(
        updated.data.get("picture").is_none(),
        "an unchanged picture stays out of a mixed update"
    );

    let shown = command(&mut owner, CommandCall::BotShow { bot }).await;
    assert_eq!(shown["bot"]["picture"], changed["picture"]);

    member.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_shares_it_with_a_member() {
    let (_dir, running, invite) = running().await;
    let (mut owner, owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let (mut member, member_id, member_token) = member_socket(&running, "Eve").await;
    let (bot, owner_chat) = bot_of(&mut owner, "Scout").await;
    let bot_picture =
        command(&mut owner, CommandCall::BotShow { bot }).await["bot"]["picture"].clone();

    // A Bot only its owner may use is not in another User's list, and the
    // member cannot open it, show it, or read its memory.
    assert!(
        !command(&mut member, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == json!(bot))
    );
    for refused in [
        CommandCall::BotShow { bot },
        CommandCall::ChatOpen { bot },
        CommandCall::MemoryList { bot },
    ] {
        assert_eq!(
            try_command(&mut member, refused).await.unwrap_err().0,
            ErrorCode::NotFound
        );
    }

    // The owner shares it with every User.
    let shared = command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    assert_eq!(shared["access"]["kind"], "everyone");

    // The member lists it, without the owner's file access and without a Chat.
    let listed = command(&mut member, CommandCall::BotList).await;
    let shared_row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == bot.to_string())
        .expect("the shared Bot is listed for the member");
    assert_eq!(shared_row["owner"], owner_id.to_string());
    assert!(shared_row["viewer_chat"].is_null());
    assert!(shared_row["grants"].as_array().unwrap().is_empty());
    assert_eq!(shared_row["full_access"], false);

    // The member opens their own Chat with it; opening again returns it.
    let shown = command(&mut member, CommandCall::BotShow { bot }).await;
    assert!(shown["chat"].is_null());
    let opened = command(&mut member, CommandCall::ChatOpen { bot }).await;
    let member_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    assert_eq!(opened["created"], true);
    assert_ne!(member_chat, owner_chat);
    let again = command(&mut member, CommandCall::ChatOpen { bot }).await;
    assert_eq!(again["created"], false);
    assert_eq!(again["chat"]["id"], member_chat.to_string());

    // The member's Chat list holds their Chat with the shared Bot (and not the
    // owner's Chat); the owner's holds their Chat (and not the member's Chat).
    let member_chats = command(&mut member, CommandCall::ChatList).await;
    let member_chats = member_chats.as_array().unwrap();
    assert!(
        member_chats
            .iter()
            .any(|chat| chat["id"] == member_chat.to_string())
    );
    assert!(
        !member_chats
            .iter()
            .any(|chat| chat["id"] == owner_chat.to_string())
    );
    let owner_chats = command(&mut owner, CommandCall::ChatList).await;
    let owner_chats = owner_chats.as_array().unwrap();
    assert!(
        owner_chats
            .iter()
            .any(|chat| chat["id"] == owner_chat.to_string())
    );
    assert!(
        !owner_chats
            .iter()
            .any(|chat| chat["id"] == member_chat.to_string())
    );

    // The owner cannot read the member's Chat or its Files; the member can
    // read their own.
    for refused in [
        CommandCall::ChatRead {
            chat: member_chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
        CommandCall::FileList {
            chat: member_chat,
            before_seq: None,
            limit: None,
        },
    ] {
        assert_eq!(
            try_command(&mut owner, refused).await.unwrap_err().0,
            ErrorCode::NotFound
        );
    }
    assert!(
        command(
            &mut member,
            CommandCall::FileList {
                chat: member_chat,
                before_seq: None,
                limit: None,
            }
        )
        .await
        .as_array()
        .unwrap()
        .is_empty()
    );
    let shown = command(&mut member, CommandCall::BotShow { bot }).await;
    assert_eq!(shown["chat"]["id"], member_chat.to_string());
    assert!(
        read_messages(
            &mut member,
            CommandCall::ChatRead {
                chat: member_chat,
                from: None,
                before_seq: None,
                limit: None,
                message: None,
            },
        )
        .await
        .as_array()
        .unwrap()
        .is_empty()
    );

    let uploaded = crate::server::http_client()
        .clone()
        .post(format!("{}/api/chats/{member_chat}/files", running.url()))
        .query(&[("name", "notes.txt"), ("media_type", "text/plain")])
        .bearer_auth(&member_token)
        .body(b"read me".to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(uploaded.status(), reqwest::StatusCode::OK);
    let uploaded: Value = uploaded.json().await.unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();
    command(
        &mut member,
        CommandCall::MessageSend(MessageSend {
            chat: member_chat,
            text: "retained notes".to_owned(),
            file: Some(file),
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

    // A member cannot change the Bot's sharing or rename it.
    assert_eq!(
        try_command(
            &mut member,
            CommandCall::BotSharing(BotSharing {
                bot,
                access: BotAccess::OwnerOnly,
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        try_command(
            &mut member,
            CommandCall::BotUpdate(neha::surface::BotUpdate {
                description: None,
                clear_description: false,
                picture: None,
                bot,
                name: Some("Taken".to_owned()),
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
                reset_model: false,
                reset_thinking: false,
                response_mode: None,

                instructions: None,
                clear_instructions: false,
                computer: None,
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    // The member reads the memory entries that are theirs, and no others.
    let memory = command(&mut member, CommandCall::MemoryList { bot }).await;
    assert!(memory["entries"].as_array().unwrap().is_empty());

    // Revoking removes the Bot row but keeps the member's Chat readable.
    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    assert!(
        !command(&mut member, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == json!(bot))
    );
    assert!(
        command(&mut member, CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|chat| {
                chat["id"] == member_chat.to_string()
                    && chat["bot_name"] == "Scout"
                    && chat["bot_picture"] == bot_picture
                    && chat["bot_usable"] == false
            })
    );
    let history = read_messages(
        &mut member,
        CommandCall::ChatRead {
            chat: member_chat,
            from: None,
            before_seq: None,
            limit: None,
            message: None,
        },
    )
    .await;
    assert!(
        history
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["text"] == "retained notes")
    );
    let message_id = history
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "retained notes")
        .unwrap()["id"]
        .clone();
    let files = command(
        &mut member,
        CommandCall::FileList {
            chat: member_chat,
            before_seq: None,
            limit: None,
        },
    )
    .await;
    assert_eq!(files.as_array().unwrap().len(), 1);
    assert_eq!(files[0]["id"], file.to_string());
    let found = group_search(&mut member, "notes", true).await;
    let matches = search_kind(&found, "file").expect("the retained Chat File is searchable");
    assert_eq!(matches["results"][0]["id"], file.to_string());
    let search = |bot| {
        CommandCall::Search(neha::surface::Search {
            query: "notes".to_owned(),
            chat: None,
            bot,
            file: false,
            since: None,
            until: None,
            older: false,
            before: None,
        })
    };
    let found = command(&mut member, search(None)).await;
    assert_eq!(
        search_kind(&found, "message").expect("the retained Message is searchable")["results"][0]["id"],
        message_id
    );
    assert_eq!(
        search_kind(&found, "file").expect("the retained File is searchable")["results"][0]["id"],
        file.to_string()
    );
    let scoped = command(&mut member, search(Some(bot))).await;
    assert!(search_kind(&scoped, "message").is_some());
    assert!(search_kind(&scoped, "file").is_some());
    let bot_only = command(
        &mut member,
        CommandCall::Search(neha::surface::Search {
            query: "Scout".to_owned(),
            chat: None,
            bot: Some(bot),
            file: false,
            since: None,
            until: None,
            older: false,
            before: None,
        }),
    )
    .await;
    assert!(search_kind(&bot_only, "bot").is_none());
    let download = crate::server::http_client()
        .clone()
        .get(format!("{}/api/files/{file}", running.url()))
        .bearer_auth(&member_token)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), reqwest::StatusCode::OK);
    assert_eq!(download.bytes().await.unwrap().as_ref(), b"read me");
    let refused = try_command(
        &mut member,
        CommandCall::MessageSend(MessageSend {
            chat: member_chat,
            text: "still here".to_owned(),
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
    .await
    .unwrap_err();
    assert_eq!(refused.0, ErrorCode::Forbidden);
    assert_eq!(refused.1, "this Bot is no longer available to you");
    assert_eq!(
        try_command(&mut member, CommandCall::BotShow { bot })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        try_command(&mut member, CommandCall::ChatOpen { bot })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound
    );
    let (mut newcomer, _, _) = member_socket(&running, "New").await;
    assert!(
        !command(&mut newcomer, CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|chat| chat["bot"] == bot.to_string())
    );
    newcomer.close(None).await.unwrap();

    // Sharing it back with the member returns the same Chat.
    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Named {
                users: vec![member_id],
            },
        }),
    )
    .await;
    let listed = command(&mut member, CommandCall::BotList).await;
    let shared_row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == bot.to_string())
        .expect("the re-shared Bot is listed for the member");
    assert_eq!(shared_row["viewer_chat"], member_chat.to_string());
    let restored = command(&mut member, CommandCall::ChatList).await;
    let restored_chat = restored
        .as_array()
        .unwrap()
        .iter()
        .find(|chat| chat["id"] == member_chat.to_string())
        .expect("the member's restored Chat is listed");
    assert_eq!(restored_chat["bot_usable"], true);
    command(
        &mut member,
        CommandCall::MessageSend(MessageSend {
            chat: member_chat,
            text: "back again".to_owned(),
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
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_chat_skips_its_automation_with_the_new_reason() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Call(
                "automation_create".to_owned(),
                json!({
                    "name": "Private Chat Work",
                    "when": {"kind": "schedule", "every_seconds": 300},
                    "prompt": "check the Chat"
                }),
            ),
            GroupReply::Text("Chat work created".to_owned()),
        ],
    )
    .await;
    let bot = fixture.bots[0];
    let mut member =
        super::open_socket_with_capabilities(&fixture.running, &fixture.member_token, vec![]).await;
    let opened = command(&mut member, CommandCall::ChatOpen { bot }).await;
    let private_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    command(
        &mut member,
        CommandCall::MessageSend(MessageSend {
            chat: private_chat,
            text: "create private Automation".to_owned(),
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
    let work = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let ready = {
                let state = fixture.running.test_fields().state.read().unwrap();
                state.automation.values().find_map(|work| {
                    (work.conversation == private_chat
                        && !state.runs.values().any(|run| {
                            run.bot == bot
                                && matches!(
                                    run.status,
                                    neha_record::state::RunStatus::Queued
                                        | neha_record::state::RunStatus::Running
                                        | neha_record::state::RunStatus::Waiting
                                )
                        }))
                    .then_some(work.work)
                })
            };
            if let Some(work) = ready {
                break work;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the private Chat Automation is created");

    command(
        &mut fixture.owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    let fired = command(&mut member, CommandCall::AutomationRun { work }).await;
    assert_eq!(fired["outcome"]["kind"], "skipped");
    assert_eq!(fired["outcome"]["reason"], "bot_unavailable");
    let history = command(
        &mut member,
        CommandCall::AutomationHistory { work, limit: None },
    )
    .await;
    assert_eq!(history[0]["outcome"]["kind"], "skipped");
    assert_eq!(history[0]["outcome"]["reason"], "bot_unavailable");

    member.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sharing_change_reaches_every_members_socket() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let (mut member, _member_id, _member_token) = member_socket(&running, "Eve").await;
    subscribe(&mut member).await;
    let (bot, _owner_chat) = bot_of(&mut owner, "Scout").await;

    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    let changed = wait_event(&mut member, EventKind::BotAccessChanged).await;
    assert_eq!(changed["bot"], bot.to_string());
    assert_eq!(changed["access"]["kind"], "everyone");

    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    let changed = wait_event(&mut member, EventKind::BotAccessChanged).await;
    assert_eq!(changed["access"]["kind"], "owner_only");
}

#[tokio::test(flavor = "multi_thread")]
async fn sharing_names_only_users_of_the_space() {
    let (_dir, running, invite) = running().await;
    let (mut owner, owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let (mut member, member_id, _member_token) = member_socket(&running, "Eve").await;
    let (bot, _owner_chat) = bot_of(&mut owner, "Scout").await;

    // A User the Space does not hold cannot be named.
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::BotSharing(BotSharing {
                bot,
                access: BotAccess::Named {
                    users: vec![Id::new()],
                },
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );
    // An empty list names nobody; narrowing to the owner alone is owner_only.
    assert_eq!(
        try_command(
            &mut owner,
            CommandCall::BotSharing(BotSharing {
                bot,
                access: BotAccess::Named { users: Vec::new() },
            }),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::InvalidArgument
    );
    // A list that names only the owner narrows to nobody else, so it is
    // refused instead of recording a named access with no names.
    assert!(
        try_command(
            &mut owner,
            CommandCall::BotSharing(BotSharing {
                bot,
                access: BotAccess::Named {
                    users: vec![owner_id],
                },
            }),
        )
        .await
        .is_err()
    );
    // A named list admits the member, and naming it again changes nothing.
    let first = command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Named {
                users: vec![member_id],
            },
        }),
    )
    .await;
    assert_eq!(first["access"]["users"].as_array().unwrap().len(), 1);
    let again = command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Named {
                users: vec![member_id],
            },
        }),
    )
    .await;
    assert_eq!(again["access"], first["access"]);
    assert_eq!(
        command(&mut member, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["id"] == json!(bot))
            .count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_member_reconnecting_reads_no_chat_events() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_id, _owner_token) = owner_socket(&running, &invite).await;
    let (mut member, _member_id, member_token) = member_socket(&running, "Eve").await;
    let (bot, _owner_chat) = bot_of(&mut owner, "Scout").await;
    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    let opened = command(&mut member, CommandCall::ChatOpen { bot }).await;
    let member_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();

    // While the Bot is shared, a fresh subscription reads the member's own
    // ChatCreated and Messages.
    let mut reader = open_socket(&running, &member_token).await;
    let events = subscribe_from(&mut reader, None).await;
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::ChatCreated
                && event.data["chat"] == member_chat.to_string()),
        "the member reads their own Chat while allowed"
    );

    // After the owner revokes it, the same subscription sees the sharing
    // change but not the Chat or its stream: the record keeps the Chat, and
    // the member may not read it.
    command(
        &mut owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    let mut reader = open_socket(&running, &member_token).await;
    let events = subscribe_from(&mut reader, None).await;
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::BotAccessChanged
                && event.data["bot"] == bot.to_string()),
        "a revoked member still learns the sharing change"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::ChatCreated
                && event.data["chat"] == member_chat.to_string()),
        "a revoked member reads no Chat event"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_file_uploads_sends_lists_and_searches_only_for_members() {
    let (mut fixture, mut outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Text("unused".to_owned())]).await;
    let uploaded = group_upload(
        &fixture,
        &fixture.owner_token,
        "report.txt",
        b"quarterly report",
    )
    .await;
    assert_eq!(uploaded.status(), reqwest::StatusCode::OK, "{uploaded:?}");
    let uploaded: Value = uploaded.json().await.unwrap();
    let file: Id = serde_json::from_value(uploaded["id"].clone()).unwrap();

    let listed = command(
        &mut fixture.owner,
        CommandCall::FileList {
            chat: fixture.group,
            before_seq: None,
            limit: None,
        },
    )
    .await;
    assert_eq!(listed, json!([uploaded]));
    assert_eq!(
        command(
            &mut fixture.member,
            CommandCall::FileList {
                chat: fixture.group,
                before_seq: None,
                limit: None,
            }
        )
        .await,
        listed
    );
    let mut message = group_message(fixture.group, "report attached");
    message.file = Some(file);
    let sent = group_send(&mut fixture.owner, message).await;
    assert_eq!(sent["status"], "sent");
    let history = group_history(&mut fixture).await;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["file"], file.to_string());

    let found = group_search(&mut fixture.member, "report", true).await;
    let files = search_kind(&found, "file").expect("a member finds the Group File");
    assert_eq!(files["results"][0]["id"], file.to_string());
    assert_eq!(files["results"][0]["title"], "report.txt");
    assert_eq!(files["results"][0]["place"], fixture.group.to_string());
    assert_eq!(files["results"][0]["message"], sent["message"]);
    let found_groups = group_search(&mut fixture.member, "Launch", false).await;
    let groups = search_kind(&found_groups, "group").expect("a member finds the Group by name");
    assert_eq!(groups["results"][0]["id"], fixture.group.to_string());
    assert!(search_kind(&group_search(&mut outsider, "Launch", false).await, "group").is_none());
    assert!(search_kind(&group_search(&mut outsider, "report", true).await, "file").is_none());
    let download = crate::server::http_client()
        .clone()
        .get(format!("{}/api/files/{file}", fixture.running.url()))
        .bearer_auth(&fixture.member_token)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), reqwest::StatusCode::OK);
    assert_eq!(
        download.bytes().await.unwrap().as_ref(),
        b"quarterly report"
    );
    assert_eq!(
        try_command(
            &mut outsider,
            CommandCall::FileList {
                chat: fixture.group,
                before_seq: None,
                limit: None,
            }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    let (session, status) = password_sign_in(&fixture.running, "Mallory").await;
    assert_eq!(status, reqwest::StatusCode::OK);
    let refused = group_upload(
        &fixture,
        session["token"].as_str().unwrap(),
        "secret.txt",
        b"secret",
    )
    .await;
    assert_eq!(refused.status(), reqwest::StatusCode::NOT_FOUND);

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn leaving_stops_only_its_user_and_deletion_ends_everyone_and_notifies_members() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Hold("first".to_owned()),
            GroupReply::Hold("second".to_owned()),
        ],
    )
    .await;
    let mut addressed = group_message(fixture.group, "work");
    addressed.mentions.push(fixture.bots[0]);

    let owner_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let owner_root: Id = serde_json::from_value(owner_sent["message"].clone()).unwrap();
    let owner_run: Id = serde_json::from_value(owner_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, owner_run, "running").await;
    let mut member_addressed = addressed.clone();
    member_addressed.reply_to = Some(owner_root);
    let member_sent = group_send(&mut fixture.member, member_addressed).await;
    let member_run: Id = serde_json::from_value(member_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, member_run, "queued").await;
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::GroupDelete {
                group: fixture.group
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    command(
        &mut fixture.member,
        CommandCall::GroupLeave {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.member, member_run, "cancelled").await["status"],
        "cancelled"
    );
    assert_eq!(
        group_run(&mut fixture.owner, owner_run, "running").await["status"],
        "running"
    );
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::ConversationRead {
                conversation: fixture.group,
                from: None,
                thread: None,
                before_seq: None,
                limit: None,
                roots_only: false,
                message: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::GroupLeave {
                group: fixture.group
            }
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    fixture.provider.release(0);
    group_run(&mut fixture.owner, owner_run, "succeeded").await;

    // Rejoin so both Users are current members when the Owner deletes the Group.
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    let owner_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let owner_root: Id = serde_json::from_value(owner_sent["message"].clone()).unwrap();
    let owner_run: Id = serde_json::from_value(owner_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, owner_run, "running").await;
    let mut member_addressed = addressed;
    member_addressed.reply_to = Some(owner_root);
    let member_sent = group_send(&mut fixture.member, member_addressed).await;
    let member_run: Id = serde_json::from_value(member_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, member_run, "queued").await;
    for socket in [&mut fixture.owner, &mut fixture.member] {
        let found = group_search(socket, "Launch", false).await;
        assert_eq!(
            search_kind(&found, "group").expect("a current member finds the Group")["results"][0]["id"],
            fixture.group.to_string()
        );
    }
    assert!(search_kind(&group_search(&mut outsider, "Launch", false).await, "group").is_none());
    subscribe(&mut fixture.member).await;
    subscribe(&mut outsider).await;
    command(
        &mut fixture.owner,
        CommandCall::GroupDelete {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.owner, owner_run, "cancelled").await["status"],
        "cancelled"
    );
    let deleted = wait_event(&mut fixture.member, EventKind::GroupDeleted).await;
    assert_eq!(deleted["group"], fixture.group.to_string());
    assert_eq!(
        group_run(&mut fixture.member, member_run, "cancelled").await["status"],
        "cancelled"
    );
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(200),
            wait_event(&mut outsider, EventKind::GroupDeleted),
        )
        .await
        .is_err()
    );
    for socket in [&mut fixture.owner, &mut fixture.member, &mut outsider] {
        assert_eq!(
            try_command(
                socket,
                CommandCall::ConversationRead {
                    conversation: fixture.group,
                    from: None,
                    thread: None,
                    before_seq: None,
                    limit: None,
                    roots_only: false,
                    message: None,
                },
            )
            .await
            .unwrap_err()
            .0,
            ErrorCode::NotFound
        );
        assert!(search_kind(&group_search(socket, "Launch", false).await, "group").is_none());
    }
    assert!(
        command(&mut fixture.owner, CommandCall::GroupList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    let before = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    assert_eq!(
        group_upload(&fixture, &fixture.owner_token, "late.txt", b"late")
            .await
            .status(),
        reqwest::StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .running
            .test_fields()
            .store
            .last_seq()
            .await
            .unwrap(),
        before
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_bot_ends_its_work_but_keeps_group_history_and_files_after_replay() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Tool(json!({"command": "pwd"})),
            GroupReply::Hold(String::new()),
        ],
    )
    .await;
    let bot = fixture.bots[0];
    let chats = command(&mut fixture.owner, CommandCall::ChatList).await;
    let private_chat = chats
        .as_array()
        .unwrap()
        .iter()
        .find(|chat| chat["bot"] == json!(bot))
        .expect("the Bot has the Owner's Chat")["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let private_file = delete_upload(
        &fixture,
        &fixture.owner_token,
        private_chat,
        "private.txt",
        b"private bytes",
    )
    .await;
    let private_file: Id = serde_json::from_value(private_file["id"].clone()).unwrap();

    // A Page authored in the private Chat is shared before the Bot is deleted.
    let (page_token, page_run) = delete_bot_token(&fixture, bot, private_chat, Id::new());
    let saved: Value = crate::server::http_client()
        .clone()
        .post(format!("{}/api/bot/pages", fixture.running.url()))
        .query(&[
            ("command", Id::new().to_string()),
            ("title", "Quarterly".to_owned()),
        ])
        .bearer_auth(&page_token)
        .body("<h1>Quarterly</h1>")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let page: Id = serde_json::from_value(saved["page"].clone()).unwrap();
    fixture.running.finish_run_for_test(page_run);
    command(
        &mut fixture.owner,
        CommandCall::PageSharing {
            page,
            access: neha::record::PageAccess::People {
                users: vec![fixture.member_id],
            },
        },
    )
    .await;
    assert!(
        command(&mut fixture.member, CommandCall::PageShow { page })
            .await
            .is_object()
    );
    assert_eq!(
        delete_page_content(&fixture.running, &fixture.member_token, page).await,
        reqwest::StatusCode::OK
    );

    // The Group keeps an ordinary Bot Message and a File across deletion.
    let (history_token, history_run) = delete_bot_token(&fixture, bot, fixture.group, Id::new());
    let bot_file: Value = crate::server::http_client()
        .clone()
        .post(format!("{}/api/bot/files", fixture.running.url()))
        .query(&[("name", "bot.txt"), ("media_type", "text/plain")])
        .bearer_auth(&history_token)
        .body("bot bytes")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let posted: Value = crate::server::http_client()
        .clone()
        .post(format!("{}/api/bot/messages", fixture.running.url()))
        .bearer_auth(&history_token)
        .json(&json!({"chat": fixture.group, "text": "bot history", "file": bot_file["id"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(posted["message"].is_string(), "{posted}");
    fixture.running.finish_run_for_test(history_run);
    let group_file =
        group_upload(&fixture, &fixture.owner_token, "group.txt", b"group bytes").await;
    assert_eq!(group_file.status(), reqwest::StatusCode::OK);
    let group_file: Value = group_file.json().await.unwrap();
    let group_file: Id = serde_json::from_value(group_file["id"].clone()).unwrap();
    let mut file_message = group_message(fixture.group, "group file");
    file_message.file = Some(group_file);
    assert_eq!(
        group_send(&mut fixture.owner, file_message).await["status"],
        "sent"
    );

    // A third User lets the same Bot hold Waiting, Running, and Queued Runs at
    // once: the waiting Approval keeps no queue place.
    let listed = users(&command(&mut fixture.owner, CommandCall::UserList).await);
    let outsider_id = listed
        .iter()
        .find(|user| user["display_name"] == "Mallory")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::User { id: outsider_id },
        },
    )
    .await;
    let mut addressed = group_message(fixture.group, "work");
    addressed.mentions.push(bot);
    let waiting_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let waiting_root: Id = serde_json::from_value(waiting_sent["message"].clone()).unwrap();
    let waiting_run: Id = serde_json::from_value(waiting_sent["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, waiting_run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    addressed.reply_to = Some(waiting_root);
    let running_sent = group_send(&mut fixture.member, addressed.clone()).await;
    let running_run: Id = serde_json::from_value(running_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, running_run, "running").await;
    group_wait_requests(&fixture, 2).await;
    let queued_sent = group_send(&mut outsider, addressed).await;
    let queued_run: Id = serde_json::from_value(queued_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut outsider, queued_run, "queued").await;
    let runs = [waiting_run, running_run, queued_run];
    let history = group_history(&mut fixture).await;
    let files = command(
        &mut fixture.owner,
        CommandCall::FileList {
            chat: fixture.group,
            before_seq: None,
            limit: None,
        },
    )
    .await;

    assert_eq!(
        try_command(&mut fixture.member, CommandCall::BotDelete { bot })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound,
        "only the Bot's owner deletes it"
    );
    let deleted = command(&mut fixture.owner, CommandCall::BotDelete { bot }).await;
    assert_eq!(deleted["deleted"], true);
    assert_eq!(deleted["bot"], bot.to_string());
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    for run in runs {
        assert!(events.events.iter().any(|event| {
            event.kind == EventKind::RunFinished
                && event.data["run"] == run.to_string()
                && event.data["status"] == "cancelled"
        }));
    }
    assert!(
        command(
            &mut fixture.owner,
            CommandCall::ApprovalList {
                chat: Some(fixture.group)
            }
        )
        .await
        .as_array()
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::ApprovalDecide {
                approval: approval_id,
                allow: true,
                lasting: false,
                outgoing_draft: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );

    let shown = command(
        &mut fixture.owner,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(
        shown["deleted_bots"],
        json!([{"bot": bot, "name": "Scout"}])
    );
    assert!(
        !shown["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| { member["member"] == json!({"kind": "bot", "id": bot}) })
    );
    // The Run entry is a read-time projection of live State, not record
    // history: deleting the Bot removes the Run it owned, and another member
    // never reads the owner's entry.
    assert_eq!(
        without_run_summary(json!(group_history(&mut fixture).await)),
        without_run_summary(json!(history))
    );
    assert_eq!(
        command(
            &mut fixture.member,
            CommandCall::FileList {
                chat: fixture.group,
                before_seq: None,
                limit: None,
            }
        )
        .await,
        files
    );
    assert_eq!(
        delete_download(&fixture.running, &fixture.member_token, group_file).await,
        reqwest::StatusCode::OK
    );
    // The deleted Bot's Chat is gone; another Bot's Chat is not the deleted
    // Bot's.
    assert!(
        !command(&mut fixture.owner, CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|chat| chat["bot"] == json!(bot))
    );
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::ChatRead {
                chat: private_chat,
                from: None,
                before_seq: None,
                limit: None,
                message: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        delete_download(&fixture.running, &fixture.owner_token, private_file).await,
        reqwest::StatusCode::NOT_FOUND
    );
    for socket in [&mut fixture.owner, &mut fixture.member] {
        assert_eq!(
            try_command(socket, CommandCall::PageShow { page })
                .await
                .unwrap_err()
                .0,
            ErrorCode::NotFound
        );
    }
    assert_eq!(
        delete_page_content(&fixture.running, &fixture.member_token, page).await,
        reqwest::StatusCode::NOT_FOUND
    );
    assert_eq!(
        try_command(&mut fixture.owner, CommandCall::PageLibrary { bot })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound
    );
    assert!(
        !command(&mut fixture.owner, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["id"] == json!(bot))
    );

    // A token saved before deletion cannot append a late Bot Message or Page.
    let seq_before = events.next;
    let late_message = crate::server::http_client()
        .clone()
        .post(format!("{}/api/bot/messages", fixture.running.url()))
        .bearer_auth(&history_token)
        .json(&json!({"chat": fixture.group, "file": bot_file["id"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(late_message.status(), reqwest::StatusCode::UNAUTHORIZED);
    let late_page = crate::server::http_client()
        .clone()
        .post(format!("{}/api/bot/pages", fixture.running.url()))
        .bearer_auth(&page_token)
        .body("<h1>late</h1>")
        .send()
        .await
        .unwrap();
    assert_eq!(late_page.status(), reqwest::StatusCode::UNAUTHORIZED);
    let after_late_writes = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    assert_eq!(after_late_writes.next, seq_before);

    // Replay rebuilds the same tombstone, Group content, and deleted private
    // state from the append-only record.
    let root = fixture.running.server_home();
    let group = fixture.group;
    let member_token = fixture.member_token.clone();
    let owner_token = fixture.owner_token.clone();
    let dir = fixture.dir;
    outsider.close(None).await.unwrap();
    fixture.owner.close(None).await.unwrap();
    fixture.member.close(None).await.unwrap();
    fixture.device.close(None).await.unwrap();
    fixture.provider.task.abort();
    fixture.running.shutdown().await;

    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let mut owner = open_socket(&restarted, &owner_token).await;
    let mut member = open_socket(&restarted, &member_token).await;
    let shown_again = command(&mut owner, CommandCall::GroupShow { group }).await;
    assert_eq!(shown_again, shown);
    assert_eq!(
        without_run_summary(
            read_messages(
                &mut member,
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
            .await
        ),
        without_run_summary(json!(history))
    );
    assert_eq!(
        command(
            &mut member,
            CommandCall::FileList {
                chat: group,
                before_seq: None,
                limit: None,
            }
        )
        .await,
        files
    );
    assert_eq!(
        delete_download(&restarted, &member_token, group_file).await,
        reqwest::StatusCode::OK
    );
    assert_eq!(
        try_command(&mut owner, CommandCall::PageShow { page })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound
    );
    assert_eq!(
        delete_page_content(&restarted, &member_token, page).await,
        reqwest::StatusCode::NOT_FOUND
    );
    assert!(
        !command(&mut owner, CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|chat| chat["bot"] == json!(bot))
    );
    assert_eq!(
        delete_download(&restarted, &owner_token, private_file).await,
        reqwest::StatusCode::NOT_FOUND
    );
    assert!(
        !command(&mut owner, CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["id"] == json!(bot))
    );
    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    restarted.shutdown().await;
    drop(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_bot_notifies_other_automation_creators_and_messages_only_groups() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Call(
                "automation_create".to_owned(),
                json!({
                    "name": "Secret Group Work",
                    "when": {"kind": "schedule", "every_seconds": 300},
                    "prompt": "check the Group"
                }),
            ),
            GroupReply::Text("Group work created".to_owned()),
            GroupReply::Call(
                "automation_create".to_owned(),
                json!({
                    "name": "Secret Chat Work",
                    "when": {"kind": "schedule", "every_seconds": 300},
                    "prompt": "check the Chat"
                }),
            ),
            GroupReply::Text("Chat work created".to_owned()),
        ],
    )
    .await;
    let bot = fixture.bots[0];
    let mut member =
        super::open_socket_with_capabilities(&fixture.running, &fixture.member_token, vec![]).await;

    let mut addressed = group_message(fixture.group, "create Group Automation");
    addressed.mentions.push(bot);
    group_send(&mut member, addressed).await;
    // A Group Run reads another member's presence, so it is tainted: its
    // Automation creation asks for an answer even under Standard. Answer
    // the card, then let the Group Run record its reply before the private
    // Chat Run starts, so the shared Provider script stays in order.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let approvals = command(
                &mut member,
                CommandCall::ApprovalList {
                    chat: Some(fixture.group),
                },
            )
            .await;
            for approval in approvals.as_array().into_iter().flatten() {
                if approval["tool"] != json!("automation_create") {
                    continue;
                }
                command(
                    &mut member,
                    CommandCall::ApprovalDecide {
                        approval: serde_json::from_value(approval["approval"].clone()).unwrap(),
                        allow: true,
                        lasting: false,
                        outgoing_draft: None,
                    },
                )
                .await;
            }
            let created = {
                let state = fixture.running.test_fields().state.read().unwrap();
                state
                    .automation
                    .values()
                    .any(|work| work.conversation == fixture.group)
            };
            if created {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Group Automation is created");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let idle = {
                let state = fixture.running.test_fields().state.read().unwrap();
                !state.runs.values().any(|run| {
                    run.bot == bot
                        && matches!(
                            run.status,
                            neha_record::state::RunStatus::Queued
                                | neha_record::state::RunStatus::Running
                                | neha_record::state::RunStatus::Waiting
                        )
                })
            };
            if idle {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the Group Run finishes");
    let opened = command(&mut member, CommandCall::ChatOpen { bot }).await;
    let private_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    command(
        &mut member,
        CommandCall::MessageSend(MessageSend {
            chat: private_chat,
            text: "create private Automation".to_owned(),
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
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let ready = {
                let state = fixture.running.test_fields().state.read().unwrap();
                state.automation.len() == 2
                    && !state.runs.values().any(|run| {
                        run.bot == bot
                            && matches!(
                                run.status,
                                neha_record::state::RunStatus::Queued
                                    | neha_record::state::RunStatus::Running
                                    | neha_record::state::RunStatus::Waiting
                            )
                    })
            };
            if ready {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both Automation creations finish");
    let work = {
        let state = fixture.running.test_fields().state.read().unwrap();
        state
            .automation
            .values()
            .map(|work| (work.work, work.conversation))
            .collect::<Vec<_>>()
    };
    let group_work = work
        .iter()
        .find_map(|(id, conversation)| (*conversation == fixture.group).then_some(*id))
        .expect("the Group has Automation");
    command(
        &mut member,
        CommandCall::AutomationUpdate(neha::record::AutomationUpdate {
            work: group_work,
            name: None,
            trigger: None,
            prompt: None,
            paused: Some(true),
        }),
    )
    .await;

    let authenticated =
        neha_space::test_support::server::authenticated(&fixture.running, &fixture.owner_token)
            .await;
    let outcome = neha_space::commands::execute(
        &fixture.running.command_context(),
        &authenticated.account,
        &authenticated.session,
        Id::new(),
        CommandCall::BotDelete { bot },
    )
    .await
    .unwrap();
    let events = outcome.events;
    let deleted = events
        .iter()
        .position(|event| event.kind == EventKind::BotDeleted)
        .expect("the command deletes the Bot");
    for (id, conversation) in work {
        assert!(events.iter().enumerate().any(|(at, event)| {
            at > deleted
                && event.kind == EventKind::AutomationStopped
                && event.data["work"] == id.to_string()
                && event.data["creator"] == fixture.member_id.to_string()
                && event.data["conversation"] == conversation.to_string()
        }));
    }
    assert_eq!(
        outcome.committed,
        events.last().map(|event| event.seq),
        "the delete and its notices share one committed append"
    );
    let history = group_history(&mut fixture).await;
    let notices = history
        .iter()
        .filter(|message| {
            message["text"]
                .as_str()
                .is_some_and(|text| text.contains("An Automation you created stopped"))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        notices.len(),
        1,
        "only the surviving Group gets a Bot Message"
    );
    assert_eq!(
        notices[0]["text"],
        "An Automation you created stopped because its Bot was deleted."
    );
    assert!(!history.iter().any(|message| {
        message["text"].as_str().is_some_and(|text| {
            text.contains("Secret Group Work") || text.contains("Secret Chat Work")
        })
    }));

    member.close(None).await.unwrap();
    fixture.close().await;
}

/// Drops the read-time Run entry a caller sees only for a Run it acts for.
fn without_run_summary(mut messages: Value) -> Value {
    if let Some(items) = messages.as_array_mut() {
        for message in items {
            message.as_object_mut().unwrap().remove("run_summary");
        }
    }
    messages
}
