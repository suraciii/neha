use super::super::*;
use super::test_support::*;
use neha::surface::McpSignInStart;

/// The OAuth envelope one sign-in committed into a credential slot.
async fn stored_oauth(
    space: &TestSpace,
    server: Id,
    user: Option<Id>,
) -> crate::secrets::OAuthCredential {
    space
        .plane
        .secrets
        .stored_mcp_credential(server, user)
        .await
        .unwrap()
        .expect("the slot holds a credential")
        .oauth()
        .expect("a finished sign-in stores the OAuth envelope")
        .clone()
}

/// A plan the OAuth client would have made; a status test never finishes
/// its flow.
fn sign_in_plan() -> crate::oauth::SignInPlan {
    crate::oauth::SignInPlan {
        space_client: None,
        client_source: crate::secrets::OAuthClientSource::Dynamic,
        authorize_url: reqwest::Url::parse("https://auth.example.com/authorize").unwrap(),
        state: "state-token".to_owned(),
        code_verifier: "verifier".to_owned(),
        token_endpoint: reqwest::Url::parse("https://auth.example.com/token").unwrap(),
        client_id: "client".to_owned(),
        client_secret: None,
        auth_method: neha::record::OAuthTokenAuthMethod::None,
        scope: None,
        send_resource: true,
        redirect_uri: "http://neha-test.localhost:8080/api/mcp/signin/callback".to_owned(),
        resource: "https://example.com/mcp".to_owned(),
        issuer: "https://auth.example.com".to_owned(),
        iss_required: false,
    }
}

