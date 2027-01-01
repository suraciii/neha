use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Form, Path, State};
use axum::http::{
    HeaderMap, StatusCode,
    header::{ACCEPT, CONTENT_TYPE},
};
use axum::response::Response;
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::net::TcpListener;

use neha::record::OAuthTokenAuthMethod;

use super::{
    MAX_REGISTRATIONS, OAuthClient, OAuthClientChoice, OAuthClientSource, OAuthError,
    ProtectedResourceFailure, RegistrationCache, advertises_client_metadata_documents,
    client_metadata_document_url, host_is_public, issuer_key, protected_resource_metadata_urls,
    protected_resource_with_root_fallback, public_https_origin,
};

/// The redirect base every test signs in with.
const REDIRECT_BASE: &str = "http://127.0.0.1:41111";

/// The public redirect base a Client ID Metadata Document names.
const PUBLIC_REDIRECT_BASE: &str = "https://space.example/api/mcp/signin";

/// A dynamic choice that may use a Client ID Metadata Document at one origin.
fn cimd_choice(origin: Option<&str>) -> OAuthClientChoice {
    OAuthClientChoice {
        client_metadata_origin: origin.map(str::to_owned),
        ..OAuthClientChoice::dynamic()
    }
}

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
    /// A token type that is not bearer.
    NotBearer,
    /// A bearer answer that names no access token.
    NoAccessToken,
    /// An OAuth error answer that carries provider text.
    Error { code: &'static str },
    /// An OAuth error answer returned with HTTP 200, as GitHub does.
    ErrorOk { code: &'static str },
    /// A JSON bearer answer only when the request asks for JSON; a
    /// form-encoded answer otherwise, as GitHub's token endpoint does.
    JsonOnlyWhenAccepted,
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
    /// Whether the authorization server metadata advertises Client ID Metadata
    /// Documents.
    cimd_supported: bool,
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
    /// under the resource path named.
    well_known_metadata: AtomicUsize,
    /// How many protected resource metadata requests the origin-root URL named.
    root_metadata: AtomicUsize,
    /// Whether the challenge-named metadata address is served.
    challenged_metadata_available: bool,
    /// Whether the path-scoped metadata address is served.
    path_metadata_available: bool,
    /// The HTTP status the path-scoped metadata address answers with, when it
    /// is not the found-or-404 split.
    path_metadata_status: Option<StatusCode>,
    /// Whether the origin-root metadata address is served.
    root_metadata_available: bool,
    /// The `resource` the path-scoped metadata names, when it differs.
    path_resource: Option<String>,
    /// The `resource` the origin-root metadata names, when it differs.
    root_resource: Option<String>,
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
            cimd_supported: false,
            registration: Registration::Public,
            token: TokenAnswer::Bearer,
            rfc8414: true,
            openid: true,
            initialize: Mutex::new(Vec::new()),
            registrations: Mutex::new(Vec::new()),
            token_requests: Mutex::new(Vec::new()),
            challenged_metadata: AtomicUsize::new(0),
            well_known_metadata: AtomicUsize::new(0),
            root_metadata: AtomicUsize::new(0),
            challenged_metadata_available: true,
            path_metadata_available: true,
            path_metadata_status: None,
            root_metadata_available: true,
            path_resource: None,
            root_resource: None,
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
        if self.cimd_supported {
            metadata["client_id_metadata_document_supported"] = Value::Bool(true);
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
    if !fake.challenged_metadata_available {
        return status_answer(StatusCode::NOT_FOUND);
    }
    json_answer(&protected_resource(&fake))
}

/// The protected resource metadata the RFC 9728 well-known URL names.
async fn well_known_metadata(State(fake): State<Arc<Fake>>) -> Response {
    fake.well_known_metadata.fetch_add(1, Ordering::SeqCst);
    if let Some(status) = fake.path_metadata_status {
        return status_answer(status);
    }
    if !fake.path_metadata_available {
        return status_answer(StatusCode::NOT_FOUND);
    }
    if let Some(resource) = &fake.path_resource {
        return json_answer(&json!({
            "resource": resource,
            "authorization_servers": fake.authorization_servers.clone(),
            "scopes_supported": fake.scopes.clone(),
        }));
    }
    json_answer(&protected_resource(&fake))
}

/// The protected resource metadata the RFC 9728 origin-root URL names.
async fn root_metadata(State(fake): State<Arc<Fake>>) -> Response {
    fake.root_metadata.fetch_add(1, Ordering::SeqCst);
    if !fake.root_metadata_available {
        return status_answer(StatusCode::NOT_FOUND);
    }
    if let Some(resource) = &fake.root_resource {
        return json_answer(&json!({
            "resource": resource,
            "authorization_servers": fake.authorization_servers.clone(),
            "scopes_supported": fake.scopes.clone(),
        }));
    }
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
    let accepts_json = headers
        .get(ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .map(str::trim)
                .any(|part| part.eq_ignore_ascii_case("application/json"))
        });
    fake.token_requests.lock().unwrap().push((headers, form));
    match fake.token {
        TokenAnswer::Bearer => json_answer(&json!({
            "access_token": "access-1",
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
        TokenAnswer::ErrorOk { code: failure } => json_answer(&json!({
            "error": failure,
            "error_description": "secret code",
            "access_token": "secret-token",
            "token_type": "Bearer",
        })),
        TokenAnswer::JsonOnlyWhenAccepted => {
            if accepts_json {
                json_answer(&json!({
                    "access_token": "access-1",
                    "token_type": "Bearer",
                }))
            } else {
                Response::builder()
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from("access_token=access-1&token_type=bearer"))
                    .unwrap()
            }
        }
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
        .route("/.well-known/oauth-protected-resource", get(root_metadata))
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(well_known_metadata),
        )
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
    let security = crate::SecurityPolicy::default();
    let http = Arc::new(super::build_http_client(&security));
    let first = OAuthClient::with_http(Arc::clone(&http), security.clone());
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
    assert_eq!(
        fake.root_metadata.load(Ordering::SeqCst),
        0,
        "a published path-scoped document needs no root request"
    );
}

#[tokio::test]
async fn a_missing_path_scoped_metadata_falls_back_to_the_origin_root() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/nochallenge");
        fake.path_metadata_available = false;
        fake
    })
    .await;
    let plan = OAuthClient::new()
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
    assert_eq!(fake.root_metadata.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_path_scoped_metadata_server_error_does_not_fall_back_to_the_origin_root() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/nochallenge");
        fake.path_metadata_status = Some(StatusCode::INTERNAL_SERVER_ERROR);
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/nochallenge"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, OAuthError::Protocol(_)), "{error}");
    assert!(error.to_string().contains("HTTP 500"), "{error}");
    assert_eq!(fake.well_known_metadata.load(Ordering::SeqCst), 1);
    assert_eq!(
        fake.root_metadata.load(Ordering::SeqCst),
        0,
        "a server error at the path-scoped address is not a 404"
    );
}

#[tokio::test]
async fn an_anonymous_handshake_keeps_the_metadata_server_error() {
    // An anonymous handshake does not turn a metadata server error into "no
    // authorization server": the original error kind and message survive.
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/no401");
        fake.path_metadata_status = Some(StatusCode::INTERNAL_SERVER_ERROR);
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/no401"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, OAuthError::Protocol(_)), "{error}");
    assert!(error.to_string().contains("HTTP 500"), "{error}");
    assert_eq!(fake.root_metadata.load(Ordering::SeqCst), 0);

    // A missing document at both addresses is still an anonymous server with
    // no authorization advertisement.
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/no401");
        fake.path_metadata_available = false;
        fake.root_metadata_available = false;
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/no401"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the MCP server advertises no authorization server"
    );
}

