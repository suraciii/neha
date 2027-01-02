//! The preconfigured OAuth client commands.

use super::super::*;
use super::test_support::*;
use neha::surface::VaultSecret;
use neha_space_api::responses::{
    McpOAuthClientResult, McpOAuthClientSource, McpOAuthInfoReason, McpOAuthInfoResult,
};

/// Records one member in the test Space so member-slot cleanup sees them.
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

/// One OAuth credential envelope for a stored-token fixture.
fn oauth_credential(
    token: &str,
    source: crate::secrets::OAuthClientSource,
) -> crate::secrets::StoredMcpCredential {
    crate::secrets::StoredMcpCredential::OAuth(crate::secrets::OAuthCredential {
        v: 1,
        authorization: Id::new(),
        client_source: source,
        access_token: token.to_owned(),
        refresh_token: Some(format!("{token}-refresh")),
        expires_at: None,
        token_endpoint: "https://gmail.example.com/token".to_owned(),
        client_id: "client".to_owned(),
        resource: "https://gmail.example.com/mcp".to_owned(),
        send_resource: true,
        scope: None,
        auth_method: neha::record::OAuthTokenAuthMethod::None,
        refresh_failed: false,
    })
}

/// A Space server the Admin connected.
async fn connect_space_server(space: &TestSpace, admin: Id, url: &str) -> Id {
    space.connect_server(admin, "gmail", url).await
}

/// A personal server one member connected.
async fn connect_personal_server(space: &TestSpace, owner: Id, name: &str) -> Id {
    let server = Id::new();
    space
        .record(
            Id::new(),
            "personal-server",
            vec![EventDraft::new(
                EventKind::McpServerAdded,
                Author::User(owner),
                json!({
                    "server": server,
                    "name": name,
                    "url": "https://personal.example.com/mcp",
                    "scope": "user",
                    "user": owner,
                    "by": owner,
                }),
            )],
            json!({}),
        )
        .await;

    server
}

/// A stdio server, which has no authorization server to configure.
async fn connect_stdio_server(space: &TestSpace, admin: Id) -> Id {
    let server = Id::new();
    space
        .record(
            Id::new(),
            "stdio-server",
            vec![EventDraft::new(
                EventKind::McpServerAdded,
                Author::User(admin),
                json!({
                    "server": server,
                    "name": "docs",
                    "command": "npx",
                    "scope": "space",
                    "by": admin,
                }),
            )],
            json!({}),
        )
        .await;

    server
}

/// Configures one server's client through its handler.
#[allow(clippy::too_many_arguments)]
async fn set(
    space: &TestSpace,
    account: &crate::identity::Account,
    command: Id,
    fingerprint: &str,
    server: Id,
    client_id: &str,
    client_secret: Option<&str>,
    scopes: Option<&str>,
) -> Result<Outcome, ApiError> {
    set_with(
        space,
        account,
        command,
        fingerprint,
        server,
        client_id,
        client_secret,
        scopes,
        None,
        None,
    )
    .await
}

/// Configures one server's client with explicit authentication options.
#[allow(clippy::too_many_arguments)]
async fn set_with(
    space: &TestSpace,
    account: &crate::identity::Account,
    command: Id,
    fingerprint: &str,
    server: Id,
    client_id: &str,
    client_secret: Option<&str>,
    scopes: Option<&str>,
    auth_method: Option<neha::record::OAuthTokenAuthMethod>,
    send_resource: Option<bool>,
) -> Result<Outcome, ApiError> {
    set_scoped(
        space,
        account,
        command,
        fingerprint,
        server,
        None,
        client_id,
        client_secret,
        scopes,
        auth_method,
        send_resource,
    )
    .await
}

/// Configures one server's client for an explicit target scope.
#[allow(clippy::too_many_arguments)]
async fn set_scoped(
    space: &TestSpace,
    account: &crate::identity::Account,
    command: Id,
    fingerprint: &str,
    server: Id,
    scope: Option<neha::record::McpScope>,
    client_id: &str,
    client_secret: Option<&str>,
    scopes: Option<&str>,
    auth_method: Option<neha::record::OAuthTokenAuthMethod>,
    send_resource: Option<bool>,
) -> Result<Outcome, ApiError> {
    let context = space.context();
    super::super::oauth_client::mcp_oauth_client_set(
        CommandEnvelope {
            context: &context.mcp_env(),
            account,
            command_id: command,
            fingerprint: fingerprint.to_owned(),
        },
        server,
        scope,
        client_id.to_owned(),
        client_secret.map(|secret| VaultSecret::from(secret.to_owned())),
        scopes.map(str::to_owned),
        auth_method,
        send_resource,
    )
    .await
}

/// Clears one server's client through its handler.
async fn clear(
    space: &TestSpace,
    account: &crate::identity::Account,
    command: Id,
    fingerprint: &str,
    server: Id,
) -> Result<Outcome, ApiError> {
    clear_scoped(space, account, command, fingerprint, server, None).await
}

/// Clears one server's client for an explicit target scope.
async fn clear_scoped(
    space: &TestSpace,
    account: &crate::identity::Account,
    command: Id,
    fingerprint: &str,
    server: Id,
    scope: Option<neha::record::McpScope>,
) -> Result<Outcome, ApiError> {
    let context = space.context();
    super::super::oauth_client::mcp_oauth_client_clear(
        CommandEnvelope {
            context: &context.mcp_env(),
            account,
            command_id: command,
            fingerprint: fingerprint.to_owned(),
        },
        server,
        scope,
    )
    .await
}

/// Reads one server's OAuth client info through its handler.
async fn info(
    space: &TestSpace,
    account: &crate::identity::Account,
    server: Id,
) -> Result<McpOAuthInfoResult, ApiError> {
    let context = space.context();
    let context = context.mcp_env();
    let outcome = super::super::oauth_client::mcp_oauth_info(&context, account, server).await?;

    serde_json::from_value(outcome.result)
        .map_err(|_| ApiError::internal("the info answer does not fit its type"))
}

fn result(outcome: &Outcome) -> McpOAuthClientResult {
    serde_json::from_value(outcome.result.clone()).unwrap()
}

#[tokio::test]
async fn an_admin_configures_a_space_servers_client_with_its_secret_atomically() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    let cursor = space.plane.store.last_seq().await.unwrap();

    let command = Id::new();
    let configured = set(
        &space,
        &admin,
        command,
        "set:ok",
        server,
        "client-1.apps.googleusercontent.com",
        Some("shhh"),
        Some("mail.read mail.send"),
    )
    .await
    .unwrap();
    let answer = result(&configured);
    assert_eq!(answer.server, server);
    assert_eq!(
        answer.client_id.as_deref(),
        Some("client-1.apps.googleusercontent.com")
    );
    assert!(answer.has_secret);
    assert_eq!(
        answer.auth_method,
        Some(neha::record::OAuthTokenAuthMethod::ClientSecretBasic)
    );
    assert_eq!(
        answer.send_resource,
        Some(true),
        "the historical default keeps sending the resource indicator"
    );
    assert_eq!(answer.scopes.as_deref(), Some("mail.read mail.send"));
    assert_eq!(answer.source, Some(McpOAuthClientSource::Space));
    assert!(!answer.cleared);
    assert_eq!(answer.user, admin.id);

    // The public half is projected and the secret is in the Vault.
    {
        let state = space.plane.state.read().unwrap();
        let view = state.mcp(server).unwrap().oauth_client.clone().unwrap();
        assert_eq!(
            view.client_id, "client-1.apps.googleusercontent.com",
            "the projection keeps the public half"
        );
        assert!(view.has_secret);
        assert_eq!(
            view.auth_method,
            neha::record::OAuthTokenAuthMethod::ClientSecretBasic
        );
        assert!(view.send_resource);
        assert_eq!(
            view.source,
            neha_record::state::McpOAuthClientSource::Space,
            "only the Space's own configuration is projected"
        );
    }
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap()
            .map(|client| client.secret),
        Some("shhh".to_owned())
    );
    assert!(space.plane.store.last_seq().await.unwrap() > cursor);

    // The event carries the public half and never the secret.
    let events = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    let changes: Vec<&Event> = events
        .iter()
        .filter(|event| event.kind == EventKind::McpOAuthClientSet)
        .collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].author, Author::User(admin.id));
    assert_eq!(changes[0].data["server"], json!(server));
    assert_eq!(changes[0].data["has_secret"], json!(true));
    assert_eq!(changes[0].data["auth_method"], json!("client_secret_basic"));
    assert_eq!(changes[0].data["send_resource"], json!(true));
    assert!(
        !changes[0].data.to_string().contains("shhh"),
        "the secret never enters the record"
    );

    // A retry of the same command replays the recorded answer and writes
    // nothing new.
    let after = space.plane.store.last_seq().await.unwrap();
    let replayed = set(
        &space,
        &admin,
        command,
        "set:ok",
        server,
        "client-1.apps.googleusercontent.com",
        Some("shhh"),
        Some("mail.read mail.send"),
    )
    .await
    .unwrap();
    assert_eq!(replayed.result, configured.result);
    assert!(replayed.events.is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), after);
}