/// The token answer a finished sign-in commits.
fn token_response(access_token: &str) -> crate::oauth::OAuthTokenResponse {
    crate::oauth::OAuthTokenResponse {
        access_token: access_token.to_owned(),
        refresh_token: None,
        expires_in: None,
        scope: None,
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
        bind_ticket: None,
        app_return: false,
        origin: "http://neha-test.localhost:8080".to_owned(),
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
    let context = context.mcp_env();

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
        .reader()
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
        app_return: false,
    };
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    let (finished, events) =
        super::super::complete_sign_in(writes, &pending, &token_response("user-token"))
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
    let stored = stored_oauth(&space, server, Some(user.id)).await;
    assert_eq!(stored.access_token, "user-token");
    assert!(!stored.refresh_failed);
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

    // The Admin completing a sign-in on the same server writes only their own
    // personal slot too: the retired Space-shared slot stays empty.
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: admin.id,
        server: Some(server),
        name: None,
        url,
        scope: neha::record::McpScope::Space,
        plan: sign_in_plan(),
        app_return: false,
    };
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    let (finished, events) =
        super::super::complete_sign_in(writes, &pending, &token_response("space-token"))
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
        "every credential change is personal"
    );
    let stored = stored_oauth(&space, server, Some(admin.id)).await;
    assert_eq!(stored.access_token, "space-token");
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, None)
            .await
            .unwrap(),
        None,
        "an Admin's sign-in never writes the retired Space credential slot"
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
async fn an_admins_space_server_oauth_login_stays_personal_and_other_members_cannot_borrow_it() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let member = account(false);
    let (url, server_task) = super::mcp::bearer_required_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    let context = space.context();
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: admin.id,
        server: Some(server),
        name: None,
        url,
        scope: neha::record::McpScope::Space,
        plan: sign_in_plan(),
        app_return: false,
    };
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    super::super::complete_sign_in(writes, &pending, &token_response("admin-token"))
        .await
        .unwrap();
    assert_eq!(
        stored_oauth(&space, server, Some(admin.id))
            .await
            .access_token,
        "admin-token"
    );
    assert!(
        !space
            .plane
            .secrets
            .has_mcp_credential(server, None)
            .await
            .unwrap(),
        "the Admin's OAuth login never writes the retired Space slot"
    );
    let context = context.mcp_env();
    let listed = super::super::mcp_list(&context, &member).await.unwrap();
    let row = listed
        .result
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["server"] == json!(server))
        .expect("the Member sees the Space server");
    assert_eq!(row["connected"], json!(false), "{row}");
    assert_eq!(row["credential"], json!("none"), "{row}");
    assert_eq!(row["reason"], json!("auth_required"), "{row}");
    let borrowed = super::super::selected_mcp_credential(
        &space.plane.secrets,
        &space.plane.oauth,
        &space.plane.config.mcp.oauth_clients,
        space.plane.config.policy.security.clone(),
        server,
        member.id,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        borrowed.token(),
        None,
        "a Run by another member cannot borrow the Admin's OAuth credential"
    );
    let admin_list = super::super::mcp_list(&context, &admin).await.unwrap();
    let admin_row = admin_list
        .result
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["server"] == json!(server))
        .unwrap();
    assert_eq!(admin_row["connected"], json!(true), "{admin_row}");
    assert_eq!(admin_row["credential"], json!("user"), "{admin_row}");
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
    let mcp = context.mcp_env();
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
            .record_as(
                user.id,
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
            &mcp,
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
            &mcp,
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
        .record
        .refuse_next_append_before_commit_for_test("mcp-sign-in");
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: user.id,
        server: Some(server),
        name: None,
        url,
        scope: neha::record::McpScope::User,
        plan: sign_in_plan(),
        app_return: false,
    };
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    assert!(
        super::super::complete_sign_in(writes, &pending, &token_response("sign-in-rollback"))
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
async fn a_server_row_names_its_package_owner_personal_slot_and_legacy_flag() {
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
    let context = context.mcp_env();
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

    // A retired Space-shared credential is never reported as the reader's
    // credential, and only an Admin sees its legacy flag.
    space
        .plane
        .secrets
        .store_mcp_credential(server, None, "space-token")
        .await
        .unwrap();
    let row = super::super::mcp_view(&context, view(), user.id)
        .await
        .unwrap();
    assert_eq!(row["credential"], json!("none"));
    assert_eq!(row["connected"], json!(true));
    assert!(row.get("legacy_space_credential").is_none());
    let row = super::super::mcp_view(&context, view(), admin.id)
        .await
        .unwrap();
    assert_eq!(row["credential"], json!("none"));
    assert_eq!(row["legacy_space_credential"], json!(true));

    // A personal credential is named for its owner alone, while the Admin's
    // legacy flag still reports the retired slot.
    space
        .plane
        .secrets
        .store_mcp_credential(server, Some(user.id), "user-token")
        .await
        .unwrap();
    let row = super::super::mcp_view(&context, view(), user.id)
        .await
        .unwrap();
    assert_eq!(row["credential"], json!("user"));
    assert_eq!(row["connected"], json!(true));
    assert!(row.get("legacy_space_credential").is_none());
    let row = super::super::mcp_view(&context, view(), admin.id)
        .await
        .unwrap();
    assert_eq!(
        row["credential"],
        json!("none"),
        "another account's personal credential is not named"
    );
    assert_eq!(row["connected"], json!(true));
    assert_eq!(row["legacy_space_credential"], json!(true));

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
    let context = context.mcp_env();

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
    let context = context.mcp_env();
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
            .reader()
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
        .store_mcp_credential(server, Some(user.id), "old-token")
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
    let context = context.mcp_env();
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
                .mcp_credential(server, Some(user.id))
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
    let stored = stored_oauth(&space, server, Some(user.id)).await;
    assert_eq!(
        stored.access_token, "cli-token",
        "the matching path stores the credential"
    );
    assert_eq!(
        space
            .plane
            .store
            .reader()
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
fn started_marker() -> Value {
    super::super::oauth_sign_in::sign_in_start_marker()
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
        .record_command_result(command, fingerprint.clone(), user.id, started_marker())
        .await
        .unwrap();
    // The first delivery still holds the flow in this process's memory.
    let mut pending = pending_sign_in(user.id, None, "https://example.com/mcp");
    pending.command = command;
    pending.bind_url = bind.clone();
    space.plane.signins.lock().await.insert(sign_in, pending);

    let context = space.context();
    let context = context.mcp_env();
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
        .record_command_result(command, fingerprint.clone(), user.id, started_marker())
        .await
        .unwrap();

    let context = space.context();
    let context = context.mcp_env();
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

#[tokio::test]
async fn a_deployment_that_forbids_custom_mcp_urls_refuses_a_new_server_sign_in() {
    let mut space = TestSpace::open().await;
    space.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: false,
        ..PluginsConfig::default()
    });
    let (url, log, server_task) = fake_mcp_server().await;
    let admin = account(true);
    let context = space.context();
    let context = context.mcp_env();

    let error = refused(
        super::super::mcp_sign_in_start(
            &context,
            &admin,
            Id::new(),
            "forbidden-new-url-signin".to_owned(),
            McpSignInStart {
                server: None,
                name: Some("docs".to_owned()),
                url: Some(url),
                scope: None,
                redirect_uri: None,
            },
        )
        .await,
    );

    assert_eq!(error.code(), ErrorCode::Forbidden, "{error}");
    assert!(error.to_string().contains("custom MCP URL"), "{error}");
    assert!(
        log.lock().unwrap().is_empty(),
        "a refused sign-in start discovers nothing"
    );
    assert!(space.plane.signins.lock().await.is_empty());
    assert!(space.plane.state.read().unwrap().mcps.is_empty());
    server_task.abort();
}

#[tokio::test]
async fn a_forbidden_new_server_sign_in_keeps_existing_servers_and_allowed_urls() {
    let (url, _log, server_task) = fake_mcp_server().await;
    let admin = account(true);

    // Existing server: its sign-in stays available when custom URLs are off.
    let mut closed = TestSpace::open().await;
    closed.set_plugins_config(PluginsConfig {
        allow_custom_mcp_urls: false,
        ..PluginsConfig::default()
    });
    let server = closed.connect_server(admin.id, "docs", &url).await;
    let context = closed.context();
    // An invalid redirect is refused only after the branch resolved its
    // target, so reaching that error shows the existing server was admitted.
    let error = refused(
        super::super::mcp_sign_in_start(
            &context.mcp_env(),
            &admin,
            Id::new(),
            "existing-server-signin".to_owned(),
            McpSignInStart {
                server: Some(server),
                name: None,
                url: None,
                scope: None,
                redirect_uri: Some("http://example.com/callback".to_owned()),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(error.to_string().contains("redirect"), "{error}");

    // A new URL is admitted when the Deployment allows custom URLs: it reaches
    // the same redirect check instead of the policy refusal.
    let open = TestSpace::open().await;
    let context = open.context();
    let error = refused(
        super::super::mcp_sign_in_start(
            &context.mcp_env(),
            &admin,
            Id::new(),
            "allowed-new-url-signin".to_owned(),
            McpSignInStart {
                server: None,
                name: Some("docs".to_owned()),
                url: Some(url),
                scope: None,
                redirect_uri: Some("http://example.com/callback".to_owned()),
            },
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(error.to_string().contains("redirect"), "{error}");
    server_task.abort();
}

/// One Deployment Operator client for a server address.
fn deployment_client(url: &str) -> crate::config::OAuthClientConfig {
    crate::config::OAuthClientConfig {
        url: url.to_owned(),
        client_id: "deploy-client".to_owned(),
        client_secret: Some("deploy-secret".to_owned()),
        auth_method: neha::record::OAuthTokenAuthMethod::ClientSecretPost,
        scopes: Some("mail".to_owned()),
        send_resource: false,
    }
}

/// One Space-configured client as the projection holds it.
fn space_client_view(
    client_id: &str,
    has_secret: bool,
    auth_method: neha::record::OAuthTokenAuthMethod,
    send_resource: bool,
) -> neha_record::state::McpOAuthClientView {
    neha_record::state::McpOAuthClientView {
        client_id: client_id.to_owned(),
        has_secret,
        auth_method,
        send_resource,
        scopes: Some("mail.readonly".to_owned()),
        source: neha_record::state::McpOAuthClientSource::Space,
        generation: None,
    }
}

#[tokio::test]
async fn a_space_client_wins_over_a_deployment_client() {
    let mut space = TestSpace::open().await;
    let admin = account(true);
    let (url, _log, server_task) = fake_mcp_server().await;
    space.update_config(|config| config.mcp.oauth_clients = vec![deployment_client(&url)]);
    let server = space.connect_server(admin.id, "docs", &url).await;
    space
        .plane
        .secrets
        .store_mcp_oauth_client_secret(
            server,
            None,
            "space-client",
            neha::record::OAuthTokenAuthMethod::ClientSecretBasic,
            "space-secret",
        )
        .await
        .unwrap();
    let context = space.context();
    let context = context.mcp_env();
    let view = space_client_view(
        "space-client",
        true,
        neha::record::OAuthTokenAuthMethod::ClientSecretBasic,
        true,
    );

    let choice =
        super::super::oauth_sign_in::sign_in_client(&context, Some(server), &url, Some(&view))
            .await
            .unwrap();

    assert_eq!(choice.client_id.as_deref(), Some("space-client"));
    assert_eq!(
        choice.client_source,
        crate::secrets::OAuthClientSource::Space
    );
    assert_eq!(
        choice.client_secret.as_deref(),
        Some("space-secret"),
        "the Space client's secret comes from its Vault slot"
    );
    assert_eq!(
        choice.auth_method,
        neha::record::OAuthTokenAuthMethod::ClientSecretBasic
    );
    assert_eq!(choice.scopes.as_deref(), Some("mail.readonly"));
    assert!(
        choice.send_resource,
        "a Space client follows the MCP standard"
    );
    server_task.abort();
}

#[tokio::test]
async fn a_space_clients_resource_switch_reaches_the_sign_in_choice() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    space
        .plane
        .secrets
        .store_mcp_oauth_client_secret(
            server,
            None,
            "space-client",
            neha::record::OAuthTokenAuthMethod::ClientSecretPost,
            "space-secret",
        )
        .await
        .unwrap();
    let context = space.context();
    let context = context.mcp_env();
    let view = space_client_view(
        "space-client",
        true,
        neha::record::OAuthTokenAuthMethod::ClientSecretPost,
        false,
    );

    let choice =
        super::super::oauth_sign_in::sign_in_client(&context, Some(server), &url, Some(&view))
            .await
            .unwrap();

    assert_eq!(choice.client_id.as_deref(), Some("space-client"));
    assert_eq!(choice.client_secret.as_deref(), Some("space-secret"));
    assert_eq!(
        choice.auth_method,
        neha::record::OAuthTokenAuthMethod::ClientSecretPost
    );
    assert!(
        !choice.send_resource,
        "a Space client that turned the switch off keeps it off"
    );
    server_task.abort();
}

#[tokio::test]
async fn a_space_client_whose_secret_is_missing_is_refused() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    let context = space.context();
    let context = context.mcp_env();
    let view = space_client_view(
        "space-client",
        true,
        neha::record::OAuthTokenAuthMethod::ClientSecretBasic,
        true,
    );

    let error = refused(
        super::super::oauth_sign_in::sign_in_client(&context, Some(server), &url, Some(&view))
            .await,
    );

    assert_eq!(error.code(), ErrorCode::InvalidArgument);
    assert!(
        error.message().contains("not stored"),
        "the refusal names the missing secret: {}",
        error.message()
    );
    server_task.abort();
}

#[tokio::test]
async fn a_deployment_client_matches_the_canonical_address() {
    let mut space = TestSpace::open().await;
    space.update_config(|config| {
        config.mcp.oauth_clients = vec![deployment_client("https://gmail.example/mcp")];
    });
    let context = space.context();
    let context = context.mcp_env();

    for url in [
        "https://gmail.example/mcp",
        "https://GMAIL.Example:443/mcp/",
        "https://gmail.example/mcp///",
    ] {
        let choice = super::super::oauth_sign_in::sign_in_client(&context, None, url, None)
            .await
            .unwrap();
        assert_eq!(choice.client_id.as_deref(), Some("deploy-client"), "{url}");
        assert_eq!(
            choice.client_source,
            crate::secrets::OAuthClientSource::Deployment
        );
        assert_eq!(choice.client_secret.as_deref(), Some("deploy-secret"));
        assert_eq!(
            choice.auth_method,
            neha::record::OAuthTokenAuthMethod::ClientSecretPost
        );
        assert_eq!(choice.scopes.as_deref(), Some("mail"));
        assert!(!choice.send_resource);
    }

    // A new server's address must match exactly: another path is another
    // server, and it falls back to dynamic registration.
    let choice = super::super::oauth_sign_in::sign_in_client(
        &context,
        None,
        "https://gmail.example/mcp/v1",
        None,
    )
    .await
    .unwrap();
    assert!(choice.client_id.is_none());
    assert_eq!(choice.auth_method, neha::record::OAuthTokenAuthMethod::None);
    assert!(choice.send_resource);
}

#[tokio::test]
async fn a_deployment_snapshot_supplies_and_updates_the_oauth_client() {
    let mut space = TestSpace::open().await;
    let seam = std::sync::Arc::new(TestDeploymentPlugins::new(
        crate::seam::DeploymentPluginSnapshot {
            plugins: PluginsConfig::default(),
            oauth_clients: vec![deployment_client("https://gmail.example/mcp")],
            allowed_mcp_domains: Vec::new(),
        },
    ));
    space.set_deployment_plugins(seam.clone());
    let context = space.context();

    let choice = super::super::oauth_sign_in::sign_in_client(
        &context.mcp_env(),
        None,
        "https://GMAIL.Example:443/mcp/",
        None,
    )
    .await
    .unwrap();
    assert_eq!(choice.client_id.as_deref(), Some("deploy-client"));
    assert_eq!(
        choice.client_source,
        crate::secrets::OAuthClientSource::Deployment
    );

    // A change in the Deployment applies to the next command without
    // reopening the Space.
    seam.set(crate::seam::DeploymentPluginSnapshot {
        plugins: PluginsConfig::default(),
        oauth_clients: Vec::new(),
        allowed_mcp_domains: Vec::new(),
    });
    let context = space.context();
    let choice = super::super::oauth_sign_in::sign_in_client(
        &context.mcp_env(),
        None,
        "https://gmail.example/mcp",
        None,
    )
    .await
    .unwrap();
    assert!(choice.client_id.is_none());
}

#[tokio::test]
async fn a_new_server_without_a_configured_client_registers_dynamically() {
    let space = TestSpace::open().await;
    let context = space.context();
    let context = context.mcp_env();

    let choice = super::super::oauth_sign_in::sign_in_client(
        &context,
        None,
        "https://mail.example/mcp",
        None,
    )
    .await
    .unwrap();

    assert!(choice.client_id.is_none());
    assert!(choice.client_secret.is_none());
    assert_eq!(choice.auth_method, neha::record::OAuthTokenAuthMethod::None);
    assert!(choice.scopes.is_none());
    assert!(choice.send_resource);
}

#[tokio::test]
async fn a_new_server_sign_in_rechecks_custom_mcp_urls_at_completion() {
    let mut space = TestSpace::open().await;
    let seam = std::sync::Arc::new(TestDeploymentPlugins::new(
        crate::seam::DeploymentPluginSnapshot {
            plugins: PluginsConfig::default(),
            oauth_clients: Vec::new(),
            allowed_mcp_domains: Vec::new(),
        },
    ));
    space.set_deployment_plugins(seam.clone());
    let admin = account(true);
    let context = space.context();
    let cursor = space.plane.store.last_seq().await.unwrap();
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: admin.id,
        server: None,
        name: Some("docs".to_owned()),
        url: "https://docs.example/mcp".to_owned(),
        scope: neha::record::McpScope::Space,
        plan: sign_in_plan(),
        app_return: false,
    };

    // The sign-in started while custom URLs were allowed; disabling them
    // before completion refuses to record the new server and stores no token.
    seam.set(crate::seam::DeploymentPluginSnapshot {
        plugins: PluginsConfig {
            allow_custom_mcp_urls: false,
            ..PluginsConfig::default()
        },
        oauth_clients: Vec::new(),
        allowed_mcp_domains: Vec::new(),
    });
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    let error = super::super::complete_sign_in(writes, &pending, &token_response("new-token"))
        .await
        .expect_err("a new server is refused when custom URLs are off at completion");
    assert!(error.contains("custom MCP URL"), "{error}");
    assert!(
        space.plane.state.read().unwrap().mcps.is_empty(),
        "the refused sign-in adds no server"
    );
    assert_eq!(
        space.plane.store.last_seq().await.unwrap(),
        cursor,
        "the refused sign-in appends no event"
    );

    // Allowing custom URLs lets the same completion record the server.
    seam.set(crate::seam::DeploymentPluginSnapshot {
        plugins: PluginsConfig::default(),
        oauth_clients: Vec::new(),
        allowed_mcp_domains: Vec::new(),
    });
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    let (server, _events) =
        super::super::complete_sign_in(writes, &pending, &token_response("new-token"))
            .await
            .unwrap();
    assert!(space.plane.state.read().unwrap().mcp(server).is_some());

    // An existing server's credential can still be completed while custom
    // URLs are off: the policy governs adding a new endpoint, not signing in
    // to one the Space already holds.
    seam.set(crate::seam::DeploymentPluginSnapshot {
        plugins: PluginsConfig {
            allow_custom_mcp_urls: false,
            ..PluginsConfig::default()
        },
        oauth_clients: Vec::new(),
        allowed_mcp_domains: Vec::new(),
    });
    let pending_existing = super::super::PendingExchange {
        server: Some(server),
        ..pending
    };
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    let (finished, _events) = super::super::complete_sign_in(
        writes,
        &pending_existing,
        &token_response("existing-token"),
    )
    .await
    .unwrap();
    assert_eq!(finished, server);
    assert_eq!(
        stored_oauth(&space, server, Some(admin.id))
            .await
            .access_token,
        "existing-token"
    );
}

/// Runs a fake token endpoint that answers one rotation-shaped token.
async fn fake_rotation_token_endpoint() -> (String, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::Body;
    use axum::http::header::CONTENT_TYPE;
    use axum::response::Response;
    use axum::routing::post;

    let app = Router::new().route(
        "/token",
        post(|| async {
            Response::builder()
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "access_token": "rotated-access",
                        "refresh_token": "rotated-refresh",
                        "expires_in": 3600,
                        "scope": "granted-scope",
                        "token_type": "Bearer",
                    })
                    .to_string(),
                ))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{address}"), task)
}

#[tokio::test]
async fn a_finished_sign_in_stores_the_versioned_oauth_envelope() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (url, _log, mcp_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    let (token_base, token_task) = fake_rotation_token_endpoint().await;
    let now = neha_net::auth_state::unix_micros_now() / 1_000_000;
    let mut plan = sign_in_plan();
    plan.token_endpoint = reqwest::Url::parse(&format!("{token_base}/token")).unwrap();
    plan.client_id = "client-1".to_owned();
    plan.client_secret = Some("client-secret".to_owned());
    plan.auth_method = neha::record::OAuthTokenAuthMethod::ClientSecretPost;
    plan.scope = Some("plan-scope".to_owned());
    plan.send_resource = false;
    let sign_in = Id::new();
    {
        let mut signins = space.plane.signins.lock().await;
        let mut pending = pending_sign_in(admin.id, Some(server), &url);
        pending.cli = true;
        pending.plan = plan.clone();
        signins.insert(sign_in, pending);
    }
    let context = space.context();
    let context = context.mcp_env();

    let finished = super::super::mcp_sign_in_finish(
        &context,
        &admin,
        sign_in,
        "the-code".to_owned(),
        "state-token".to_owned(),
        Some("/api/mcp/signin/callback".to_owned()),
        None,
    )
    .await
    .unwrap();
    assert_eq!(finished.result["state"], json!("finished"));

    // The OAuth row holds the envelope, and the old static row holds nothing:
    // a reader of the previous release finds no token to forward.
    assert!(
        space
            .plane
            .secrets
            .stored_mcp_credential(server, Some(admin.id))
            .await
            .unwrap()
            .is_some_and(|stored| stored.oauth().is_some()),
        "the sign-in stored the OAuth envelope"
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_credential(server, Some(admin.id))
            .await
            .unwrap(),
        None,
        "the old bearer row stays empty"
    );

    let stored = stored_oauth(&space, server, Some(admin.id)).await;
    assert_eq!(stored.v, 1);
    assert_eq!(stored.access_token, "rotated-access");
    assert_eq!(stored.refresh_token.as_deref(), Some("rotated-refresh"));
    assert_eq!(stored.token_endpoint, format!("{token_base}/token"));
    assert_eq!(stored.client_id, "client-1");
    assert_eq!(stored.resource, plan.resource);
    assert_eq!(
        stored.scope.as_deref(),
        Some("granted-scope"),
        "the granted scope wins over the planned one"
    );
    assert_eq!(
        stored.auth_method,
        neha::record::OAuthTokenAuthMethod::ClientSecretPost
    );
    assert!(!stored.send_resource, "the plan's switch is kept");
    assert!(!stored.refresh_failed);
    let expires_at = stored.expires_at.expect("the lifetime was recorded");
    assert!(
        (expires_at - (now + 3600)).abs() <= 5,
        "{expires_at} is not about one hour after {now}"
    );

    token_task.abort();
    mcp_task.abort();
}

#[tokio::test]
async fn a_client_change_refuses_a_pending_sign_in() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;

    // The browser flow was planned for client A; the Admin replaces it with B
    // before the callback arrives.
    space
        .record(
            Id::new(),
            "client-b",
            vec![EventDraft::new(
                EventKind::McpOAuthClientSet,
                Author::User(admin.id),
                json!({
                    "server": server,
                    "client_id": "client-b",
                    "has_secret": false,
                    "auth_method": "none",
                    "by": admin.id,
                    "scope": "space",
                }),
            )],
            json!({}),
        )
        .await;
    let mut plan = sign_in_plan();
    plan.space_client = Some(crate::oauth::SignInSpaceClient {
        source: crate::secrets::OAuthClientSource::Space,
        client_id: "client-a".to_owned(),
        auth_method: neha::record::OAuthTokenAuthMethod::None,
        scopes: Some("mail.readonly".to_owned()),
        has_secret: false,
        generation: None,
    });
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: admin.id,
        server: Some(server),
        name: None,
        url,
        scope: neha::record::McpScope::Space,
        plan,
        app_return: false,
    };
    let context = space.context();
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    let error = super::super::complete_sign_in(writes, &pending, &token_response("old-client"))
        .await
        .unwrap_err();
    assert!(error.contains("changed while signing in"), "{error}");
    assert!(
        space
            .plane
            .secrets
            .stored_mcp_credential(server, Some(admin.id))
            .await
            .unwrap()
            .is_none(),
        "the old client's callback writes no credential"
    );
    server_task.abort();
}

#[tokio::test]
async fn a_cleared_and_rebuilt_client_refuses_the_old_callback() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    let old_generation = Id::new();
    let new_generation = Id::new();
    let set = |generation: Id| {
        EventDraft::new(
            EventKind::McpOAuthClientSet,
            Author::User(admin.id),
            json!({
                "server": server,
                "client_id": "client-a",
                "has_secret": false,
                "auth_method": "none",
                "scopes": "mail.readonly",
                "generation": generation,
                "by": admin.id,
                "scope": "space",
            }),
        )
    };
    space
        .record(
            Id::new(),
            "client-a-old",
            vec![set(old_generation)],
            json!({}),
        )
        .await;
    space
        .record(
            Id::new(),
            "client-a-clear",
            vec![EventDraft::new(
                EventKind::McpOAuthClientCleared,
                Author::User(admin.id),
                json!({"server": server, "by": admin.id, "scope": "space"}),
            )],
            json!({}),
        )
        .await;
    space
        .record(
            Id::new(),
            "client-a-new",
            vec![set(new_generation)],
            json!({}),
        )
        .await;

    let mut plan = sign_in_plan();
    plan.space_client = Some(crate::oauth::SignInSpaceClient {
        source: crate::secrets::OAuthClientSource::Space,
        client_id: "client-a".to_owned(),
        auth_method: neha::record::OAuthTokenAuthMethod::None,
        scopes: Some("mail.readonly".to_owned()),
        has_secret: false,
        generation: Some(old_generation),
    });
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: admin.id,
        server: Some(server),
        name: None,
        url,
        scope: neha::record::McpScope::Space,
        plan,
        app_return: false,
    };
    let context = space.context();
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    let error = super::super::complete_sign_in(writes, &pending, &token_response("old-callback"))
        .await
        .unwrap_err();
    assert!(error.contains("changed while signing in"), "{error}");
    assert!(
        space
            .plane
            .secrets
            .stored_mcp_credential(server, Some(admin.id))
            .await
            .unwrap()
            .is_none(),
        "the old callback writes no credential"
    );
    server_task.abort();
}

