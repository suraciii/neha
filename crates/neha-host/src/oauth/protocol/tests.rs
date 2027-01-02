use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse as _, Response};
use axum::routing::{get, post};
use jsonwebtoken::{EncodingKey, Header as JwtHeader, encode};
use p256::elliptic_curve::sec1::ToSec1Point as _;
use p256::pkcs8::EncodePrivateKey as _;
use rsa::pkcs1::DecodeRsaPrivateKey as _;
use rsa::traits::PublicKeyParts as _;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::net::TcpListener;

use super::*;
use std::sync::OnceLock;

async fn verify_id_token(
    client: &reqwest::Client,
    endpoints: &OidcEndpoints,
    token: &str,
    rules: &IdTokenRules<'_>,
    access_token: Option<&str>,
    egress: &SecurityPolicy,
) -> Result<Identity, ProtocolError> {
    super::verify_id_token(
        client,
        &JwksCache::new(),
        endpoints,
        token,
        rules,
        access_token,
        egress,
    )
    .await
}

/// The client identifier every test token is issued for.
const AUDIENCE: &str = "neha-test-client";

/// The nonce every test sign-in starts with.
const NONCE: &str = "nonce-abc";

/// One request the fake provider received.
#[derive(Clone, Debug, Default)]
struct Recorded {
    path: String,
    user_agent: Option<String>,
    accept: Option<String>,
    authorization: Option<String>,
    form: TokenForm,
}

/// The form fields both token endpoints accept.
#[derive(Clone, Debug, Default, Deserialize)]
struct TokenForm {
    grant_type: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    redirect_uri: Option<String>,
    code: Option<String>,
    code_verifier: Option<String>,
}

/// The answers one fake provider scripts.
struct FakeState {
    base: String,
    published_issuer: String,
    discovery_document: Option<Value>,
    jwks: Value,
    jwks_fetches: usize,
    token: Value,
    token_status: u16,
    token_failure: String,
    userinfo: Value,
    userinfo_status: u16,
    github_user: Value,
    github_emails: Value,
    requests: Vec<Recorded>,
}

type Fake = Arc<Mutex<FakeState>>;

fn header(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn record(state: &mut FakeState, path: &str, headers: &HeaderMap, form: TokenForm) {
    state.requests.push(Recorded {
        path: path.to_owned(),
        user_agent: header(headers, reqwest::header::USER_AGENT),
        accept: header(headers, reqwest::header::ACCEPT),
        authorization: header(headers, reqwest::header::AUTHORIZATION),
        form,
    });
}

async fn fake_discovery(State(state): State<Fake>, headers: HeaderMap) -> Response {
    let mut state = state.lock().expect("the fake provider state");
    record(
        &mut state,
        "/.well-known/openid-configuration",
        &headers,
        TokenForm::default(),
    );
    let base = state.base.clone();
    let published = state.published_issuer.clone();
    let document = state.discovery_document.clone().unwrap_or_else(|| {
        json!({
            "issuer": published,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "jwks_uri": format!("{base}/jwks"),
            "userinfo_endpoint": format!("{base}/userinfo"),
        })
    });
    drop(state);

    axum::Json(document).into_response()
}

async fn fake_jwks(State(state): State<Fake>, headers: HeaderMap) -> Response {
    let mut state = state.lock().expect("the fake provider state");
    state.jwks_fetches += 1;
    let keys = state.jwks.clone();
    record(&mut state, "/jwks", &headers, TokenForm::default());
    drop(state);

    axum::Json(keys).into_response()
}

async fn fake_token(
    State(state): State<Fake>,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Response {
    let mut state = state.lock().expect("the fake provider state");
    let status = state.token_status;
    let body = state.token.clone();
    let failure = state.token_failure.clone();
    record(&mut state, "/token", &headers, form);
    drop(state);

    if status != 200 {
        return (
            StatusCode::from_u16(status).expect("a scripted status"),
            failure,
        )
            .into_response();
    }

    axum::Json(body).into_response()
}

async fn fake_userinfo(State(state): State<Fake>, headers: HeaderMap) -> Response {
    let mut state = state.lock().expect("the fake provider state");
    let status = state.userinfo_status;
    let body = state.userinfo.clone();
    record(&mut state, "/userinfo", &headers, TokenForm::default());
    drop(state);

    if status != 200 {
        return StatusCode::from_u16(status)
            .expect("a scripted status")
            .into_response();
    }

    axum::Json(body).into_response()
}

async fn fake_github_user(State(state): State<Fake>, headers: HeaderMap) -> Response {
    let mut state = state.lock().expect("the fake provider state");
    let body = state.github_user.clone();
    record(&mut state, "/user", &headers, TokenForm::default());
    drop(state);

    axum::Json(body).into_response()
}

async fn fake_github_emails(State(state): State<Fake>, headers: HeaderMap) -> Response {
    let mut state = state.lock().expect("the fake provider state");
    let body = state.github_emails.clone();
    record(&mut state, "/user/emails", &headers, TokenForm::default());
    drop(state);

    axum::Json(body).into_response()
}

/// A loopback provider whose answers one test scripts.
struct FakeIdp {
    state: Fake,
    task: tokio::task::JoinHandle<()>,
}

impl FakeIdp {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a fake provider listener");
        let address = listener.local_addr().expect("a fake provider address");
        let base = format!("http://{address}");
        let state: Fake = Arc::new(Mutex::new(FakeState {
            base: base.clone(),
            published_issuer: base,
            discovery_document: None,
            jwks: json!({ "keys": [] }),
            jwks_fetches: 0,
            token: json!({}),
            token_status: 200,
            token_failure: String::new(),
            userinfo: json!({}),
            userinfo_status: 200,
            github_user: json!({}),
            github_emails: json!([]),
            requests: Vec::new(),
        }));
        let router = Router::new()
            .route("/.well-known/openid-configuration", get(fake_discovery))
            .route("/jwks", get(fake_jwks))
            .route("/token", post(fake_token))
            .route("/userinfo", get(fake_userinfo))
            .route("/user", get(fake_github_user))
            .route("/user/emails", get(fake_github_emails))
            .with_state(Arc::clone(&state));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        Self { state, task }
    }

    fn issuer(&self) -> String {
        self.state
            .lock()
            .expect("the fake provider state")
            .base
            .clone()
    }

    fn endpoints(&self) -> OidcEndpoints {
        let base = self.issuer();

        OidcEndpoints {
            issuer: base.clone(),
            authorization_endpoint: format!("{base}/authorize"),
            token_endpoint: format!("{base}/token"),
            jwks_uri: format!("{base}/jwks"),
            userinfo_endpoint: Some(format!("{base}/userinfo")),
        }
    }

    fn endpoints_without_userinfo(&self) -> OidcEndpoints {
        OidcEndpoints {
            userinfo_endpoint: None,
            ..self.endpoints()
        }
    }

    fn set_published_issuer(&self, issuer: &str) {
        self.state
            .lock()
            .expect("the fake provider state")
            .published_issuer = issuer.to_owned();
    }

    fn set_discovery_document(&self, document: Value) {
        self.state
            .lock()
            .expect("the fake provider state")
            .discovery_document = Some(document);
    }

    fn set_jwks(&self, jwks: Value) {
        self.state.lock().expect("the fake provider state").jwks = jwks;
    }

    fn jwks_fetches(&self) -> usize {
        self.state
            .lock()
            .expect("the fake provider state")
            .jwks_fetches
    }

    fn set_token(&self, token: Value) {
        self.state.lock().expect("the fake provider state").token = token;
    }

    fn set_token_status(&self, status: u16) {
        self.state
            .lock()
            .expect("the fake provider state")
            .token_status = status;
    }

    fn set_token_failure(&self, text: &str) {
        self.state
            .lock()
            .expect("the fake provider state")
            .token_failure = text.to_owned();
    }

    fn set_userinfo(&self, userinfo: Value) {
        self.state.lock().expect("the fake provider state").userinfo = userinfo;
    }

    fn set_userinfo_status(&self, status: u16) {
        self.state
            .lock()
            .expect("the fake provider state")
            .userinfo_status = status;
    }

    fn set_github_user(&self, user: Value) {
        self.state
            .lock()
            .expect("the fake provider state")
            .github_user = user;
    }

    fn set_github_emails(&self, emails: Value) {
        self.state
            .lock()
            .expect("the fake provider state")
            .github_emails = emails;
    }

    fn requests_to(&self, path: &str) -> Vec<Recorded> {
        self.state
            .lock()
            .expect("the fake provider state")
            .requests
            .iter()
            .filter(|request| request.path == path)
            .cloned()
            .collect()
    }
}

impl Drop for FakeIdp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// One outbound proxy that records the target each request names.
struct FakeProxy {
    base: String,
    requests: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

async fn fake_proxy(
    axum::extract::State(requests): axum::extract::State<Arc<Mutex<Vec<String>>>>,
    uri: axum::http::Uri,
) -> Response {
    requests
        .lock()
        .expect("the fake proxy state")
        .push(uri.to_string());

    axum::Json(json!({ "via": "proxy" })).into_response()
}

impl FakeProxy {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a fake proxy listener");
        let address = listener.local_addr().expect("a fake proxy address");
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new()
            .fallback(axum::routing::any(fake_proxy))
            .with_state(Arc::clone(&requests));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        Self {
            base: format!("http://{address}"),
            requests,
            task,
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("the fake proxy state").clone()
    }
}

impl Drop for FakeProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// One signing key the fake provider publishes.
struct TestKey {
    kid: &'static str,
    encoding: EncodingKey,
    jwk: Value,
}

/// The RSA-2048 key every RS256 case signs with.
fn rsa_key() -> &'static TestKey {
    static KEY: OnceLock<TestKey> = OnceLock::new();

    KEY.get_or_init(|| {
        let der = crate::test_keys::RSA_2048_PKCS1_DER;
        let private = rsa::PrivateKey::from_pkcs1_der(der).expect("a test RSA key");

        TestKey {
            kid: "rsa-1",
            encoding: EncodingKey::from_rsa_der(der),
            jwk: json!({
                "kty": "RSA",
                "use": "sig",
                "alg": "RS256",
                "kid": "rsa-1",
                "n": URL_SAFE_NO_PAD.encode(private.n_bytes()),
                "e": URL_SAFE_NO_PAD.encode(private.e_bytes()),
            }),
        }
    })
}

/// The deterministic P-256 key every ES256 case signs with.
fn ec_key() -> &'static TestKey {
    static KEY: OnceLock<TestKey> = OnceLock::new();

    KEY.get_or_init(|| {
        // A fixed scalar keeps the suite deterministic. This key protects
        // nothing: it is public test material.
        let secret = p256::SecretKey::from_slice(&[0x42; 32]).expect("a test P-256 key");
        let point = secret.public_key().to_sec1_point(false);
        let pkcs8 = secret.to_pkcs8_der().expect("a PKCS#8 key");

        TestKey {
            kid: "ec-1",
            encoding: EncodingKey::from_ec_der(pkcs8.as_bytes()),
            jwk: json!({
                "kty": "EC",
                "crv": "P-256",
                "use": "sig",
                "alg": "ES256",
                "kid": "ec-1",
                "x": URL_SAFE_NO_PAD.encode(&point.x().expect("the x coordinate")[..]),
                "y": URL_SAFE_NO_PAD.encode(&point.y().expect("the y coordinate")[..]),
            }),
        }
    })
}

