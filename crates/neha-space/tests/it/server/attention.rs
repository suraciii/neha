//! `attention_list`: the one authoritative list of requests waiting for a User.

use std::time::Duration;

use neha::record::{EventKind, GroupPrincipal, GroupRole};
use neha::surface::ServerFrame;

use super::*;

/// Connects a Local daemon whose screen the owner may control.
async fn screen_daemon(running: &Running, token: &str, computer: Id) -> Socket {
    let mut device = raw_computer(running, token).await;
    let hello = json!({
        "type": "hello",
        "version": CHANNEL_VERSION,
        "computer": computer,
        "workspace": MACHINE_WORKSPACE,
        "sandbox": true,
        "supports_screen": true,
        "supports_local_viewing": true,
        "supports_local_control": true,
        "supports_app_control": false,
        "permissions": [],
    });
    device
        .send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();
    device
}

/// Sends a Group Message that addresses one Bot.
async fn send_to_group(socket: &mut Socket, group: Id, bot: Id, text: &str) -> Id {
    let queued = command(
        socket,
        Id::new(),
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat: group,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions: vec![bot],
            all_bots: false,
            reply_to: None,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        }),
    )
    .await;

    run_of(&queued)
}

/// The attention items one account reads, in the Space's order.
async fn attention(socket: &mut Socket) -> Vec<Value> {
    match command(socket, Id::new(), CommandCall::AttentionList).await["items"].clone() {
        Value::Array(items) => items,
        other => panic!("expected attention items, got {other}"),
    }
}

/// Waits for the live Question request one Group Question records.
async fn next_question_request(socket: &mut Socket, question: Id) -> neha::record::Event {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match next_frame(socket, None).await {
                ServerFrame::Event { event }
                    if event.kind == EventKind::QuestionRequested
                        && event.data["question"] == json!(question) =>
                {
                    return event;
                }
                ServerFrame::Snapshot { events, .. } => {
                    if let Some(event) = events.into_iter().find(|event| {
                        event.kind == EventKind::QuestionRequested
                            && event.data["question"] == json!(question)
                    }) {
                        return event;
                    }
                }
                ServerFrame::Event { .. } | ServerFrame::Heartbeat { .. } => {}
                other => panic!("unexpected frame waiting for the Question: {other:?}"),
            }
        }
    })
    .await
    .expect("the Question request reaches a Group reader")
}

/// The ids of one answer's items, in the order the Space wrote them.
fn ids(items: &[Value]) -> Vec<Id> {
    items.iter().map(|item| id_of(&item["id"])).collect()
}

