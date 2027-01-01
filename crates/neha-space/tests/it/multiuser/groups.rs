//! Group history, threads, tasks, boards, approvals, membership and send snapshots.

use super::*;

/// Members share history and memory while an outsider is refused both; a
/// later Member sees the past, and a deleted Group hides its orphaned entries.
#[tokio::test(flavor = "multi_thread")]
async fn group_members_share_history_and_memory_while_outsiders_are_refused() {
    let (mut fixture, mut outsider) = group_fixture(&["Scout", "Helper", "Eve"], Vec::new()).await;
    let sent = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "before the third User"),
    )
    .await;
    assert_eq!(sent["status"], "sent");
    let owner_history = group_history(&mut fixture).await;
    let member_history = read_messages(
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
    .await;
    assert_eq!(member_history, json!(owner_history));
    assert_eq!(owner_history.len(), 1);
    assert_eq!(owner_history[0]["text"], "before the third User");

    let shown = command(
        &mut fixture.owner,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(shown["owner"], fixture.owner_id.to_string());
    assert_eq!(shown["members"].as_array().unwrap().len(), 5);
    assert_eq!(
        try_command(
            &mut outsider,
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
    let (mut late, late_id, _late_token) = member_socket(&fixture.running, "Late").await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::User { id: late_id },
        },
    )
    .await;
    let late_history = read_messages(
        &mut late,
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
    .await;
    assert_eq!(late_history, json!(owner_history));
    let member_history = read_messages(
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
    .await;
    assert_eq!(member_history, late_history);
    late.close(None).await.unwrap();

    // A Member writes and edits Group memory; an outsider cannot write it.
    let bot = fixture.bots[0];
    let first = command(
        &mut fixture.member,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::Group,
            scope_id: Some(fixture.group),
            text: "Keep the launch notes current.".to_owned(),
            replaces: None,
        },
    )
    .await;
    let memory: Id = serde_json::from_value(first["memory"].clone()).unwrap();
    assert_eq!(first["scope"], "group");
    assert_eq!(first["scope_id"], fixture.group.to_string());

    let edited = command(
        &mut fixture.member,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::Group,
            scope_id: Some(fixture.group),
            text: "Keep the launch notes and the deploy log current.".to_owned(),
            replaces: Some(memory),
        },
    )
    .await;
    assert_eq!(edited["replaced"], json!([memory]));
    let listed = command(&mut fixture.member, CommandCall::MemoryList { bot }).await;
    let entries = listed["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|entry| entry["memory"] == edited["memory"] && entry["scope"] == "group")
    );
    assert!(
        entries
            .iter()
            .filter(|entry| entry["memory"] == json!(memory))
            .count()
            == 0,
        "the replaced rule stays superseded"
    );
    let edited_entry = entries
        .iter()
        .find(|entry| entry["memory"] == edited["memory"])
        .expect("the edited rule is listed");
    assert_eq!(
        edited_entry["size"],
        json!("Keep the launch notes and the deploy log current.".len())
    );
    let note = command(
        &mut fixture.member,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Note,
            scope: neha::memory::MemoryScope::Group,
            scope_id: Some(fixture.group),
            text: "The launch is on Friday.".to_owned(),
            replaces: None,
        },
    )
    .await;
    let listed = command(&mut fixture.member, CommandCall::MemoryList { bot }).await;
    let note_entry = listed["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["memory"] == note["memory"])
        .expect("the Group note is listed");
    assert_eq!(note_entry["author_bot"], true);
    assert_eq!(note_entry["author"], bot.to_string());

    let refused = try_command(
        &mut outsider,
        CommandCall::MemorySave {
            bot,
            kind: neha::memory::MemoryKind::Rule,
            scope: neha::memory::MemoryScope::Group,
            scope_id: Some(fixture.group),
            text: "Mallory writes.".to_owned(),
            replaces: None,
        },
    )
    .await;
    assert_eq!(refused.unwrap_err().0, ErrorCode::Forbidden);

    // Deleting the Group hides its orphaned entries from both listing and
    // direct removal.
    let note_id: Id = serde_json::from_value(note["memory"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::GroupDelete {
            group: fixture.group,
        },
    )
    .await;
    let after_delete = command(&mut fixture.owner, CommandCall::MemoryList { bot }).await;
    assert!(
        after_delete["entries"].as_array().unwrap().is_empty(),
        "deleted Group entries stay hidden from memory_list"
    );
    let remove_orphaned = try_command(
        &mut fixture.owner,
        CommandCall::MemoryRemove {
            bot,
            memory: note_id,
        },
    )
    .await;
    assert_eq!(
        remove_orphaned.unwrap_err().0,
        ErrorCode::NotFound,
        "an orphaned Group entry cannot be removed as an active entry"
    );
    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_public_group_reads_to_every_user_and_posts_only_with_the_post_role() {
    let (mut fixture, mut outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Text("ok".to_owned())]).await;
    let created = command(
        &mut fixture.owner,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "News".to_owned(),
            users: vec![fixture.member_id],
            bots: vec![fixture.bots[0]],
            public: true,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();

    // Everyone reads a public Group, member or not.
    let shown = command(&mut outsider, CommandCall::GroupShow { group }).await;
    assert_eq!(shown["everyone"], "read");
    assert_eq!(shown["members"].as_array().unwrap().len(), 3);
    assert!(
        read_messages(
            &mut outsider,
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
        .as_array()
        .unwrap()
        .is_empty()
    );
    // Read is not Post.
    assert_eq!(
        try_command(
            &mut outsider,
            CommandCall::MessageSend(group_message(group, "hello")),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantSet {
            group,
            principal: neha::record::GroupPrincipal::Everyone,
            role: neha::record::GroupRole::Post,
        },
    )
    .await;
    command(
        &mut outsider,
        CommandCall::MessageSend(group_message(group, "hello")),
    )
    .await;

    // A public Group resolves a name to any User in the Space, member or not.
    let users = command(&mut fixture.owner, CommandCall::UserList).await;
    let outsider_id: Id = serde_json::from_value(
        users
            .as_array()
            .unwrap()
            .iter()
            .find(|user| user["display_name"] == "Mallory")
            .unwrap()["id"]
            .clone(),
    )
    .unwrap();
    command(
        &mut fixture.owner,
        CommandCall::MessageSend(group_message(group, "@Mallory hello")),
    )
    .await;
    let history = read_messages(
        &mut fixture.owner,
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
    let mentioned = history
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "@Mallory hello")
        .unwrap();
    assert_eq!(mentioned["mentions"], json!([outsider_id]));

    // `@all` names every Bot, never a User.
    command(
        &mut fixture.owner,
        CommandCall::MessageSend(group_message(group, "@all standup")),
    )
    .await;
    let history = read_messages(
        &mut fixture.owner,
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
    let all = history
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "@all standup")
        .unwrap();
    assert_eq!(all["all_bots"], true);
    assert!(all["mentions"].as_array().unwrap().is_empty());

    // A public Group has no leave; a User mutes it instead.
    assert_eq!(
        try_command(&mut fixture.member, CommandCall::GroupLeave { group })
            .await
            .unwrap_err()
            .0,
        ErrorCode::Forbidden
    );
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::GroupMemberRemove {
                group,
                member: GroupMemberRef::User {
                    id: fixture.member_id,
                },
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden,
        "member_remove cannot become a public leave"
    );

    // Revoking everyone closes the Group again.
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantRevoke {
            group,
            principal: neha::record::GroupPrincipal::Everyone,
        },
    )
    .await;
    assert_eq!(
        try_command(
            &mut outsider,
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
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantSet {
            group,
            principal: neha::record::GroupPrincipal::Everyone,
            role: neha::record::GroupRole::Post,
        },
    )
    .await;
    let retry = Id::new();
    let grant = CommandCall::GroupGrantSet {
        group,
        principal: neha::record::GroupPrincipal::Everyone,
        role: neha::record::GroupRole::Post,
    };
    let first = try_command_with_id(&mut fixture.owner, retry, grant.clone())
        .await
        .unwrap();
    let second = try_command_with_id(&mut fixture.owner, retry, grant)
        .await
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(first["user"], json!(fixture.owner_id));

    command(
        &mut fixture.owner,
        CommandCall::GroupBotSubscribe {
            group,
            bot: fixture.bots[0],
            subscription: neha::record::GroupBotSubscription::NewThreads,
        },
    )
    .await;
    let shown = command(&mut fixture.owner, CommandCall::GroupShow { group }).await;
    let bot = shown["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["member"]["id"] == fixture.bots[0].to_string())
        .unwrap();
    assert_eq!(bot["subscription"], "new_threads");

    subscribe(&mut outsider).await;
    command(&mut fixture.owner, CommandCall::GroupDelete { group }).await;
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    let deleted = events
        .events
        .iter()
        .find(|event| event.kind == EventKind::GroupDeleted)
        .unwrap();
    assert_eq!(deleted.data["was_public"], true);
    let broadcast = wait_event(&mut outsider, EventKind::GroupDeleted).await;
    assert_eq!(broadcast["was_public"], true);
    assert_eq!(
        try_command(&mut fixture.owner, CommandCall::GroupShow { group })
            .await
            .unwrap_err()
            .0,
        ErrorCode::NotFound
    );
    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_thread_keeps_every_reply_under_its_root() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let root = group_send(&mut fixture.owner, group_message(fixture.group, "root")).await;
    let root: Id = serde_json::from_value(root["message"].clone()).unwrap();
    let mut reply = group_message(fixture.group, "reply");
    reply.reply_to = Some(root);
    let reply = group_send(&mut fixture.owner, reply).await;
    let reply: Id = serde_json::from_value(reply["message"].clone()).unwrap();
    let mut nested = group_message(fixture.group, "nested");
    nested.reply_to = Some(reply);
    let nested = group_send(&mut fixture.owner, nested).await;
    let nested: Id = serde_json::from_value(nested["message"].clone()).unwrap();
    let second = group_send(&mut fixture.owner, group_message(fixture.group, "second")).await;
    let second: Id = serde_json::from_value(second["message"].clone()).unwrap();

    let thread = read_messages(
        &mut fixture.member,
        CommandCall::ConversationRead {
            conversation: fixture.group,
            from: None,
            thread: Some(root),
            before_seq: None,
            limit: None,
            roots_only: false,
            message: None,
        },
    )
    .await;
    let thread = thread.as_array().unwrap();
    assert_eq!(thread.len(), 3);
    assert_eq!(thread[0]["id"], root.to_string());
    assert_eq!(thread[1]["thread_id"], root.to_string());
    assert_eq!(thread[2]["thread_id"], root.to_string());
    assert_eq!(thread[2]["reply_to"], reply.to_string());
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::ConversationRead {
                conversation: fixture.group,
                from: None,
                thread: Some(nested),
                before_seq: None,
                limit: None,
                roots_only: false,
                message: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound,
        "only a Root names a Thread"
    );

    let list = command(
        &mut fixture.member,
        CommandCall::GroupThreadsList {
            group: fixture.group,

            archived: None,
            limit: None,
            before_seq: None,
            before_thread: None,
            threads: None,
        },
    )
    .await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["thread"]["id"], second.to_string());
    let root_thread = list
        .iter()
        .find(|summary| summary["thread"]["id"] == root.to_string())
        .unwrap();
    assert_eq!(root_thread["thread"]["reply_count"], 2);
    assert_eq!(root_thread["thread"]["latest"]["preview"], "nested");
    assert_eq!(root_thread["status"], "idle");

    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_reply_stays_in_the_thread_it_answers() {
    let (mut fixture, _outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Text("bot reply".to_owned())]).await;
    let mut root = group_message(fixture.group, "@Scout root");
    root.mentions.push(fixture.bots[0]);
    let sent = group_send(&mut fixture.owner, root).await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;

    let history = group_history(&mut fixture).await;
    let reply = history
        .iter()
        .find(|message| message["text"] == "bot reply")
        .unwrap();
    assert_eq!(reply["thread_id"], root.to_string());
    let list = command(
        &mut fixture.member,
        CommandCall::GroupThreadsList {
            group: fixture.group,

            archived: None,
            limit: None,
            before_seq: None,
            before_thread: None,
            threads: None,
        },
    )
    .await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["thread"]["id"], root.to_string());
    assert_eq!(list[0]["thread"]["reply_count"], 1);
    fixture.close().await;
}

/// Returns a Bot's Run in the fixture's Group.
async fn group_bot_run(socket: &mut Socket, group: Id, bot: Id) -> Id {
    let list = command(
        socket,
        CommandCall::RunList(neha::surface::RunList {
            chat: Some(group),
            ..Default::default()
        }),
    )
    .await;
    let row = list["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["bot"] == json!(bot))
        .unwrap_or_else(|| panic!("the Bot {bot} has no Run: {list:?}"));
    serde_json::from_value(row["run"].clone()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_bot_hands_work_to_another_bot_by_name() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![
            GroupReply::Text("unused".to_owned()),
            GroupReply::Text("scout done".to_owned()),
            GroupReply::Text("helper done".to_owned()),
        ],
    )
    .await;
    let scout = fixture.bots[0];
    let helper = fixture.bots[1];
    fixture.provider.set_reply(
        0,
        GroupReply::Call(
            "handoff_to_bot".to_owned(),
            json!({"to": "Helper", "text": "please help"}),
        ),
    );
    let mut root = group_message(fixture.group, "@Scout start");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;

    let helper_run = group_bot_run(&mut fixture.owner, fixture.group, helper).await;
    group_run(&mut fixture.owner, helper_run, "succeeded").await;
    let list = command(
        &mut fixture.member,
        CommandCall::GroupThreadsList {
            group: fixture.group,

            archived: None,
            limit: None,
            before_seq: None,
            before_thread: None,
            threads: None,
        },
    )
    .await;
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0]["thread"]["reply_count"], 2,
        "the Handoff Message and the target's reply only: the source's trailing text is suppressed"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_to_an_unknown_group_bot_refuses_with_the_candidates() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Writer"],
        vec![
            GroupReply::Call(
                "handoff_to_bot".to_owned(),
                json!({"to": "Write", "text": "please help"}),
            ),
            GroupReply::Text("recovered".to_owned()),
        ],
    )
    .await;
    let scout = fixture.bots[0];
    let writer = fixture.bots[1];
    let mut root = group_message(fixture.group, "@Scout start");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let shown = group_run(&mut fixture.owner, run, "succeeded").await;

    let action = shown["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|action| action["tool"] == "handoff_to_bot")
        .unwrap_or_else(|| panic!("the refused handoff is an action: {shown}"));
    let error = action["error"].as_str().unwrap_or_default();
    assert!(error.contains("Available Bots in this Group"), "{error}");
    assert!(
        error.contains(&format!("Writer ({writer})")),
        "the refusal names the candidate: {error}"
    );

    // The refusal records no Message and the Run still answers the User.
    let history = group_history(&mut fixture).await;
    assert!(
        history.iter().all(|message| message["handoff"].is_null()),
        "{history:?}"
    );
    assert_eq!(history.len(), 2, "{history:?}");
    assert_eq!(history[1]["text"], "recovered");
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_suppresses_the_source_bots_trailing_text() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![
            GroupReply::CallWithText(
                "handoff_to_bot".to_owned(),
                json!({"to": "Helper", "text": "please help"}),
                "Handed it to Helper".to_owned(),
            ),
            // Both Bots read the same text after the Handoff, so the assertion
            // does not depend on which of the two Runs requests it first.
            GroupReply::Text("trailing".to_owned()),
            GroupReply::Text("trailing".to_owned()),
        ],
    )
    .await;
    let scout = fixture.bots[0];
    let helper = fixture.bots[1];
    let mut root = group_message(fixture.group, "@Scout start");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let scout_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let shown = group_run(&mut fixture.owner, scout_run, "succeeded").await;
    assert!(
        shown["reply"].is_null(),
        "the source Run posts no trailing Message: {shown}"
    );
    let action = shown["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|action| action["tool"] == "handoff_to_bot")
        .unwrap_or_else(|| panic!("the handoff is an action: {shown}"));
    let result: Value =
        serde_json::from_str(action["output"].as_str().expect("the tool result text"))
            .expect("the tool result is JSON");
    assert_eq!(
        result["note"],
        "Handoff recorded and target Bot queued. End your turn now without sending another message."
    );

    let helper_run = group_bot_run(&mut fixture.owner, fixture.group, helper).await;
    let helper_shown = group_run(&mut fixture.owner, helper_run, "succeeded").await;
    assert!(
        helper_shown["reply"].is_string(),
        "the target Bot still answers: {helper_shown}"
    );

    let history = group_history(&mut fixture).await;
    let handoffs = history
        .iter()
        .filter(|message| message["handoff"].is_object())
        .count();
    assert_eq!(handoffs, 1, "one Handoff Message: {history:?}");
    assert!(
        history
            .iter()
            .all(|message| message["text"] != "Handed it to Helper"),
        "the same-turn text is no Message: {history:?}"
    );
    assert_eq!(
        history
            .iter()
            .filter(|message| message["text"] == "trailing")
            .count(),
        1,
        "only the target Bot's reply is posted: {history:?}"
    );
    let list = command(
        &mut fixture.member,
        CommandCall::GroupThreadsList {
            group: fixture.group,
            archived: None,
            limit: None,
            before_seq: None,
            before_thread: None,
            threads: None,
        },
    )
    .await;
    let list = list.as_array().unwrap();
    assert_eq!(list[0]["thread"]["id"], root.to_string());
    assert_eq!(list[0]["thread"]["reply_count"], 2);
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handoff_then_a_newer_steer_posts_the_answer_again() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![
            GroupReply::Call(
                "handoff_to_bot".to_owned(),
                json!({"to": "Helper", "text": "please help"}),
            ),
            // The source Bot's request that was in flight when the User
            // steered it, and the steer's own answer, read the same text so
            // the assertion does not depend on which Run asks first.
            GroupReply::Hold("answer to steer".to_owned()),
            GroupReply::Hold("answer to steer".to_owned()),
            GroupReply::Hold("answer to steer".to_owned()),
        ],
    )
    .await;
    let scout = fixture.bots[0];
    let mut root = group_message(fixture.group, "@Scout start");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let scout_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();

    // The Handoff is recorded and both Bots' next requests are in flight
    // when the User steers the source Run.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while fixture.provider.requests() < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both Runs ask the Provider");
    let mut steer = group_message(fixture.group, "@Scout also check this");
    steer.mentions.push(scout);
    steer.reply_to = Some(root);
    let steered = group_send(&mut fixture.owner, steer).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    assert_eq!(steered["run"], json!(scout_run));
    for gate in 0..3 {
        fixture.provider.release(gate);
    }

    // The Handoff no longer suppresses the reply: the source Run reads the
    // newer steer and posts its answer.
    let shown = group_run(&mut fixture.owner, scout_run, "succeeded").await;
    assert!(
        shown["reply"].is_string(),
        "a newer steer reopens the source Run's reply: {shown}"
    );
    let helper_run = group_bot_run(&mut fixture.owner, fixture.group, fixture.bots[1]).await;
    group_run(&mut fixture.owner, helper_run, "succeeded").await;
    let history = group_history(&mut fixture).await;
    assert!(
        history
            .iter()
            .filter(|message| message["text"] == "answer to steer")
            .count()
            >= 2,
        "the source and target Bots both answer: {history:?}"
    );
    fixture.close().await;
}

/// One scripted `steer -> handoff` Run: the User steers the source Run while
/// its first request is in flight, the Run hands work off next, and its final
/// reply is `reply`.
async fn steered_source_run_with_final_reply(reply: &str) -> (GroupFixture, Id, Id) {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![
            GroupReply::Hold(String::new()),
            GroupReply::Hold(String::new()),
            GroupReply::Hold(String::new()),
        ],
    )
    .await;
    let scout = fixture.bots[0];
    let mut root = group_message(fixture.group, "@Scout start");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let scout_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, scout_run, "running").await;
    group_wait_requests(&fixture, 1).await;

    let mut steer = group_message(fixture.group, "@Scout check the log first");
    steer.mentions.push(scout);
    steer.reply_to = Some(root);
    let steered = group_send(&mut fixture.owner, steer).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    assert_eq!(steered["run"], json!(scout_run));

    // The steered Run hands work off in its next step.
    fixture.provider.set_reply(
        0,
        GroupReply::Call(
            "handoff_to_bot".to_owned(),
            json!({"to": "Helper", "text": "please help"}),
        ),
    );
    fixture.provider.release(0);
    group_wait_requests(&fixture, 3).await;
    let history = group_history(&mut fixture).await;
    assert_eq!(
        history
            .iter()
            .filter(|message| message["handoff"].is_object())
            .count(),
        1,
        "the Handoff is recorded before the source answers again: {history:?}"
    );
    // The source Run's post-Handoff request and the target's request both
    // read `reply`, so the assertion does not depend on which arrives first.
    fixture
        .provider
        .set_reply(1, GroupReply::Text(reply.to_owned()));
    fixture
        .provider
        .set_reply(2, GroupReply::Text(reply.to_owned()));
    fixture.provider.release(1);
    fixture.provider.release(2);
    (fixture, root, scout_run)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steer_before_a_handoff_still_suppresses_the_trailing_text() {
    let (mut fixture, _root, scout_run) =
        steered_source_run_with_final_reply("All set, over to Helper").await;

    let shown = group_run(&mut fixture.owner, scout_run, "succeeded").await;
    assert!(
        shown["reply"].is_null(),
        "the source Run posts no trailing text: {shown}"
    );
    let helper_run = group_bot_run(&mut fixture.owner, fixture.group, fixture.bots[1]).await;
    group_run(&mut fixture.owner, helper_run, "succeeded").await;
    let history = group_history(&mut fixture).await;
    assert_eq!(
        history
            .iter()
            .filter(|message| message["text"] == "All set, over to Helper")
            .count(),
        1,
        "only the target Bot's reply is posted: {history:?}"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steer_before_a_handoff_reports_no_empty_reply() {
    let (mut fixture, _root, scout_run) = steered_source_run_with_final_reply("").await;

    let shown = group_run(&mut fixture.owner, scout_run, "succeeded").await;
    assert!(
        shown["reply"].is_null(),
        "the Run ends silently instead of failing on the empty reply: {shown}"
    );
    assert_eq!(shown["status"], "succeeded", "{shown}");
    let history = group_history(&mut fixture).await;
    assert!(
        history.iter().all(|message| {
            message["run"] != json!(scout_run)
                || message["text"] != "The Model returned an empty reply."
        }),
        "the source Run reports no empty reply: {history:?}"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_steer_revokes_a_silent_new_threads_runs_no_reply() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Hold(String::new()),
            GroupReply::Text("NO_REPLY".to_owned()),
            GroupReply::Text("Here is the steered answer.".to_owned()),
        ],
    )
    .await;
    let bot = fixture.bots[0];
    command(
        &mut fixture.owner,
        CommandCall::GroupBotSubscribe {
            group: fixture.group,
            bot,
            subscription: neha::record::GroupBotSubscription::NewThreads,
        },
    )
    .await;
    let quiet = group_send(&mut fixture.owner, group_message(fixture.group, "quiet")).await;
    let root: Id = serde_json::from_value(quiet["message"].clone()).unwrap();
    let run: Id = serde_json::from_value(quiet["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "running").await;
    group_wait_requests(&fixture, 1).await;

    // A Reply that names the Bot addresses the working Run in its Thread.
    let mut steer = group_message(fixture.group, "@Scout answer me");
    steer.mentions.push(bot);
    steer.reply_to = Some(root);
    let steered = group_send(&mut fixture.owner, steer).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    assert_eq!(steered["run"], json!(run));

    // Request 0 returned NO_REPLY before reading the steer; the next step reads
    // the steer, gets nudged once when it again tries NO_REPLY, and answers
    // normally without ever publishing literal NO_REPLY.
    fixture
        .provider
        .set_reply(0, GroupReply::Text("NO_REPLY".to_owned()));
    fixture.provider.release(0);

    let finished = group_run(&mut fixture.owner, run, "succeeded").await;
    assert!(
        finished["reply"].is_string(),
        "an addressed Run answers instead of staying silent: {finished}"
    );
    let history = group_history(&mut fixture).await;
    assert!(
        history.iter().any(|message| {
            message["run"] == json!(run) && message["text"] == "Here is the steered answer."
        }),
        "the steered Run is nudged into a visible answer: {history:?}"
    );
    assert!(
        !history.iter().any(|message| message["text"] == "NO_REPLY"),
        "literal NO_REPLY never leaks into the Group: {history:?}"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steered_handoff_state_survives_a_space_restart() {
    let (mut fixture, mut outsider) = group_fixture(
        &[
            "ScoutA", "ScoutB", "ScoutC", "HelperA", "HelperB", "HelperC",
        ],
        vec![GroupReply::Hold(String::new()); 9],
    )
    .await;
    let bot_named = |fixture: &GroupFixture, name: &str| {
        fixture
            .running
            .test_fields()
            .state
            .read()
            .unwrap()
            .bots
            .values()
            .find(|bot| bot.name == name)
            .unwrap()
            .id
    };
    let scout_a = bot_named(&fixture, "ScoutA");
    let scout_b = bot_named(&fixture, "ScoutB");
    let scout_c = bot_named(&fixture, "ScoutC");

    // 1. Hand work off, then address the source Run: the Handoff permission is
    //    gone and the addressed entry remains.
    let mut root_a = group_message(fixture.group, "@ScoutA start");
    root_a.mentions.push(scout_a);
    let sent_a = group_send(&mut fixture.owner, root_a).await;
    let root_a: Id = serde_json::from_value(sent_a["message"].clone()).unwrap();
    let run_handoff_then_steer: Id =
        serde_json::from_value(sent_a["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run_handoff_then_steer, "running").await;
    group_wait_requests(&fixture, 1).await;
    fixture.provider.set_reply(
        0,
        GroupReply::Call(
            "handoff_to_bot".to_owned(),
            json!({"to": "HelperA", "text": "please help"}),
        ),
    );
    fixture.provider.release(0);
    group_wait_requests(&fixture, 3).await;
    let mut steer_a = group_message(fixture.group, "@ScoutA do it yourself");
    steer_a.mentions.push(scout_a);
    steer_a.reply_to = Some(root_a);
    let steered_a = group_send(&mut fixture.owner, steer_a).await;
    assert_eq!(steered_a["status"], "steered", "{steered_a}");

    // 2. Hand work off and leave the Run's next request in flight: no steer
    //    follows the Handoff.
    let mut root_b = group_message(fixture.group, "@ScoutB start");
    root_b.mentions.push(scout_b);
    let sent_b = group_send(&mut fixture.owner, root_b).await;
    let run_handoff_only: Id = serde_json::from_value(sent_b["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run_handoff_only, "running").await;
    group_wait_requests(&fixture, 4).await;
    fixture.provider.set_reply(
        3,
        GroupReply::Call(
            "handoff_to_bot".to_owned(),
            json!({"to": "HelperB", "text": "please help"}),
        ),
    );
    fixture.provider.release(3);
    group_wait_requests(&fixture, 6).await;

    // 3. The User addresses the Run while its first request is in flight, and
    //    the steered Run hands work off in its next step.
    let mut root_c = group_message(fixture.group, "@ScoutC start");
    root_c.mentions.push(scout_c);
    let sent_c = group_send(&mut fixture.owner, root_c).await;
    let root_c: Id = serde_json::from_value(sent_c["message"].clone()).unwrap();
    let run_steer_then_handoff: Id =
        serde_json::from_value(sent_c["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run_steer_then_handoff, "running").await;
    group_wait_requests(&fixture, 7).await;
    let mut steer_c = group_message(fixture.group, "@ScoutC check the log first");
    steer_c.mentions.push(scout_c);
    steer_c.reply_to = Some(root_c);
    let steered_c = group_send(&mut fixture.owner, steer_c).await;
    assert_eq!(steered_c["status"], "steered", "{steered_c}");
    assert_eq!(steered_c["run"], json!(run_steer_then_handoff));
    fixture.provider.set_reply(
        6,
        GroupReply::Call(
            "handoff_to_bot".to_owned(),
            json!({"to": "HelperC", "text": "please help"}),
        ),
    );
    fixture.provider.release(6);
    group_wait_requests(&fixture, 9).await;
    assert_eq!(
        group_history(&mut fixture)
            .await
            .iter()
            .filter(|message| message["handoff"].is_object())
            .count(),
        3,
        "every Handoff is recorded"
    );

    let root_home = fixture.running.server_home();
    outsider.close(None).await.unwrap();
    fixture.owner.close(None).await.unwrap();
    fixture.member.close(None).await.unwrap();
    fixture.device.close(None).await.unwrap();
    fixture.running.shutdown().await;

    // A cold open hydrates Run Hot State from the projection, not from Hot
    // History, preserving every combination of handoff and steer state.
    let restarted = crate::start(test_home(&root_home), 0).await.unwrap();
    {
        let state = restarted.test_fields().state.read().unwrap();
        assert!(
            state.run_addressed_by_steer(run_handoff_then_steer),
            "the addressed steer is hydrated"
        );
        assert!(
            !state.run_handed_off_without_later_steer(run_handoff_then_steer),
            "the later steer cleared the Handoff permission"
        );
        assert!(
            state.run_handed_off_without_later_steer(run_handoff_only),
            "the Handoff permission is hydrated"
        );
        assert!(
            !state.run_addressed_by_steer(run_handoff_only),
            "no steer addressed the Run"
        );
        assert!(
            state.run_handed_off_without_later_steer(run_steer_then_handoff),
            "the Handoff permission survives a prior steer"
        );
        assert!(
            state.run_addressed_by_steer(run_steer_then_handoff),
            "the prior addressed steer is hydrated"
        );
    }
    restarted.shutdown().await;
    fixture.provider.task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_thread_handoff_budget_stops_and_a_human_resets_it() {
    let (mut fixture, _outsider) = group_fixture_with_limit(
        &["Scout", "Helper"],
        vec![
            GroupReply::Hold("scout holds".to_owned()),
            GroupReply::Hold("helper holds".to_owned()),
        ],
        2,
    )
    .await;
    let scout = fixture.bots[0];
    let helper = fixture.bots[1];
    let mut root = group_message(fixture.group, "@Scout start");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let scout_run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, scout_run, "running").await;
    let scout_token = wait_run_token(&fixture, scout).await;

    let first = bot_handoff(&fixture, &scout_token, helper, "one").await;
    assert_eq!(first.status(), reqwest::StatusCode::OK, "{first:?}");
    let helper_token = wait_run_token(&fixture, helper).await;
    let second = bot_handoff(&fixture, &helper_token, scout, "two").await;
    assert_eq!(second.status(), reqwest::StatusCode::OK, "{second:?}");

    // A human Message in another Thread does not reset this Thread's budget.
    group_send(
        &mut fixture.owner,
        group_message(fixture.group, "other thread"),
    )
    .await;
    let before_events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events
        .len();
    let before_runs = fixture
        .running
        .test_fields()
        .state
        .read()
        .unwrap()
        .runs
        .len();
    let refused = bot_handoff(&fixture, &scout_token, helper, "three").await;
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    {
        let state = fixture.running.test_fields().state.read().unwrap();
        assert_eq!(state.runs.len(), before_runs);
    }
    assert_eq!(
        fixture
            .running
            .test_fields()
            .store
            .events_from(neha::seq::Seq::ZERO, 100_000)
            .await
            .unwrap()
            .events
            .len(),
        before_events
    );

    // A human Message in this Thread resets the budget.
    group_send(
        &mut fixture.owner,
        MessageSend {
            chat: fixture.group,
            text: "keep going".to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: Vec::new(),
            all_bots: false,
            reply_to: Some(root),
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        },
    )
    .await;
    let third = bot_handoff(&fixture, &scout_token, helper, "four").await;
    assert_eq!(third.status(), reqwest::StatusCode::OK, "{third:?}");
    fixture.close().await;
}

/// Group Tasks promote one Message once, update their projection on
/// reassignment, and refuse assignment by a non-creator or a Bot owner by
/// another account.
#[tokio::test(flavor = "multi_thread")]
async fn group_tasks_promote_reassign_and_refuse_unauthorized_assignment() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![GroupReply::Hold("held".to_owned())],
    )
    .await;
    let bot = fixture.bots[0];
    let other_bot = fixture.bots[1];

    // Promotion from a Message appends one addressed assignment reply.
    let sent = group_send(
        &mut fixture.member,
        group_message(fixture.group, "promote me"),
    )
    .await;
    let promoted_root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    command(
        &mut fixture.member,
        CommandCall::TaskPromote {
            message: promoted_root,
            board: None,
            title: None,
            state: None,
            assignee: Some(bot),
            tags: vec!["urgent".to_owned()],
            needs: Vec::new(),
        },
    )
    .await;
    let history = group_history(&mut fixture).await;
    let promoted = history
        .iter()
        .find(|message| message["id"] == promoted_root.to_string())
        .unwrap();
    assert_eq!(promoted["text"], "promote me");
    assert!(promoted["reply_to"].is_null());
    let replies = history
        .iter()
        .filter(|message| message["reply_to"] == promoted_root.to_string())
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["text"], "Assigned to the Bot.");
    assert_eq!(replies[0]["mentions"], json!([bot]));
    assert_eq!(replies[0]["all_bots"], false);
    let listed = command(
        &mut fixture.member,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
            after_task: None,
            limit: None,

            archived: None,
        },
    )
    .await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["assignee"], json!(bot));
    assert_eq!(listed[0]["tags"], json!(["urgent"]));

    // Reassignment updates the projection once and appends one reply.
    let assignments_before = group_history(&mut fixture)
        .await
        .iter()
        .filter(|message| message["text"] == "Assigned to the Bot.")
        .count();
    let created = command(
        &mut fixture.owner,
        CommandCall::TaskCreate {
            group: fixture.group,
            title: None,
            text: "reassign this Task".to_owned(),
            state: None,
            start_run: None,
            assignee: Some(other_bot),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let task: Id = serde_json::from_value(created["task"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::TaskUpdate {
            task,
            title: None,
            clear_title: None,
            clear_assignee: None,
            assignee: Some(bot),
            tags: None,
            needs: None,
        },
    )
    .await;
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
            after_task: None,
            limit: None,
            archived: None,
        },
    )
    .await;
    let projected = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["task"] == json!(task))
        .unwrap()
        .clone();
    assert_eq!(projected["assignee"], json!(bot));

    command(
        &mut fixture.owner,
        CommandCall::TaskUpdate {
            task,
            title: None,
            clear_title: None,
            clear_assignee: None,
            assignee: None,
            tags: Some(vec!["urgent".to_owned()]),
            needs: None,
        },
    )
    .await;
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
            after_task: None,
            limit: None,
            archived: None,
        },
    )
    .await;
    let projected = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["task"] == json!(task))
        .unwrap()
        .clone();
    assert_eq!(projected["assignee"], json!(bot));
    assert_eq!(projected["tags"], json!(["urgent"]));

    // A plain Group Task cannot clear its assignee.
    assert!(
        try_command(
            &mut fixture.owner,
            CommandCall::TaskUpdate {
                task,
                title: None,
                clear_title: None,
                clear_assignee: Some(true),
                assignee: None,
                tags: None,
                needs: None,
            },
        )
        .await
        .is_err()
    );
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
            after_task: None,
            limit: None,
            archived: None,
        },
    )
    .await;
    let projected = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["task"] == json!(task))
        .unwrap()
        .clone();
    assert_eq!(projected["assignee"], json!(bot));
    let assignments = group_history(&mut fixture)
        .await
        .iter()
        .filter(|message| message["text"] == "Assigned to the Bot.")
        .count();
    assert_eq!(assignments, assignments_before + 2);

    // Concurrent promotions of one Message create one Task.
    let sent = group_send(
        &mut fixture.member,
        group_message(fixture.group, "one root"),
    )
    .await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let (owner, member) = (&mut fixture.owner, &mut fixture.member);
    let (left, right) = tokio::join!(
        try_command(
            owner,
            CommandCall::TaskPromote {
                message: root,
                board: None,
                title: None,
                state: None,
                assignee: Some(other_bot),
                tags: Vec::new(),
                needs: Vec::new(),
            },
        ),
        try_command(
            member,
            CommandCall::TaskPromote {
                message: root,
                board: None,
                title: None,
                state: None,
                assignee: Some(other_bot),
                tags: Vec::new(),
                needs: Vec::new(),
            },
        ),
    );
    let left = left.unwrap();
    let right = right.unwrap();
    assert_eq!(left["task"], right["task"]);
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
            after_task: None,
            limit: None,

            archived: None,
        },
    )
    .await;
    let tasks = listed.as_array().unwrap();
    assert_eq!(
        tasks
            .iter()
            .filter(|task| task["root_message"] == root.to_string())
            .count(),
        1,
        "one Message promotes one Task: {tasks:?}"
    );

    // Assignment requires Group Post and access to the creator Bot.
    let created = command(
        &mut fixture.member,
        CommandCall::TaskCreate {
            group: fixture.group,
            title: None,
            text: "existing Task".to_owned(),
            state: None,
            start_run: None,
            assignee: Some(other_bot),
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let existing: Id = serde_json::from_value(created["task"].clone()).unwrap();
    let sent = group_send(
        &mut fixture.member,
        group_message(fixture.group, "promote me again"),
    )
    .await;
    let blocked_root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    let user_history = |messages: Vec<Value>| -> Vec<Value> {
        messages
            .into_iter()
            .filter(|message| message["author"]["kind"] != "bot")
            .collect()
    };
    let before = user_history(group_history(&mut fixture).await);
    let before_tasks = command(
        &mut fixture.member,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
            after_task: None,
            limit: None,
            archived: None,
        },
    )
    .await;

    assert!(
        try_command(
            &mut fixture.member,
            CommandCall::TaskCreate {
                group: fixture.group,
                title: None,
                text: "must not be created".to_owned(),
                state: None,
                start_run: None,
                assignee: Some(bot),
                tags: Vec::new(),
                needs: Vec::new(),
                file_ids: None,
                source_chat: None,
            },
        )
        .await
        .is_err()
    );
    assert!(
        try_command(
            &mut fixture.member,
            CommandCall::TaskPromote {
                message: blocked_root,
                board: None,
                title: None,
                state: None,
                assignee: Some(bot),
                tags: Vec::new(),
                needs: Vec::new(),
            },
        )
        .await
        .is_err()
    );
    assert!(
        try_command(
            &mut fixture.member,
            CommandCall::TaskUpdate {
                task: existing,
                title: None,
                clear_title: None,
                clear_assignee: None,
                assignee: Some(bot),
                tags: None,
                needs: None,
            },
        )
        .await
        .is_err()
    );
    assert_eq!(user_history(group_history(&mut fixture).await), before);
    let after_tasks = command(
        &mut fixture.member,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
            after_task: None,
            limit: None,

            archived: None,
        },
    )
    .await;
    assert_eq!(
        after_tasks, before_tasks,
        "an unauthorized assignment creates no Task"
    );
    let tasks = after_tasks.as_array().unwrap();
    assert_eq!(tasks.len(), 4);
    let existing_row = tasks
        .iter()
        .find(|row| row["task"] == json!(existing))
        .unwrap();
    assert_eq!(existing_row["assignee"], json!(other_bot));
    fixture.close().await;
}

