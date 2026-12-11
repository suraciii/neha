use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode, header::CONTENT_TYPE};
use axum::response::Response;
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::record::OAuthTokenAuthMethod;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::net::TcpListener;

use super::{
    MAX_REGISTRATIONS, OAuthClient, OAuthClientChoice, OAuthError, OAuthTokenResponse,
    RegistrationCache, SignInPlan, issuer_key,
};
use crate::secrets::OAuthCredential;

/// The redirect base every test signs in with.
const REDIRECT_BASE: &str = "http://127.0.0.1:41111";

/// The headers a package configures when a test configures none.
fn headers() -> BTreeMap<String, String> {
    BTreeMap::new()
}

/// The redirect URI one issuer's flow returns to.
///
/// The formula is repeated here rather than read from the implementation,
/// so the test proves the planned URI rather than restating it.
fn expected_redirect_for(redirect_base: &str, issuer: &str) -> String {
    format!(
        "{}/{}/callback",
        redirect_base.trim_end_matches('/'),
        issuer_key(issuer)
    )
}

/// How the fake token endpoint answers.
#[derive(Clone, Copy)]
enum TokenAnswer {
    /// A bearer answer.
    Bearer,
    /// A bearer answer that rotates the refresh token and names a lifetime.
    Detailed,
    /// A token type that is not bearer.
    NotBearer,
    /// A bearer answer that names no access token.
    NoAccessToken,
    /// An OAuth error answer that carries provider text.
    Error { code: &'static str },
    /// A server error: temporary, not a refusal.
    ServerError,
}

/// How the fake registration endpoint answers.
#[derive(Clone, Copy)]
enum Registration {
    /// A public client registered for the requested redirect URI.
    Public,
    /// A public client that names another redirect URI.
    OtherRedirectUri,
    /// A registration that names no redirect URI.
    NoRedirectUri,
    /// A public client that authenticates with a secret.
    OtherAuthMethod,
    /// A client that needs a secret.
    Confidential,
    /// No registration endpoint at all.
    Unsupported,
}

/// One fake MCP server and authorization server deployment.
struct Fake {
    /// The deployment's origin.
    base: String,
    /// The `WWW-Authenticate` challenge the MCP server answers with.
    challenge: String,
    /// The `resource` the protected resource metadata names.
    resource: String,
    /// The `issuer` the authorization server metadata names.
    issuer: String,
    /// The issuer the RFC 8414 document names, when it differs.
    rfc8414_issuer: Option<String>,
    /// A raw body the RFC 8414 address answers with, when it is not JSON.
    rfc8414_body: Option<String>,
    /// The authorization servers the protected resource metadata names.
    authorization_servers: Vec<String>,
    /// The scopes the protected resource metadata names.
    scopes: Vec<String>,
    /// The scopes the authorization server metadata names.
    server_scopes: Vec<String>,
    /// The code challenge methods the authorization server metadata names.
    pkce_methods: Vec<String>,
    /// The `authorization_response_iss_parameter_supported` value the
    /// authorization server metadata names, when it names one.
    iss_parameter_supported: Option<Value>,
    /// How the registration endpoint answers.
    registration: Registration,
    /// How the token endpoint answers.
    token: TokenAnswer,
    /// Whether the RFC 8414 metadata is served.
    rfc8414: bool,
    /// Whether the OpenID configuration is served.
    openid: bool,
    /// The `initialize` requests that arrived.
    initialize: Mutex<Vec<(HeaderMap, Value)>>,
    /// The client registration requests that arrived.
    registrations: Mutex<Vec<Value>>,
    /// The token requests that arrived.
    token_requests: Mutex<Vec<(HeaderMap, HashMap<String, String>)>>,
    /// How many protected resource metadata requests the challenge named.
    challenged_metadata: AtomicUsize,
    /// How many protected resource metadata requests the well-known URL
    /// named.
    well_known_metadata: AtomicUsize,
    /// How many OpenID configuration requests arrived.
    openid_fetches: AtomicUsize,
}

impl Fake {
    /// A deployment whose MCP server lives at `/mcp`.
    fn new(base: &str) -> Self {
        Self {
            base: base.to_owned(),
            challenge: format!("Bearer realm=\"fake\", resource_metadata=\"{base}/prm\""),
            resource: format!("{base}/mcp"),
            issuer: base.to_owned(),
            rfc8414_issuer: None,
            rfc8414_body: None,
            authorization_servers: vec![base.to_owned()],
            scopes: vec!["read".to_owned(), "write".to_owned()],
            server_scopes: Vec::new(),
            pkce_methods: vec!["S256".to_owned()],
            iss_parameter_supported: None,
            registration: Registration::Public,
            token: TokenAnswer::Bearer,
            rfc8414: true,
            openid: true,
            initialize: Mutex::new(Vec::new()),
            registrations: Mutex::new(Vec::new()),
            token_requests: Mutex::new(Vec::new()),
            challenged_metadata: AtomicUsize::new(0),
            well_known_metadata: AtomicUsize::new(0),
            openid_fetches: AtomicUsize::new(0),
        }
    }

    /// The authorization server metadata this deployment publishes.
    fn metadata(&self) -> Value {
        self.metadata_for(&self.issuer)
    }

    /// The authorization server metadata that names one issuer.
    fn metadata_for(&self, issuer: &str) -> Value {
        let mut metadata = json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{}/authorize", self.base),
            "token_endpoint": format!("{}/token", self.base),
            "code_challenge_methods_supported": self.pkce_methods.clone(),
        });
        if !matches!(self.registration, Registration::Unsupported) {
            metadata["registration_endpoint"] = Value::String(format!("{}/register", self.base));
        }
        if let Some(supported) = &self.iss_parameter_supported {
            metadata["authorization_response_iss_parameter_supported"] = supported.clone();
        }
        if !self.server_scopes.is_empty() {
            metadata["scopes_supported"] = json!(self.server_scopes);
        }
        metadata
    }
}

/// Answers one JSON document.
fn json_answer(value: &Value) -> Response {
    Response::builder()
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}

/// Answers one status without a body.
fn status_answer(status: StatusCode) -> Response {
    Response::builder()
        .status(status)
        .body(Body::empty())
        .unwrap()
}

/// Answers one body labelled JSON, without parsing it.
fn raw_answer(body: String) -> Response {
    Response::builder()
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap()
}

/// The fake MCP server's `initialize`: a challenge that names the metadata.
async fn challenged_initialize(
    State(fake): State<Arc<Fake>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    fake.initialize.lock().unwrap().push((headers, message));
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header("www-authenticate", fake.challenge.clone())
        .body(Body::empty())
        .unwrap()
}

/// The fake MCP server's `initialize`: a challenge that names no metadata.
async fn bare_initialize(State(_fake): State<Arc<Fake>>) -> Response {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header("www-authenticate", "Bearer")
        .body(Body::empty())
        .unwrap()
}

/// The fake MCP server's `initialize`: an anonymous handshake it accepts.
///
/// A server such as Google's Gmail MCP answers `initialize` and lists its
/// tools without a bearer, then refuses the tool calls themselves. Discovery
/// must still find the OAuth advertisement published at the well-known address.
async fn anonymous_initialize(State(_fake): State<Arc<Fake>>, body: Bytes) -> Response {
    let message: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    json_answer(&json!({
        "jsonrpc": "2.0",
        "id": message["id"],
        "result": {
            "protocolVersion": super::PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "anonymous", "version": "1"},
        },
    }))
}