#[tokio::test]
async fn setting_a_public_client_removes_the_stored_secret_in_the_same_append() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    set(
        &space,
        &admin,
        Id::new(),
        "set:secret",
        server,
        "client-1",
        Some("shhh"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap()
            .map(|client| client.secret),
        Some("shhh".to_owned())
    );

    // Clearing the secret leaves a public client behind; the old secret must
    // not outlive the configuration that named it.
    let public = set(
        &space,
        &admin,
        Id::new(),
        "set:public",
        server,
        "client-1",
        None,
        None,
    )
    .await
    .unwrap();
    let answer = result(&public);
    assert!(!answer.has_secret);
    assert_eq!(
        answer.auth_method,
        Some(neha::record::OAuthTokenAuthMethod::None)
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap(),
        None,
        "an empty secret clears the slot"
    );
    {
        let state = space.plane.state.read().unwrap();
        let view = state.mcp(server).unwrap().oauth_client.clone().unwrap();
        assert!(!view.has_secret);
        assert_eq!(view.auth_method, neha::record::OAuthTokenAuthMethod::None);
    }
}

#[tokio::test]
async fn an_empty_secret_string_is_a_public_client() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    let answer = set(
        &space,
        &admin,
        Id::new(),
        "set:empty",
        server,
        "client-1",
        Some(""),
        None,
    )
    .await
    .unwrap();
    assert!(!result(&answer).has_secret);
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn a_post_client_that_skips_the_resource_indicator_carries_its_settings_into_sign_in() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let discovery = discovery_server(false).await;
    let server = connect_space_server(&space, admin.id, &discovery.url).await;
    let configured = set_with(
        &space,
        &admin,
        Id::new(),
        "set:post",
        server,
        "client-post",
        Some("shhh"),
        Some("mail.read"),
        Some(neha::record::OAuthTokenAuthMethod::ClientSecretPost),
        Some(false),
    )
    .await
    .unwrap();
    let answer = result(&configured);
    assert_eq!(
        answer.auth_method,
        Some(neha::record::OAuthTokenAuthMethod::ClientSecretPost)
    );
    assert_eq!(answer.send_resource, Some(false));

    // The event records both choices.
    let events = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    let change = events
        .iter()
        .rev()
        .find(|event| event.kind == EventKind::McpOAuthClientSet)
        .expect("the configuration is recorded");
    assert_eq!(change.data["auth_method"], json!("client_secret_post"));
    assert_eq!(change.data["send_resource"], json!(false));

    // The sealed secret's identity names the post method so a refresh can
    // prove it presents the secret the same way the sign-in did.
    let stored_secret = space
        .plane
        .secrets
        .mcp_oauth_client_secret(server, None)
        .await
        .unwrap()
        .expect("the secret is stored");
    assert_eq!(stored_secret.client_id, "client-post");
    assert_eq!(
        stored_secret.auth_method,
        neha::record::OAuthTokenAuthMethod::ClientSecretPost
    );
    assert_eq!(stored_secret.secret, "shhh");

    let view = space
        .plane
        .state
        .read()
        .unwrap()
        .mcp(server)
        .unwrap()
        .oauth_client
        .clone()
        .expect("the public half is projected");
    assert_eq!(
        view.auth_method,
        neha::record::OAuthTokenAuthMethod::ClientSecretPost
    );
    assert!(!view.send_resource);

    // The sign-in choice takes the switch and the method from the Space
    // client rather than forcing the MCP standard's defaults.
    let context = space.context();
    let choice = super::super::oauth_sign_in::sign_in_client(
        &context.mcp_env(),
        Some(server),
        &discovery.url,
        Some(&view),
    )
    .await
    .unwrap();
    assert_eq!(
        choice.auth_method,
        neha::record::OAuthTokenAuthMethod::ClientSecretPost
    );
    assert!(!choice.send_resource);
    assert_eq!(choice.client_secret.as_deref(), Some("shhh"));
    assert_eq!(
        choice.client_source,
        crate::secrets::OAuthClientSource::Space
    );

    // The planned flow and the credential envelope keep both choices, so a
    // refresh repeats the exact exchange the sign-in used.
    let plan = context
        .oauth()
        .begin(
            &discovery.url,
            "http://neha-test.localhost:8080/api/mcp/signin",
            &Default::default(),
            &choice,
        )
        .await
        .unwrap();
    assert_eq!(
        plan.auth_method,
        neha::record::OAuthTokenAuthMethod::ClientSecretPost
    );
    assert!(!plan.send_resource);
    let pending = super::super::PendingExchange {
        sign_in: Id::new(),
        account: admin.id,
        server: Some(server),
        name: None,
        url: discovery.url.clone(),
        scope: neha::record::McpScope::Space,
        plan,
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
    super::super::complete_sign_in(
        writes,
        &pending,
        &crate::oauth::OAuthTokenResponse {
            access_token: "access".to_owned(),
            refresh_token: Some("refresh".to_owned()),
            expires_in: Some(3600),
            scope: None,
        },
    )
    .await
    .unwrap();
    let stored = space
        .plane
        .secrets
        .stored_mcp_credential(server, Some(admin.id))
        .await
        .unwrap()
        .expect("the sign-in stores a credential");
    let credential = stored.oauth().expect("the credential is an OAuth envelope");
    assert_eq!(
        credential.auth_method,
        neha::record::OAuthTokenAuthMethod::ClientSecretPost
    );
    assert!(
        !credential.send_resource,
        "the client's switch is stored on the envelope"
    );
}

#[tokio::test]
async fn mismatched_auth_method_and_secret_settings_are_refused_without_writing() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    let cursor = space.plane.store.last_seq().await.unwrap();
    for (method, secret) in [
        (
            Some(neha::record::OAuthTokenAuthMethod::ClientSecretPost),
            None,
        ),
        (
            Some(neha::record::OAuthTokenAuthMethod::ClientSecretBasic),
            Some(""),
        ),
        (Some(neha::record::OAuthTokenAuthMethod::None), Some("shhh")),
    ] {
        let error = refused(
            set_with(
                &space,
                &admin,
                Id::new(),
                "set:mismatch",
                server,
                "client-1",
                secret,
                None,
                method,
                None,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
    }
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .mcp(server)
            .unwrap()
            .oauth_client
            .is_none()
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn a_failed_append_writes_neither_the_event_nor_the_secret() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    set(
        &space,
        &admin,
        Id::new(),
        "set:first",
        server,
        "client-1",
        Some("old-secret"),
        None,
    )
    .await
    .unwrap();
    let cursor = space.plane.store.last_seq().await.unwrap();

    space
        .record
        .refuse_next_append_before_commit_for_test("set:rollback");
    let failed = refused(
        set(
            &space,
            &admin,
            Id::new(),
            "set:rollback",
            server,
            "client-2",
            Some("new-secret"),
            Some("mail.read"),
        )
        .await,
    );
    assert_eq!(failed.code(), ErrorCode::Internal);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);
    {
        let state = space.plane.state.read().unwrap();
        let view = state.mcp(server).unwrap().oauth_client.clone().unwrap();
        assert_eq!(view.client_id, "client-1", "the projection is unchanged");
    }
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap()
            .map(|client| client.secret),
        Some("old-secret".to_owned()),
        "the failed append leaves the old secret"
    );
}

