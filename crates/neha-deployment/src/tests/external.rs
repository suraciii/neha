//! End-to-end external sign-in through a loopback OpenID Connect provider.

use super::*;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::extract::{Form, State};
use axum::response::{IntoResponse as _, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha_space::config::{AuthConfig, ExternalProvider, ExternalProviderKind};
use rsa::pkcs1::DecodeRsaPrivateKey as _;
use rsa::traits::PublicKeyParts as _;
use serde::Deserialize;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// The one provider every test configures.
const PROVIDER: &str = "corp";

/// The client identifier the fake provider issues tokens for.
const CLIENT_ID: &str = "neha-test-client";

/// The client secret the fake provider requires at its token endpoint.
const CLIENT_SECRET: &str = "test-client-secret";

/// The authorization code the fake provider exchanges.
const TEST_CODE: &str = "test-authorization-code";

/// The stable subject the fake provider reports for its one User.
const SUBJECT: &str = "external-user-1";

/// The address that User proves.
const MEMBER_EMAIL: &str = "member@example.com";

/// The callback the provider is asked to redirect to.
fn redirect_uri() -> String {
    format!("{ORIGIN}/api/host/oauth/{PROVIDER}/callback")
}

/// Starts a Hosted deployment that offers the given sign-in methods and has
/// finished Operator setup.
///
/// The deployment reaches loopback, so the fake provider beside it stands in
/// for a real issuer. Setup runs first because an external sign-in never
/// creates the first Account of all: the deployment would otherwise be left
/// unable to claim its first Operator.
async fn fixture_with(auth: AuthConfig) -> Fixture {
    fixture_with_operator(auth).await.0
}

/// Starts a Hosted deployment that offers the given sign-in methods, has
/// finished Operator setup, and returns that Operator's Session cookie.
///
/// The deployment reaches loopback, so the fake provider beside it stands in
/// for a real issuer. Setup runs first because an external sign-in never
/// creates the first Account of all: the deployment would otherwise be left
/// unable to claim its first Operator.
async fn fixture_with_operator(auth: AuthConfig) -> (Fixture, String) {
    let fixture = uninitialized_fixture_with(auth).await;
    let operator = set_up(&fixture).await;
    (fixture, operator)
}

/// Starts a Hosted deployment that offers the given sign-in methods but has
/// not created its first Account yet.
///
/// Only the tests that exercise what a deployment does before Operator setup
/// use this; everywhere else [`fixture_with`] is the starting state.
async fn uninitialized_fixture_with(auth: AuthConfig) -> Fixture {
    uninitialized_fixture_with_mode(auth, false).await
}

async fn uninitialized_fixture_with_mode(auth: AuthConfig, multi_space: bool) -> Fixture {
    uninitialized_fixture_with_mode_and_mailer(auth, multi_space, None).await
}

async fn uninitialized_fixture_with_mode_and_mailer(
    auth: AuthConfig,
    multi_space: bool,
    mailer: Option<Mailer>,
) -> Fixture {
    let directory = TestTempDir::new();
    let ui = directory.path().join("ui");
    std::fs::create_dir_all(ui.join("assets")).expect("the client assets directory");
    std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>")
        .expect("the client entry point");
    std::fs::write(ui.join("assets/app.js"), "console.log('neha')").expect("a client asset");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a listener");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    let config = Config {
        root: directory.path().to_path_buf(),
        storage: Storage::Local,
        domain: DOMAIN.to_owned(),
        origin: ORIGIN.to_owned(),
        external_origin: None,
        ui: Some(ui),
        multi_space,
        worker_config: None,
        mailer,
    };
    let running = if multi_space {
        Hosting::start_for_test_with_auth_and_private_endpoints(
            config,
            listener,
            neha_space::config::DeploymentMode::Standalone,
            auth,
        )
        .await
        .expect("the multi-Space deployment starts")
    } else {
        Hosting::start_for_test_with_auth(
            config,
            listener,
            neha_space::config::DeploymentMode::Standalone,
            auth,
        )
        .await
        .expect("the deployment starts")
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(std::iter::empty())
        .build()
        .expect("a client");

    Fixture {
        _directory: directory,
        _running: running,
        base,
        client,
    }
}

/// Finishes the deployment's one-time Operator setup through the real route
/// and returns the Operator's Session cookie.
///
/// A Hosted single-Space deployment prints its one-time token in the setup URL
/// rather than writing `host/operator-token`, which only a multi-Space
/// deployment uses.
async fn set_up(fixture: &Fixture) -> String {
    let setup_url = fixture
        ._running
        .setup_url()
        .expect("an uninitialized deployment offers a setup URL");
    let token = reqwest::Url::parse(setup_url)
        .expect("a setup URL")
        .fragment()
        .expect("the one-time token in the setup URL")
        .to_owned();
    let response = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    let status = response.status();
    let cookie = cookie_header(&response, "__Host-neha_host");
    let body = response.text().await.expect("the setup response");
    assert_eq!(status, StatusCode::OK, "the deployment setup: {body}");
    cookie_pair(&cookie.expect("the Operator Session cookie"))
}

/// The provider configuration every test starts from.
fn provider(idp: &MockIdp) -> ExternalProvider {
    ExternalProvider {
        id: PROVIDER.to_owned(),
        kind: ExternalProviderKind::Oidc,
        display_name: "Corp SSO".to_owned(),
        client_id: CLIENT_ID.to_owned(),
        client_secret: CLIENT_SECRET.to_owned(),
        issuer: Some(idp.issuer()),
        tenant: None,
        scopes: vec![
            "openid".to_owned(),
            "email".to_owned(),
            "profile".to_owned(),
        ],
        allowed_email_domains: Vec::new(),
        allow_sign_up: None,
        trust_unverified_email: false,
        require_email: None,
    }
}

/// A sign-in configuration that keeps the password form.
fn auth(provider: ExternalProvider) -> AuthConfig {
    AuthConfig {
        password_login: true,
        providers: vec![provider],
        ..AuthConfig::default()
    }
}

/// Stores one admission mode without going through an Operator token.
async fn set_registration_mode(fixture: &Fixture, mode: neha_host::RegistrationMode) {
    let store = fixture._running.hosting.cp.store();
    let mut config = store
        .deployment_config()
        .await
        .expect("the deployment configuration");
    config.registration_mode = Some(mode);
    config.updated_at = neha::time::Timestamp::now().as_microseconds();
    store
        .set_deployment_config(&config)
        .await
        .expect("the admission settings");
}

/// Creates one Account whose address is verified, as a password Account would
/// be after following its verification link.
async fn create_verified_account(fixture: &Fixture, email: &str) -> HostAccount {
    let store = fixture._running.hosting.cp.store();
    let account = store
        .create_account(email, "Member", "unused-password-hash", false, 0)
        .await
        .expect("an account");
    let code = store
        .create_email_code("account", email, Duration::from_secs(60))
        .await
        .expect("an email code");
    let verified = store
        .verify_account_email(account.id, email, &code)
        .await
        .expect("the verification")
        .expect("a verified account");
    assert!(verified.email_verified);
    verified
}

/// Every Account the deployment holds.
async fn accounts(fixture: &Fixture) -> Vec<HostAccount> {
    fixture
        ._running
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .expect("the accounts")
}

/// The SingleOrigin default Space that Operator setup creates.
async fn default_space(fixture: &Fixture) -> Id {
    fixture
        ._running
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("the deployment store")
        .expect("the default Space Setup created")
}

/// Creates one Space invitation through the real route and returns its bearer
/// token, which only the invitation URL's fragment carries.
async fn space_invitation_token(fixture: &Fixture, operator: &str, space_id: Id) -> String {
    let created = fixture
        .create_space_invitation(operator, &space_id.to_string())
        .await;
    let url = created["url"].as_str().expect("the invitation URL");
    assert!(
        url.starts_with(&format!("{ORIGIN}/space-invite#")),
        "the invitation URL carries its token in the fragment: {url}"
    );
    url.split_once('#')
        .map(|(_, token)| token.to_owned())
        .expect("the invitation token")
}

/// One started authorization: the values the browser carries back.
struct StartedSignIn {
    /// The provider address the browser follows, query and all.
    authorize_url: String,
    /// The one-time state the callback must present.
    state: String,
    /// The one-time nonce the identity token must repeat.
    nonce: String,
    /// The browser-binding cookie pair the callback must present.
    binding: String,
    /// The full `Set-Cookie` value that bound this browser.
    binding_header: String,
}

/// Starts one sign-in and returns what the browser would carry away.
///
/// The response is the real 302 the provider would receive; the test reads the
/// provider's authorize address and its query exactly as a browser would.
async fn begin(fixture: &Fixture, idp: &MockIdp) -> StartedSignIn {
    begin_with(fixture, idp, "").await
}

/// Starts one sign-in carrying the given query, which never names an
/// invitation: those travel in a request body.
async fn begin_with(fixture: &Fixture, idp: &MockIdp, query: &str) -> StartedSignIn {
    let response = fixture
        .get(
            &format!("/api/host/oauth/{PROVIDER}/start{query}"),
            DOMAIN,
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let location = location(&response);
    let binding_header =
        cookie_header(&response, "__Host-neha_oauth").expect("the browser-binding cookie");
    started_sign_in(idp, &location, binding_header)
}

/// Starts one sign-in whose invitation travels in the request body.
///
/// The answer is the provider address a page follows, rather than a redirect,
/// so no invitation ever reaches a URL that a log records.
async fn begin_with_body(fixture: &Fixture, idp: &MockIdp, body: Value) -> StartedSignIn {
    let response = fixture
        .post(
            &format!("/api/host/oauth/{PROVIDER}/start"),
            DOMAIN,
            None,
            body,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let binding_header =
        cookie_header(&response, "__Host-neha_oauth").expect("the browser-binding cookie");
    let answer: Value = response.json().await.expect("the start answer");
    let url = answer["url"]
        .as_str()
        .expect("the provider address")
        .to_owned();
    started_sign_in(idp, &url, binding_header)
}

/// Reads one started authorization out of the provider address it answers.
fn started_sign_in(idp: &MockIdp, location: &str, binding_header: String) -> StartedSignIn {
    let url = reqwest::Url::parse(location).expect("the provider redirect");
    assert!(
        location.starts_with(&format!("{}/authorize?", idp.issuer())),
        "the browser leaves for the provider's authorize endpoint: {location}"
    );
    assert_eq!(query_value(&url, "response_type").as_deref(), Some("code"));
    assert_eq!(query_value(&url, "client_id").as_deref(), Some(CLIENT_ID));
    assert_eq!(
        query_value(&url, "redirect_uri").as_deref(),
        Some(redirect_uri().as_str())
    );
    assert_eq!(
        query_value(&url, "scope").as_deref(),
        Some("openid email profile")
    );
    assert_eq!(
        query_value(&url, "code_challenge_method").as_deref(),
        Some("S256")
    );
    let state = query_value(&url, "state").expect("a state");
    assert_eq!(state.len(), 43, "the state carries 32 random bytes");
    let nonce = query_value(&url, "nonce").expect("an OIDC nonce");
    assert_eq!(nonce.len(), 43, "the nonce carries 32 random bytes");
    let binding = cookie_pair(&binding_header);
    assert!(
        binding.len() == "__Host-neha_oauth=".len() + 43,
        "the binding carries 32 random bytes: {binding}"
    );

    StartedSignIn {
        authorize_url: location.to_owned(),
        state,
        nonce,
        binding,
        binding_header,
    }
}

/// Answers one provider callback the way the browser would.
async fn callback(
    fixture: &Fixture,
    sign_in: &StartedSignIn,
    code: Option<&str>,
    error: Option<&str>,
    binding: Option<&str>,
) -> reqwest::Response {
    let mut path = format!(
        "/api/host/oauth/{PROVIDER}/callback?state={}",
        sign_in.state
    );
    if let Some(code) = code {
        path.push_str("&code=");
        path.push_str(code);
    }
    if let Some(error) = error {
        path.push_str("&error=");
        path.push_str(error);
    }
    fixture.get(&path, DOMAIN, binding).await
}

/// Sends one request with the given `Origin`, as a page on another site does.
///
/// `None` names no Origin at all, which is how a CLI caller reaches the route.
async fn send_with_origin(
    fixture: &Fixture,
    method: reqwest::Method,
    path: &str,
    cookie: Option<&str>,
    origin: Option<&str>,
    body: Option<Value>,
) -> reqwest::Response {
    let mut request = fixture
        .client
        .request(method, format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN);
    if let Some(origin) = origin {
        request = request.header(reqwest::header::ORIGIN, origin);
    }
    if let Some(cookie) = cookie {
        request = request.header(reqwest::header::COOKIE, cookie);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    request.send().await.expect("a response")
}

/// Asserts one callback signed a new Account in and returns its Session cookie.
///
/// A new Account joins the SingleOrigin default Space, so its browser lands on
/// the deployment's shared origin.
fn assert_signed_in(response: &reqwest::Response) -> String {
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(response), ORIGIN);
    signed_in_cookie(response)
}

/// Asserts one callback signed an existing Account in and returns its Session
/// cookie.
///
/// An Account that already existed has nothing to onboard, so its browser lands
/// on the root page.
fn assert_signed_in_at_root(response: &reqwest::Response) -> String {
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(response), "/");
    signed_in_cookie(response)
}

/// The Session cookie one signed-in callback sets.
fn signed_in_cookie(response: &reqwest::Response) -> String {
    let cookie = cookie_header(response, "__Host-neha_host").expect("a Session cookie");
    cookie_pair(&cookie)
}

/// Asserts one callback refused and sent the browser back to the sign-in page.
fn assert_refused(response: &reqwest::Response, reason: &str) {
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(response), format!("/login?oauth_error={reason}"));
    assert!(
        cookie_header(response, "__Host-neha_host").is_none(),
        "a refused sign-in sets no Session cookie"
    );
}

/// The `Location` one redirect carries.
fn location(response: &reqwest::Response) -> String {
    response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .expect("a redirect location")
        .to_owned()
}

/// One full `Set-Cookie` value, matched by name.
fn cookie_header(response: &reqwest::Response, name: &str) -> Option<String> {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|cookie| cookie.starts_with(&format!("{name}=")))
        .map(str::to_owned)
}