/// The protected resource metadata the challenge names.
async fn challenged_metadata(State(fake): State<Arc<Fake>>) -> Response {
    fake.challenged_metadata.fetch_add(1, Ordering::SeqCst);
    json_answer(&protected_resource(&fake))
}

/// The protected resource metadata the RFC 9728 well-known URL names.
async fn well_known_metadata(State(fake): State<Arc<Fake>>) -> Response {
    fake.well_known_metadata.fetch_add(1, Ordering::SeqCst);
    json_answer(&protected_resource(&fake))
}

/// The protected resource metadata document for one deployment.
fn protected_resource(fake: &Fake) -> Value {
    json!({
        "resource": fake.resource.clone(),
        "authorization_servers": fake.authorization_servers.clone(),
        "scopes_supported": fake.scopes.clone(),
    })
}

/// The RFC 8414 authorization server metadata.
async fn authorization_server_metadata(State(fake): State<Arc<Fake>>) -> Response {
    if !fake.rfc8414 {
        return status_answer(StatusCode::NOT_FOUND);
    }
    if let Some(body) = &fake.rfc8414_body {
        return raw_answer(body.clone());
    }
    let issuer = fake.rfc8414_issuer.as_deref().unwrap_or(&fake.issuer);
    json_answer(&fake.metadata_for(issuer))
}

/// The OpenID Connect configuration.
async fn openid_configuration(State(fake): State<Arc<Fake>>) -> Response {
    fake.openid_fetches.fetch_add(1, Ordering::SeqCst);
    if !fake.openid {
        return status_answer(StatusCode::NOT_FOUND);
    }
    json_answer(&fake.metadata())
}

/// One tenant's MCP server `initialize`: a challenge that names the tenant's
/// protected resource metadata.
async fn tenant_initialize(State(fake): State<Arc<Fake>>, Path(tenant): Path<String>) -> Response {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(
            "www-authenticate",
            format!(
                "Bearer realm=\"fake\", resource_metadata=\"{}/tenants/{tenant}/prm\"",
                fake.base
            ),
        )
        .body(Body::empty())
        .unwrap()
}

/// One tenant's protected resource metadata.
async fn tenant_protected(State(fake): State<Arc<Fake>>, Path(tenant): Path<String>) -> Response {
    json_answer(&json!({
        "resource": format!("{}/tenants/{tenant}/mcp", fake.base),
        "authorization_servers": [format!("{}/tenants/{tenant}", fake.base)],
        "scopes_supported": ["read"],
    }))
}

/// One tenant's authorization server metadata.
///
/// The endpoint fields are the same for every tenant: these issuers share
/// one authorization server deployment but are distinct issuers.
async fn tenant_authorization_server_metadata(
    State(fake): State<Arc<Fake>>,
    Path(tenant): Path<String>,
) -> Response {
    json_answer(&json!({
        "issuer": format!("{}/tenants/{tenant}", fake.base),
        "authorization_endpoint": format!("{}/authorize", fake.base),
        "token_endpoint": format!("{}/token", fake.base),
        "registration_endpoint": format!("{}/register", fake.base),
        "code_challenge_methods_supported": ["S256"],
    }))
}

/// The dynamic client registration endpoint.
async fn register(State(fake): State<Arc<Fake>>, body: Bytes) -> Response {
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    // A faithful registration answers with the redirect URIs it was sent:
    // the issuer-bound callback the client planned.
    let redirect_uris = request.get("redirect_uris").cloned().unwrap_or(Value::Null);
    fake.registrations.lock().unwrap().push(request);
    match fake.registration {
        Registration::Public => json_answer(&json!({
            "client_id": "client-1",
            "redirect_uris": redirect_uris,
            "token_endpoint_auth_method": "none",
        })),
        Registration::OtherRedirectUri => json_answer(&json!({
            "client_id": "client-1",
            "redirect_uris": ["http://127.0.0.1:41112/other"],
            "token_endpoint_auth_method": "none",
        })),
        Registration::NoRedirectUri => json_answer(&json!({
            "client_id": "client-1",
            "token_endpoint_auth_method": "none",
        })),
        Registration::OtherAuthMethod => json_answer(&json!({
            "client_id": "client-1",
            "redirect_uris": redirect_uris,
            "token_endpoint_auth_method": "client_secret_basic",
        })),
        Registration::Confidential => json_answer(&json!({
            "client_id": "client-1",
            "redirect_uris": redirect_uris,
            "client_secret": "secret-1",
        })),
        Registration::Unsupported => status_answer(StatusCode::NOT_FOUND),
    }
}