#[tokio::test]
async fn path_metadata_naming_another_resource_does_not_fall_back_to_the_origin_root() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/nochallenge");
        fake.path_resource = Some(format!("{base}/other"));
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/nochallenge"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(matches!(error, OAuthError::Protocol(_)), "{error}");
    assert!(error.to_string().contains("another resource"), "{error}");
    assert_eq!(fake.well_known_metadata.load(Ordering::SeqCst), 1);
    assert_eq!(
        fake.root_metadata.load(Ordering::SeqCst),
        0,
        "a document for another resource is not a 404"
    );
}

#[tokio::test]
async fn the_origin_root_is_tried_only_after_a_definite_not_found() {
    let resource = reqwest::Url::parse("https://mcp.example.com/mcp").unwrap();
    let addresses = protected_resource_metadata_urls(&resource).unwrap();
    assert_eq!(addresses.len(), 2);
    const ROOT: &str = "/.well-known/oauth-protected-resource";
    fn root_document() -> Value {
        json!({
            "resource": "https://mcp.example.com/mcp",
            "authorization_servers": ["https://auth.example.com"],
        })
    }

    // A published path-scoped document needs no root request.
    let root_requests = AtomicUsize::new(0);
    let document = protected_resource_with_root_fallback(&addresses, |address| {
        let root = address.path() == ROOT;
        let root_requests = &root_requests;
        async move {
            if root {
                root_requests.fetch_add(1, Ordering::SeqCst);
            }
            Ok(root_document())
        }
    })
    .await
    .unwrap();
    assert_eq!(document["resource"], "https://mcp.example.com/mcp");
    assert_eq!(
        root_requests.load(Ordering::SeqCst),
        0,
        "a published path-scoped document needs no root request"
    );

    // A definite 404 tries the origin root once and returns its document.
    let root_requests = AtomicUsize::new(0);
    let document = protected_resource_with_root_fallback(&addresses, |address| {
        let root = address.path() == ROOT;
        let root_requests = &root_requests;
        async move {
            if root {
                root_requests.fetch_add(1, Ordering::SeqCst);
                Ok(root_document())
            } else {
                Err(ProtectedResourceFailure::NotFound(OAuthError::Protocol(
                    "the protected resource metadata answered with HTTP 404".to_owned(),
                )))
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(document["resource"], "https://mcp.example.com/mcp");
    assert_eq!(root_requests.load(Ordering::SeqCst), 1);

    // Every other failure keeps its own error and never asks the origin root.
    for expected in [
        OAuthError::Protocol("the protected resource metadata answered with HTTP 500".to_owned()),
        OAuthError::Unreachable(
            "the protected resource metadata did not answer in time".to_owned(),
        ),
        OAuthError::Unreachable(
            "the protected resource metadata address is not allowed by the deployment's outbound \
             policy"
                .to_owned(),
        ),
        OAuthError::Protocol("the protected resource metadata names another resource".to_owned()),
    ] {
        let root_requests = AtomicUsize::new(0);
        let failure = ProtectedResourceFailure::Failed(expected.clone());
        let error = match protected_resource_with_root_fallback(&addresses, |address| {
            let root = address.path() == ROOT;
            let root_requests = &root_requests;
            let failure = failure.clone();
            async move {
                if root {
                    root_requests.fetch_add(1, Ordering::SeqCst);
                    Ok(root_document())
                } else {
                    Err(failure)
                }
            }
        })
        .await
        {
            Ok(_) => panic!("the path-scoped failure must not be replaced by the root document"),
            Err(failure) => failure.into_error(),
        };
        assert_eq!(error, expected);
        assert_eq!(
            root_requests.load(Ordering::SeqCst),
            0,
            "{expected} must not fall back"
        );
    }
}

#[tokio::test]
async fn an_advertised_origin_root_is_tried_only_after_a_404() {
    // A 404 at the path-scoped address falls back to the root document.
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/nochallenge");
        fake.path_metadata_available = false;
        fake
    })
    .await;
    assert!(
        OAuthClient::new()
            .advertises_authorization(&format!("{base}/nochallenge"), &headers())
            .await
    );
    assert_eq!(fake.well_known_metadata.load(Ordering::SeqCst), 1);
    assert_eq!(fake.root_metadata.load(Ordering::SeqCst), 1);

    // A server error is not a 404: no root request, no advertisement.
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/nochallenge");
        fake.path_metadata_status = Some(StatusCode::INTERNAL_SERVER_ERROR);
        fake
    })
    .await;
    assert!(
        !OAuthClient::new()
            .advertises_authorization(&format!("{base}/nochallenge"), &headers())
            .await
    );
    assert_eq!(fake.root_metadata.load(Ordering::SeqCst), 0);

    // A document naming another resource is not a 404 either.
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/nochallenge");
        fake.path_resource = Some(format!("{base}/other"));
        fake
    })
    .await;
    assert!(
        !OAuthClient::new()
            .advertises_authorization(&format!("{base}/nochallenge"), &headers())
            .await
    );
    assert_eq!(fake.root_metadata.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_origin_root_metadata_must_name_the_target_resource() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/nochallenge");
        fake.path_metadata_available = false;
        fake.root_resource = Some(format!("{base}/other"));
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/nochallenge"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("another resource"), "{error}");
    assert_eq!(fake.root_metadata.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_challenge_named_metadata_address_is_authoritative() {
    let (base, fake) = serve(Fake::new).await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            REDIRECT_BASE,
            &headers(),
            &OAuthClientChoice::dynamic(),
        )
        .await
        .unwrap();

    assert_eq!(plan.resource, format!("{base}/mcp"));
    assert_eq!(fake.challenged_metadata.load(Ordering::SeqCst), 1);
    assert_eq!(
        fake.well_known_metadata.load(Ordering::SeqCst),
        0,
        "a challenge-named document is fetched once, at the address it names"
    );
    assert_eq!(fake.root_metadata.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_missing_challenge_named_metadata_address_never_falls_back() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.challenged_metadata_available = false;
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
            .contains("the protected resource metadata answered with HTTP 404"),
        "{error}"
    );
    assert_eq!(fake.challenged_metadata.load(Ordering::SeqCst), 1);
    assert_eq!(
        fake.well_known_metadata.load(Ordering::SeqCst),
        0,
        "the path-scoped address is not tried behind a challenge-named one"
    );
    assert_eq!(fake.root_metadata.load(Ordering::SeqCst), 0);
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
    assert!(
        error
            .to_string()
            .contains("configure an OAuth client or connect with a personal access token"),
        "{error}"
    );
}

#[tokio::test]
async fn begin_uses_a_client_metadata_document_when_the_server_registers_no_clients() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.registration = Registration::Unsupported;
        fake.cimd_supported = true;
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            PUBLIC_REDIRECT_BASE,
            &headers(),
            &cimd_choice(Some("https://space.example")),
        )
        .await
        .unwrap();

    let key = issuer_key(&base);
    assert_eq!(
        plan.client_id,
        format!("https://space.example/.well-known/neha-oauth-client/{key}.json")
    );
    assert_eq!(
        plan.client_id,
        client_metadata_document_url("https://space.example", &base)
    );
    assert_eq!(
        plan.redirect_uri,
        format!("https://space.example/api/mcp/signin/{key}/callback")
    );
    assert_eq!(plan.client_secret, None, "a CIMD client has no secret");
    assert_eq!(plan.auth_method, OAuthTokenAuthMethod::None);
    assert_eq!(
        plan.client_source,
        OAuthClientSource::Dynamic,
        "a CIMD credential refreshes like a public client with no secret"
    );
    let query = parameters(&plan.authorize_url);
    assert_eq!(query["client_id"], plan.client_id);
    assert_eq!(query["redirect_uri"], plan.redirect_uri);
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["resource"], plan.resource);
    assert!(
        fake.registrations.lock().unwrap().is_empty(),
        "CIMD makes no registration request"
    );
    assert_eq!(fake.challenged_metadata.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn dynamic_registration_is_preferred_when_the_server_also_supports_cimd() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.cimd_supported = true;
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            PUBLIC_REDIRECT_BASE,
            &headers(),
            &cimd_choice(Some("https://space.example")),
        )
        .await
        .unwrap();

    assert_eq!(plan.client_id, "client-1");
    assert_eq!(fake.registrations.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_configured_client_wins_over_a_client_metadata_document() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.registration = Registration::Unsupported;
        fake.cimd_supported = true;
        fake
    })
    .await;
    let choice = OAuthClientChoice {
        client_id: Some("configured".to_owned()),
        ..cimd_choice(Some("https://space.example"))
    };
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            PUBLIC_REDIRECT_BASE,
            &headers(),
            &choice,
        )
        .await
        .unwrap();

    assert_eq!(plan.client_id, "configured");
    assert!(fake.registrations.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_client_metadata_document_needs_a_public_https_origin() {
    for (origin, redirect_base) in [
        (None, REDIRECT_BASE),
        (Some("http://127.0.0.1:41111"), REDIRECT_BASE),
        (
            Some("https://localhost:8443"),
            "https://localhost:8443/api/mcp/signin",
        ),
        (
            Some("https://127.0.0.1"),
            "https://127.0.0.1/api/mcp/signin",
        ),
        (
            Some("https://192.168.1.10"),
            "https://192.168.1.10/api/mcp/signin",
        ),
        (Some("https://[::1]"), "https://[::1]/api/mcp/signin"),
    ] {
        let (base, fake) = serve(|base| {
            let mut fake = Fake::new(base);
            fake.registration = Registration::Unsupported;
            fake.cimd_supported = true;
            fake
        })
        .await;
        let error = OAuthClient::new()
            .begin(
                &format!("{base}/mcp"),
                redirect_base,
                &headers(),
                &cimd_choice(origin),
            )
            .await
            .unwrap_err();

        assert!(
            error.to_string().contains(
                "requires a client metadata document, which needs a public HTTPS Space origin"
            ),
            "{origin:?}: {error}"
        );
        assert!(
            fake.registrations.lock().unwrap().is_empty(),
            "{origin:?}: a refused CIMD flow registers no client"
        );
    }
}

#[tokio::test]
async fn a_cimd_flow_with_a_redirect_outside_the_metadata_origin_is_refused() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.registration = Registration::Unsupported;
        fake.cimd_supported = true;
        fake
    })
    .await;
    let error = OAuthClient::new()
        .begin(
            &format!("{base}/mcp"),
            "https://other.example/api/mcp/signin",
            &headers(),
            &cimd_choice(Some("https://space.example")),
        )
        .await
        .unwrap_err();

    assert!(
        error.to_string().contains("public HTTPS Space origin"),
        "{error}"
    );
}