/// The claims of a token that should verify.
fn claims(issuer: &str, now: i64) -> Value {
    json!({
        "iss": issuer,
        "aud": AUDIENCE,
        "sub": "subject-1",
        "iat": now,
        "exp": now + 300,
        "nonce": NONCE,
        "email": "person@example.com",
        "email_verified": true,
        "name": "Person Example",
    })
}

/// The rules a token from one fake provider is checked under.
fn rules(issuer: &str, now: i64) -> IdTokenRules<'_> {
    IdTokenRules {
        expected_issuer: issuer,
        audience: AUDIENCE,
        nonce: Some(NONCE),
        microsoft_tenant: None,
        require_email: true,
        now,
    }
}

/// The rules a Microsoft token of one tenant mode is checked under.
fn microsoft_rules(expected_issuer: &str, mode: MicrosoftTenantMode, now: i64) -> IdTokenRules<'_> {
    IdTokenRules {
        microsoft_tenant: Some(mode),
        ..rules(expected_issuer, now)
    }
}

/// The claims of a token Microsoft signed for one tenant.
fn microsoft_claims(tenant: &str, now: i64) -> Value {
    json!({
        "iss": format!("https://login.microsoftonline.com/{tenant}/v2.0"),
        "aud": AUDIENCE,
        "sub": "subject-1",
        "iat": now,
        "exp": now + 300,
        "nonce": NONCE,
        "tid": tenant,
        "email": "person@example.com",
        "name": "Person Example",
    })
}

/// The client request config every test may use.
fn client() -> reqwest::Client {
    build_client(&egress()).expect("the test sign-in client")
}

/// The outbound policy a Local deployment or a test uses.
fn egress() -> SecurityPolicy {
    SecurityPolicy {
        allow_private_endpoints: true,
        ..SecurityPolicy::default()
    }
}

/// The outbound policy a hosted deployment uses.
fn hosted_egress() -> SecurityPolicy {
    SecurityPolicy {
        allow_private_endpoints: false,
        ..SecurityPolicy::default()
    }
}

/// One signed identity token.
fn id_token(key: &TestKey, algorithm: Algorithm, claims: &Value) -> String {
    let mut header = JwtHeader::new(algorithm);
    header.kid = Some(key.kid.to_owned());

    encode(&header, claims, &key.encoding).expect("a signed identity token")
}

/// A real `alg: none` token: header and claims, signed by nobody.
fn unsigned_token(claims: &Value) -> String {
    let header = json!({ "alg": "none", "typ": "JWT" });

    format!(
        "{}.{}.",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).expect("a header")),
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).expect("claims"))
    )
}

/// A real HS256 token signed with a shared secret the provider never
/// published: the algorithm-confusion attack a public-key verifier refuses.
fn hmac_token(claims: &Value) -> String {
    let key = EncodingKey::from_secret(b"a shared secret the provider never published")
        .expect("a test secret");

    encode(&JwtHeader::new(Algorithm::HS256), claims, &key).expect("a signed HMAC token")
}

#[tokio::test]
async fn discovery_reads_the_published_endpoints() {
    let idp = FakeIdp::start().await;
    idp.set_published_issuer(&format!("{}/", idp.issuer()));

    let endpoints = discover(&client(), &idp.issuer(), &egress())
        .await
        .expect("the discovery document");
    assert_eq!(endpoints.issuer, format!("{}/", idp.issuer()));
    assert_eq!(
        endpoints.authorization_endpoint,
        format!("{}/authorize", idp.issuer())
    );
    assert_eq!(endpoints.token_endpoint, format!("{}/token", idp.issuer()));
    assert_eq!(endpoints.jwks_uri, format!("{}/jwks", idp.issuer()));
    assert_eq!(
        endpoints.userinfo_endpoint,
        Some(format!("{}/userinfo", idp.issuer()))
    );
    let requests = idp.requests_to("/.well-known/openid-configuration");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].user_agent.as_deref(), Some(USER_AGENT));
    assert_eq!(requests[0].accept.as_deref(), Some("application/json"));
}