#[tokio::test]
async fn only_the_admin_or_a_personal_servers_owner_configures_a_client() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let member = account(false);
    join_member(&space, &member).await;
    let space_server =
        connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;

    // A Member configures their own override by default, but never the
    // Space's shared client.
    let personal_override = set(
        &space,
        &member,
        Id::new(),
        "member-set",
        space_server,
        "client-1",
        None,
        None,
    )
    .await
    .unwrap();
    let answer = result(&personal_override);
    assert_eq!(answer.client_scope, neha::record::McpScope::User);
    assert_eq!(answer.source, Some(McpOAuthClientSource::User));
    {
        let state = space.plane.state.read().unwrap();
        let view = state.mcp(space_server).unwrap();
        assert!(view.oauth_client.is_none());
        assert_eq!(
            view.user_oauth_clients
                .get(&member.id)
                .map(|client| client.client_id.as_str()),
            Some("client-1")
        );
    }
    let cursor = space.plane.store.last_seq().await.unwrap();
    let forbidden = refused(
        set_scoped(
            &space,
            &member,
            Id::new(),
            "member-space-set",
            space_server,
            Some(neha::record::McpScope::Space),
            "client-1",
            None,
            None,
            None,
            None,
        )
        .await,
    );
    assert_eq!(forbidden.code(), ErrorCode::Forbidden);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);
    let forbidden_clear = refused(
        clear_scoped(
            &space,
            &member,
            Id::new(),
            "member-space-clear",
            space_server,
            Some(neha::record::McpScope::Space),
        )
        .await,
    );
    assert_eq!(forbidden_clear.code(), ErrorCode::Forbidden);

    // A Member configures the server they connected themselves.
    let personal = connect_personal_server(&space, member.id, "personal").await;
    let configured = set(
        &space,
        &member,
        Id::new(),
        "owner-set",
        personal,
        "client-2",
        Some("shhh"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result(&configured).client_id.as_deref(), Some("client-2"));
    // Neither can another Member.
    let stranger = account(false);
    let refused_set = refused(
        set(
            &space,
            &stranger,
            Id::new(),
            "stranger-set",
            personal,
            "client-3",
            None,
            None,
        )
        .await,
    );
    assert_eq!(refused_set.code(), ErrorCode::Forbidden);
    // The Admin governs Space servers, not another account's personal one.
    let refused_admin = refused(
        set(
            &space,
            &admin,
            Id::new(),
            "admin-personal",
            personal,
            "client-4",
            None,
            None,
        )
        .await,
    );
    assert_eq!(refused_admin.code(), ErrorCode::Forbidden);

    // A personal server has no Space-level client slot.
    let invalid = refused(
        set_scoped(
            &space,
            &member,
            Id::new(),
            "owner-space-set",
            personal,
            Some(neha::record::McpScope::Space),
            "client-5",
            None,
            None,
            None,
            None,
        )
        .await,
    );
    assert_eq!(invalid.code(), ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn clearing_a_client_removes_the_secret_and_is_idempotent() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let member = account(false);
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    set(
        &space,
        &admin,
        Id::new(),
        "set:secret",
        server,
        "client-1",
        Some("shhh"),
        Some("mail.read"),
    )
    .await
    .unwrap();

    let command = Id::new();
    let cleared = clear(&space, &admin, command, "clear:ok", server)
        .await
        .unwrap();
    let answer = result(&cleared);
    assert_eq!(answer.server, server);
    assert!(answer.cleared);
    assert!(!answer.has_secret);
    assert_eq!(answer.client_id, None);
    assert_eq!(answer.user, admin.id);
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .mcp(server)
            .unwrap()
            .oauth_client
            .is_none()
    );
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap(),
        None
    );

    // Replaying the same command answers the same result without a new event.
    let after = space.plane.store.last_seq().await.unwrap();
    let replayed = clear(&space, &admin, command, "clear:ok", server)
        .await
        .unwrap();
    assert_eq!(replayed.result, cleared.result);
    assert!(replayed.events.is_empty());
    assert_eq!(space.plane.store.last_seq().await.unwrap(), after);

    // A fresh clear of an already-cleared server succeeds and stays cleared.
    clear(&space, &admin, Id::new(), "clear:again", server)
        .await
        .unwrap();
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .mcp(server)
            .unwrap()
            .oauth_client
            .is_none()
    );

    // A Member cannot clear the Space's client.
    let refused_clear = refused(
        clear_scoped(
            &space,
            &member,
            Id::new(),
            "clear:member",
            server,
            Some(neha::record::McpScope::Space),
        )
        .await,
    );
    assert_eq!(refused_clear.code(), ErrorCode::Forbidden);

    // An unknown server is not found.
    let unknown = refused(clear(&space, &admin, Id::new(), "clear:unknown", Id::new()).await);
    assert_eq!(unknown.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn a_stdio_server_has_no_oauth_client_to_configure() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let server = connect_stdio_server(&space, admin.id).await;
    let error = refused(
        set(
            &space,
            &admin,
            Id::new(),
            "stdio-set",
            server,
            "client-1",
            None,
            None,
        )
        .await,
    );
    assert_eq!(error.code(), ErrorCode::InvalidArgument);

    // A fresh command for an unknown server is not found.
    let unknown = refused(
        set(
            &space,
            &admin,
            Id::new(),
            "unknown-set",
            Id::new(),
            "client-1",
            None,
            None,
        )
        .await,
    );
    assert_eq!(unknown.code(), ErrorCode::NotFound);
}

#[tokio::test]
async fn an_invalid_client_id_or_scope_is_refused_without_writing() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    let cursor = space.plane.store.last_seq().await.unwrap();
    for (client_id, scopes) in [
        ("", None),
        ("   ", None),
        ("line\nbreak", None),
        ("client", Some("tab\there")),
    ] {
        let error = refused(
            set(
                &space,
                &admin,
                Id::new(),
                "invalid",
                server,
                client_id,
                None,
                scopes,
            )
            .await,
        );
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
    }
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);
    assert!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .mcp(server)
            .unwrap()
            .oauth_client
            .is_none()
    );

    // An empty scope asks for the discovered scopes rather than naming one.
    let answer = set(
        &space,
        &admin,
        Id::new(),
        "empty-scopes",
        server,
        "client",
        None,
        Some("  "),
    )
    .await
    .unwrap();
    assert_eq!(result(&answer).scopes, None);
}

#[tokio::test]
async fn info_reports_a_server_only_to_readers_who_can_see_it() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let owner = account(false);
    let stranger = account(false);
    let personal = connect_personal_server(&space, owner.id, "personal").await;
    assert_eq!(
        refused(info(&space, &admin, Id::new()).await).code(),
        ErrorCode::NotFound
    );
    assert_eq!(
        refused(info(&space, &stranger, personal).await).code(),
        ErrorCode::NotFound,
        "a personal server is invisible to another member"
    );
}