/// The token endpoint.
async fn token(
    State(fake): State<Arc<Fake>>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    fake.token_requests.lock().unwrap().push((headers, form));
    match fake.token {
        TokenAnswer::Bearer => json_answer(&json!({
            "access_token": "access-1",
            "token_type": "Bearer",
        })),
        TokenAnswer::Detailed => json_answer(&json!({
            "access_token": "access-2",
            "refresh_token": "refresh-2",
            "expires_in": 3600,
            "scope": "read write",
            "token_type": "Bearer",
        })),
        TokenAnswer::NotBearer => json_answer(&json!({
            "access_token": "access-1",
            "token_type": "mac",
        })),
        TokenAnswer::NoAccessToken => json_answer(&json!({"token_type": "Bearer"})),
        TokenAnswer::Error { code: failure } => {
            let mut response = json_answer(&json!({
                "error": failure,
                // Provider text a client must never echo: a description
                // that reads like a secret, and a token-shaped value.
                "error_description": "secret code",
                "access_token": "secret-token",
            }));
            *response.status_mut() = StatusCode::BAD_REQUEST;
            response
        }
        TokenAnswer::ServerError => status_answer(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// Runs one fake MCP and authorization server deployment on a loopback
/// port.
async fn serve(build: impl FnOnce(&str) -> Fake) -> (String, Arc<Fake>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fake = Arc::new(build(&base));
    let app = Router::new()
        .route("/mcp", post(challenged_initialize))
        .route("/nochallenge", post(bare_initialize))
        .route("/no401", post(anonymous_initialize))
        .route("/prm", get(challenged_metadata))
        .route(
            "/.well-known/oauth-protected-resource/nochallenge",
            get(well_known_metadata),
        )
        .route(
            "/.well-known/oauth-protected-resource/no401",
            get(well_known_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server_metadata),
        )
        .route(
            "/.well-known/openid-configuration",
            get(openid_configuration),
        )
        .route("/tenants/{tenant}/mcp", post(tenant_initialize))
        .route("/tenants/{tenant}/prm", get(tenant_protected))
        .route(
            "/.well-known/oauth-authorization-server/tenants/{tenant}",
            get(tenant_authorization_server_metadata),
        )
        .route("/register", post(register))
        .route("/token", post(token))
        .with_state(fake.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (base, fake)
}

/// The query parameters of one URL.
fn parameters(url: &reqwest::Url) -> HashMap<String, String> {
    url.query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect()
}

/// The S256 challenge of one verifier, recomputed from the specification.
fn s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[tokio::test]
async fn begin_carries_pkce_the_resource_the_state_and_the_scope() {
    let (base, fake) = serve(Fake::new).await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(plan.token_endpoint.as_str(), format!("{base}/token"));
    assert_eq!(plan.client_id, "client-1");
    assert_eq!(
        plan.redirect_uri,
        expected_redirect_for(REDIRECT_BASE, &plan.issuer)
    );
    assert_eq!(plan.resource, format!("{base}/mcp"));
    assert_eq!(plan.issuer, base);
    assert_eq!(plan.state.len(), 43);
    assert_eq!(plan.code_verifier.len(), 43);
    assert_ne!(plan.state, plan.code_verifier);

    let query = parameters(&plan.authorize_url);
    assert_eq!(plan.authorize_url.path(), "/authorize");
    assert_eq!(query["response_type"], "code");
    assert_eq!(query["client_id"], "client-1");
    assert_eq!(query["redirect_uri"], plan.redirect_uri);
    assert_eq!(query["state"], plan.state);
    assert_eq!(query["code_challenge"], s256(&plan.code_verifier));
    assert_eq!(query["code_challenge"].len(), 43);
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["resource"], plan.resource);
    assert_eq!(query["scope"], "read write");

    let initialize = fake.initialize.lock().unwrap();
    assert_eq!(initialize.len(), 1);
    let (headers, message) = &initialize[0];
    assert_eq!(message["jsonrpc"], "2.0");
    assert_eq!(message["id"], 1);
    assert_eq!(message["method"], "initialize");
    assert_eq!(message["params"]["protocolVersion"], "2025-06-18");
    assert_eq!(message["params"]["capabilities"], json!({}));
    assert_eq!(
        message["params"]["clientInfo"],
        json!({"name": "neha", "version": "1"})
    );
    assert_eq!(
        headers.get(CONTENT_TYPE).unwrap().to_str().unwrap(),
        "application/json"
    );
    assert!(
        headers
            .get("accept")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/event-stream")
    );
    assert!(headers.get("authorization").is_none());

    let registrations = fake.registrations.lock().unwrap();
    assert_eq!(registrations.len(), 1);
    assert_eq!(
        registrations[0]["redirect_uris"],
        json!([plan.redirect_uri])
    );
    assert_eq!(registrations[0]["token_endpoint_auth_method"], "none");
    assert_eq!(
        registrations[0]["grant_types"],
        json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(registrations[0]["response_types"], json!(["code"]));
    assert_eq!(registrations[0]["client_name"], "Neha");
    assert_eq!(
        registrations[0]["scope"], "read write",
        "the registration names the scope the authorization request asks for"
    );
    assert_eq!(fake.challenged_metadata.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_shared_pool_keeps_registrations_and_nonces_per_client() {
    let (base, fake) = serve(Fake::new).await;
    let security = crate::config::SecurityPolicy::default();
    let http = Arc::new(super::build_http_client(security));
    let first = OAuthClient::with_http(Arc::clone(&http), security);
    let second = OAuthClient::with_http(Arc::clone(&http), security);
    assert!(Arc::ptr_eq(first.http_for_test(), second.http_for_test()));

    first
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    second
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    assert_eq!(
        fake.registrations.lock().unwrap().len(),
        2,
        "each OAuth client owns its registration cache"
    );

    let sign_in = neha::id::Id::new();
    first
        .remember_nonce(
            "shared-pool",
            sign_in,
            "first",
            std::time::Duration::from_secs(60),
        )
        .await
        .unwrap();
    second
        .remember_nonce(
            "shared-pool",
            sign_in,
            "second",
            std::time::Duration::from_secs(60),
        )
        .await
        .unwrap();
    assert_eq!(
        first.nonce("shared-pool", sign_in).await,
        Some("first".to_owned())
    );
    assert_eq!(
        second.nonce("shared-pool", sign_in).await,
        Some("second".to_owned())
    );
}

#[test]
fn issuer_key_is_stable_sixteen_lowercase_hex_and_distinguishes_issuers() {
    let issuer = "https://auth.example";
    let key = issuer_key(issuer);
    let digest: String = Sha256::digest(issuer.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    assert_eq!(key.as_str(), &digest[..16]);
    assert_eq!(key.len(), 16);
    assert!(
        key.bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{key} is not lowercase hexadecimal"
    );
    assert_eq!(key, issuer_key(issuer), "the key is stable");
    assert_ne!(
        key,
        issuer_key("https://auth.example/"),
        "a trailing slash names another issuer"
    );
    assert_ne!(key, issuer_key("https://auth.example:443"));
}

#[tokio::test]
async fn begin_appends_one_keyed_callback_segment_to_any_redirect_base() {
    let (base, _fake) = serve(Fake::new).await;
    let client = OAuthClient::new();
    for redirect_base in [
        REDIRECT_BASE.to_owned(),
        format!("{REDIRECT_BASE}/"),
        format!("{REDIRECT_BASE}/api/mcp/signin"),
        format!("{REDIRECT_BASE}/api/mcp/signin/"),
        "https://space.example/api/mcp/signin".to_owned(),
        "https://space.example/api/mcp/signin//".to_owned(),
    ] {
        let plan = client
            .begin(
                &format!("{base}/mcp"),
                &redirect_base,
                &headers(),
                &OAuthClientChoice::dynamic(),
            )
            .await
            .unwrap();
        let expected = expected_redirect_for(&redirect_base, &plan.issuer);
        assert_eq!(plan.redirect_uri, expected, "{redirect_base}");

        let url = reqwest::Url::parse(&plan.redirect_uri).unwrap();
        assert_eq!(
            url.path().matches("/callback").count(),
            1,
            "exactly one callback segment: {}",
            plan.redirect_uri
        );
        let after_scheme = plan.redirect_uri.split_once("://").unwrap().1;
        assert!(
            !after_scheme.contains("//"),
            "no double slash: {}",
            plan.redirect_uri
        );
        let segments: Vec<_> = url.path_segments().unwrap().collect();
        assert_eq!(segments.last().copied(), Some("callback"));
        let key = segments[segments.len() - 2];
        assert_eq!(key, issuer_key(&plan.issuer));
        assert_eq!(key.len(), 16);
        assert!(
            key.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "the key needs no percent-encoding: {}",
            plan.redirect_uri
        );
        assert!(
            !plan.redirect_uri.contains('%'),
            "no percent-encoding is needed: {}",
            plan.redirect_uri
        );
    }
}

#[tokio::test]
async fn issuers_that_share_metadata_endpoints_get_different_redirect_uris() {
    let (base, fake) = serve(Fake::new).await;
    let redirect_base = "https://space.example/api/mcp/signin";
    let client = OAuthClient::new();

    let first = client
        .begin(
            &format!("{base}/tenants/one/mcp"),
            redirect_base,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    let second = client
        .begin(
            &format!("{base}/tenants/two/mcp"),
            redirect_base,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_ne!(first.issuer, second.issuer);
    assert_eq!(
        first.redirect_uri,
        expected_redirect_for(redirect_base, &first.issuer)
    );
    assert_eq!(
        second.redirect_uri,
        expected_redirect_for(redirect_base, &second.issuer)
    );
    assert_ne!(
        first.redirect_uri, second.redirect_uri,
        "one redirect base must not serve two issuers with one URI"
    );
    // The issuers share the authorization server's endpoints; only the
    // issuer values differ.
    assert_eq!(first.token_endpoint, second.token_endpoint);
    assert_eq!(first.authorize_url.origin(), second.authorize_url.origin());
    assert_eq!(first.authorize_url.path(), second.authorize_url.path());

    // The DCR request and the authorization request both carry the keyed
    // callback.
    let registrations = fake.registrations.lock().unwrap();
    assert_eq!(registrations.len(), 2);
    assert_eq!(
        registrations[0]["redirect_uris"],
        json!([first.redirect_uri])
    );
    assert_eq!(
        registrations[1]["redirect_uris"],
        json!([second.redirect_uri])
    );
    assert_eq!(
        parameters(&first.authorize_url)["redirect_uri"],
        first.redirect_uri
    );
    assert_eq!(
        parameters(&second.authorize_url)["redirect_uri"],
        second.redirect_uri
    );
}

#[tokio::test]
async fn the_registration_cache_keys_the_issuer_specific_redirect() {
    let (base, fake) = serve(Fake::new).await;
    let client = OAuthClient::new();
    let url = format!("{base}/mcp");
    let first = client
        .begin(
            &url,
            "http://127.0.0.1:41111",
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    let second = client
        .begin(
            &url,
            "http://127.0.0.1:42222",
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(first.issuer, second.issuer);
    assert_ne!(first.redirect_uri, second.redirect_uri);
    assert_eq!(
        fake.registrations.lock().unwrap().len(),
        2,
        "a different issuer-bound redirect is a different registration"
    );

    let replay = client
        .begin(
            &url,
            "http://127.0.0.1:41111",
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    assert_eq!(replay.client_id, first.client_id);
    assert_eq!(
        fake.registrations.lock().unwrap().len(),
        2,
        "the same issuer and redirect reuse one registration"
    );
}

#[tokio::test]
async fn begin_refuses_a_redirect_base_with_a_query_or_fragment() {
    let client = OAuthClient::new();
    for redirect_base in [
        "https://space.example/api/mcp/signin?tenant=one",
        "https://space.example/api/mcp/signin#fragment",
    ] {
        let error = client
            .begin(
                "https://example.com/mcp",
                redirect_base,
                &headers(),
                &OAuthClientChoice::dynamic(),
            )
            .await
            .unwrap_err();

        assert!(
            matches!(error, OAuthError::Protocol(_)),
            "{redirect_base}: {error}"
        );
        assert!(
            error.to_string().contains("query or fragment"),
            "{redirect_base}: {error}"
        );
    }
}

#[tokio::test]
async fn finish_sends_the_verifier_the_code_binds_to_the_resource() {
    let (base, fake) = serve(Fake::new).await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    let tokens = client.finish(&plan, "authorization-code").await.unwrap();
    assert_eq!(tokens.access_token, "access-1");

    let requests = fake.token_requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let (headers, form) = &requests[0];
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "authorization-code");
    assert_eq!(form["code_verifier"], plan.code_verifier);
    assert_eq!(form["redirect_uri"], plan.redirect_uri);
    assert_eq!(form["client_id"], "client-1");
    assert_eq!(form["resource"], plan.resource);
    // The browser's challenge is the verifier's S256 digest.
    assert_eq!(
        s256(&form["code_verifier"]),
        parameters(&plan.authorize_url)["code_challenge"]
    );
    assert!(headers.get("authorization").is_none());
    assert!(
        headers
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("application/x-www-form-urlencoded")
    );
}

#[tokio::test]
async fn a_second_begin_for_one_issuer_reuses_the_registered_client() {
    let (base, fake) = serve(Fake::new).await;
    let client = OAuthClient::new();
    let url = format!("{base}/mcp");
    let first = client
        .begin(
            &url,
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    let second = client
        .begin(
            &url,
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(first.client_id, second.client_id);
    assert_eq!(fake.registrations.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_challenge_without_resource_metadata_falls_back_to_the_well_known_url() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/nochallenge");
        fake
    })
    .await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/nochallenge"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(plan.resource, format!("{base}/nochallenge"));
    assert_eq!(fake.well_known_metadata.load(Ordering::SeqCst), 1);
    assert_eq!(fake.challenged_metadata.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn metadata_outside_the_transport_rule_is_refused() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.authorization_servers = vec!["http://example.com".to_owned()];
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("https://"), "{error}");
}

#[tokio::test]
async fn begin_refuses_an_address_outside_the_transport_rule() {
    let client = OAuthClient::new();
    for url in [
        "http://example.com/mcp",
        "ftp://example.com/mcp",
        "https://user:password@example.com/mcp",
    ] {
        let error = client
            .begin(
                url,
                REDIRECT_BASE,
                &headers(),
                &OAuthClientChoice::dynamic(),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, OAuthError::Protocol(_)), "{url}: {error}");
    }
}

#[tokio::test]
async fn the_resource_the_metadata_names_must_match_the_mcp_server() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/other");
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("another resource"), "{error}");
}

#[tokio::test]
async fn metadata_that_does_not_advertise_pkce_s256_is_refused() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.pkce_methods = vec!["plain".to_owned()];
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(
        error.to_string().contains("does not advertise PKCE S256"),
        "{error}"
    );
}

#[tokio::test]
async fn begin_carries_the_rfc9207_iss_requirement_the_metadata_advertises() {
    // RFC 8414: the field is optional and defaults to false. The plan keeps
    // the issuer either way; only the callback's requirement changes.
    for (advertised, required) in [
        (None, false),
        (Some(json!(false)), false),
        (Some(json!(true)), true),
    ] {
        let label = format!("{advertised:?}");
        let (base, _fake) = serve(move |base| {
            let mut fake = Fake::new(base);
            fake.iss_parameter_supported = advertised.clone();
            fake
        })
        .await;
        let plan = OAuthClient::new()
            .begin(
                &format!("{base}/mcp"),
                REDIRECT_BASE,
                &headers(),
                &OAuthClientChoice::dynamic(),
            )
            .await
            .unwrap();

        assert_eq!(plan.iss_required, required, "{base}: {label}");
        assert_eq!(plan.issuer, base, "the flag does not change the issuer");
    }
}

#[tokio::test]
async fn metadata_with_a_non_boolean_rfc9207_flag_is_refused() {
    for advertised in [json!("true"), json!(1), json!(null), json!([true])] {
        let label = advertised.to_string();
        let (base, fake) = serve(move |base| {
            let mut fake = Fake::new(base);
            fake.iss_parameter_supported = Some(advertised.clone());
            fake
        })
        .await;
        let error = OAuthClient::new()
            .begin(
                &format!("{base}/mcp"),
                REDIRECT_BASE,
                &headers(),
                &OAuthClientChoice::dynamic(),
            )
            .await
            .unwrap_err();

        assert!(matches!(error, OAuthError::Protocol(_)), "{label}: {error}");
        assert!(
            error
                .to_string()
                .contains("authorization_response_iss_parameter_supported"),
            "{label}: {error}"
        );
        assert!(
            fake.registrations.lock().unwrap().is_empty(),
            "{label}: metadata the client cannot read registers no client"
        );
    }
}

#[tokio::test]
async fn the_openid_configuration_is_the_fallback_when_rfc8414_metadata_is_missing() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.rfc8414 = false;
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(plan.token_endpoint.as_str(), format!("{base}/token"));
    assert_eq!(plan.issuer, base);
    assert_eq!(fake.openid_fetches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_openid_configuration_is_the_fallback_when_rfc8414_metadata_is_not_json() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.rfc8414_body = Some("this is not a metadata document".to_owned());
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(plan.issuer, base);
    assert_eq!(fake.openid_fetches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_rfc8414_document_naming_another_issuer_never_falls_back_to_openid() {
    // A document that belongs to another server outright is refused, and the
    // OpenID configuration that would name the expected issuer is not tried.
    // A difference of one trailing slash is not another server: Google
    // publishes exactly that spelling difference, and
    // `an_issuer_that_differs_only_by_a_trailing_slash_is_the_same_server`
    // covers it.
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.rfc8414_issuer = Some("https://another.example".to_owned());
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, OAuthError::Protocol(_)), "{error}");
    assert!(
        error.to_string().contains("another issuer"),
        "{base}: {error}"
    );
    assert_eq!(
        fake.openid_fetches.load(Ordering::SeqCst),
        0,
        "a published metadata document must not be retried at the OpenID address"
    );
}

#[tokio::test]
async fn an_authorization_server_without_dynamic_registration_is_refused() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.registration = Registration::Unsupported;
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(
        error
            .to_string()
            .contains("does not support dynamic registration"),
        "{error}"
    );
}

#[tokio::test]
async fn a_confidential_client_registration_is_refused() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.registration = Registration::Confidential;
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("confidential client"), "{error}");
}

#[tokio::test]
async fn a_token_answer_without_a_bearer_access_token_is_refused() {
    for (token, expected) in [
        (TokenAnswer::NotBearer, "bearer token"),
        (TokenAnswer::NoAccessToken, "access token"),
    ] {
        let (base, _fake) = serve(move |base| {
            let mut fake = Fake::new(base);
            fake.token = token;
            fake
        })
        .await;
        let client = OAuthClient::new();
        let plan = client
            .begin(
                &format!("{base}/mcp"),
                REDIRECT_BASE,
                &headers(),
                &OAuthClientChoice::dynamic(),
            )
            .await
            .unwrap();
        let error = client.finish(&plan, "the-code").await.unwrap_err();

        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[tokio::test]
async fn a_refused_token_request_names_only_a_known_oauth_error_code() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.token = TokenAnswer::Error {
            code: "invalid_grant",
        };
        fake
    })
    .await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    let code = "secret-authorization-code";
    let error = client.finish(&plan, code).await.unwrap_err();
    let message = error.to_string();

    assert!(message.contains("invalid_grant"), "{message}");
    assert!(!message.contains(code), "{message}");
    assert!(!message.contains(&plan.code_verifier), "{message}");
    assert!(!message.contains(&plan.state), "{message}");
    assert!(!message.contains("access-1"), "{message}");
    // The fake endpoint echoes provider text that reads like a secret, and
    // a token-shaped value; neither may enter the error.
    assert!(!message.contains("secret code"), "{message}");
    assert!(!message.contains("secret-token"), "{message}");
    assert!(!message.contains(&plan.issuer), "{message}");
    assert!(matches!(error, OAuthError::Refused(_)));
}

#[tokio::test]
async fn a_refused_token_request_with_an_unknown_code_names_no_code() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.token = TokenAnswer::Error {
            code: "provider_specific_failure",
        };
        fake
    })
    .await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    let error = client.finish(&plan, "the-code").await.unwrap_err();

    assert_eq!(
        error.to_string(),
        "the authorization server refused the token request"
    );
    assert!(matches!(error, OAuthError::Refused(_)));
}

#[tokio::test]
async fn finish_refuses_a_token_endpoint_outside_the_transport_rule() {
    let (base, fake) = serve(Fake::new).await;
    let client = OAuthClient::new();
    let mut plan = client
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    plan.token_endpoint = reqwest::Url::parse("http://example.com/token").unwrap();
    let error = client.finish(&plan, "the-code").await.unwrap_err();

    assert!(matches!(error, OAuthError::Protocol(_)), "{error}");
    assert!(error.to_string().contains("https://"), "{error}");
    assert!(
        fake.token_requests.lock().unwrap().is_empty(),
        "the refused endpoint must not be called"
    );
}

#[tokio::test]
async fn begin_sends_only_the_packages_unclassified_headers_to_initialize() {
    let (base, fake) = serve(Fake::new).await;
    let mut configured = headers();
    configured.insert("X-Tenant".to_owned(), "acme".to_owned());
    configured.insert("X-Request-Tag".to_owned(), "visible".to_owned());
    configured.insert("Accept".to_owned(), "text/plain".to_owned());
    configured.insert("Mcp-Session-Id".to_owned(), "forged".to_owned());
    configured.insert("Authorization".to_owned(), "Bearer forged".to_owned());
    configured.insert("X-Api-Key".to_owned(), "forged".to_owned());

    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &configured,
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    assert_eq!(plan.client_id, "client-1");

    let initialize = fake.initialize.lock().unwrap();
    assert_eq!(initialize.len(), 1);
    let (headers, _) = &initialize[0];
    assert_eq!(
        headers
            .get("x-tenant")
            .and_then(|value| value.to_str().ok()),
        Some("acme"),
        "a package's own header reaches the MCP server"
    );
    assert_eq!(
        headers
            .get("x-request-tag")
            .and_then(|value| value.to_str().ok()),
        Some("visible")
    );
    // A credential-class name is never sent, even when a package sets it.
    assert!(headers.get("authorization").is_none());
    assert!(headers.get("x-api-key").is_none());
    // A name the client generates is never replaced by a package's value.
    assert!(headers.get("mcp-session-id").is_none());
    assert_eq!(
        headers.get("accept").and_then(|value| value.to_str().ok()),
        Some("application/json, text/event-stream")
    );
}

#[tokio::test]
async fn begin_selects_the_bearer_challenge_after_another_scheme() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.challenge = format!(
            "Basic realm=\"legacy\", bEaReR resource_metadata=\"{base}/prm\", scope=\"a b\""
        );
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(plan.issuer, base);
    assert_eq!(parameters(&plan.authorize_url)["scope"], "a b");
    assert_eq!(fake.challenged_metadata.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn begin_uses_the_challenge_scope_before_the_metadata_scopes() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.challenge =
            format!("Bearer resource_metadata=\"{base}/prm\", scope=\"profile email\"");
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    // The protected resource metadata names `read write`; the challenge
    // names the scope the server actually asks for.
    assert_eq!(parameters(&plan.authorize_url)["scope"], "profile email");
}

#[tokio::test]
async fn begin_uses_the_metadata_scope_when_the_challenge_names_none() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.challenge = format!("Bearer resource_metadata=\"{base}/prm\"");
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(parameters(&plan.authorize_url)["scope"], "read write");
}

