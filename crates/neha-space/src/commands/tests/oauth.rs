use super::super::*;
use super::test_support::*;
use neha::surface::McpSignInStart;

/// A plan the OAuth client would have made; a status test never finishes
/// its flow.
fn sign_in_plan() -> crate::oauth::SignInPlan {
    crate::oauth::SignInPlan {
        authorize_url: reqwest::Url::parse("https://auth.example.com/authorize").unwrap(),
        state: "state-token".to_owned(),
        code_verifier: "verifier".to_owned(),
        token_endpoint: reqwest::Url::parse("https://auth.example.com/token").unwrap(),
        client_id: "client".to_owned(),
        redirect_uri: "http://neha-test.localhost:8080/api/mcp/signin/callback".to_owned(),
        resource: "https://example.com/mcp".to_owned(),
        issuer: "https://auth.example.com".to_owned(),
        iss_required: false,
    }
}

/// A pending sign-in a test places in the projection.
fn pending_sign_in(account: Id, server: Option<Id>, url: &str) -> PendingSignIn {
    PendingSignIn {
        command: Id::new(),
        account,
        server,
        name: None,
        url: url.to_owned(),
        bind_url: String::new(),
        scope: neha::record::McpScope::Space,
        plan: sign_in_plan(),
        cli: false,
        created_at: std::time::Instant::now(),
        status: SignInStatus::Pending,
    }
}