#[tokio::test]
async fn info_refuses_a_stdio_server_at_the_interface() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let server = connect_stdio_server(&space, admin.id).await;
    assert_eq!(
        refused(info(&space, &admin, server).await).code(),
        ErrorCode::InvalidArgument
    );
}

#[tokio::test]
async fn info_answers_the_fixed_text_when_metadata_cannot_be_read() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let server = connect_space_server(&space, admin.id, "http://127.0.0.1:1/mcp").await;
    let error = refused(info(&space, &admin, server).await);
    assert_eq!(error.code(), ErrorCode::Unavailable);
    let message = error.to_string();
    assert_eq!(
        message,
        "the MCP server's authorization metadata could not be read"
    );
    assert!(
        !message.contains("127.0.0.1"),
        "the answer never repeats the address: {message}"
    );
}

/// One loopback authorization server's discovery documents.
struct Discovery {
    /// The server's origin.
    base: String,
    /// The MCP endpoint address.
    url: String,
    /// The server task, aborted when the test ends.
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Serves the discovery documents of one MCP server and its authorization
/// server, with or without dynamic client registration.
async fn discovery_server(registration: bool) -> Discovery {
    use axum::Router;
    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::routing::{get, post};

    #[derive(Clone)]
    struct Documents {
        base: String,
        registration: bool,
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let documents = Documents {
        base: base.clone(),
        registration,
    };
    let app = Router::new()
        // The unauthenticated initialize answers 401; the well-known address
        // is the fallback the flow reads when the challenge names none.
        .route("/mcp", post(|| async { StatusCode::UNAUTHORIZED }))
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(|State(documents): State<Documents>| async move {
                axum::Json(json!({
                    "resource": format!("{}/mcp", documents.base),
                    "authorization_servers": [documents.base.clone()],
                    "scopes_supported": ["mail.read"],
                }))
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(|State(documents): State<Documents>| async move {
                let base = documents.base.clone();
                let mut metadata = json!({
                    "issuer": base.clone(),
                    "authorization_endpoint": format!("{base}/authorize"),
                    "token_endpoint": format!("{base}/token"),
                    "code_challenge_methods_supported": ["S256"],
                    "scopes_supported": ["mail.read", "mail.send"],
                });
                if documents.registration {
                    metadata["registration_endpoint"] = json!(format!("{base}/register"));
                }
                axum::Json(metadata)
            }),
        )
        .with_state(documents);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    Discovery {
        url: format!("{base}/mcp"),
        base,
        task,
    }
}

#[tokio::test]
async fn info_reports_a_dynamic_registration_server_as_ready() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let member = account(false);
    let discovery = discovery_server(true).await;
    let server = connect_space_server(&space, admin.id, &discovery.url).await;

    let answer = info(&space, &member, server).await.unwrap();
    assert_eq!(answer.server, server);
    assert_eq!(answer.url, discovery.url);
    assert_eq!(answer.issuer, discovery.base);
    assert!(answer.registration_supported);
    assert!(!answer.client_id_metadata_document_supported);
    let wire = serde_json::to_value(&answer).unwrap();
    assert!(
        wire.get("client_id_metadata_document_supported").is_none(),
        "the additive field is omitted when the server does not advertise it"
    );
    assert_eq!(
        answer.scopes_supported,
        ["mail.read".to_owned(), "mail.send".to_owned()]
    );
    assert_eq!(
        answer.redirect_uri,
        format!(
            "http://neha-test.localhost:8080/api/mcp/signin/{}/callback",
            crate::oauth::issuer_key(&discovery.base)
        )
    );
    assert!(answer.sign_in_ready, "dynamic registration needs no client");
    assert_eq!(answer.reason, None);
    assert_eq!(answer.oauth_client, None);
}

#[tokio::test]
async fn info_requires_a_client_when_the_server_registers_no_clients() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let discovery = discovery_server(false).await;
    let server = connect_space_server(&space, admin.id, &discovery.url).await;

    let answer = info(&space, &admin, server).await.unwrap();
    assert!(!answer.registration_supported);
    assert!(!answer.client_id_metadata_document_supported);
    assert!(!answer.sign_in_ready);
    assert_eq!(answer.reason, Some(McpOAuthInfoReason::ClientRequired));
    assert_eq!(answer.oauth_client, None);
}

#[tokio::test]
async fn info_reports_a_space_client_that_makes_the_sign_in_ready() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let discovery = discovery_server(false).await;
    let server = connect_space_server(&space, admin.id, &discovery.url).await;
    set(
        &space,
        &admin,
        Id::new(),
        "set:client",
        server,
        "client-1",
        Some("shhh"),
        Some("mail.read"),
    )
    .await
    .unwrap();

    let answer = info(&space, &admin, server).await.unwrap();
    assert!(answer.sign_in_ready);
    assert_eq!(answer.reason, None);
    let client = answer.oauth_client.unwrap();
    assert_eq!(client.client_id, "client-1");
    assert!(client.has_secret);
    assert_eq!(client.source, McpOAuthClientSource::Space);
    assert_eq!(client.scopes.as_deref(), Some("mail.read"));
}

#[tokio::test]
async fn info_reports_a_deployment_client_that_makes_the_sign_in_ready() {
    let mut space = TestSpace::open().await;
    let admin = account(true);
    let discovery = discovery_server(false).await;
    space.update_config(|config| {
        config
            .mcp
            .oauth_clients
            .push(crate::config::OAuthClientConfig {
                url: discovery.url.clone(),
                client_id: "operator-client".to_owned(),
                client_secret: Some("shhh".to_owned()),
                auth_method: neha::record::OAuthTokenAuthMethod::ClientSecretBasic,
                scopes: Some("mail.read".to_owned()),
                send_resource: true,
            });
    });
    let server = connect_space_server(&space, admin.id, &discovery.url).await;

    let answer = info(&space, &admin, server).await.unwrap();
    assert!(answer.sign_in_ready);
    let client = answer.oauth_client.unwrap();
    assert_eq!(client.client_id, "operator-client");
    assert!(client.has_secret);
    assert_eq!(client.source, McpOAuthClientSource::Deployment);
}

#[tokio::test]
async fn clearing_an_unconfigured_client_keeps_issued_credentials() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let url = "https://gmail.example.com/mcp";
    let server = connect_space_server(&space, admin.id, url).await;
    // A dynamic-registration or Deployment client already issued this
    // credential; the server never had a Space client.
    space
        .plane
        .secrets
        .store_stored_mcp_credential(
            server,
            Some(admin.id),
            &crate::secrets::StoredMcpCredential::OAuth(crate::secrets::OAuthCredential {
                v: 1,
                authorization: Id::new(),
                client_source: crate::secrets::OAuthClientSource::Dynamic,
                access_token: "dcr-token".to_owned(),
                refresh_token: Some("dcr-refresh".to_owned()),
                expires_at: Some(neha::time::Timestamp::now().as_microseconds() / 1_000_000 + 3600),
                token_endpoint: "https://gmail.example.com/token".to_owned(),
                client_id: "dcr-client".to_owned(),
                resource: url.to_owned(),
                send_resource: true,
                scope: None,
                auth_method: neha::record::OAuthTokenAuthMethod::None,
                refresh_failed: false,
            }),
        )
        .await
        .unwrap();

    clear(&space, &admin, Id::new(), "clear:unconfigured", server)
        .await
        .unwrap();

    let stored = space
        .plane
        .secrets
        .stored_mcp_credential(server, Some(admin.id))
        .await
        .unwrap()
        .expect("clearing no configuration leaves the issued credential");
    assert_eq!(stored.bearer(), "dcr-token");
}

