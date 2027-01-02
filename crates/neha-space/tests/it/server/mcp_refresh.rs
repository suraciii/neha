//! A remote MCP server whose OAuth credential refreshes without the User.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use neha::record::OAuthTokenAuthMethod;
use neha_space::secrets::{OAuthCredential, StoredMcpCredential};
use serde_json::{Value, json};

use super::*;

/// One fake remote server and the authorization server that issued its token.
pub(super) struct RefreshLandscape {
    pub(super) mcp_url: String,
    pub(super) issuer: String,
    /// The token requests the authorization server read, in arrival order.
    forms: Arc<Mutex<Vec<HashMap<String, String>>>>,
    /// The Authorization headers the MCP server read, in arrival order.
    authorizations: Arc<Mutex<Vec<String>>>,
    /// How many token requests arrived.
    pub(super) token_calls: Arc<AtomicUsize>,
    mcp_task: tokio::task::JoinHandle<()>,
    as_task: tokio::task::JoinHandle<()>,
}

impl RefreshLandscape {
    pub(super) fn token_forms(&self) -> Vec<HashMap<String, String>> {
        self.forms.lock().unwrap().clone()
    }

    pub(super) fn authorizations(&self) -> Vec<String> {
        self.authorizations.lock().unwrap().clone()
    }
}

impl Drop for RefreshLandscape {
    fn drop(&mut self) {
        self.mcp_task.abort();
        self.as_task.abort();
    }
}

/// Runs a remote MCP server that accepts `seed-token` and `access-2`, plus an
/// authorization server that refreshes `refresh-1` into `access-2`.
///
/// With `revoke`, the token endpoint answers `invalid_grant` instead, the way a
/// person revoking access at the provider does.
async fn fake_refresh_landscape(revoke: bool) -> RefreshLandscape {
    fake_refresh_landscape_with_tools(revoke, Vec::new()).await
}

/// Runs the same landscape with a tool catalog the MCP server answers.
pub(super) async fn fake_refresh_landscape_with_tools(
    revoke: bool,
    tools: Vec<Value>,
) -> RefreshLandscape {
    let mcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_url = format!("http://{}", mcp_listener.local_addr().unwrap());
    let as_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", as_listener.local_addr().unwrap());
    let forms = Arc::new(Mutex::new(Vec::new()));
    let authorizations = Arc::new(Mutex::new(Vec::new()));
    let token_calls = Arc::new(AtomicUsize::new(0));
    let challenge =
        format!("Bearer resource_metadata=\"{issuer}/.well-known/oauth-protected-resource\"");
    let tools = Arc::new(tools);

    let seen = authorizations.clone();
    let mcp_app = Router::new().route(
        "/",
        post(move |headers: HeaderMap, body: Bytes| {
            let seen = seen.clone();
            let challenge = challenge.clone();
            let tools = tools.clone();
            async move {
                let authorization = headers
                    .get(AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                seen.lock().unwrap().push(authorization.clone());
                if authorization != "Bearer seed-token" && authorization != "Bearer access-2" {
                    return Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .header(WWW_AUTHENTICATE, challenge)
                        .body(Body::empty())
                        .unwrap();
                }
                let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                if message["method"] == "notifications/initialized" {
                    return Response::builder()
                        .status(StatusCode::ACCEPTED)
                        .body(Body::empty())
                        .unwrap();
                }
                let result = match message["method"].as_str() {
                    Some("initialize") => json!({
                        "protocolVersion": neha_space::mcp::PROTOCOL_VERSION,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "mail", "version": "1"},
                    }),
                    Some("tools/list") => json!({"tools": &*tools}),
                    Some("tools/call") => {
                        json!({"content": [{"type": "text", "text": "mail answer"}]})
                    }
                    _ => json!({}),
                };
                Response::builder()
                    .header(CONTENT_TYPE, "application/json")
                    .header("mcp-session-id", "session-refresh")
                    .body(Body::from(
                        json!({"jsonrpc": "2.0", "id": message["id"], "result": result})
                            .to_string(),
                    ))
                    .unwrap()
            }
        }),
    );

    let metadata_resource = mcp_url.clone();
    let metadata_issuer = issuer.clone();
    let document_issuer = issuer.clone();
    let seen_forms = forms.clone();
    let counted = token_calls.clone();
    let as_app = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(move || {
                let resource = metadata_resource.clone();
                let issuer = metadata_issuer.clone();
                async move {
                    axum::Json(json!({
                        "resource": resource,
                        "authorization_servers": [issuer],
                    }))
                }
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(move || {
                let issuer = document_issuer.clone();
                async move {
                    axum::Json(json!({
                        "issuer": issuer,
                        "authorization_endpoint": format!("{issuer}/authorize"),
                        "token_endpoint": format!("{issuer}/token"),
                        "registration_endpoint": format!("{issuer}/register"),
                        "code_challenge_methods_supported": ["S256"],
                        "scopes_supported": ["mail", "offline_access"],
                    }))
                }
            }),
        )
        .route(
            "/register",
            post(|| async {
                axum::Json(json!({
                    "client_id": "test-client",
                    "token_endpoint_auth_method": "none",
                }))
            }),
        )
        .route(
            "/token",
            post(move |body: Bytes| {
                let forms = seen_forms.clone();
                let calls = counted.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let text = String::from_utf8_lossy(&body);
                    let form: HashMap<String, String> = text
                        .split('&')
                        .filter_map(|pair| pair.split_once('='))
                        .map(|(name, value)| (form_decode(name), form_decode(value)))
                        .collect();
                    forms.lock().unwrap().push(form.clone());
                    if revoke {
                        return Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .header(CONTENT_TYPE, "application/json")
                            .body(Body::from(json!({"error": "invalid_grant"}).to_string()))
                            .unwrap();
                    }
                    let answer = match form.get("grant_type").map(String::as_str) {
                        Some("authorization_code") => json!({
                            "access_token": "access-1",
                            "refresh_token": "refresh-1",
                            "expires_in": 0,
                            "token_type": "Bearer",
                        }),
                        Some("refresh_token")
                            if form.get("refresh_token").map(String::as_str)
                                == Some("refresh-1") =>
                        {
                            json!({
                                "access_token": "access-2",
                                "refresh_token": "refresh-2",
                                "expires_in": 3600,
                                "token_type": "Bearer",
                            })
                        }
                        _ => {
                            return Response::builder()
                                .status(StatusCode::BAD_REQUEST)
                                .header(CONTENT_TYPE, "application/json")
                                .body(Body::from(json!({"error": "invalid_grant"}).to_string()))
                                .unwrap();
                        }
                    };
                    Response::builder()
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(answer.to_string()))
                        .unwrap()
                }
            }),
        )
        .route("/authorize", get(|| async { "authorize" }));

    let mcp_task = tokio::spawn(async move {
        let _ = axum::serve(mcp_listener, mcp_app).await;
    });
    let as_task = tokio::spawn(async move {
        let _ = axum::serve(as_listener, as_app).await;
    });

    RefreshLandscape {
        mcp_url,
        issuer,
        forms,
        authorizations,
        token_calls,
        mcp_task,
        as_task,
    }
}

