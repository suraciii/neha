//! `attention_list`: the one authoritative list of requests waiting for a User.

use std::time::Duration;

use neha::record::{EventKind, GroupPrincipal, GroupRole};
use neha::surface::{QUESTION_CAPABILITY, ServerFrame};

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
        tool(
            "request_takeover",
            json!({"reason": "Sign in to the bank."}),
        ),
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
    let mut reader = open_socket_with(&running, &member_token, &[QUESTION_CAPABILITY]).await;
    let (read_only, read_only_token) = add_joined_member(&running, "Reader").await;
    let mut bystander = open_socket_with(&running, &read_only_token, &[QUESTION_CAPABILITY]).await;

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
    let takeover_run = run_of(&submit(&mut owner, pilot_chat, "sign in", None).await);
    let shown = wait_status(&mut owner, takeover_run, "waiting").await;
    assert_eq!(shown["waiting"]["reason"], "takeover");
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
        ["question", "approval", "credential", "question", "takeover"]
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
    assert_eq!(listed[4]["wait"]["reason"], "takeover");

    // The other member with Post may answer the Group Question, but the
    // Local Computer's Approval belongs to the machine's owner, and they read
    // neither the acting User's Chat Question, takeover, nor credential
    // request.
    let member_items = attention(&mut reader).await;
    assert_eq!(ids(&member_items), vec![group_question]);
    assert_eq!(member_items[0]["conversation"], json!(group));
    assert_eq!(member_items[0]["conversation_kind"], "group");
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
            decision: neha::record::QuestionDecision::Answered {
                text: "Staging".to_owned(),
                option: None,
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
    assert_eq!(ids(&attention(&mut reader).await), vec![group_question]);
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
            decision: neha::record::QuestionDecision::Skipped,
        },
    )
    .await;
    assert_eq!(ids(&attention(&mut owner).await), vec![takeover]);
    assert!(attention(&mut reader).await.is_empty());
    command(
        &mut owner,
        Id::new(),
        CommandCall::RunStop { run: takeover_run },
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
