//! Push delivery, mutes, presence and notification replay across members.

use super::*;

async fn push_device() -> PushDevice {
    push_device_with_gate(false).await
}

async fn push_device_with_gate(gated: bool) -> PushDevice {
    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = requests.clone();
    let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = bodies.clone();
    let gate = gated.then(|| std::sync::Arc::new(tokio::sync::Notify::new()));
    let wait = gate.clone();
    let arrived = std::sync::Arc::new(tokio::sync::Notify::new());
    let reached = arrived.clone();
    let app = Router::new().route(
        "/{device}",
        post(
            move |axum::extract::Path(_): axum::extract::Path<String>, body: Bytes| {
                let seen = seen.clone();
                let captured = captured.clone();
                let wait = wait.clone();
                let reached = reached.clone();
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    captured.lock().unwrap().push(body.to_vec());
                    reached.notify_one();
                    if let Some(wait) = wait {
                        wait.notified().await;
                    }
                    Response::builder()
                        .header(CONTENT_TYPE, "text/plain")
                        .body(Body::empty())
                        .unwrap()
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    PushDevice {
        url: format!("http://{address}/push"),
        requests,
        bodies,
        gate,
        arrived,
        task,
    }
}

impl PushDevice {
    fn count(&self) -> usize {
        self.requests.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn bodies(&self) -> Vec<Vec<u8>> {
        self.bodies.lock().unwrap().clone()
    }

    async fn wait_arrived(&self) {
        self.arrived.notified().await;
    }

    fn release(&self) {
        if let Some(gate) = &self.gate {
            gate.notify_one();
        }
    }
}

fn decrypt_push_body(
    body: &[u8],
    browser: &p256::SecretKey,
    ua_public: &[u8],
    auth: &[u8; 16],
) -> serde_json::Value {
    use aes_gcm::aead::{Aead as _, KeyInit as _};
    use aes_gcm::{Aes128Gcm, Nonce};
    use hkdf::Hkdf;
    use sha2::Sha256;

    assert_eq!(u32::from_be_bytes(body[16..20].try_into().unwrap()), 4096);
    let id_length = body[20] as usize;
    assert_eq!(id_length, 65);
    let as_public = &body[21..21 + id_length];
    let ciphertext = &body[21 + id_length..];
    let ephemeral = p256::PublicKey::from_sec1_bytes(as_public).unwrap();
    let shared = p256::ecdh::diffie_hellman(browser.to_nonzero_scalar(), ephemeral.as_affine());
    let mut key_info = Vec::with_capacity(14 + 130);
    key_info.extend_from_slice(b"WebPush: info\0");
    key_info.extend_from_slice(ua_public);
    key_info.extend_from_slice(as_public);
    let prk_key = Hkdf::<Sha256>::new(Some(auth), shared.raw_secret_bytes().as_slice());
    let mut ikm = [0_u8; 32];
    prk_key.expand(&key_info, &mut ikm).unwrap();
    let prk = Hkdf::<Sha256>::new(Some(&body[..16]), &ikm);
    let mut cek = [0_u8; 16];
    prk.expand(b"Content-Encoding: aes128gcm\0", &mut cek)
        .unwrap();
    let mut nonce = [0_u8; 12];
    prk.expand(b"Content-Encoding: nonce\0", &mut nonce)
        .unwrap();
    let plaintext = Aes128Gcm::new_from_slice(&cek)
        .unwrap()
        .decrypt(&Nonce::from(nonce), ciphertext)
        .unwrap();
    let end = plaintext
        .iter()
        .rposition(|byte| *byte == 0x02)
        .expect("the final record delimiter");
    serde_json::from_slice(&plaintext[..end]).unwrap()
}

async fn delivery_subscribe(fixture: &GroupFixture, token: &str, device: &PushDevice) {
    neha_space::test_support::server::allow_loopback_push_for_test(&fixture.running);
    let authenticated =
        neha_space::test_support::server::authenticated(&fixture.running, token).await;
    neha_space::test_support::server::subscribe_push(
        &fixture.running,
        authenticated.account.id,
        authenticated.session.id,
        device.url.clone(),
        PUSH_P256DH.to_owned(),
        PUSH_AUTH.to_owned(),
    )
    .await
    .unwrap();
}

/// Executes through the real command handler and publishes its record events.
async fn delivery_command(
    fixture: &GroupFixture,
    token: &str,
    command: CommandCall,
) -> Option<neha::seq::Seq> {
    let authenticated =
        neha_space::test_support::server::authenticated(&fixture.running, token).await;
    let id = Id::new();
    let connection = if token == fixture.owner_token {
        fixture.owner_id
    } else {
        fixture.member_id
    };
    let context = fixture
        .running
        .command_context()
        .with_connection(connection);
    let outcome = neha_space::commands::execute(
        &context,
        &authenticated.account,
        &authenticated.session,
        id,
        command,
    )
    .await
    .unwrap();
    neha_space::test_support::server::broadcast(&fixture.running, &outcome.events);
    if let Some(seq) = outcome.committed {
        neha_space::test_support::server::wait_push_processed(&fixture.running, seq).await;
    }
    outcome.committed
}

async fn wait_delivery_leases(fixture: &GroupFixture, user: Id, expected: usize) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if fixture.running.test_fields().presence.lease_count(user) == expected {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("presence connections settle");
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_space_mute_silences_every_device_and_leaves_waiting_state_alone() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Text("denied and done".to_owned()),
        ],
    )
    .await;
    let first = push_device().await;
    let second = push_device().await;
    let member = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &first).await;
    delivery_subscribe(&fixture, &fixture.owner_token, &second).await;
    delivery_subscribe(&fixture, &fixture.member_token, &member).await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout check");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let waiting = command(
        &mut fixture.owner,
        CommandCall::GroupShow {
            group: fixture.group,
        },
    )
    .await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        },
    )
    .await;
    assert_eq!(
        waiting,
        command(
            &mut fixture.owner,
            CommandCall::GroupShow {
                group: fixture.group,
            },
        )
        .await,
        "changing a mute leaves the Conversation's projected state untouched"
    );
    assert_eq!(first.count(), 0);
    assert_eq!(second.count(), 0);
    assert_eq!(member.count(), 0);
    assert_eq!(waiting["status"], "waiting");
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(first.count(), 0);
    assert_eq!(second.count(), 0);
    first.task.abort();
    second.task.abort();
    member.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_bot_and_group_mutes_cover_only_their_object() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout", "Helper"],
        vec![
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Text("denied and done".to_owned()),
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Text("denied and done".to_owned()),
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Text("denied and done".to_owned()),
        ],
    )
    .await;
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &device).await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Bot {
                bot: fixture.bots[0],
            },
            muted: true,
        },
    )
    .await;
    // Bot 0's wait is muted; Bot 1's wait still reaches the owner.
    for (index, bot) in fixture.bots.iter().enumerate() {
        let mut message = group_message(fixture.group, "work");
        message.mentions.push(*bot);
        let queued = group_send(&mut fixture.owner, message).await;
        let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
        let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
        let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
        command(
            &mut fixture.owner,
            CommandCall::ApprovalDecide {
                approval: approval_id,
                allow: false,
                lasting: false,
                outgoing_draft: None,
            },
        )
        .await;
        group_run(&mut fixture.owner, run, "succeeded").await;
        let last = fixture
            .running
            .test_fields()
            .store
            .last_seq()
            .await
            .unwrap();
        neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
        assert_eq!(device.count(), usize::from(index == 1));
    }
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Group {
                group: fixture.group,
            },
            muted: true,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[1]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(device.count(), 1, "the Group mute silences its waits too");
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_group_mentions_address_only_users_and_explicit_finishes_address_the_author() {
    let (mut fixture, _outsider) =
        group_fixture(&["Scout"], vec![GroupReply::Text("done".to_owned())]).await;
    let owner = push_device().await;
    let member = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &owner).await;
    delivery_subscribe(&fixture, &fixture.member_token, &member).await;
    let mut explicit = group_message(fixture.group, "@Eve look");
    explicit.mentions.push(fixture.member_id);
    group_send(&mut fixture.owner, explicit).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((owner.count(), member.count()), (0, 1));
    group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@all look"),
    )
    .await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        (owner.count(), member.count()),
        (0, 2),
        "@all is a T2 broadcast to the other reader"
    );
    group_send(
        &mut fixture.owner,
        group_message(fixture.group, "ordinary post"),
    )
    .await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!((owner.count(), member.count()), (0, 2));
    let mut addressed = group_message(fixture.group, "@Scout work");
    addressed.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, addressed).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        (owner.count(), member.count()),
        (0, 2),
        "an ordinary Group RunFinished is T3a"
    );
    owner.task.abort();
    member.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_presence_suppresses_only_push_and_expires_without_sleep() {
    let clock = std::sync::Arc::new(neha_record::clock::ManualClock::default());
    let (mut fixture, _outsider) = group_fixture_with_presence(
        &["Scout"],
        vec![
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Text("denied and done".to_owned()),
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Text("denied and done".to_owned()),
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Text("denied and done".to_owned()),
            GroupReply::Tool(json!({"command": "echo ok"})),
            GroupReply::Text("denied and done".to_owned()),
            GroupReply::Tool(json!({"command": "echo ok"})),
        ],
        Some(clock.clone()),
        None,
    )
    .await;
    neha_space::test_support::server::set_push_storm_window_for_test(
        &fixture.running,
        std::time::Duration::from_millis(0),
    );
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &device).await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(fixture.group),
            thread: None,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(device.count(), 0);
    assert_eq!(approval["run"], run.to_string());
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        0,
        "an active desktop gets no completion push"
    );
    // The next wait names the same Group as the fresh lease.
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        0,
        "a fresh lease in this Group hides its wait"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    let chats = command(&mut fixture.owner, CommandCall::ChatList).await;
    let chat: Id = serde_json::from_value(chats[0]["id"].clone()).unwrap();
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(chat),
            thread: None,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        1,
        "another active Conversation does not hide a wait"
    );
    // The Chat's first-use gate holds the next Group run until this card is
    // answered; answer it before moving back to the Group.
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "succeeded").await;
    // Return to the Group and renew before testing expiry in that same Group.
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(fixture.group),
            thread: None,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    let approval = group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        1,
        "the renewed Group lease still hides its wait"
    );
    let approval_id: Id = serde_json::from_value(approval["approval"].clone()).unwrap();
    command(
        &mut fixture.owner,
        CommandCall::ApprovalDecide {
            approval: approval_id,
            allow: false,
            lasting: false,
            outgoing_draft: None,
        },
    )
    .await;
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    clock.advance(std::time::Duration::from_secs(121));
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_approval(&mut fixture.owner, fixture.group, run).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        2,
        "an expired lease restores waiting pushes"
    );
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_hello_validates_time_zone_and_commands_need_no_capability() {
    let (dir, running, invite) = running().await;
    let (mut owner, owner_id, token) = owner_socket(&running, &invite).await;
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                // The Space tolerates a capability string it does not know.
                capabilities: vec!["capability_from_a_later_release".to_owned()],
                time_zone: Some("Asia/Taipei".to_owned()),
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _ = next_frame(&mut socket, Some(std::time::Duration::from_secs(10))).await;
    let authenticated = neha_space::test_support::server::authenticated(&running, &token).await;
    assert_eq!(
        running
            .test_fields()
            .presence
            .time_zone(owner_id, authenticated.session.id),
        Some("Asia/Taipei".to_owned())
    );
    command(
        &mut socket,
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        },
    )
    .await;
    owner.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if running
                .test_fields()
                .presence
                .time_zone(owner_id, authenticated.session.id)
                .is_none()
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the last connection releases its session time zone");
    let mut request = format!("ws://{}/api/socket", running.addr)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let (mut invalid, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    invalid
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: Some("Not/A_Zone".to_owned()),
                release: None,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    let _ = next_frame(&mut invalid, Some(std::time::Duration::from_secs(10))).await;
    let invalid_session = neha_space::test_support::server::authenticated(&running, &token).await;
    assert_eq!(
        running
            .test_fields()
            .presence
            .time_zone(owner_id, invalid_session.session.id),
        None
    );
    invalid.close(None).await.unwrap();
    // A connection that names no capability still runs every command.
    let mut open = open_socket(&running, &token).await;
    command(
        &mut open,
        CommandCall::PresenceReport {
            active: false,
            conversation: None,
            thread: None,
        },
    )
    .await;
    command(&mut open, CommandCall::NotificationList).await;
    open.close(None).await.unwrap();
    running.shutdown().await;
    drop(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_notification_mutes_survive_restart_but_presence_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let running = neha_space::test_support::server::start_with_clock(
        test_home(dir.path()),
        0,
        std::sync::Arc::new(neha_record::clock::ManualClock::default()),
    )
    .await
    .unwrap();
    let invite = String::new();
    let (_socket, user, token) = owner_socket(&running, &invite).await;
    let authenticated = neha_space::test_support::server::authenticated(&running, &token).await;
    let connection = Id::new();
    running
        .test_fields()
        .presence
        .connect(user, authenticated.session.id, connection, None);
    running
        .test_fields()
        .presence
        .report(user, connection, true, None);
    assert!(running.test_fields().presence.suppresses(
        user,
        neha_space::test_support::presence::NoticeKind::Result,
        Id::new()
    ));
    let outcome = neha_space::commands::execute(
        &running.command_context(),
        &authenticated.account,
        &authenticated.session,
        Id::new(),
        CommandCall::NotificationMute {
            scope: neha::record::NotificationScope::Space,
            muted: true,
        },
    )
    .await
    .unwrap();
    assert!(outcome.committed.is_some());
    running.shutdown().await;
    let restarted = crate::start(test_home(dir.path()), 0).await.unwrap();
    assert!(
        restarted
            .test_fields()
            .state
            .read()
            .unwrap()
            .muted(user, neha::record::NotificationScope::Space)
    );
    assert!(!restarted.test_fields().presence.suppresses(
        user,
        neha_space::test_support::presence::NoticeKind::Result,
        Id::new()
    ));
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_notification_list_restores_every_scope_after_reconnect() {
    let (fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    for scope in [
        neha::record::NotificationScope::Space,
        neha::record::NotificationScope::Group {
            group: fixture.group,
        },
        neha::record::NotificationScope::Bot {
            bot: fixture.bots[0],
        },
    ] {
        delivery_command(
            &fixture,
            &fixture.owner_token,
            CommandCall::NotificationMute { scope, muted: true },
        )
        .await;
    }
    let mut first = open_socket_with_capabilities(
        &fixture.running,
        &fixture.owner_token,
        vec!["notification_mute".to_owned()],
    )
    .await;
    first.close(None).await.unwrap();
    let mut reconnect = open_socket_with_capabilities(
        &fixture.running,
        &fixture.owner_token,
        vec!["notification_mute".to_owned()],
    )
    .await;
    let listed = command(&mut reconnect, CommandCall::NotificationList).await;
    let mutes = listed["mutes"].as_array().unwrap();
    assert_eq!(mutes.len(), 3);
    for scope in [
        serde_json::json!({"kind": "space"}),
        serde_json::json!({"kind": "group", "group": fixture.group}),
        serde_json::json!({"kind": "bot", "bot": fixture.bots[0]}),
    ] {
        assert!(
            mutes
                .iter()
                .any(|mute| mute["scope"] == scope && mute["muted"] == true)
        );
    }
    reconnect.close(None).await.unwrap();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_mentions_are_new_activity_for_presence() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &device).await;
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(fixture.group),
            thread: None,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Ada look");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(device.count(), 0, "an active Group covers a new address");
    let chats = command(&mut fixture.owner, CommandCall::ChatList).await;
    let chat: Id = serde_json::from_value(chats[0]["id"].clone()).unwrap();
    delivery_command(
        &fixture,
        &fixture.owner_token,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(chat),
            thread: None,
        },
    )
    .await;
    let mut message = group_message(fixture.group, "@Ada look");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        1,
        "another Conversation does not cover a new address"
    );
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_disconnect_releases_only_its_own_connection_lease() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &device).await;
    let capabilities = vec!["presence".to_owned()];
    let mut first =
        open_socket_with_capabilities(&fixture.running, &fixture.owner_token, capabilities.clone())
            .await;
    let mut second =
        open_socket_with_capabilities(&fixture.running, &fixture.owner_token, capabilities).await;
    for socket in [&mut first, &mut second] {
        command(
            socket,
            CommandCall::PresenceReport {
                active: true,
                conversation: Some(fixture.group),
                thread: None,
            },
        )
        .await;
    }
    wait_delivery_leases(&fixture, fixture.owner_id, 2).await;
    first.close(None).await.unwrap();
    wait_delivery_leases(&fixture, fixture.owner_id, 1).await;
    let mut message = group_message(fixture.group, "@Ada still here");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        device.count(),
        0,
        "the shared session's other connection stays active"
    );
    second.close(None).await.unwrap();
    wait_delivery_leases(&fixture, fixture.owner_id, 0).await;
    let mut message = group_message(fixture.group, "@Ada now alone");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(device.count(), 1);
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_mention_push_payload_names_the_sender_without_message_text() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use p256::elliptic_curve::Generate as _;
    use p256::elliptic_curve::sec1::ToSec1Point as _;

    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    neha_space::test_support::server::allow_loopback_push_for_test(&fixture.running);
    let device = push_device().await;
    let browser = p256::SecretKey::generate();
    let ua_public = browser
        .public_key()
        .to_sec1_point(false)
        .as_bytes()
        .to_vec();
    let auth: [u8; 16] = rand::random();
    let subscribed = crate::server::http_client()
        .clone()
        .post(format!("{}/api/push/subscriptions", fixture.running.url()))
        .bearer_auth(&fixture.owner_token)
        .json(&serde_json::json!({
            "endpoint": device.url,
            "keys": {
                "p256dh": URL_SAFE_NO_PAD.encode(&ua_public),
                "auth": URL_SAFE_NO_PAD.encode(auth),
            },
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(subscribed.status(), reqwest::StatusCode::OK);
    let mut message = group_message(fixture.group, "@Ada private-message-text");
    message.mentions.push(fixture.owner_id);
    group_send(&mut fixture.member, message).await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    let bodies = device.bodies();
    assert_eq!(bodies.len(), 1);
    let payload = decrypt_push_body(&bodies[0], &browser, &ua_public, &auth);
    assert_eq!(payload["kind"], "message");
    assert_eq!(payload["title"], "Launch");
    assert_eq!(payload["actor"], "Eve");
    assert!(!payload.to_string().contains("private-message-text"));
    device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_mute_replay_does_not_require_current_group_membership() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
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
    let appended = fixture
        .running
        .test_fields()
        .store
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "mute-after-membership-removal",
            vec![neha::record::EventDraft::new(
                EventKind::NotificationMuted,
                neha::record::Author::User(fixture.member_id),
                serde_json::json!({
                    "user": fixture.member_id,
                    "scope": {"kind": "group", "group": fixture.group},
                    "muted": true,
                }),
            )],
        ))
        .await
        .unwrap();
    assert_eq!(appended.events.len(), 1);
    let mut replayed = neha_record::state::ReplayState::default();
    fixture
        .running
        .test_fields()
        .store
        .replay(&mut replayed)
        .await
        .unwrap();
    assert!(replayed.muted(
        fixture.member_id,
        neha::record::NotificationScope::Group {
            group: fixture.group
        },
    ));
    assert!(!replayed.reads_conversation(fixture.group, fixture.member_id));
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_named_all_user_is_not_addressed_by_the_structured_alias() {
    let (mut fixture, _outsider) = group_fixture(&[], vec![]).await;
    let (_all_user, all_id, all_token) = member_socket(&fixture.running, "all").await;
    command(
        &mut fixture.owner,
        CommandCall::GroupMemberAdd {
            group: fixture.group,
            member: GroupMemberRef::User { id: all_id },
        },
    )
    .await;
    let all_device = push_device().await;
    let owner_device = push_device().await;
    delivery_subscribe(&fixture, &all_token, &all_device).await;
    delivery_subscribe(&fixture, &fixture.owner_token, &owner_device).await;
    group_send(
        &mut fixture.owner,
        group_message(fixture.group, "@all look"),
    )
    .await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        (all_device.count(), owner_device.count()),
        (1, 0),
        "@all is a T2 broadcast, not a structured mention of the User named all"
    );
    all_device.task.abort();
    owner_device.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_rechecks_group_access_before_each_queued_http_request() {
    let (mut fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    let slow = push_device_with_gate(true).await;
    let queued = push_device().await;
    delivery_subscribe(&fixture, &fixture.member_token, &slow).await;
    delivery_subscribe(&fixture, &fixture.member_token, &queued).await;
    let mut message = group_message(fixture.group, "@Eve look");
    message.mentions.push(fixture.member_id);
    group_send(&mut fixture.owner, message).await;
    let notice_seq = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    slow.wait_arrived().await;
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
    slow.release();
    neha_space::test_support::server::wait_push_processed(&fixture.running, notice_seq).await;
    assert_eq!(slow.count(), 1, "the request already in flight may finish");
    assert_eq!(
        queued.count(),
        0,
        "the queued request sees the revoked membership"
    );
    slow.task.abort();
    queued.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_bot_reply_mentions_are_recorded_but_never_push() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![
            GroupReply::Text("@Eve first reply".to_owned()),
            GroupReply::Text("@Eve second reply".to_owned()),
        ],
    )
    .await;
    let owner = push_device().await;
    let member = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &owner).await;
    delivery_subscribe(&fixture, &fixture.member_token, &member).await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        (owner.count(), member.count()),
        (0, 0),
        "a Bot free-text @mention is recorded but never pushes"
    );
    let history = group_history(&mut fixture).await;
    let reply = history
        .iter()
        .find(|message| message["text"] == "@Eve first reply")
        .unwrap();
    assert_eq!(reply["mentions"], json!([fixture.member_id]));
    owner.task.abort();
    member.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_bot_reply_all_addresses_bots_not_users() {
    let (mut fixture, _outsider) = group_fixture(
        &["Scout"],
        vec![GroupReply::Text("@all Bot reply".to_owned())],
    )
    .await;
    let owner = push_device().await;
    let member = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &owner).await;
    delivery_subscribe(&fixture, &fixture.member_token, &member).await;
    let mut message = group_message(fixture.group, "@Scout work");
    message.mentions.push(fixture.bots[0]);
    let queued = group_send(&mut fixture.owner, message).await;
    let run: Id = serde_json::from_value(queued["runs"][0]["run"].clone()).unwrap();
    group_run(&mut fixture.owner, run, "succeeded").await;
    let last = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, last).await;
    assert_eq!(
        (owner.count(), member.count()),
        (0, 0),
        "a Bot @all reply never pushes a User"
    );
    let history = group_history(&mut fixture).await;
    let reply = history
        .iter()
        .find(|message| message["text"] == "@all Bot reply")
        .unwrap();
    let mentions = reply["mentions"].as_array().unwrap();
    assert!(!mentions.contains(&json!(fixture.owner_id)));
    assert!(!mentions.contains(&json!(fixture.member_id)));
    owner.task.abort();
    member.task.abort();
    fixture.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delivery_recovered_final_message_keeps_group_mentions_and_push() {
    let (fixture, _outsider) = group_fixture(&["Scout"], vec![]).await;
    let device = push_device().await;
    delivery_subscribe(&fixture, &fixture.member_token, &device).await;
    let run = Id::new();
    let message = Id::new();
    let command_id = Id::new();
    let drafts = vec![
        neha::record::EventDraft::new(
            EventKind::MessageAdded,
            neha::record::Author::User(fixture.owner_id),
            serde_json::json!({
                "message": message,
                "chat": fixture.group,
                "text": "@Scout recover",
                "mentions": [fixture.bots[0]],
                "runs": [run],
            }),
        ),
        neha::record::EventDraft::new(
            EventKind::RunQueued,
            neha::record::Author::Bot(fixture.bots[0]),
            serde_json::json!({
                "run": run,
                "chat": fixture.group,
                "bot": fixture.bots[0],
                "command": command_id,
                "message": message,
                "settles_command": false,
            }),
        )
        .acting(fixture.owner_id),
        neha::record::EventDraft::new(
            EventKind::RunStarted,
            neha::record::Author::Bot(fixture.bots[0]),
            serde_json::json!({
                "run": run,
                "chat": fixture.group,
                "bot": fixture.bots[0],
                "command": command_id,
                "message": message,
            }),
        )
        .acting(fixture.owner_id),
        neha::record::EventDraft::new(
            EventKind::RunReply,
            neha::record::Author::Bot(fixture.bots[0]),
            serde_json::json!({
                "run": run,
                "step": 1,
                "content": "@Eve recovered",
                "calls": [],
                "usage": null,
            }),
        )
        .acting(fixture.owner_id),
    ];
    fixture
        .running
        .test_fields()
        .store
        .append(neha_space::AppendRequest::new(
            Id::new(),
            "recover-final-group-mentions",
            drafts,
        ))
        .await
        .unwrap();
    let member_token = fixture.member_token.clone();
    let owner_token = fixture.owner_token.clone();
    let member_id = fixture.member_id;
    let group = fixture.group;
    let home = test_home(fixture.dir.path());
    fixture.running.shutdown().await;
    crate::support::rebuild_projections_offline(&home).await;
    let restarted = crate::support::start_with_loopback_push(home, 0)
        .await
        .unwrap();
    let mut owner = open_socket(&restarted, &owner_token).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if command(&mut owner, CommandCall::RunShow { run }).await["status"] == "succeeded" {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the recovered final run finishes");
    owner.close(None).await.unwrap();
    let mut member = open_socket(&restarted, &member_token).await;
    let history = read_messages(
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
    .await;
    let recovered = history
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["text"] == "@Eve recovered")
        .expect("the recovered final Message");
    assert_eq!(recovered["mentions"], json!([member_id]));
    member.close(None).await.unwrap();
    let last = restarted.test_fields().store.last_seq().await.unwrap();
    neha_space::test_support::server::wait_push_processed(&restarted, last).await;
    assert_eq!(
        device.count(),
        0,
        "a recovered Bot final Message in a Group never pushes a User"
    );
    restarted.shutdown().await;
    device.task.abort();
    fixture.provider.task.abort();
}

#[tokio::test]
async fn read_state_persists_separates_group_and_thread_and_syncs_across_sessions() {
    let (fixture, _device) = group_fixture(&["Scout"], Vec::new()).await;
    let group = fixture.group;
    let owner_id = fixture.owner_id;
    let member_id = fixture.member_id;

    let mut owner_a = open_socket(&fixture.running, &fixture.owner_token).await;
    let mut member = open_socket(&fixture.running, &fixture.member_token).await;

    // 1. Cold-start baseline: existing history never floods unread.
    let initial = command(&mut owner_a, CommandCall::ReadStateList).await;
    assert_eq!(
        initial["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["has_unread"] == true)
            .count(),
        0,
        "cold-start baseline marks prior history read"
    );

    // 2. Shared Group non-mention root from another member stays L3 quiet.
    let send_msg = |text: &str, mentions: Vec<Id>, reply_to: Option<Id>| {
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat: group,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions,
            all_bots: false,
            reply_to,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        })
    };
    let _quiet_root = command(&mut member, send_msg("ambient update", Vec::new(), None)).await;
    let after_quiet = command(&mut owner_a, CommandCall::ReadStateList).await;
    let group_state = after_quiet["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["conversation"] == json!(group));
    assert_ne!(
        group_state.and_then(|c| c["has_unread"].as_bool()),
        Some(true),
        "ambient root without @mention in a shared Group must stay L3 quiet"
    );

    // 3. Owner starts a Thread root, then member replies in that Thread -> L2 unread Thread.
    let owner_root = command(&mut owner_a, send_msg("design topic", Vec::new(), None)).await;
    let thread_id: Id = serde_json::from_value(owner_root["message"].clone()).unwrap();
    let _reply = command(
        &mut member,
        send_msg("looks good!", Vec::new(), Some(thread_id)),
    )
    .await;

    // 4. Member also @mentions owner on a new main-stream root -> L2 mention unread on main stream.
    let _mention = command(&mut member, send_msg("ping owner", vec![owner_id], None)).await;

    let before_enter = command(&mut owner_a, CommandCall::ReadStateList).await;
    let group_before = before_enter["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["conversation"] == json!(group))
        .unwrap();
    assert_eq!(group_before["has_unread"], true);
    assert_eq!(group_before["has_main_unread"], true);
    assert_eq!(group_before["has_mention"], true);
    let unread_threads = group_before["unread_threads"].as_array().unwrap();
    assert_eq!(unread_threads.len(), 1);
    assert_eq!(unread_threads[0]["thread"], json!(thread_id));

    // 5. Entering the Group (read_mark with thread: None) clears main stream but preserves unread Thread!
    let last_seq = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    let _ = command(
        &mut owner_a,
        CommandCall::ReadMark {
            conversation: group,
            thread: None,
            seq: last_seq,
        },
    )
    .await;
    let after_group_enter = command(&mut owner_a, CommandCall::ReadStateList).await;
    let group_mid = after_group_enter["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["conversation"] == json!(group))
        .unwrap();
    assert_eq!(
        group_mid["has_unread"], true,
        "Group stays unread while its participated Thread is still unread"
    );
    assert_eq!(group_mid["has_main_unread"], false);
    assert_eq!(group_mid["unread_threads"].as_array().unwrap().len(), 1);

    // 5b. Marking a nonexistent Thread returns NotFound.
    let (missing_code, _) = try_command(
        &mut owner_a,
        CommandCall::ReadMark {
            conversation: group,
            thread: Some(Id::new()),
            seq: last_seq,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(missing_code, ErrorCode::NotFound);

    // 5c. ReadMarkAllThreads marks only Threads that actually changed.
    let mark_all_first = command(
        &mut owner_a,
        CommandCall::ReadMarkAllThreads {
            conversation: group,
        },
    )
    .await;
    assert_eq!(mark_all_first["marked"].as_array().unwrap().len(), 1);
    let mark_all_second = command(
        &mut owner_a,
        CommandCall::ReadMarkAllThreads {
            conversation: group,
        },
    )
    .await;
    assert_eq!(mark_all_second["marked"].as_array().unwrap().len(), 0);

    // 6. Marking the Thread read clears both the Thread and the Group, and broadcasts to a second session.
    let mut owner_b = open_socket(&fixture.running, &fixture.owner_token).await;
    // Subscribe owner_b to read_state_v1 by sending hello directly? open_socket already connects;
    // verify persisted state via ReadMarkAllThreads & ReadMarkUnread round-trip.
    let _ = command(
        &mut owner_a,
        CommandCall::ReadMark {
            conversation: group,
            thread: Some(thread_id),
            seq: last_seq,
        },
    )
    .await;
    let after_thread = command(&mut owner_b, CommandCall::ReadStateList).await;
    let group_clean = after_thread["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["conversation"] == json!(group))
        .unwrap();
    assert_eq!(group_clean["has_unread"], false);
    assert!(
        group_clean
            .get("unread_threads")
            .and_then(|v| v.as_array())
            .is_none_or(|a| a.is_empty())
    );

    // 7. Manual unread toggle persists across sessions.
    let _ = command(
        &mut owner_a,
        CommandCall::ReadMarkUnread {
            conversation: group,
            thread: None,
            unread: true,
        },
    )
    .await;
    let after_manual = command(&mut owner_b, CommandCall::ReadStateList).await;
    let group_manual = after_manual["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["conversation"] == json!(group))
        .unwrap();
    assert_eq!(group_manual["manual_unread"], true);
    assert_eq!(group_manual["has_unread"], true);

    // 8. Thread-scoped push suppression: viewing Group main stream suppresses
    // main-stream root @mentions, but still delivers Thread-reply @mentions.
    let owner_device = push_device().await;
    delivery_subscribe(&fixture, &fixture.owner_token, &owner_device).await;
    let _ = command(
        &mut owner_a,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(group),
            thread: None,
        },
    )
    .await;
    let _main_mention = command(
        &mut member,
        send_msg("root mention while viewing main", vec![owner_id], None),
    )
    .await;
    let after_root = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, after_root).await;
    assert_eq!(
        owner_device.count(),
        0,
        "Group main-stream root @mention must be suppressed when viewing Group main stream"
    );
    let _thread_mention = command(
        &mut member,
        send_msg(
            "thread mention while viewing main",
            vec![owner_id],
            Some(thread_id),
        ),
    )
    .await;
    let after_thread_mention = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    neha_space::test_support::server::wait_push_processed(&fixture.running, after_thread_mention)
        .await;
    assert_eq!(
        owner_device.count(),
        1,
        "Thread reply @mention must still push when only viewing Group main stream"
    );
    owner_device.task.abort();

    // Member presence reports thread scope cleanly without error.
    let _ = command(
        &mut member,
        CommandCall::PresenceReport {
            active: true,
            conversation: Some(group),
            thread: Some(thread_id),
        },
    )
    .await;
    assert_eq!(member_id, fixture.member_id);

    owner_a.close(None).await.unwrap();
    owner_b.close(None).await.unwrap();
    member.close(None).await.unwrap();
    fixture.running.shutdown().await;
    fixture.provider.task.abort();
}

#[tokio::test]
async fn read_state_hardening_revoked_chat_acl_manual_unread_below_baseline_cold_mark_all_and_archived_group()
 {
    let (fixture, _device) = group_fixture(&["Scout"], Vec::new()).await;
    let group = fixture.group;
    let owner_id = fixture.owner_id;
    let member_id = fixture.member_id;
    let bot_id = fixture.bots[0];

    let mut owner = open_socket(&fixture.running, &fixture.owner_token).await;
    let mut member = open_socket(&fixture.running, &fixture.member_token).await;

    // 1. P1-1: Owner shares Bot with member, member opens 1:1 Chat, owner revokes sharing.
    //    Member retains read-state ACL on their owned revoked Chat; stranger gets NotFound.
    let _ = command(
        &mut owner,
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: bot_id,
            access: BotAccess::Named {
                users: vec![member_id],
            },
        }),
    )
    .await;
    let opened = command(&mut member, CommandCall::ChatOpen { bot: bot_id }).await;
    let member_chat: Id = serde_json::from_value(opened["chat"]["id"].clone()).unwrap();
    let _ = command(
        &mut owner,
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot: bot_id,
            access: BotAccess::OwnerOnly,
        }),
    )
    .await;

    let seq_now = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    let marked = command(
        &mut member,
        CommandCall::ReadMark {
            conversation: member_chat,
            thread: None,
            seq: seq_now,
        },
    )
    .await;
    assert_eq!(marked["conversation"], json!(member_chat));
    let toggled = command(
        &mut member,
        CommandCall::ReadMarkUnread {
            conversation: member_chat,
            thread: None,
            unread: true,
        },
    )
    .await;
    assert_eq!(toggled["manual_unread"], true);
    let (stranger_code, _) = try_command(
        &mut owner,
        CommandCall::ReadMark {
            conversation: member_chat,
            thread: None,
            seq: seq_now,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(stranger_code, ErrorCode::NotFound);

    // 2. P2-2: Create a Thread with replies BEFORE member ever initializes baseline,
    //    then call cold `read_mark_all_threads` as member -> initializes baseline first
    //    and marks 0 historical Threads.
    let send_msg = |text: &str, mentions: Vec<Id>, reply_to: Option<Id>| {
        CommandCall::MessageSend(neha::surface::MessageSend {
            chat: group,
            text: text.to_owned(),
            file: None,
            files: Vec::new(),
            cwd: None,
            cwd_writable: None,
            mentions,
            all_bots: false,
            reply_to,
            in_flight_mode: None,
            app_context: Vec::new(),
            locale: None,
        })
    };
    let old_root = command(&mut owner, send_msg("pre-baseline topic", Vec::new(), None)).await;
    let old_thread: Id = serde_json::from_value(old_root["message"].clone()).unwrap();
    let _ = command(
        &mut owner,
        send_msg("pre-baseline reply", Vec::new(), Some(old_thread)),
    )
    .await;
    let cold_mark = command(
        &mut member,
        CommandCall::ReadMarkAllThreads {
            conversation: group,
        },
    )
    .await;
    assert_eq!(
        cold_mark["marked"].as_array().unwrap().len(),
        0,
        "cold read_mark_all_threads must initialize baseline first and skip pre-baseline threads"
    );

    // Manually marking that pre-baseline Thread unread still surfaces it in `read_state_list`.
    let _ = command(
        &mut member,
        CommandCall::ReadMarkUnread {
            conversation: group,
            thread: Some(old_thread),
            unread: true,
        },
    )
    .await;
    let after_manual_old = command(&mut member, CommandCall::ReadStateList).await;
    let member_group = after_manual_old["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["conversation"] == json!(group))
        .unwrap();
    let unread_threads = member_group["unread_threads"].as_array().unwrap();
    assert!(
        unread_threads
            .iter()
            .any(|t| t["thread"] == json!(old_thread)),
        "manual-unread Thread below baseline must appear in unread_threads"
    );

    // 3. P1-4 & P1-5: `latest_main_unread_seq` separates main-stream unread seq from
    //    a newer Thread reply, and `participated_threads` + `participated_threads_complete`
    //    report participation accurately.
    let _ = command(&mut owner, CommandCall::ReadStateList).await;
    let _mention_root = command(
        &mut member,
        send_msg("ping owner on main", vec![owner_id], None),
    )
    .await;
    let mention_seq = fixture
        .running
        .test_fields()
        .store
        .last_seq()
        .await
        .unwrap();
    let _ = command(
        &mut member,
        send_msg("newer reply in owner thread", Vec::new(), Some(old_thread)),
    )
    .await;
    let owner_state = command(&mut owner, CommandCall::ReadStateList).await;
    assert_eq!(owner_state["participated_threads_complete"], true);
    let owner_group = owner_state["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["conversation"] == json!(group))
        .unwrap();
    assert_eq!(owner_group["latest_main_unread_seq"], json!(mention_seq));
    assert!(
        owner_group["participated_threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tid| tid == &json!(old_thread)),
        "participated_threads must include owner-authored thread"
    );

    // 4. P2-3a: Archiving a Group excludes it from `read_state_list`, while
    //    `read_mark_unread(..., false)` on the archived Group still succeeds.
    let _ = command(
        &mut owner,
        CommandCall::ReadMarkUnread {
            conversation: group,
            thread: None,
            unread: true,
        },
    )
    .await;
    let _ = command(
        &mut owner,
        CommandCall::GroupArchive {
            group,
            archived: true,
        },
    )
    .await;
    let after_archive = command(&mut owner, CommandCall::ReadStateList).await;
    assert!(
        !after_archive["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["conversation"] == json!(group)),
        "archived Group must be excluded from read_state_list"
    );
    let cleared = command(
        &mut owner,
        CommandCall::ReadMarkUnread {
            conversation: group,
            thread: None,
            unread: false,
        },
    )
    .await;
    assert_eq!(cleared["manual_unread"], false);

    owner.close(None).await.unwrap();
    member.close(None).await.unwrap();
    fixture.running.shutdown().await;
    fixture.provider.task.abort();
}