#[test]
fn a_microsoft_sentinel_issuer_accepts_the_published_tenant_template() {
    let template = "https://login.microsoftonline.com/{tenantid}/v2.0";
    for sentinel in [
        "https://login.microsoftonline.com/common/v2.0",
        "https://login.microsoftonline.com/organizations/v2.0",
        "https://login.microsoftonline.com/consumers/v2.0",
    ] {
        assert!(discovery_issuer_matches(template, sentinel), "{sentinel}");
        assert!(discovery_issuer_matches(sentinel, template), "{sentinel}");
        // The substitution belongs to discovery: a signed token is compared
        // strictly, and its tenant comes from `tid`.
        assert!(!same_issuer(template, sentinel), "{sentinel}");
    }
    // A concrete tenant is its own issuer and keeps matching itself.
    let tenant = "https://login.microsoftonline.com/7f1d2c3b-0000-4000-8000-000000000000/v2.0";
    assert!(same_issuer(tenant, tenant));
    // A configured tenant is never answered with the template.
    assert!(!discovery_issuer_matches(template, tenant));
    assert!(!discovery_issuer_matches(tenant, template));
    assert!(discovery_issuer_matches(tenant, tenant));
    // A sentinel is answered either with the consumer tenant or with the
    // template: `consumers` names the consumer tenant and nothing else.
    let consumer = "https://login.microsoftonline.com/9188040d-6c67-4c5b-b112-36a304b66dad/v2.0";
    assert!(discovery_issuer_matches(
        consumer,
        "https://login.microsoftonline.com/consumers/v2.0"
    ));
    assert!(!discovery_issuer_matches(
        tenant,
        "https://login.microsoftonline.com/consumers/v2.0"
    ));
    // `common` and `organizations` publish the template and nothing else, so
    // a concrete organization answer is not one of their issuers.
    for sentinel in ["common", "organizations"] {
        let requested = format!("https://login.microsoftonline.com/{sentinel}/v2.0");
        assert!(!discovery_issuer_matches(tenant, &requested), "{sentinel}");
        assert!(
            !discovery_issuer_matches(consumer, &requested),
            "{sentinel}"
        );
        assert!(
            discovery_issuer_matches(template, &requested),
            "{sentinel} publishes the template"
        );
    }
    // Another host, another API version, or an extra segment is another
    // provider.
    assert!(!discovery_issuer_matches(
        "https://login.example.com/{tenantid}/v2.0",
        "https://login.example.com/common/v2.0"
    ));
    assert!(!discovery_issuer_matches(
        "https://login.microsoftonline.com/{tenantid}/v1.0",
        "https://login.microsoftonline.com/common/v2.0"
    ));
    assert!(!discovery_issuer_matches(
        "https://login.microsoftonline.com/{tenantid}/v2.0/extra",
        "https://login.microsoftonline.com/common/v2.0"
    ));
    assert!(!discovery_issuer_matches(
        "http://login.microsoftonline.com/{tenantid}/v2.0",
        "http://login.microsoftonline.com/common/v2.0"
    ));
    // The substitution never carries extra addressing: a query, a fragment,
    // user information, or a port names something other than the issuer.
    for (published, requested) in [
        (
            "https://login.microsoftonline.com/{tenantid}/v2.0?x=1",
            "https://login.microsoftonline.com/common/v2.0",
        ),
        (
            "https://login.microsoftonline.com/{tenantid}/v2.0#x",
            "https://login.microsoftonline.com/common/v2.0",
        ),
        (
            "https://login.microsoftonline.com/{tenantid}/v2.0",
            "https://login.microsoftonline.com/common/v2.0?x=1",
        ),
        (
            "https://user:secret@login.microsoftonline.com/{tenantid}/v2.0",
            "https://login.microsoftonline.com/common/v2.0",
        ),
        (
            "https://login.microsoftonline.com:8443/{tenantid}/v2.0",
            "https://login.microsoftonline.com/common/v2.0",
        ),
    ] {
        assert!(
            !discovery_issuer_matches(published, requested),
            "{published} vs {requested}"
        );
    }
    // A token's tenant and issuer name each other, under every sentinel.
    for mode in [
        MicrosoftTenantMode::Common,
        MicrosoftTenantMode::Organizations,
    ] {
        assert!(microsoft_tenant_allowed(
            Some("7f1d2c3b-0000-4000-8000-000000000000"),
            "https://login.microsoftonline.com/7f1d2c3b-0000-4000-8000-000000000000/v2.0",
            mode
        ));
        assert!(!microsoft_tenant_allowed(
            None,
            "https://login.microsoftonline.com/7f1d2c3b-0000-4000-8000-000000000000/v2.0",
            mode
        ));
        assert!(!microsoft_tenant_allowed(
            Some("7f1d2c3b-0000-4000-8000-000000000000"),
            "https://login.microsoftonline.com/other-tenant/v2.0",
            mode
        ));
    }
}

#[tokio::test]
async fn discovery_refuses_another_issuer() {
    let idp = FakeIdp::start().await;
    idp.set_published_issuer("https://another.example");

    let error = discover(&client(), &idp.issuer(), &egress())
        .await
        .expect_err("a document naming another issuer");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
}

#[tokio::test]
async fn discovery_refuses_insecure_and_private_addresses() {
    let idp = FakeIdp::start().await;
    let client = client();

    // Plain HTTP away from loopback is not an endpoint.
    let error = discover(&client, "http://idp.example.test", &egress())
        .await
        .expect_err("a plain-HTTP issuer");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    // An issuer carrying credentials is refused.
    let credentialed = format!("http://user:secret@{}", idp.issuer());
    let error = discover(&client, &credentialed, &egress())
        .await
        .expect_err("an issuer with credentials");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    // A deployment that refuses private endpoints refuses loopback.
    let error = discover(&client, &idp.issuer(), &hosted_egress())
        .await
        .expect_err("a loopback issuer under a hosted policy");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
}

#[tokio::test]
async fn discovery_refuses_endpoints_that_break_the_address_rule() {
    let idp = FakeIdp::start().await;
    let base = idp.issuer();
    let document = |token_endpoint: &str, jwks_uri: &str| {
        json!({
            "issuer": base.clone(),
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": token_endpoint,
            "jwks_uri": jwks_uri,
        })
    };

    idp.set_discovery_document(document(
        "http://idp.example.test/token",
        &format!("{base}/jwks"),
    ));
    let error = discover(&client(), &base, &egress())
        .await
        .expect_err("a plain-HTTP token endpoint");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    idp.set_discovery_document(document(
        &format!("{base}/token"),
        &format!("{base}/jwks#hint"),
    ));
    let error = discover(&client(), &base, &egress())
        .await
        .expect_err("a fragment-bearing signing key endpoint");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
}

#[test]
fn a_hosted_policy_refuses_cleartext_and_loopback_published_endpoints() {
    // Every address a discovery document publishes is an endpoint, and a
    // deployment that refuses private endpoints refuses this machine: a
    // cleartext or loopback endpoint would send the browser, the client
    // secret, or the authorization code somewhere the policy forbids.
    for (field, what) in [
        ("authorization_endpoint", "the authorization endpoint"),
        ("token_endpoint", "the token endpoint"),
        ("jwks_uri", "the signing key endpoint"),
        ("userinfo_endpoint", "the user information endpoint"),
    ] {
        for endpoint in [
            "http://localhost/x",
            "http://localhost./x",
            "http://127.0.0.1/x",
            "http://127.9.9.9/x",
            "http://[::1]/x",
            "https://localhost/x",
            "https://127.0.0.1/x",
            "http://idp.example.test/x",
        ] {
            let document: serde_json::Map<String, Value> =
                [(field.to_owned(), json!(endpoint))].into_iter().collect();
            match published_endpoint(&document, field, what, &hosted_egress()) {
                Err(ProtocolError::Refused(_)) => {}
                other => panic!("{field} accepted {endpoint}: {other:?}"),
            }
        }
        // The same loopback provider is one Local deployment's own machine.
        let document: serde_json::Map<String, Value> =
            [(field.to_owned(), json!("http://127.0.0.1:8099/x"))]
                .into_iter()
                .collect();
        assert!(
            published_endpoint(&document, field, what, &egress()).is_ok(),
            "{field} refused a Local deployment's own provider"
        );
    }
}

#[tokio::test]
async fn an_authorization_url_refuses_an_endpoint_the_deployment_cannot_reach() {
    let scopes = ["openid".to_owned()];
    for endpoint in [
        "http://localhost/authorize",
        "http://127.0.0.1/authorize",
        "https://localhost/authorize",
    ] {
        let request = AuthorizeRequest {
            authorization_endpoint: endpoint,
            client_id: "client-id",
            redirect_uri: "https://neha.example/api/host/oauth/corp/callback",
            scopes: &scopes,
            state: "state",
            nonce: Some(NONCE),
            code_challenge: "challenge",
        };
        assert!(
            authorize_url(&request, &hosted_egress()).is_err(),
            "{endpoint}"
        );
        // A Local deployment signs in with the provider on its own machine.
        assert!(authorize_url(&request, &egress()).is_ok(), "{endpoint}");
    }

    let request = AuthorizeRequest {
        authorization_endpoint: "http://localhost/login/oauth/authorize",
        client_id: "client-id",
        redirect_uri: "https://neha.example/api/host/oauth/github/callback",
        scopes: &[],
        state: "state",
        nonce: None,
        code_challenge: "challenge",
    };
    let endpoints = GitHubEndpoints {
        authorize: "http://localhost/login/oauth/authorize".to_owned(),
        ..GitHubEndpoints::default()
    };
    assert!(
        github_authorize_url(&request, &endpoints, &hosted_egress())
            .await
            .is_err()
    );
}

#[test]
fn the_discovery_address_follows_the_issuers_own_path() {
    for (issuer, expected) in [
        (
            "https://idp.example",
            "https://idp.example/.well-known/openid-configuration",
        ),
        (
            "https://idp.example/",
            "https://idp.example/.well-known/openid-configuration",
        ),
        (
            "https://idp.example/oauth2",
            "https://idp.example/oauth2/.well-known/openid-configuration",
        ),
        (
            "https://idp.example/oauth2/",
            "https://idp.example/oauth2/.well-known/openid-configuration",
        ),
    ] {
        let url = openid_configuration_url(&reqwest::Url::parse(issuer).expect("an issuer"));
        assert_eq!(url.as_str(), expected, "{issuer}");
    }

    // A path that begins with another authority stays on the configured
    // host: `Url::join` would have read it as one.
    let url = openid_configuration_url(
        &reqwest::Url::parse("https://idp.example//another.example").expect("an issuer"),
    );
    assert_eq!(url.host_str(), Some("idp.example"));
    assert_eq!(
        url.path(),
        "//another.example/.well-known/openid-configuration"
    );
}