/// An MCP server whose authorization server advertises Client ID Metadata
/// Documents and publishes its protected-resource metadata only at the origin
/// root. It optionally also publishes a dynamic registration endpoint.
struct CimdDiscovery {
    base: String,
    url: String,
    registrations: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for CimdDiscovery {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Serves the CIMD authorization server documents on a loopback port.
async fn cimd_discovery_server(registration: bool) -> CimdDiscovery {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::body::{Body, Bytes};
    use axum::extract::State;
    use axum::http::{StatusCode, header::CONTENT_TYPE};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};

    #[derive(Clone)]
    struct Documents {
        base: String,
        registration: bool,
        registrations: Arc<AtomicUsize>,
    }

    async fn challenged_initialize() -> Response {
        Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header("www-authenticate", "Bearer")
            .body(Body::empty())
            .unwrap()
    }

    async fn root_metadata(State(documents): State<Documents>) -> axum::Json<serde_json::Value> {
        axum::Json(json!({
            "resource": format!("{}/mcp", documents.base),
            "authorization_servers": [documents.base],
            "scopes_supported": ["mail.read"],
        }))
    }

    async fn authorization_server_metadata(
        State(documents): State<Documents>,
    ) -> axum::Json<serde_json::Value> {
        let base = documents.base.clone();
        let mut metadata = json!({
            "issuer": base,
            "authorization_endpoint": format!("{}/authorize", documents.base),
            "token_endpoint": format!("{}/token", documents.base),
            "code_challenge_methods_supported": ["S256"],
            "client_id_metadata_document_supported": true,
        });
        if documents.registration {
            metadata["registration_endpoint"] = json!(format!("{}/register", documents.base));
        }
        axum::Json(metadata)
    }

    async fn register(State(documents): State<Documents>, body: Bytes) -> Response {
        documents.registrations.fetch_add(1, Ordering::SeqCst);
        let request: serde_json::Value =
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
        let redirect_uris = request
            .get("redirect_uris")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let answer = json!({
            "client_id": "client-1",
            "redirect_uris": redirect_uris,
            "token_endpoint_auth_method": "none",
        });
        Response::builder()
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(answer.to_string()))
            .unwrap()
            .into_response()
    }

    async fn token() -> axum::Json<serde_json::Value> {
        axum::Json(json!({"access_token": "access-1", "token_type": "Bearer"}))
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let registrations = Arc::new(AtomicUsize::new(0));
    let documents = Documents {
        base: base.clone(),
        registration,
        registrations: Arc::clone(&registrations),
    };
    let app = Router::new()
        .route("/mcp", post(challenged_initialize))
        .route("/.well-known/oauth-protected-resource", get(root_metadata))
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server_metadata),
        )
        .route("/register", post(register))
        .route("/token", post(token))
        .with_state(documents);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    CimdDiscovery {
        url: format!("{base}/mcp"),
        base,
        registrations,
        task,
    }
}

/// A command context whose Space serves a public HTTPS browser origin.
fn public_https_context(space: &TestSpace) -> CommandContext<'_> {
    space
        .context_builder()
        .browser_origin("https://space.example")
        .external_origin(None)
        .build()
}

/// Reads one server's OAuth info under one context.
async fn info_with(
    context: &CommandContext<'_>,
    account: &crate::identity::Account,
    server: Id,
) -> Result<McpOAuthInfoResult, ApiError> {
    let outcome =
        super::super::oauth_client::mcp_oauth_info(&context.mcp_env(), account, server).await?;
    serde_json::from_value(outcome.result)
        .map_err(|_| ApiError::internal("the info answer does not fit its type"))
}

/// Starts one browser sign-in under one context.
async fn start_sign_in(
    context: &CommandContext<'_>,
    account: &crate::identity::Account,
    arguments: neha::surface::McpSignInStart,
) -> Result<Outcome, ApiError> {
    let call = neha::surface::CommandCall::McpSignInStart(arguments);
    let fingerprint = super::super::fingerprint(&call).unwrap();
    let neha::surface::CommandCall::McpSignInStart(arguments) = call else {
        unreachable!()
    };
    super::super::mcp_sign_in_start(
        &context.mcp_env(),
        account,
        Id::new(),
        fingerprint,
        arguments,
    )
    .await
}

#[tokio::test]
async fn info_reports_a_client_metadata_server_ready_on_a_public_https_origin() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let discovery = cimd_discovery_server(false).await;
    let server = connect_space_server(&space, admin.id, &discovery.url).await;
    let context = public_https_context(&space);

    let answer = info_with(&context, &admin, server).await.unwrap();

    assert!(!answer.registration_supported);
    assert!(
        answer.client_id_metadata_document_supported,
        "the answer reports the authorization metadata's CIMD capability"
    );
    assert_eq!(
        serde_json::to_value(&answer).unwrap()["client_id_metadata_document_supported"],
        serde_json::json!(true)
    );
    assert!(
        answer.sign_in_ready,
        "a CIMD server needs no configured client"
    );
    assert_eq!(answer.reason, None);
    assert_eq!(answer.oauth_client, None);
    assert_eq!(
        answer.redirect_uri,
        format!(
            "https://space.example/api/mcp/signin/{}/callback",
            crate::oauth::issuer_key(&discovery.base)
        )
    );
}

#[tokio::test]
async fn info_requires_a_client_for_a_client_metadata_server_on_a_loopback_origin() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let discovery = cimd_discovery_server(false).await;
    let server = connect_space_server(&space, admin.id, &discovery.url).await;
    let context = space.context();

    let answer = info_with(&context, &admin, server).await.unwrap();

    assert!(!answer.registration_supported);
    assert!(answer.client_id_metadata_document_supported);
    assert!(
        !answer.sign_in_ready,
        "a loopback origin cannot be fetched by the authorization server"
    );
    assert_eq!(answer.reason, Some(McpOAuthInfoReason::ClientRequired));
}

#[tokio::test]
async fn a_sign_in_uses_a_client_metadata_document_when_the_server_registers_no_clients() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let discovery = cimd_discovery_server(false).await;
    let context = public_https_context(&space);

    start_sign_in(
        &context,
        &admin,
        neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(discovery.url.clone()),
            scope: None,
            redirect_uri: None,
        },
    )
    .await
    .unwrap();

    let key = crate::oauth::issuer_key(&discovery.base);
    let signins = space.plane.signins.lock().await;
    let pending = signins.values().next().expect("the sign-in is pending");
    assert_eq!(pending.origin, "https://space.example");
    assert_eq!(
        pending.plan.client_id,
        format!("https://space.example/.well-known/neha-oauth-client/{key}.json")
    );
    assert_eq!(
        pending.plan.redirect_uri,
        format!("https://space.example/api/mcp/signin/{key}/callback")
    );
    assert_eq!(pending.plan.client_secret, None);
    assert_eq!(
        pending.plan.client_source,
        crate::secrets::OAuthClientSource::Dynamic
    );
    let query: std::collections::HashMap<_, _> = pending.plan.authorize_url.query_pairs().collect();
    assert_eq!(query["client_id"], pending.plan.client_id);
    assert_eq!(query["redirect_uri"], pending.plan.redirect_uri);
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["resource"], pending.plan.resource);
    assert!(
        discovery
            .registrations
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0,
        "a CIMD sign-in makes no registration request"
    );
}

#[tokio::test]
async fn dynamic_registration_is_preferred_when_the_server_also_supports_cimd() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let discovery = cimd_discovery_server(true).await;
    let context = public_https_context(&space);

    start_sign_in(
        &context,
        &admin,
        neha::surface::McpSignInStart {
            server: None,
            name: Some("docs".to_owned()),
            url: Some(discovery.url.clone()),
            scope: None,
            redirect_uri: None,
        },
    )
    .await
    .unwrap();

    let signins = space.plane.signins.lock().await;
    let pending = signins.values().next().expect("the sign-in is pending");
    assert_eq!(pending.plan.client_id, "client-1");
    assert_eq!(
        discovery
            .registrations
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the registration endpoint is used when one exists"
    );
}