#[tokio::test]
async fn a_root_fallback_and_a_client_metadata_document_combine() {
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.resource = format!("{base}/nochallenge");
        fake.path_metadata_available = false;
        fake.registration = Registration::Unsupported;
        fake.cimd_supported = true;
        fake
    })
    .await;
    let plan = OAuthClient::new()
        .begin(
            &format!("{base}/nochallenge"),
            PUBLIC_REDIRECT_BASE,
            &headers(),
            &cimd_choice(Some("https://space.example")),
        )
        .await
        .unwrap();

    assert_eq!(
        plan.client_id,
        client_metadata_document_url("https://space.example", &base)
    );
    assert_eq!(fake.well_known_metadata.load(Ordering::SeqCst), 1);
    assert_eq!(fake.root_metadata.load(Ordering::SeqCst), 1);
    assert!(fake.registrations.lock().unwrap().is_empty());
}

#[tokio::test]
async fn authorization_info_reports_whether_the_server_accepts_a_client_metadata_document() {
    for supported in [false, true] {
        let (base, _fake) = serve(move |base| {
            let mut fake = Fake::new(base);
            fake.cimd_supported = supported;
            fake
        })
        .await;
        let info = OAuthClient::new()
            .authorization_info(&format!("{base}/mcp"), REDIRECT_BASE, &headers())
            .await
            .unwrap();

        assert_eq!(info.client_id_metadata_document_supported, supported);
    }
}