#[tokio::test]
async fn begin_omits_the_scope_when_neither_names_one() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.challenge = format!("Bearer resource_metadata=\"{base}/prm\"");
        fake.scopes = Vec::new();
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert!(!parameters(&plan.authorize_url).contains_key("scope"));
}

#[tokio::test]
async fn a_registration_that_describes_another_client_is_refused() {
    for (registration, expected) in [
        (Registration::OtherRedirectUri, "redirect URI"),
        (Registration::NoRedirectUri, "redirect URI"),
        (Registration::OtherAuthMethod, "authenticates another way"),
    ] {
        let (base, _fake) = serve(move |base| {
            let mut fake = Fake::new(base);
            fake.registration = registration;
            fake
        })
        .await;
        let error = OAuthClient::new()
            .begin(
                &format!("{base}/mcp"),
                REDIRECT_BASE,
                &headers(),
                &OAuthClientChoice::dynamic(),
            )
            .await
            .unwrap_err();

        assert!(matches!(error, OAuthError::Protocol(_)), "{error}");
        assert!(error.to_string().contains(expected), "{base}: {error}");
    }
}

#[test]
fn the_registration_cache_keeps_a_bounded_number_of_clients() {
    let mut cache = RegistrationCache::new();
    for index in 0..=MAX_REGISTRATIONS {
        cache.insert(
            "https://auth.example",
            &format!("http://127.0.0.1:{}/callback", index + 1),
            "read",
            &format!("client-{index}"),
        );
    }

    assert_eq!(cache.entries.len(), MAX_REGISTRATIONS);
    assert!(
        cache
            .get(
                "https://auth.example",
                "http://127.0.0.1:1/callback",
                "read"
            )
            .is_none(),
        "the oldest registration is evicted"
    );
    assert_eq!(
        cache.get(
            "https://auth.example",
            "http://127.0.0.1:2/callback",
            "read"
        ),
        Some("client-1".to_owned())
    );
    assert_eq!(
        cache.get(
            "https://auth.example",
            &format!("http://127.0.0.1:{}/callback", MAX_REGISTRATIONS + 1),
            "read"
        ),
        Some(format!("client-{MAX_REGISTRATIONS}"))
    );
}