#[tokio::test]
async fn a_configured_space_client_wins_over_a_client_metadata_document() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let discovery = cimd_discovery_server(false).await;
    let server = connect_space_server(&space, admin.id, &discovery.url).await;
    set(
        &space,
        &admin,
        Id::new(),
        "set:cimd",
        server,
        "configured-client",
        None,
        Some("mail.read"),
    )
    .await
    .unwrap();
    let context = public_https_context(&space);

    start_sign_in(
        &context,
        &admin,
        neha::surface::McpSignInStart {
            server: Some(server),
            name: None,
            url: None,
            scope: None,
            redirect_uri: None,
        },
    )
    .await
    .unwrap();

    let signins = space.plane.signins.lock().await;
    let pending = signins.values().next().expect("the sign-in is pending");
    assert_eq!(pending.plan.client_id, "configured-client");
    assert!(
        discovery
            .registrations
            .load(std::sync::atomic::Ordering::SeqCst)
            == 0,
        "a configured client makes no registration request"
    );
}

#[tokio::test]
async fn a_client_metadata_sign_in_refuses_a_loopback_origin() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let discovery = cimd_discovery_server(false).await;
    let context = space.context();

    let error = refused(
        start_sign_in(
            &context,
            &admin,
            neha::surface::McpSignInStart {
                server: None,
                name: Some("docs".to_owned()),
                url: Some(discovery.url.clone()),
                scope: None,
                redirect_uri: None,
            },
        )
        .await,
    );

    assert_eq!(error.code(), ErrorCode::InvalidArgument, "{error}");
    assert!(
        error.message().contains("public HTTPS Space origin"),
        "the refusal explains why no client is available: {}",
        error.message()
    );
    assert!(
        space.plane.signins.lock().await.is_empty(),
        "a refused sign-in leaves no pending flow"
    );
}

#[tokio::test]
async fn a_member_override_keeps_other_slots_and_the_space_client_intact() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let alice = account(false);
    let bob = account(false);
    join_member(&space, &alice).await;
    join_member(&space, &bob).await;
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;

    // The Admin configures the Space's shared client.
    set_scoped(
        &space,
        &admin,
        Id::new(),
        "set:space",
        server,
        Some(neha::record::McpScope::Space),
        "space-client",
        Some("space-secret"),
        Some("mail.read"),
        None,
        None,
    )
    .await
    .unwrap();

    // Existing credentials for Alice, Bob, the Space slot, and the Admin's
    // static bearer token.
    let secrets = &space.plane.secrets;
    secrets
        .store_stored_mcp_credential(
            server,
            Some(alice.id),
            &oauth_credential("alice-token", crate::secrets::OAuthClientSource::Space),
        )
        .await
        .unwrap();
    secrets
        .store_stored_mcp_credential(
            server,
            Some(bob.id),
            &oauth_credential("bob-token", crate::secrets::OAuthClientSource::Space),
        )
        .await
        .unwrap();
    secrets
        .store_stored_mcp_credential(
            server,
            None,
            &oauth_credential("space-token", crate::secrets::OAuthClientSource::Space),
        )
        .await
        .unwrap();
    secrets
        .store_mcp_credential(server, Some(admin.id), "admin-static-token")
        .await
        .unwrap();

    // Alice sets her personal override: only her own OAuth token slot is
    // invalidated, never Bob's, the Space slot, or a static bearer.
    let configured = set_scoped(
        &space,
        &alice,
        Id::new(),
        "set:alice",
        server,
        Some(neha::record::McpScope::User),
        "alice-client",
        Some("alice-secret"),
        Some("read"),
        Some(neha::record::OAuthTokenAuthMethod::ClientSecretBasic),
        None,
    )
    .await
    .unwrap();
    let answer = result(&configured);
    assert_eq!(answer.client_scope, neha::record::McpScope::User);
    assert_eq!(answer.source, Some(McpOAuthClientSource::User));
    {
        let state = space.plane.state.read().unwrap();
        let view = state.mcp(server).unwrap();
        assert_eq!(
            view.oauth_client
                .as_ref()
                .map(|client| client.client_id.as_str()),
            Some("space-client")
        );
        assert_eq!(
            view.user_oauth_clients
                .get(&alice.id)
                .map(|client| (client.client_id.as_str(), client.source)),
            Some(("alice-client", McpOAuthClientSource::User))
        );
    }
    assert_eq!(
        secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap()
            .map(|client| client.secret),
        Some("space-secret".to_owned())
    );
    assert_eq!(
        secrets
            .mcp_oauth_client_secret(server, Some(alice.id))
            .await
            .unwrap()
            .map(|client| client.secret),
        Some("alice-secret".to_owned())
    );
    assert!(
        !secrets
            .has_mcp_credential(server, Some(alice.id))
            .await
            .unwrap(),
        "Alice's old OAuth token is dropped"
    );
    assert!(
        secrets
            .stored_mcp_credential(server, Some(bob.id))
            .await
            .unwrap()
            .is_some(),
        "Bob's token is untouched"
    );
    assert!(
        secrets
            .stored_mcp_credential(server, None)
            .await
            .unwrap()
            .is_some(),
        "the Space slot is untouched"
    );
    assert_eq!(
        secrets
            .mcp_credential(server, Some(admin.id))
            .await
            .unwrap()
            .as_deref(),
        Some("admin-static-token"),
        "a static bearer is untouched"
    );
    let events = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    let set_event = events
        .iter()
        .rev()
        .find(|event| event.kind == EventKind::McpOAuthClientSet)
        .expect("the personal override is recorded");
    assert_eq!(set_event.data["user"], json!(alice.id));
    assert_eq!(set_event.data["scope"], json!("user"));
    assert!(!set_event.data.to_string().contains("alice-secret"));

    // Bob omits --scope: a member defaults to their own override.
    let bob_set = set(
        &space,
        &bob,
        Id::new(),
        "set:bob",
        server,
        "bob-client",
        Some("bob-secret"),
        None,
    )
    .await
    .unwrap();
    assert_eq!(result(&bob_set).client_scope, neha::record::McpScope::User);
    assert_eq!(
        space
            .plane
            .state
            .read()
            .unwrap()
            .mcp(server)
            .unwrap()
            .user_oauth_clients
            .get(&bob.id)
            .map(|client| client.client_id.as_str()),
        Some("bob-client")
    );
    assert!(
        !secrets
            .has_mcp_credential(server, Some(bob.id))
            .await
            .unwrap()
    );

    // Re-store Bob's token to prove Alice's clear touches only Alice's slot.
    secrets
        .store_stored_mcp_credential(
            server,
            Some(bob.id),
            &oauth_credential("bob-token-2", crate::secrets::OAuthClientSource::User),
        )
        .await
        .unwrap();
    let cleared = clear_scoped(
        &space,
        &alice,
        Id::new(),
        "clear:alice",
        server,
        Some(neha::record::McpScope::User),
    )
    .await
    .unwrap();
    assert_eq!(result(&cleared).client_scope, neha::record::McpScope::User);
    {
        let state = space.plane.state.read().unwrap();
        let view = state.mcp(server).unwrap();
        assert!(!view.user_oauth_clients.contains_key(&alice.id));
        assert!(view.user_oauth_clients.contains_key(&bob.id));
        assert_eq!(
            view.oauth_client
                .as_ref()
                .map(|client| client.client_id.as_str()),
            Some("space-client")
        );
    }
    assert_eq!(
        secrets
            .mcp_oauth_client_secret(server, Some(alice.id))
            .await
            .unwrap(),
        None
    );
    assert!(
        secrets
            .mcp_oauth_client_secret(server, Some(bob.id))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        secrets
            .mcp_oauth_client_secret(server, None)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        secrets
            .stored_mcp_credential(server, Some(bob.id))
            .await
            .unwrap()
            .is_some(),
        "Alice's clear leaves Bob's personal session alone"
    );
    assert!(
        secrets
            .stored_mcp_credential(server, None)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        secrets
            .mcp_credential(server, Some(admin.id))
            .await
            .unwrap()
            .as_deref(),
        Some("admin-static-token")
    );
    let clear_event = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events
        .into_iter()
        .rev()
        .find(|event| event.kind == EventKind::McpOAuthClientCleared)
        .expect("the personal clear is recorded");
    assert_eq!(clear_event.data["user"], json!(alice.id));
    assert_eq!(clear_event.data["scope"], json!("user"));
}