#[test]
fn authorization_url_carries_every_parameter_encoded_once() {
    let scopes = [
        "openid".to_owned(),
        "email".to_owned(),
        "profile".to_owned(),
    ];
    let request = AuthorizeRequest {
        authorization_endpoint: "https://idp.example/authorize?prompt=consent",
        client_id: "client id/with+chars",
        redirect_uri: "https://neha.example/api/host/oauth/corp/callback",
        scopes: &scopes,
        state: "state-value",
        nonce: Some(NONCE),
        code_challenge: "challenge-value",
    };

    let url = authorize_url(&request, &egress()).expect("an authorization URL");
    assert!(
        url.starts_with("https://idp.example/authorize?prompt=consent&"),
        "{url}"
    );
    assert!(
        url.contains(
            "redirect_uri=https%3A%2F%2Fneha.example%2Fapi%2Fhost%2Foauth%2Fcorp%2Fcallback"
        ),
        "{url}"
    );
    assert!(url.contains("scope=openid+email+profile"), "{url}");
    assert!(url.contains("client_id=client+id%2Fwith%2Bchars"), "{url}");

    let parsed = reqwest::Url::parse(&url).expect("a URL");
    let parameters: HashMap<String, String> = parsed
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(
        parameters.get("response_type").map(String::as_str),
        Some("code")
    );
    assert_eq!(
        parameters.get("client_id").map(String::as_str),
        Some("client id/with+chars")
    );
    assert_eq!(
        parameters.get("redirect_uri").map(String::as_str),
        Some("https://neha.example/api/host/oauth/corp/callback")
    );
    assert_eq!(
        parameters.get("scope").map(String::as_str),
        Some("openid email profile")
    );
    assert_eq!(
        parameters.get("state").map(String::as_str),
        Some("state-value")
    );
    assert_eq!(
        parameters.get("code_challenge").map(String::as_str),
        Some("challenge-value")
    );
    assert_eq!(
        parameters.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(parameters.get("nonce").map(String::as_str), Some(NONCE));
    assert_eq!(
        parameters.get("prompt").map(String::as_str),
        Some("consent")
    );

    let bare = AuthorizeRequest {
        scopes: &[],
        nonce: None,
        ..request
    };
    let url = authorize_url(&bare, &egress()).expect("an authorization URL");
    assert!(!url.contains("nonce="), "{url}");
    assert!(!url.contains("scope="), "{url}");
}

#[tokio::test]
async fn a_configured_proxy_carries_every_request() {
    let configured = FakeProxy::start().await;
    let policy = SecurityPolicy {
        outbound_proxy: Some(configured.base.as_str().into()),
        ..hosted_egress()
    };
    let client = build_client(&policy).expect("a client with the deployment's proxy");
    // The target resolves nowhere: only the deployment's proxy can answer,
    // and a client whose proxy this build dropped would fail to connect.
    let answer: Value = client
        .get("http://idp.example.test/jwks")
        .send()
        .await
        .expect("a request through the deployment's proxy")
        .json()
        .await
        .expect("the proxy's answer");

    assert_eq!(answer["via"], json!("proxy"));
    assert_eq!(configured.requests(), ["http://idp.example.test/jwks"]);
}

#[test]
fn a_client_the_environment_could_route_through_a_proxy_is_never_built() {
    // `no_proxy()` runs before anything is added to the builder, so the
    // environment's proxy slot is closed whatever `HTTP_PROXY`,
    // `HTTPS_PROXY`, or `NO_PROXY` says: a client built without a
    // deployment proxy describes none at all. A build that let reqwest
    // install the system proxy describes one here, in any environment.
    let direct = build_client(&egress()).expect("a client without a proxy");
    let described = format!("{direct:?}");
    assert!(!described.contains("proxies"), "{described}");

    // With a deployment proxy the client describes exactly that one, added
    // after the environment's slot was cleared.
    let policy = SecurityPolicy {
        outbound_proxy: Some("http://127.0.0.1:3128".into()),
        ..hosted_egress()
    };
    let proxied = build_client(&policy).expect("a client with a proxy");
    let described = format!("{proxied:?}");
    assert_eq!(described.matches("Matcher").count(), 1, "{described}");
    assert!(described.contains("127.0.0.1:3128"), "{described}");
}

#[test]
fn pkce_pair_derives_the_s256_challenge() {
    let (verifier, challenge) = pkce_pair();
    assert_eq!(verifier.len(), 43);
    assert!(
        verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "{verifier}"
    );
    assert_eq!(
        challenge,
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
    );

    let (another, _) = pkce_pair();
    assert_ne!(verifier, another);
    assert_eq!(random_token().len(), 43);
}

#[tokio::test]
async fn rs256_identity_token_proves_the_identity() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));

    let identity = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules(&idp.issuer(), now),
        None,
        &egress(),
    )
    .await
    .expect("a verified identity");
    assert_eq!(
        identity,
        Identity {
            subject: "subject-1".to_owned(),
            email: Some("person@example.com".to_owned()),
            email_verified: Some(true),
            name: Some("Person Example".to_owned()),
            username: None,
        }
    );
    assert_eq!(idp.jwks_fetches(), 1);
}

#[tokio::test]
async fn key_rotation_accepts_es256_and_keeps_published_keys_in_use() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let client = client();
    let jwks = JwksCache::new();
    let endpoints = idp.endpoints_without_userinfo();
    let issuer = idp.issuer();
    let rules = rules(&issuer, now);
    let rsa_token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));
    super::verify_id_token(
        &client,
        &jwks,
        &endpoints,
        &rsa_token,
        &rules,
        None,
        &egress(),
    )
    .await
    .expect("an RS256 identity");
    assert_eq!(idp.jwks_fetches(), 1);

    // The provider rotates: an ES256 key joins the published set.
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone(), ec_key().jwk.clone()] }));
    let ec_token = id_token(ec_key(), Algorithm::ES256, &claims(&idp.issuer(), now));
    super::verify_id_token(
        &client,
        &jwks,
        &endpoints,
        &ec_token,
        &rules,
        None,
        &egress(),
    )
    .await
    .expect("an ES256 identity after rotation");
    assert_eq!(idp.jwks_fetches(), 2, "the unknown key id refreshes once");

    // The refreshed set still publishes the key an older token names.
    super::verify_id_token(
        &client,
        &jwks,
        &endpoints,
        &rsa_token,
        &rules,
        None,
        &egress(),
    )
    .await
    .expect("an RS256 identity from the rotated set");
    assert_eq!(idp.jwks_fetches(), 2);
}

#[tokio::test]
async fn distinct_jwks_caches_are_isolated_and_bounded_with_ttl_eviction() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let client = client();
    let endpoints = idp.endpoints_without_userinfo();
    let issuer = idp.issuer();
    let rules = rules(&issuer, now);
    let token = id_token(rsa_key(), Algorithm::RS256, &claims(&issuer, now));

    let cache_a = JwksCache::new();
    let cache_b = JwksCache::new();
    super::verify_id_token(
        &client,
        &cache_a,
        &endpoints,
        &token,
        &rules,
        None,
        &egress(),
    )
    .await
    .expect("cache A verifies");
    assert_eq!(idp.jwks_fetches(), 1);
    // Cache B belongs to a separate Control Plane and must not reuse cache A.
    super::verify_id_token(
        &client,
        &cache_b,
        &endpoints,
        &token,
        &rules,
        None,
        &egress(),
    )
    .await
    .expect("cache B verifies independently");
    assert_eq!(idp.jwks_fetches(), 2);

    // Bounded capacity evicts the oldest entry and stale TTL expires entries.
    let bounded = JwksCache::with_limits(2, Duration::from_secs(60));
    let base = Instant::now();
    let sample: Vec<Jwk> = vec![serde_json::from_value(rsa_key().jwk.clone()).unwrap()];
    bounded
        .insert("https://a.example/jwks".to_owned(), sample.clone(), base)
        .await;
    bounded
        .insert(
            "https://b.example/jwks".to_owned(),
            sample.clone(),
            base + Duration::from_secs(10),
        )
        .await;
    bounded
        .insert(
            "https://c.example/jwks".to_owned(),
            sample,
            base + Duration::from_secs(20),
        )
        .await;
    assert!(
        bounded
            .get("https://a.example/jwks", base + Duration::from_secs(25))
            .await
            .is_none()
    );
    assert!(
        bounded
            .get("https://b.example/jwks", base + Duration::from_secs(25))
            .await
            .is_some()
    );
    assert!(
        bounded
            .get("https://c.example/jwks", base + Duration::from_secs(25))
            .await
            .is_some()
    );
    // After TTL elapses, remaining entries expire on read.
    assert!(
        bounded
            .get("https://b.example/jwks", base + Duration::from_secs(75))
            .await
            .is_none()
    );
    assert!(
        bounded
            .get("https://c.example/jwks", base + Duration::from_secs(85))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn expired_identity_tokens_get_the_clock_skew_boundary() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let client = client();
    let endpoints = idp.endpoints_without_userinfo();
    let issuer = idp.issuer();
    let rules = rules(&issuer, now);

    let mut expired = claims(&idp.issuer(), now);
    expired["exp"] = json!(now - 61);
    let token = id_token(rsa_key(), Algorithm::RS256, &expired);
    let error = verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
        .await
        .expect_err("a token 61 seconds past expiry");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    let mut at_boundary = claims(&idp.issuer(), now);
    at_boundary["exp"] = json!(now - 60);
    let token = id_token(rsa_key(), Algorithm::RS256, &at_boundary);
    verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
        .await
        .expect("a token exactly at the skew boundary");

    let mut within = claims(&idp.issuer(), now);
    within["exp"] = json!(now - 59);
    let token = id_token(rsa_key(), Algorithm::RS256, &within);
    verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
        .await
        .expect("a token 59 seconds past expiry");
}