#[test]
fn the_client_metadata_capability_is_an_optional_boolean() {
    assert!(advertises_client_metadata_documents(&json!({
        "client_id_metadata_document_supported": true,
    })));
    for metadata in [
        json!({}),
        json!({"client_id_metadata_document_supported": false}),
        json!({"client_id_metadata_document_supported": "true"}),
        json!({"client_id_metadata_document_supported": 1}),
    ] {
        assert!(
            !advertises_client_metadata_documents(&metadata),
            "{metadata}"
        );
    }
}

#[test]
fn a_client_metadata_origin_must_be_public_https() {
    assert_eq!(
        public_https_origin("https://space.example").as_deref(),
        Some("https://space.example")
    );
    assert_eq!(
        public_https_origin("https://Space.Example:443/").as_deref(),
        Some("https://space.example")
    );
    assert_eq!(
        public_https_origin("https://space.example:8443").as_deref(),
        Some("https://space.example:8443")
    );
    for origin in [
        "http://space.example",
        "https://localhost",
        "https://space.localhost",
        "https://127.0.0.1",
        "https://10.0.0.1",
        "https://172.16.0.1",
        "https://192.168.1.10",
        "https://169.254.169.254",
        "https://[::1]",
        "https://[fd00::1]",
        "https://[fe80::1]",
        "https://[ff02::1]",
        "https://[fec0::1]",
        "https://[2001::1]",
        "https://[2002::1]",
        "https://[64:ff9b::1]",
        "https://space.internal",
        "https://intranet",
        "https://user:password@space.example",
        "https://space.example/path",
        "https://space.example/?query=1",
    ] {
        assert_eq!(public_https_origin(origin), None, "{origin}");
    }
}