#[test]
fn a_strict_policy_refuses_private_ip_literals() {
    for address in [
        "https://127.0.0.1/token",
        "https://169.254.169.254/latest/meta-data",
        "https://10.0.0.5/mcp",
        "https://[::1]/mcp",
    ] {
        let url = reqwest::Url::parse(address).unwrap();
        let error = super::require_secure_url(&url, "the MCP server URL", false).unwrap_err();
        assert!(
            matches!(error, OAuthError::Protocol(_)),
            "{address}: {error}"
        );
    }
}

#[test]
fn a_strict_policy_allows_a_public_https_endpoint() {
    assert!(super::Target::parse("https://mcp.example.com/mcp", false).is_ok());
    let url = reqwest::Url::parse("https://mcp.example.com/mcp").unwrap();
    assert!(super::require_secure_url(&url, "the MCP server URL", false).is_ok());
}

#[test]
fn allowing_private_endpoints_keeps_the_previous_reach() {
    let loopback = reqwest::Url::parse("https://127.0.0.1:8443/mcp").unwrap();
    assert!(super::require_secure_url(&loopback, "the MCP server URL", true).is_ok());
    // The transport rule itself is unchanged: plain HTTP stays loopback-only.
    let public_http = reqwest::Url::parse("http://mcp.example.com/mcp").unwrap();
    assert!(super::require_secure_url(&public_http, "the MCP server URL", true).is_err());
}