#[tokio::test]
async fn identity_token_claims_are_checked() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let client = client();
    let endpoints = idp.endpoints_without_userinfo();
    let issuer = idp.issuer();
    let token = id_token(rsa_key(), Algorithm::RS256, &claims(&issuer, now));

    let mut wrong = rules(&issuer, now);
    wrong.nonce = Some("another-nonce");
    let error = verify_id_token(&client, &endpoints, &token, &wrong, None, &egress())
        .await
        .expect_err("a token with another nonce");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    let mut missing_nonce = claims(&issuer, now);
    missing_nonce
        .as_object_mut()
        .expect("claims")
        .remove("nonce");
    let token_without_nonce = id_token(rsa_key(), Algorithm::RS256, &missing_nonce);
    let error = verify_id_token(
        &client,
        &endpoints,
        &token_without_nonce,
        &rules(&issuer, now),
        None,
        &egress(),
    )
    .await
    .expect_err("a token without the expected nonce");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    let mut wrong = rules(&issuer, now);
    wrong.expected_issuer = "https://another.example";
    let error = verify_id_token(&client, &endpoints, &token, &wrong, None, &egress())
        .await
        .expect_err("a token from another issuer");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    let mut wrong = rules(&issuer, now);
    wrong.audience = "another-client";
    let error = verify_id_token(&client, &endpoints, &token, &wrong, None, &egress())
        .await
        .expect_err("a token for another client");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    let mut early = claims(&issuer, now);
    early["nbf"] = json!(now + 61);
    let early_token = id_token(rsa_key(), Algorithm::RS256, &early);
    let error = verify_id_token(
        &client,
        &endpoints,
        &early_token,
        &rules(&issuer, now),
        None,
        &egress(),
    )
    .await
    .expect_err("a token that is not valid yet");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    let mut soon = claims(&issuer, now);
    soon["nbf"] = json!(now + 59);
    let soon_token = id_token(rsa_key(), Algorithm::RS256, &soon);
    verify_id_token(
        &client,
        &endpoints,
        &soon_token,
        &rules(&issuer, now),
        None,
        &egress(),
    )
    .await
    .expect("a token within the skew boundary");

    // Several audiences need an authorized party that names this client.
    let mut shared = claims(&issuer, now);
    shared["aud"] = json!([AUDIENCE, "another-client"]);
    let shared_token = id_token(rsa_key(), Algorithm::RS256, &shared);
    let error = verify_id_token(
        &client,
        &endpoints,
        &shared_token,
        &rules(&issuer, now),
        None,
        &egress(),
    )
    .await
    .expect_err("a multi-audience token without azp");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    shared["azp"] = json!(AUDIENCE);
    let shared_token = id_token(rsa_key(), Algorithm::RS256, &shared);
    verify_id_token(
        &client,
        &endpoints,
        &shared_token,
        &rules(&issuer, now),
        None,
        &egress(),
    )
    .await
    .expect("a multi-audience token naming this client as azp");
}

#[tokio::test]
async fn an_authorized_party_always_names_this_client() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let issuer = idp.issuer();

    // One audience, and an authorized party naming another client: the
    // token another client's authorization produced must not sign in here
    // (OpenID Connect Core §3.1.3.7 rule 5).
    let mut claims = claims(&issuer, now);
    claims["azp"] = json!("another-client");
    let token = id_token(rsa_key(), Algorithm::RS256, &claims);
    let error = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules(&issuer, now),
        None,
        &egress(),
    )
    .await
    .expect_err("a single-audience token naming another authorized party");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    claims["azp"] = json!(AUDIENCE);
    let token = id_token(rsa_key(), Algorithm::RS256, &claims);
    verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules(&issuer, now),
        None,
        &egress(),
    )
    .await
    .expect("a token whose authorized party names this client");
}

#[tokio::test]
async fn unsigned_and_symmetric_identity_tokens_are_refused() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let client = client();
    let endpoints = idp.endpoints_without_userinfo();
    let issuer = idp.issuer();
    let rules = rules(&issuer, now);

    let token = unsigned_token(&claims(&idp.issuer(), now));
    let error = verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
        .await
        .expect_err("an alg: none token");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    let token = hmac_token(&claims(&idp.issuer(), now));
    let error = verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
        .await
        .expect_err("an HS256 token");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");

    let mut header = JwtHeader::new(Algorithm::RS256);
    header.kid = None;
    let token = encode(&header, &claims(&idp.issuer(), now), &rsa_key().encoding)
        .expect("a token naming no key");
    let error = verify_id_token(&client, &endpoints, &token, &rules, None, &egress())
        .await
        .expect_err("a token naming no key");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
    assert_eq!(
        idp.jwks_fetches(),
        0,
        "a refused algorithm never reaches the key set"
    );
}

#[tokio::test]
async fn an_unknown_key_id_refreshes_the_key_set_once() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let mut header = JwtHeader::new(Algorithm::RS256);
    header.kid = Some("unknown-1".to_owned());
    let token = encode(&header, &claims(&idp.issuer(), now), &rsa_key().encoding)
        .expect("a token with an unknown key id");

    let error = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules(&idp.issuer(), now),
        None,
        &egress(),
    )
    .await
    .expect_err("a token signed by an unpublished key id");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
    assert_eq!(
        idp.jwks_fetches(),
        2,
        "one first fetch and exactly one forced refresh"
    );
}

#[tokio::test]
async fn an_oversized_answer_is_refused() {
    let idp = FakeIdp::start().await;
    // Well over the cap; a reader that ignored the cap would parse it as a
    // valid key set and accept the token.
    idp.set_jwks(json!({
        "keys": [rsa_key().jwk.clone()],
        "padding": "x".repeat(300_000),
    }));
    let now = 1_800_000_000;
    let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));

    let error = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules(&idp.issuer(), now),
        None,
        &egress(),
    )
    .await
    .expect_err("an oversized signing key answer");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
}

#[tokio::test]
async fn a_signing_key_set_may_carry_certificate_chains() {
    let idp = FakeIdp::start().await;
    // An Entra ID key rotation publishes an `x5c` chain beside each key, so
    // a set well past the answer cap still has to verify.
    let mut jwk = rsa_key().jwk.clone();
    jwk["x5c"] = json!(["A".repeat(120_000)]);
    idp.set_jwks(json!({ "keys": [jwk] }));
    let now = 1_800_000_000;
    let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));

    let identity = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules(&idp.issuer(), now),
        None,
        &egress(),
    )
    .await
    .expect("an identity from a key set carrying certificate chains");
    assert_eq!(identity.email_verified, Some(true));
}

#[tokio::test]
async fn an_encryption_key_sharing_a_kid_does_not_hide_the_signing_key() {
    // RFC 7517 §4.5: one `kid` may name several keys that differ in `use`
    // or `alg`, and an encryption key may be published first.
    let mut encryption = rsa_key().jwk.clone();
    encryption["use"] = json!("enc");
    encryption["alg"] = json!("RSA-OAEP");
    let mut another_algorithm = rsa_key().jwk.clone();
    another_algorithm["alg"] = json!("RS384");

    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [
            encryption.clone(),
            another_algorithm,
            rsa_key().jwk.clone(),
        ] }));
    let now = 1_800_000_000;
    let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));
    let identity = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules(&idp.issuer(), now),
        None,
        &egress(),
    )
    .await
    .expect("an identity from the signing key behind the encryption key");
    assert_eq!(identity.email_verified, Some(true));

    // A key set whose only key under that `kid` is for encryption is
    // refused, and a published key set is not refreshed for it.
    let refused = FakeIdp::start().await;
    refused.set_jwks(json!({ "keys": [encryption] }));
    let token = id_token(rsa_key(), Algorithm::RS256, &claims(&refused.issuer(), now));
    let error = verify_id_token(
        &client(),
        &refused.endpoints_without_userinfo(),
        &token,
        &rules(&refused.issuer(), now),
        None,
        &egress(),
    )
    .await
    .expect_err("a signing key published for encryption only");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
    assert_eq!(refused.jwks_fetches(), 1);
}