#[tokio::test]
async fn a_user_connects_their_own_credential_to_a_server() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let user = account(false);
    let stranger = account(false);
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    let context = space.context();

    // A signed-in User attaches a personal credential to the Space's
    // server; the server stays the Space's and no second one appears.
    let command = Id::new();
    let connected = super::super::mcp_connect(
        &context,
        &user,
        command,
        "connect".to_owned(),
        server,
        Some("user-token".to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(connected.result["server"], json!(server));
    assert_eq!(connected.result["credential"], json!("user"));
    assert_eq!(connected.result["connected"], json!(true));
    assert_eq!(
        connected.result["user"],
        json!(user.id),
        "the recorded answer belongs to the command's owner"
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, Some(user.id))
            .await
            .unwrap()
            .as_deref(),
        Some("user-token")
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap(),
        None,
        "a User's credential is not the Space's"
    );
    assert_eq!(
        space.plane.state.read().unwrap().mcps.len(),
        1,
        "a connection is not a second server"
    );
    let updates: Vec<Value> = space
        .plane
        .store
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events
        .iter()
        .filter(|event| event.kind == EventKind::McpServerUpdated)
        .map(|event| event.data.clone())
        .collect();
    assert_eq!(updates.len(), 1, "a connection writes one update");
    assert_eq!(updates[0]["server"], json!(server));
    assert_eq!(updates[0]["credential"], json!(true));
    assert_eq!(updates[0]["url"], json!(null));
    assert_eq!(
        updates[0]["scope"],
        json!("user"),
        "a personal credential's change stays between the member and the Space"
    );
    // The projection keeps the server the Space connected: the event's
    // scope describes the credential change, not the server.
    {
        let state = space.plane.state.read().unwrap();
        let view = state.mcp(server).unwrap();
        assert_eq!(view.scope, neha::record::McpScope::Space);
        assert_eq!(view.user, None);
    }

    // A retry replays the recorded answer and writes nothing.
    let cursor = space.plane.store.last_seq().await.unwrap();
    let replayed = super::super::mcp_connect(
        &context,
        &user,
        command,
        "connect".to_owned(),
        server,
        Some("user-token".to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(replayed.result, connected.result);
    assert!(replayed.events.is_empty(), "a replay appends nothing");
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);

    // An empty token connects nothing.
    let error = refused(
        super::super::mcp_connect(
            &context,
            &user,
            Id::new(),
            "empty".to_owned(),
            server,
            Some("   ".to_owned()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, Some(user.id))
            .await
            .unwrap()
            .as_deref(),
        Some("user-token"),
        "a refused connection keeps the working token"
    );

    // A server the Space does not hold is not found.
    let error = refused(
        super::super::mcp_connect(
            &context,
            &user,
            Id::new(),
            "missing".to_owned(),
            Id::new(),
            Some("token".to_owned()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // A server a User connected takes only its owner's credential: the
    // Admin is not special here.
    let theirs = Id::new();
    space
        .record(
            Id::new(),
            "connect-user",
            vec![EventDraft::new(
                EventKind::McpServerAdded,
                Author::User(user.id),
                json!({
                    "server": theirs,
                    "name": "theirs",
                    "url": url,
                    "scope": "user",
                    "user": user.id,
                    "by": user.id,
                }),
            )],
            json!({}),
        )
        .await;
    for (account, why) in [(&stranger, "a stranger"), (&admin, "the Admin")] {
        let error = refused(
            super::super::mcp_connect(
                &context,
                account,
                Id::new(),
                "theirs".to_owned(),
                theirs,
                Some("token".to_owned()),
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::Forbidden, "{why} attaches nothing");
    }
    let own = super::super::mcp_connect(
        &context,
        &user,
        Id::new(),
        "theirs-own".to_owned(),
        theirs,
        Some("owner-token".to_owned()),
    )
    .await
    .unwrap();
    assert_eq!(own.result["server"], json!(theirs));
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(theirs, Some(user.id))
            .await
            .unwrap()
            .as_deref(),
        Some("owner-token")
    );
    server_task.abort();
}

#[tokio::test]
async fn a_personal_sign_in_to_a_space_server_stays_the_members_own() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let user = account(false);
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    let context = space.context();
    // A member completes a browser sign-in that stores their own credential
    // on the Space's server. The event describes the credential change, not
    // the server, so the stream never broadcasts who attached it.
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: user.id,
        server: Some(server),
        name: None,
        url: url.clone(),
        scope: neha::record::McpScope::User,
        plan: sign_in_plan(),
    };
    let writes = super::super::SignInWrites {
        store: context.store,
        state: context.state,
        secrets: context.secrets,
        locks: context.locks,
        mcp_tools: context.mcp_tools,
    };
    let (finished, events) = super::super::complete_sign_in(writes, &pending, "user-token")
        .await
        .unwrap();
    assert_eq!(finished, server);
    let updated = events
        .iter()
        .find(|event| event.kind == EventKind::McpServerUpdated)
        .expect("a finished sign-in records one update");
    assert_eq!(
        updated.data["scope"],
        json!("user"),
        "a personal credential's change is not the Space's"
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, Some(user.id))
            .await
            .unwrap()
            .as_deref(),
        Some("user-token")
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap(),
        None,
        "a Member's sign-in never writes the Space's credential slot"
    );
    // The projection keeps the Space's server: the event's scope describes
    // the credential change and cannot change the server's own scope.
    {
        let state = space.plane.state.read().unwrap();
        let view = state.mcp(server).unwrap();
        assert_eq!(view.scope, neha::record::McpScope::Space);
        assert_eq!(view.user, None);
    }

    // The Admin completing the Space's credential on the same server
    // records a Space change, which the stream broadcasts.
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: admin.id,
        server: Some(server),
        name: None,
        url,
        scope: neha::record::McpScope::Space,
        plan: sign_in_plan(),
    };
    let writes = super::super::SignInWrites {
        store: context.store,
        state: context.state,
        secrets: context.secrets,
        locks: context.locks,
        mcp_tools: context.mcp_tools,
    };
    let (finished, events) = super::super::complete_sign_in(writes, &pending, "space-token")
        .await
        .unwrap();
    assert_eq!(finished, server);
    let updated = events
        .iter()
        .find(|event| event.kind == EventKind::McpServerUpdated)
        .expect("a finished sign-in records one update");
    assert_eq!(
        updated.data["scope"],
        json!("space"),
        "the Space's credential change is every member's"
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.mcp(server).unwrap();
        assert_eq!(view.scope, neha::record::McpScope::Space);
        assert_eq!(view.user, None);
    }
    server_task.abort();
}

#[tokio::test]
async fn a_failed_connect_keeps_the_working_credential() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let user = account(false);
    let (url, log, server_task) =
        fake_mcp_server_with_delay(Some(std::time::Duration::from_millis(200))).await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    space
        .plane
        .secrets
        .store_mcp_credential(server, Some(user.id), "old-token")
        .await
        .unwrap();
    let context = space.context();
    // The command's id is claimed while the connection waits for the
    // server's handshake, so the append finds a command recorded under that
    // id and fails. The uncommitted credential is never visible in
    // `space_secrets` during the probe.
    let command = Id::new();
    let collision = async {
        while log.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        assert_eq!(
            space
                .plane
                .secrets
                .mcp_credential(server, Some(user.id))
                .await
                .unwrap()
                .as_deref(),
            Some("old-token"),
            "an uncommitted credential must not be exposed during the probe"
        );
        space
            .record(
                command,
                "another command",
                vec![EventDraft::new(
                    EventKind::McpServerAdded,
                    Author::User(admin.id),
                    json!({
                        "server": Id::new(),
                        "name": "collision",
                        "url": "https://example.com/mcp",
                        "scope": "space",
                        "by": admin.id,
                    }),
                )],
                json!({}),
            )
            .await;
    };
    let connect = async {
        super::super::mcp_connect(
            &context,
            &user,
            command,
            "connect".to_owned(),
            server,
            Some("new-token".to_owned()),
        )
        .await
    };
    let (connected, ()) = tokio::join!(connect, collision);
    let error = refused(connected);
    assert_eq!(error.code(), ErrorCode::IdempotencyConflict);
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, Some(user.id))
            .await
            .unwrap()
            .as_deref(),
        Some("old-token"),
        "the failed connection leaves the working token untouched"
    );

    // Replaying `mcp_connect` when the same command id commits during the probe
    // hits `appended.existing == true` and must preserve the stored credential.
    log.lock().unwrap().clear();
    let replay_cmd = Id::new();
    let race = async {
        while log.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        space
            .record(
                replay_cmd,
                "connect-replay",
                vec![EventDraft::new(
                    EventKind::McpServerUpdated,
                    Author::User(user.id),
                    json!({
                        "server": server,
                        "url": null,
                        "credential": true,
                        "by": user.id,
                        "scope": "user",
                    }),
                )],
                json!({
                    "server": server,
                    "credential": "user",
                    "connected": true,
                    "user": user.id,
                }),
            )
            .await;
    };
    let (replayed, ()) = tokio::join!(
        super::super::mcp_connect(
            &context,
            &user,
            replay_cmd,
            "connect-replay".to_owned(),
            server,
            Some("old-token".to_owned()),
        ),
        race,
    );
    let replayed = replayed.unwrap();
    assert!(replayed.events.is_empty());
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, Some(user.id))
            .await
            .unwrap()
            .as_deref(),
        Some("old-token"),
        "replaying mcp_connect must preserve the stored credential"
    );

    // `complete_sign_in` rolls back BOTH Event and secret when append fails.
    let before_seq = space.plane.store.last_seq().await.unwrap();
    space
        .plane
        .store
        .refuse_next_append_before_commit_for_test("mcp-sign-in");
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: user.id,
        server: Some(server),
        name: None,
        url,
        scope: neha::record::McpScope::User,
        plan: sign_in_plan(),
    };
    let writes = super::super::SignInWrites {
        store: context.store,
        state: context.state,
        secrets: context.secrets,
        locks: context.locks,
        mcp_tools: context.mcp_tools,
    };
    assert!(
        super::super::complete_sign_in(writes, &pending, "sign-in-rollback")
            .await
            .is_err()
    );
    assert_eq!(space.plane.store.last_seq().await.unwrap(), before_seq);
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, Some(user.id))
            .await
            .unwrap()
            .as_deref(),
        Some("old-token")
    );
    server_task.abort();
}

