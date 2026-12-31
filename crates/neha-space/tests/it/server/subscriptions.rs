//! Socket protocol, subscriptions, cursors, and event streaming.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn the_socket_requires_a_token_and_answers_hello() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let socket = format!("ws://{}/api/socket", running.addr);

    let anonymous = tokio_tungstenite::connect_async(socket.clone()).await;
    assert!(anonymous.is_err());

    let mut request = socket.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(tokio_tungstenite::tungstenite::Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let reply = socket.next().await.unwrap().unwrap();
    let frame: ServerFrame = serde_json::from_str(reply.to_text().unwrap()).unwrap();

    assert_eq!(
        frame,
        ServerFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: vec![
                neha::surface::SUBSCRIBE_TAIL_CAPABILITY.to_owned(),
                neha::surface::MESSAGE_FILES_CAPABILITY.to_owned(),
                neha::surface::OUTGOING_DRAFT_CAPABILITY.to_owned(),
                neha::surface::AUTOMATION_WORKDAYS_CAPABILITY.to_owned(),
                neha::surface::FEATURE_FLAGS_CAPABILITY.to_owned(),
                neha::surface::LABS_CAPABILITY.to_owned(),
                neha::surface::VOICE_INPUT_CAPABILITY.to_owned(),
                neha::surface::VOICE_SPEECH_CAPABILITY.to_owned(),
                neha::surface::VOICE_SESSION_CAPABILITY.to_owned(),
                neha::surface::READ_STATE_CAPABILITY.to_owned(),
                neha::surface::SPACE_LIMITS_CAPABILITY.to_owned(),
                neha::surface::WINDOW_PREVIEWS_CAPABILITY.to_owned(),
                neha::surface::DEFERRED_WAKES_CAPABILITY.to_owned(),
            ],
            release: None,
        }
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn space_limits_events_are_gated_by_the_new_client_capability() {
    let (_dir, running, invite) = running().await;
    let (mut writer, token) = admin(&running, &invite).await;
    let mut capable =
        open_socket_with(&running, &token, &[neha::surface::SPACE_LIMITS_CAPABILITY]).await;
    let mut legacy = open_socket_with(&running, &token, &[]).await;
    for socket in [&mut capable, &mut legacy] {
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Subscribe {
                    id: Id::new(),
                    cursor: None,
                    tail: true,
                    limit: Some(100),
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        assert!(matches!(
            next_frame(socket, None).await,
            ServerFrame::Snapshot { .. }
        ));
    }

    let result = command(
        &mut writer,
        Id::new(),
        CommandCall::SpaceLimitsUpdate(neha::surface::SpaceLimitsUpdate {
            max_concurrent_runs_per_bot: neha::surface::SpaceLimitPatch::Set(2),
            max_concurrent_subagents: neha::surface::SpaceLimitPatch::Keep,
            automations_concurrent: neha::surface::SpaceLimitPatch::Keep,
        }),
    )
    .await;
    assert_eq!(result["limits"]["max_concurrent_runs_per_bot"]["value"], 2);

    let event = next_live_event(&mut capable, EventKind::SpaceLimitsUpdated).await;
    assert_eq!(event.data["max_concurrent_runs_per_bot"], 2);
    let unexpected = tokio::time::timeout(Duration::from_millis(300), legacy.next()).await;
    assert!(
        unexpected.is_err(),
        "a client without space_limits must not receive the new event: {unexpected:?}"
    );

    // History catch-up applies the same capability filter.
    let mut legacy_history = open_socket_with(&running, &token, &[]).await;
    let legacy_events = subscribe_events(&mut legacy_history, Seq::ZERO).await;
    assert!(
        legacy_events
            .iter()
            .all(|event| event.kind != EventKind::SpaceLimitsUpdated),
        "legacy snapshot must omit SpaceLimitsUpdated"
    );
    let mut capable_history =
        open_socket_with(&running, &token, &[neha::surface::SPACE_LIMITS_CAPABILITY]).await;
    let capable_events = subscribe_events(&mut capable_history, Seq::ZERO).await;
    assert!(
        capable_events
            .iter()
            .any(|event| event.kind == EventKind::SpaceLimitsUpdated),
        "capable snapshot must include SpaceLimitsUpdated"
    );

    legacy.close(None).await.unwrap();
    legacy_history.close(None).await.unwrap();
    capable.close(None).await.unwrap();
    capable_history.close(None).await.unwrap();
    writer.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_subscription_keeps_an_earlier_visible_event_when_space_limits_arrives_first() {
    let (_dir, running, invite) = running().await;
    let (mut writer, token) = admin(&running, &invite).await;
    let owner = *running
        .test_fields()
        .state
        .read()
        .unwrap()
        .users
        .keys()
        .next()
        .expect("the Space has an Admin");
    let before = running.test_fields().store.last_seq().await.unwrap();
    let mut legacy = open_socket_with(&running, &token, &[]).await;
    legacy
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: true,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { cursor, .. } = next_frame(&mut legacy, None).await else {
        panic!("a tail subscription starts with a snapshot");
    };
    assert_eq!(cursor, before);

    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "legacy-limits-reordered",
            vec![
                EventDraft::new(EventKind::InvitationChanged, Author::User(owner), json!({})),
                EventDraft::new(
                    EventKind::SpaceLimitsUpdated,
                    Author::User(owner),
                    json!({"max_concurrent_runs_per_bot": 4}),
                ),
            ],
        ))
        .await
        .unwrap();
    assert_eq!(appended.events.len(), 2);
    neha_space::test_support::server::broadcast(&running, &[appended.events[1].clone()]);
    neha_space::test_support::server::broadcast(&running, &[appended.events[0].clone()]);

    let seen = tokio::time::timeout(Duration::from_secs(5), async {
        let mut seen = Vec::new();
        loop {
            match next_frame(&mut legacy, None).await {
                ServerFrame::Event { event } => seen.push(event.kind),
                ServerFrame::Snapshot { events, .. } => {
                    seen.extend(events.into_iter().map(|event| event.kind));
                }
                ServerFrame::Heartbeat { .. } => {}
                other => panic!("expected an event, got {other:?}"),
            }
            if seen.contains(&EventKind::InvitationChanged) {
                return seen;
            }
        }
    })
    .await
    .expect("the legacy client catches up to the earlier visible event");
    assert!(
        seen.contains(&EventKind::InvitationChanged),
        "a later SpaceLimitsUpdated must not hide an earlier visible event: {seen:?}"
    );
    assert!(
        !seen.contains(&EventKind::SpaceLimitsUpdated),
        "the legacy client must never receive the gated event: {seen:?}"
    );

    legacy.close(None).await.unwrap();
    writer.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_returns_the_record() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let frames = [
        ClientFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: Vec::new(),
            time_zone: None,
            release: None,
        },
        ClientFrame::Subscribe {
            id: neha::id::Id::new(),
            cursor: None,
            tail: false,
            limit: Some(10),
        },
    ];
    for frame in frames {
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                serde_json::to_string(&frame).unwrap().into(),
            ))
            .await
            .unwrap();
    }
    let _hello = socket.next().await.unwrap().unwrap();
    let frame = socket.next().await.unwrap().unwrap();
    let frame: ServerFrame = serde_json::from_str(frame.to_text().unwrap()).unwrap();

    match frame {
        ServerFrame::Snapshot { events, .. } => {
            // Joining records UserJoined plus the initial Primary Bot (Space
            // Computer, BotCreated, ChatCreated, UserPrimaryBotSet).
            assert_eq!(events.len(), 5);
            assert_eq!(events[0].kind, neha::record::EventKind::UserJoined);
        }
        other => panic!("expected a snapshot, got {other:?}"),
    }
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tail_subscription_skips_history_and_streams_live_events() {
    let (_dir, running, invite) = running().await;
    let (mut writer, token) = admin(&running, &invite).await;
    command(
        &mut writer,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let last = running.test_fields().store.last_seq().await.unwrap();
    let mut subscriber = open_socket(&running, &token).await;

    subscriber
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: true,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { cursor, events } = next_frame(&mut subscriber, None).await else {
        panic!("a tail subscription starts with an empty snapshot");
    };
    assert!(events.is_empty());
    assert_eq!(cursor, last);

    subscriber
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: Some(neha::seq::Seq::ZERO),
                tail: true,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { cursor, events } = next_frame(&mut subscriber, None).await else {
        panic!("tail takes precedence over a supplied cursor");
    };
    assert!(events.is_empty());
    assert_eq!(cursor, last);

    let created = command(
        &mut writer,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Live".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    let event = next_live_bot_created(&mut subscriber, bot).await;
    assert!(event.seq > cursor);

    subscriber.close(None).await.unwrap();
    writer.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subscription_catchup_is_bounded_and_recovers_without_reconnect() {
    let (_dir, running, invite) = running().await;
    let (mut writer, token) = admin(&running, &invite).await;
    let created = command(
        &mut writer,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(created["chat"]["id"].clone()).unwrap();
    let author = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account
        .id;
    let drafts = (0..2001)
        .map(|index| {
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(author),
                json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": format!("missed {index}"),
                    "run": null,
                }),
            )
        })
        .collect();
    running
        .append_for_test(AppendRequest::new(Id::new(), "seed", drafts))
        .await
        .unwrap();
    let last = running.test_fields().store.last_seq().await.unwrap();
    let allowed = neha::seq::Seq::from_i64(last.as_i64() - 2000).unwrap();
    let expired = neha::seq::Seq::from_i64(last.as_i64() - 2001).unwrap();
    let mut capable = open_socket_with(&running, &token, &[]).await;

    capable
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: Some(allowed),
                tail: false,
                limit: Some(256),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let mut caught = Vec::new();
    loop {
        match next_frame(&mut capable, None).await {
            ServerFrame::Snapshot { cursor, events } => {
                caught.extend(events);
                if cursor == last {
                    break;
                }
            }
            ServerFrame::Heartbeat { .. } => {}
            other => panic!("unexpected frame during bounded catch-up: {other:?}"),
        }
    }
    assert_eq!(caught.len(), 2000);
    assert_eq!(caught.first().unwrap().seq, allowed.next().unwrap());

    capable
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: Some(expired),
                tail: false,
                limit: Some(256),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        next_frame(&mut capable, None).await,
        ServerFrame::Error {
            id: None,
            code: ErrorCode::CursorExpired,
            ..
        }
    ));

    capable
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: true,
                limit: Some(256),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { cursor, events } = next_frame(&mut capable, None).await else {
        panic!("the capable client resubscribes from the tail on the same socket");
    };
    assert!(events.is_empty());
    assert_eq!(cursor, last);

    let mut other = open_socket(&running, &token).await;
    let future = neha::seq::Seq::from_i64(last.as_i64() + 10).unwrap();
    other
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: Some(future),
                tail: false,
                limit: Some(256),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { cursor, events } = next_frame(&mut other, None).await else {
        panic!("a future cursor starts at the current tail");
    };
    assert!(events.is_empty());
    assert_eq!(cursor, last);

    let created = command(
        &mut writer,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "After tail".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let bot: Id = serde_json::from_value(created["bot"]["id"].clone()).unwrap();
    assert!(next_live_bot_created(&mut capable, bot).await.seq > last);
    assert!(next_live_bot_created(&mut other, bot).await.seq > last);

    capable.close(None).await.unwrap();
    other.close(None).await.unwrap();
    writer.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_socket_checks_the_protocol_window() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut malformed = raw_socket(&running, token).await;
    malformed
        .send(Message::Text("not a frame".into()))
        .await
        .unwrap();
    assert!(matches!(
        next_frame(&mut malformed, None).await,
        ServerFrame::ProtocolError { .. }
    ));

    // An older reader and a future reader are outside the supported window.
    for unsupported in [
        neha::surface::MIN_PROTOCOL_VERSION - 1,
        PROTOCOL_VERSION + 1,
    ] {
        let mut socket = raw_socket(&running, token).await;
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientFrame::Hello {
                    version: unsupported,
                    capabilities: Vec::new(),
                    time_zone: None,
                    release: None,
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        match next_frame(&mut socket, None).await {
            ServerFrame::ProtocolError {
                message,
                code,
                release,
            } => {
                assert_eq!(code, Some(ErrorCode::UnsupportedVersion));
                assert_eq!(release, None);
                assert_eq!(
                    message,
                    format!(
                        "protocol version mismatch: client speaks {unsupported}, Space supports {}..={PROTOCOL_VERSION}",
                        neha::surface::MIN_PROTOCOL_VERSION
                    )
                );
            }
            other => panic!("unexpected protocol response for {unsupported}: {other:?}"),
        }
        let close = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("close frame after hello rejection")
            .expect("socket should emit a clean close frame")
            .expect("close frame should decode cleanly");
        assert!(
            matches!(
                close,
                Message::Close(Some(ref frame))
                    if frame.code
                        == tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Policy
            ),
            "expected graceful Close(1008 POLICY) frame after ProtocolError, got {close:?}"
        );
    }

    // The shipped version is accepted, and the reply echoes it.
    let mut current = raw_socket(&running, token).await;
    current
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    assert_eq!(
        next_frame(&mut current, None).await,
        ServerFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: vec![
                neha::surface::SUBSCRIBE_TAIL_CAPABILITY.to_owned(),
                neha::surface::MESSAGE_FILES_CAPABILITY.to_owned(),
                neha::surface::OUTGOING_DRAFT_CAPABILITY.to_owned(),
                neha::surface::AUTOMATION_WORKDAYS_CAPABILITY.to_owned(),
                neha::surface::FEATURE_FLAGS_CAPABILITY.to_owned(),
                neha::surface::LABS_CAPABILITY.to_owned(),
                neha::surface::VOICE_INPUT_CAPABILITY.to_owned(),
                neha::surface::VOICE_SPEECH_CAPABILITY.to_owned(),
                neha::surface::VOICE_SESSION_CAPABILITY.to_owned(),
                neha::surface::READ_STATE_CAPABILITY.to_owned(),
                neha::surface::SPACE_LIMITS_CAPABILITY.to_owned(),
                neha::surface::WINDOW_PREVIEWS_CAPABILITY.to_owned(),
                neha::surface::DEFERRED_WAKES_CAPABILITY.to_owned(),
            ],
            release: None,
        }
    );
    current.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_socket_refuses_an_oversized_frame() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;
    let oversized = "x".repeat(neha::surface::MAX_FRAME_BYTES + 1);

    let _ = socket.send(Message::Text(oversized.into())).await;
    let next = socket.next().await;

    assert!(!matches!(next, Some(Ok(Message::Text(_)))));
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cursor_skips_the_events_it_already_holds() {
    let (_dir, running, invite) = running().await;
    let mut socket = admin_socket(&running, &invite).await;

    let first = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let _chat: Id = serde_json::from_value(first["chat"]["id"].clone()).unwrap();

    socket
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
    let ServerFrame::Snapshot {
        cursor: first_cursor,
        events,
    } = next_frame(&mut socket, None).await
    else {
        panic!("expected a snapshot");
    };
    assert_eq!(events.len(), 7);

    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: Some(first_cursor),
                tail: false,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { cursor, events } = next_frame(&mut socket, None).await else {
        panic!("expected a snapshot");
    };
    assert!(events.is_empty());
    assert_eq!(cursor, first_cursor);
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_checks_host_and_origin() {
    let (_dir, running, invite) = running().await;
    assert!(running.addr.ip().is_loopback());

    let evil_host = raw_http(
        running.addr,
        "GET /healthz HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(evil_host.contains("403"), "{evil_host}");
    let loopback = raw_http(
        running.addr,
        "GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(loopback.contains("200"), "{loopback}");
    for bad in ["[::1]junk", "127.0.0.1:", "evil.example:7337"] {
        let response = raw_http(
            running.addr,
            &format!("GET /healthz HTTP/1.1\r\nHost: {bad}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert!(response.contains("403"), "{bad}: {response}");
    }

    let browser = crate::server::http_client()
        .clone()
        .get(format!("{}/healthz", running.url()))
        .header("origin", "http://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(browser.status(), reqwest::StatusCode::FORBIDDEN);

    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let native = crate::server::http_client()
        .clone()
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(token)
        .header("origin", "http://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(native.status(), reqwest::StatusCode::OK);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_streams_live_events_and_resumes() {
    use neha::record::EventKind;

    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let (base, provider_task) = fake_provider().await;
    command(&mut socket, Id::new(), provider_base(base)).await;
    let bot = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();

    socket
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
    let ServerFrame::Snapshot { cursor, events } = next_frame(&mut socket, None).await else {
        panic!("expected a snapshot");
    };
    // The Provider write offered the Owner the initial Bot, and the create
    // added Scout with its Chat.
    assert_eq!(events.len(), 8);
    assert_eq!(cursor, events.last().unwrap().seq);

    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: Id::new(),
                command: CommandCall::MessageSend(MessageSend {
                    chat,
                    text: "hello".to_owned(),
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
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let mut live = Vec::new();
    loop {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            next_frame(&mut socket, None),
        )
        .await
        .expect("the subscription keeps sending");
        if let ServerFrame::Event { event } = frame {
            assert!(event.seq > cursor);
            let last = matches!(event.kind, EventKind::RunFinished);
            live.push(event);
            if last {
                break;
            }
        }
    }
    assert!(
        live.iter()
            .any(|event| event.kind == EventKind::MessageAdded)
    );
    assert_eq!(live.last().unwrap().kind, EventKind::RunFinished);
    let resume = live.last().unwrap().seq;

    let mut second = open_socket(&running, &token).await;
    second
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: Some(resume),
                tail: false,
                limit: Some(100),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { events, cursor } = next_frame(&mut second, None).await else {
        panic!("expected a snapshot");
    };
    assert!(events.is_empty());
    assert_eq!(cursor, resume);

    command(
        &mut second,
        Id::new(),
        CommandCall::MessageSend(MessageSend {
            chat,
            text: "again".to_owned(),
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
    loop {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            next_frame(&mut second, None),
        )
        .await
        .expect("the subscription keeps sending");
        if let ServerFrame::Event { event } = frame
            && event.kind == EventKind::RunFinished
        {
            assert!(event.seq > resume);
            break;
        }
    }
    socket.close(None).await.unwrap();
    second.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_history_streams_in_pages_without_gaps() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let running = crate::start(home, 0).await.unwrap();
    let invite = String::new();
    let (mut socket, _token) = admin(&running, &invite).await;
    let scout = command(
        &mut socket,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let computer: Id = serde_json::from_value(scout["bot"]["computer"].clone()).unwrap();
    let author = Id::new();
    let bot = Id::new();
    let chat = Id::new();
    let mut drafts = vec![
        EventDraft::new(
            EventKind::BotCreated,
            Author::User(author),
            json!({"bot": bot, "owner": author, "name": "Orphan", "computer": computer, "chat": chat}),
        ),
        EventDraft::new(
            EventKind::ChatCreated,
            Author::User(author),
            json!({"chat": chat, "owner": author, "bot": bot}),
        ),
    ];
    drafts.extend((0..259).map(|index| {
        EventDraft::new(
            EventKind::MessageAdded,
            Author::User(author),
            json!({
                "message": Id::new(),
                "chat": chat,
                "text": format!("old {index}"),
                "run": null,
            }),
        )
    }));
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(Id::new(), "seed", drafts))
        .await
        .unwrap();
    assert_eq!(appended.events.len(), 261);
    // A raw append leaves the canonical projection behind; rebuild it offline
    // and certify the history before restarting the Space.
    drop(socket);
    running.shutdown().await;
    let home = Home::open(directory.path()).unwrap();
    rebuild_projections_offline(&home).await;
    let running = crate::start(home, 0).await.unwrap();
    let (mut socket, _token) = admin(&running, &invite).await;
    // The first create also records the owner's Space Computer; a later
    // create joins it and writes only the Bot and its Chat.
    let history = running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap()
        .as_i64();

    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: false,
                limit: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: Id::new(),
                command: CommandCall::BotCreate(BotCreate {
                    description: None,
                    name: "Live".to_owned(),
                    computer: None,
                    thinking: None,

                    model: None,
                    picture: None,

                    instructions: None,
                }),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    let mut seen = std::collections::BTreeSet::new();
    let mut snapshots = 0;
    let last = history + 2;
    while seen.last().copied().unwrap_or(0) < last {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            next_frame(&mut socket, None),
        )
        .await
        .expect("the stream keeps sending");
        match frame {
            ServerFrame::Snapshot { events, .. } => {
                snapshots += 1;
                for event in events {
                    seen.insert(event.seq.as_i64());
                }
            }
            ServerFrame::Event { event } => {
                seen.insert(event.seq.as_i64());
            }
            ServerFrame::Heartbeat { .. }
            | ServerFrame::Accepted { .. }
            | ServerFrame::Committed { .. }
            | ServerFrame::Confirmed { .. } => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }

    // The seeded messages belong to nobody in this Space, so the stream
    // skips them; the admin's own events arrive in order and without gaps.
    let recorded = running
        .test_fields()
        .store
        .events_from(neha::seq::Seq::ZERO, 10_000)
        .await
        .unwrap()
        .events;
    let admin = recorded
        .iter()
        .find(|event| event.kind == EventKind::UserJoined)
        .and_then(|event| match event.author {
            Author::User(id) => Some(id),
            Author::Bot(_) => None,
        })
        .expect("the admin joined");
    let expected: Vec<i64> = recorded
        .iter()
        .filter(|event| {
            (matches!(event.author, Author::User(author) if author == admin)
                || event.acting == Some(admin)
                || matches!(
                    event.kind,
                    EventKind::UserJoined
                        | EventKind::ProviderAdded
                        | EventKind::ProviderModelsUpdated
                ))
        })
        .map(|event| event.seq.as_i64())
        .collect();
    assert!(snapshots >= 1, "the history streams in a snapshot");
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        expected,
        "the stream skipped a visible event or showed a hidden one"
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_larger_than_one_frame_is_reported() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open(&home).await.unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    store
        .append(AppendRequest::new(
            Id::new(),
            "seed",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::MessageAdded,
                    Author::User(user),
                    json!({
                        "message": Id::new(),
                        "chat": Id::new(),
                        "text": "x".repeat(neha::surface::MAX_FRAME_BYTES + 1024),
                        "run": null,
                    }),
                ),
            ],
        ))
        .await
        .unwrap();
    let reader = store.reader();
    let (out, mut frames) = tokio::sync::mpsc::channel(8);

    let result = catch_up(&reader, &out, neha::seq::Seq::ZERO, None, user, true).await;

    assert!(matches!(result, Err(CatchUpError::Oversized(_))));
    assert!(matches!(
        frames.try_recv(),
        Ok(ServerFrame::Snapshot { .. })
    ));
    assert!(frames.try_recv().is_err());
    store.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_live_event_is_reported_to_the_subscriber() {
    let (_dir, running, invite) = running().await;
    let (mut sender, token) = admin(&running, &invite).await;
    let (base, provider_task) = huge_provider().await;
    command(&mut sender, Id::new(), provider_base(base)).await;
    let bot = command(
        &mut sender,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Scout".to_owned(),
            computer: None,
            thinking: None,

            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();

    let mut subscriber = open_socket(&running, &token).await;
    subscriber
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
    let _ = next_frame(&mut subscriber, None).await;
    sender
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: Id::new(),
                command: CommandCall::MessageSend(MessageSend {
                    chat,
                    text: "answer with a huge reply".to_owned(),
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
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    let mut reported = false;
    for _ in 0..50 {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            next_frame(&mut subscriber, None),
        )
        .await
        .expect("the subscriber is never left waiting silently");
        match frame {
            ServerFrame::ProtocolError { message, .. } => {
                assert!(message.contains("larger than the frame limit"), "{message}");
                reported = true;
                break;
            }
            ServerFrame::Event { event }
                if event.kind == neha::record::EventKind::RunFinished
                    && event.data["status"] == "failed" =>
            {
                panic!(
                    "run failed before producing the oversized reply: {}",
                    event.data
                );
            }
            _ => {}
        }
    }

    assert!(reported, "an oversized live event must be reported");
    sender.close(None).await.unwrap();
    subscriber.close(None).await.unwrap();
    provider_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shared_bot_update_reaches_readers_without_private_fields() {
    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;
    let created = command(
        &mut owner,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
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
    command(
        &mut owner,
        Id::new(),
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot,
            access: neha::record::BotAccess::Everyone,
        }),
    )
    .await;
    let member = add_joined_account(&running, "Eve").await;
    let before = running.test_fields().store.last_seq().await.unwrap();
    let mut current = open_socket_with(&running, &member, &[]).await;
    let mut owner_events = open_socket_with(&running, &token, &[]).await;
    assert!(subscribe_events(&mut current, before).await.is_empty());
    assert!(subscribe_events(&mut owner_events, before).await.is_empty());

    let update = |gaze, response_mode| {
        CommandCall::BotUpdate(BotUpdate {
            description: None,
            clear_description: false,
            bot,
            picture: Some(neha::surface::BotPicture::Grokbot {
                shape: neha::surface::GrokbotShape::Cloud,
                gaze,
                colour: neha::surface::BotPictureColour::Cyan,
            }),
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
    command(
        &mut owner,
        Id::new(),
        update(neha::surface::GrokbotGaze::Left, None),
    )
    .await;

    let event = next_live_event(&mut current, EventKind::BotUpdated).await;
    assert_eq!(
        event.data,
        json!({"bot": bot, "picture": {"engine": "grokbot", "shape": "cloud", "gaze": "left", "colour": "cyan"}})
    );
    let event = next_live_event(&mut owner_events, EventKind::BotUpdated).await;
    assert_eq!(
        event.data,
        json!({"bot": bot, "picture": {"engine": "grokbot", "shape": "cloud", "gaze": "left", "colour": "cyan"}})
    );

    command(
        &mut owner,
        Id::new(),
        update(
            neha::surface::GrokbotGaze::Up,
            Some(neha::surface::BotResponseMode::All),
        ),
    )
    .await;
    let event = next_live_event(&mut current, EventKind::BotUpdated).await;
    assert_eq!(
        event.data,
        json!({"bot": bot, "picture": {"engine": "grokbot", "shape": "cloud", "gaze": "up", "colour": "cyan"}})
    );
    let event = next_live_event(&mut owner_events, EventKind::BotUpdated).await;
    assert_eq!(
        event.data,
        json!({
            "bot": bot,
            "picture": {"engine": "grokbot", "shape": "cloud", "gaze": "up", "colour": "cyan"},
            "response_mode": "all",
        })
    );

    // A description update reaches the same shared readers; the instructions
    // that share the record stay with the owner.
    let describe = |description, clear_description, instructions| {
        CommandCall::BotUpdate(BotUpdate {
            description,
            clear_description,
            bot,
            picture: None,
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
            response_mode: None,

            instructions,
            clear_instructions: false,
            computer: None,
        })
    };
    command(
        &mut owner,
        Id::new(),
        describe(
            Some("Runs the parser.".to_owned()),
            false,
            Some("Keep answers short.".to_owned()),
        ),
    )
    .await;
    let event = next_live_event(&mut current, EventKind::BotUpdated).await;
    assert_eq!(
        event.data,
        json!({"bot": bot, "description": "Runs the parser."}),
        "the User of the Bot reads the description, not the instructions"
    );
    let event = next_live_event(&mut owner_events, EventKind::BotUpdated).await;
    assert_eq!(
        event.data,
        json!({
            "bot": bot,
            "description": "Runs the parser.",
            "instructions": "Keep answers short.",
        }),
        "the owner keeps the instructions that share the record"
    );

    // A clear reaches them the same way.
    command(&mut owner, Id::new(), describe(None, true, None)).await;
    let event = next_live_event(&mut current, EventKind::BotUpdated).await;
    assert_eq!(event.data, json!({"bot": bot, "clear_description": true}));
    let event = next_live_event(&mut owner_events, EventKind::BotUpdated).await;
    assert_eq!(event.data, json!({"bot": bot, "clear_description": true}));

    owner.close(None).await.unwrap();
    current.close(None).await.unwrap();
    owner_events.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_record_of_large_events_catches_up_across_frames() {
    use neha::record::EventKind;

    let directory = tempfile::tempdir().unwrap();
    let home = Home::open(directory.path()).unwrap();
    let store = Store::open(&home).await.unwrap();
    let user = Id::new();
    seed_account(&home, user, "Ada").await;
    let bot = Id::new();
    let chat = Id::new();
    let run = Id::new();
    let command = Id::new();
    let message = Id::new();
    let mut drafts = vec![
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
            json!({"run": run, "step": 1, "tool_calls": 18}),
        )
        .acting(user),
    ];
    for index in 0..18 {
        let action = Id::new();
        drafts.push(
            EventDraft::new(
                EventKind::ActionStarted,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "write_file",
                    "arguments": {
                        "path": format!("big-{index}.txt"),
                        "content": "x".repeat(60 * 1024),
                    },
                }),
            )
            .acting(user),
        );
        drafts.push(
            EventDraft::new(
                EventKind::ActionFinished,
                Author::Bot(bot),
                json!({
                    "run": run,
                    "step": 1,
                    "action": action,
                    "tool": "write_file",
                    "status": "succeeded",
                    "output": "ok",
                }),
            )
            .acting(user),
        );
    }
    drafts.push(
        EventDraft::new(
            EventKind::RunFinished,
            Author::Bot(bot),
            json!({"run": run, "status": "succeeded", "reply": null, "usage": null}),
        )
        .acting(user),
    );
    store
        .append(AppendRequest::new(command, "seed", drafts))
        .await
        .unwrap();
    let last = store.last_seq().await.unwrap();
    let reader = store.reader();
    let (out, mut frames) = tokio::sync::mpsc::channel(64);
    // The account is the one the record's events act for; the whole
    // record is visible to it.
    let result = catch_up(&reader, &out, neha::seq::Seq::ZERO, None, user, true).await;
    assert!(result.is_ok());
    drop(out);
    let mut seen = std::collections::BTreeSet::new();
    let mut snapshots = 0;
    while let Ok(frame) = frames.try_recv() {
        match frame {
            ServerFrame::Snapshot { cursor, events } => {
                snapshots += 1;
                assert!(cursor >= events.last().map(|event| event.seq).unwrap_or(cursor));
                for event in events {
                    seen.insert(event.seq.as_i64());
                }
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }
    assert!(snapshots >= 2, "the record must be split across frames");
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        (1..=last.as_i64()).collect::<Vec<_>>()
    );
    store.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_live_queue_recovers_from_the_record_without_duplicates() {
    let (_dir, running, invite) = running().await;
    let (mut owner, token) = admin(&running, &invite).await;
    let account = neha_space::test_support::server::authenticated(&running, &token)
        .await
        .account
        .id;
    let before = running.test_fields().store.last_seq().await.unwrap();
    let pause = neha_space::test_support::server::pause_live_for_test(account);
    let mut subscriber = open_socket_with(&running, &token, &[]).await;
    subscriber
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: true,
                limit: Some(256),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { cursor, events } = next_frame(&mut subscriber, None).await else {
        panic!("a tail subscription starts with an empty snapshot");
    };
    assert_eq!(cursor, before);
    assert!(events.is_empty());
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the live loop reaches its pause");

    let drafts = (0..300)
        .map(|_| {
            EventDraft::new(
                EventKind::InvitationChanged,
                Author::User(account),
                json!({}),
            )
        })
        .collect();
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(Id::new(), "overflow", drafts))
        .await
        .unwrap();
    for event in &appended.events {
        running
            .test_fields()
            .state
            .write()
            .unwrap()
            .apply(event)
            .unwrap();
    }
    neha_space::test_support::server::broadcast(&running, &appended.events);
    pause.release();

    let last = running.test_fields().store.last_seq().await.unwrap();
    let mut seen = Vec::new();
    loop {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            next_frame(&mut subscriber, None),
        )
        .await
        .expect("overflow recovery keeps sending");
        match frame {
            ServerFrame::Snapshot { cursor, events } => {
                seen.extend(events.into_iter().map(|event| event.seq));
                if cursor == last {
                    break;
                }
            }
            ServerFrame::Event { event } => seen.push(event.seq),
            ServerFrame::Heartbeat { .. } => {}
            other => panic!("unexpected frame during overflow recovery: {other:?}"),
        }
    }
    let expected = ((before.as_i64() + 1)..=last.as_i64())
        .map(|seq| neha::seq::Seq::from_i64(seq).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        seen, expected,
        "overflow recovery repeats or skips an event"
    );

    let pause = neha_space::test_support::server::pause_live_for_test(account);
    subscriber
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: true,
                limit: Some(256),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let ServerFrame::Snapshot { cursor, .. } = next_frame(&mut subscriber, None).await else {
        panic!("the socket resubscribes after recovery");
    };
    assert_eq!(cursor, last);
    tokio::time::timeout(std::time::Duration::from_secs(5), pause.reached())
        .await
        .expect("the replacement live loop reaches its pause");
    let drafts = (0..2001)
        .map(|_| {
            EventDraft::new(
                EventKind::InvitationChanged,
                Author::User(account),
                json!({}),
            )
        })
        .collect();
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(Id::new(), "expired-overflow", drafts))
        .await
        .unwrap();
    for event in &appended.events {
        running
            .test_fields()
            .state
            .write()
            .unwrap()
            .apply(event)
            .unwrap();
    }
    neha_space::test_support::server::broadcast(&running, &appended.events);
    pause.release();
    assert!(matches!(
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            next_frame(&mut subscriber, None)
        )
        .await
        .expect("an expired overflow is reported"),
        ServerFrame::Error {
            id: None,
            code: ErrorCode::CursorExpired,
            ..
        }
    ));

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while running.active_connection_count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the expired forwarder deactivates its subscription");
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(
            Id::new(),
            "after-expiry",
            vec![EventDraft::new(
                EventKind::InvitationChanged,
                Author::User(account),
                json!({}),
            )],
        ))
        .await
        .unwrap();
    for event in &appended.events {
        running
            .test_fields()
            .state
            .write()
            .unwrap()
            .apply(event)
            .unwrap();
    }
    neha_space::test_support::server::broadcast(&running, &appended.events);
    assert_eq!(running.active_connection_count(), 0);

    subscriber.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn socket_disconnect_resubscribe_and_revocation_release_the_connection() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: true,
                limit: Some(16),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        next_frame(&mut socket, None).await,
        ServerFrame::Snapshot { .. }
    ));
    assert_eq!(running.connection_count(), 1);

    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: true,
                limit: Some(16),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        next_frame(&mut socket, None).await,
        ServerFrame::Snapshot { .. }
    ));
    assert_eq!(running.connection_count(), 1);
    socket.close(None).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while running.connection_count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("disconnect releases the connection");

    let mut revoked = open_socket(&running, token).await;
    revoked
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: true,
                limit: Some(16),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        next_frame(&mut revoked, None).await,
        ServerFrame::Snapshot { .. }
    ));
    assert_eq!(running.connection_count(), 1);
    let session = neha_space::test_support::server::authenticated(&running, token)
        .await
        .session;
    neha_space::test_support::server::revoke_session(&running, session.id, true).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(_message) = revoked.next().await {}
    })
    .await
    .expect("revocation closes the socket");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while running.connection_count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("revocation releases the connection");
    running.shutdown().await;
}

async fn recovery_revoke_is_fail_closed(overflow: bool) {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let authenticated = neha_space::test_support::server::authenticated(&running, token).await;
    let account = authenticated.account.id;
    let session = authenticated.session.id;
    let live_pause = neha_space::test_support::server::pause_live_for_test(account);
    let mut socket = open_socket_with(&running, token, &[]).await;
    let cursor = running.test_fields().store.last_seq().await.unwrap();
    assert!(subscribe_events(&mut socket, cursor).await.is_empty());
    tokio::time::timeout(Duration::from_secs(5), live_pause.reached())
        .await
        .expect("the live loop reaches its pause");
    let pause = neha_space::test_support::server::pause_recovery_for_test(account);
    let drafts = (0..if overflow { 300 } else { 2 })
        .map(|_| {
            EventDraft::new(
                EventKind::InvitationChanged,
                Author::User(account),
                json!({}),
            )
        })
        .collect::<Vec<_>>();
    let appended = running
        .test_fields()
        .store
        .append(AppendRequest::new(Id::new(), "recovery-revoke", drafts))
        .await
        .unwrap();
    for event in &appended.events {
        running
            .test_fields()
            .state
            .write()
            .unwrap()
            .apply(event)
            .unwrap();
    }
    let published = if overflow {
        appended.events.as_slice()
    } else {
        &appended.events[1..]
    };
    neha_space::test_support::server::broadcast(&running, published);
    live_pause.release();
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("recovery reaches its pre-send pause");

    // End the Identity session without publishing a revocation broadcast. The
    // recovery path must re-check liveness itself rather than rely on the
    // socket's revocation branch to cancel it.
    neha_space::test_support::server::revoke_session(&running, session, false).await;
    pause.release();
    tokio::time::timeout(Duration::from_secs(5), async {
        while running.active_connection_count() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the revoked recovery exits and drops its queue");

    // The revoked recovery ends the socket with an Unauthorized answer: no
    // recovery Snapshot may precede it, and no Heartbeat may follow it.
    let mut unauthorized = false;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    let frame: ServerFrame = serde_json::from_str(text.as_str()).unwrap();
                    match frame {
                        ServerFrame::Snapshot { .. } => {
                            panic!("a removed session received a recovery Snapshot")
                        }
                        ServerFrame::Error {
                            id: None,
                            code: ErrorCode::Unauthorized,
                            ..
                        } => unauthorized = true,
                        ServerFrame::Heartbeat { .. } => {}
                        other => panic!("unexpected frame after revoked recovery: {other:?}"),
                    }
                }
                Some(Ok(Message::Close(_))) | None => break,
                Some(Ok(_)) => {}
                Some(Err(_)) => break,
            }
        }
    })
    .await
    .expect("the revoked recovery closes the socket instead of heartbeating");
    assert!(
        unauthorized,
        "the socket tells the removed session why it closed"
    );
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn overflow_recovery_revocation_sends_no_snapshot() {
    recovery_revoke_is_fail_closed(true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn skipped_gap_recovery_revocation_sends_no_snapshot() {
    recovery_revoke_is_fail_closed(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_none_non_tail_subscription_reports_an_expired_cursor() {
    let (_dir, running, invite) = running().await;
    let (mut writer, token) = admin(&running, &invite).await;
    let bot = command(
        &mut writer,
        Id::new(),
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "Bounded".to_owned(),
            computer: None,
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await;
    let chat: Id = serde_json::from_value(bot["chat"]["id"].clone()).unwrap();
    let owner_id: Id = serde_json::from_value(bot["bot"]["owner"].clone()).unwrap();

    // Seed 2,005 events so `Seq::ZERO` exceeds the 2,000-event recovery window.
    let drafts = (0..2005usize)
        .map(|idx| {
            EventDraft::new(
                EventKind::MessageAdded,
                Author::User(owner_id),
                json!({
                    "message": Id::new(),
                    "chat": chat,
                    "text": format!("evt-{idx}"),
                }),
            )
        })
        .collect::<Vec<_>>();
    running
        .append_for_test(AppendRequest::new(Id::new(), "seed-gap", drafts))
        .await
        .unwrap();

    let mut socket = open_socket(&running, &token).await;
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Subscribe {
                id: Id::new(),
                cursor: None,
                tail: false,
                limit: Some(256),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        next_frame(&mut socket, None).await,
        ServerFrame::Error {
            id: None,
            code: ErrorCode::CursorExpired,
            ..
        }
    ));

    writer.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}