#[tokio::test]
async fn userinfo_completes_an_identity_the_token_leaves_incomplete() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let client = client();
    let endpoints = idp.endpoints();
    let issuer = idp.issuer();
    let rules = rules(&issuer, now);

    // A token with an email needs no UserInfo request.
    let token = id_token(rsa_key(), Algorithm::RS256, &claims(&idp.issuer(), now));
    let identity = verify_id_token(
        &client,
        &endpoints,
        &token,
        &rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect("an identity from the token alone");
    assert_eq!(identity.email.as_deref(), Some("person@example.com"));
    assert_eq!(idp.requests_to("/userinfo").len(), 0);

    // A token without an email, name, or verification asks UserInfo.
    let mut bare = claims(&idp.issuer(), now);
    for claim in ["email", "email_verified", "name"] {
        bare.as_object_mut().expect("claims").remove(claim);
    }
    idp.set_userinfo(json!({
        "sub": "subject-1",
        "email": "verified@example.com",
        "email_verified": "true",
        "name": "User Info Name",
    }));
    let token = id_token(rsa_key(), Algorithm::RS256, &bare);
    let identity = verify_id_token(
        &client,
        &endpoints,
        &token,
        &rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect("an identity completed by UserInfo");
    assert_eq!(
        identity,
        Identity {
            subject: "subject-1".to_owned(),
            email: Some("verified@example.com".to_owned()),
            email_verified: Some(true),
            name: Some("User Info Name".to_owned()),
            username: None,
        }
    );
    let requests = idp.requests_to("/userinfo");
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some("Bearer the-access-token")
    );
    assert_eq!(requests[0].accept.as_deref(), Some("application/json"));

    // A UserInfo answer for another subject is refused.
    idp.set_userinfo(json!({
        "sub": "another-subject",
        "email": "another@example.com",
        "email_verified": true,
    }));
    let token = id_token(rsa_key(), Algorithm::RS256, &bare);
    let error = verify_id_token(
        &client,
        &endpoints,
        &token,
        &rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect_err("a UserInfo answer for another subject");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
}

#[tokio::test]
async fn userinfo_without_required_email_degrades_errors_but_still_refuses_subject_mismatch() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let client = client();
    let endpoints = idp.endpoints();
    let issuer = idp.issuer();
    let mut optional_email_rules = rules(&issuer, now);
    optional_email_rules.require_email = false;

    // Blank email in id_token + failing /userinfo degrades cleanly to the
    // verified id_token identity when require_email is false.
    let mut blank_email = claims(&issuer, now);
    blank_email["email"] = json!("   ");
    blank_email
        .as_object_mut()
        .expect("claims")
        .remove("email_verified");
    blank_email["preferred_username"] = json!("octocat");
    idp.set_userinfo_status(500);
    let token = id_token(rsa_key(), Algorithm::RS256, &blank_email);
    let identity = verify_id_token(
        &client,
        &endpoints,
        &token,
        &optional_email_rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect("a failing /userinfo degrades cleanly when email is not required");
    assert_eq!(identity.subject, "subject-1");
    assert_eq!(identity.email, None);
    assert_eq!(identity.name.as_deref(), Some("Person Example"));
    assert_eq!(identity.username.as_deref(), Some("octocat"));

    // The same failure is still propagated when require_email is true.
    let strict_rules = rules(&issuer, now);
    let strict_error = verify_id_token(
        &client,
        &endpoints,
        &token,
        &strict_rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect_err("a failing /userinfo must still fail when email is required");
    assert!(
        matches!(strict_error, ProtocolError::Unreachable),
        "{strict_error:?}"
    );

    // Blank email returned by /userinfo is also normalized to None.
    idp.set_userinfo_status(200);
    idp.set_userinfo(json!({
        "sub": "subject-1",
        "email": "",
        "name": "User Info Name",
    }));
    let identity = verify_id_token(
        &client,
        &endpoints,
        &token,
        &optional_email_rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect("blank email from /userinfo normalizes to None");
    assert_eq!(identity.email, None);

    // Subject mismatch from /userinfo is ALWAYS refused, even when require_email is false.
    idp.set_userinfo(json!({
        "sub": "another-subject",
        "email": "attacker@example.com",
        "email_verified": true,
    }));
    let mismatch = verify_id_token(
        &client,
        &endpoints,
        &token,
        &optional_email_rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect_err("a subject mismatch must still be refused when email is not required");
    assert!(
        matches!(&mismatch, ProtocolError::Refused(_)),
        "{mismatch:?}"
    );
}

#[tokio::test]
async fn userinfo_proves_the_address_the_token_leaves_unverified() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let client = client();
    let endpoints = idp.endpoints();
    let issuer = idp.issuer();
    let rules = rules(&issuer, now);

    // The token names an address but carries no `email_verified` claim.
    let mut unverified = claims(&issuer, now);
    unverified
        .as_object_mut()
        .expect("claims")
        .remove("email_verified");

    // UserInfo naming the same address in another case proves it.
    idp.set_userinfo(json!({
        "sub": "subject-1",
        "email": "Person@Example.com",
        "email_verified": true,
    }));
    let token = id_token(rsa_key(), Algorithm::RS256, &unverified);
    let identity = verify_id_token(
        &client,
        &endpoints,
        &token,
        &rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect("an identity UserInfo verified");
    assert_eq!(identity.email.as_deref(), Some("person@example.com"));
    assert_eq!(identity.email_verified, Some(true));
    assert_eq!(idp.requests_to("/userinfo").len(), 1);

    // UserInfo speaking for another mailbox proves nothing about this one.
    idp.set_userinfo(json!({
        "sub": "subject-1",
        "email": "other@example.com",
        "email_verified": true,
    }));
    let token = id_token(rsa_key(), Algorithm::RS256, &unverified);
    let identity = verify_id_token(
        &client,
        &endpoints,
        &token,
        &rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect("an identity UserInfo does not speak for");
    assert_eq!(identity.email.as_deref(), Some("person@example.com"));
    assert_eq!(identity.email_verified, None);

    // A token that already names the verification needs no request.
    let token = id_token(rsa_key(), Algorithm::RS256, &claims(&issuer, now));
    let identity = verify_id_token(
        &client,
        &endpoints,
        &token,
        &rules,
        Some("the-access-token"),
        &egress(),
    )
    .await
    .expect("an identity the token completed");
    assert_eq!(identity.email_verified, Some(true));
    assert_eq!(idp.requests_to("/userinfo").len(), 2);
}

#[tokio::test]
async fn code_exchange_uses_client_secret_post_and_hides_provider_text() {
    let idp = FakeIdp::start().await;
    let endpoints = idp.endpoints_without_userinfo();
    idp.set_token(json!({
        "id_token": "the-id-token",
        "access_token": "the-access-token",
        "token_type": "Bearer",
    }));

    let tokens = exchange_code(
        &client(),
        &endpoints,
        "client-id",
        "client-secret",
        "https://neha.example/api/host/oauth/corp/callback",
        "the-code",
        "the-verifier",
        &egress(),
    )
    .await
    .expect("exchanged tokens");
    assert_eq!(tokens.id_token.as_deref(), Some("the-id-token"));
    assert_eq!(tokens.access_token.as_deref(), Some("the-access-token"));
    let posted = idp.requests_to("/token").pop().expect("a token request");
    assert_eq!(
        posted.form.grant_type.as_deref(),
        Some("authorization_code")
    );
    assert_eq!(posted.form.client_id.as_deref(), Some("client-id"));
    assert_eq!(posted.form.client_secret.as_deref(), Some("client-secret"));
    assert_eq!(
        posted.form.redirect_uri.as_deref(),
        Some("https://neha.example/api/host/oauth/corp/callback")
    );
    assert_eq!(posted.form.code.as_deref(), Some("the-code"));
    assert_eq!(posted.form.code_verifier.as_deref(), Some("the-verifier"));
    assert_eq!(posted.accept.as_deref(), Some("application/json"));
    assert_eq!(posted.user_agent.as_deref(), Some(USER_AGENT));

    // A refusal is our own message: the provider's text and the code never
    // enter it.
    idp.set_token_status(400);
    idp.set_token_failure("PROVIDER-ECHO-THE-CODE-AND-SECRET");
    let error = exchange_code(
        &client(),
        &endpoints,
        "client-id",
        "client-secret",
        "https://neha.example/callback",
        "the-code",
        "the-verifier",
        &egress(),
    )
    .await
    .expect_err("a refused exchange");
    assert!(matches!(&error, ProtocolError::Refused(_)), "{error:?}");
    let message = error.to_string();
    assert!(
        !message.contains("PROVIDER-ECHO-THE-CODE-AND-SECRET"),
        "{message}"
    );
    assert!(!message.contains("the-code"), "{message}");
    assert!(!message.contains("client-secret"), "{message}");

    // A server error is the provider being unreachable.
    idp.set_token_status(500);
    let error = exchange_code(
        &client(),
        &endpoints,
        "client-id",
        "client-secret",
        "https://neha.example/callback",
        "the-code",
        "the-verifier",
        &egress(),
    )
    .await
    .expect_err("a failing provider");
    assert!(matches!(&error, ProtocolError::Unreachable), "{error:?}");
}

#[tokio::test]
async fn github_sign_in_uses_the_numeric_account_and_verified_primary_email() {
    let idp = FakeIdp::start().await;
    let base = idp.issuer();
    let endpoints = GitHubEndpoints {
        authorize: format!("{base}/login/oauth/authorize"),
        token: format!("{base}/token"),
        user: format!("{base}/user"),
        emails: format!("{base}/user/emails"),
    };
    let scopes = ["read:user".to_owned(), "user:email".to_owned()];
    let request = AuthorizeRequest {
        authorization_endpoint: &base,
        client_id: "gh-client",
        redirect_uri: "https://neha.example/api/host/oauth/github/callback",
        scopes: &scopes,
        state: "gh-state",
        nonce: Some(NONCE),
        code_challenge: "",
    };

    let verifier = "gh-verifier";
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut request = request;
    request.code_challenge = &challenge;
    let url = github_authorize_url(&request, &endpoints, &egress())
        .await
        .expect("a GitHub authorization URL");
    let parsed = reqwest::Url::parse(&url).expect("a URL");
    let parameters: HashMap<String, String> = parsed
        .query_pairs()
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(
        parameters.get("response_type").map(String::as_str),
        Some("code")
    );
    assert_eq!(
        parameters.get("client_id").map(String::as_str),
        Some("gh-client")
    );
    assert_eq!(
        parameters.get("redirect_uri").map(String::as_str),
        Some("https://neha.example/api/host/oauth/github/callback")
    );
    assert_eq!(
        parameters.get("scope").map(String::as_str),
        Some("read:user user:email")
    );
    assert_eq!(
        parameters.get("state").map(String::as_str),
        Some("gh-state")
    );
    // GitHub speaks OAuth 2.0, not OIDC: no nonce. PKCE parameters are
    // sent because a server may adopt them, and they bind nothing that is
    // not also bound by the client secret.
    assert!(!parameters.contains_key("nonce"));
    assert_eq!(
        parameters.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(
        parameters.get("code_challenge").map(String::as_str),
        Some(challenge.as_str())
    );

    idp.set_token(json!({
        "access_token": "gh-access-token",
        "token_type": "bearer",
        "scope": "read:user,user:email",
    }));
    let token = github_exchange_code(
        &client(),
        &endpoints,
        "gh-client",
        "gh-secret",
        "https://neha.example/api/host/oauth/github/callback",
        "gh-code",
        verifier,
        &egress(),
    )
    .await
    .expect("a GitHub access token");
    assert_eq!(token, "gh-access-token");
    let exchange = idp.requests_to("/token").pop().expect("a token request");
    assert_eq!(exchange.form.client_id.as_deref(), Some("gh-client"));
    assert_eq!(exchange.form.client_secret.as_deref(), Some("gh-secret"));
    assert_eq!(exchange.form.code.as_deref(), Some("gh-code"));
    assert_eq!(exchange.form.code_verifier.as_deref(), Some(verifier));
    assert_eq!(exchange.accept.as_deref(), Some("application/json"));

    // An id the provider cannot mean is refused rather than becoming a
    // subject every malformed answer shares.
    for id in [0_i64, -1] {
        idp.set_github_user(json!({ "id": id, "login": "octocat" }));
        assert!(
            github_user(&client(), &endpoints, &token, &egress())
                .await
                .is_err(),
            "id {id}"
        );
    }
    idp.set_github_user(json!({
        "id": 42,
        "login": "octocat",
        "name": "The Octocat",
    }));
    let user = github_user(&client(), &endpoints, &token, &egress())
        .await
        .expect("a GitHub profile");
    assert_eq!(
        user,
        GitHubUser {
            subject: "42".to_owned(),
            login: "octocat".to_owned(),
            name: Some("The Octocat".to_owned()),
        }
    );

    // A boolean verified flag and the string spelling both count.
    idp.set_github_emails(json!([
        { "email": "hidden@example.com", "primary": true, "verified": false },
        { "email": "other@example.com", "primary": false, "verified": true },
        { "email": "bool@example.com", "primary": true, "verified": true },
    ]));
    assert_eq!(
        github_primary_verified_email(&client(), &endpoints, &token, &egress())
            .await
            .expect("a verified primary email")
            .as_deref(),
        Some("bool@example.com")
    );
    idp.set_github_emails(json!([
        { "email": "verified@example.com", "primary": true, "verified": "true" },
    ]));
    assert_eq!(
        github_primary_verified_email(&client(), &endpoints, &token, &egress())
            .await
            .expect("a text-spelled verified primary email")
            .as_deref(),
        Some("verified@example.com")
    );

    // No verified primary address means no usable email.
    idp.set_github_emails(json!([
        { "email": "hidden@example.com", "primary": true, "verified": false },
        { "email": "other@example.com", "primary": false, "verified": true },
    ]));
    assert_eq!(
        github_primary_verified_email(&client(), &endpoints, &token, &egress())
            .await
            .expect("no verified primary email"),
        None
    );

    for request in idp
        .requests_to("/user")
        .into_iter()
        .chain(idp.requests_to("/user/emails"))
    {
        assert_eq!(
            request.accept.as_deref(),
            Some("application/vnd.github+json")
        );
        assert_eq!(
            request.authorization.as_deref(),
            Some("Bearer gh-access-token")
        );
        assert_eq!(request.user_agent.as_deref(), Some(USER_AGENT));
    }
}

/// One tenant GUID a test uses as a work or school tenant.
const ORGANIZATION_TENANT_ID: &str = "72f988bf-86f1-41af-91ab-2d7cd011db47";

/// One Microsoft issuer naming one tenant.
fn microsoft_issuer(tenant: &str) -> String {
    format!("https://login.microsoftonline.com/{tenant}/v2.0")
}

#[test]
fn microsoft_issuers_follow_the_configured_tenant_mode() {
    // A single tenant matches its own GUID in either case, and nothing else.
    let single_issuer = microsoft_issuer(ORGANIZATION_TENANT_ID);
    let single = microsoft_rules(&single_issuer, MicrosoftTenantMode::Single, 0);
    assert!(issuer_allowed(
        &microsoft_issuer(&ORGANIZATION_TENANT_ID.to_ascii_uppercase()),
        &single
    ));
    assert!(microsoft_tenant_allowed(
        Some(&ORGANIZATION_TENANT_ID.to_ascii_uppercase()),
        &single_issuer,
        MicrosoftTenantMode::Single
    ));
    assert!(!issuer_allowed(
        &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
        &single
    ));
    assert!(!issuer_allowed(&microsoft_issuer("common"), &single));
    // The published template stands for a tenant during discovery only: a
    // signed token never names one.
    assert!(!issuer_allowed(
        "https://login.microsoftonline.com/{tenantid}/v2.0",
        &single
    ));

    // `common` signs in any tenant, but never the literal sentinel, and the
    // signed tenant is what binds `iss` to `tid`.
    let common_issuer = microsoft_issuer("common");
    let common = microsoft_rules(&common_issuer, MicrosoftTenantMode::Common, 0);
    assert!(issuer_allowed(&single_issuer, &common));
    assert!(!issuer_allowed(&common_issuer, &common));
    assert!(microsoft_tenant_allowed(
        Some(ORGANIZATION_TENANT_ID),
        &single_issuer,
        MicrosoftTenantMode::Common
    ));
    assert!(!microsoft_tenant_allowed(
        Some(MICROSOFT_CONSUMER_TENANT_ID),
        &single_issuer,
        MicrosoftTenantMode::Common
    ));

    // `organizations` takes a work account and refuses a personal one.
    let organizations_issuer = microsoft_issuer("organizations");
    let organizations =
        microsoft_rules(&organizations_issuer, MicrosoftTenantMode::Organizations, 0);
    assert!(issuer_allowed(&single_issuer, &organizations));
    assert!(!issuer_allowed(
        &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
        &organizations
    ));
    assert!(!microsoft_tenant_allowed(
        Some(MICROSOFT_CONSUMER_TENANT_ID),
        &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
        MicrosoftTenantMode::Organizations
    ));

    // `consumers` takes a personal account and refuses a work one.
    let consumers_issuer = microsoft_issuer("consumers");
    let consumers = microsoft_rules(&consumers_issuer, MicrosoftTenantMode::Consumers, 0);
    assert!(issuer_allowed(
        &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
        &consumers
    ));
    assert!(!issuer_allowed(&single_issuer, &consumers));
    assert!(!microsoft_tenant_allowed(
        Some(ORGANIZATION_TENANT_ID),
        &single_issuer,
        MicrosoftTenantMode::Consumers
    ));
    assert!(microsoft_tenant_allowed(
        Some(MICROSOFT_CONSUMER_TENANT_ID),
        &microsoft_issuer(MICROSOFT_CONSUMER_TENANT_ID),
        MicrosoftTenantMode::Consumers
    ));
}

#[test]
fn a_microsoft_issuer_is_exactly_the_v2_login_host_and_a_tenant_guid() {
    assert_eq!(
        microsoft_issuer_tenant(&microsoft_issuer(ORGANIZATION_TENANT_ID)).as_deref(),
        Some(ORGANIZATION_TENANT_ID)
    );
    assert_eq!(
        microsoft_issuer_tenant(&microsoft_issuer(
            &ORGANIZATION_TENANT_ID.to_ascii_uppercase()
        ))
        .as_deref(),
        Some(ORGANIZATION_TENANT_ID)
    );
    for refused in [
        format!("http://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0"),
        format!("https://login.microsoftonline.com:8443/{ORGANIZATION_TENANT_ID}/v2.0"),
        format!("https://user:secret@login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0"),
        format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0?x=1"),
        format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0#x"),
        format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v1.0"),
        format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}"),
        format!("https://login.microsoftonline.com/{ORGANIZATION_TENANT_ID}/v2.0/extra"),
        format!("https://login.example.com/{ORGANIZATION_TENANT_ID}/v2.0"),
        "https://login.microsoftonline.com/common/v2.0".to_owned(),
        "https://login.microsoftonline.com/{tenantid}/v2.0".to_owned(),
        "https://login.microsoftonline.com/{tenantid}/v2.0/".to_owned(),
    ] {
        assert!(microsoft_issuer_tenant(&refused).is_none(), "{refused}");
    }
}

#[tokio::test]
async fn a_microsoft_personal_account_is_verified_without_the_claim() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let expected = microsoft_issuer("common");
    // Microsoft verifies a personal account's address at sign-up and never
    // publishes `email_verified` for it.
    let claims = microsoft_claims(MICROSOFT_CONSUMER_TENANT_ID, now);
    assert!(claims.get("email_verified").is_none());
    let token = id_token(rsa_key(), Algorithm::RS256, &claims);

    let identity = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &microsoft_rules(&expected, MicrosoftTenantMode::Common, now),
        None,
        &egress(),
    )
    .await
    .expect("a personal Microsoft account");
    assert_eq!(
        identity,
        Identity {
            subject: "subject-1".to_owned(),
            email: Some("person@example.com".to_owned()),
            email_verified: Some(true),
            name: Some("Person Example".to_owned()),
            username: None,
        }
    );
}

#[tokio::test]
async fn a_microsoft_organization_proves_the_domain_owner_verified() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let expected = microsoft_issuer("common");
    let issuer = idp.issuer();
    let rules = microsoft_rules(&expected, MicrosoftTenantMode::Common, now);

    // Microsoft publishes the optional claim as `1`/`0` or as text; every
    // spelling that says the domain is verified proves the address.
    for (spelling, verified) in [
        (json!(1), Some(true)),
        (json!(0), Some(false)),
        (json!(true), Some(true)),
        (json!("1"), Some(true)),
        (json!("true"), Some(true)),
        (json!("0"), Some(false)),
        (json!("false"), Some(false)),
    ] {
        let mut claims = microsoft_claims(ORGANIZATION_TENANT_ID, now);
        claims["xms_edov"] = spelling.clone();
        let token = id_token(rsa_key(), Algorithm::RS256, &claims);
        let identity = verify_id_token(
            &client(),
            &idp.endpoints_without_userinfo(),
            &token,
            &rules,
            None,
            &egress(),
        )
        .await
        .unwrap_or_else(|error| panic!("{spelling}: {error:?} {issuer}"));
        assert_eq!(identity.email_verified, verified, "{spelling}");
    }
}

#[tokio::test]
async fn a_microsoft_organization_that_proves_nothing_stays_unverified() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let expected = microsoft_issuer("common");
    let rules = microsoft_rules(&expected, MicrosoftTenantMode::Common, now);
    let claims = microsoft_claims(ORGANIZATION_TENANT_ID, now);
    let token = id_token(rsa_key(), Algorithm::RS256, &claims);

    // Any tenant may assert any address, so a multi-tenant work account
    // proves nothing without its own verification.
    let identity = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules,
        None,
        &egress(),
    )
    .await
    .expect("an unverified multi-tenant work account");
    assert_eq!(identity.email_verified, Some(false));

    // A token that names no address is not verified either, whatever its
    // tenant.
    let mut bare = microsoft_claims(MICROSOFT_CONSUMER_TENANT_ID, now);
    bare.as_object_mut().expect("claims").remove("email");
    let token = id_token(rsa_key(), Algorithm::RS256, &bare);
    let identity = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules,
        None,
        &egress(),
    )
    .await
    .expect("a personal account with no address");
    assert_eq!(identity.email_verified, Some(false));
}