#[tokio::test]
async fn a_finished_sign_in_records_the_planned_client_source() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    let mut plan = sign_in_plan();
    plan.client_source = crate::secrets::OAuthClientSource::Space;
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: admin.id,
        server: Some(server),
        name: None,
        url,
        scope: neha::record::McpScope::Space,
        plan,
        app_return: false,
    };
    let context = space.context();
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    super::super::complete_sign_in(writes, &pending, &token_response("space-token"))
        .await
        .unwrap();

    let stored = space
        .plane
        .secrets
        .stored_mcp_credential(server, Some(admin.id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.oauth().unwrap().client_source,
        crate::secrets::OAuthClientSource::Space,
        "the envelope keeps the client the plan signed in with"
    );
    server_task.abort();
}

#[tokio::test]
async fn a_signed_in_confidential_client_refreshes_with_its_own_secret() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderMap, header::AUTHORIZATION};
    use axum::response::Response;
    use axum::routing::post;

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    let app = Router::new().route(
        "/token",
        post(move |headers: HeaderMap| {
            let log = log.clone();
            async move {
                log.lock().unwrap().push(
                    headers
                        .get(AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned(),
                );
                Response::builder()
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "access_token": "refreshed",
                            "refresh_token": "refresh-2",
                            "expires_in": 3600,
                            "token_type": "Bearer",
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let space = TestSpace::open().await;
    let admin = account(true);
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    space
        .plane
        .secrets
        .store_mcp_oauth_client_secret(
            server,
            None,
            "space-client",
            neha::record::OAuthTokenAuthMethod::ClientSecretBasic,
            "space-secret",
        )
        .await
        .unwrap();
    let mut plan = sign_in_plan();
    plan.token_endpoint = reqwest::Url::parse(&format!("{base}/token")).unwrap();
    plan.client_id = "space-client".to_owned();
    plan.client_secret = Some("space-secret".to_owned());
    plan.auth_method = neha::record::OAuthTokenAuthMethod::ClientSecretBasic;
    plan.client_source = crate::secrets::OAuthClientSource::Space;
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: admin.id,
        server: Some(server),
        name: None,
        url,
        scope: neha::record::McpScope::Space,
        plan,
        app_return: false,
    };
    let context = space.context();
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    super::super::complete_sign_in(
        writes,
        &pending,
        &crate::oauth::OAuthTokenResponse {
            access_token: "first".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            expires_in: Some(3600),
            scope: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .secrets
            .stored_mcp_credential(server, Some(admin.id))
            .await
            .unwrap()
            .unwrap()
            .oauth()
            .unwrap()
            .client_source,
        crate::secrets::OAuthClientSource::Space
    );

    let resolved = super::super::selected_mcp_credential(
        &space.plane.secrets,
        &space.plane.oauth,
        &space.plane.config.mcp.oauth_clients,
        space.plane.config.policy.security.clone(),
        server,
        admin.id,
        None,
    )
    .await
    .unwrap();
    let refreshed = crate::mcp::refresh_after_rejection(
        &space.plane.secrets,
        &space.plane.oauth,
        server,
        admin.id,
        None,
        space.plane.config.policy.security.clone(),
        &space.plane.config.mcp.oauth_clients,
        &resolved,
    )
    .await
    .unwrap();

    assert_eq!(refreshed.token(), Some("refreshed"));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    use base64::Engine as _;
    let expected = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("space-client:space-secret")
    );
    assert_eq!(
        seen[0], expected,
        "the real sign-in envelope refreshes with the Space client's secret"
    );
    task.abort();
    server_task.abort();
}

/// Records one member in the test Space.
async fn join_member(space: &TestSpace, member: &crate::identity::Account) {
    space
        .record(
            Id::new(),
            "join-member",
            vec![EventDraft::new(
                EventKind::UserJoined,
                Author::User(member.id),
                json!({
                    "display_name": member.display_name,
                    "is_admin": member.is_admin,
                }),
            )],
            json!({}),
        )
        .await;
}

/// Configures one OAuth client slot through the real command handler.
#[allow(clippy::too_many_arguments)]
async fn configure_oauth_client(
    space: &TestSpace,
    account: &crate::identity::Account,
    server: Id,
    scope: neha::record::McpScope,
    client_id: &str,
    client_secret: Option<&str>,
    auth_method: neha::record::OAuthTokenAuthMethod,
) {
    let context = space.context();
    super::super::oauth_client::mcp_oauth_client_set(
        CommandEnvelope {
            context: &context.mcp_env(),
            account,
            command_id: Id::new(),
            fingerprint: format!("oauth-set:{client_id}"),
        },
        server,
        Some(scope),
        client_id.to_owned(),
        client_secret.map(|secret| neha::surface::VaultSecret::from(secret.to_owned())),
        Some("mail.read".to_owned()),
        Some(auth_method),
        Some(true),
    )
    .await
    .unwrap();
}

/// Clears one OAuth client slot through the real command handler.
async fn clear_oauth_client(
    space: &TestSpace,
    account: &crate::identity::Account,
    server: Id,
    scope: neha::record::McpScope,
) {
    let context = space.context();
    super::super::oauth_client::mcp_oauth_client_clear(
        CommandEnvelope {
            context: &context.mcp_env(),
            account,
            command_id: Id::new(),
            fingerprint: format!("oauth-clear:{scope:?}"),
        },
        server,
        Some(scope),
    )
    .await
    .unwrap();
}

/// A personal sign-in plan matching one member's configured client.
fn personal_sign_in_plan(
    view: &neha_record::state::McpOAuthClientView,
    token_endpoint: &str,
    resource: &str,
) -> crate::oauth::SignInPlan {
    let mut plan = sign_in_plan();
    plan.space_client = Some(crate::oauth::SignInSpaceClient {
        source: crate::secrets::OAuthClientSource::User,
        client_id: view.client_id.clone(),
        auth_method: view.auth_method,
        scopes: view.scopes.clone(),
        has_secret: view.has_secret,
        generation: view.generation,
    });
    plan.client_source = crate::secrets::OAuthClientSource::User;
    plan.token_endpoint = reqwest::Url::parse(token_endpoint).unwrap();
    plan.client_id = view.client_id.clone();
    plan.client_secret = None;
    plan.auth_method = view.auth_method;
    plan.scope = view.scopes.clone();
    plan.send_resource = view.send_resource;
    plan.resource = resource.to_owned();
    plan
}

/// Starts a loopback token endpoint that records each request and rotates
/// refresh tokens.
type TokenRequests = std::sync::Arc<
    std::sync::Mutex<Vec<(Option<String>, std::collections::HashMap<String, String>)>>,
>;

async fn rotating_token_endpoint() -> (String, TokenRequests, tokio::task::JoinHandle<()>) {
    use axum::Router;
    use axum::body::Body;
    use axum::extract::Form;
    use axum::http::{HeaderMap, header::AUTHORIZATION};
    use axum::response::Response;
    use axum::routing::post;

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().route(
        "/token",
        post(
            move |headers: HeaderMap,
                  Form(form): Form<std::collections::HashMap<String, String>>| {
                let log = log.clone();
                async move {
                    let authorization = headers
                        .get(AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    log.lock().unwrap().push((authorization, form));
                    Response::builder()
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({
                                "access_token": "refreshed",
                                "refresh_token": "refresh-2",
                                "expires_in": 3600,
                                "token_type": "Bearer",
                            })
                            .to_string(),
                        ))
                        .unwrap()
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("{base}/token"), seen, task)
}

#[tokio::test]
async fn a_member_confidential_override_signs_in_refreshes_and_clears_back_to_the_space_app() {
    use base64::Engine as _;

    let (token_endpoint, seen, token_task) = rotating_token_endpoint().await;
    let space = TestSpace::open().await;
    let admin = account(true);
    let alice = account(false);
    join_member(&space, &alice).await;
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    configure_oauth_client(
        &space,
        &admin,
        server,
        neha::record::McpScope::Space,
        "space-client",
        Some("space-secret"),
        neha::record::OAuthTokenAuthMethod::ClientSecretBasic,
    )
    .await;
    configure_oauth_client(
        &space,
        &alice,
        server,
        neha::record::McpScope::User,
        "alice-client",
        Some("alice-secret"),
        neha::record::OAuthTokenAuthMethod::ClientSecretBasic,
    )
    .await;
    let view = space
        .plane
        .state
        .read()
        .unwrap()
        .mcp(server)
        .unwrap()
        .user_oauth_clients
        .get(&alice.id)
        .cloned()
        .expect("the member override is projected");
    let mut plan = personal_sign_in_plan(&view, &token_endpoint, &url);
    plan.client_secret = Some("alice-secret".to_owned());
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: alice.id,
        server: Some(server),
        name: None,
        url: url.clone(),
        scope: neha::record::McpScope::User,
        plan,
        app_return: false,
    };
    let context = space.context();
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    super::super::complete_sign_in(
        writes,
        &pending,
        &crate::oauth::OAuthTokenResponse {
            access_token: "first".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            expires_in: Some(3600),
            scope: None,
        },
    )
    .await
    .unwrap();
    let stored = stored_oauth(&space, server, Some(alice.id)).await;
    assert_eq!(
        stored.client_source,
        crate::secrets::OAuthClientSource::User
    );
    assert_eq!(stored.client_id, "alice-client");
    assert_eq!(stored.refresh_token.as_deref(), Some("refresh-1"));
    assert!(
        space
            .plane
            .secrets
            .stored_mcp_credential(server, None)
            .await
            .unwrap()
            .is_none(),
        "the member's sign-in writes only their own slot"
    );

    let resolved = super::super::selected_mcp_credential(
        &space.plane.secrets,
        &space.plane.oauth,
        &space.plane.config.mcp.oauth_clients,
        space.plane.config.policy.security.clone(),
        server,
        alice.id,
        None,
    )
    .await
    .unwrap();
    let refreshed = crate::mcp::refresh_after_rejection(
        &space.plane.secrets,
        &space.plane.oauth,
        server,
        alice.id,
        None,
        space.plane.config.policy.security.clone(),
        &space.plane.config.mcp.oauth_clients,
        &resolved,
    )
    .await
    .unwrap();
    assert_eq!(refreshed.token(), Some("refreshed"));
    assert!(
        refreshed.redactions().contains(&"alice-secret".to_owned()),
        "a refreshed personal credential scrubs the member's client secret"
    );
    let rotated = stored_oauth(&space, server, Some(alice.id)).await;
    assert_eq!(rotated.refresh_token.as_deref(), Some("refresh-2"));
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let expected = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("alice-client:alice-secret")
        );
        assert_eq!(seen[0].0.as_deref(), Some(expected.as_str()));
        assert_eq!(
            seen[0].1.get("refresh_token").map(String::as_str),
            Some("refresh-1")
        );
        assert!(
            !seen[0].1.contains_key("client_secret"),
            "a confidential client authenticates with HTTP Basic, not a form secret"
        );
    }

    clear_oauth_client(&space, &alice, server, neha::record::McpScope::User).await;
    assert!(
        space
            .plane
            .secrets
            .stored_mcp_credential(server, Some(alice.id))
            .await
            .unwrap()
            .is_none(),
        "clearing the override drops the member's token"
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server, Some(alice.id))
            .await
            .unwrap(),
        None
    );
    assert!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap()
            .is_some(),
        "the Space client's secret stays"
    );
    let state = space.plane.state.read().unwrap();
    let server_view = state.mcp(server).unwrap();
    assert_eq!(
        server_view
            .oauth_client
            .as_ref()
            .map(|client| client.client_id.as_str()),
        Some("space-client")
    );
    assert!(!server_view.user_oauth_clients.contains_key(&alice.id));
    let fallback = super::super::mcp::effective_oauth_client(
        server_view,
        &space.plane.config.mcp.oauth_clients,
        alice.id,
    )
    .expect("the Space client is the fallback");
    assert_eq!(fallback.client_id, "space-client");
    assert_eq!(
        fallback.source,
        neha_record::state::McpOAuthClientSource::Space
    );
    drop(state);
    token_task.abort();
    server_task.abort();
}