/// Stores an expiring OAuth credential in a server's acting User slot.
pub(super) async fn store_expired_credential(
    running: &Running,
    server: Id,
    account: Id,
    landscape: &RefreshLandscape,
) -> StoredMcpCredential {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let now = i64::try_from(now).unwrap();
    let credential = OAuthCredential {
        v: 1,
        authorization: Id::new(),
        client_source: neha_space::secrets::OAuthClientSource::Dynamic,
        access_token: "access-1".to_owned(),
        refresh_token: Some("refresh-1".to_owned()),
        expires_at: Some(now - 60),
        token_endpoint: format!("{}/token", landscape.issuer),
        client_id: "test-client".to_owned(),
        resource: landscape.mcp_url.clone(),
        send_resource: true,
        scope: Some("mail".to_owned()),
        auth_method: OAuthTokenAuthMethod::None,
        refresh_failed: false,
    };
    let stored = StoredMcpCredential::OAuth(credential);
    running
        .test_fields()
        .secrets
        .store_stored_mcp_credential(server, Some(account), &stored)
        .await
        .unwrap();
    stored
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_oauth_credential_refreshes_before_the_list_probe() {
    let landscape = fake_refresh_landscape(false).await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let account: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut socket = open_socket(&running, token).await;
    // The server first enters the Space with a static token, which the fake
    // server accepts for the registration probe.
    let server = add_mcp_server(&mut socket, "mail", &landscape.mcp_url, Some("seed-token")).await;
    store_expired_credential(&running, server, account, &landscape).await;

    let listed = command(&mut socket, Id::new(), CommandCall::McpList).await;
    let row = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["server"] == json!(server))
        .expect("the list holds the server");
    assert_eq!(row["connected"], json!(true));
    assert_eq!(row["credential"], json!("user"));

    let refresh = landscape
        .token_forms()
        .into_iter()
        .find(|form| form.get("grant_type").map(String::as_str) == Some("refresh_token"))
        .expect("the expired credential refreshed before the probe");
    assert_eq!(
        refresh.get("client_id").map(String::as_str),
        Some("test-client")
    );
    assert_eq!(
        refresh.get("refresh_token").map(String::as_str),
        Some("refresh-1")
    );
    assert_eq!(
        refresh.get("resource").map(String::as_str),
        Some(landscape.mcp_url.as_str())
    );
    assert!(
        landscape
            .authorizations()
            .iter()
            .any(|header| header == "Bearer access-2"),
        "the probe carried the refreshed access token"
    );

    let stored = running
        .test_fields()
        .secrets
        .stored_mcp_credential(server, Some(account))
        .await
        .unwrap()
        .unwrap();
    let oauth = stored.oauth().expect("the slot holds the OAuth envelope");
    assert_eq!(oauth.access_token, "access-2");
    assert_eq!(oauth.refresh_token.as_deref(), Some("refresh-2"));
    assert!(!oauth.refresh_failed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_refresh_is_visible_once_and_not_retried() {
    let landscape = fake_refresh_landscape(true).await;
    let (_dir, running, invite) = running().await;
    let session = join(&running, &invite, "Ada", "correct horse battery").await;
    let token = session["token"].as_str().unwrap();
    let account: Id = serde_json::from_value(session["account"]["id"].clone()).unwrap();
    let mut socket = open_socket(&running, token).await;
    let server = add_mcp_server(&mut socket, "mail", &landscape.mcp_url, Some("seed-token")).await;
    store_expired_credential(&running, server, account, &landscape).await;

    for _ in 0..2 {
        let listed = command(&mut socket, Id::new(), CommandCall::McpList).await;
        let row = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["server"] == json!(server))
            .expect("the list holds the server");
        assert_eq!(row["connected"], json!(false));
        assert_eq!(row["reason"], json!("auth_required"));
    }
    assert_eq!(
        landscape.token_calls.load(Ordering::SeqCst),
        1,
        "a refused refresh is not retried on the next probe"
    );
    let stored = running
        .test_fields()
        .secrets
        .stored_mcp_credential(server, Some(account))
        .await
        .unwrap()
        .unwrap();
    assert!(
        stored.oauth().unwrap().refresh_failed,
        "the refused refresh is recorded so later calls stop retrying"
    );
}