#[tokio::test]
async fn the_microsoft_address_rule_does_not_apply_to_another_provider() {
    let idp = FakeIdp::start().await;
    idp.set_jwks(json!({ "keys": [rsa_key().jwk.clone()] }));
    let now = 1_800_000_000;
    let issuer = idp.issuer();
    let mut claims = claims(&issuer, now);
    claims
        .as_object_mut()
        .expect("claims")
        .remove("email_verified");
    claims["tid"] = json!(MICROSOFT_CONSUMER_TENANT_ID);
    claims["xms_edov"] = json!(1);
    let token = id_token(rsa_key(), Algorithm::RS256, &claims);

    // The same claims prove nothing to a standard OpenID Connect provider:
    // only a Microsoft sign-in reads them.
    let identity = verify_id_token(
        &client(),
        &idp.endpoints_without_userinfo(),
        &token,
        &rules(&issuer, now),
        None,
        &egress(),
    )
    .await
    .expect("a standard provider's identity");
    assert_eq!(identity.email_verified, None);
}

#[test]
fn every_boolean_spelling_a_provider_publishes_is_read() {
    for (value, expected) in [
        (json!(true), Some(true)),
        (json!(false), Some(false)),
        (json!(1), Some(true)),
        (json!(0), Some(false)),
        (json!("1"), Some(true)),
        (json!("true"), Some(true)),
        (json!("TRUE"), Some(true)),
        (json!("0"), Some(false)),
        (json!("false"), Some(false)),
        (json!("yes"), None),
        (json!(2), None),
        (Value::Null, None),
    ] {
        let claims: IdClaims = serde_json::from_value(json!({
            "sub": "subject-1",
            "iss": "https://idp.example",
            "aud": AUDIENCE,
            "exp": 1_800_000_300_i64,
            "email": "person@example.com",
            "email_verified": value.clone(),
            "xms_edov": value.clone(),
        }))
        .expect("claims");
        assert_eq!(claims.email_verified, expected, "{value}");
        assert_eq!(claims.xms_edov, expected, "{value}");
    }
}