#[tokio::test]
async fn a_strict_client_refuses_an_ip_literal_before_connecting() {
    let security = crate::config::SecurityPolicy {
        allow_private_endpoints: false,
        ..crate::config::SecurityPolicy::default()
    };
    let error = OAuthClient::with_policy(security)
        .begin(
            "https://127.0.0.1:1/mcp",
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, OAuthError::Protocol(_)),
        "the strict client must refuse the literal before any connection: {error}"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn remembering_a_nonce_sweeps_expired_bindings() {
    let Some(url) = crate::postgres::test_database_url() else {
        return;
    };
    let (pool, _schema) = crate::postgres::test_pool(&url).await.unwrap();
    sqlx::query("INSERT INTO auth_state (kind, key, value, expires_at) VALUES ($1, $2, $3, $4)")
        .bind("oauth-nonce:test")
        .bind("expired")
        .bind(b"old".to_vec())
        .bind(crate::auth_state::unix_micros_now() - 1)
        .execute(&*pool)
        .await
        .unwrap();
    let mut client = OAuthClient::new();
    client.nonces = crate::auth_state::postgres((*pool).clone());
    client
        .remember_nonce(
            "test",
            neha::id::Id::new(),
            "fresh",
            std::time::Duration::from_secs(60),
        )
        .await
        .unwrap();
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM auth_state WHERE kind = $1")
        .bind("oauth-nonce:test")
        .fetch_one(&*pool)
        .await
        .unwrap();
    assert_eq!(
        remaining, 1,
        "the expired binding was swept before the new nonce"
    );
}

/// The choice a preconfigured-client test signs in with.
fn preconfigured(
    client_id: &str,
    client_secret: Option<&str>,
    auth_method: OAuthTokenAuthMethod,
) -> OAuthClientChoice {
    OAuthClientChoice {
        space_client: None,
        client_source: crate::secrets::OAuthClientSource::Dynamic,
        client_id: Some(client_id.to_owned()),
        client_secret: client_secret.map(str::to_owned),
        auth_method,
        scopes: None,
        send_resource: true,
    }
}

/// The choice that asks for one explicit scope.
fn asking_for(scope: &str) -> OAuthClientChoice {
    OAuthClientChoice {
        scopes: Some(scope.to_owned()),
        ..OAuthClientChoice::dynamic()
    }
}

/// One stored OAuth credential a refresh test starts from.
fn credential(base: &str, auth_method: OAuthTokenAuthMethod) -> OAuthCredential {
    use neha::id::Id;
    OAuthCredential {
        v: 1,
        authorization: Id::new(),
        client_source: crate::secrets::OAuthClientSource::Dynamic,
        access_token: "access-1".to_owned(),
        refresh_token: Some("refresh-1".to_owned()),
        expires_at: Some(100),
        token_endpoint: format!("{base}/token"),
        client_id: "client-id".to_owned(),
        resource: format!("{base}/mcp"),
        send_resource: true,
        scope: Some("read".to_owned()),
        auth_method,
        refresh_failed: false,
    }
}

#[tokio::test]
async fn begin_asks_for_offline_access_when_the_authorization_server_supports_it() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.scopes = vec!["mail".to_owned()];
        fake.server_scopes = vec!["mail".to_owned(), "offline_access".to_owned()];
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    // A refresh token is issued only for the offline flow, and the client is
    // registered for exactly the scope it will ask for.
    assert_eq!(plan.scope.as_deref(), Some("mail offline_access"));
    assert_eq!(
        parameters(&plan.authorize_url)["scope"],
        "mail offline_access"
    );
    assert_eq!(
        fake.registrations.lock().unwrap()[0]["scope"],
        "mail offline_access"
    );
}

#[tokio::test]
async fn begin_does_not_repeat_offline_access_a_challenge_already_asks_for() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.challenge =
            format!("Bearer resource_metadata=\"{base}/prm\", scope=\"read offline_access\"");
        fake.server_scopes = vec!["offline_access".to_owned()];
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(plan.scope.as_deref(), Some("read offline_access"));
    assert_eq!(
        parameters(&plan.authorize_url)["scope"],
        "read offline_access"
    );
}

#[tokio::test]
async fn a_preconfigured_scope_wins_over_discovery_and_registers_nothing() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.challenge =
            format!("Bearer resource_metadata=\"{base}/prm\", scope=\"profile email\"");
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &preconfigured("space-client", None, OAuthTokenAuthMethod::None),
        )
        .await
        .unwrap();

    assert_eq!(plan.client_id, "space-client");
    assert_eq!(plan.scope.as_deref(), Some("profile email"));
    assert!(
        fake.registrations.lock().unwrap().is_empty(),
        "a preconfigured client needs no dynamic registration"
    );
}

#[tokio::test]
async fn the_registration_cache_keys_the_scope() {
    let (base, fake) = serve(Fake::new).await;
    let client = OAuthClient::new();
    let url = format!("{base}/mcp");

    client
        .begin(&url, REDIRECT_BASE, &headers(), &asking_for("read"))
        .await
        .unwrap();
    client
        .begin(&url, REDIRECT_BASE, &headers(), &asking_for("write"))
        .await
        .unwrap();
    assert_eq!(
        fake.registrations.lock().unwrap().len(),
        2,
        "one client is registered for each scope"
    );

    let replay = client
        .begin(&url, REDIRECT_BASE, &headers(), &asking_for("read"))
        .await
        .unwrap();
    assert_eq!(replay.client_id, "client-1");
    assert_eq!(
        fake.registrations.lock().unwrap().len(),
        2,
        "the same scope reuses its registration"
    );
}