/// A Group reader lists and shows only its attached Board; a concurrent
/// attach survives deleting another Board, and a Bot owner outside a Group
/// can remove its Bot but not add it.
#[tokio::test(flavor = "multi_thread")]
async fn group_boards_follow_membership_and_survive_concurrent_attach_and_bot_ownership() {
    let (mut fixture, mut outsider) = group_fixture(&["Scout"], Vec::new()).await;
    let created = command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            description: None,
            name: "Launch".to_owned(),
            users: vec![fixture.member_id],
            bots: Vec::new(),
            public: false,
            claimants: fixture.bots.clone(),
            tags: vec!["ops".to_owned()],
        },
    )
    .await;
    let board: Id = serde_json::from_value(created["board"].clone()).unwrap();
    crate::legacy_attachment(&fixture.running, fixture.group, board).await;

    let listed = command(
        &mut fixture.member,
        CommandCall::BoardList { archived: false },
    )
    .await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let shown = command(&mut fixture.member, CommandCall::BoardShow { board }).await;
    assert_eq!(shown["name"], json!("Launch"));
    let outsider_list = try_command(&mut outsider, CommandCall::BoardList { archived: false })
        .await
        .expect("a list is an empty answer, not a refusal");
    assert!(
        outsider_list.as_array().unwrap().is_empty(),
        "a User outside the attached Group cannot list its Board"
    );
    assert!(
        try_command(&mut outsider, CommandCall::BoardShow { board })
            .await
            .is_err(),
        "a User outside the attached Group cannot show its Board"
    );

    // Deleting one Board does not clear a concurrent attach of another.
    let created = command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            description: None,
            name: "First".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
            claimants: Vec::new(),
            tags: Vec::new(),
        },
    )
    .await;
    let first: Id = serde_json::from_value(created["board"].clone()).unwrap();
    let created = command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            description: None,
            name: "Second".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
            claimants: Vec::new(),
            tags: Vec::new(),
        },
    )
    .await;
    let second: Id = serde_json::from_value(created["board"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::BoardGrantSet {
            board: second,
            principal: neha::record::GroupPrincipal::User {
                id: fixture.member_id,
            },
            role: neha::record::GroupRole::Manage,
        },
    )
    .await;
    crate::legacy_attachment(&fixture.running, fixture.group, first).await;
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantSet {
            group: fixture.group,
            principal: neha::record::GroupPrincipal::User {
                id: fixture.member_id,
            },
            role: neha::record::GroupRole::Manage,
        },
    )
    .await;

    let (deleted, attached) = tokio::join!(
        command(
            &mut fixture.owner,
            CommandCall::BoardDelete { board: first },
        ),
        crate::legacy_attachment(&fixture.running, fixture.group, second),
    );
    assert_eq!(deleted["board"], json!(first));
    assert_eq!(attached["group"], json!(fixture.group));
    let shown = command(
        &mut fixture.owner,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    assert_eq!(
        shown["board_id"],
        json!(second),
        "the deletion must not clear the concurrent attach"
    );

    // A Bot owner outside a Group can remove its Bot but not add it.
    let bot = fixture.bots[0];
    let created = command(
        &mut fixture.member,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Second".to_owned(),
            users: vec![fixture.owner_id],
            bots: vec![bot],
            public: false,
        }),
    )
    .await;
    let group: Id = serde_json::from_value(created["group"].clone()).unwrap();
    command(
        &mut fixture.member,
        CommandCall::GroupMemberRemove {
            group,
            member: GroupMemberRef::User {
                id: fixture.owner_id,
            },
        },
    )
    .await;
    assert_eq!(
        try_command(
            &mut fixture.owner,
            CommandCall::GroupMemberAdd {
                group,
                member: GroupMemberRef::Bot { id: bot },
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound,
        "a Bot owner outside the Group cannot add itself"
    );
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group,
            member: GroupMemberRef::Bot { id: bot },
        },
    )
    .await;

    command(
        &mut fixture.owner,
        CommandCall::BotSharing(BotSharing {
            bot,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    let refused = try_command(
        &mut fixture.member,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            description: None,
            name: "Refused".to_owned(),
            users: vec![fixture.owner_id],
            bots: vec![bot],
            public: false,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidArgument);
    assert!(
        refused.1.contains("Eve cannot use Scout yet"),
        "{refused:?}"
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_board_claims_tasks_and_unlocks_dependencies() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Hold("first done".to_owned()),
            GroupReply::Text("second done".to_owned()),
            GroupReply::Hold("third done".to_owned()),
        ],
    )
    .await;
    let bot = fixture.bots[0];
    let board = command(
        &mut fixture.owner,
        CommandCall::BoardCreate {
            description: None,
            name: "Launch".to_owned(),
            users: Vec::new(),
            bots: Vec::new(),
            public: false,
            claimants: vec![bot],
            tags: Vec::new(),
        },
    )
    .await;
    let board: Id = serde_json::from_value(board["board"].clone()).unwrap();
    crate::legacy_attachment(&fixture.running, fixture.group, board).await;
    let first = command(
        &mut fixture.owner,
        CommandCall::TaskCreate {
            group: fixture.group,
            title: None,
            text: "first task".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let first_task: Id = serde_json::from_value(first["task"].clone()).unwrap();
    let first_run = {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let found = {
                let state = fixture.running.test_fields().state.read().unwrap();
                state
                    .runs
                    .values()
                    .find(|run| {
                        run.bot == bot
                            && run.chat == fixture.group
                            && run.origin == neha::record::RunOrigin::BoardTask
                            && run.status != neha::record::RunStatus::Queued
                    })
                    .map(|run| run.id)
            };
            if let Some(run) = found {
                break run;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "Task Run never started"
            );
            tokio::task::yield_now().await;
        }
    };

    let second = command(
        &mut fixture.owner,
        CommandCall::TaskCreate {
            group: fixture.group,
            title: None,
            text: "second task".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: vec![first_task],
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let second_task: Id = serde_json::from_value(second["task"].clone()).unwrap();
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: None,
            after_task: None,
            limit: None,
            archived: None,
        },
    )
    .await;
    let waiting = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task"] == json!(second_task))
        .unwrap();
    assert_eq!(waiting["state"], "waiting");
    assert!(waiting["active_run"].is_null());

    fixture.provider.release(0);
    group_run(&mut fixture.owner, first_run, "succeeded").await;
    command(
        &mut fixture.owner,
        CommandCall::TaskComplete {
            task: first_task,
            summary: None,
        },
    )
    .await;
    let second_run = {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let list = command(
                &mut fixture.owner,
                CommandCall::RunList(neha::surface::RunList {
                    chat: Some(fixture.group),
                    ..Default::default()
                }),
            )
            .await;
            let found = list["runs"].as_array().unwrap().iter().find_map(|run| {
                let id: Id = serde_json::from_value(run["run"].clone()).ok()?;
                let status = run["status"].as_str()?;
                (run["bot"] == json!(bot) && id != first_run && status != "queued").then_some(id)
            });
            if let Some(run) = found {
                break run;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the second Task never ran"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    group_run(&mut fixture.owner, second_run, "succeeded").await;
    let listed = command(
        &mut fixture.owner,
        CommandCall::TaskList {
            group: Some(fixture.group),
            board: Some(board),
            after_task: None,
            limit: None,
            archived: None,
        },
    )
    .await;
    let second = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["task"] == json!(second_task))
        .unwrap();
    assert_eq!(second["state"], "in_progress");
    let third = command(
        &mut fixture.owner,
        CommandCall::TaskCreate {
            group: fixture.group,
            title: None,
            text: "third task".to_owned(),
            state: None,
            start_run: None,
            assignee: None,
            tags: Vec::new(),
            needs: Vec::new(),
            file_ids: None,
            source_chat: None,
        },
    )
    .await;
    let third_task: Id = serde_json::from_value(third["task"].clone()).unwrap();
    let third_run = {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let found = {
                let state = fixture.running.test_fields().state.read().unwrap();
                state
                    .runs
                    .values()
                    .find(|run| {
                        run.bot == bot
                            && run.chat == fixture.group
                            && run.id != first_run
                            && run.id != second_run
                            && run.status != neha::record::RunStatus::Queued
                    })
                    .map(|run| run.id)
            };
            if let Some(run) = found {
                break run;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the third Task never ran"
            );
            tokio::task::yield_now().await;
        }
    };
    command(
        &mut fixture.owner,
        CommandCall::TaskCancel { task: third_task },
    )
    .await;
    assert_eq!(
        fixture
            .running
            .test_fields()
            .store
            .reader()
            .task_by_id(third_task)
            .await
            .unwrap()
            .expect("Task stays in tasks")
            .state,
        neha::record::TaskState::Canceled
    );
    assert_eq!(
        fixture
            .running
            .test_fields()
            .store
            .reader()
            .run_by_id(third_run)
            .await
            .unwrap()
            .unwrap()
            .status,
        neha::record::RunStatus::Cancelled
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_reply_follows_its_only_bot_and_falls_silent_with_two() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![
            GroupReply::Text("scout root".to_owned()),
            GroupReply::Text("scout natural".to_owned()),
            GroupReply::Text("helper in thread".to_owned()),
        ],
    )
    .await;
    let scout = fixture.bots[0];
    let helper = fixture.bots[1];
    let mut root = group_message(fixture.group, "@Scout root");
    root.mentions.push(scout);
    let sent = group_send(&mut fixture.owner, root).await;
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;

    // One Bot has spoken in this Thread, so an unaddressed Reply continues it.
    let mut natural = group_message(fixture.group, "carry on");
    natural.reply_to = Some(root);
    let natural = group_send(&mut fixture.owner, natural).await;
    assert_eq!(queued_bots(&natural), vec![scout]);
    let natural_run: Id = serde_json::from_value(natural["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, natural_run, "succeeded").await;

    // A second Bot joins the Thread; an unaddressed Reply is now silent.
    let mut second = group_message(fixture.group, "@Helper join");
    second.reply_to = Some(root);
    second.mentions.push(helper);
    let second = group_send(&mut fixture.owner, second).await;
    let second_run: Id = serde_json::from_value(second["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, second_run, "succeeded").await;
    let mut silent = group_message(fixture.group, "no one in particular");
    silent.reply_to = Some(root);
    let silent = group_send(&mut fixture.owner, silent).await;
    assert!(queued_bots(&silent).is_empty());

    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn downgrading_a_user_stops_that_users_runs_and_keeps_read_access() {
    let (mut fixture, _outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Hold("held".to_owned())]).await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let sent = group_send(&mut fixture.member, message).await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::GroupGrantSet {
            group: fixture.group,
            principal: neha::record::GroupPrincipal::User {
                id: fixture.member_id,
            },
            role: neha::record::GroupRole::Read,
        },
    )
    .await;
    group_run(&mut fixture.member, run, "cancelled").await;
    assert!(
        read_messages(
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
        .as_array()
        .is_some_and(|messages| !messages.is_empty())
    );
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::MessageSend(group_message(fixture.group, "read only")),
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn group_addresses_resolve_unique_names_all_replies_and_users() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout", "Helper", "Eve"],
        vec![GroupReply::Text("answered".to_owned())],
    )
    .await;
    let [scout, helper, eve] = fixture.bots.as_slice() else {
        unreachable!()
    };

    // A handwritten ambiguous name stays text. An explicit id still addresses it.
    let ambiguous = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@Eve is ambiguous"),
    )
    .await;
    assert_eq!(queued_bots(&ambiguous), Vec::<Id>::new());
    assert_eq!(ambiguous["status"], "sent");
    let mut explicit = group_message(fixture.group, "@Eve but the picker chose Scout");
    explicit.mentions.push(*eve);
    let explicit = group_send(&mut fixture.owner, explicit).await;
    assert_eq!(queued_bots(&explicit), vec![*eve]);
    group_run(
        &mut fixture.owner,
        serde_json::from_value(explicit["runs"][0]["run"].clone()).unwrap(),
        "succeeded",
    )
    .await;

    let unique = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@Helper please answer"),
    )
    .await;
    assert_eq!(queued_bots(&unique), vec![*helper]);
    let helper_run: Id = serde_json::from_value(unique["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, helper_run, "succeeded").await;

    let all = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@all please answer"),
    )
    .await;
    assert_eq!(queued_bots(&all), fixture.bots);
    assert_eq!(all["status"], "queued");
    for run in all["runs"].as_array().unwrap() {
        let run: Id = serde_json::from_value(run["run"].clone()).unwrap();
        group_run(&mut fixture.owner, run, "succeeded").await;
    }

    // A Reply to a User's Message addresses no Bot, whether the Thread has no
    // Bot participants or multiple Bot participants. A Reply to a Bot does.
    let user_only_message: Id = ambiguous["message"].as_str().unwrap().parse().unwrap();
    let mut user_only_reply = group_message(fixture.group, "replying to a User-only Message");
    user_only_reply.reply_to = Some(user_only_message);
    let user_only_reply = group_send(&mut fixture.owner, user_only_reply).await;
    assert!(queued_bots(&user_only_reply).is_empty());

    let user_message = all["message"].as_str().unwrap().parse().unwrap();
    let mut reply = group_message(fixture.group, "replying to a User");
    reply.reply_to = Some(user_message);
    let reply = group_send(&mut fixture.owner, reply).await;
    assert!(queued_bots(&reply).is_empty());

    let scout_message = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@Scout first"),
    )
    .await;
    let scout_run: Id = serde_json::from_value(scout_message["runs"][0]["run"].clone()).unwrap();
    let scout_done = group_run(&mut fixture.owner, scout_run, "succeeded").await;
    let bot_reply: Id = serde_json::from_value(scout_done["reply"].clone()).unwrap();
    let mut reply = group_message(fixture.group, "replying to the Bot");
    reply.reply_to = Some(bot_reply);
    let reply = group_send(&mut fixture.owner, reply).await;
    assert_eq!(queued_bots(&reply), vec![*scout]);

    // An explicit User address wins over that same Reply and starts no Run.
    let mut user_reply = group_message(fixture.group, "@Eve look at this");
    user_reply.reply_to = Some(bot_reply);
    user_reply.mentions.push(fixture.member_id);
    let user_reply = group_send(&mut fixture.owner, user_reply).await;
    assert!(queued_bots(&user_reply).is_empty());
    let messages = group_history(&mut fixture).await;
    let addressed = messages
        .iter()
        .find(|message| message["id"] == user_reply["message"])
        .unwrap();
    assert_eq!(addressed["mentions"], json!([fixture.member_id]));

    // A member named `all` never captures the structured address: `@all` still
    // names every Bot, including that member.
    let created = command(
        &mut fixture.owner,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "all".to_owned(),
            computer: Some(neha::surface::BotComputer::Id(fixture.computer)),
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let all_bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::BotSharing(BotSharing {
            bot: all_bot,
            access: BotAccess::Everyone,
        }),
    )
    .await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::Bot { id: all_bot },
        },
    )
    .await;
    let alias = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@all now names every Bot"),
    )
    .await;
    let mut every_bot = fixture.bots.clone();
    every_bot.push(all_bot);
    every_bot.sort_unstable();
    assert_eq!(queued_bots(&alias), every_bot);
    let mut picker = group_message(fixture.group, "every Bot from the picker");
    picker.all_bots = true;
    let picker = group_send(&mut fixture.owner, picker).await;
    assert_eq!(queued_bots(&picker), every_bot);

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_message_queues_multiple_runs_and_its_retry_keeps_the_snapshot() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![GroupReply::Text("done".to_owned())],
    )
    .await;
    let command_id = Id::new();
    let mut message = group_message(fixture.group, "@all do the work");
    message.all_bots = true;
    let first = try_command_with_id(
        &mut fixture.owner,
        command_id,
        CommandCall::MessageSend(message.clone()),
    )
    .await
    .unwrap();
    assert_eq!(first["status"], "queued");
    assert_eq!(queued_bots(&first), fixture.bots);
    assert_eq!(first["runs"].as_array().unwrap().len(), 2);
    assert!(
        first["runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|run| run["position"] == 1)
    );

    for queued in first["runs"].as_array().unwrap() {
        let run: Id = serde_json::from_value(queued["run"].clone()).unwrap();
        group_run(&mut fixture.owner, run, "succeeded").await;
    }
    let retry = try_command_with_id(
        &mut fixture.owner,
        command_id,
        CommandCall::MessageSend(message),
    )
    .await
    .unwrap();
    assert_eq!(
        retry, first,
        "completion never rewrites the enqueue snapshot"
    );
    assert_eq!(
        group_history(&mut fixture).await.len(),
        3,
        "one Message and two Bot replies"
    );
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.kind == EventKind::RunQueued
                && first["runs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|queued| event.data["run"] == queued["run"]))
            .count(),
        2
    );
    assert!(events.events.iter().all(|event| {
        event.kind != EventKind::RunQueued || event.data["settles_command"] == false
    }));

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_approval_is_visible_to_group_writers_and_only_the_machine_owner_answers() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Tool(json!({"command": "printf private-token"})),
            GroupReply::Text("done".to_owned()),
        ],
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout run it");
    message.mentions.push(fixture.bots[0]);
    let sent = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(sent["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    assert_eq!(approval["acting"], fixture.owner_id.to_string());
    assert_eq!(approval["arguments"]["command"], "printf private-token");
    assert!(approval["summary"].is_string());

    let audience = command(
        &mut fixture.member,
        CommandCall::ApprovalList {
            chat: Some(fixture.group),
        },
    )
    .await;
    let audience = audience.as_array().unwrap();
    assert_eq!(audience.len(), 1);
    assert_eq!(audience[0]["conversation"], fixture.group.to_string());
    assert_eq!(audience[0]["waiting_on"], fixture.owner_id.to_string());
    assert_eq!(audience[0]["owner_only"], true);
    assert!(audience[0].get("direct").is_none());
    assert_eq!(
        audience[0]["can_answer"], false,
        "another Group writer sees the Local Computer card but only its owner answers"
    );
    assert_eq!(audience[0]["arguments"]["command"], "printf private-token");
    assert!(audience[0]["summary"].is_string());
    assert_eq!(
        try_command(
            &mut fixture.member,
            CommandCall::ApprovalDecide {
                approval: approval_id,
                allow: true,
                lasting: true,
                outgoing_draft: None,
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::Forbidden
    );
    assert_eq!(
        try_command(
            &mut fixture.member,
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
        ErrorCode::Forbidden
    );
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: true,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    let stopped = command(&mut fixture.owner, CommandCall::RunStop { run }).await;
    assert_eq!(stopped["status"], "cancelled");
    for socket in [&mut fixture.member, &mut outsider] {
        assert_eq!(
            try_command(socket, CommandCall::RunShow { run })
                .await
                .unwrap_err()
                .0,
            ErrorCode::NotFound,
            "Group membership grants no Run diagnostics"
        );
    }
    assert_eq!(
        try_command(
            &mut outsider,
            CommandCall::ApprovalList {
                chat: Some(fixture.group),
            },
        )
        .await
        .unwrap_err()
        .0,
        ErrorCode::NotFound
    );
    assert!(
        command(
            &mut fixture.owner,
            CommandCall::RuleList {
                bot: Some(fixture.bots[0])
            }
        )
        .await
        .as_array()
        .unwrap()
        .is_empty()
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_group_members_ends_runs_but_revoking_global_access_does_not() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Hold("first".to_owned()),
            GroupReply::Hold("second".to_owned()),
            GroupReply::Hold("third".to_owned()),
        ],
    )
    .await;
    let mut addressed = group_message(fixture.group, "work");
    addressed.mentions.push(fixture.bots[0]);

    // Removing a User cancels that User's queued work, not the owner's active Run.
    let owner_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let owner_root: Id = serde_json::from_value(owner_sent["message"].clone()).unwrap();
    let owner_run: Id = serde_json::from_value(owner_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, owner_run, "running").await;
    group_wait_requests(&fixture, 1).await;
    let mut member_addressed = addressed.clone();
    member_addressed.reply_to = Some(owner_root);
    let member_sent = group_send(&mut fixture.member, member_addressed).await;
    let member_run: Id = serde_json::from_value(member_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, member_run, "queued").await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.member, member_run, "cancelled").await["status"],
        "cancelled"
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
        ErrorCode::NotFound,
        "a removed member loses the Group record at once"
    );
    assert_eq!(
        group_run(&mut fixture.owner, owner_run, "running").await["status"],
        "running"
    );
    fixture.provider.release(0);
    group_run(&mut fixture.owner, owner_run, "succeeded").await;

    // Explicitly removing a Bot ends every User's Run for that Bot.
    let owner_sent = group_send(&mut fixture.owner, addressed.clone()).await;
    let owner_run: Id = serde_json::from_value(owner_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, owner_run, "running").await;
    group_wait_requests(&fixture, 2).await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::Bot {
                id: fixture.bots[0],
            },
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.owner, owner_run, "cancelled").await["status"],
        "cancelled"
    );
    fixture.provider.release(1);
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::Bot {
                id: fixture.bots[0],
            },
        },
    )
    .await;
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

    // Losing global Bot Access leaves the Group Grant, the Bot membership,
    // the Run, and the complete Message history unchanged.
    let member_sent = group_send(&mut fixture.member, addressed).await;
    let member_run: Id = serde_json::from_value(member_sent["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.member, member_run, "running").await;
    let history = group_history(&mut fixture).await;
    command(
        &mut fixture.owner,
        CommandCall::BotSharing(BotSharing {
            bot: fixture.bots[0],
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.member, member_run, "running").await["status"],
        "running"
    );
    let shown = command(
        &mut fixture.member,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    assert!(
        shown["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| { member["member"] == json!({"kind": "user", "id": fixture.member_id}) })
    );
    assert!(
        shown["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| { member["member"] == json!({"kind": "bot", "id": fixture.bots[0]}) })
    );
    assert_eq!(group_history(&mut fixture).await, history);
    fixture.provider.release(2);
    group_run(&mut fixture.member, member_run, "succeeded").await;

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_members_access_ends_the_run_that_holds_their_steer() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Hold("the held answer".to_owned()),
            GroupReply::Text("the next answer".to_owned()),
        ],
    )
    .await;
    let mut addressed = group_message(fixture.group, "work");
    addressed.mentions.push(fixture.bots[0]);
    let sent = group_send(&mut fixture.member, addressed.clone()).await;
    let run: Id = serde_json::from_value(sent["run"].clone()).unwrap();
    let root: Id = serde_json::from_value(sent["message"].clone()).unwrap();
    group_run(&mut fixture.member, run, "running").await;
    // Running alone records the start; the held request proves the answer is
    // in flight when the steer and the removal land.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while fixture.provider.requests() < 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the member's Run asks the Provider");

    // The member's Message joins their own working Run.
    let mut steer = addressed.clone();
    steer.reply_to = Some(root);
    let steered = group_send(&mut fixture.member, steer).await;
    assert_eq!(steered["status"], "steered", "{steered}");
    assert_eq!(steered["run"], json!(run));

    // Removing the member ends the Run. The steer stays bound to it and is
    // never read: the late Provider answer records no reply.
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.member, run, "cancelled").await["status"],
        "cancelled"
    );

    // A Run queued behind the cancelled one answers only after the pump has
    // read and discarded the late Provider answer. Its success is the positive
    // barrier: no sleep and no guess about the pump's progress.
    let mut barrier_msg = addressed;
    barrier_msg.reply_to = Some(root);
    let barrier_sent = group_send(&mut fixture.owner, barrier_msg).await;
    let barrier: Id = serde_json::from_value(barrier_sent["run"].clone()).unwrap();
    fixture.provider.release(0);
    assert_eq!(
        group_run(&mut fixture.owner, barrier, "succeeded").await["status"],
        "succeeded"
    );
    assert_eq!(fixture.provider.requests(), 2);

    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    assert!(
        events
            .iter()
            .any(|event| event.kind == EventKind::RunSteered && event.data["run"] == json!(run)),
        "the steer is recorded against the Run"
    );
    let finishes = events
        .iter()
        .filter(|event| event.kind == EventKind::RunFinished && event.data["run"] == json!(run))
        .collect::<Vec<_>>();
    assert_eq!(finishes.len(), 1, "the revoked Run ends once");
    assert_eq!(finishes[0].data["status"], "cancelled");
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EventKind::RunReply && event.data["run"] == json!(run)),
        "the late answer records no reply"
    );

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_send_snapshot_survives_interruption_and_restart() {
    let (mut fixture, mut outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Hold("unfinished".to_owned())]).await;
    let command_id = Id::new();
    let mut message = group_message(fixture.group, "work");
    message.mentions.push(fixture.bots[0]);
    let first = try_command_with_id(
        &mut fixture.owner,
        command_id,
        CommandCall::MessageSend(message),
    )
    .await
    .unwrap();
    let run: Id = serde_json::from_value(first["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "running").await;
    let root = fixture.running.server_home();
    outsider.close(None).await.unwrap();
    fixture.owner.close(None).await.unwrap();
    fixture.member.close(None).await.unwrap();
    fixture.device.close(None).await.unwrap();
    fixture.running.shutdown().await;

    let restarted = crate::start(test_home(&root), 0).await.unwrap();
    let recorded = restarted
        .test_fields()
        .store
        .command(command_id)
        .await
        .unwrap()
        .expect("the send command is recorded");
    let held = recorded.result.expect("the send result is stored");
    assert_eq!(held["message"], first["message"]);
    assert_eq!(held["sender"], first["sender"]);
    assert_eq!(held["targets"][0]["run"], first["run"]);
    restarted.shutdown().await;
    fixture.provider.task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_threads_subscription_answers_unaddressed_roots_and_empty_replies_are_silent() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Text(String::new()),
            GroupReply::Text("audible".to_owned()),
        ],
    )
    .await;

    // The default mentions subscription leaves an unaddressed Message alone.
    let ignored = group_send(&mut fixture.owner, group_message(fixture.group, "ignored")).await;
    assert!(queued_bots(&ignored).is_empty());
    command(
        &mut fixture.owner,
        CommandCall::GroupBotSubscribe {
            group: fixture.group,
            bot: fixture.bots[0],
            subscription: neha::record::GroupBotSubscription::NewThreads,
        },
    )
    .await;

    let quiet = group_send(&mut fixture.owner, group_message(fixture.group, "quiet")).await;
    assert_eq!(queued_bots(&quiet), fixture.bots);
    let run: Id = serde_json::from_value(quiet["runs"][0]["run"].clone()).unwrap();
    let finished = group_run(&mut fixture.owner, run, "succeeded").await;
    assert!(finished["reply"].is_null(), "{finished}");
    assert_eq!(
        group_history(&mut fixture).await.len(),
        2,
        "no empty Bot Message"
    );
    let events = fixture
        .running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap();
    assert!(
        events.events.iter().all(|event| {
            event.kind != EventKind::MessageAdded || event.data["run"] != run.to_string()
        }),
        "a silent success records no Message"
    );
    assert!(events.events.iter().any(|event| {
        event.kind == EventKind::RunFinished
            && event.data["run"] == run.to_string()
            && event.data["reply"].is_null()
    }));

    // An address still gets an ordinary audible reply in the same mode.
    let mut addressed = group_message(fixture.group, "speak");
    addressed.mentions.push(fixture.bots[0]);
    let audible = group_send(&mut fixture.owner, addressed).await;
    let run: Id = serde_json::from_value(audible["runs"][0]["run"].clone()).unwrap();
    let finished = group_run(&mut fixture.owner, run, "succeeded").await;
    assert!(finished["reply"].is_string(), "{finished}");
    assert_eq!(group_history(&mut fixture).await.len(), 4);

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_threads_bot_ends_silently_on_no_reply_or_placeholder_punctuation() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Text("NO_REPLY".to_owned()),
            GroupReply::Text(".".to_owned()),
            GroupReply::Text("NO_REPLY".to_owned()),
            GroupReply::Text("Speaking up now.".to_owned()),
        ],
    )
    .await;
    let bot = fixture.bots[0];
    command(
        &mut fixture.owner,
        CommandCall::GroupBotSubscribe {
            group: fixture.group,
            bot,
            subscription: neha::record::GroupBotSubscription::NewThreads,
        },
    )
    .await;

    for (index, text) in ["silent one", "silent two"].into_iter().enumerate() {
        let quiet = group_send(&mut fixture.owner, group_message(fixture.group, text)).await;
        assert_eq!(queued_bots(&quiet), fixture.bots);
        let run: Id = serde_json::from_value(quiet["runs"][0]["run"].clone()).unwrap();
        let finished = group_run(&mut fixture.owner, run, "succeeded").await;
        assert!(
            finished["reply"].is_null(),
            "the sentinel and the placeholder post no Message: {finished}"
        );
        assert_eq!(
            group_history(&mut fixture).await.len(),
            index + 1,
            "only the root Messages exist"
        );
    }

    // An addressed Run must answer: a mistaken `NO_REPLY` is nudged once into
    // a real reply rather than posted literally.
    let mut addressed = group_message(fixture.group, "speak");
    addressed.mentions.push(bot);
    let audible = group_send(&mut fixture.owner, addressed).await;
    let run: Id = serde_json::from_value(audible["runs"][0]["run"].clone()).unwrap();
    let finished = group_run(&mut fixture.owner, run, "succeeded").await;
    assert!(
        finished["reply"].is_string(),
        "an addressed Run posts its answer: {finished}"
    );
    let history = group_history(&mut fixture).await;
    assert!(
        history
            .iter()
            .any(|message| message["run"] == json!(run) && message["text"] == "Speaking up now."),
        "the addressed Run is nudged into a normal answer: {history:?}"
    );
    assert!(
        !history.iter().any(|message| message["text"] == "NO_REPLY"),
        "literal NO_REPLY never leaks into the Group: {history:?}"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_side_effect_keeps_a_no_reply_run_audible() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            // A Task is visible outside the reply: the fake Computer never
            // answers an action, so the Task is the fixture's side effect.
            GroupReply::Call("task_create".to_owned(), json!({"text": "record it"})),
            GroupReply::Text("NO_REPLY".to_owned()),
            GroupReply::Text("NO_REPLY".to_owned()),
        ],
    )
    .await;
    let bot = fixture.bots[0];
    command(
        &mut fixture.owner,
        CommandCall::GroupBotSubscribe {
            group: fixture.group,
            bot,
            subscription: neha::record::GroupBotSubscription::NewThreads,
        },
    )
    .await;
    let quiet = group_send(
        &mut fixture.owner,
        group_message(fixture.group, "do the work"),
    )
    .await;
    let run: Id = serde_json::from_value(quiet["runs"][0]["run"].clone()).unwrap();
    let finished = group_run(&mut fixture.owner, run, "failed").await;
    assert_eq!(
        finished["error_code"],
        json!("empty_reply"),
        "a visible side-effect Run that insists on NO_REPLY fails cleanly instead of leaking NO_REPLY: {finished}"
    );
    let history = group_history(&mut fixture).await;
    assert!(
        !history.iter().any(|message| message["text"] == "NO_REPLY"),
        "literal NO_REPLY is never published: {history:?}"
    );
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_bot_lists_searches_and_reads_every_thread_but_no_private_chat() {
    let (mut fixture, mut _outsider) = group_fixture(
        &["Scout"],
        vec![
            // The owner's private Chat with the Bot, which a Group run must
            // never read.
            GroupReply::Text("private noted".to_owned()),
            GroupReply::Text("harbor noted".to_owned()),
            GroupReply::Text("dock noted".to_owned()),
            GroupReply::Call("search_history".to_owned(), json!({})),
            GroupReply::Call(
                "search_history".to_owned(),
                json!({"query": "harbor office"}),
            ),
            GroupReply::Call(
                "search_history".to_owned(),
                json!({"query": "secret private plan"}),
            ),
            GroupReply::Call(
                "read_history".to_owned(),
                json!({"after_seq": 1, "limit": 40}),
            ),
            GroupReply::Text("done".to_owned()),
        ],
    )
    .await;
    let scout = fixture.bots[0];

    // The owner tells the Bot something in their private Chat.
    let opened = command(&mut fixture.owner, CommandCall::ChatOpen { bot: scout }).await;
    let private_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    let private_sent = command(
        &mut fixture.owner,
        CommandCall::MessageSend(group_message(private_chat, "secret private plan")),
    )
    .await;
    let private_run: Id = serde_json::from_value(private_sent["run"].clone())
        .expect("the private Chat run is queued");
    group_run(&mut fixture.owner, private_run, "succeeded").await;

    // Two Group Threads hold different words.
    let mut harbor = group_message(fixture.group, "harbor office plan for the launch");
    harbor.mentions.push(scout);
    let harbor = group_send(&mut fixture.owner, harbor).await;
    let harbor_thread: Id = serde_json::from_value(harbor["message"].clone()).unwrap();
    let harbor_run: Id = serde_json::from_value(harbor["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, harbor_run, "succeeded").await;

    let mut dock = group_message(fixture.group, "dock schedule");
    dock.mentions.push(scout);
    let dock = group_send(&mut fixture.owner, dock).await;
    let dock_run: Id = serde_json::from_value(dock["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, dock_run, "succeeded").await;

    // A third Thread asks the Bot to recall the other two.
    let mut recall = group_message(fixture.group, "what did we decide?");
    recall.mentions.push(scout);
    let recall = group_send(&mut fixture.owner, recall).await;
    let recall_run: Id = serde_json::from_value(recall["runs"][0]["run"].clone()).unwrap();
    let shown = group_run(&mut fixture.owner, recall_run, "succeeded").await;
    assert!(
        shown["actions"].as_array().unwrap().is_empty(),
        "the history tools record no action: {shown}"
    );

    let store = fixture.running.test_fields().store;
    let events = store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let answers: Vec<serde_json::Value> = events
        .iter()
        .filter(|event| event.kind == EventKind::MemoryAnswered)
        .filter(|event| event.data["run"] == json!(recall_run))
        .map(|event| {
            serde_json::from_str(event.data["answer"].as_str().expect("an answer"))
                .expect("a history answer is JSON")
        })
        .collect();
    assert_eq!(
        answers.len(),
        4,
        "the recall run recorded its four answers: {events:?}"
    );

    // The Group list names the Threads whose activity the Run already knew.
    let threads = answers[0]["threads"].as_array().unwrap();
    assert_eq!(answers[0]["scope"], "group");
    assert!(
        threads
            .iter()
            .any(|thread| thread["thread"] == harbor_thread.to_string()),
        "the Threads list names the harbor Thread: {threads:?}"
    );

    // The search with words reaches across Threads and finds the harbor
    // Thread's original wording.
    let search = &answers[1];
    assert_eq!(search["scope"], "group");
    let matched = search["matches"]
        .as_array()
        .unwrap()
        .first()
        .expect("the Group search found the harbor Thread");
    assert_eq!(matched["thread"], harbor_thread.to_string());
    assert!(
        matched["snippet"]
            .as_str()
            .unwrap()
            .contains("harbor office"),
        "{matched}"
    );

    // The private Chat's words are not in the Group's record.
    assert_eq!(
        answers[2]["matches"].as_array().unwrap().len(),
        0,
        "a Group run never reads a private Chat: {}",
        answers[2]
    );

    // The window reads the original Group Messages back.
    let texts: Vec<&str> = answers[3]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|message| message["text"].as_str())
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text.contains("harbor office plan for the launch")),
        "the window read the original Message: {texts:?}"
    );

    _outsider.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_around_read_locks_to_its_thread_and_mid_run_removal_fails_closed() {
    let (mut fixture, mut outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Text("harbor reply".to_owned()),
            GroupReply::Text("dock reply".to_owned()),
            GroupReply::Text("followup reply".to_owned()),
            // Replaced once we learn harbor_root_seq.
            GroupReply::Hold("placeholder".to_owned()),
            GroupReply::Call("read_history".to_owned(), json!({"thread": Id::new()})),
            GroupReply::Text("done".to_owned()),
            // Held until the acting member is removed mid-run.
            GroupReply::Hold("placeholder".to_owned()),
            GroupReply::Text("barrier succeeded".to_owned()),
        ],
    )
    .await;
    let scout = fixture.bots[0];

    // Two interleaved Group Threads: harbor root -> dock root -> harbor follow-up.
    let mut harbor = group_message(fixture.group, "harbor thread root");
    harbor.mentions.push(scout);
    let harbor = group_send(&mut fixture.owner, harbor).await;
    let harbor_thread: Id = serde_json::from_value(harbor["message"].clone()).unwrap();
    let harbor_run: Id = serde_json::from_value(harbor["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, harbor_run, "succeeded").await;

    let mut dock = group_message(fixture.group, "dock thread interleaved");
    dock.mentions.push(scout);
    let dock = group_send(&mut fixture.owner, dock).await;
    let dock_run: Id = serde_json::from_value(dock["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, dock_run, "succeeded").await;

    let mut harbor_followup = group_message(fixture.group, "harbor thread followup");
    harbor_followup.reply_to = Some(harbor_thread);
    harbor_followup.mentions.push(scout);
    let harbor_followup = group_send(&mut fixture.owner, harbor_followup).await;
    let followup_run: Id =
        serde_json::from_value(harbor_followup["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, followup_run, "succeeded").await;

    let harbor_root_seq = fixture
        .running
        .test_fields()
        .store
        .reader()
        .messages_after(fixture.group, None, neha::seq::Seq::ZERO, None)
        .await
        .unwrap()
        .into_iter()
        .find(|message| message.id == harbor_thread)
        .expect("the harbor root is projected")
        .seq
        .as_i64();

    // Start a Run that reads around harbor_root_seq without naming a thread,
    // plus a second call naming an unknown thread.
    fixture.provider.set_reply(
        3,
        GroupReply::Call(
            "read_history".to_owned(),
            json!({"around_seq": harbor_root_seq, "limit": 10}),
        ),
    );
    fixture.provider.release(0);
    let mut ask = group_message(fixture.group, "read around harbor");
    ask.mentions.push(scout);
    let ask = group_send(&mut fixture.owner, ask).await;
    let ask_run: Id = serde_json::from_value(ask["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, ask_run, "succeeded").await;

    let store = fixture.running.test_fields().store;
    let events = store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let ask_answers: Vec<String> = events
        .iter()
        .filter(|event| event.kind == EventKind::MemoryAnswered)
        .filter(|event| event.data["run"] == json!(ask_run))
        .map(|event| event.data["answer"].as_str().expect("an answer").to_owned())
        .collect();
    assert_eq!(ask_answers.len(), 2, "{ask_answers:?}");
    let window: serde_json::Value = serde_json::from_str(&ask_answers[0]).unwrap();
    let messages = window["messages"].as_array().unwrap();
    assert!(
        messages.len() >= 2,
        "harbor root and follow-up both appear: {window}"
    );
    assert!(
        messages
            .iter()
            .all(|message| message["thread"] == harbor_thread.to_string()),
        "around_seq stays locked to the anchor Thread and never interleaves dock: {window}"
    );
    assert!(
        ask_answers[1].contains("has no Thread"),
        "an unknown Thread UUID is refused: {}",
        ask_answers[1]
    );

    // Now start a Run acting for `member`, hold the Model reply, remove
    // `member` from the Group mid-run, and release a `search_history` call:
    // the removal cancels the Run and a barrier Run proves the late tool call
    // was discarded without recording or leaking any Group Messages.
    let mut member_ask = group_message(fixture.group, "search while removed");
    member_ask.mentions.push(scout);
    let member_ask = group_send(&mut fixture.member, member_ask).await;
    let member_root: Id = serde_json::from_value(member_ask["message"].clone()).unwrap();
    let member_run: Id = serde_json::from_value(member_ask["runs"][0]["run"].clone()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while fixture.provider.requests() < 7 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the member Run reached the Model");
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberRemove {
            group: fixture.group,
            member: GroupMemberRef::User {
                id: fixture.member_id,
            },
        },
    )
    .await;
    assert_eq!(
        group_run(&mut fixture.member, member_run, "cancelled").await["status"],
        "cancelled"
    );

    // Queue a barrier Run behind the cancelled one before releasing the gate,
    // so its completion proves the pump consumed and discarded the late reply.
    let mut barrier_msg = group_message(fixture.group, "barrier after removal");
    barrier_msg.mentions.push(scout);
    barrier_msg.reply_to = Some(member_root);
    let barrier_sent = group_send(&mut fixture.owner, barrier_msg).await;
    let barrier_run: Id = serde_json::from_value(barrier_sent["runs"][0]["run"].clone()).unwrap();
    fixture.provider.set_reply(
        6,
        GroupReply::Call("search_history".to_owned(), json!({"query": "harbor"})),
    );
    fixture.provider.release(1);
    assert_eq!(
        group_run(&mut fixture.owner, barrier_run, "succeeded").await["status"],
        "succeeded"
    );
    assert_eq!(fixture.provider.requests(), 8);

    let events = store
        .events_from(neha::seq::Seq::ZERO, 100_000)
        .await
        .unwrap()
        .events;
    let member_answers: Vec<&str> = events
        .iter()
        .filter(|event| event.kind == EventKind::MemoryAnswered)
        .filter(|event| event.data["run"] == json!(member_run))
        .map(|event| event.data["answer"].as_str().expect("an answer"))
        .collect();
    assert!(
        member_answers.is_empty(),
        "a removed member's late search_history call records no answer: {member_answers:?}"
    );

    outsider.close(None).await.unwrap();
    fixture.close().await;
}