#[tokio::test]
async fn replacing_or_clearing_a_space_client_keeps_personal_override_sessions() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let alice = account(false);
    let bob = account(false);
    join_member(&space, &alice).await;
    join_member(&space, &bob).await;
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    let secrets = &space.plane.secrets;
    set_scoped(
        &space,
        &admin,
        Id::new(),
        "set:space-a",
        server,
        Some(neha::record::McpScope::Space),
        "space-client-a",
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    let seed = || async {
        secrets
            .store_stored_mcp_credential(
                server,
                Some(alice.id),
                &oauth_credential("alice-personal", crate::secrets::OAuthClientSource::User),
            )
            .await
            .unwrap();
        secrets
            .store_stored_mcp_credential(
                server,
                Some(bob.id),
                &oauth_credential("bob-space", crate::secrets::OAuthClientSource::Space),
            )
            .await
            .unwrap();
        secrets
            .store_stored_mcp_credential(
                server,
                None,
                &oauth_credential("space-shared", crate::secrets::OAuthClientSource::Space),
            )
            .await
            .unwrap();
        secrets
            .store_mcp_credential(server, Some(admin.id), "admin-static")
            .await
            .unwrap();
    };
    seed().await;

    // Replacing the Space client drops only credentials issued to the Space
    // client; Alice's personal-app session survives.
    set_scoped(
        &space,
        &admin,
        Id::new(),
        "set:space-b",
        server,
        Some(neha::record::McpScope::Space),
        "space-client-b",
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        secrets
            .stored_mcp_credential(server, Some(alice.id))
            .await
            .unwrap()
            .as_ref()
            .map(|credential| credential.bearer()),
        Some("alice-personal")
    );
    assert!(
        !secrets
            .has_mcp_credential(server, Some(bob.id))
            .await
            .unwrap()
    );
    assert!(!secrets.has_mcp_credential(server, None).await.unwrap());
    assert_eq!(
        secrets
            .mcp_credential(server, Some(admin.id))
            .await
            .unwrap()
            .as_deref(),
        Some("admin-static")
    );

    seed().await;
    // Clearing the Space client follows the same precise rule.
    clear_scoped(
        &space,
        &admin,
        Id::new(),
        "clear:space",
        server,
        Some(neha::record::McpScope::Space),
    )
    .await
    .unwrap();
    assert_eq!(
        secrets
            .stored_mcp_credential(server, Some(alice.id))
            .await
            .unwrap()
            .as_ref()
            .map(|credential| credential.bearer()),
        Some("alice-personal")
    );
    assert!(
        !secrets
            .has_mcp_credential(server, Some(bob.id))
            .await
            .unwrap()
    );
    assert!(!secrets.has_mcp_credential(server, None).await.unwrap());
    assert_eq!(
        secrets
            .mcp_credential(server, Some(admin.id))
            .await
            .unwrap()
            .as_deref(),
        Some("admin-static")
    );
}

#[tokio::test]
async fn a_space_scope_sign_in_writes_only_the_callers_personal_slot() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let member = account(false);
    join_member(&space, &member).await;
    let discovery = discovery_server(false).await;
    let server = connect_space_server(&space, admin.id, &discovery.url).await;
    set_scoped(
        &space,
        &admin,
        Id::new(),
        "set:space",
        server,
        Some(neha::record::McpScope::Space),
        "space-client",
        Some("space-secret"),
        Some("mail.read"),
        None,
        None,
    )
    .await
    .unwrap();
    set_scoped(
        &space,
        &admin,
        Id::new(),
        "set:admin-personal",
        server,
        Some(neha::record::McpScope::User),
        "admin-personal",
        Some("admin-secret"),
        Some("mail.read"),
        None,
        None,
    )
    .await
    .unwrap();

    let context = space.context();
    // An older client may still request Space scope on an existing Space
    // server. The sign-in is forced onto the caller's personal slot and
    // resolves the personal override first; the retired Space credential slot
    // is never written.
    let started = start_sign_in(
        &context,
        &admin,
        neha::surface::McpSignInStart {
            server: Some(server),
            name: None,
            url: None,
            scope: Some(neha::record::McpScope::Space),
            redirect_uri: None,
        },
    )
    .await
    .unwrap();
    let sign_in: Id = serde_json::from_value(started.result["sign_in"].clone()).unwrap();
    let pending = {
        let mut signins = space.plane.signins.lock().await;
        let pending = signins.get_mut(&sign_in).expect("the sign-in is pending");
        assert_eq!(pending.scope, neha::record::McpScope::User);
        assert_eq!(pending.plan.client_id, "admin-personal");
        assert_eq!(
            pending.plan.client_source,
            crate::secrets::OAuthClientSource::User
        );
        assert_eq!(pending.plan.client_secret.as_deref(), Some("admin-secret"));
        assert_eq!(
            pending
                .plan
                .space_client
                .as_ref()
                .map(|client| client.source),
            Some(crate::secrets::OAuthClientSource::User)
        );
        pending.begin_exchange(sign_in)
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
    super::super::complete_sign_in(
        writes,
        &pending,
        &crate::oauth::OAuthTokenResponse {
            access_token: "personal-token".to_owned(),
            refresh_token: None,
            expires_in: Some(3600),
            scope: None,
        },
    )
    .await
    .unwrap();
    let stored = space
        .plane
        .secrets
        .stored_mcp_credential(server, Some(admin.id))
        .await
        .unwrap()
        .expect("the Admin's personal slot holds the credential");
    assert_eq!(stored.bearer(), "personal-token");
    assert!(
        !space
            .plane
            .secrets
            .has_mcp_credential(server, None)
            .await
            .unwrap(),
        "the retired Space credential slot stays empty"
    );

    // A member without an override falls back to the Space client; with an
    // override their personal sign-in uses it, and the info answer still names
    // both the personal and the underlying Space client.
    let member_before = info(&space, &member, server).await.unwrap();
    assert_eq!(
        member_before
            .oauth_client
            .as_ref()
            .map(|client| (client.client_id.as_str(), client.source)),
        Some(("space-client", McpOAuthClientSource::Space))
    );
    assert_eq!(
        member_before
            .space_oauth_client
            .as_ref()
            .map(|client| client.client_id.as_str()),
        Some("space-client")
    );
    set_scoped(
        &space,
        &member,
        Id::new(),
        "set:member-personal",
        server,
        Some(neha::record::McpScope::User),
        "member-client",
        None,
        Some("mail.read"),
        Some(neha::record::OAuthTokenAuthMethod::None),
        None,
    )
    .await
    .unwrap();
    start_sign_in(
        &context,
        &member,
        neha::surface::McpSignInStart {
            server: Some(server),
            name: None,
            url: None,
            scope: None,
            redirect_uri: None,
        },
    )
    .await
    .unwrap();
    {
        let signins = space.plane.signins.lock().await;
        let pending = signins
            .values()
            .find(|pending| pending.account == member.id)
            .expect("the member sign-in is pending");
        assert_eq!(pending.plan.client_id, "member-client");
        assert_eq!(
            pending.plan.client_source,
            crate::secrets::OAuthClientSource::User
        );
        assert_eq!(pending.plan.client_secret, None);
    }
    let member_after = info(&space, &member, server).await.unwrap();
    assert_eq!(
        member_after
            .oauth_client
            .as_ref()
            .map(|client| (client.client_id.as_str(), client.source)),
        Some(("member-client", McpOAuthClientSource::User))
    );
    assert_eq!(
        member_after
            .space_oauth_client
            .as_ref()
            .map(|client| (client.client_id.as_str(), client.source)),
        Some(("space-client", McpOAuthClientSource::Space))
    );
    let admin_info = info(&space, &admin, server).await.unwrap();
    assert_eq!(
        admin_info
            .oauth_client
            .as_ref()
            .map(|client| client.client_id.as_str()),
        Some("admin-personal")
    );
    assert_eq!(
        admin_info
            .space_oauth_client
            .as_ref()
            .map(|client| client.client_id.as_str()),
        Some("space-client")
    );
    assert!(admin_info.sign_in_ready);
}