#[tokio::test]
async fn a_member_public_override_signs_in_refreshes_without_a_secret_and_clears_back() {
    let (token_endpoint, seen, token_task) = rotating_token_endpoint().await;
    let space = TestSpace::open().await;
    let admin = account(true);
    let bob = account(false);
    join_member(&space, &bob).await;
    let (url, _log, server_task) = fake_mcp_server().await;
    let server = space.connect_server(admin.id, "docs", &url).await;
    configure_oauth_client(
        &space,
        &admin,
        server,
        neha::record::McpScope::Space,
        "space-client",
        None,
        neha::record::OAuthTokenAuthMethod::None,
    )
    .await;
    configure_oauth_client(
        &space,
        &bob,
        server,
        neha::record::McpScope::User,
        "bob-client",
        None,
        neha::record::OAuthTokenAuthMethod::None,
    )
    .await;
    let view = space
        .plane
        .state
        .read()
        .unwrap()
        .mcp(server)
        .unwrap()
        .user_oauth_clients
        .get(&bob.id)
        .cloned()
        .expect("the public override is projected");
    assert!(!view.has_secret);
    let plan = personal_sign_in_plan(&view, &token_endpoint, &url);
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: bob.id,
        server: Some(server),
        name: None,
        url: url.clone(),
        scope: neha::record::McpScope::User,
        plan,
        app_return: false,
    };
    let context = space.context();
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    super::super::complete_sign_in(
        writes,
        &pending,
        &crate::oauth::OAuthTokenResponse {
            access_token: "first".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            expires_in: Some(3600),
            scope: None,
        },
    )
    .await
    .unwrap();
    let stored = stored_oauth(&space, server, Some(bob.id)).await;
    assert_eq!(
        stored.client_source,
        crate::secrets::OAuthClientSource::User
    );
    assert_eq!(stored.auth_method, neha::record::OAuthTokenAuthMethod::None);
    assert_eq!(stored.client_id, "bob-client");

    let resolved = super::super::selected_mcp_credential(
        &space.plane.secrets,
        &space.plane.oauth,
        &space.plane.config.mcp.oauth_clients,
        space.plane.config.policy.security.clone(),
        server,
        bob.id,
        None,
    )
    .await
    .unwrap();
    let refreshed = crate::mcp::refresh_after_rejection(
        &space.plane.secrets,
        &space.plane.oauth,
        server,
        bob.id,
        None,
        space.plane.config.policy.security.clone(),
        &space.plane.config.mcp.oauth_clients,
        &resolved,
    )
    .await
    .unwrap();
    assert_eq!(refreshed.token(), Some("refreshed"));
    assert_eq!(
        stored_oauth(&space, server, Some(bob.id))
            .await
            .refresh_token
            .as_deref(),
        Some("refresh-2")
    );
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(
            seen[0].0, None,
            "a public client presents no Authorization header"
        );
        assert_eq!(
            seen[0].1.get("client_id").map(String::as_str),
            Some("bob-client")
        );
        assert!(
            !seen[0].1.contains_key("client_secret"),
            "a public client sends no client secret"
        );
    }

    clear_oauth_client(&space, &bob, server, neha::record::McpScope::User).await;
    assert!(
        space
            .plane
            .secrets
            .stored_mcp_credential(server, Some(bob.id))
            .await
            .unwrap()
            .is_none()
    );
    let state = space.plane.state.read().unwrap();
    let server_view = state.mcp(server).unwrap();
    let fallback = super::super::mcp::effective_oauth_client(
        server_view,
        &space.plane.config.mcp.oauth_clients,
        bob.id,
    )
    .expect("the Space public client is the fallback");
    assert_eq!(fallback.client_id, "space-client");
    assert_eq!(
        fallback.auth_method,
        neha::record::OAuthTokenAuthMethod::None
    );
    drop(state);
    token_task.abort();
    server_task.abort();
}

