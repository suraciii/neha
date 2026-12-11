//! The preconfigured OAuth client commands.

use super::super::responses::{
    McpOAuthClientResult, McpOAuthClientSource, McpOAuthInfoReason, McpOAuthInfoResult,
};
use super::super::*;
use super::test_support::*;
use neha::surface::VaultSecret;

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
    let context = space.context();
    super::super::oauth_client::mcp_oauth_client_set(
        CommandEnvelope {
            context: &context,
            account,
            command_id: command,
            fingerprint: fingerprint.to_owned(),
        },
        server,
        client_id.to_owned(),
        client_secret.map(|secret| VaultSecret::from(secret.to_owned())),
        scopes.map(str::to_owned),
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
    let context = space.context();
    super::super::oauth_client::mcp_oauth_client_clear(
        CommandEnvelope {
            context: &context,
            account,
            command_id: command,
            fingerprint: fingerprint.to_owned(),
        },
        server,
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
            view.source,
            crate::state::McpOAuthClientSource::Space,
            "only the Space's own configuration is projected"
        );
    }
    assert_eq!(
        space
            .plane
            .secrets
            .mcp_oauth_client_secret(server)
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
            .mcp_oauth_client_secret(server)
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
            .mcp_oauth_client_secret(server)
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
            .mcp_oauth_client_secret(server)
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
        .plane
        .store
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
            .mcp_oauth_client_secret(server)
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
    let space_server =
        connect_space_server(&space, admin.id, "https://gmail.example.com/mcp").await;

    // A Member cannot configure the Space's client.
    let cursor = space.plane.store.last_seq().await.unwrap();
    let forbidden = refused(
        set(
            &space,
            &member,
            Id::new(),
            "member-set",
            space_server,
            "client-1",
            None,
            None,
        )
        .await,
    );
    assert_eq!(forbidden.code(), ErrorCode::Forbidden);
    assert_eq!(space.plane.store.last_seq().await.unwrap(), cursor);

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
            .mcp_oauth_client_secret(server)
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
    let refused_clear = refused(clear(&space, &member, Id::new(), "clear:member", server).await);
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
            None,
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
        .stored_mcp_credential(server, None)
        .await
        .unwrap()
        .expect("clearing no configuration leaves the issued credential");
    assert_eq!(stored.bearer(), "dcr-token");
}