#[tokio::test]
async fn a_registration_omits_a_scope_when_none_is_asked_for() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.scopes = Vec::new();
        fake
    })
    .await;
    OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    let registrations = fake.registrations.lock().unwrap();
    assert!(
        registrations[0].get("scope").is_none(),
        "a flow with no scope registers none"
    );
}

#[tokio::test]
async fn a_confidential_client_without_its_secret_is_refused() {
    let (base, fake) = serve(Fake::new).await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &preconfigured("client-1", None, OAuthTokenAuthMethod::ClientSecretBasic),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, OAuthError::Protocol(_)), "{error}");
    assert!(error.to_string().contains("client secret"), "{error}");
    assert!(
        fake.registrations.lock().unwrap().is_empty(),
        "a broken preconfigured client registers nothing"
    );
}

#[tokio::test]
async fn a_confidential_client_exchanges_with_http_basic() {
    let (base, fake) = serve(Fake::new).await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &preconfigured(
                "client id",
                Some("s/e+c ret"),
                OAuthTokenAuthMethod::ClientSecretBasic,
            ),
        )
        .await
        .unwrap();
    assert_eq!(plan.auth_method, OAuthTokenAuthMethod::ClientSecretBasic);

    let tokens = client.finish(&plan, "the-code").await.unwrap();
    assert_eq!(tokens.access_token, "access-1");

    let requests = fake.token_requests.lock().unwrap();
    let (headers, form) = &requests[0];
    // RFC 6749 section 2.3.1: form-urlencode both parts, then base64 the pair.
    assert_eq!(
        headers
            .get("authorization")
            .and_then(|value| value.to_str().ok()),
        Some("Basic Y2xpZW50K2lkOnMlMkZlJTJCYytyZXQ=")
    );
    assert!(
        !form.contains_key("client_id") && !form.contains_key("client_secret"),
        "a Basic client names neither part in the form"
    );
}

#[tokio::test]
async fn a_confidential_client_exchanges_with_the_secret_in_the_form() {
    let (base, fake) = serve(Fake::new).await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &preconfigured(
                "post-client",
                Some("secret-1"),
                OAuthTokenAuthMethod::ClientSecretPost,
            ),
        )
        .await
        .unwrap();
    client.finish(&plan, "the-code").await.unwrap();

    {
        let requests = fake.token_requests.lock().unwrap();
        let (headers, form) = &requests[0];
        assert_eq!(form["client_id"], "post-client");
        assert_eq!(form["client_secret"], "secret-1");
        assert!(headers.get("authorization").is_none());
    }

    // A refresh authenticates the same way the exchange did.
    client
        .refresh(
            &credential(&base, OAuthTokenAuthMethod::ClientSecretPost),
            Some("secret-1"),
        )
        .await
        .unwrap();
    let requests = fake.token_requests.lock().unwrap();
    let (headers, form) = &requests[1];
    assert_eq!(form["client_id"], "client-id");
    assert_eq!(form["client_secret"], "secret-1");
    assert!(headers.get("authorization").is_none());
}

#[tokio::test]
async fn finish_reads_the_refresh_token_the_lifetime_and_the_scope() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.token = TokenAnswer::Detailed;
        fake
    })
    .await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();
    let tokens = client.finish(&plan, "the-code").await.unwrap();

    assert_eq!(tokens.access_token, "access-2");
    assert_eq!(tokens.refresh_token.as_deref(), Some("refresh-2"));
    assert_eq!(tokens.expires_in, Some(3600));
    assert_eq!(tokens.scope.as_deref(), Some("read write"));
}

#[tokio::test]
async fn a_client_that_opted_out_sends_no_resource() {
    let (base, fake) = serve(Fake::new).await;
    let choice = OAuthClientChoice {
        send_resource: false,
        ..OAuthClientChoice::dynamic()
    };
    let client = OAuthClient::new();
    let plan = client
        .begin(&format!("{base}/mcp"), REDIRECT_BASE, &headers(), &choice)
        .await
        .unwrap();
    assert!(!plan.send_resource);
    assert!(!parameters(&plan.authorize_url).contains_key("resource"));

    client.finish(&plan, "the-code").await.unwrap();
    let requests = fake.token_requests.lock().unwrap();
    assert!(
        !requests[0].1.contains_key("resource"),
        "the exchange repeats the sign-in's omission"
    );
}

#[tokio::test]
async fn refresh_repeats_the_client_authentication_and_the_resource() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.token = TokenAnswer::Detailed;
        fake
    })
    .await;
    let tokens = OAuthClient::new()
        .refresh(
            &credential(&base, OAuthTokenAuthMethod::ClientSecretBasic),
            Some("s/e+c ret"),
        )
        .await
        .unwrap();

    assert_eq!(tokens.access_token, "access-2");
    assert_eq!(tokens.refresh_token.as_deref(), Some("refresh-2"));
    assert_eq!(tokens.expires_in, Some(3600));
    assert_eq!(tokens.scope.as_deref(), Some("read write"));

    let requests = fake.token_requests.lock().unwrap();
    let (headers, form) = &requests[0];
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["refresh_token"], "refresh-1");
    assert_eq!(form["resource"], format!("{base}/mcp"));
    assert_eq!(
        headers
            .get("authorization")
            .and_then(|value| value.to_str().ok()),
        Some("Basic Y2xpZW50LWlkOnMlMkZlJTJCYytyZXQ=")
    );
}

#[tokio::test]
async fn refresh_omits_the_resource_a_client_opted_out_of() {
    let (base, fake) = serve(Fake::new).await;
    let mut stored = credential(&base, OAuthTokenAuthMethod::None);
    stored.send_resource = false;
    OAuthClient::new().refresh(&stored, None).await.unwrap();

    let requests = fake.token_requests.lock().unwrap();
    assert!(
        !requests[0].1.contains_key("resource"),
        "a provider that rejected the parameter at sign-in rejects it at refresh"
    );
    assert_eq!(requests[0].1["client_id"], "client-id");
}

#[tokio::test]
async fn a_temporary_token_endpoint_failure_is_unreachable() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.token = TokenAnswer::ServerError;
        fake
    })
    .await;
    let error = OAuthClient::new()
        .refresh(&credential(&base, OAuthTokenAuthMethod::None), None)
        .await
        .unwrap_err();

    assert!(matches!(error, OAuthError::Unreachable(_)), "{error}");
}

#[tokio::test]
async fn authorization_info_reports_the_discovered_surface() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.server_scopes = vec!["mail".to_owned(), "offline_access".to_owned()];
        fake
    })
    .await;
    let info = OAuthClient::new()
        .authorization_info(&format!("{base}/mcp"), REDIRECT_BASE, &headers())
        .await
        .unwrap();

    assert_eq!(info.issuer, base);
    assert_eq!(info.authorization_endpoint, format!("{base}/authorize"));
    assert_eq!(info.token_endpoint, format!("{base}/token"));
    assert!(info.registration_supported);
    assert_eq!(
        info.scopes_supported,
        vec!["mail".to_owned(), "offline_access".to_owned()]
    );
    assert_eq!(
        info.redirect_uri,
        expected_redirect_for(REDIRECT_BASE, &base)
    );
    assert!(
        fake.registrations.lock().unwrap().is_empty(),
        "reading the metadata registers no client"
    );
}