#[tokio::test]
async fn a_personal_override_set_mid_sign_in_refuses_the_old_callback() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let alice = account(false);
    join_member(&space, &alice).await;
    let server = space
        .connect_server(admin.id, "docs", "https://gmail.example.com/mcp")
        .await;

    // Alice started a personal sign-in using the Deployment/DCR client (no
    // Space snapshot). Before the callback lands she configures her own
    // override.
    configure_oauth_client(
        &space,
        &alice,
        server,
        neha::record::McpScope::User,
        "alice-client",
        None,
        neha::record::OAuthTokenAuthMethod::None,
    )
    .await;
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: alice.id,
        server: Some(server),
        name: None,
        url: "https://gmail.example.com/mcp".to_owned(),
        scope: neha::record::McpScope::User,
        plan: sign_in_plan(),
        app_return: false,
    };
    let context = space.context();
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    let error = super::super::complete_sign_in(writes, &pending, &token_response("old-client"))
        .await
        .unwrap_err();
    assert!(error.contains("changed while signing in"), "{error}");
    assert!(
        space
            .plane
            .secrets
            .stored_mcp_credential(server, Some(alice.id))
            .await
            .unwrap()
            .is_none(),
        "the old client's callback writes no credential"
    );

    // The same race with a Space client: the snapshot still matches, so only
    // the newly configured personal override refuses the old callback.
    configure_oauth_client(
        &space,
        &admin,
        server,
        neha::record::McpScope::Space,
        "space-client",
        None,
        neha::record::OAuthTokenAuthMethod::None,
    )
    .await;
    let space_view = space
        .plane
        .state
        .read()
        .unwrap()
        .mcp(server)
        .unwrap()
        .oauth_client
        .clone()
        .expect("the Space client is configured");
    let mut plan = sign_in_plan();
    plan.space_client = Some(crate::oauth::SignInSpaceClient {
        source: crate::secrets::OAuthClientSource::Space,
        client_id: space_view.client_id,
        auth_method: space_view.auth_method,
        scopes: space_view.scopes,
        has_secret: space_view.has_secret,
        generation: space_view.generation,
    });
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: alice.id,
        server: Some(server),
        name: None,
        url: "https://gmail.example.com/mcp".to_owned(),
        scope: neha::record::McpScope::User,
        plan,
        app_return: false,
    };
    let context = space.context();
    let writes = super::super::SignInWrites {
        store: context.store(),
        state: context.state(),
        secrets: context.secrets(),
        locks: context.locks(),
        mcp_tools: context.mcp_tools(),
        config: context.config(),
        deployment_plugins: context.deployment_plugins_seam(),
    };
    let error = super::super::complete_sign_in(writes, &pending, &token_response("old-space"))
        .await
        .unwrap_err();
    assert!(error.contains("changed while signing in"), "{error}");
    assert!(
        space
            .plane
            .secrets
            .stored_mcp_credential(server, Some(alice.id))
            .await
            .unwrap()
            .is_none(),
        "the old Space client's callback writes no credential"
    );
}