#[tokio::test]
async fn a_server_row_names_its_package_owner_and_credential_slots() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let user = account(false);
    let (url, _log, server_task) = fake_mcp_server().await;
    // The record knows the people a row names.
    space
        .record(
            Id::new(),
            "joined",
            vec![
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(admin.id),
                    json!({"display_name": "Ada", "is_admin": true}),
                ),
                EventDraft::new(
                    EventKind::UserJoined,
                    Author::User(user.id),
                    json!({"display_name": "Eve", "is_admin": false}),
                ),
            ],
            json!({}),
        )
        .await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    let context = space.context();
    let view = || {
        space
            .plane
            .state
            .read()
            .unwrap()
            .mcp(server)
            .cloned()
            .expect("the server is connected")
    };

    // No credential: an anonymous handshake still connects the server.
    let row = super::super::mcp_view(&context, view(), user.id)
        .await
        .unwrap();
    assert_eq!(row["credential"], json!("none"));
    assert_eq!(row["connected"], json!(true));
    assert!(row.get("reason").is_none());
    assert_eq!(row["by_name"], json!("Ada"));
    assert_eq!(row["plugin"], json!(null));
    assert_eq!(row["by"], json!(admin.id));

    // The Space's credential is the fallback for every signed-in User.
    space
        .plane
        .secrets
        .store_mcp_credential(server, None, "space-token")
        .await
        .unwrap();
    let row = super::super::mcp_view(&context, view(), user.id)
        .await
        .unwrap();
    assert_eq!(row["credential"], json!("space"));
    assert_eq!(row["connected"], json!(true));

    // A personal credential wins over it and names both slots.
    space
        .plane
        .secrets
        .store_mcp_credential(server, Some(user.id), "user-token")
        .await
        .unwrap();
    let row = super::super::mcp_view(&context, view(), user.id)
        .await
        .unwrap();
    assert_eq!(row["credential"], json!("space-and-user"));
    assert_eq!(row["connected"], json!(true));
    let row = super::super::mcp_view(&context, view(), admin.id)
        .await
        .unwrap();
    assert_eq!(
        row["credential"],
        json!("space"),
        "another account's personal credential is not named"
    );
    assert_eq!(row["connected"], json!(true));

    // A package's server names the package.
    let (plugin, _digest, packaged) = space.install_package_with_server(admin.id, "reports").await;
    let packaged_view = {
        let state = space.plane.state.read().unwrap();
        state.mcp(packaged).cloned().unwrap()
    };
    let row = super::super::mcp_view(&context, packaged_view, admin.id)
        .await
        .unwrap();
    assert_eq!(row["plugin"], json!(plugin));
    server_task.abort();
}