/// The `name=value` pair of one `Set-Cookie` value, without attributes.
fn cookie_pair(cookie: &str) -> String {
    cookie
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// One query parameter of a URL.
fn query_value(url: &reqwest::Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key.as_ref() == name)
        .map(|(_, value)| value.into_owned())
}

/// The signed-in Account the Session cookie names.
async fn me(fixture: &Fixture, cookie: &str) -> Value {
    let response = fixture.get("/api/host/me", DOMAIN, Some(cookie)).await;
    assert_eq!(response.status(), StatusCode::OK);
    response
        .json::<Value>()
        .await
        .expect("the signed-in account")
}

/// A test Authenticator code, computed without waiting for a wall-clock step.
fn totp_code(secret: &str, steps: u64) -> String {
    let seed = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .expect("a base32 seed");
    neha_host::authenticator::code(
        &seed,
        neha_host::authenticator::unix_now() + steps * neha_host::authenticator::PERIOD_SECS,
    )
}

/// The state one scripted fake provider holds.
struct MockState {
    /// The base URL the discovery document and endpoints are published under.
    base: String,
    /// The signing keys the provider publishes.
    jwks: Value,
    /// The token answer the next code exchange receives.
    token: Value,
    /// The UserInfo answer the next profile request receives.
    userinfo: Value,
    /// The token requests the provider received, oldest first.
    token_requests: Vec<TokenForm>,
}

/// One request the fake token endpoint received.
#[derive(Clone, Debug, Default, Deserialize)]
struct TokenForm {
    grant_type: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    redirect_uri: Option<String>,
    code: Option<String>,
    code_verifier: Option<String>,
}

/// The fake provider's shared state.
type SharedState = Arc<Mutex<MockState>>;

/// A loopback OpenID Connect provider whose answers one test scripts.
struct MockIdp {
    state: SharedState,
    task: JoinHandle<()>,
    base: String,
}

impl MockIdp {
    /// Starts the provider on a fresh loopback port.
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a fake provider listener");
        let address = listener.local_addr().expect("a fake provider address");
        let base = format!("http://{address}");
        let state: SharedState = Arc::new(Mutex::new(MockState {
            base: base.clone(),
            jwks: json!({ "keys": [test_key().jwk.clone()] }),
            token: json!({}),
            userinfo: json!({}),
            token_requests: Vec::new(),
        }));
        let router = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get(openid_configuration),
            )
            .route("/authorize", get(authorize))
            .route("/jwks", get(jwks))
            .route("/token", post(token))
            .route("/userinfo", get(userinfo))
            .with_state(Arc::clone(&state));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        Self { state, task, base }
    }

    /// The issuer identifier this provider publishes.
    fn issuer(&self) -> String {
        self.base.clone()
    }

    /// Scripts the identity one token endpoint answer proves.
    ///
    /// An absent email leaves the claim out of the identity token, so the
    /// deployment must read the UserInfo endpoint instead.
    fn issue_identity(&self, nonce: &str, email: Option<&str>, email_verified: Option<bool>) {
        self.issue_identity_for(SUBJECT, nonce, email, email_verified);
    }

    fn issue_identity_for(
        &self,
        subject: &str,
        nonce: &str,
        email: Option<&str>,
        email_verified: Option<bool>,
    ) {
        let id_token = identity_token_for(&self.issuer(), subject, nonce, email, email_verified);
        self.state.lock().expect("the fake provider state").token = json!({
            "id_token": id_token,
            "access_token": "test-access-token",
            "token_type": "Bearer",
        });
    }

    /// Scripts the UserInfo answer.
    fn set_userinfo(&self, userinfo: Value) {
        self.state.lock().expect("the fake provider state").userinfo = userinfo;
    }

    /// The token requests this provider received.
    fn token_requests(&self) -> Vec<TokenForm> {
        self.state
            .lock()
            .expect("the fake provider state")
            .token_requests
            .clone()
    }
}

impl Drop for MockIdp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The provider discovery document.
async fn openid_configuration(State(state): State<SharedState>) -> Response {
    let base = state.lock().expect("the fake provider state").base.clone();
    axum::Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "jwks_uri": format!("{base}/jwks"),
        "userinfo_endpoint": format!("{base}/userinfo"),
    }))
    .into_response()
}

/// The provider's authorization page is never served: the browser stops at the
/// redirect, so touching this route means a test took the wrong path.
async fn authorize() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "the authorization page must not be requested",
    )
        .into_response()
}

/// The provider's published signing keys.
async fn jwks(State(state): State<SharedState>) -> Response {
    axum::Json(state.lock().expect("the fake provider state").jwks.clone()).into_response()
}

/// The provider's code exchange.
async fn token(State(state): State<SharedState>, Form(form): Form<TokenForm>) -> Response {
    let expected_redirect = redirect_uri();
    let (accepted, body) = {
        let mut state = state.lock().expect("the fake provider state");
        let accepted = form.grant_type.as_deref() == Some("authorization_code")
            && form.client_id.as_deref() == Some(CLIENT_ID)
            && form.client_secret.as_deref() == Some(CLIENT_SECRET)
            && form.redirect_uri.as_deref() == Some(expected_redirect.as_str())
            && form.code.as_deref() == Some(TEST_CODE)
            && form
                .code_verifier
                .as_deref()
                .is_some_and(|verifier| verifier.len() == 43);
        let body = state.token.clone();
        state.token_requests.push(form);
        (accepted, body)
    };
    if accepted {
        axum::Json(body).into_response()
    } else {
        (StatusCode::BAD_REQUEST, "invalid_grant").into_response()
    }
}

/// The provider's UserInfo endpoint.
async fn userinfo(State(state): State<SharedState>) -> Response {
    axum::Json(
        state
            .lock()
            .expect("the fake provider state")
            .userinfo
            .clone(),
    )
    .into_response()
}

/// One signing key the fake provider publishes.
struct TestKey {
    kid: &'static str,
    der: Vec<u8>,
    jwk: Value,
}