#[test]
fn a_debug_line_never_carries_a_token_the_subject_or_an_address() {
    const ID_TOKEN: &str = "SECRET-ID-TOKEN";
    const ACCESS_TOKEN: &str = "SECRET-ACCESS-TOKEN";
    const SUBJECT: &str = "subject-sentinel";
    const EMAIL: &str = "secret@example.com";
    const NONCE: &str = "nonce-sentinel";
    const NAME: &str = "Name Sentinel";

    let tokens = TokenSet {
        id_token: Some(ID_TOKEN.to_owned()),
        access_token: Some(ACCESS_TOKEN.to_owned()),
    };
    let identity = Identity {
        subject: SUBJECT.to_owned(),
        email: Some(EMAIL.to_owned()),
        email_verified: Some(true),
        name: Some(NAME.to_owned()),
        username: None,
    };
    let claims: IdClaims = serde_json::from_value(json!({
        "iss": "https://login.microsoftonline.com/common/v2.0",
        "aud": AUDIENCE,
        "sub": SUBJECT,
        "exp": 1_800_000_300_i64,
        "nonce": NONCE,
        "email": EMAIL,
        "email_verified": true,
        "name": NAME,
        "xms_edov": 1,
    }))
    .expect("claims");
    let userinfo: UserInfoClaims = serde_json::from_value(json!({
        "sub": SUBJECT,
        "email": EMAIL,
        "email_verified": true,
        "name": NAME,
    }))
    .expect("user information claims");

    for described in [
        format!("{tokens:?}"),
        format!("{identity:?}"),
        format!("{claims:?}"),
        format!("{userinfo:?}"),
    ] {
        assert!(described.contains("<redacted>"), "{described}");
        for sentinel in [ID_TOKEN, ACCESS_TOKEN, SUBJECT, EMAIL, NONCE, NAME] {
            assert!(!described.contains(sentinel), "{sentinel}: {described}");
        }
    }

    // What a refused sign-in turns on stays readable: the verification
    // outcome, and the issuer the token's tenant rules are checked against.
    assert!(
        format!("{identity:?}").contains("Some(true)"),
        "{identity:?}"
    );
    assert!(format!("{claims:?}").contains("common"), "{claims:?}");
}