#[tokio::test]
async fn only_the_account_that_started_a_sign_in_reads_it() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let user = account(false);
    let (url, _log, mcp_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    let sign_in = Id::new();
    {
        let mut signins = space.plane.signins.lock().await;
        signins.insert(sign_in, pending_sign_in(user.id, Some(server), &url));
    }
    let context = space.context();

    let pending = super::super::mcp_sign_in_status(&context, &user, sign_in)
        .await
        .unwrap();
    assert_eq!(pending.result["state"], json!("pending"));
    assert_eq!(pending.result["server"], json!(server));
    assert_eq!(pending.result["connected"], json!(false));
    assert_eq!(pending.result["reason"], json!(null));

    // Another account cannot read it, and the answer does not confirm it.
    let error = refused(super::super::mcp_sign_in_status(&context, &admin, sign_in).await);
    assert_eq!(error.code(), ErrorCode::NotFound);

    // A finished sign-in is connected when a call by the account would
    // reach the server with the credential it would send.
    space
        .plane
        .secrets
        .store_mcp_credential(server, Some(user.id), "user-token")
        .await
        .unwrap();
    {
        let mut signins = space.plane.signins.lock().await;
        signins.get_mut(&sign_in).unwrap().status = SignInStatus::Finished { server };
    }
    let finished = super::super::mcp_sign_in_status(&context, &user, sign_in)
        .await
        .unwrap();
    assert_eq!(finished.result["state"], json!("finished"));
    assert_eq!(finished.result["server"], json!(server));
    assert_eq!(finished.result["connected"], json!(true));
    assert_eq!(finished.result["reason"], json!(null));

    // A stored token alone claims nothing: a server that stopped answering
    // is not connected, whatever the Vault holds.
    mcp_task.abort();
    let _ = mcp_task.await;
    let unreachable = super::super::mcp_sign_in_status(&context, &user, sign_in)
        .await
        .unwrap();
    assert_eq!(unreachable.result["state"], json!("finished"));
    assert_eq!(unreachable.result["connected"], json!(false));

    // One that outlived its TTL is failed, not pending.
    {
        let mut signins = space.plane.signins.lock().await;
        let pending = signins.get_mut(&sign_in).unwrap();
        pending.created_at = std::time::Instant::now() - crate::commands::SIGN_IN_TTL;
        pending.status = SignInStatus::Pending;
    }
    let expired = super::super::mcp_sign_in_status(&context, &user, sign_in)
        .await
        .unwrap();
    assert_eq!(expired.result["state"], json!("failed"));
    assert_eq!(
        expired.result["reason"],
        json!("the sign-in expired or is unknown")
    );
    assert_eq!(expired.result["connected"], json!(false));

    // The same account cannot start a sign-in for a server it cannot see
    // through the status command.
    let error = refused(super::super::mcp_sign_in_status(&context, &user, Id::new()).await);
    assert_eq!(error.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn a_command_line_sign_in_finishes_only_for_its_owner_and_state() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let user = account(false);
    let sign_in = Id::new();
    {
        let mut signins = space.plane.signins.lock().await;
        let mut pending = pending_sign_in(user.id, None, "https://example.com/mcp");
        pending.name = Some("docs".to_owned());
        pending.cli = true;
        signins.insert(sign_in, pending);
    }
    let context = space.context();
    // The path the plan's redirect registered; a finish names it so the
    // Space can compare it with what the loopback receiver got.
    let callback_path = Some("/api/mcp/signin/callback".to_owned());

    // Another account cannot finish the flow, and the answer does not
    // confirm that it exists.
    let error = refused(
        super::super::mcp_sign_in_finish(
            &context,
            &admin,
            sign_in,
            "code".to_owned(),
            "state-token".to_owned(),
            callback_path.clone(),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::NotFound);

    // The state must be the one the plan named.
    let error = refused(
        super::super::mcp_sign_in_finish(
            &context,
            &user,
            sign_in,
            "code".to_owned(),
            "another-state".to_owned(),
            callback_path.clone(),
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        !error.to_string().contains("another-state"),
        "the refusal echoes no state: {error}"
    );

    // An issuer the authorization server names must be the plan's; the
    // mismatch spends the flow and the refusal echoes no issuer.
    let error = refused(
        super::super::mcp_sign_in_finish(
            &context,
            &user,
            sign_in,
            "code".to_owned(),
            "state-token".to_owned(),
            callback_path.clone(),
            Some("https://another.example".to_owned()),
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        !error.to_string().contains("another.example"),
        "the refusal echoes no issuer: {error}"
    );

    // A browser sign-in finishes in its callback, not from a command line.
    let browser = Id::new();
    {
        let mut signins = space.plane.signins.lock().await;
        let mut pending = pending_sign_in(user.id, None, "https://example.com/mcp");
        pending.name = Some("docs".to_owned());
        pending.cli = false;
        signins.insert(browser, pending);
    }
    let error = refused(
        super::super::mcp_sign_in_finish(
            &context,
            &user,
            browser,
            "code".to_owned(),
            "state-token".to_owned(),
            callback_path,
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        !space
            .plane
            .store
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events
            .iter()
            .any(|event| event.kind == EventKind::McpServerAdded),
        "a refused finish records nothing"
    );
    assert!(space.plane.signins.lock().await.contains_key(&browser));
}

#[tokio::test]
async fn a_command_line_finish_must_name_the_loopback_path_of_its_redirect() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let user = account(false);
    let (url, _log, mcp_task) = fake_mcp_server().await;
    let (token_base, token_requests, token_task) = fake_token_endpoint().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    space
        .plane
        .secrets
        .store_mcp_credential(server, None, "old-token")
        .await
        .unwrap();
    let sign_in = Id::new();
    let issuer = "https://auth.example.com";
    // The plan's redirect is the loopback origin with the issuer key and
    // `/callback` appended; the receiver gets the path tail.
    let received_path = format!("/{}/callback", crate::oauth::issuer_key(issuer));
    {
        let mut signins = space.plane.signins.lock().await;
        let mut pending = pending_sign_in(user.id, Some(server), &url);
        pending.cli = true;
        pending.plan.token_endpoint = reqwest::Url::parse(&format!("{token_base}/token")).unwrap();
        pending.plan.redirect_uri = format!("http://127.0.0.1:4711{received_path}");
        signins.insert(sign_in, pending);
    }
    let context = space.context();
    let cursor = space.plane.store.last_seq().await.unwrap();

    // A code that arrived on another issuer's path belongs to another
    // flow. It is refused before the token request, and neither the Vault
    // nor the record changes. A finish that names no path is refused the
    // same way.
    let another = format!(
        "/{}/callback",
        crate::oauth::issuer_key("https://another.example")
    );
    for path in [Some(another.as_str()), None] {
        let error = refused(
            super::super::mcp_sign_in_finish(
                &context,
                &user,
                sign_in,
                "fake-code".to_owned(),
                "state-token".to_owned(),
                path.map(str::to_owned),
                None,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument, "{path:?}");
        assert!(
            !error.to_string().contains("another.example"),
            "the refusal names no path: {error}"
        );
        assert_eq!(
            token_requests.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a wrong path exchanges no code"
        );
        assert_eq!(
            space.plane.store.last_seq().await.unwrap(),
            cursor,
            "a wrong path appends no event"
        );
        assert_eq!(
            space
                .plane
                .secrets
                .mcp_credential(server, None)
                .await
                .unwrap()
                .as_deref(),
            Some("old-token"),
            "a wrong path leaves the Vault unchanged"
        );
    }
    // The refusal did not spend the flow: it still reads pending.
    let pending = super::super::mcp_sign_in_status(&context, &user, sign_in)
        .await
        .unwrap();
    assert_eq!(pending.result["state"], json!("pending"));

    // The path the redirect registered finishes it. The receiver's query
    // is not part of the redirect path and is ignored.
    let finished = super::super::mcp_sign_in_finish(
        &context,
        &user,
        sign_in,
        "fake-code".to_owned(),
        "state-token".to_owned(),
        Some(format!("{received_path}?code=fake-code&state=state-token")),
        None,
    )
    .await
    .unwrap();
    assert_eq!(finished.result["state"], json!("finished"));
    assert_eq!(finished.result["server"], json!(server));
    assert_eq!(
        token_requests.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the matching path exchanges the code once"
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap()
            .as_deref(),
        Some("cli-token"),
        "the matching path stores the credential"
    );
    assert_eq!(
        space
            .plane
            .store
            .events_from(Seq::ZERO, 100)
            .await
            .unwrap()
            .events
            .iter()
            .filter(|event| event.kind == EventKind::McpServerUpdated)
            .count(),
        1,
        "the finish records one credential change"
    );

    token_task.abort();
    mcp_task.abort();
}

#[test]
fn a_command_line_redirect_is_a_loopback_http_base() {
    // The path the command line happens to name is stripped: the Space
    // appends the issuer key and `/callback` to the origin.
    for (redirect, base) in [
        (
            "http://127.0.0.1:4711/api/mcp/signin/callback",
            "http://127.0.0.1:4711",
        ),
        ("http://127.0.0.1:4711", "http://127.0.0.1:4711"),
        ("http://[::1]:4711/callback", "http://[::1]:4711"),
    ] {
        assert_eq!(
            super::super::loopback_redirect_base(redirect).as_deref(),
            Some(base),
            "{redirect}"
        );
    }
    for bad in [
        "https://127.0.0.1:4711/api/mcp/signin/callback",
        "http://example.com:4711/api/mcp/signin/callback",
        "http://127.0.0.1/api/mcp/signin/callback",
        "http://127.0.0.1:0/api/mcp/signin/callback",
        "http://127.0.0.1:4711/api/mcp/signin/callback#fragment",
        "http://user@127.0.0.1:4711/api/mcp/signin/callback",
        "not a uri",
    ] {
        assert_eq!(super::super::loopback_redirect_base(bad), None, "{bad}");
    }

    // The finish compares the callback path the loopback receiver got with
    // the redirect's path, whatever query came with it; a missing or other
    // path does not match.
    let redirect = "http://127.0.0.1:4711/an-issuer-key/callback";
    assert!(super::super::callback_path_matches(
        redirect,
        Some("/an-issuer-key/callback")
    ));
    assert!(super::super::callback_path_matches(
        redirect,
        Some("/an-issuer-key/callback?code=one&state=two")
    ));
    for bad in [
        None,
        Some(""),
        Some("/another-issuer-key/callback"),
        Some("an-issuer-key/callback"),
        Some("http://127.0.0.1:4711/an-issuer-key/callback"),
    ] {
        assert!(
            !super::super::callback_path_matches(redirect, bad),
            "{bad:?} does not match"
        );
    }
}

/// The command's durable marker: it names the owner and that the start ran,
/// never the process-local sign-in or bind URL.
fn started_marker(user: Id) -> Value {
    super::super::oauth_sign_in::sign_in_start_marker(user)
}

#[tokio::test]
async fn a_redelivered_sign_in_start_repeats_the_flow_it_holds() {
    let space = TestSpace::open().await;
    let user = account(false);
    let command = Id::new();
    let call = CommandCall::McpSignInStart(McpSignInStart {
        server: None,
        name: Some("docs".to_owned()),
        url: Some("https://example.com/mcp".to_owned()),
        scope: None,
        redirect_uri: None,
    });
    let fingerprint = super::super::fingerprint(&call).unwrap();
    let sign_in = Id::new();
    let bind = format!("http://neha-test.localhost:8080/api/mcp/signin/bind?sign_in={sign_in}");
    space
        .plane
        .store
        .record_command_result(command, fingerprint.clone(), started_marker(user.id))
        .await
        .unwrap();
    // The first delivery still holds the flow in this process's memory.
    let mut pending = pending_sign_in(user.id, None, "https://example.com/mcp");
    pending.command = command;
    pending.bind_url = bind.clone();
    space.plane.signins.lock().await.insert(sign_in, pending);

    let context = space.context();
    let replayed = super::super::mcp_sign_in_start(
        &context,
        &user,
        command,
        fingerprint,
        match call {
            CommandCall::McpSignInStart(arguments) => arguments,
            _ => unreachable!(),
        },
    )
    .await
    .unwrap();

    // The flow's identical answer is repeated, without planning a second one.
    assert_eq!(replayed.result, json!({"sign_in": sign_in, "url": bind}));
    assert!(replayed.events.is_empty(), "a replay appends nothing");
    let signins = space.plane.signins.lock().await;
    assert_eq!(signins.len(), 1, "a replay allocates no second sign-in");
    assert_eq!(
        signins[&sign_in].command, command,
        "the pending flow still belongs to the replayed command"
    );
}

#[tokio::test]
async fn a_sign_in_start_replayed_by_another_process_conflicts() {
    // Another Space shares the command record but not the sign-ins memory, as
    // a second Pod does. A replay there must not return the first process's
    // sign-in: no flow on this process could finish it.
    let space = TestSpace::open().await;
    let user = account(false);
    let command = Id::new();
    let call = CommandCall::McpSignInStart(McpSignInStart {
        server: None,
        name: Some("docs".to_owned()),
        url: Some("https://example.com/mcp".to_owned()),
        scope: None,
        redirect_uri: None,
    });
    let fingerprint = super::super::fingerprint(&call).unwrap();
    space
        .plane
        .store
        .record_command_result(command, fingerprint.clone(), started_marker(user.id))
        .await
        .unwrap();

    let context = space.context();
    let error = refused(
        super::super::mcp_sign_in_start(
            &context,
            &user,
            command,
            fingerprint,
            match call {
                CommandCall::McpSignInStart(arguments) => arguments,
                _ => unreachable!(),
            },
        )
        .await,
    );

    assert_eq!(error.code(), ErrorCode::Conflict);
    assert!(
        error.message().contains("start it again"),
        "the client must learn the flow is recoverable: {}",
        error.message()
    );
    assert!(
        space.plane.signins.lock().await.is_empty(),
        "a refused replay plans no flow"
    );
}