/// Fails when two adjacent items break the `(created_at, id)` order.
fn assert_ordered(items: &[Value]) {
    use std::str::FromStr as _;

    use neha::time::Timestamp;

    let mut previous: Option<(Timestamp, String)> = None;
    for item in items {
        // Compare instants, not their serialized text: the same millisecond may
        // print as `.8Z` or `.883Z`, which sorts the wrong way as a string.
        let key = (
            Timestamp::from_str(item["created_at"].as_str().unwrap()).unwrap(),
            item["id"].as_str().unwrap().to_owned(),
        );
        if let Some(previous) = previous {
            assert!(
                previous < key,
                "attention items are ordered by (created_at, id): {previous:?} then {key:?}"
            );
        }
        previous = Some(key);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn attention_list_joins_every_wait_and_keeps_credentials_with_their_acting_user() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_token) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool(
            "ask_user",
            json!({"text": "Which environment should I change?"}),
        ),
        tool("shell", json!({"command": "pwd"})),
        tool(
            "request_credential",
            json!({
                "label": "Deploy key",
                "purpose": "Push the release",
                "kind": "secret",
                "name": "site-api-key",
            }),
        ),
        tool("ask_user", json!({"text": "Choose the release channel."})),
        tool("request_control", json!({"reason": "Sign in to the bank."})),
        // Resumed steps read one more reply each.
        text("done"),
        text("done again"),
        text("done once more"),
    ])
    .await;
    command(&mut owner, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut owner, &running).await;
    let created = command(&mut owner, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot = id_of(&created["bot"]["id"]);
    let chat = id_of(&created["chat"]["id"]);
    // A second Bot keeps the takeover request out of the Chat a Question holds:
    // a new Message there would answer the Question instead of starting a Run.
    let pilot = command(&mut owner, Id::new(), add_bot("Pilot", Some(computer))).await;
    let pilot_bot = id_of(&pilot["bot"]["id"]);
    let pilot_chat = id_of(&pilot["chat"]["id"]);
    let mut device = screen_daemon(&running, &machine, computer).await;
    wait_online(&mut owner, computer).await;

    // A second member with Post reads the Group but never the credential, and
    // a Read-only member reads the Group's record without answering its waits.
    let (member, member_token) = add_joined_member(&running, "Grace").await;
    let mut reader = open_socket_with(&running, &member_token, &[]).await;
    let (read_only, read_only_token) = add_joined_member(&running, "Reader").await;
    let mut bystander = open_socket_with(&running, &read_only_token, &[]).await;

    // 1. A Chat Question.
    let question_run = run_of(&submit(&mut owner, chat, "choose", None).await);
    let question = id_of(&wait_status(&mut owner, question_run, "waiting").await["question"]);

    // 2. A Group Approval for a Shell Action.
    let group = id_of(
        &command(
            &mut owner,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Work".to_owned(),
                users: vec![member],
                bots: vec![bot],
                public: false,
            }),
        )
        .await["group"],
    );
    command(
        &mut owner,
        Id::new(),
        CommandCall::GroupGrantSet {
            group,
            principal: GroupPrincipal::User { id: read_only },
            role: GroupRole::Read,
        },
    )
    .await;
    let approval_run = send_to_group(&mut owner, group, bot, "run pwd").await;
    wait_status(&mut owner, approval_run, "waiting").await;
    let approval = id_of(&approval_for_run(&mut owner, approval_run).await["approval"]);

    // 3. A Group Credential request.
    let credential_run = send_to_group(&mut owner, group, bot, "deploy the release").await;
    let request = id_of(&wait_status(&mut owner, credential_run, "waiting").await["vault_request"]);

    // 4. A Group Question. The member and the Read-only member both open a
    // live stream first: the Question request reaches every Group reader, and
    // the Space decides who may answer it.
    subscribe(&mut reader).await;
    subscribe(&mut bystander).await;
    let group_question_run = send_to_group(&mut owner, group, bot, "choose the channel").await;
    let shown = wait_status(&mut owner, group_question_run, "waiting").await;
    let group_question = id_of(&shown["question"]);
    let reached = next_question_request(&mut reader, group_question).await;
    assert_eq!(reached.kind, EventKind::QuestionRequested);
    assert_eq!(reached.data["chat"], json!(group));
    assert_eq!(
        reached.data["input"]["text"], "Choose the release channel.",
        "the request carries the Card's question to every Group reader"
    );
    // A Read-only member receives the same request but may not answer it.
    next_question_request(&mut bystander, group_question).await;

    // 5. A screen takeover request in the second Bot's private Chat.
    let control_request_run = run_of(&submit(&mut owner, pilot_chat, "sign in", None).await);
    let shown = wait_status(&mut owner, control_request_run, "waiting").await;
    assert_eq!(shown["waiting"]["reason"], "control_request");
    let takeover = id_of(&shown["waiting"]["request"]);
    assert_ne!(pilot_bot, bot);

    // The acting User reads every wait, one item each.
    let listed = attention(&mut owner).await;
    assert_eq!(
        ids(&listed),
        vec![question, approval, request, group_question, takeover]
    );
    assert_ordered(&listed);
    let kinds: Vec<&str> = listed
        .iter()
        .map(|item| item["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "question",
            "approval",
            "credential",
            "question",
            "control_request"
        ]
    );
    let conversations: Vec<(Id, &str)> = listed
        .iter()
        .map(|item| {
            (
                id_of(&item["conversation"]),
                item["conversation_kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        conversations,
        [
            (chat, "chat"),
            (group, "group"),
            (group, "group"),
            (group, "group"),
            (pilot_chat, "chat"),
        ]
    );
    let acting = id_of(&listed[0]["question"]["acting"]);
    assert!(
        listed
            .iter()
            .all(|item| id_of(&item["waiting_on"]) == acting),
        "every item names the acting User"
    );
    // The payloads hydrate the client's own projections.
    assert_eq!(
        listed[0]["question"]["input"]["text"],
        "Which environment should I change?"
    );
    assert_eq!(listed[1]["approval"]["chat"], json!(group));
    assert_eq!(listed[2]["request"]["request"], json!(request));
    assert_eq!(
        listed[3]["question"]["input"]["text"],
        "Choose the release channel."
    );
    assert_eq!(listed[3]["question"]["direct"], json!(true));
    assert_eq!(listed[3]["question"]["can_answer"], json!(true));
    assert_eq!(id_of(&listed[3]["question"]["waiting_on"]), acting);
    assert_eq!(listed[4]["wait"]["reason"], "control_request");

    // The other member with Post may cover the Group Question (L2) through
    // its own Question list, but L2 never enters the global attention list;
    // the Local Computer's Approval belongs to the machine's owner, and they
    // read neither the acting User's Chat Question, takeover, nor credential
    // request.
    let member_items = attention(&mut reader).await;
    assert!(
        member_items.is_empty(),
        "another member's L2 Question stays out of global attention"
    );
    let member_questions = command(
        &mut reader,
        Id::new(),
        CommandCall::QuestionList {
            conversation: group,
        },
    )
    .await;
    let member_question = member_questions
        .as_array()
        .expect("a Question list")
        .iter()
        .find(|question| id_of(&question["question"]) == group_question)
        .expect("the Group Question is still readable");
    assert_eq!(member_question["chat"], json!(group));
    assert_eq!(member_question["can_answer"], json!(true));
    assert_eq!(member_question["direct"], json!(false));
    assert_eq!(id_of(&member_question["waiting_on"]), acting);
    let group_cards = command(
        &mut reader,
        Id::new(),
        CommandCall::ApprovalList { chat: Some(group) },
    )
    .await;
    let group_cards = group_cards.as_array().expect("an Approval list");
    assert_eq!(group_cards.len(), 1);
    assert_eq!(
        group_cards[0]["can_answer"], false,
        "a non-owner sees the bounded card but cannot answer the Local Computer"
    );
    // A Read-only member reads the record but answers neither wait.
    assert!(
        attention(&mut bystander).await.is_empty(),
        "a Read-only member is never marked answerable"
    );

    // Answering, denying, declining, skipping, and cancelling each drop their
    // item at once: the list is derived from live state, not from a cached read.
    command(
        &mut owner,
        Id::new(),
        CommandCall::QuestionDecide {
            question,
            decision: neha::record::QuestionAnswer::Answered {
                text: "Staging".to_owned(),
                option: None,
                options: None,
                answers: None,
            },
        },
    )
    .await;
    assert_eq!(
        ids(&attention(&mut owner).await),
        vec![approval, request, group_question, takeover]
    );
    command(
        &mut owner,
        Id::new(),
        CommandCall::ApprovalDecide {
            approval,
            allow: false,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    assert_eq!(
        ids(&attention(&mut owner).await),
        vec![request, group_question, takeover]
    );
    assert!(attention(&mut reader).await.is_empty());
    command(&mut owner, Id::new(), CommandCall::VaultDecline { request }).await;
    assert_eq!(
        ids(&attention(&mut owner).await),
        vec![group_question, takeover]
    );
    // The other member's Post lets them skip a Group Question.
    command(
        &mut reader,
        Id::new(),
        CommandCall::QuestionDecide {
            question: group_question,
            decision: neha::record::QuestionAnswer::Skipped,
        },
    )
    .await;
    assert_eq!(ids(&attention(&mut owner).await), vec![takeover]);
    assert!(attention(&mut reader).await.is_empty());
    command(
        &mut owner,
        Id::new(),
        CommandCall::RunStop {
            run: control_request_run,
        },
    )
    .await;
    assert!(
        attention(&mut owner).await.is_empty(),
        "a cancelled takeover Run leaves no waiting item"
    );

    device.close(None).await.unwrap();
    reader.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_attention_endpoint_requires_auth_dedups_bots_respects_mutes_and_omits_bodies() {
    use neha::record::NotificationScope;

    let (_dir, running, invite) = running().await;
    let client = http_client();
    let url = format!("{}/api/space/attention", running.url());

    // 1. Unauthenticated requests are rejected with 401.
    let unauth = client.get(&url).send().await.unwrap();
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

    let (mut owner, owner_token) = admin(&running, &invite).await;
    // Open the owner's socket so the test can toggle mutes.
    let mut mute_socket = open_socket_with(&running, &owner_token, &[]).await;

    let secret_question = "CONFIDENTIAL_QUESTION_BODY_DO_NOT_LEAK";
    let secret_command = "echo CONFIDENTIAL_SHELL_CMD_DO_NOT_LEAK";
    let secret_purpose = "CONFIDENTIAL_VAULT_PURPOSE_DO_NOT_LEAK";
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool("ask_user", json!({"text": secret_question})),
        tool("shell", json!({"command": secret_command})),
        tool(
            "request_credential",
            json!({
                "label": "Secret Key",
                "purpose": secret_purpose,
                "kind": "secret",
                "name": "secret-key",
            }),
        ),
        text("done"),
    ])
    .await;
    command(&mut owner, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut owner, &running).await;
    let scout_created = command(&mut owner, Id::new(), add_bot("Scout", Some(computer))).await;
    let scout = id_of(&scout_created["bot"]["id"]);
    let scout_chat = id_of(&scout_created["chat"]["id"]);
    let pilot_created = command(&mut owner, Id::new(), add_bot("Pilot", Some(computer))).await;
    let _pilot = id_of(&pilot_created["bot"]["id"]);
    let pilot_chat = id_of(&pilot_created["chat"]["id"]);
    let mut device = screen_daemon(&running, &machine, computer).await;
    wait_online(&mut owner, computer).await;

    // Empty Space reports 0 waiting bots and no items.
    let empty: Value = client
        .get(&url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        empty,
        json!({"waiting_bots": 0, "waiting_requests": 0, "items": []})
    );

    // Create two waits for the SAME Bot (Scout) — a Question in Scout's Chat
    // and an Approval in a Group — plus a Vault request for a SECOND Bot (Pilot).
    let q_run = run_of(&submit(&mut owner, scout_chat, "ask me", None).await);
    let q_id = id_of(&wait_status(&mut owner, q_run, "waiting").await["question"]);

    let group = id_of(
        &command(
            &mut owner,
            Id::new(),
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                description: None,
                name: "Ops".to_owned(),
                users: Vec::new(),
                bots: vec![scout],
                public: false,
            }),
        )
        .await["group"],
    );
    let a_run = send_to_group(&mut owner, group, scout, "run command").await;
    wait_status(&mut owner, a_run, "waiting").await;
    let a_id = id_of(&approval_for_run(&mut owner, a_run).await["approval"]);

    let v_run = run_of(&submit(&mut owner, pilot_chat, "need cred", None).await);
    let v_id = id_of(&wait_status(&mut owner, v_run, "waiting").await["vault_request"]);

    // 3 waiting items across 2 distinct Bots -> waiting_bots MUST be 2.
    let raw_text = client
        .get(&url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    // Privacy: no message body, question text, command, or vault purpose leaks.
    assert!(
        !raw_text.contains(secret_question),
        "question leaked: {raw_text}"
    );
    assert!(
        !raw_text.contains(secret_command),
        "command leaked: {raw_text}"
    );
    assert!(
        !raw_text.contains(secret_purpose),
        "purpose leaked: {raw_text}"
    );
    assert!(!raw_text.contains("ask me"), "chat body leaked: {raw_text}");

    let body: Value = serde_json::from_str(&raw_text).unwrap();
    assert_eq!(body["waiting_bots"], 2);
    assert_eq!(body["waiting_requests"], 3);
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    // Verify exact minimal schema on every item.
    for item in items {
        let map = item.as_object().unwrap();
        let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["bot_name", "conversation", "id", "kind", "muted"]);
    }
    assert_eq!(
        items[0],
        json!({
            "id": q_id,
            "kind": "question",
            "bot_name": "Scout",
            "conversation": scout_chat,
            "muted": false,
        })
    );
    assert_eq!(
        items[1],
        json!({
            "id": a_id,
            "kind": "approval",
            "bot_name": "Scout",
            "conversation": group,
            "muted": false,
        })
    );
    assert_eq!(
        items[2],
        json!({
            "id": v_id,
            "kind": "vault",
            "bot_name": "Pilot",
            "conversation": pilot_chat,
            "muted": false,
        })
    );

    // Mute the Ops Group: only the group approval becomes muted=true; Scout's
    // private Chat question and Pilot's vault request stay muted=false.
    command(
        &mut mute_socket,
        Id::new(),
        CommandCall::NotificationMute {
            scope: NotificationScope::Group { group },
            muted: true,
        },
    )
    .await;
    let after_group_mute: Value = client
        .get(&url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_group_mute["waiting_bots"], 2);
    assert_eq!(after_group_mute["waiting_requests"], 2);
    assert_eq!(after_group_mute["items"][0]["muted"], false);
    assert_eq!(after_group_mute["items"][1]["muted"], true);
    assert_eq!(after_group_mute["items"][2]["muted"], false);

    // Mute the whole Space: all items report muted=true.
    command(
        &mut mute_socket,
        Id::new(),
        CommandCall::NotificationMute {
            scope: NotificationScope::Space,
            muted: true,
        },
    )
    .await;
    let after_space_mute: Value = client
        .get(&url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        after_space_mute["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["muted"] == true),
        "Space-wide mute must mark every item muted: {after_space_mute}"
    );
    assert_eq!(after_space_mute["waiting_requests"], 0);

    device.close(None).await.unwrap();
    mute_socket.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn attention_lists_soft_summons_auto_dismisses_on_reply_and_dismisses_idempotently() {
    let (_dir, running, invite) = running().await;
    let (mut owner, _owner_token) = admin(&running, &invite).await;
    let (base, provider_task, _recorded) = scripted_provider_recording(vec![
        tool(
            "ping_user",
            json!({"kind": "decision", "reason": "Choose the deploy window"}),
        ),
        text("I need your decision."),
        text("Acknowledged."),
        tool(
            "ping_user",
            json!({"kind": "material", "reason": "Send the manifest"}),
        ),
        text("Please send the manifest."),
    ])
    .await;
    command(&mut owner, Id::new(), provider_add(base)).await;
    let (computer, machine) = paired_computer(&mut owner, &running).await;
    let created = command(&mut owner, Id::new(), add_bot("Scout", Some(computer))).await;
    let bot = id_of(&created["bot"]["id"]);
    let chat = id_of(&created["chat"]["id"]);
    let mut device = screen_daemon(&running, &machine, computer).await;
    wait_online(&mut owner, computer).await;

    // 1. A `ping_user` call attaches a soft summon to the final Message.
    let run = run_of(&submit(&mut owner, chat, "plan the deploy", None).await);
    let finished = wait_run(&mut owner, run).await;
    assert_eq!(finished["status"], "succeeded");
    let listed = command(&mut owner, Id::new(), CommandCall::AttentionList).await;
    assert_eq!(listed["waiting_requests"], 1);
    let summons = listed["summons"].as_array().expect("the summons list");
    assert_eq!(summons.len(), 1);
    let first = &summons[0];
    assert_eq!(first["kind"], "decision");
    assert_eq!(first["reason"], "Choose the deploy window");
    assert_eq!(first["conversation"], json!(chat));
    assert_eq!(first["conversation_kind"], "chat");
    assert_eq!(first["bot"], json!(bot));
    let owner_id = id_of(&first["waiting_on"]);
    assert_eq!(first["users"], json!([owner_id]));
    assert_eq!(first["message"], finished["reply"]);

    // 2. A later User reply in the same Conversation auto-dismisses it.
    let run = run_of(&submit(&mut owner, chat, "morning", None).await);
    let finished = wait_run(&mut owner, run).await;
    assert_eq!(finished["status"], "succeeded");
    let listed = command(&mut owner, Id::new(), CommandCall::AttentionList).await;
    assert_eq!(
        listed
            .get("waiting_requests")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        0
    );
    assert!(
        listed
            .get("summons")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty),
        "a User reply settles the soft summon"
    );

    // 3. Another summon can be dismissed manually; replaying the same command
    // identity returns the same answer and writes no second dismissal.
    let run = run_of(&submit(&mut owner, chat, "prepare release", None).await);
    let finished = wait_run(&mut owner, run).await;
    assert_eq!(finished["status"], "succeeded");
    let listed = command(&mut owner, Id::new(), CommandCall::AttentionList).await;
    let summons = listed["summons"].as_array().expect("the summons list");
    assert_eq!(summons.len(), 1);
    assert_eq!(summons[0]["kind"], "material");
    let summon = id_of(&summons[0]["summon"]);
    let command_id = Id::new();
    let first = command(
        &mut owner,
        command_id,
        CommandCall::SummonDismiss { summon },
    )
    .await;
    assert_eq!(first, json!({"dismissed": summon}));
    let replay = command(
        &mut owner,
        command_id,
        CommandCall::SummonDismiss { summon },
    )
    .await;
    assert_eq!(replay, first);
    let listed = command(&mut owner, Id::new(), CommandCall::AttentionList).await;
    assert_eq!(
        listed
            .get("waiting_requests")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        0
    );
    assert!(
        listed
            .get("summons")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    );

    device.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}