#[tokio::test]
async fn a_member_clear_only_drops_their_own_oauth_client_session() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let alice = account(false);
    let bob = account(false);
    join_member(&space, &alice).await;
    join_member(&space, &bob).await;
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    let secrets = &space.plane.secrets;

    // Without a personal override, clearing is idempotent and leaves a Space,
    // Deployment, or DCR session in the personal slot untouched.
    for (source, token) in [
        (
            crate::secrets::OAuthClientSource::Space,
            "alice-space-session",
        ),
        (
            crate::secrets::OAuthClientSource::Deployment,
            "alice-deployment-session",
        ),
        (
            crate::secrets::OAuthClientSource::Dynamic,
            "alice-dcr-session",
        ),
    ] {
        secrets
            .store_stored_mcp_credential(server, Some(alice.id), &oauth_credential(token, source))
            .await
            .unwrap();
        clear_scoped(
            &space,
            &alice,
            Id::new(),
            &format!("clear-no-override-{token}"),
            server,
            Some(neha::record::McpScope::User),
        )
        .await
        .unwrap();
        let stored = secrets
            .stored_mcp_credential(server, Some(alice.id))
            .await
            .unwrap()
            .expect("the existing session stays in place");
        assert_eq!(
            stored.bearer(),
            token,
            "clearing with no override must keep a {source:?} session"
        );
    }

    // With a personal override and a User-sourced token, clear drops both.
    set_scoped(
        &space,
        &alice,
        Id::new(),
        "set-alice-override",
        server,
        Some(neha::record::McpScope::User),
        "alice-client",
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    secrets
        .store_stored_mcp_credential(
            server,
            Some(alice.id),
            &oauth_credential("alice-personal", crate::secrets::OAuthClientSource::User),
        )
        .await
        .unwrap();
    clear_scoped(
        &space,
        &alice,
        Id::new(),
        "clear-alice-override",
        server,
        Some(neha::record::McpScope::User),
    )
    .await
    .unwrap();
    assert!(
        secrets
            .stored_mcp_credential(server, Some(alice.id))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !space
            .plane
            .state
            .read()
            .unwrap()
            .mcp(server)
            .unwrap()
            .user_oauth_clients
            .contains_key(&alice.id)
    );

    // A static bearer token is never touched by personal set or clear.
    secrets
        .store_mcp_credential(server, Some(bob.id), "bob-static")
        .await
        .unwrap();
    set_scoped(
        &space,
        &bob,
        Id::new(),
        "set-bob-override",
        server,
        Some(neha::record::McpScope::User),
        "bob-client",
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    clear_scoped(
        &space,
        &bob,
        Id::new(),
        "clear-bob-override",
        server,
        Some(neha::record::McpScope::User),
    )
    .await
    .unwrap();
    assert_eq!(
        secrets
            .mcp_credential(server, Some(bob.id))
            .await
            .unwrap()
            .as_deref(),
        Some("bob-static")
    );
}

#[tokio::test]
async fn a_departing_member_loses_personal_oauth_override_and_client_secret() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let alice = account(false);
    let bob = account(false);
    join_member(&space, &admin).await;
    join_member(&space, &alice).await;
    join_member(&space, &bob).await;
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    let secrets = &space.plane.secrets;

    for (account, client_id, secret) in [
        (&alice, "alice-client", "alice-secret"),
        (&bob, "bob-client", "bob-secret"),
    ] {
        set_scoped(
            &space,
            account,
            Id::new(),
            &format!("set:{client_id}"),
            server,
            Some(neha::record::McpScope::User),
            client_id,
            Some(secret),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    }
    secrets
        .store_stored_mcp_credential(
            server,
            Some(alice.id),
            &oauth_credential("alice-token", crate::secrets::OAuthClientSource::User),
        )
        .await
        .unwrap();

    crate::commands::member_leave::remove_account(
        space.plane.as_ref(),
        &space.run_deps_arc(),
        &alice,
        1,
    )
    .await
    .unwrap();

    {
        let state = space.plane.state.read().unwrap();
        assert!(!state.users.contains_key(&alice.id));
        let view = state.mcp(server).expect("the Space server survives");
        assert!(!view.user_oauth_clients.contains_key(&alice.id));
        assert!(view.user_oauth_clients.contains_key(&bob.id));
    }
    assert!(
        secrets
            .mcp_oauth_client_secret(server, Some(alice.id))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        secrets
            .mcp_oauth_client_secret(server, Some(bob.id))
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        secrets
            .stored_mcp_credential(server, Some(alice.id))
            .await
            .unwrap()
            .is_none()
    );
    let events = space
        .plane
        .store
        .reader()
        .events_from(Seq::ZERO, 100)
        .await
        .unwrap()
        .events;
    assert!(events.iter().any(|event| {
        event.kind == EventKind::McpOAuthClientCleared
            && event.data["server"] == json!(server)
            && event.data["user"] == json!(alice.id)
            && event.data["scope"] == json!("user")
    }));
}

#[tokio::test]
async fn a_corrupt_member_token_slot_does_not_block_space_client_rotation() {
    let space = TestSpace::open().await;
    let admin = account(true);
    let alice = account(false);
    let bob = account(false);
    join_member(&space, &alice).await;
    join_member(&space, &bob).await;
    let server = connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;
    let secrets = &space.plane.secrets;
    set_scoped(
        &space,
        &admin,
        Id::new(),
        "set:space-a",
        server,
        Some(neha::record::McpScope::Space),
        "space-a",
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    secrets
        .store_stored_mcp_credential(
            server,
            Some(bob.id),
            &oauth_credential("bob-space", crate::secrets::OAuthClientSource::Space),
        )
        .await
        .unwrap();
    secrets
        .store_stored_mcp_credential(
            server,
            Some(alice.id),
            &oauth_credential("alice-space", crate::secrets::OAuthClientSource::Space),
        )
        .await
        .unwrap();
    space
        .corrupt_secret(&crate::secrets::mcp_oauth_token_name(
            server,
            Some(alice.id),
        ))
        .await;

    set_scoped(
        &space,
        &admin,
        Id::new(),
        "set:space-b",
        server,
        Some(neha::record::McpScope::Space),
        "space-b",
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert!(
        !secrets
            .has_mcp_credential(server, Some(bob.id))
            .await
            .unwrap()
    );
    assert!(matches!(
        secrets.stored_mcp_credential(server, Some(alice.id)).await,
        Err(crate::secrets::SecretsError::Corrupt)
    ));

    secrets
        .store_stored_mcp_credential(
            server,
            Some(bob.id),
            &oauth_credential("bob-space-2", crate::secrets::OAuthClientSource::Space),
        )
        .await
        .unwrap();
    clear_scoped(
        &space,
        &admin,
        Id::new(),
        "clear:space",
        server,
        Some(neha::record::McpScope::Space),
    )
    .await
    .unwrap();
    assert!(
        !secrets
            .has_mcp_credential(server, Some(bob.id))
            .await
            .unwrap()
    );
}