#[test]
fn a_plan_and_its_tokens_are_redacted_when_printed() {
    let plan = SignInPlan {
        space_client: None,
        client_source: crate::secrets::OAuthClientSource::Dynamic,
        authorize_url: reqwest::Url::parse("https://auth.example/authorize?state=state-secret")
            .unwrap(),
        state: "state-secret".to_owned(),
        code_verifier: "verifier-secret".to_owned(),
        token_endpoint: reqwest::Url::parse("https://auth.example/token").unwrap(),
        client_id: "client-1".to_owned(),
        client_secret: Some("client-secret".to_owned()),
        auth_method: OAuthTokenAuthMethod::ClientSecretBasic,
        scope: Some("read".to_owned()),
        send_resource: true,
        redirect_uri: "https://space.example/api/mcp/signin/key/callback".to_owned(),
        resource: "https://mcp.example/mcp".to_owned(),
        issuer: "https://auth.example".to_owned(),
        iss_required: false,
    };
    let printed = format!("{plan:?}");
    for secret in ["state-secret", "verifier-secret", "client-secret"] {
        assert!(!printed.contains(secret), "{secret} was printed: {printed}");
    }
    assert!(printed.contains("<redacted>"), "{printed}");
    assert!(
        printed.contains("read"),
        "the public fields stay: {printed}"
    );

    let response = OAuthTokenResponse {
        access_token: "access-secret".to_owned(),
        refresh_token: Some("refresh-secret".to_owned()),
        expires_in: Some(3600),
        scope: Some("read".to_owned()),
    };
    let printed = format!("{response:?}");
    assert!(!printed.contains("access-secret"), "{printed}");
    assert!(!printed.contains("refresh-secret"), "{printed}");
    assert!(printed.contains("3600"), "{printed}");
}

#[test]
fn google_authorization_servers_are_recognized_by_host_suffix() {
    for issuer in [
        "https://accounts.google.com",
        "https://google.com",
        "https://oauth2.googleapis.google.com/tenant",
    ] {
        assert!(super::is_google_authorization_server(issuer), "{issuer}");
    }
    for issuer in [
        "https://notgoogle.com",
        "https://google.com.evil.example",
        "https://accounts.example",
        "not a url",
    ] {
        assert!(!super::is_google_authorization_server(issuer), "{issuer}");
    }
}

#[test]
fn a_google_authorization_request_asks_for_the_offline_flow() {
    let url = super::authorization_url(
        reqwest::Url::parse("https://accounts.google.com/o/oauth2/v2/auth").unwrap(),
        "client-1",
        "https://space.example/api/mcp/signin/key/callback",
        "state-1",
        "challenge-1",
        Some("mail offline_access"),
        Some("https://mcp.example/mcp"),
        "https://accounts.google.com",
    );
    let query = parameters(&url);
    assert_eq!(query["access_type"], "offline");
    assert_eq!(query["prompt"], "consent");
    assert_eq!(query["scope"], "mail offline_access");
    assert_eq!(query["resource"], "https://mcp.example/mcp");

    // Any other authorization server gets neither parameter, and omission of
    // the resource and the scope is preserved.
    let url = super::authorization_url(
        reqwest::Url::parse("https://auth.example/authorize").unwrap(),
        "client-1",
        "https://space.example/api/mcp/signin/key/callback",
        "state-1",
        "challenge-1",
        None,
        None,
        "https://auth.example",
    );
    let query = parameters(&url);
    for absent in ["access_type", "prompt", "resource", "scope"] {
        assert!(!query.contains_key(absent), "{absent}");
    }
}

#[tokio::test]
async fn discovery_falls_back_to_the_well_known_metadata_when_initialize_succeeds() {
    // Google's Gmail MCP answers an anonymous handshake and lists its tools,
    // then refuses the calls. The OAuth advertisement is the well-known
    // protected resource metadata, not a 401 challenge.
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/no401");
        fake
    })
    .await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/no401"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .expect("the published metadata is the advertisement");

    assert_eq!(plan.resource, format!("{base}/no401"));
    assert_eq!(plan.issuer, base);
    assert_eq!(
        fake.well_known_metadata.load(Ordering::SeqCst),
        1,
        "the fallback reads the standard well-known address"
    );
    assert_eq!(fake.challenged_metadata.load(Ordering::SeqCst), 0);
    let query = parameters(&plan.authorize_url);
    assert_eq!(query.get("scope").map(String::as_str), Some("read write"));
    let resource = format!("{base}/no401");
    assert_eq!(
        query.get("resource").map(String::as_str),
        Some(resource.as_str())
    );
}

#[tokio::test]
async fn authorization_info_reports_a_server_that_answers_anonymously() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/no401");
        fake
    })
    .await;
    let client = OAuthClient::new();
    let info = client
        .authorization_info(&format!("{base}/no401"), REDIRECT_BASE, &headers())
        .await
        .expect("the info read falls back the same way");
    assert_eq!(info.issuer, base);
    assert!(info.registration_supported);
    assert_eq!(info.scopes_supported, vec!["read", "write"]);
    assert_eq!(
        info.redirect_uri,
        expected_redirect_for(REDIRECT_BASE, &base)
    );
}

#[tokio::test]
async fn an_issuer_that_differs_only_by_a_trailing_slash_is_the_same_server() {
    // Google publishes `https://accounts.google.com` from its metadata while
    // the protected resource metadata names `https://accounts.google.com/`.
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.authorization_servers = vec![format!("{base}/")];
        fake.rfc8414_issuer = Some(base.to_owned());
        fake
    })
    .await;
    let client = OAuthClient::new();
    let plan = client
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .expect("the trailing slash changes no origin");
    assert_eq!(
        plan.issuer, base,
        "the plan keeps the authorization server's canonical issuer"
    );
}

#[tokio::test]
async fn the_advertisement_check_reads_only_the_well_known_document() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/no401");
        fake
    })
    .await;
    let client = OAuthClient::new();
    assert!(
        client
            .advertises_authorization(&format!("{base}/no401"), &headers())
            .await
    );
    // A server with no protected resource metadata at its well-known address
    // is an ordinary anonymous server.
    assert!(
        !client
            .advertises_authorization(&format!("{base}/mcp"), &headers())
            .await
    );
    assert!(
        fake.initialize.lock().unwrap().is_empty(),
        "the check reads the advertisement, not a handshake"
    );
}

#[test]
fn only_an_origin_level_trailing_slash_is_the_same_issuer() {
    use super::same_issuer;

    // Google publishes these two spellings of one authorization server.
    assert!(same_issuer(
        "https://accounts.google.com",
        "https://accounts.google.com/"
    ));
    // A path is part of the identifier: a tenant's slash is another server.
    assert!(!same_issuer(
        "https://auth.example/tenant",
        "https://auth.example/tenant/"
    ));
    assert!(!same_issuer(
        "https://auth.example/tenant//",
        "https://auth.example/tenant"
    ));
    assert!(!same_issuer(
        "https://auth.example/one",
        "https://auth.example/two"
    ));
    for (one, other) in [
        ("https://user@auth.example", "https://auth.example/"),
        ("https://auth.example?x=1", "https://auth.example?x=1/"),
        ("https://auth.example#f", "https://auth.example#f/"),
        ("https://auth.example:443", "https://auth.example/"),
        ("https://AUTH.example", "https://auth.example/"),
        ("https://auth.example//", "https://auth.example/"),
    ] {
        assert!(!same_issuer(one, other), "{one} != {other}");
    }
}