#[test]
fn the_client_metadata_host_reuses_the_public_address_policy() {
    for host in [
        "localhost",
        "space.localhost",
        "space.local",
        "space.internal",
        "internal",
        "intranet",
        "10.0.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "100.64.0.1",
        "192.0.0.1",
        "192.0.2.1",
        "192.31.196.1",
        "192.52.193.1",
        "192.175.48.1",
        "192.88.99.1",
        "198.18.0.1",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "0.0.0.0",
        "255.255.255.255",
        "::1",
        "[::1]",
        "::",
        "fe80::1",
        "fc00::1",
        "fec0::1",
        "ff00::1",
        "ff02::1",
        "2001::1",
        "2001:3::1",
        "2001:4:112::1",
        "2001:30::1",
        "2002::1",
        "2001:db8::1",
        "64:ff9b::1",
        "64:ff9b:1::1",
        "5f00::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
    ] {
        assert!(!host_is_public(host), "{host} must not be public");
    }
    for host in [
        "space.example",
        "mcp.example.com",
        "8.8.8.8",
        "1.1.1.1",
        "2606:4700:4700::1111",
        "2001:4860:4860::8888",
        "[2606:4700:4700::1111]",
    ] {
        assert!(host_is_public(host), "{host} must be public");
    }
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
async fn finish_asks_the_token_endpoint_for_a_json_answer() {
    // GitHub's token endpoint answers form-encoded unless the request asks for
    // JSON, so a client that omits Accept cannot parse its bearer token.
    let (base, fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.token = TokenAnswer::JsonOnlyWhenAccepted;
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
    let tokens = client.finish(&plan, "authorization-code").await.unwrap();

    assert_eq!(tokens.access_token, "access-1");
    let requests = fake.token_requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]
            .0
            .get(ACCEPT)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
}

#[tokio::test]
async fn a_token_error_in_a_successful_response_is_refused_without_provider_text() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.token = TokenAnswer::ErrorOk {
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
    let error = client
        .finish(&plan, "secret-authorization-code")
        .await
        .unwrap_err();
    let message = error.to_string();

    assert!(
        matches!(&error, OAuthError::Refused(code) if code == "invalid_grant"),
        "{error}"
    );
    assert!(message.contains("invalid_grant"), "{message}");
    // The 200 body's error wins over its token-shaped fields, and provider
    // text never enters the error.
    assert!(!message.contains("secret code"), "{message}");
    assert!(!message.contains("secret-token"), "{message}");
    assert!(!message.contains("secret-authorization-code"), "{message}");
}

#[tokio::test]
async fn a_successful_response_naming_an_unknown_error_code_is_refused_without_the_code() {
    let (base, _fake) = serve(|base| {
        let mut fake = Fake::new(base);
        fake.token = TokenAnswer::ErrorOk {
            code: "bad_verification_code",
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
    let strict = crate::SecurityPolicy {
        allow_private_endpoints: false,
        ..crate::SecurityPolicy::default()
    };
    for address in [
        "https://127.0.0.1/token",
        "https://169.254.169.254/latest/meta-data",
        "https://10.0.0.5/mcp",
        "https://[::1]/mcp",
    ] {
        let url = reqwest::Url::parse(address).unwrap();
        let error = super::require_secure_url(&url, "the MCP server URL", &strict).unwrap_err();
        assert!(
            matches!(error, OAuthError::Protocol(_)),
            "{address}: {error}"
        );
        assert!(!super::endpoint_allowed(address, &strict), "{address}");
    }

    let allowlisted = crate::SecurityPolicy {
        allow_private_endpoints: false,
        outbound_allowlist: Arc::from([crate::OutboundAllowEntry::parse("10.0.0.0/24").unwrap()]),
        ..crate::SecurityPolicy::default()
    };
    assert!(super::endpoint_allowed(
        "https://10.0.0.5/token",
        &allowlisted
    ));
    assert!(!super::endpoint_allowed(
        "https://169.254.169.254/token",
        &allowlisted
    ));

    let proxied = crate::SecurityPolicy {
        allow_private_endpoints: false,
        outbound_proxy: Some(Arc::from("http://egress-proxy:3128")),
        ..crate::SecurityPolicy::default()
    };
    assert!(super::endpoint_allowed("https://10.0.0.5/token", &proxied));
    // Transport scheme rules still apply even when an outbound proxy is set.
    assert!(!super::endpoint_allowed("http://10.0.0.5/token", &proxied));
}

#[test]
fn a_strict_policy_allows_a_public_https_endpoint() {
    let strict = crate::SecurityPolicy {
        allow_private_endpoints: false,
        ..crate::SecurityPolicy::default()
    };
    assert!(super::Target::parse("https://mcp.example.com/mcp", &strict).is_ok());
    let url = reqwest::Url::parse("https://mcp.example.com/mcp").unwrap();
    assert!(super::require_secure_url(&url, "the MCP server URL", &strict).is_ok());
}

#[test]
fn allowing_private_endpoints_keeps_the_previous_reach() {
    let permissive = crate::SecurityPolicy::default();
    let loopback = reqwest::Url::parse("https://127.0.0.1:8443/mcp").unwrap();
    assert!(super::require_secure_url(&loopback, "the MCP server URL", &permissive).is_ok());
    // The transport rule itself is unchanged: plain HTTP stays loopback-only.
    let public_http = reqwest::Url::parse("http://mcp.example.com/mcp").unwrap();
    assert!(super::require_secure_url(&public_http, "the MCP server URL", &permissive).is_err());
}

#[tokio::test]
async fn a_strict_client_refuses_an_ip_literal_before_connecting() {
    let security = crate::SecurityPolicy {
        allow_private_endpoints: false,
        ..crate::SecurityPolicy::default()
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

#[test]
fn the_protected_resource_address_and_identifier_follow_rfc_9728() {
    let with_path = reqwest::Url::parse("https://mcp.example.com/mcp").unwrap();
    assert_eq!(
        super::protected_resource_metadata_url(&with_path)
            .unwrap()
            .as_str(),
        "https://mcp.example.com/.well-known/oauth-protected-resource/mcp"
    );
    let root = reqwest::Url::parse("https://mcp.example.com/").unwrap();
    assert_eq!(
        super::protected_resource_metadata_url(&root)
            .unwrap()
            .as_str(),
        "https://mcp.example.com/.well-known/oauth-protected-resource"
    );
    let parsed = reqwest::Url::parse("https://MCP.Example.com:443/mcp").unwrap();
    assert_eq!(
        super::canonical_identifier("https://MCP.Example.com:443/mcp", &parsed),
        "https://mcp.example.com/mcp"
    );
}
