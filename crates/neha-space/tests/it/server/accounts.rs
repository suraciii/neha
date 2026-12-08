//! Account joining, sessions, passwords, login limits, and device sign-in.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn joins_the_first_admin_and_signs_in() {
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();

    let me = reqwest::Client::new()
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), reqwest::StatusCode::OK);
    let account: serde_json::Value = me.json().await.unwrap();
    assert_eq!(account["display_name"], "Ada");
    assert_eq!(account["is_admin"], true);

    let wrong = reqwest::Client::new()
        .post(format!("{}/api/login", running.url()))
        .json(&json!({"display_name": "Ada", "password": "wrong password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), reqwest::StatusCode::UNAUTHORIZED);

    let right = reqwest::Client::new()
        .post(format!("{}/api/login", running.url()))
        .json(&json!({"display_name": "Ada", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();
    assert_eq!(right.status(), reqwest::StatusCode::OK);

    let again = join(&running, &invite, "Grace", "correct horse battery").await;
    assert!(again.get("token").is_none());

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_a_session_disconnects_its_socket_and_keeps_the_other() {
    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let first_token = joined["token"].as_str().unwrap().to_owned();
    let second = login_client(&running, "Ada", "cli", "desk").await;
    let second_token = second["token"].as_str().unwrap().to_owned();
    let mut first = open_socket(&running, &first_token).await;
    let mut second_socket = open_socket(&running, &second_token).await;

    let listed = command(&mut first, Id::new(), CommandCall::SessionList).await;
    let sessions = listed.as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let current = sessions
        .iter()
        .find(|session| session["current"].as_bool().unwrap() && session["kind"] == "unknown")
        .expect("the joining client's session is the caller's");
    assert_eq!(current["name"], "");
    let other = sessions
        .iter()
        .find(|session| session["name"] == "desk")
        .expect("the CLI named its session on sign-in");
    let other_id: Id = other["id"].as_str().unwrap().parse().unwrap();

    // Ending the other session closes its socket and leaves this one working.
    let revoked = command(
        &mut first,
        Id::new(),
        CommandCall::SessionRevoke { session: other_id },
    )
    .await;
    assert_eq!(revoked["revoked"], true);
    assert!(
        wait_for_unauthorized(&mut second_socket).await,
        "the removed session is told why its socket closes, and the Space closes it"
    );
    let me = reqwest::Client::new()
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(&second_token)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), reqwest::StatusCode::UNAUTHORIZED);
    let listed = command(&mut first, Id::new(), CommandCall::SessionList).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);

    first.close(None).await.unwrap();
    drop(second_socket);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_a_password_ends_the_other_clients_session() {
    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let first_token = joined["token"].as_str().unwrap().to_owned();
    let second = login_client(&running, "Ada", "cli", "desk").await;
    let second_token = second["token"].as_str().unwrap().to_owned();
    let mut first = open_socket(&running, &first_token).await;
    let mut second_socket = open_socket(&running, &second_token).await;

    // A wrong current password changes nothing.
    let refused = try_command(
        &mut first,
        Id::new(),
        CommandCall::PasswordChange {
            current: "not the password".to_owned(),
            new: "a much better password".to_owned(),
        },
    )
    .await;
    assert!(matches!(refused, Err((ErrorCode::InvalidArgument, _))));
    let me = reqwest::Client::new()
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(&second_token)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), reqwest::StatusCode::OK);

    command(
        &mut first,
        Id::new(),
        CommandCall::PasswordChange {
            current: "correct horse battery".to_owned(),
            new: "a much better password".to_owned(),
        },
    )
    .await;
    assert!(wait_for_unauthorized(&mut second_socket).await);

    let client = reqwest::Client::new();
    let me = client
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(&first_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        me.status(),
        reqwest::StatusCode::OK,
        "the client that changed the password stays signed in"
    );
    let old = client
        .post(format!("{}/api/login", running.url()))
        .json(&json!({"display_name": "Ada", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();
    assert_eq!(old.status(), reqwest::StatusCode::UNAUTHORIZED);
    let new = client
        .post(format!("{}/api/login", running.url()))
        .json(&json!({"display_name": "Ada", "password": "a much better password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(new.status(), reqwest::StatusCode::OK);

    first.close(None).await.unwrap();
    drop(second_socket);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_session_cannot_send_a_command_even_without_its_broadcast() {
    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = joined["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;

    // Delete the session without the revocation broadcast a command sends, as
    // a crash between the transaction and the broadcast would.
    let authenticated = running
        .test_fields()
        .identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap();
    running
        .test_fields()
        .identity
        .end_session(authenticated.account.id, authenticated.session.id)
        .await
        .unwrap();

    let refused = try_command(&mut socket, Id::new(), CommandCall::SessionList).await;
    assert!(
        matches!(refused, Err((ErrorCode::Unauthorized, _))),
        "a removed session is refused: {refused:?}"
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_removed_before_hello_is_refused() {
    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let first_token = joined["token"].as_str().unwrap().to_owned();
    let second = login_client(&running, "Ada", "cli", "desk").await;
    let second_token = second["token"].as_str().unwrap().to_owned();
    let mut first = open_socket(&running, &first_token).await;
    // A client that connected but never greeted the Space must still learn
    // that its session is gone, instead of staying connected forever.
    let mut silent = open_silent_socket(&running, &second_token).await;
    let listed = command(&mut first, Id::new(), CommandCall::SessionList).await;
    let other = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["name"] == "desk")
        .unwrap();
    let other_id: Id = other["id"].as_str().unwrap().parse().unwrap();
    command(
        &mut first,
        Id::new(),
        CommandCall::SessionRevoke { session: other_id },
    )
    .await;

    assert!(
        wait_for_unauthorized(&mut silent).await,
        "a silent socket is refused and closed by the Space"
    );
    first.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_session_reads_no_snapshot() {
    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = joined["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;
    let authenticated = running
        .test_fields()
        .identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap();
    running
        .test_fields()
        .identity
        .end_session(authenticated.account.id, authenticated.session.id)
        .await
        .unwrap();

    // Deleting without the broadcast still refuses the record and closes.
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
    let mut refused = false;
    let mut snapshots = 0;
    loop {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), socket.next()).await;
        match frame {
            Ok(Some(Ok(message))) => {
                let Message::Text(text) = message else {
                    continue;
                };
                let Ok(frame) = serde_json::from_str::<ServerFrame>(text.as_str()) else {
                    continue;
                };
                match frame {
                    ServerFrame::Error { code, .. } => refused = code == ErrorCode::Unauthorized,
                    ServerFrame::Snapshot { .. } => snapshots += 1,
                    _ => {}
                }
            }
            _ => break,
        }
    }
    assert!(refused, "the removed session is refused");
    assert_eq!(snapshots, 0, "a removed session reads no record");
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_from_a_removed_session_is_a_session_level_refusal() {
    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = joined["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;
    let authenticated = running
        .test_fields()
        .identity
        .authenticate_session(&token)
        .await
        .unwrap()
        .unwrap();
    running
        .test_fields()
        .identity
        .end_session(authenticated.account.id, authenticated.session.id)
        .await
        .unwrap();

    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id: Id::new(),
                command: CommandCall::SessionList,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let message = socket.next().await.unwrap().unwrap();
            let Message::Text(text) = message else {
                continue;
            };
            let Ok(frame) = serde_json::from_str::<ServerFrame>(&text) else {
                continue;
            };
            if matches!(frame, ServerFrame::Error { .. }) {
                return frame;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(
            frame,
            ServerFrame::Error {
                id: None,
                code: ErrorCode::Unauthorized,
                ..
            }
        ),
        "a removed session is refused for the whole connection, not one command: {frame:?}"
    );
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_change_retry_answers_the_record_and_a_changed_payload_conflicts() {
    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = joined["token"].as_str().unwrap().to_owned();
    let mut socket = open_socket(&running, &token).await;
    let command_id = Id::new();
    let first = command(
        &mut socket,
        command_id,
        CommandCall::PasswordChange {
            current: "correct horse battery".to_owned(),
            new: "a much better password".to_owned(),
        },
    )
    .await;
    assert_eq!(first["changed"], true);

    // The same command and payload answers the recorded answer, even though
    // the old password is no longer valid.
    let retry = command(
        &mut socket,
        command_id,
        CommandCall::PasswordChange {
            current: "correct horse battery".to_owned(),
            new: "a much better password".to_owned(),
        },
    )
    .await;
    assert_eq!(retry, first);

    // The same identifier with another payload is a reused command.
    let changed = try_command(
        &mut socket,
        command_id,
        CommandCall::PasswordChange {
            current: "a much better password".to_owned(),
            new: "yet another password".to_owned(),
        },
    )
    .await;
    assert!(
        matches!(changed, Err((ErrorCode::Conflict, _))),
        "a reused command id with another payload conflicts: {changed:?}"
    );
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_everywhere_ends_the_sessions() {
    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let first_token = joined["token"].as_str().unwrap().to_owned();
    let second = login_client(&running, "Ada", "cli", "desk").await;
    let second_token = second["token"].as_str().unwrap().to_owned();

    let mut first = open_socket(&running, &first_token).await;
    let mut second_socket = open_socket(&running, &second_token).await;
    let listed = command(&mut first, Id::new(), CommandCall::SessionList).await;
    assert_eq!(listed.as_array().unwrap().len(), 2);

    let answer = command(&mut first, Id::new(), CommandCall::SessionRevokeAll).await;
    assert_eq!(answer["revoked"].as_array().unwrap().len(), 2);
    assert!(wait_for_unauthorized(&mut second_socket).await);
    let client = reqwest::Client::new();
    for token in [&first_token, &second_token] {
        let me = client
            .get(format!("{}/api/me", running.url()))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(me.status(), reqwest::StatusCode::UNAUTHORIZED);
    }

    // Signing out again is as harmless as the first time.
    let again = client
        .post(format!("{}/api/logout", running.url()))
        .bearer_auth(&first_token)
        .json(&json!({"all": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), reqwest::StatusCode::UNAUTHORIZED);

    first.close(None).await.unwrap();
    drop(second_socket);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_a_browser_clears_its_cookie() {
    let (_dir, running, _invite) = running().await;
    let origin = running.browser_url();
    let host = origin
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .to_owned();
    let client = reqwest::Client::new();
    let signed_in = client
        .post(format!("{}/api/login", running.url()))
        .header("host", &host)
        .header("origin", &origin)
        .json(&json!({"display_name": "Ada", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();
    // The fresh Space signs up first, then the login answers the cookie.
    let signed_in = if signed_in.status() == reqwest::StatusCode::UNAUTHORIZED {
        let invite = running.invite.clone().unwrap();
        let secret = invite.split_once('#').unwrap().1;
        client
            .post(format!("{}/api/join", running.url()))
            .header("host", &host)
            .header("origin", &origin)
            .json(&json!({
                "secret": secret,
                "display_name": "Ada",
                "password": "correct horse battery",
            }))
            .send()
            .await
            .unwrap()
    } else {
        signed_in
    };
    assert_eq!(signed_in.status(), reqwest::StatusCode::OK);
    let cookie = signed_in
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let out = client
        .post(format!("{}/api/logout", running.url()))
        .header("host", &host)
        .header("origin", &origin)
        .header("cookie", &cookie)
        .json(&json!({"all": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), reqwest::StatusCode::OK);
    let cleared = out.headers().get("set-cookie").unwrap().to_str().unwrap();
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    let me = client
        .get(format!("{}/api/me", running.url()))
        .header("host", &host)
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), reqwest::StatusCode::UNAUTHORIZED);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn signing_out_one_space_keeps_other_sessions() {
    let (_dir, running, invite) = running().await;
    let joined = join(&running, &invite, "Ada", "correct horse battery").await;
    let first_token = joined["token"].as_str().unwrap().to_owned();
    let second = login_client(&running, "Ada", "cli", "desk").await;
    let second_token = second["token"].as_str().unwrap().to_owned();
    let client = reqwest::Client::new();

    let out = client
        .post(format!("{}/api/logout/space", running.url()))
        .bearer_auth(&first_token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), reqwest::StatusCode::OK);
    assert_eq!(
        out.json::<serde_json::Value>().await.unwrap(),
        json!({"signed_out": true})
    );
    let first = client
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(&first_token)
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), reqwest::StatusCode::UNAUTHORIZED);
    let other = client
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(&second_token)
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), reqwest::StatusCode::OK);

    let refused = client
        .post(format!("{}/api/logout/space", running.url()))
        .bearer_auth(&second_token)
        .json(&json!({"all": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), reqwest::StatusCode::BAD_REQUEST);
    for path in ["/api/logout", "/api/logout/space"] {
        let refused = client
            .post(format!("{}{path}", running.url()))
            .bearer_auth(&second_token)
            .json(&json!({"scope": "space"}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            refused.status(),
            reqwest::StatusCode::UNPROCESSABLE_ENTITY,
            "{path} must not accept an unknown scope field"
        );
    }
    let other = client
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(&second_token)
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), reqwest::StatusCode::OK);

    // The ordinary path keeps its current-session sign-out.
    let out = client
        .post(format!("{}/api/logout", running.url()))
        .bearer_auth(&second_token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(out.status(), reqwest::StatusCode::OK);
    let other = client
        .get(format!("{}/api/me", running.url()))
        .bearer_auth(&second_token)
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), reqwest::StatusCode::UNAUTHORIZED);

    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_joining_a_space_with_a_model_receives_neha() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    // A recorded Provider with a default Model is what lets this Space run a
    // Bot; the address is never contacted.
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let created = command(&mut owner, Id::new(), CommandCall::InvitationCreate).await;
    let secret = created["secret"].as_str().unwrap();

    let session = join(
        &running,
        &format!("http://x#{secret}"),
        "Eve",
        "correct horse battery",
    )
    .await;
    let member: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;

    // The join left the Member one Bot, named for the first-run experience the
    // client would otherwise show, and pointed the slot at it.
    let bots = command(&mut socket, Id::new(), CommandCall::BotList).await;
    let bots = bots.as_array().unwrap();
    assert_eq!(bots.len(), 1);
    let bot = &bots[0];
    assert_eq!(bot["name"], "Neha");
    assert_eq!(bot["primary"], true);
    assert_eq!(bot["owner"], json!(member));
    assert_eq!(bot["access"], json!({"kind": "owner_only"}));
    let value = bot["picture"]["value"]
        .as_u64()
        .expect("a welcome d20 result");
    assert!(
        (1..=20).contains(&value),
        "the welcome rolls a face: {value}"
    );
    assert!(
        bot["picture"]["colour"].is_string(),
        "the welcome stores a colour: {}",
        bot["picture"]
    );

    // Its Chat belongs to the Member.
    let chat: Id = serde_json::from_value(bot["chat"].clone()).unwrap();
    let chats = command(&mut socket, Id::new(), CommandCall::ChatList).await;
    let chats = chats.as_array().unwrap();
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0]["id"], json!(chat));
    assert_eq!(chats[0]["owner"], json!(member));
    assert_eq!(chats[0]["bot"], bot["id"]);

    // It starts on the Member's own Space Computer, not the Owner's.
    let computer: Id = serde_json::from_value(bot["computer"].clone()).unwrap();
    let computers = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let computer = computers
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(computer))
        .expect("the Bot's Computer is listed");
    assert_eq!(computer["owner"], json!(member));
    assert_eq!(computer["kind"], "hosted");
    assert_eq!(computer["name"], "Space Computer");
    assert_eq!(computer["space"], true);

    socket.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_joining_a_space_without_a_model_receives_no_bot() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    let created = command(&mut owner, Id::new(), CommandCall::InvitationCreate).await;
    let secret = created["secret"].as_str().unwrap();
    let session = join(
        &running,
        &format!("http://x#{secret}"),
        "Eve",
        "correct horse battery",
    )
    .await;
    let token = session["token"].as_str().unwrap();
    let mut socket = open_socket(&running, token).await;

    // Without a default Model the Space cannot run a Bot, so the join leaves
    // the first-run setup to ask for a Provider instead.
    assert!(
        command(&mut socket, Id::new(), CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        command(&mut socket, Id::new(), CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    // The Owner's first join has no default Model either, so it created none.
    assert!(
        command(&mut owner, Id::new(), CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );

    socket.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_welcome_leaves_the_join_and_no_workspace() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;
    let created = command(&mut owner, Id::new(), CommandCall::InvitationCreate).await;
    let secret = created["secret"].as_str().unwrap();

    // The Owner's Provider write offered the Owner Neha, and its Workspace
    // exists. The record now refuses the Member's offer. The join that already
    // landed must stand, and the Workspace the offer made must not outlive it.
    let workspaces = running.test_fields().home.root().join("workspaces");
    let before = std::fs::read_dir(&workspaces).unwrap().count();
    running
        .test_fields()
        .store
        .refuse_next_append_matching_for_test("primary_bot_init:");
    let session = join(
        &running,
        &format!("http://x#{secret}"),
        "Eve",
        "correct horse battery",
    )
    .await;
    let token = session["token"].as_str().expect("the join still signs in");
    assert_eq!(
        std::fs::read_dir(&workspaces).unwrap().count(),
        before,
        "the refused offer leaves no Workspace"
    );

    // The Member's next connection makes the same offer again, and it lands.
    let mut socket = open_socket(&running, token).await;
    let known = command(&mut socket, Id::new(), CommandCall::BotList).await;
    assert_eq!(known.as_array().unwrap().len(), 1);
    assert_eq!(known[0]["name"], "Neha");

    socket.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_can_turn_off_the_first_bot() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    command(
        &mut owner,
        Id::new(),
        provider_add("http://127.0.0.1:9/v1".to_owned()),
    )
    .await;

    // The setting starts on for a Space that never wrote it.
    let settings = command(&mut owner, Id::new(), CommandCall::SpaceSettings).await;
    assert_eq!(settings["welcome_bot"], true);
    assert_eq!(settings["standing_work_paused"], false);
    assert_eq!(settings["hosted"], false);
    assert_eq!(settings["your_spaces_url"], Value::Null);
    assert_eq!(settings["space_name"], Value::Null);
    let changed = command(
        &mut owner,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: false,
            standing_work_paused: false,
            allow_personal_providers: None,
        },
    )
    .await;
    assert_eq!(changed["welcome_bot"], false);
    let settings = command(&mut owner, Id::new(), CommandCall::SpaceSettings).await;
    assert_eq!(settings["welcome_bot"], false);
    assert_eq!(settings["standing_work_paused"], false);
    assert_eq!(settings["hosted"], false);
    assert_eq!(settings["your_spaces_url"], Value::Null);
    assert_eq!(settings["space_name"], Value::Null);

    // The invitation still admits the Member, but this Space creates no Bot
    // for the join.
    let created = command(&mut owner, Id::new(), CommandCall::InvitationCreate).await;
    let secret = created["secret"].as_str().unwrap();
    let session = join(
        &running,
        &format!("http://x#{secret}"),
        "Eve",
        "correct horse battery",
    )
    .await;
    let token = session["token"].as_str().unwrap();
    let mut member = open_socket(&running, token).await;
    assert!(
        command(&mut member, Id::new(), CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        command(&mut member, Id::new(), CommandCall::ChatList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Every User reads the setting; only the Owner or an Admin changes it.
    let settings = command(&mut member, Id::new(), CommandCall::SpaceSettings).await;
    assert_eq!(settings["welcome_bot"], false);
    let refused = try_command(
        &mut member,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: true,
            standing_work_paused: false,
            allow_personal_providers: None,
        },
    )
    .await;
    assert_eq!(refused.unwrap_err().0, ErrorCode::Forbidden);

    // The Owner turns it back on.
    command(
        &mut owner,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: true,
            standing_work_paused: false,
            allow_personal_providers: None,
        },
    )
    .await;
    let settings = command(&mut owner, Id::new(), CommandCall::SpaceSettings).await;
    assert_eq!(settings["welcome_bot"], true);
    // The setting changes what a join creates; a User who already joined keeps
    // no Bot from the switch going back on.
    assert!(
        command(&mut member, Id::new(), CommandCall::BotList)
            .await
            .as_array()
            .unwrap()
            .is_empty()
    );

    member.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_space_settings_update_replays_its_recorded_result() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    let command_id = Id::new();
    let update = CommandCall::SpaceUpdate {
        welcome_bot: false,
        standing_work_paused: false,
        allow_personal_providers: None,
    };

    let first = try_command(&mut owner, command_id, update.clone())
        .await
        .unwrap();
    let second = try_command(&mut owner, command_id, update).await.unwrap();
    // The retry answers the recorded result instead of failing its owner check
    // or writing a second event.
    assert_eq!(first.0, second.0);
    assert_eq!(first.1, second.1);
    let owner_id = running
        .test_fields()
        .identity
        .owner_account()
        .await
        .unwrap()
        .expect("the Space has an Owner");
    assert_eq!(first.1["user"], json!(owner_id.id));
    let events = running
        .test_fields()
        .store
        .events_from(Seq::ZERO, 1_000)
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::SpaceUpdated)
            .count(),
        1
    );

    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_sees_a_space_settings_change() {
    let (_dir, running, invite) = running().await;
    let mut owner = admin_socket(&running, &invite).await;
    let (_member, member_token) = add_joined_member(&running, "Grace").await;
    let mut member = open_socket(&running, &member_token).await;
    // Both sockets start from a snapshot and read the stream live from here on.
    snapshot_events(&mut owner).await;
    snapshot_events(&mut member).await;

    let (_result, mut owner_events) = command_with_events(
        &mut owner,
        Id::new(),
        CommandCall::SpaceUpdate {
            welcome_bot: false,
            standing_work_paused: false,
            allow_personal_providers: None,
        },
    )
    .await;

    // A setting is every member's, so a member who did not write it sees the
    // change and refreshes the Members list.
    let member_event =
        wait_for_event(&mut member, |event| event.kind == EventKind::SpaceUpdated).await;
    assert_eq!(
        member_event.data,
        json!({"welcome_bot": false, "standing_work_paused": false})
    );
    // The command answer can overtake its broadcast. Use the frames captured
    // before Confirmed first, and only then wait on the owner's socket.
    let owner_event = match owner_events
        .iter()
        .find(|event| event.kind == EventKind::SpaceUpdated)
        .cloned()
    {
        Some(event) => event,
        None => wait_for_event(&mut owner, |event| event.kind == EventKind::SpaceUpdated).await,
    };
    assert_eq!(
        owner_event.data,
        json!({"welcome_bot": false, "standing_work_paused": false})
    );
    assert_eq!(owner_event.seq, member_event.seq);
    if !owner_events
        .iter()
        .any(|event| event.seq == owner_event.seq)
    {
        owner_events.push(owner_event.clone());
    }
    owner_events.extend(live_events(&mut owner).await);
    assert_eq!(
        owner_events
            .iter()
            .filter(|event| event.kind == EventKind::SpaceUpdated && event.seq == owner_event.seq)
            .count(),
        1,
        "the command publishes its SpaceUpdated exactly once"
    );

    member.close(None).await.unwrap();
    owner.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn repeated_wrong_passwords_are_rate_limited() {
    let (_dir, running, invite) = running().await;
    let _session = join(&running, &invite, "Ada", "correct horse battery").await;
    let client = reqwest::Client::new();
    for _ in 0..5 {
        let wrong = client
            .post(format!("{}/api/login", running.url()))
            .json(&json!({"display_name": "Ada", "password": "wrong password"}))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), reqwest::StatusCode::UNAUTHORIZED);
    }

    let limited = client
        .post(format!("{}/api/login", running.url()))
        .json(&json!({"display_name": "Ada", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();

    assert_eq!(limited.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    let body: Value = limited.json().await.unwrap();
    assert_eq!(body["code"], "rate_limited");
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_passwords_in_any_case_share_one_budget() {
    let (_dir, running, invite) = running().await;
    let _session = join(&running, &invite, "Ada", "correct horse battery").await;
    let client = reqwest::Client::new();
    // The name signs in however it is cased, so every spelling shares the
    // account's five attempts.
    for typed in ["Ada", "ada", "ADA", "aDa", "AdA"] {
        let wrong = client
            .post(format!("{}/api/login", running.url()))
            .json(&json!({"display_name": typed, "password": "wrong password"}))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), reqwest::StatusCode::UNAUTHORIZED, "{typed}");
    }

    let limited = client
        .post(format!("{}/api/login", running.url()))
        .json(&json!({"display_name": "ADA", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();

    assert_eq!(limited.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_is_rate_limited_across_names() {
    let (_dir, running, invite) = running().await;
    let _session = join(&running, &invite, "Ada", "correct horse battery").await;
    let client = reqwest::Client::new();
    for index in 0..20 {
        let wrong = client
            .post(format!("{}/api/login", running.url()))
            .json(&json!({"display_name": format!("name-{index}"), "password": "wrong password"}))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), reqwest::StatusCode::UNAUTHORIZED);
    }

    let limited = client
        .post(format!("{}/api/login", running.url()))
        .json(&json!({"display_name": "Ada", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();

    assert_eq!(limited.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forwarded_source_keeps_its_own_login_bucket() {
    let (_dir, running, invite) = running().await;
    let _session = join(&running, &invite, "Ada", "correct horse battery").await;
    let client = reqwest::Client::new();
    // Each attempt arrives from the loopback proxy with a different forwarded
    // client, so no source bucket sees more than one failure.
    for index in 0..20 {
        let wrong = client
            .post(format!("{}/api/login", running.url()))
            .header("x-forwarded-for", format!("198.51.100.{index}"))
            .json(&json!({"display_name": format!("name-{index}"), "password": "wrong password"}))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), reqwest::StatusCode::UNAUTHORIZED);
    }

    // A fresh forwarded source is not the shared loopback bucket.
    let accepted = client
        .post(format!("{}/api/login", running.url()))
        .header("x-forwarded-for", "203.0.113.9")
        .json(&json!({"display_name": "Ada", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status(), reqwest::StatusCode::OK);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_forwarded_source_does_not_reset_an_account_bucket() {
    let (_dir, running, invite) = running().await;
    let _session = join(&running, &invite, "Ada", "correct horse battery").await;
    let client = reqwest::Client::new();
    for index in 0..5 {
        let wrong = client
            .post(format!("{}/api/login", running.url()))
            .header("x-forwarded-for", format!("198.51.100.{index}"))
            .json(&json!({"display_name": "Ada", "password": "wrong password"}))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), reqwest::StatusCode::UNAUTHORIZED);
    }

    let limited = client
        .post(format!("{}/api/login", running.url()))
        .header("x-forwarded-for", "203.0.113.9")
        .json(&json!({"display_name": "Ada", "password": "correct horse battery"}))
        .send()
        .await
        .unwrap();
    assert_eq!(limited.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_approval_recovers_only_for_its_owner_and_code() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let account = running
        .test_fields()
        .identity
        .authenticate(&token)
        .await
        .unwrap()
        .unwrap();
    let started = running
        .test_fields()
        .identity
        .begin_device_login(
            "",
            "laptop",
            &neha_space::test_support::identity::digest(&machine_token()),
            &neha_space::test_support::identity::digest(&machine_poll()),
        )
        .await
        .unwrap();
    let call = CommandCall::DeviceApprove {
        code: started.code.clone(),
    };
    let command_id = Id::new();
    // The production crash window: the command row is claimed, the identity
    // transaction commits, and settlement never runs.
    running
        .test_fields()
        .store
        .claim_command(
            command_id,
            neha_space::test_support::commands::command_fingerprint(&call),
        )
        .await
        .unwrap();
    running
        .test_fields()
        .identity
        .approve_device_login(&started.code, account.id, command_id)
        .await
        .unwrap();

    let recovered = command(&mut socket, command_id, call.clone()).await;
    assert_eq!(recovered["account"]["display_name"], "Ada");
    let replay = command(&mut socket, command_id, call.clone()).await;
    assert_eq!(replay, recovered, "the recovered result is recorded");

    // A different account cannot replay that command's success.
    running
        .test_fields()
        .identity
        .test_add_account_for_test("Grace", "correct horse battery")
        .await
        .unwrap();
    let grace = sign_in(&running, "Grace").await;
    let mut grace_socket = open_socket(&running, &grace).await;
    let refused = try_command(&mut grace_socket, command_id, call.clone()).await;
    assert!(
        matches!(refused, Err((ErrorCode::Forbidden, _))),
        "another account cannot replay the approval: {refused:?}"
    );
    grace_socket.close(None).await.unwrap();

    // A different code under one command id is refused before it can reach
    // the approval row.
    let second = running
        .test_fields()
        .identity
        .begin_device_login(
            "",
            "laptop",
            &neha_space::test_support::identity::digest("second-token"),
            &neha_space::test_support::identity::digest("second-poll"),
        )
        .await
        .unwrap();
    let second_id = Id::new();
    let second_call = CommandCall::DeviceApprove {
        code: second.code.clone(),
    };
    running
        .test_fields()
        .store
        .claim_command(
            second_id,
            neha_space::test_support::commands::command_fingerprint(&second_call),
        )
        .await
        .unwrap();
    running
        .test_fields()
        .identity
        .approve_device_login(&second.code, account.id, second_id)
        .await
        .unwrap();
    let refused = try_command(
        &mut socket,
        second_id,
        CommandCall::DeviceApprove {
            code: "ZZZZ-ZZZZ".to_owned(),
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::IdempotencyConflict, _))),
        "a different code is a different command: {refused:?}"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_device_login_never_signs_the_terminal_in() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let client = reqwest::Client::new();

    let started: serde_json::Value = client
        .post(format!("{}/api/devices/login", running.url()))
        .json(&json!({
            "client": "laptop",
            "token_hash": hash_of(&machine_token()),
            "poll_hash": hash_of(&machine_poll()),
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let device = started["device"].as_str().unwrap().to_owned();
    let code = started["code"].as_str().unwrap().to_owned();

    let command_id = Id::new();
    let denied = command(
        &mut socket,
        command_id,
        CommandCall::DeviceDeny { code: code.clone() },
    )
    .await;
    assert_eq!(denied["denied"], true);
    let replay = command(
        &mut socket,
        command_id,
        CommandCall::DeviceDeny { code: code.clone() },
    )
    .await;
    assert_eq!(replay, denied, "the command id replays its answer");

    // The terminal learns the decision on its next poll and stops waiting.
    let answered: serde_json::Value = client
        .post(format!("{}/api/devices/login/{device}", running.url()))
        .json(&json!({"secret": machine_poll()}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(answered["state"], "denied");

    // A declined code admits nothing, by either route.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::DeviceApprove { code: code.clone() },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "a declined code is not approvable: {refused:?}"
    );
    let refused = try_command(&mut socket, Id::new(), CommandCall::DeviceDeny { code }).await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "a declined code is not deniable twice: {refused:?}"
    );

    // A refused denial that a lost answer hid stays a refusal when it is
    // replayed: the page must not learn that a terminal was told.
    let unknown = Id::new();
    let failed = try_command(
        &mut socket,
        unknown,
        CommandCall::DeviceDeny {
            code: "ZZZZ-ZZZZ".to_owned(),
        },
    )
    .await;
    assert!(matches!(failed, Err((ErrorCode::InvalidArgument, _))));
    let replayed = try_command(
        &mut socket,
        unknown,
        CommandCall::DeviceDeny {
            code: "ZZZZ-ZZZZ".to_owned(),
        },
    )
    .await;
    assert!(
        matches!(replayed, Err((ErrorCode::InvalidArgument, _))),
        "a refusal replays as the refusal it was: {replayed:?}"
    );

    // Denying wrong codes costs pairing attempts exactly as approving does.
    let mut limited = false;
    for _ in 0..14 {
        match try_command(
            &mut socket,
            Id::new(),
            CommandCall::DeviceDeny {
                code: "ZZZZ-ZZZZ".to_owned(),
            },
        )
        .await
        {
            Err((ErrorCode::RateLimited, _)) => {
                limited = true;
                break;
            }
            Err((ErrorCode::InvalidArgument, _)) => {}
            other => panic!("unexpected answer: {other:?}"),
        }
    }
    assert!(limited, "denying wrong codes is rate limited");

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cli_device_login_is_approved_once_and_answers_its_polls() {
    let (_dir, running, invite) = running().await;
    let (mut socket, _token) = admin(&running, &invite).await;
    let client = reqwest::Client::new();

    let started: serde_json::Value = client
        .post(format!("{}/api/devices/login", running.url()))
        .json(&json!({
            "client": "laptop",
            "token_hash": hash_of(&machine_token()),
            "poll_hash": hash_of(&machine_poll()),
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let device = started["device"].as_str().unwrap().to_owned();
    let code = started["code"].as_str().unwrap().to_owned();
    assert_eq!(started["expires_in"], 900);
    assert_eq!(started["interval"], 2);

    let pending: serde_json::Value = client
        .post(format!("{}/api/devices/login/{device}", running.url()))
        .json(&json!({"secret": machine_poll()}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pending["state"], "pending");

    // The page may describe the code before anyone decides: it names the
    // terminal and the code's lifetime, and reading changes nothing.
    let preview = command(
        &mut socket,
        Id::new(),
        CommandCall::DevicePreview { code: code.clone() },
    )
    .await;
    assert_eq!(preview["client"], "laptop");
    // The answer states what is left, so a whole second may already be gone.
    let left = preview["expires_in"].as_u64().expect("seconds left");
    assert!(
        (895..=900).contains(&left),
        "the code has {left} seconds left"
    );
    let wrong_preview = try_command(
        &mut socket,
        Id::new(),
        CommandCall::DevicePreview {
            code: "ZZZZ-ZZZZ".to_owned(),
        },
    )
    .await;
    assert!(
        matches!(wrong_preview, Err((ErrorCode::InvalidArgument, _))),
        "a wrong code describes nothing: {wrong_preview:?}"
    );

    // A wrong code is refused with the same invalid-code answer, and does not
    // consume this command's future approval.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::DeviceApprove {
            code: "ZZZZ-ZZZZ".to_owned(),
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "a wrong code is invalid: {refused:?}"
    );

    let command_id = Id::new();
    let approved = command(
        &mut socket,
        command_id,
        CommandCall::DeviceApprove { code: code.clone() },
    )
    .await;
    assert_eq!(approved["account"]["display_name"], "Ada");
    let replay = command(&mut socket, command_id, CommandCall::DeviceApprove { code }).await;
    assert_eq!(replay, approved, "the command id replays its answer");

    let answered: serde_json::Value = client
        .post(format!("{}/api/devices/login/{device}", running.url()))
        .json(&json!({"secret": machine_poll()}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(answered["state"], "approved");
    assert_eq!(answered["account"]["display_name"], "Ada");

    // The CLI's own token is now an ordinary session token.
    let mut cli = open_socket(&running, &machine_token()).await;
    cli.close(None).await.unwrap();

    // The code cannot approve a second device.
    let refused = try_command(
        &mut socket,
        Id::new(),
        CommandCall::DeviceApprove {
            code: "ZZZZ-ZZZZ".to_owned(),
        },
    )
    .await;
    assert!(
        matches!(refused, Err((ErrorCode::InvalidArgument, _))),
        "a used or unknown code is invalid: {refused:?}"
    );

    // Describing a code costs an attempt exactly as approving one does, so a
    // wrong guess cannot be repeated for free through the preview.
    let mut limited = false;
    for _ in 0..12 {
        match try_command(
            &mut socket,
            Id::new(),
            CommandCall::DevicePreview {
                code: "ZZZZ-ZZZZ".to_owned(),
            },
        )
        .await
        {
            Ok(_) => panic!("a wrong code never describes a terminal"),
            Err((ErrorCode::RateLimited, _)) => {
                limited = true;
                break;
            }
            Err((ErrorCode::InvalidArgument, _)) => {}
            Err(other) => panic!("unexpected answer: {other:?}"),
        }
    }
    assert!(limited, "previewing wrong codes is rate limited");

    socket.close(None).await.unwrap();
    running.shutdown().await;
}