/// The RSA-2048 key every test signs with.
///
/// One key is enough: every fake provider publishes it as `rsa-1`, and no test
/// depends on the key changing.
fn test_key() -> &'static TestKey {
    static KEY: OnceLock<TestKey> = OnceLock::new();

    KEY.get_or_init(|| {
        let der = neha_host::test_keys::RSA_2048_PKCS1_DER;
        let private = rsa::PrivateKey::from_pkcs1_der(der).expect("a test RSA key");

        TestKey {
            kid: "rsa-1",
            der: der.to_vec(),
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

fn identity_token_for(
    issuer: &str,
    subject: &str,
    nonce: &str,
    email: Option<&str>,
    email_verified: Option<bool>,
) -> String {
    let mut claims = json!({
        "iss": issuer,
        "aud": CLIENT_ID,
        "sub": subject,
        "exp": neha::time::Timestamp::now().as_microseconds() / 1_000_000 + 300,
        "nonce": nonce,
    });
    if let Some(email) = email {
        claims["email"] = json!(email);
    }
    if let Some(email_verified) = email_verified {
        claims["email_verified"] = json!(email_verified);
    }
    neha_host::test_support::sign_oidc_token(&test_key().der, test_key().kid, &claims)
}

#[tokio::test]
async fn an_open_deployment_creates_a_passwordless_account_at_first_external_sign_in() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    let before = accounts(&fixture).await.len();

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    let cookie = assert_signed_in(&response);

    let account = me(&fixture, &cookie).await;
    assert_eq!(account["email"], json!(MEMBER_EMAIL));
    assert_eq!(account["email_verified"], json!(true));
    assert_eq!(account["has_password"], json!(false));

    // The code reached the real token endpoint with its PKCE verifier.
    let requests = idp.token_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].grant_type.as_deref(),
        Some("authorization_code")
    );
    assert_eq!(requests[0].client_id.as_deref(), Some(CLIENT_ID));
    assert_eq!(requests[0].client_secret.as_deref(), Some(CLIENT_SECRET));
    assert_eq!(requests[0].code.as_deref(), Some(TEST_CODE));
    assert_eq!(requests[0].code_verifier.as_deref().map(str::len), Some(43));
    assert_eq!(
        requests[0].redirect_uri.as_deref(),
        Some(redirect_uri().as_str())
    );

    let after = accounts(&fixture).await;
    assert_eq!(
        after.len(),
        before + 1,
        "the external sign-in creates one Account"
    );
    let member = after
        .iter()
        .find(|account| account.email.as_deref() == Some(MEMBER_EMAIL))
        .expect("the Account the verified address proves");
    assert!(member.email_verified);
    assert!(!member.is_operator);
    let identities = fixture
        ._running
        .hosting
        .cp
        .store()
        .identities(member.id)
        .await
        .expect("the linked identities");
    assert_eq!(identities.len(), 1);
    assert_eq!(identities[0].provider_id, PROVIDER);
    assert_eq!(identities[0].subject, SUBJECT);
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_provider_that_admits_its_users_creates_an_account_on_an_invite_only_deployment() {
    let idp = MockIdp::start().await;
    let mut provider = provider(&idp);
    provider.allow_sign_up = Some(true);
    let fixture = fixture_with(auth(provider)).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::InviteOnly).await;
    let before = accounts(&fixture).await.len();

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    let cookie = assert_signed_in(&response);

    let account = me(&fixture, &cookie).await;
    assert_eq!(account["email"], json!(MEMBER_EMAIL));
    assert_eq!(account["email_verified"], json!(true));
    assert_eq!(account["has_password"], json!(false));
    let after = accounts(&fixture).await;
    assert_eq!(
        after.len(),
        before + 1,
        "the provider's admission creates one Account"
    );
    assert!(
        after
            .iter()
            .any(|account| account.email.as_deref() == Some(MEMBER_EMAIL)),
        "the Account carries the address the provider proved"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn an_invite_only_deployment_refuses_a_provider_that_does_not_admit_new_users() {
    let idp = MockIdp::start().await;
    let mut provider = provider(&idp);
    provider.allow_sign_up = Some(false);
    let fixture = fixture_with(auth(provider)).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::InviteOnly).await;
    let before = accounts(&fixture).await.len();

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;

    assert_refused(&response, "allows_no_sign_up");
    assert_eq!(
        accounts(&fixture).await.len(),
        before,
        "the refused sign-in creates no Account"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_verified_address_links_the_external_identity_to_the_existing_account() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    let original = create_verified_account(&fixture, MEMBER_EMAIL).await;
    let before = accounts(&fixture).await.len();

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    let cookie = assert_signed_in_at_root(&response);

    let account = me(&fixture, &cookie).await;
    assert_eq!(account["id"], json!(original.id.to_string()));
    assert_eq!(
        accounts(&fixture).await.len(),
        before,
        "the address links instead of duplicating"
    );
    let identities = fixture
        ._running
        .hosting
        .cp
        .store()
        .identities(original.id)
        .await
        .expect("the linked identities");
    assert_eq!(identities.len(), 1);
    assert_eq!(identities[0].account_id, original.id);
    assert_eq!(identities[0].provider_id, PROVIDER);
    assert_eq!(identities[0].subject, SUBJECT);
    fixture.shutdown().await;
}

#[tokio::test]
async fn an_unverified_account_with_the_same_address_must_be_verified_first() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    let existing = fixture
        ._running
        .hosting
        .cp
        .store()
        .create_account(MEMBER_EMAIL, "Member", "unused-password-hash", false, 0)
        .await
        .expect("an unverified account");
    assert!(!existing.email_verified);
    let before = accounts(&fixture).await.len();

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;

    assert_refused(&response, "verify_first");
    assert_eq!(
        accounts(&fixture).await.len(),
        before,
        "no second Account is created"
    );
    let identities = fixture
        ._running
        .hosting
        .cp
        .store()
        .identities(existing.id)
        .await
        .expect("the linked identities");
    assert!(identities.is_empty(), "an unverified address links nothing");
    fixture.shutdown().await;
}

#[tokio::test]
async fn an_unverified_provider_address_is_refused_unless_the_provider_is_trusted() {
    let idp = MockIdp::start().await;
    idp.set_userinfo(json!({"sub": SUBJECT, "email": MEMBER_EMAIL}));

    // The identity token names no address, so the deployment reads the
    // UserInfo answer, which says nothing about verification.
    let untrusted = fixture_with(auth(provider(&idp))).await;
    set_registration_mode(&untrusted, neha_host::RegistrationMode::Open).await;
    let before = accounts(&untrusted).await.len();
    let sign_in = begin(&untrusted, &idp).await;
    idp.issue_identity(&sign_in.nonce, None, None);
    let response = callback(
        &untrusted,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    assert_refused(&response, "unverified");
    assert_eq!(
        accounts(&untrusted).await.len(),
        before,
        "the refused sign-in creates no Account"
    );

    let mut trusted = provider(&idp);
    trusted.trust_unverified_email = true;
    let fixture = fixture_with(auth(trusted)).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    let before = accounts(&fixture).await.len();
    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, None, None);
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;

    let cookie = assert_signed_in(&response);
    let account = me(&fixture, &cookie).await;
    assert_eq!(account["email"], json!(MEMBER_EMAIL));
    let after = accounts(&fixture).await;
    assert_eq!(
        after.len(),
        before + 1,
        "the trusted provider's address creates one Account"
    );
    assert!(
        after
            .iter()
            .any(|account| account.email.as_deref() == Some(MEMBER_EMAIL)),
        "the Account carries the address the provider reported"
    );
    untrusted.shutdown().await;
    fixture.shutdown().await;
}

#[tokio::test]
async fn an_address_outside_the_providers_allowed_domains_is_refused() {
    let idp = MockIdp::start().await;
    let mut provider = provider(&idp);
    provider.allowed_email_domains = vec!["acme.com".to_owned()];
    let fixture = fixture_with(auth(provider)).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    let before = accounts(&fixture).await.len();

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some("bob@other.com"), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    assert_refused(&response, "domain");
    assert_eq!(
        accounts(&fixture).await.len(),
        before,
        "the refused sign-in creates no Account"
    );

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some("bob@acme.com"), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    let cookie = assert_signed_in(&response);
    let account = me(&fixture, &cookie).await;
    assert_eq!(account["email"], json!("bob@acme.com"));
    let after = accounts(&fixture).await;
    assert_eq!(
        after.len(),
        before + 1,
        "the admitted address creates one Account"
    );
    assert!(
        after
            .iter()
            .any(|account| account.email.as_deref() == Some("bob@acme.com")),
        "the Account carries the admitted address"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_callback_without_the_binding_cookie_is_expired() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    let before = accounts(&fixture).await.len();

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(&fixture, &sign_in, Some(TEST_CODE), None, None).await;

    assert_refused(&response, "expired");
    assert_eq!(
        accounts(&fixture).await.len(),
        before,
        "no Account is created"
    );
    let cleared = cookie_header(&response, "__Host-neha_oauth").expect("the cleared binding");
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_replayed_callback_state_is_expired() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    let before = accounts(&fixture).await.len();

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    assert_signed_in(&response);
    let signed_in = accounts(&fixture).await.len();
    assert_eq!(
        signed_in,
        before + 1,
        "the first callback signs one Account in"
    );

    let replay = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    assert_refused(&replay, "expired");
    assert_eq!(
        accounts(&fixture).await.len(),
        signed_in,
        "the replay signs in no one"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_provider_cancellation_returns_to_the_sign_in_page() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    let before = accounts(&fixture).await.len();

    let sign_in = begin(&fixture, &idp).await;
    let response = callback(
        &fixture,
        &sign_in,
        None,
        Some("access_denied"),
        Some(&sign_in.binding),
    )
    .await;

    assert_refused(&response, "cancelled");
    assert_eq!(
        accounts(&fixture).await.len(),
        before,
        "the cancelled sign-in creates no Account"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_cancelled_sign_in_restores_the_invitation_it_started_from() {
    let idp = MockIdp::start().await;
    let mut provider = provider(&idp);
    provider.allow_sign_up = Some(false);
    let (fixture, operator) = fixture_with_operator(auth(provider)).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::InviteOnly).await;
    let created = fixture.create_invitation(&operator, 1).await;
    let invite = invitation_token(&created);

    // A cancelled Account invitation returns to the invitation page with the
    // token it started from, so the User can retry instead of losing it.
    let started = begin_with_body(&fixture, &idp, json!({"invite": invite})).await;
    let response = callback(
        &fixture,
        &started,
        None,
        Some("access_denied"),
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!("/invite?oauth_error=cancelled#{invite}")
    );

    // Only a browser that proved it started the trip gets the token back: a
    // callback without the binding cookie is refused without it.
    let started = begin_with_body(&fixture, &idp, json!({"invite": invite})).await;
    let refused = callback(&fixture, &started, None, Some("access_denied"), None).await;
    assert_eq!(refused.status(), StatusCode::FOUND);
    assert_eq!(location(&refused), "/invite?oauth_error=expired");

    // The same holds for a Space invitation, on the page that owns it.
    let space = default_space(&fixture).await;
    let space_invite = space_invitation_token(&fixture, &operator, space).await;
    let started = begin_with_body(&fixture, &idp, json!({"space_invite": space_invite})).await;
    let response = callback(
        &fixture,
        &started,
        None,
        Some("access_denied"),
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!("/space-invite?oauth_error=cancelled#{space_invite}")
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_refused_token_exchange_reads_as_refused() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    // The provider answers the code exchange with `invalid_grant`; that is a
    // refusal, not an unreachable provider, and the sign-in page says so.
    let response = callback(
        &fixture,
        &sign_in,
        Some("a-code-the-provider-refuses"),
        None,
        Some(&sign_in.binding),
    )
    .await;
    assert_refused(&response, "refused");
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_get_start_ignores_invitation_tokens() {
    let idp = MockIdp::start().await;
    let mut provider = provider(&idp);
    provider.allow_sign_up = Some(false);
    let (fixture, operator) = fixture_with_operator(auth(provider)).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::InviteOnly).await;
    let created = fixture.create_invitation(&operator, 1).await;
    let token = invitation_token(&created);
    let before = accounts(&fixture).await.len();

    // A query token never reaches the provider, and the request it started
    // cannot restore it: the refusal lands on the sign-in page with no fragment.
    let started = begin_with(&fixture, &idp, &format!("?invite={token}")).await;
    assert!(
        !started.authorize_url.contains(&token),
        "the start redirect carries no invitation: {}",
        started.authorize_url
    );
    let response = callback(
        &fixture,
        &started,
        None,
        Some("access_denied"),
        Some(&started.binding),
    )
    .await;
    assert_refused(&response, "cancelled");

    // A new Account cannot be created either: the invite-only deployment saw
    // no invitation, because the GET dropped the one it named.
    let started = begin_with(&fixture, &idp, &format!("?invite={token}")).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    assert_refused(&response, "allows_no_sign_up");
    assert_eq!(
        accounts(&fixture).await.len(),
        before,
        "the dropped invitation creates no Account"
    );
    let invitations = fixture
        ._running
        .hosting
        .cp
        .store()
        .list_account_invitations()
        .await
        .expect("the invitations");
    assert!(
        invitations[0].used_at.is_none(),
        "the dropped invitation is not spent"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_post_start_redeems_an_account_invitation() {
    let idp = MockIdp::start().await;
    let mut provider = provider(&idp);
    provider.allow_sign_up = Some(false);
    let (fixture, operator) = fixture_with_operator(auth(provider)).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::InviteOnly).await;
    let created = fixture.create_invitation(&operator, 1).await;
    let token = invitation_token(&created);
    let before = accounts(&fixture).await.len();

    // Another site may not start the ceremony the body carries.
    let refused = send_with_origin(
        &fixture,
        reqwest::Method::POST,
        &format!("/api/host/oauth/{PROVIDER}/start"),
        None,
        Some("https://evil.example"),
        Some(json!({"invite": token})),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    let started = begin_with_body(&fixture, &idp, json!({"invite": token})).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    // The invitation itself was the admission and is spent by this sign-in.
    let cookie = assert_signed_in_at_root(&response);
    let account = me(&fixture, &cookie).await;
    assert_eq!(account["email"], json!(MEMBER_EMAIL));
    assert_eq!(
        accounts(&fixture).await.len(),
        before + 1,
        "the body invitation creates one Account"
    );
    let invitations = fixture
        ._running
        .hosting
        .cp
        .store()
        .list_account_invitations()
        .await
        .expect("the invitations");
    assert!(
        invitations[0].used_at.is_some(),
        "the body invitation is spent"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn an_account_with_an_authenticator_signs_in_through_the_provider_without_a_code() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    let cookie = assert_signed_in(&response);

    let started = fixture
        .post(
            "/api/host/authenticator/start",
            DOMAIN,
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("the Authenticator setup");
    let secret = started["secret"]
        .as_str()
        .expect("the one-time seed")
        .to_owned();
    let confirmed = fixture
        .post(
            "/api/host/authenticator/confirm",
            DOMAIN,
            Some(&cookie),
            json!({"code": totp_code(&secret, 0)}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::NO_CONTENT);

    // The Authenticator guards password sign-in; the provider answer is
    // admission enough, so the callback delivers the Session directly.
    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    let cookie = assert_signed_in_at_root(&response);
    let account = me(&fixture, &cookie).await;
    assert_eq!(account["has_authenticator"], json!(true));
    assert_eq!(account["email"], json!(MEMBER_EMAIL));
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_deployment_without_password_sign_in_refuses_every_password_route() {
    let idp = MockIdp::start().await;
    let mut provider = provider(&idp);
    provider.allow_sign_up = Some(true);
    let fixture = fixture_with(AuthConfig {
        password_login: false,
        providers: vec![provider],
        ..AuthConfig::default()
    })
    .await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::InviteOnly).await;

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    let cookie = assert_signed_in(&response);

    let attempts = [
        (
            "/api/host/login",
            json!({"email": MEMBER_EMAIL, "password": "correct horse battery"}),
        ),
        (
            "/api/host/register",
            json!({"email": "newcomer@example.com", "password": "correct horse battery"}),
        ),
        ("/api/host/password/request", json!({"email": MEMBER_EMAIL})),
        (
            "/api/host/password/reset",
            json!({
                "email": MEMBER_EMAIL,
                "code": "123456",
                "password": "correct horse battery",
            }),
        ),
    ];
    for (path, body) in attempts {
        let response = fixture.post(path, DOMAIN, None, body).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        let refused: Value = response.json().await.expect("the refusal");
        assert_eq!(refused["code"], json!("password_login_disabled"), "{path}");
    }
    let changed = fixture
        .post(
            "/api/host/password/change",
            DOMAIN,
            Some(&cookie),
            json!({"current": "old password", "new": "new password"}),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::FORBIDDEN);
    let refused: Value = changed.json().await.expect("the refusal");
    assert_eq!(refused["code"], json!("password_login_disabled"));

    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("the deployment configuration");
    assert_eq!(config["password_login"], json!(false));
    fixture.shutdown().await;
}

#[tokio::test]
async fn the_configuration_names_the_providers_in_display_order() {
    let idp = MockIdp::start().await;

    let bare = fixture_with(AuthConfig::default()).await;
    let config = bare
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("the deployment configuration");
    assert_eq!(config["password_login"], json!(true));
    assert_eq!(config["external_providers"], json!([]));

    let second = ExternalProvider {
        id: "hub".to_owned(),
        kind: ExternalProviderKind::GitHub,
        display_name: "Code Hub".to_owned(),
        client_id: "github-client".to_owned(),
        client_secret: "github-secret".to_owned(),
        issuer: None,
        tenant: None,
        scopes: vec!["read:user".to_owned()],
        allowed_email_domains: Vec::new(),
        allow_sign_up: None,
        trust_unverified_email: false,
        require_email: None,
    };
    let fixture = fixture_with(AuthConfig {
        password_login: false,
        providers: vec![provider(&idp), second],
        ..AuthConfig::default()
    })
    .await;
    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("the deployment configuration");
    assert_eq!(config["password_login"], json!(false));
    assert_eq!(
        config["external_providers"],
        json!([
            {"id": "corp", "kind": "oidc", "display_name": "Corp SSO"},
            {"id": "hub", "kind": "github", "display_name": "Code Hub"},
        ])
    );
    bare.shutdown().await;
    fixture.shutdown().await;
}

#[tokio::test]
async fn the_external_sign_in_cookies_carry_their_security_attributes() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;

    let sign_in = begin(&fixture, &idp).await;
    let binding = sign_in.binding_header.clone();
    assert!(binding.starts_with("__Host-neha_oauth="), "{binding}");
    assert!(binding.contains("; Path=/"), "{binding}");
    assert!(binding.contains("; HttpOnly"), "{binding}");
    assert!(binding.contains("; SameSite=Lax"), "{binding}");
    assert!(binding.contains("; Max-Age=600"), "{binding}");
    assert!(binding.ends_with("; Secure"), "{binding}");

    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let session = cookie_header(&response, "__Host-neha_host").expect("the Session cookie");
    assert!(session.starts_with("__Host-neha_host="), "{session}");
    assert!(session.contains("; HttpOnly"), "{session}");
    assert!(session.contains("; SameSite=Strict"), "{session}");
    assert!(session.contains("; Secure"), "{session}");

    let sign_in = begin(&fixture, &idp).await;
    let refused = callback(&fixture, &sign_in, Some(TEST_CODE), None, None).await;
    let cleared = cookie_header(&refused, "__Host-neha_oauth").expect("the cleared binding");
    assert!(cleared.starts_with("__Host-neha_oauth=;"), "{cleared}");
    assert!(cleared.contains("; Max-Age=0"), "{cleared}");
    assert!(cleared.ends_with("; Secure"), "{cleared}");
    fixture.shutdown().await;
}

#[test]
fn the_external_sign_in_debug_impls_print_no_secret() {
    use neha_host::control_plane::{ExternalCallback, ExternalStart, ExternalStep};
    use neha_host::oauth::{PendingLink, PendingSignIn};

    let start = ExternalStart {
        return_to: Some("/device?code=device-code".to_owned()),
        invite: Some("invite-secret".to_owned()),
        space_invite: Some("space-secret".to_owned()),
        link_account: None,
        link_session: None,
    };
    let callback = ExternalCallback {
        state: Some("state-secret".to_owned()),
        code: Some("code-secret".to_owned()),
        error: Some("access_denied".to_owned()),
    };
    let step = ExternalStep {
        location: "https://idp.example/authorize?state=state-secret".to_owned(),
        cookies: vec!["__Host-neha_oauth=binding-secret; Path=/".to_owned()],
    };
    let pending = PendingSignIn {
        provider_id: PROVIDER.to_owned(),
        binding: "binding-digest".to_owned(),
        verifier: "verifier-secret".to_owned(),
        nonce: Some("nonce-secret".to_owned()),
        return_to: Some("/device?code=device-code".to_owned()),
        invite: Some("invite-secret".to_owned()),
        space_invite: Some("space-secret".to_owned()),
        link_account_id: None,
        link_session_id: None,
    };
    let link = PendingLink {
        account_id: "an-account".to_owned(),
        session_id: "a-session".to_owned(),
        provider_id: PROVIDER.to_owned(),
        subject: "subject-secret".to_owned(),
        email: Some(MEMBER_EMAIL.to_owned()),
        email_verified: true,
    };

    let printed = [
        format!("{start:?}"),
        format!("{callback:?}"),
        format!("{step:?}"),
        format!("{pending:?}"),
        format!("{link:?}"),
    ];
    for line in &printed {
        for secret in [
            "invite-secret",
            "space-secret",
            "device-code",
            "state-secret",
            "code-secret",
            "binding-secret",
            "binding-digest",
            "verifier-secret",
            "nonce-secret",
            "subject-secret",
            MEMBER_EMAIL,
        ] {
            assert!(!line.contains(secret), "{secret} leaked: {line}");
        }
        assert!(
            line.contains("<redacted>"),
            "a redacted field names its placeholder: {line}"
        );
    }
}

#[tokio::test]
async fn an_external_sign_in_never_creates_the_first_account() {
    let idp = MockIdp::start().await;
    let fixture = uninitialized_fixture_with(auth(provider(&idp))).await;
    // Even an open deployment refuses: registration mode never hands out the
    // first Account, because Operator setup is what claims it.
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;

    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;

    // Operator setup claims the first Account and refuses once one exists, so
    // an external sign-in that got there first would lock the deployment out.
    assert_refused(&response, "setup_required");
    assert_eq!(
        accounts(&fixture).await.len(),
        0,
        "the refused sign-in creates no Account"
    );

    // The deployment is still claimable, which is the point of refusing.
    set_up(&fixture).await;
    let accounts = accounts(&fixture).await;
    assert_eq!(accounts.len(), 1);
    assert!(accounts[0].is_operator);
    assert_eq!(accounts[0].email.as_deref(), Some("owner@example.com"));
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_space_invitation_creates_an_account_that_lands_in_its_space() {
    let idp = MockIdp::start().await;
    let mut provider = provider(&idp);
    // The invitation is the admission, so self sign-up stays closed.
    provider.allow_sign_up = Some(false);
    let (fixture, operator) = fixture_with_operator(auth(provider)).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::InviteOnly).await;
    let space = default_space(&fixture).await;
    let (owner_account, owner_session) = fixture
        .root_account(&operator)
        .await
        .expect("the Operator Session");
    fixture
        ._running
        .hosting
        .enter_space(&owner_account, &owner_session, space)
        .await
        .expect("enter the default Space");
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .read()
        .await
        .get(&space)
        .cloned()
        .expect("the open default Space");
    let owner_subject = fixture._running.hosting.cp.subject(space, owner_account.id);
    let owner_local = runtime
        .server
        .identity
        .delegated_account(neha_space::server::DELEGATED_ISSUER, &owner_subject)
        .await
        .expect("the local Owner")
        .expect("the provisioned Owner");
    let board: Id = super::execute_test_command(
        &runtime.server,
        &owner_local,
        CommandCall::BoardCreate {
            name: "Roadmap".to_owned(),
            description: None,
            users: Vec::new(),
            bots: Vec::new(),
            claimants: Vec::new(),
            tags: Vec::new(),
            public: false,
        },
    )
    .await
    .expect("the Board")["board"]
        .as_str()
        .expect("a Board id")
        .parse()
        .expect("a Board identifier");
    let (_, invitation) = fixture
        ._running
        .hosting
        .cp
        .create_space_invitation_idempotent(
            &owner_account,
            space,
            Some("OIDC landing"),
            1,
            Some("board"),
            Some(board),
            Some("oidc-landing"),
        )
        .await
        .expect("the landing invitation");
    let token = fixture
        ._running
        .hosting
        .cp
        .sealer()
        .space_invitation_token(invitation.id)
        .expect("the derived token");
    let before = accounts(&fixture).await.len();
    let notices_before = runtime
        .server
        .store
        .reader()
        .events_from(neha::seq::Seq::ZERO, 1000)
        .await
        .expect("the Space Record")
        .events
        .iter()
        .filter(|event| event.kind == neha::record::EventKind::InvitationChanged)
        .count();

    let sign_in = begin_with_body(&fixture, &idp, json!({"space_invite": token})).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    assert!(
        runtime
            .server
            .store
            .reader()
            .events_from(neha::seq::Seq::ZERO, 1000)
            .await
            .expect("the Space Record")
            .events
            .iter()
            .filter(|event| event.kind == neha::record::EventKind::InvitationChanged)
            .count()
            > notices_before,
        "an external registration acceptance records an InvitationChanged notice"
    );
    // The Account is already a Member, so it lands in the Space it joined,
    // whose SingleOrigin origin is the deployment origin, carrying the Board
    // landing target the invitation named.
    assert_eq!(
        location(&response),
        format!("{ORIGIN}/?landing=board%3A{board}")
    );
    let cookie = signed_in_cookie(&response);

    let account = me(&fixture, &cookie).await;
    assert_eq!(account["email"], json!(MEMBER_EMAIL));
    assert_eq!(account["email_verified"], json!(true));
    assert_eq!(account["has_password"], json!(false));
    let account_id: Id = account["id"]
        .as_str()
        .expect("the Account id")
        .parse()
        .expect("a valid Account id");

    assert_eq!(
        accounts(&fixture).await.len(),
        before + 1,
        "the invitation creates one Account"
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .space_role(space, account_id)
            .await
            .expect("the Space role")
            .as_deref(),
        Some("member"),
        "the new Account joined the invited Space as a Member"
    );
    let invitation = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation(&token)
        .await
        .expect("the Space invitation")
        .expect("the Space invitation");
    assert_eq!(invitation.use_count, 1);
    assert_eq!(invitation.used_by, Some(account_id));
    assert!(
        invitation.used_at.is_some(),
        "the single-use invitation is spent"
    );

    // The Membership is usable only once the Space itself opens this Account:
    // its authenticated endpoint resolves the Host session to the pairwise
    // Subject and answers with the Member it provisioned. An unauthenticated
    // request is refused, so this 200 is the Space, not an open route.
    assert_eq!(
        fixture.get("/api/me", DOMAIN, None).await.status(),
        StatusCode::UNAUTHORIZED,
        "the Space endpoint refuses an unauthenticated caller"
    );
    let space_me = fixture.get("/api/me", DOMAIN, Some(&cookie)).await;
    assert_eq!(
        space_me.status(),
        StatusCode::OK,
        "the Space opens the Account that joined through the invitation"
    );
    let space_me: Value = space_me.json().await.expect("the Space Account");
    assert_eq!(space_me["display_name"], account["display_name"]);
    assert_eq!(space_me["role"], json!("member"));
    assert_eq!(space_me["is_admin"], json!(false));
    let space_account: Id = space_me["id"]
        .as_str()
        .expect("the Space-local Account id")
        .parse()
        .expect("a valid Space-local Account id");
    assert!(
        runtime
            .server
            .state
            .read()
            .expect("the Space state")
            .reads_board(board, space_account)
            .is_some(),
        "the OIDC acceptance grants the invitation's Board landing target"
    );

    // The Space-local row names this Account's pairwise Subject, which is what
    // the Space authentication above matched on.
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(
        fixture
            ._running
            .hosting
            .space_path(space)
            .join("db/neha.sqlite3"),
    );
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("the Space database");
    let member: Option<(String, String, String)> = sqlx::query_as(
        "SELECT i.subject, a.display_name, a.role FROM account_identities i \
         JOIN accounts a ON a.id = i.account_id WHERE a.id = ?",
    )
    .bind(space_account.to_string())
    .fetch_optional(&pool)
    .await
    .expect("the Space-local member");
    pool.close().await;
    let (subject, display_name, role) = member.expect("the Space-local delegated Member row");
    assert_eq!(
        subject,
        fixture._running.hosting.cp.subject(space, account_id),
        "the Space row carries this Account's pairwise Subject"
    );
    assert_eq!(display_name, "member");
    assert_eq!(role, "member");
    fixture.shutdown().await;
}

#[tokio::test]
async fn an_existing_account_from_a_space_invitation_lands_on_its_invitation_page() {
    let idp = MockIdp::start().await;
    let (fixture, operator) = fixture_with_operator(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;

    // The first sign-in creates the Account and links the external identity.
    let sign_in = begin(&fixture, &idp).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    let cookie = assert_signed_in(&response);
    let account = me(&fixture, &cookie).await;
    let account_id = account["id"].as_str().expect("the Account id").to_owned();
    let before = accounts(&fixture).await.len();

    let space = default_space(&fixture).await;
    let token = space_invitation_token(&fixture, &operator, space).await;

    // The same identity comes back carrying the invitation.
    let sign_in = begin_with_body(&fixture, &idp, json!({"space_invite": token})).await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;

    assert_eq!(response.status(), StatusCode::FOUND);
    // The Account already exists, so the page completes the join; the callback
    // hands it the token it came with.
    assert_eq!(location(&response), format!("/space-invite#{token}"));
    let cookie = signed_in_cookie(&response);
    let again = me(&fixture, &cookie).await;
    assert_eq!(again["id"], json!(account_id), "the same Account signs in");
    assert_eq!(
        accounts(&fixture).await.len(),
        before,
        "no Account is created"
    );
    let invitation = fixture
        ._running
        .hosting
        .cp
        .store()
        .space_invitation(&token)
        .await
        .expect("the Space invitation")
        .expect("the Space invitation");
    assert_eq!(
        invitation.use_count, 0,
        "the callback leaves acceptance to the page"
    );
    assert!(invitation.used_at.is_none());

    // A sign-in the Desktop started returns to the invitation page carrying
    // its approval code, so accepting or recovering a display name returns
    // there and the approval can finish.
    let sign_in = begin_with_body(
        &fixture,
        &idp,
        json!({
            "space_invite": token,
            "return_to": "/device?code=ABCD-EFGH",
        }),
    )
    .await;
    idp.issue_identity(&sign_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &sign_in,
        Some(TEST_CODE),
        None,
        Some(&sign_in.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(
        location(&response),
        format!("/space-invite?device=ABCD-EFGH#{token}")
    );
    fixture.shutdown().await;
}

/// Starts linking one provider to the signed-in Account.
///
/// The browser leaves the page for the provider, so the answer is the address
/// to follow rather than a redirect the test can read directly.
async fn begin_link(fixture: &Fixture, idp: &MockIdp, cookie: &str) -> StartedSignIn {
    let response = fixture
        .post(
            &format!("/api/host/oauth/{PROVIDER}/link"),
            DOMAIN,
            Some(cookie),
            serde_json::json!({}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let binding_header =
        cookie_header(&response, "__Host-neha_oauth").expect("the browser-binding cookie");
    let answer: Value = response.json().await.expect("the link answer");
    let url = answer["url"].as_str().expect("the provider address");
    started_sign_in(idp, url, binding_header)
}

/// Creates one password-protected Account and its Session cookie.
async fn password_account(fixture: &Fixture, email: &str) -> (HostAccount, String) {
    fixture.account_cookie_named(email, "Secured", 1).await
}

#[tokio::test]
async fn a_cross_site_origin_cannot_link_or_unlink_an_identity() {
    let idp = MockIdp::start().await;
    let fixture = fixture_with(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    // A provider-only Account gains a password, so nothing but the Origin
    // stands between a cross-site page and the removal.
    let started = begin(&fixture, &idp).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let cookie = assert_signed_in(
        &callback(
            &fixture,
            &started,
            Some(TEST_CODE),
            None,
            Some(&started.binding),
        )
        .await,
    );
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&cookie))
        .await
        .json()
        .await
        .expect("the signed-in Account");
    let account: Id = me["id"].as_str().expect("an id").parse().expect("an id");
    let password = fixture
        .post(
            "/api/host/password/change",
            DOMAIN,
            Some(&cookie),
            json!({"current": "", "new": "a long enough password"}),
        )
        .await;
    assert_eq!(password.status(), StatusCode::NO_CONTENT);
    let link = format!("/api/host/oauth/{PROVIDER}/link");

    // The deployment's own page starts a link.
    let same = fixture.post(&link, DOMAIN, Some(&cookie), json!({})).await;
    assert_eq!(same.status(), StatusCode::OK);

    // A second way in is seeded directly, so one link can go and another can
    // still be the target of the cross-site attempt below.
    fixture
        ._running
        .hosting
        .cp
        .store()
        .link_identity(account, PROVIDER, "second-subject", None, false)
        .await
        .expect("a second linked identity");
    let linked = fixture
        ._running
        .hosting
        .cp
        .store()
        .identities(account)
        .await
        .expect("the linked identities");
    assert_eq!(linked.len(), 2);
    let first = linked
        .iter()
        .find(|identity| identity.subject == SUBJECT)
        .expect("the provider's first link")
        .id;
    let second = linked
        .iter()
        .find(|identity| identity.subject == "second-subject")
        .expect("the seeded link")
        .id;

    // The deployment's own page removes one link.
    let removed = fixture
        .delete(
            &format!("/api/host/identities/{first}"),
            DOMAIN,
            Some(&cookie),
        )
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);

    // A page on another site may neither start a link nor spend one.
    let unlink = format!("/api/host/identities/{second}");
    let cross = send_with_origin(
        &fixture,
        reqwest::Method::POST,
        &link,
        Some(&cookie),
        Some("https://evil.example"),
        Some(json!({})),
    )
    .await;
    assert_eq!(cross.status(), StatusCode::FORBIDDEN);
    let cross = send_with_origin(
        &fixture,
        reqwest::Method::DELETE,
        &unlink,
        Some(&cookie),
        Some("https://evil.example"),
        None,
    )
    .await;
    assert_eq!(cross.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .identities(account)
            .await
            .expect("the linked identities")
            .len(),
        1,
        "the cross-site removal spends nothing"
    );

    // A caller that names no Origin is not a browser carrying another site's
    // page; `neha account identities unlink` reaches the route this way.
    let removed = send_with_origin(
        &fixture,
        reqwest::Method::DELETE,
        &unlink,
        Some(&cookie),
        None,
        None,
    )
    .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .identities(account)
            .await
            .expect("the linked identities")
            .is_empty()
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn the_linked_identities_list_names_the_providers_of_the_caller_only() {
    let idp = MockIdp::start().await;
    let (fixture, operator) = fixture_with_operator(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    let _ = operator;
    let response = begin(&fixture, &idp).await;
    idp.issue_identity(&response.nonce, Some(MEMBER_EMAIL), Some(true));
    let cookie = assert_signed_in(
        &callback(
            &fixture,
            &response,
            Some(TEST_CODE),
            None,
            Some(&response.binding),
        )
        .await,
    );
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&cookie))
        .await
        .json()
        .await
        .expect("the signed-in Account");
    let listed: Value = fixture
        .get("/api/host/identities", DOMAIN, Some(&cookie))
        .await
        .json()
        .await
        .expect("the linked identities");
    let identities = listed["identities"].as_array().expect("one list");
    assert_eq!(identities.len(), 1, "{listed}");
    assert_eq!(identities[0]["account_id"], Value::Null);
    assert_eq!(identities[0]["provider_id"].as_str(), Some(PROVIDER));
    assert_eq!(identities[0]["kind"].as_str(), Some("oidc"));
    assert_eq!(identities[0]["display_name"].as_str(), Some("Corp SSO"));
    assert_eq!(identities[0]["email"].as_str(), Some(MEMBER_EMAIL));
    assert!(identities[0]["id"].is_string());
    assert!(identities[0]["created_at"].as_i64().is_some());

    // Another Account's link never appears in this one's list.
    let (other, other_cookie) = password_account(&fixture, "other@example.com").await;
    let other_list: Value = fixture
        .get("/api/host/identities", DOMAIN, Some(&other_cookie))
        .await
        .json()
        .await
        .expect("the other Account's list");
    assert!(
        other_list["identities"]
            .as_array()
            .expect("one list")
            .is_empty(),
        "{other_list}"
    );
    let _ = (me, other);
    fixture.shutdown().await;
}

#[tokio::test]
async fn linking_a_provider_adds_it_to_the_account_that_started_the_link() {
    let idp = MockIdp::start().await;
    let (fixture, operator) = fixture_with_operator(auth(provider(&idp))).await;
    let _ = operator;
    let (account, cookie) = password_account(&fixture, "linked@example.com").await;
    let started = begin_link(&fixture, &idp, &cookie).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    // The provider redirect is cross-site, so only the Lax binding cookie comes
    // back; the Strict Session cookie is read by the same-origin confirmation.
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let waiting = waiting_token(&response);
    let confirmed = fixture
        .post(
            "/api/host/identities/link/complete",
            DOMAIN,
            Some(&cookie),
            serde_json::json!({"token": waiting}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let answer: Value = confirmed.json().await.expect("the linked provider");
    assert_eq!(answer["provider_id"].as_str(), Some(PROVIDER));
    assert_eq!(answer["verified_email"], json!(false));

    let refreshed = fixture
        ._running
        .hosting
        .cp
        .store()
        .account(account.id)
        .await
        .expect("read account")
        .expect("account exists");
    assert!(
        !refreshed.email_verified,
        "linking a different provider email must not verify the Account email"
    );

    let identities = fixture
        ._running
        .hosting
        .cp
        .store()
        .identities(account.id)
        .await
        .expect("the linked identities");
    assert_eq!(identities.len(), 1);
    assert_eq!(identities[0].provider_id, PROVIDER);
    assert_eq!(identities[0].subject, SUBJECT);
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_second_account_cannot_link_an_identity_that_already_belongs_to_one() {
    let idp = MockIdp::start().await;
    let (fixture, operator) = fixture_with_operator(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    let _ = operator;
    // The first Account takes the identity.
    let signed_in = begin(&fixture, &idp).await;
    idp.issue_identity(&signed_in.nonce, Some(MEMBER_EMAIL), Some(true));
    let _ = assert_signed_in(
        &callback(
            &fixture,
            &signed_in,
            Some(TEST_CODE),
            None,
            Some(&signed_in.binding),
        )
        .await,
    );
    // A second Account asks for the same pair and is told it is taken.
    let (_second, cookie) = password_account(&fixture, "second@example.com").await;
    let started = begin_link(&fixture, &idp, &cookie).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let waiting = waiting_token(&response);
    let confirmed = fixture
        .post(
            "/api/host/identities/link/complete",
            DOMAIN,
            Some(&cookie),
            serde_json::json!({"token": waiting}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::CONFLICT);
    let body: Value = confirmed.json().await.expect("the refusal");
    assert_eq!(body["code"].as_str(), Some("identity_taken"));
    fixture.shutdown().await;
}

#[tokio::test]
async fn a_link_started_by_one_session_cannot_be_confirmed_by_another() {
    let idp = MockIdp::start().await;
    let (fixture, operator) = fixture_with_operator(auth(provider(&idp))).await;
    let _ = operator;
    let (account, cookie) = password_account(&fixture, "resumed@example.com").await;
    let started = begin_link(&fixture, &idp, &cookie).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let waiting = waiting_token(&response);

    // The same Account signs in again and replays the waiting token.
    let later = fixture
        ._running
        .hosting
        .cp
        .issue_host_session(account.id, "browser", "a later Session")
        .await
        .expect("a later Session");
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::HOST,
        axum::http::HeaderValue::from_static(DOMAIN),
    );
    let later_cookie = fixture._running.hosting.cp.session_cookie(&headers, &later);
    let confirmed = fixture
        .post(
            "/api/host/identities/link/complete",
            DOMAIN,
            Some(&later_cookie),
            serde_json::json!({"token": waiting}),
        )
        .await;
    // The waiting token belongs to another Session, so it is not the account's
    // to finish: the same refusal an expired one gets.
    assert_eq!(confirmed.status(), StatusCode::FORBIDDEN);
    let body: Value = confirmed.json().await.expect("the refusal");
    assert_eq!(body["code"].as_str(), Some("external_sign_in_refused"));
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .identities(account.id)
            .await
            .expect("the linked identities")
            .is_empty(),
        "another Session links nothing"
    );
    fixture.shutdown().await;
}

/// The waiting token one link callback hands back to the signed-in browser.
fn waiting_token(response: &reqwest::Response) -> String {
    let location = location(response);
    location
        .strip_prefix("/console/account?oauth_pending=")
        .filter(|token| !token.is_empty())
        .unwrap_or_else(|| panic!("a waiting token: {location}"))
        .to_owned()
}

#[tokio::test]
async fn removing_the_last_way_to_sign_in_is_refused_until_another_one_exists() {
    let idp = MockIdp::start().await;
    let (fixture, operator) = fixture_with_operator(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    let _ = operator;
    // An Account that signed in through the provider has no password.
    let started = begin(&fixture, &idp).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let cookie = assert_signed_in(
        &callback(
            &fixture,
            &started,
            Some(TEST_CODE),
            None,
            Some(&started.binding),
        )
        .await,
    );
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&cookie))
        .await
        .json()
        .await
        .expect("the signed-in Account");
    let account: Id = me["id"].as_str().expect("an id").parse().expect("an id");
    let identities = fixture
        ._running
        .hosting
        .cp
        .store()
        .identities(account)
        .await
        .expect("the linked identities");
    let only = identities[0].id;

    let refused = fixture
        .delete(
            &format!("/api/host/identities/{only}"),
            DOMAIN,
            Some(&cookie),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let body: Value = refused.json().await.expect("the refusal");
    assert_eq!(body["code"].as_str(), Some("last_sign_in_method"));

    // A password is another way in, so the link may go.
    let set = fixture
        .post(
            "/api/host/password/change",
            DOMAIN,
            Some(&cookie),
            serde_json::json!({"current": "", "new": "a long enough password"}),
        )
        .await;
    assert_eq!(set.status(), StatusCode::NO_CONTENT);
    let removed = fixture
        .delete(
            &format!("/api/host/identities/{only}"),
            DOMAIN,
            Some(&cookie),
        )
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    assert!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .identities(account)
            .await
            .expect("the linked identities")
            .is_empty()
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn removing_another_accounts_identity_is_not_found() {
    let idp = MockIdp::start().await;
    let (fixture, operator) = fixture_with_operator(auth(provider(&idp))).await;
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;
    let _ = operator;
    let started = begin(&fixture, &idp).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let owner_cookie = assert_signed_in(
        &callback(
            &fixture,
            &started,
            Some(TEST_CODE),
            None,
            Some(&started.binding),
        )
        .await,
    );
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&owner_cookie))
        .await
        .json()
        .await
        .expect("the signed-in Account");
    let owner: Id = me["id"].as_str().expect("an id").parse().expect("an id");
    let identity = fixture
        ._running
        .hosting
        .cp
        .store()
        .identities(owner)
        .await
        .expect("the linked identities")[0]
        .id;

    let (_other, other_cookie) = password_account(&fixture, "stranger@example.com").await;
    let response = fixture
        .delete(
            &format!("/api/host/identities/{identity}"),
            DOMAIN,
            Some(&other_cookie),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        fixture
            ._running
            .hosting
            .cp
            .store()
            .identities(owner)
            .await
            .expect("the linked identities")
            .len(),
        1
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn multi_space_external_sign_in_defaults_to_console_and_preserves_return_to() {
    let idp = MockIdp::start().await;
    let mut external = provider(&idp);
    external.allow_sign_up = Some(true);
    let fixture = uninitialized_fixture_with_mode(auth(external), true).await;
    let token = std::fs::read_to_string(fixture._directory.path().join("host/operator-token"))
        .expect("the multi-Space operator token")
        .trim()
        .to_owned();
    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), StatusCode::OK);
    // Keep default_space_quota at 0 so a new Account signs in without starter
    // Space onboarding and falls through to the default post-sign-in location.
    let store = fixture._running.hosting.cp.store();
    let mut config = store
        .deployment_config()
        .await
        .expect("the deployment configuration");
    config.registration_mode = Some(neha_host::RegistrationMode::Open);
    config.default_space_quota = Some(0);
    config.updated_at = neha::time::Timestamp::now().as_microseconds();
    store
        .set_deployment_config(&config)
        .await
        .expect("update admission");

    // 1. New Account with no return_to and no onboarding Space lands on /console.
    let first = begin(&fixture, &idp).await;
    idp.issue_identity(&first.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &first,
        Some(TEST_CODE),
        None,
        Some(&first.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/console");
    let _ = signed_in_cookie(&response);

    // 2. Existing Account with no return_to also lands on /console.
    let second = begin(&fixture, &idp).await;
    idp.issue_identity(&second.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &second,
        Some(TEST_CODE),
        None,
        Some(&second.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/console");
    let _ = signed_in_cookie(&response);

    // 3. Explicit safe return_to is preserved verbatim.
    let explicit = begin_with(&fixture, &idp, "?return_to=%2Fdevice%3Fcode%3DABCD-2345").await;
    idp.issue_identity(&explicit.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &explicit,
        Some(TEST_CODE),
        None,
        Some(&explicit.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(location(&response), "/device?code=ABCD-2345");
    let _ = signed_in_cookie(&response);
    fixture.shutdown().await;
}

#[tokio::test]
async fn email_less_external_sign_in_creates_and_reuses_username_account() {
    let idp = MockIdp::start().await;
    let mut external = provider(&idp);
    external.allow_sign_up = Some(true);
    external.require_email = Some(false);
    let fixture = fixture_with(AuthConfig {
        password_login: true,
        require_email: Some(true),
        providers: vec![external],
        ..AuthConfig::default()
    })
    .await;

    let first = begin(&fixture, &idp).await;
    idp.issue_identity(&first.nonce, None, None);
    idp.set_userinfo(json!({
        "sub": SUBJECT,
        "preferred_username": "octocat",
        "name": "Octo Cat",
    }));
    let response = callback(
        &fixture,
        &first,
        Some(TEST_CODE),
        None,
        Some(&first.binding),
    )
    .await;
    let cookie = assert_signed_in(&response);
    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&cookie))
        .await
        .json::<Value>()
        .await
        .expect("me");
    assert_eq!(me["email"], json!(null));
    assert_eq!(me["email_verified"], json!(false));
    assert_eq!(me["username"], json!("octocat"));

    // Subsequent sign-in with the same subject reuses the email-less Account.
    let second = begin(&fixture, &idp).await;
    idp.issue_identity(&second.nonce, None, None);
    let response = callback(
        &fixture,
        &second,
        Some(TEST_CODE),
        None,
        Some(&second.binding),
    )
    .await;
    let second_cookie = assert_signed_in_at_root(&response);
    let me_again = fixture
        .get("/api/host/me", DOMAIN, Some(&second_cookie))
        .await
        .json::<Value>()
        .await
        .expect("me again");
    assert_eq!(me_again["id"], me["id"]);

    // A different subject claiming the same preferred_username gets a unique
    // derived username instead of colliding.
    let third = begin(&fixture, &idp).await;
    idp.issue_identity_for("other-subject", &third.nonce, None, None);
    idp.set_userinfo(json!({
        "sub": "other-subject",
        "preferred_username": "octocat",
    }));
    let response = callback(
        &fixture,
        &third,
        Some(TEST_CODE),
        None,
        Some(&third.binding),
    )
    .await;
    let third_cookie = assert_signed_in(&response);
    let me_third = fixture
        .get("/api/host/me", DOMAIN, Some(&third_cookie))
        .await
        .json::<Value>()
        .await
        .expect("me third");
    assert_ne!(me_third["id"], me["id"]);
    assert!(
        me_third["username"]
            .as_str()
            .is_some_and(|u| u.starts_with("octocat-") && u != "octocat"),
        "expected a suffixed username on collision: {me_third}"
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn hosted_without_email_supports_invitations_and_invited_only_initial_credit() {
    let fixture = uninitialized_fixture_with_mode(
        AuthConfig {
            password_login: true,
            require_email: Some(false),
            initial_credit_invited_only: true,
            providers: Vec::new(),
        },
        true,
    )
    .await;
    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(config["require_email"], json!(false));

    // 1. Operator initializes Hosted multi-Space deployment with username only.
    let token = std::fs::read_to_string(fixture._directory.path().join("host/operator-token"))
        .expect("operator token")
        .trim()
        .to_owned();
    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": token,
                "username": "operator",
                "display_name": "Operator",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), StatusCode::OK);
    let operator_cookie = signed_in_cookie(&setup);

    // Enable open registration with default_space_quota = 1 and $5 initial credit.
    let store = fixture._running.hosting.cp.store();
    let mut dep_cfg = store.deployment_config().await.expect("deployment config");
    dep_cfg.registration_mode = Some(neha_host::RegistrationMode::Open);
    dep_cfg.default_space_quota = Some(1);
    dep_cfg.default_initial_credit_micro_usd = 5_000_000;
    dep_cfg.updated_at = neha::time::Timestamp::now().as_microseconds();
    store
        .set_deployment_config(&dep_cfg)
        .await
        .expect("save deployment config");

    // 2. Open registration with username receives ZERO automatic free credit
    //    (both at sign-up and after creating its first Space) because
    //    `initial_credit_invited_only = true`.
    let open_reg = fixture
        .post(
            "/api/host/register",
            DOMAIN,
            None,
            json!({
                "username": "openuser",
                "display_name": "Open User",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(open_reg.status(), StatusCode::CREATED);
    let open_cookie = signed_in_cookie(&open_reg);
    let open_account: Value = open_reg.json().await.expect("open account");
    let open_id: Id = open_account["id"].as_str().unwrap().parse().unwrap();
    let open_space = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&open_cookie),
            json!({ "name": "Open Home", "address": "open-home" }),
        )
        .await;
    assert_eq!(open_space.status(), StatusCode::OK);
    let open_credit = store.account_credit(open_id).await.unwrap();
    assert_eq!(
        open_credit
            .map(|credit| credit.granted_micro_usd)
            .unwrap_or(0),
        0,
        "open sign-up must receive no free credit when initial_credit_invited_only is true"
    );

    // 3. Account invitation redeemed with username receives the $5 initial
    //    Deployment credit.
    let invite_resp = fixture
        .post(
            "/api/host/invitations",
            DOMAIN,
            Some(&operator_cookie),
            json!({ "quota": 2 }),
        )
        .await;
    assert_eq!(invite_resp.status(), StatusCode::OK);
    let invite_json: Value = invite_resp.json().await.expect("invite");
    let invite_url = invite_json["url"].as_str().unwrap();
    let invite_token = invite_url.rsplit_once('#').unwrap().1;

    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": invite_token,
                "username": "inviteduser",
                "display_name": "Invited User",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    let invited_cookie = signed_in_cookie(&redeemed);
    let invited_account: Value = redeemed.json().await.expect("invited account");
    let invited_id: Id = invited_account["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(invited_account["username"], json!("inviteduser"));
    assert_eq!(invited_account["email"], json!(null));

    let created_space = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&invited_cookie),
            json!({ "name": "Invited Home", "address": "invited-home" }),
        )
        .await;
    assert_eq!(created_space.status(), StatusCode::OK);
    let invited_credit = store
        .account_credit(invited_id)
        .await
        .unwrap()
        .expect("invited account should have a credit record");
    assert_eq!(
        invited_credit.granted_micro_usd, 5_000_000,
        "invited account must receive the initial Deployment credit"
    );

    // 4. An existing uninvited Account that later accepts an Account invitation
    //    receives the initial Deployment credit only when the invitation is
    //    actually consumed (quota strictly above its current quota).
    let unconsumed_invite_resp = fixture
        .post(
            "/api/host/invitations",
            DOMAIN,
            Some(&operator_cookie),
            json!({ "quota": 1 }),
        )
        .await;
    assert_eq!(unconsumed_invite_resp.status(), StatusCode::OK);
    let unconsumed_token = unconsumed_invite_resp
        .json::<Value>()
        .await
        .expect("unconsumed invite")["url"]
        .as_str()
        .unwrap()
        .rsplit_once('#')
        .unwrap()
        .1
        .to_owned();
    let not_consumed = fixture
        .post(
            "/api/host/invitations/accept",
            DOMAIN,
            Some(&open_cookie),
            json!({ "token": unconsumed_token }),
        )
        .await;
    assert_eq!(not_consumed.status(), StatusCode::OK);
    assert_eq!(
        store
            .account_credit(open_id)
            .await
            .unwrap()
            .map(|credit| credit.granted_micro_usd)
            .unwrap_or(0),
        0,
        "an unconsumed invitation must not grant initial Deployment credit"
    );

    let accept_invite_resp = fixture
        .post(
            "/api/host/invitations",
            DOMAIN,
            Some(&operator_cookie),
            json!({ "quota": 2 }),
        )
        .await;
    assert_eq!(accept_invite_resp.status(), StatusCode::OK);
    let accept_invite_json: Value = accept_invite_resp.json().await.expect("accept invite");
    let accept_token = accept_invite_json["url"]
        .as_str()
        .unwrap()
        .rsplit_once('#')
        .unwrap()
        .1;
    let accepted = fixture
        .post(
            "/api/host/invitations/accept",
            DOMAIN,
            Some(&open_cookie),
            json!({ "token": accept_token }),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let open_credit_after_accept = store
        .account_credit(open_id)
        .await
        .unwrap()
        .expect("open account should receive initial credit upon accepting an invitation");
    assert_eq!(
        open_credit_after_accept.granted_micro_usd, 5_000_000,
        "accepting an Account invitation must grant the initial Deployment credit"
    );

    // 5. Operator system snapshot reports both settings accurately.
    let sys = fixture
        .get("/api/host/admin/system", DOMAIN, Some(&operator_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin system");
    assert_eq!(sys["require_email"], json!(false));
    assert_eq!(sys["initial_credit_invited_only"], json!(true));
    fixture.shutdown().await;
}

#[tokio::test]
async fn unlinking_last_external_identity_is_refused_when_require_email_is_false_even_with_mailer()
{
    let idp = MockIdp::start().await;
    let mail = MailServer::start().await;
    let mut external = provider(&idp);
    external.allow_sign_up = Some(true);
    let fixture = uninitialized_fixture_with_mode_and_mailer(
        AuthConfig {
            password_login: false,
            require_email: Some(false),
            providers: vec![external],
            ..AuthConfig::default()
        },
        false,
        Some(Mailer::http(mail.url(), None, "no-reply@neha.test")),
    )
    .await;
    // Set up the first Operator using username-only setup.
    let setup_url = fixture._running.setup_url().expect("setup URL");
    let token = reqwest::Url::parse(setup_url)
        .expect("setup URL")
        .fragment()
        .expect("setup token")
        .to_owned();
    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": token,
                "username": "operator",
                "display_name": "Operator",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), StatusCode::OK);
    set_registration_mode(&fixture, neha_host::RegistrationMode::Open).await;

    // Even with a mailer configured, email OTP is disabled because require_email = false.
    let config: Value = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json()
        .await
        .expect("config");
    assert_eq!(config["email_delivery"], json!(true));
    assert_eq!(config["email_otp_enabled"], json!(false));

    // A passwordless Account signed in via external provider with a verified email
    // must NOT be allowed to unlink its last external identity.
    let started = begin(&fixture, &idp).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let cookie = assert_signed_in(
        &callback(
            &fixture,
            &started,
            Some(TEST_CODE),
            None,
            Some(&started.binding),
        )
        .await,
    );
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&cookie))
        .await
        .json()
        .await
        .expect("me");
    assert_eq!(me["email_verified"], json!(true));
    let account: Id = me["id"].as_str().unwrap().parse().unwrap();
    let only = fixture
        ._running
        .hosting
        .cp
        .store()
        .identities(account)
        .await
        .expect("identities")[0]
        .id;

    let refused = fixture
        .delete(
            &format!("/api/host/identities/{only}"),
            DOMAIN,
            Some(&cookie),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let body: Value = refused.json().await.expect("refusal");
    assert_eq!(body["code"], json!("last_sign_in_method"));
    fixture.shutdown().await;
}

#[tokio::test]
async fn email_less_external_account_receives_initial_credit_even_when_deployment_requires_email_and_mailer()
 {
    let idp = MockIdp::start().await;
    let mail = MailServer::start().await;
    let mut external = provider(&idp);
    external.allow_sign_up = Some(true);
    external.require_email = Some(false);
    let fixture = uninitialized_fixture_with_mode_and_mailer(
        AuthConfig {
            password_login: true,
            require_email: Some(true),
            providers: vec![external],
            ..AuthConfig::default()
        },
        true,
        Some(Mailer::http(mail.url(), None, "no-reply@neha.test")),
    )
    .await;
    let token = std::fs::read_to_string(fixture._directory.path().join("host/operator-token"))
        .expect("operator token")
        .trim()
        .to_owned();
    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "operator@example.com",
                "display_name": "Operator",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), StatusCode::OK);

    let store = fixture._running.hosting.cp.store();
    let mut dep_cfg = store.deployment_config().await.expect("deployment config");
    dep_cfg.registration_mode = Some(neha_host::RegistrationMode::Open);
    dep_cfg.default_space_quota = Some(1);
    dep_cfg.default_initial_credit_micro_usd = 5_000_000;
    dep_cfg.updated_at = neha::time::Timestamp::now().as_microseconds();
    store
        .set_deployment_config(&dep_cfg)
        .await
        .expect("save deployment config");

    // Sign up via an external provider configured with require_email = false.
    let started = begin(&fixture, &idp).await;
    idp.issue_identity(&started.nonce, None, None);
    idp.set_userinfo(json!({
        "sub": SUBJECT,
        "preferred_username": "octocat",
        "name": "Octo Cat",
    }));
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let cookie = signed_in_cookie(&response);
    let me: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&cookie))
        .await
        .json()
        .await
        .expect("me");
    assert_eq!(me["email"], json!(null));
    let account_id: Id = me["id"].as_str().unwrap().parse().unwrap();

    let credit = store
        .account_credit(account_id)
        .await
        .unwrap()
        .expect("email-less external account must receive initial credit");
    assert_eq!(credit.granted_micro_usd, 5_000_000);
    fixture.shutdown().await;
}

async fn setup_multi_space_operator(fixture: &Fixture) -> String {
    let token = std::fs::read_to_string(fixture._directory.path().join("host/operator-token"))
        .expect("operator token")
        .trim()
        .to_owned();
    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "operator@example.com",
                "display_name": "Operator",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), StatusCode::OK);
    signed_in_cookie(&setup)
}

#[tokio::test]
async fn linking_a_verified_matching_email_verifies_the_account_and_unlocks_invitations() {
    let idp = MockIdp::start().await;
    let fixture = uninitialized_fixture_with_mode(auth(provider(&idp)), true).await;
    let operator_cookie = setup_multi_space_operator(&fixture).await;

    let store = fixture._running.hosting.cp.store();
    let operator: Value = fixture
        .get("/api/host/me", DOMAIN, Some(&operator_cookie))
        .await
        .json()
        .await
        .expect("the Operator");
    let operator_id: Id = operator["id"].as_str().unwrap().parse().unwrap();
    let space = fixture.create_space(&operator_cookie, "Team").await;
    let space_id: Id = space["id"].as_str().unwrap().parse().unwrap();

    // A password-created Account in a no-SMTP deployment starts unverified and
    // cannot read direct Space invitations addressed to its email.
    let (account, cookie) = password_account(&fixture, MEMBER_EMAIL).await;
    assert!(!account.email_verified);
    let seeded = store
        .create_direct_space_invitation(
            operator_id,
            space_id,
            Duration::from_secs(3600),
            None,
            MEMBER_EMAIL,
            None,
        )
        .await
        .expect("direct space invitation");

    let blocked = fixture
        .get(
            "/api/host/space-invitations/received",
            DOMAIN,
            Some(&cookie),
        )
        .await;
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        blocked.json::<Value>().await.expect("error body")["code"],
        json!("email_unverified")
    );

    // Linking a provider that explicitly proves the same email (matching
    // case-insensitively) verifies the Account atomically and unlocks received
    // invitations.
    let started = begin_link(&fixture, &idp, &cookie).await;
    idp.issue_identity(&started.nonce, Some("Member@Example.COM"), Some(true));
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let waiting = waiting_token(&response);
    let confirmed = fixture
        .post(
            "/api/host/identities/link/complete",
            DOMAIN,
            Some(&cookie),
            json!({"token": waiting}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let answer: Value = confirmed.json().await.expect("linked response");
    assert_eq!(answer["provider_id"].as_str(), Some(PROVIDER));
    assert_eq!(answer["verified_email"], json!(true));

    let refreshed = me(&fixture, &cookie).await;
    assert_eq!(refreshed["email_verified"], json!(true));

    let received = fixture
        .get(
            "/api/host/space-invitations/received",
            DOMAIN,
            Some(&cookie),
        )
        .await;
    assert_eq!(received.status(), StatusCode::OK);
    let list: Value = received.json().await.expect("received invitations");
    let invitations = list["invitations"].as_array().expect("invitation list");
    assert_eq!(invitations.len(), 1);
    assert_eq!(
        invitations[0]["id"].as_str(),
        Some(seeded.id.to_string().as_str())
    );

    let accepted = fixture
        .post(
            &format!("/api/host/space-invitations/received/{}/accept", seeded.id),
            DOMAIN,
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);

    // Linking a second matching identity on an already-verified Account
    // succeeds without claiming this link verified the email again.
    let second_started = begin_link(&fixture, &idp, &cookie).await;
    idp.issue_identity_for(
        "second-subject",
        &second_started.nonce,
        Some(MEMBER_EMAIL),
        Some(true),
    );
    let second_cb = callback(
        &fixture,
        &second_started,
        Some(TEST_CODE),
        None,
        Some(&second_started.binding),
    )
    .await;
    assert_eq!(second_cb.status(), StatusCode::FOUND);
    let second_waiting = waiting_token(&second_cb);
    let second_confirmed = fixture
        .post(
            "/api/host/identities/link/complete",
            DOMAIN,
            Some(&cookie),
            json!({"token": second_waiting}),
        )
        .await;
    assert_eq!(second_confirmed.status(), StatusCode::OK);
    let second_answer: Value = second_confirmed.json().await.expect("second answer");
    assert_eq!(second_answer["provider_id"].as_str(), Some(PROVIDER));
    assert_eq!(second_answer["verified_email"], json!(false));
    fixture.shutdown().await;
}

#[tokio::test]
async fn linking_a_trust_unverified_email_provider_never_verifies_the_account() {
    let idp = MockIdp::start().await;
    let mut trust_provider = provider(&idp);
    trust_provider.trust_unverified_email = true;
    let (fixture, _operator) = fixture_with_operator(auth(trust_provider)).await;

    let (account, cookie) = password_account(&fixture, MEMBER_EMAIL).await;
    assert!(!account.email_verified);

    let started = begin_link(&fixture, &idp, &cookie).await;
    // Provider returns the same email without asserting email_verified = true.
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), None);
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let waiting = waiting_token(&response);
    let confirmed = fixture
        .post(
            "/api/host/identities/link/complete",
            DOMAIN,
            Some(&cookie),
            json!({"token": waiting}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let answer: Value = confirmed.json().await.expect("linked answer");
    assert_eq!(answer["provider_id"].as_str(), Some(PROVIDER));
    assert_eq!(answer["verified_email"], json!(false));

    let refreshed = me(&fixture, &cookie).await;
    assert_eq!(refreshed["email_verified"], json!(false));
    fixture.shutdown().await;
}

#[tokio::test]
async fn changing_email_before_completing_a_link_does_not_verify_the_new_email() {
    let idp = MockIdp::start().await;
    let fixture = uninitialized_fixture_with_mode(auth(provider(&idp)), true).await;
    let operator_cookie = setup_multi_space_operator(&fixture).await;

    let (_account, cookie) = fixture
        .redeem_account(&operator_cookie, MEMBER_EMAIL, 1)
        .await;
    let started = begin_link(&fixture, &idp, &cookie).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let waiting = waiting_token(&response);

    // Concurrently change the Account's unverified address before completion.
    let changed = fixture
        .post(
            "/api/host/email/change/request",
            DOMAIN,
            Some(&cookie),
            json!({
                "email": "changed@example.com",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::OK);

    let confirmed = fixture
        .post(
            "/api/host/identities/link/complete",
            DOMAIN,
            Some(&cookie),
            json!({"token": waiting}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let answer: Value = confirmed.json().await.expect("linked answer");
    assert_eq!(answer["verified_email"], json!(false));

    let refreshed = me(&fixture, &cookie).await;
    assert_eq!(refreshed["email"], json!("changed@example.com"));
    assert_eq!(refreshed["email_verified"], json!(false));
    fixture.shutdown().await;
}

#[tokio::test]
async fn linking_a_verified_matching_email_grants_initial_credit_when_smtp_verification_gates_it() {
    let idp = MockIdp::start().await;
    let mail = MailServer::start().await;
    let fixture = uninitialized_fixture_with_mode_and_mailer(
        auth(provider(&idp)),
        true,
        Some(Mailer::http(mail.url(), None, "no-reply@neha.test")),
    )
    .await;
    let operator_cookie = setup_multi_space_operator(&fixture).await;

    let store = fixture._running.hosting.cp.store();
    let mut dep_cfg = store.deployment_config().await.expect("deployment config");
    dep_cfg.default_initial_credit_micro_usd = 3_000_000;
    dep_cfg.updated_at = neha::time::Timestamp::now().as_microseconds();
    store
        .set_deployment_config(&dep_cfg)
        .await
        .expect("save deployment config");

    // Seed an unverified password Account (mirrors an Operator/invited Account
    // that has not yet verified its email via code).
    let (account, cookie) = password_account(&fixture, MEMBER_EMAIL).await;
    assert!(!account.email_verified);
    assert!(store.account_credit(account.id).await.unwrap().is_none());

    let started = begin_link(&fixture, &idp, &cookie).await;
    idp.issue_identity(&started.nonce, Some(MEMBER_EMAIL), Some(true));
    let response = callback(
        &fixture,
        &started,
        Some(TEST_CODE),
        None,
        Some(&started.binding),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FOUND);
    let waiting = waiting_token(&response);
    let confirmed = fixture
        .post(
            "/api/host/identities/link/complete",
            DOMAIN,
            Some(&cookie),
            json!({"token": waiting}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let answer: Value = confirmed.json().await.expect("linked answer");
    assert_eq!(answer["verified_email"], json!(true));

    let credit = store
        .account_credit(account.id)
        .await
        .unwrap()
        .expect("linking a matching verified email must grant initial credit");
    assert_eq!(credit.granted_micro_usd, 3_000_000);
    let _ = operator_cookie;
    fixture.shutdown().await;
}
