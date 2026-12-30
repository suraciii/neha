use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use serde_json::{Value, json};
use sha2::Digest as _;
use std::sync::Arc;
use tokio::task::JoinHandle;
use webauthn_authenticator_rs::AuthenticatorBackend;
use webauthn_authenticator_rs::prelude::{
    CreationChallengeResponse, RequestChallengeResponse, Url,
};
use webauthn_authenticator_rs::softpasskey::SoftPasskey;

use super::*;

struct LocalFixture {
    client: reqwest::Client,
    task: JoinHandle<()>,
    hosting: Arc<Hosting>,
    base: String,
    origin: String,
    _directory: TestTempDir,
}

impl LocalFixture {
    async fn start() -> Self {
        Self::start_with_host_schema_version(neha_host::HOST_SCHEMA_VERSION).await
    }

    async fn start_with_host_schema_version(host_schema_version: i64) -> Self {
        let directory = TestTempDir::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let address = listener.local_addr().expect("an address");
        let base = format!("http://{address}");
        let origin = format!("http://localhost:{}", address.port());
        let store = HostStore::open(directory.path())
            .await
            .expect("the host store");
        let setup_token = "b".repeat(43);
        store
            .create_operator_token(
                &neha_host::store::hash_token(&setup_token),
                neha::time::Timestamp::now().as_microseconds() + 60_000_000,
            )
            .await
            .expect("the setup token");
        let mut hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: origin.clone(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
        crate::runtime::with_control_plane_mut(&mut hosting, |cp| {
            cp.host_schema_version = host_schema_version;
        });
        let router = hosting.router();
        let task = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await;
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("a client");
        Self {
            _directory: directory,
            hosting,
            base,
            origin,
            client,
            task,
        }
    }

    async fn get(&self, path: &str, cookie: Option<&str>) -> reqwest::Response {
        let mut request = self
            .client
            .get(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, "localhost");
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn post(&self, path: &str, cookie: Option<&str>, body: Value) -> reqwest::Response {
        let mut request = self
            .client
            .post(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, "localhost")
            .header(reqwest::header::ORIGIN, &self.origin)
            .json(&body);
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn patch(&self, path: &str, cookie: Option<&str>, body: Value) -> reqwest::Response {
        let mut request = self
            .client
            .patch(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, "localhost")
            .header(reqwest::header::ORIGIN, &self.origin)
            .json(&body);
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn set_up(&self) -> (String, Value) {
        let setup = self
            .post(
                "/api/host/setup",
                None,
                json!({
                    "token": "b".repeat(43),
                    "username": "Alice",
                    "password": "correct horse battery",
                }),
            )
            .await;
        assert_eq!(setup.status(), StatusCode::OK);
        let cookie = session_cookie(&setup, "neha_host");
        let account = setup.json::<Value>().await.expect("the Local Account");
        (cookie, account)
    }

    async fn account_cookie(&self, username: &str, operator: bool) -> (String, Value) {
        let password = "correct horse battery";
        let hash = neha_host::password::PasswordHashParams::FAST_FOR_TEST
            .hash_password(password)
            .expect("the password hash");
        let _account = self
            .hosting
            .cp
            .store()
            .create_local_account(username, username, &hash, operator, 1)
            .await
            .expect("the Account");
        let response = self
            .post(
                "/api/host/login",
                None,
                json!({"identifier": username, "password": password}),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = session_cookie(&response, "neha_host");
        let account: Value = response.json().await.expect("the Account");
        (cookie, account)
    }
}

/// Computes a test Authenticator code without depending on wall-clock sleeps.
fn totp_code(secret: &str, steps: u64) -> String {
    let seed = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .expect("a base32 seed");
    neha_host::authenticator::code(
        &seed,
        neha_host::authenticator::unix_now() + steps * neha_host::authenticator::PERIOD_SECS,
    )
}

/// Enables an Authenticator through the real Control Plane routes.
async fn enable_authenticator(fixture: &LocalFixture, cookie: &str) -> String {
    let started = fixture
        .post("/api/host/authenticator/start", Some(cookie), json!({}))
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("Authenticator setup");
    assert_eq!(started["algorithm"], json!("SHA1"));
    assert_eq!(started["digits"], json!(6));
    assert_eq!(started["period"], json!(30));
    let secret = started["secret"]
        .as_str()
        .expect("the one-time seed")
        .to_owned();
    let confirmed = fixture
        .post(
            "/api/host/authenticator/confirm",
            Some(cookie),
            json!({"code": totp_code(&secret, 0)}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::NO_CONTENT);
    secret
}

impl Drop for LocalFixture {
    fn drop(&mut self) {
        self.task.abort();
        self.hosting.clear_host_router();
    }
}

fn local_invitation_token(created: &Value) -> String {
    reqwest::Url::parse(created["url"].as_str().expect("an invitation URL"))
        .expect("an invitation URL")
        .fragment()
        .expect("a token fragment")
        .to_owned()
}

#[tokio::test]
async fn local_setup_identifier_login_and_single_origin_config_use_usernames() {
    let fixture = LocalFixture::start().await;
    let config = fixture
        .get("/api/host/config", None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(
        config,
        json!({
            "initialized": false,
            "ux_mode": "single",
            "address_mode": "single_origin",
            "allow_custom_space_domains": false,
            "deployment_mode": "local",
            "connect_enabled": false,
            "direct_access": false,
            "require_email": false,
            "email_delivery": false,
            "passkey_enabled": true,
            "password_login": true,
            "external_providers": [],
            // The fixture resolves the default a development build does: the
            // official releases page, with no version-specific link.
            "client_downloads": {
                "source": "official",
                "releases_url": neha::client_downloads::RELEASES_PAGE_URL,
            },
            "default_space_id": null,
            "root_origin": fixture.origin,
            "domain": "localhost",
            "registration_mode": "invite_only",
            "default_space_quota": 0,
            "email_otp_enabled": false,
            "direct_invitations": false,
            "initial_credit_enabled": false,
            "account": null,
        })
    );
    assert!(config.get("email_verification").is_none());
    assert!(config.get("origin").is_none());
    assert!(config.get("mode").is_none());
    let (root_cookie, account) = fixture.set_up().await;
    assert_eq!(account["email"], Value::Null);
    assert_eq!(account["username"], json!("alice"));
    assert_eq!(account["display_name"], json!("Alice"));
    let account_id: Id = account["id"].as_str().unwrap().parse().unwrap();
    let space_id = fixture
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("the default Space")
        .expect("setup creates the default Space");
    assert_eq!(
        account_id,
        fixture
            .hosting
            .cp
            .store()
            .space(space_id)
            .await
            .unwrap()
            .unwrap()
            .owner_account_id
    );
    let config = fixture
        .get("/api/host/config", Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(config["initialized"], json!(true));
    assert_eq!(config["default_space_id"], json!(space_id.to_string()));
    assert_eq!(config["account"]["username"], json!("alice"));
    assert_eq!(config["account"]["email"], Value::Null);

    let login = fixture
        .post(
            "/api/host/login",
            None,
            json!({
                "identifier": "ALICE",
                "password": "correct horse battery",
                "client": {"kind": " cli ", "name": " Workstation "},
            }),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let cli_cookie = session_cookie(&login, "neha_host");
    let sessions = fixture
        .get("/api/host/sessions", Some(&cli_cookie))
        .await
        .json::<Value>()
        .await
        .expect("sessions");
    let sessions = sessions.as_array().expect("a Session list");
    assert_eq!(sessions.len(), 2);
    let cli = sessions
        .iter()
        .find(|session| session["kind"] == json!("cli"))
        .expect("the CLI Session");
    assert_eq!(cli["name"], json!("Workstation"));
    assert_eq!(cli["current"], json!(true));
    assert!(cli.get("address").is_none());

    let bad_client = fixture
        .post(
            "/api/host/login",
            None,
            json!({
                "identifier": "alice",
                "password": "correct horse battery",
                "client": {"kind": "x".repeat(65), "name": ""},
            }),
        )
        .await;
    assert_eq!(bad_client.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_client.json::<Value>().await.unwrap()["code"],
        json!("invalid_argument")
    );
    let legacy = fixture
        .post(
            "/api/host/login",
            None,
            json!({
                "email": "Alice",
                "password": "correct horse battery",
                "client": {},
            }),
        )
        .await;
    assert_eq!(legacy.status(), StatusCode::OK);
}

#[tokio::test]
async fn hosted_config_and_identifier_login_keep_email_accounts() {
    let fixture = Fixture::start().await;
    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(
        config,
        json!({
            "initialized": false,
            "ux_mode": "multi",
            "address_mode": "subdomain",
            "allow_custom_space_domains": false,
            "deployment_mode": "standalone",
            "connect_enabled": false,
            "direct_access": false,
            "require_email": true,
            "email_delivery": false,
            "passkey_enabled": true,
            "password_login": true,
            "external_providers": [],
            // The fixture resolves the default a development build does: the
            // official releases page, with no version-specific link.
            "client_downloads": {
                "source": "official",
                "releases_url": neha::client_downloads::RELEASES_PAGE_URL,
            },
            "default_space_id": null,
            "root_origin": ORIGIN,
            "domain": DOMAIN,
            "registration_mode": "invite_only",
            "default_space_quota": 1,
            "email_otp_enabled": false,
            "direct_invitations": false,
            "initial_credit_enabled": false,
            "console": {
                "default_section": "spaces",
                "spaces": {"visible": true, "can_create": true},
                "invitations": {
                    "received": false,
                    "can_join_by_link": true,
                    "pending_count": 0,
                },
                "billing": {"visible": false},
                "account": {
                    "credentials": true,
                    "email": true,
                    "external_identities": false,
                    "sessions": true,
                    "devices": true,
                },
            },
            "account": null,
        })
    );
    assert!(config.get("email_verification").is_none());
    assert!(config.get("origin").is_none());
    assert!(config.get("mode").is_none());
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Team").await;
    let space_host = format!("{}.{DOMAIN}", space["address"].as_str().expect("address"));
    let bootstrap = fixture.get("/api/space/bootstrap", &space_host, None).await;
    assert_eq!(bootstrap.status(), StatusCode::OK);
    assert_eq!(
        bootstrap
            .headers()
            .get(reqwest::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        bootstrap.json::<Value>().await.expect("bootstrap"),
        json!({
            "ux_mode": "multi",
            "address_mode": "subdomain",
            "deployment_mode": "standalone",
            "root_origin": ORIGIN,
            "direct_invitations": false,
            "allow_private_endpoints": false,
            "public_pages_enabled": false,
            "document_preview": neha_computer::document_preview_available(),
            // A test deployment resolves the same default a development build
            // does: the official releases page, with no version-specific link.
            "client_downloads": {
                "source": "official",
                "releases_url": neha::client_downloads::RELEASES_PAGE_URL,
            },
            "webhook_reachability": "public",
            "webhook_base_origin": format!("https://{space_host}"),
        })
    );
    let login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"identifier": "OWNER@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let account = login.json::<Value>().await.expect("the Account");
    assert_eq!(account["email"], json!("owner@example.com"));
    assert_eq!(account["username"], Value::Null);
    let config = fixture
        .get("/api/host/config", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(config["account"]["email"], json!("owner@example.com"));
    assert_eq!(config["account"]["username"], Value::Null);
}

#[tokio::test]
async fn hosted_login_honors_a_host_ten_email_rate_entry() {
    let fixture = Fixture::start().await;
    fixture.set_up().await;
    let now = neha_net::auth_state::unix_micros_now();
    for _ in 0..5 {
        let permit = fixture
            ._running
            .hosting
            .cp
            .auth_state
            .reserve_rate("hosting-login", "owner@example.com", 900, 5, 10_000, now)
            .await
            .unwrap();
        assert!(permit.allowed);
    }
    let refused = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"identifier": "owner@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn malformed_authorization_never_falls_back_to_the_cookie() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    for authorization in ["Bearer", "Basic abc", "Bearer !!!"] {
        let refused = fixture
            .client
            .get(format!("{}/api/host/me", fixture.base))
            .header(reqwest::header::HOST, "localhost")
            .header(reqwest::header::COOKIE, &cookie)
            .header(reqwest::header::AUTHORIZATION, authorization)
            .send()
            .await
            .expect("the authenticated response");
        assert_eq!(
            refused.status(),
            StatusCode::UNAUTHORIZED,
            "{authorization}"
        );
    }
}

#[tokio::test]
async fn credential_mutations_reject_a_sibling_origin_before_writing() {
    let fixture = LocalFixture::start().await;
    let (cookie, account) = fixture.set_up().await;
    let account_id: Id = account["id"]
        .as_str()
        .expect("the Account id")
        .parse()
        .unwrap();
    for path in [
        "/api/host/authenticator/start",
        "/api/host/passkeys/register/start",
    ] {
        let refused = fixture
            .client
            .post(format!("{}{path}", fixture.base))
            .header(reqwest::header::HOST, "localhost")
            .header(reqwest::header::ORIGIN, "http://sibling.localhost")
            .header(reqwest::header::COOKIE, &cookie)
            .json(&json!({}))
            .send()
            .await
            .expect("the cross-origin response");
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert!(
        fixture
            .hosting
            .cp
            .store()
            .authenticator(account_id)
            .await
            .expect("the Authenticator row")
            .is_none()
    );
    assert!(
        fixture
            .hosting
            .cp
            .store()
            .passkeys(account_id)
            .await
            .expect("passkeys")
            .is_empty()
    );
}

#[tokio::test]
async fn authenticator_enrollment_waits_for_the_physical_host_schema_contract() {
    let fixture = LocalFixture::start_with_host_schema_version(11).await;
    let (cookie, account) = fixture.set_up().await;
    let account_id: Id = account["id"]
        .as_str()
        .expect("the Account id")
        .parse()
        .unwrap();
    let started = fixture
        .post("/api/host/authenticator/start", Some(&cookie), json!({}))
        .await;
    assert_eq!(started.status(), StatusCode::CONFLICT);
    assert_eq!(
        started.json::<Value>().await.expect("the refusal")["code"],
        json!("schema_upgrade_required")
    );
    let confirmed = fixture
        .post(
            "/api/host/authenticator/confirm",
            Some(&cookie),
            json!({"code": "123456"}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::CONFLICT);
    assert!(
        fixture
            .hosting
            .cp
            .store()
            .authenticator(account_id)
            .await
            .expect("the Authenticator row")
            .is_none()
    );
}

#[tokio::test]
async fn authenticator_start_replays_one_waiting_seed_until_confirmation() {
    let fixture = LocalFixture::start().await;
    let (cookie, account) = fixture.set_up().await;
    let account_id: Id = account["id"]
        .as_str()
        .expect("the Account id")
        .parse()
        .unwrap();
    let first = fixture
        .post("/api/host/authenticator/start", Some(&cookie), json!({}))
        .await;
    assert_eq!(first.status(), StatusCode::OK);
    let first: Value = first.json().await.expect("the first seed");
    let stored = fixture
        .hosting
        .cp
        .store()
        .authenticator(account_id)
        .await
        .expect("the stored seed")
        .expect("one waiting seed row");
    assert!(!stored.confirmed);

    let second = fixture
        .post("/api/host/authenticator/start", Some(&cookie), json!({}))
        .await;
    assert_eq!(second.status(), StatusCode::OK);
    let second: Value = second.json().await.expect("the replayed seed");
    assert_eq!(second["secret"], first["secret"]);
    assert_eq!(second["uri"], first["uri"]);
    let replayed = fixture
        .hosting
        .cp
        .store()
        .authenticator(account_id)
        .await
        .expect("the replayed row")
        .expect("the same single row");
    assert_eq!(replayed.sealed_seed, stored.sealed_seed);
    assert!(!replayed.confirmed);

    let secret = first["secret"].as_str().expect("the seed");
    let confirmed = fixture
        .post(
            "/api/host/authenticator/confirm",
            Some(&cookie),
            json!({"code": totp_code(secret, 0)}),
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::NO_CONTENT);
    let refused = fixture
        .post("/api/host/authenticator/start", Some(&cookie), json!({}))
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn authenticator_enrollment_second_step_and_single_use_follow_the_control_plane() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    let before: Value = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json()
        .await
        .expect("me");
    assert_eq!(before["has_authenticator"], json!(false));
    let secret = enable_authenticator(&fixture, &cookie).await;
    let enabled: Value = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json()
        .await
        .expect("me");
    assert_eq!(enabled["has_authenticator"], json!(true));
    assert!(enabled.get("secret").is_none());

    let password = fixture
        .post(
            "/api/host/login",
            None,
            json!({"identifier": "alice", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(password.status(), StatusCode::OK);
    assert!(password.headers().get("set-cookie").is_none());
    let password: Value = password.json().await.expect("the second-step challenge");
    assert_eq!(password["authenticator_required"], json!(true));
    assert_eq!(password["totp_required"], json!(true));
    let challenge = password["challenge"]
        .as_str()
        .expect("the challenge")
        .to_owned();
    let code = totp_code(&secret, 1);
    let signed_in = fixture
        .post(
            "/api/host/login/authenticator",
            None,
            json!({"challenge": challenge, "code": code}),
        )
        .await;
    assert_eq!(signed_in.status(), StatusCode::OK);
    let second_cookie = session_cookie(&signed_in, "neha_host");
    let retried = fixture
        .post(
            "/api/host/login/authenticator",
            None,
            json!({"challenge": challenge, "code": totp_code(&secret, 1)}),
        )
        .await;
    assert_eq!(retried.status(), StatusCode::UNAUTHORIZED);

    let sessions = fixture
        .get("/api/host/sessions", Some(&second_cookie))
        .await
        .json::<Value>()
        .await
        .expect("sessions");
    assert_eq!(sessions.as_array().expect(" Sessions").len(), 2);
}

#[tokio::test]
async fn legacy_login_totp_route_completes_authenticator_challenge() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    let secret = enable_authenticator(&fixture, &cookie).await;

    let password = fixture
        .post(
            "/api/host/login",
            None,
            json!({"identifier": "alice", "password": "correct horse battery"}),
        )
        .await
        .json::<Value>()
        .await
        .expect("challenge");
    assert_eq!(password["authenticator_required"], json!(true));
    assert_eq!(password["totp_required"], json!(true));
    let challenge = password["challenge"].as_str().expect("challenge id");

    let signed_in = fixture
        .post(
            "/api/host/login/totp",
            None,
            json!({"challenge": challenge, "code": totp_code(&secret, 1)}),
        )
        .await;
    assert_eq!(signed_in.status(), StatusCode::OK);
    let _cookie = session_cookie(&signed_in, "neha_host");
}

#[tokio::test]
async fn issuing_an_authenticator_challenge_preserves_failed_totp_attempts() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    enable_authenticator(&fixture, &cookie).await;
    let challenge = fixture
        .post(
            "/api/host/login",
            None,
            json!({"identifier": "alice", "password": "correct horse battery"}),
        )
        .await;
    let challenge: Value = challenge.json().await.expect("the first challenge");
    let first = challenge["challenge"]
        .as_str()
        .expect("the first challenge");
    for _ in 0..3 {
        let refused = fixture
            .post(
                "/api/host/login/authenticator",
                None,
                json!({"challenge": first, "code": "not-a-code"}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let challenge = fixture
        .post(
            "/api/host/login",
            None,
            json!({"identifier": "alice", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(challenge.status(), StatusCode::OK);
    let challenge: Value = challenge.json().await.expect("the second challenge");
    let second = challenge["challenge"]
        .as_str()
        .expect("the second challenge");
    for _ in 0..2 {
        let refused = fixture
            .post(
                "/api/host/login/authenticator",
                None,
                json!({"challenge": second, "code": "not-a-code"}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let limited = fixture
        .post(
            "/api/host/login/authenticator",
            None,
            json!({"challenge": second, "code": "not-a-code"}),
        )
        .await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn authenticator_removal_requires_a_fresh_current_code() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    let secret = enable_authenticator(&fixture, &cookie).await;
    let wrong = fixture
        .post(
            "/api/host/authenticator/remove",
            Some(&cookie),
            json!({"code": "not-a-code"}),
        )
        .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let removed = fixture
        .post(
            "/api/host/authenticator/remove",
            Some(&cookie),
            json!({"code": totp_code(&secret, 1)}),
        )
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    let me: Value = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json()
        .await
        .expect("me");
    assert_eq!(me["has_authenticator"], json!(false));
}

#[tokio::test]
async fn five_wrong_authenticator_removals_lock_attempts_and_keep_the_seed() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    enable_authenticator(&fixture, &cookie).await;
    for _ in 0..5 {
        let refused = fixture
            .post(
                "/api/host/authenticator/remove",
                Some(&cookie),
                json!({"code": "not-a-code"}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let locked = fixture
        .post(
            "/api/host/authenticator/remove",
            Some(&cookie),
            json!({"code": "not-a-code"}),
        )
        .await;
    assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);
    let me: Value = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json()
        .await
        .expect("me");
    assert_eq!(me["has_authenticator"], json!(true));
}

#[tokio::test]
async fn five_wrong_authenticator_confirmations_lock_the_account() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    let started = fixture
        .post("/api/host/authenticator/start", Some(&cookie), json!({}))
        .await;
    let started: Value = started.json().await.expect("Authenticator setup");
    assert!(started["secret"].is_string());
    for _ in 0..5 {
        let refused = fixture
            .post(
                "/api/host/authenticator/confirm",
                Some(&cookie),
                json!({"code": "not-a-code"}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let locked = fixture
        .post(
            "/api/host/authenticator/confirm",
            Some(&cookie),
            json!({"code": "not-a-code"}),
        )
        .await;
    assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn only_an_operator_can_reset_another_accounts_authenticator() {
    let fixture = LocalFixture::start().await;
    let (operator_cookie, operator) = fixture.set_up().await;
    let (member_cookie, member) = fixture.account_cookie("member", false).await;
    enable_authenticator(&fixture, &member_cookie).await;
    let member_id = member["id"].as_str().expect("the member id").to_owned();
    let operator_id = operator["id"].as_str().expect("the operator id").to_owned();

    let forbidden = fixture
        .post(
            &format!("/api/host/admin/accounts/{operator_id}/reset-authenticator"),
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let own = fixture
        .post(
            &format!("/api/host/admin/accounts/{operator_id}/reset-authenticator"),
            Some(&operator_cookie),
            json!({}),
        )
        .await;
    assert_eq!(own.status(), StatusCode::BAD_REQUEST);
    let unknown = fixture
        .post(
            &format!("/api/host/admin/accounts/{}/reset-authenticator", Id::new()),
            Some(&operator_cookie),
            json!({}),
        )
        .await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let listed_before: Value = fixture
        .get("/api/host/admin/accounts", Some(&operator_cookie))
        .await
        .json()
        .await
        .expect("admin accounts before reset");
    let before_accounts = listed_before["accounts"]
        .as_array()
        .expect("accounts array");
    let before_member = before_accounts
        .iter()
        .find(|entry| entry["id"] == member_id)
        .expect("member in admin accounts");
    let before_operator = before_accounts
        .iter()
        .find(|entry| entry["id"] == operator_id)
        .expect("operator in admin accounts");
    assert_eq!(before_member["has_authenticator"], json!(true));
    assert_eq!(before_operator["has_authenticator"], json!(false));

    let patched_before: Value = fixture
        .patch(
            &format!("/api/host/admin/accounts/{member_id}"),
            Some(&operator_cookie),
            json!({ "disabled": false }),
        )
        .await
        .json()
        .await
        .expect("patched account before reset");
    assert_eq!(patched_before["has_authenticator"], json!(true));

    let reset = fixture
        .post(
            &format!("/api/host/admin/accounts/{member_id}/reset-authenticator"),
            Some(&operator_cookie),
            json!({}),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::NO_CONTENT);
    let listed_after: Value = fixture
        .get("/api/host/admin/accounts", Some(&operator_cookie))
        .await
        .json()
        .await
        .expect("admin accounts after reset");
    let after_member = listed_after["accounts"]
        .as_array()
        .expect("accounts array")
        .iter()
        .find(|entry| entry["id"] == member_id)
        .expect("member in admin accounts");
    assert_eq!(after_member["has_authenticator"], json!(false));
    let me: Value = fixture
        .get("/api/host/me", Some(&member_cookie))
        .await
        .json()
        .await
        .expect("me");
    assert_eq!(me["has_authenticator"], json!(false));
    let patched_after: Value = fixture
        .patch(
            &format!("/api/host/admin/accounts/{member_id}"),
            Some(&operator_cookie),
            json!({ "disabled": true }),
        )
        .await
        .json()
        .await
        .expect("patched account after reset");
    assert_eq!(patched_after["has_authenticator"], json!(false));
}

#[tokio::test]
async fn passkey_start_does_not_clear_accumulated_password_failures() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    let mut authenticator = SoftPasskey::new(true);
    let started = fixture
        .post(
            "/api/host/passkeys/register/start",
            Some(&cookie),
            json!({}),
        )
        .await;
    let started: Value = started.json().await.expect("registration options");
    let options: CreationChallengeResponse =
        serde_json::from_value(started["options"].clone()).expect("WebAuthn options");
    let credential = authenticator
        .perform_register(
            Url::parse(&fixture.origin).expect("the origin"),
            options.public_key,
            60_000,
        )
        .expect("the software authenticator registers");
    let finished = fixture
        .post(
            "/api/host/passkeys/register/finish",
            Some(&cookie),
            json!({"challenge": started["challenge"], "credential": credential}),
        )
        .await;
    assert_eq!(finished.status(), StatusCode::OK);
    for _ in 0..4 {
        let refused = fixture
            .post(
                "/api/host/login",
                None,
                json!({"identifier": "alice", "password": "wrong password"}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let started = fixture
        .post(
            "/api/host/passkeys/login/start",
            None,
            json!({"identifier": "alice"}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let fifth = fixture
        .post(
            "/api/host/login",
            None,
            json!({"identifier": "alice", "password": "wrong password"}),
        )
        .await;
    assert_eq!(fifth.status(), StatusCode::UNAUTHORIZED);
    let sixth = fixture
        .post(
            "/api/host/login",
            None,
            json!({"identifier": "alice", "password": "wrong password"}),
        )
        .await;
    assert_eq!(sixth.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_host_passkey_signs_in_without_the_authenticator_second_step() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    enable_authenticator(&fixture, &cookie).await;
    let mut authenticator = SoftPasskey::new(true);
    let started = fixture
        .post(
            "/api/host/passkeys/register/start",
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("registration options");
    let options: CreationChallengeResponse =
        serde_json::from_value(started["options"].clone()).expect("WebAuthn options");
    let credential = authenticator
        .perform_register(
            Url::parse(&fixture.origin).expect("the origin"),
            options.public_key,
            60_000,
        )
        .expect("the software authenticator registers");
    let finished = fixture
        .post(
            "/api/host/passkeys/register/finish",
            Some(&cookie),
            json!({"challenge": started["challenge"], "credential": credential, "name": " Phone "}),
        )
        .await;
    assert_eq!(finished.status(), StatusCode::OK);
    let stored: Value = finished.json().await.expect("the stored passkey");
    assert_eq!(stored["name"], json!("Phone"));
    assert_eq!(stored["currentSession"], json!(false));
    assert_eq!(stored["sessionCount"], json!(0));
    let id = stored["id"].as_str().expect("the passkey id").to_owned();

    let unknown = fixture
        .post(
            "/api/host/passkeys/login/start",
            None,
            json!({"identifier": "nobody"}),
        )
        .await;
    assert_eq!(unknown.status(), StatusCode::UNAUTHORIZED);
    let started = fixture
        .post(
            "/api/host/passkeys/login/start",
            None,
            json!({"identifier": "ALICE"}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("authentication options");
    let options: RequestChallengeResponse =
        serde_json::from_value(started["options"].clone()).expect("WebAuthn options");
    let assertion = authenticator
        .perform_auth(
            Url::parse(&fixture.origin).expect("the origin"),
            options.public_key,
            60_000,
        )
        .expect("the software authenticator signs");
    let signed_in = fixture
        .post(
            "/api/host/passkeys/login/finish",
            None,
            json!({"challenge": started["challenge"], "credential": assertion}),
        )
        .await;
    assert_eq!(signed_in.status(), StatusCode::OK);
    let passkey_cookie = session_cookie(&signed_in, "neha_host");
    let listed = fixture
        .get("/api/host/passkeys", Some(&passkey_cookie))
        .await
        .json::<Value>()
        .await
        .expect("passkeys");
    let listed = listed.as_array().expect("a passkey list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["currentSession"], json!(true));
    assert_eq!(listed[0]["sessionCount"], json!(1));

    let removed = fixture
        .client
        .delete(format!("{}/api/host/passkeys/{id}", fixture.base))
        .header(reqwest::header::HOST, "localhost")
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .expect("remove the passkey");
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        fixture
            .get("/api/host/me", Some(&passkey_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture.get("/api/host/me", Some(&cookie)).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn discoverable_passkey_login_consumes_ceremony_and_enforces_replay_and_status() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    let me: Value = fixture
        .get("/api/host/me", Some(&cookie))
        .await
        .json()
        .await
        .expect("me");
    let account_id: Id = me["id"].as_str().expect("account id").parse().unwrap();

    // Register a passkey for Alice via the HTTP endpoints.
    let mut authenticator = SoftPasskey::new(true);
    let started = fixture
        .post(
            "/api/host/passkeys/register/start",
            Some(&cookie),
            json!({}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("registration options");
    let options: CreationChallengeResponse =
        serde_json::from_value(started["options"].clone()).expect("WebAuthn options");
    let credential = authenticator
        .perform_register(
            Url::parse(&fixture.origin).expect("the origin"),
            options.public_key,
            60_000,
        )
        .expect("register");
    let finished = fixture
        .post(
            "/api/host/passkeys/register/finish",
            Some(&cookie),
            json!({"challenge": started["challenge"], "credential": credential, "name": "Key"}),
        )
        .await;
    assert_eq!(finished.status(), StatusCode::OK);
    let stored_rows = fixture
        .hosting
        .cp
        .store()
        .passkeys(account_id)
        .await
        .expect("stored passkeys");
    assert_eq!(stored_rows.len(), 1);
    let cred_id_b64 = URL_SAFE_NO_PAD.encode(&stored_rows[0].credential_id);

    let sign_discoverable =
        |auth: &mut SoftPasskey, options: &RequestChallengeResponse, uid: Id| {
            let mut req = options.public_key.clone();
            req.allow_credentials = serde_json::from_value(json!([{
                "type": "public-key",
                "id": cred_id_b64,
            }]))
            .unwrap();
            let mut assertion = auth
                .perform_auth(Url::parse(&fixture.origin).expect("origin"), req, 60_000)
                .expect("sign");
            assertion.response.user_handle = Some(uid.as_uuid().as_bytes().to_vec());
            assertion
        };

    // 1. Single-use consumption: submitting an assertion with a forged/unknown
    //    user_handle consumes the ceremony so a valid assertion cannot reuse
    //    the same challenge.
    let start1: Value = fixture
        .post("/api/host/passkeys/login/start", None, json!({}))
        .await
        .json()
        .await
        .expect("discoverable start 1");
    let opts1: RequestChallengeResponse =
        serde_json::from_value(start1["options"].clone()).expect("opts1");
    let forged = sign_discoverable(&mut authenticator, &opts1, Id::new());
    let refused = fixture
        .post(
            "/api/host/passkeys/login/finish",
            None,
            json!({"challenge": start1["challenge"], "credential": forged}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let valid_too_late = sign_discoverable(&mut authenticator, &opts1, account_id);
    let replayed = fixture
        .post(
            "/api/host/passkeys/login/finish",
            None,
            json!({"challenge": start1["challenge"], "credential": valid_too_late}),
        )
        .await;
    assert_eq!(
        replayed.status(),
        StatusCode::UNAUTHORIZED,
        "a failed discoverable finish must consume the ceremony"
    );

    // 2. Happy path: usernameless `{}` start + valid discoverable assertion signs in.
    let start2: Value = fixture
        .post("/api/host/passkeys/login/start", None, json!({}))
        .await
        .json()
        .await
        .expect("discoverable start 2");
    let opts2: RequestChallengeResponse =
        serde_json::from_value(start2["options"].clone()).expect("opts2");
    assert!(opts2.public_key.allow_credentials.is_empty());
    let assertion2 = sign_discoverable(&mut authenticator, &opts2, account_id);
    let ok = fixture
        .post(
            "/api/host/passkeys/login/finish",
            None,
            json!({"challenge": start2["challenge"], "credential": assertion2}),
        )
        .await;
    assert_eq!(ok.status(), StatusCode::OK);
    let pk_cookie = session_cookie(&ok, "neha_host");
    assert_eq!(
        fixture.get("/api/host/me", Some(&pk_cookie)).await.status(),
        StatusCode::OK
    );

    // 3. Disabled Account cannot sign in via discoverable passkey.
    fixture
        .hosting
        .cp
        .store()
        .set_account_status(account_id, "disabled")
        .await
        .expect("disable account");
    let start3: Value = fixture
        .post("/api/host/passkeys/login/start", None, json!({}))
        .await
        .json()
        .await
        .expect("discoverable start 3");
    let opts3: RequestChallengeResponse =
        serde_json::from_value(start3["options"].clone()).expect("opts3");
    let assertion3 = sign_discoverable(&mut authenticator, &opts3, account_id);
    let disabled = fixture
        .post(
            "/api/host/passkeys/login/finish",
            None,
            json!({"challenge": start3["challenge"], "credential": assertion3}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn device_code_attempts_are_account_scoped_and_successes_are_refunded() {
    let fixture = LocalFixture::start().await;
    let (cookie, _) = fixture.set_up().await;
    let started = fixture
        .post(
            "/api/host/devices/login",
            None,
            json!({
                "client": "Workstation",
                "token_hash": URL_SAFE_NO_PAD.encode([51_u8; 32]),
                "poll_hash": URL_SAFE_NO_PAD.encode([52_u8; 32]),
            }),
        )
        .await;
    let started: Value = started.json().await.expect("the device login");
    let code = started["code"].as_str().expect("the code").to_owned();
    for _ in 0..12 {
        let preview = fixture
            .post(
                "/api/host/devices/preview",
                Some(&cookie),
                json!({"code": code}),
            )
            .await;
        assert_eq!(preview.status(), StatusCode::OK);
    }
    for _ in 0..10 {
        let refused = fixture
            .post(
                "/api/host/devices/preview",
                Some(&cookie),
                json!({"code": "WRONG123"}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    }
    let locked = fixture
        .post(
            "/api/host/devices/preview",
            Some(&cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(locked.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_device_code_approval_creates_a_bearer_authenticated_host_session() {
    let fixture = LocalFixture::start().await;
    let (cookie, account) = fixture.set_up().await;
    let token = URL_SAFE_NO_PAD.encode([42_u8; 32]);
    let poll_secret = URL_SAFE_NO_PAD.encode([43_u8; 32]);
    let token_hash = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(token.as_bytes()));
    let poll_hash = URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(poll_secret.as_bytes()));
    let started = fixture
        .post(
            "/api/host/devices/login",
            None,
            json!({"client": "Workstation", "token_hash": token_hash, "poll_hash": poll_hash}),
        )
        .await;
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("the device login");
    let device = started["device"]
        .as_str()
        .expect("the device id")
        .to_owned();
    let code = started["code"].as_str().expect("the code").to_owned();
    assert_eq!(started["expires_in"], json!(900));
    assert_eq!(started["interval"], json!(2));
    let display = neha_space::identity::display_code(&code);
    assert_eq!(display, format!("{}-{}", &code[..4], &code[4..]));
    assert_eq!(
        started["verification_url"],
        json!(format!("{}/device?code={display}", fixture.origin))
    );
    let pending = fixture
        .post(
            &format!("/api/host/devices/login/{device}"),
            None,
            json!({"secret": poll_secret}),
        )
        .await;
    assert_eq!(
        pending.json::<Value>().await.expect("poll")["state"],
        json!("pending")
    );
    let preview = fixture
        .post(
            "/api/host/devices/preview",
            Some(&cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    let approved = fixture
        .post(
            "/api/host/devices/approve",
            Some(&cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(approved.status(), StatusCode::OK);
    let approved: Value = approved.json().await.expect("approval");
    assert_eq!(approved["already_bound"], json!(false));
    assert_eq!(approved["account"]["id"], account["id"]);
    assert!(approved.get("token").is_none());
    let retried = fixture
        .post(
            "/api/host/devices/approve",
            Some(&cookie),
            json!({"code": code}),
        )
        .await;
    assert_eq!(
        retried.json::<Value>().await.expect("retry")["already_bound"],
        json!(true)
    );
    let polled = fixture
        .post(
            &format!("/api/host/devices/login/{device}"),
            None,
            json!({"secret": poll_secret}),
        )
        .await;
    let polled: Value = polled.json().await.expect("approved poll");
    assert_eq!(polled["state"], json!("approved"));
    assert!(polled.get("token").is_none());
    let me = fixture
        .client
        .get(format!("{}/api/host/me", fixture.base))
        .header(reqwest::header::HOST, "localhost")
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .expect("the CLI authenticates");
    assert_eq!(me.status(), StatusCode::OK);
    assert_eq!(me.json::<Value>().await.expect("me")["id"], account["id"]);

    let denied = fixture
        .post(
            "/api/host/devices/login",
            None,
            json!({
                "client": "Denied",
                "token_hash": URL_SAFE_NO_PAD.encode([44_u8; 32]),
                "poll_hash": URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(
                    URL_SAFE_NO_PAD.encode([45_u8; 32]).as_bytes(),
                )),
            }),
        )
        .await;
    let denied: Value = denied.json().await.expect("the denied login");
    let denied_device = denied["device"].as_str().expect("device").to_owned();
    let denied_code = denied["code"].as_str().expect("code").to_owned();
    let response = fixture
        .post(
            "/api/host/devices/deny",
            Some(&cookie),
            json!({"code": denied_code}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let polled = fixture
        .post(
            &format!("/api/host/devices/login/{denied_device}"),
            None,
            json!({"secret": URL_SAFE_NO_PAD.encode([45_u8; 32])}),
        )
        .await;
    assert_eq!(
        polled.json::<Value>().await.expect("denied poll")["state"],
        json!("denied")
    );
    let replacement = fixture
        .post(
            "/api/host/devices/login",
            None,
            json!({
                "client": "Replacement",
                "token_hash": URL_SAFE_NO_PAD.encode([47_u8; 32]),
                "poll_hash": URL_SAFE_NO_PAD.encode([48_u8; 32]),
            }),
        )
        .await;
    assert_eq!(
        replacement.status(),
        StatusCode::OK,
        "a decided code releases its source's pending slot"
    );
}

#[tokio::test]
async fn session_list_revoke_and_logout_all_respect_the_calling_account() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let second_login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"identifier": "owner@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(second_login.status(), StatusCode::OK);
    let second_cookie = session_cookie(&second_login, "__Host-neha_host");
    let (space_host, space_cookie) = fixture.open_space(&second_cookie, "Session Space").await;
    let mut socket = authenticated_space_socket(&fixture, &space_host, &space_cookie).await;
    let (_, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let listed = fixture
        .get("/api/host/sessions", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the owner's Sessions");
    let listed = listed.as_array().expect("a Session list");
    assert_eq!(listed.len(), 2);
    let current = listed
        .iter()
        .find(|session| session["current"] == json!(true))
        .expect("the caller's Session");
    let root_session_id = current["id"].as_str().unwrap().to_owned();
    let second_session_id = listed
        .iter()
        .find(|session| session["current"] == json!(false))
        .expect("the other Session")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let member_listed = fixture
        .get("/api/host/sessions", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the member's Sessions");
    let member_listed = member_listed.as_array().expect("a Session list");
    assert_eq!(member_listed.len(), 1);
    assert!(
        !listed
            .iter()
            .any(|session| session["id"] == member_listed[0]["id"])
    );

    let forbidden = fixture
        .delete(
            &format!("/api/host/sessions/{root_session_id}"),
            DOMAIN,
            Some(&member_cookie),
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    let revoked = fixture
        .delete(
            &format!("/api/host/sessions/{second_session_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    assert_space_session_revoked(&mut socket).await;
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&second_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let third_login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "owner@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(third_login.status(), StatusCode::OK);
    let third_cookie = session_cookie(&third_login, "__Host-neha_host");
    let no_body = fixture
        .client
        .post(format!("{}/api/host/logout", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .send()
        .await
        .expect("the no-body logout");
    assert_eq!(no_body.status(), StatusCode::OK);
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&third_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    let all = fixture
        .post(
            "/api/host/logout",
            DOMAIN,
            Some(&third_cookie),
            json!({"all": true}),
        )
        .await;
    assert_eq!(all.status(), StatusCode::OK);
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&third_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn signing_out_elsewhere_keeps_the_callers_root_and_space_sessions() {
    let fixture = Fixture::start().await;
    let caller = fixture.set_up().await;
    let (host, kept) = fixture.open_space(&caller, "Kept").await;
    let (_, member) = fixture.account_cookie("member@example.com", 1).await;
    let other = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({
                "identifier": "owner@example.com", "password": "correct horse battery"
            }),
        )
        .await;
    let other = session_cookie(&other, "__Host-neha_host");
    let (other_host, other_space) = fixture.open_space(&other, "Closed").await;
    let mut socket = authenticated_space_socket(&fixture, &other_host, &other_space).await;

    let response = fixture
        .post(
            "/api/host/sessions/revoke-others",
            DOMAIN,
            Some(&caller),
            json!({}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(!response.headers().contains_key(reqwest::header::SET_COOKIE));
    assert_space_session_revoked(&mut socket).await;
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&other))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    for cookie in [&caller, &member] {
        assert_eq!(
            fixture
                .get("/api/host/me", DOMAIN, Some(cookie))
                .await
                .status(),
            StatusCode::OK
        );
    }
    let _kept = authenticated_space_socket(&fixture, &host, &kept).await;
}

#[tokio::test]
async fn password_change_keeps_the_caller_and_revokes_other_root_and_space_sessions() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let second_login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"identifier": "owner@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(second_login.status(), StatusCode::OK);
    let second_cookie = session_cookie(&second_login, "__Host-neha_host");
    let (space_host, space_cookie) = fixture.open_space(&second_cookie, "Password Space").await;
    let mut socket = authenticated_space_socket(&fixture, &space_host, &space_cookie).await;

    let wrong = fixture
        .post(
            "/api/host/password/change",
            DOMAIN,
            Some(&root_cookie),
            json!({"current": "wrong password", "new": "a replacement password"}),
        )
        .await;
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        wrong.json::<Value>().await.unwrap(),
        json!({
            "code": "invalid_current_password",
            "message": "the current password is not correct",
        })
    );
    let cross_site = fixture
        .client
        .post(format!("{}/api/host/password/change", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({"current": "correct horse battery", "new": "a replacement password"}))
        .send()
        .await
        .expect("the cross-site response");
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);
    let changed = fixture
        .post(
            "/api/host/password/change",
            DOMAIN,
            Some(&root_cookie),
            json!({"current": "correct horse battery", "new": "a replacement password"}),
        )
        .await;
    assert_eq!(changed.status(), StatusCode::NO_CONTENT);
    assert_space_session_revoked(&mut socket).await;
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&second_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let old_login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "owner@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(old_login.status(), StatusCode::UNAUTHORIZED);
    let new_login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "owner@example.com", "password": "a replacement password"}),
        )
        .await;
    assert_eq!(new_login.status(), StatusCode::OK);
}

#[tokio::test]
async fn space_invitation_labels_round_trip_without_entering_the_link() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Label Space").await;
    let space_id = space["id"].as_str().unwrap();
    let address = space["address"].as_str().unwrap();
    let (host, space_cookie) = fixture.enter_space(&root_cookie, space_id, address).await;
    let path = "/api/space/invitations";
    let created = fixture
        .post(
            path,
            &host,
            Some(&space_cookie),
            json!({"label": "  For Ada  "}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("the invitation");
    assert_eq!(created["invitation"]["label"], json!("For Ada"));
    let url = created["url"].as_str().unwrap();
    assert!(!url.contains("For Ada") && !url.contains("For%20Ada"));
    let listed = fixture
        .get(path, &host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the invitation list");
    assert_eq!(listed[0]["label"], json!("For Ada"));
    let empty = fixture
        .post(path, &host, Some(&space_cookie), json!({"label": "   "}))
        .await;
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        empty.json::<Value>().await.unwrap()["code"],
        json!("invalid_argument")
    );
    let absent = fixture
        .client
        .post(format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, &host)
        .header(reqwest::header::COOKIE, &space_cookie)
        .send()
        .await
        .expect("the empty POST");
    assert_eq!(absent.status(), StatusCode::OK);
    assert_eq!(
        absent.json::<Value>().await.unwrap()["invitation"]["label"],
        Value::Null
    );
    let malformed = fixture
        .client
        .post(format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, &host)
        .header(reqwest::header::COOKIE, &space_cookie)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body("{")
        .send()
        .await
        .expect("the malformed POST");
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    for label in [
        "bad\nlabel",
        "\u{202E}hidden",
        "\u{061C}hidden",
        &"x".repeat(65),
    ] {
        let refused = fixture
            .post(path, &host, Some(&space_cookie), json!({"label": label}))
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.json::<Value>().await.unwrap()["code"],
            json!("invalid_argument")
        );
    }
}

#[tokio::test]
async fn local_email_invitation_registration_is_refused_without_consuming_anything() {
    let fixture = LocalFixture::start().await;
    let (root_cookie, _) = fixture.set_up().await;
    let accounts_before = fixture
        .hosting
        .cp
        .store()
        .all_accounts()
        .await
        .unwrap()
        .len();
    let invitation = fixture
        .post(
            "/api/host/invitations",
            Some(&root_cookie),
            json!({"quota": 1}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let token = local_invitation_token(&invitation);
    let refused = fixture
        .post(
            "/api/host/invitations/redeem",
            None,
            json!({
                "token": token,
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused = refused.json::<Value>().await.unwrap();
    assert_eq!(refused["code"], json!("invalid_argument"));
    assert_eq!(
        refused["message"],
        json!("email invitation registration is unavailable for this deployment")
    );
    assert_eq!(
        fixture
            .hosting
            .cp
            .store()
            .all_accounts()
            .await
            .unwrap()
            .len(),
        accounts_before
    );
    assert!(
        fixture
            .hosting
            .cp
            .store()
            .live_invitation_quota(&token)
            .await
            .unwrap()
            .is_some()
    );

    let owner_account = fixture
        .hosting
        .cp
        .store()
        .authenticate(&neha_host::store::hash_token(super::cookie_token(
            &root_cookie,
        )))
        .await
        .expect("the session lookup")
        .expect("the Owner")
        .0;
    let space_id = fixture
        .hosting
        .cp
        .default_space_id()
        .await
        .expect("the default Space")
        .expect("the Local Space");
    let (url, invitation) = fixture
        .hosting
        .cp
        .create_space_invitation_idempotent(&owner_account, space_id, None, 1, None, None, None)
        .await
        .expect("the Space invitation");
    let created = json!({"url": url, "invitation": invitation});
    let token = local_invitation_token(&created);
    let refused = fixture
        .post(
            "/api/host/space-invitations/register",
            None,
            json!({
                "token": token,
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<Value>().await.unwrap()["message"],
        json!("email invitation registration is unavailable for this deployment")
    );
    assert_eq!(
        fixture
            .hosting
            .cp
            .store()
            .all_accounts()
            .await
            .unwrap()
            .len(),
        accounts_before
    );
    assert!(
        !fixture
            .hosting
            .cp
            .store()
            .space_invitation_info(&token)
            .await
            .unwrap()
            .unwrap()
            .3
    );
}

#[tokio::test]
async fn local_login_account_and_source_rate_budgets_are_independent() {
    let fixture = LocalFixture::start().await;
    fixture.set_up().await;
    let hash = neha_host::password::PasswordHashParams::FAST_FOR_TEST
        .hash_password("correct horse battery")
        .unwrap();
    fixture
        .hosting
        .cp
        .store()
        .create_local_account("ip:127.0.0.1", "Collision", &hash, false, 1)
        .await
        .unwrap();
    for index in 0..5 {
        let refused = fixture
            .post(
                "/api/host/login",
                None,
                json!({
                    "identifier": format!("missing-{index}"),
                    "password": "wrong password",
                }),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    for _ in 0..5 {
        let refused = fixture
            .post(
                "/api/host/login",
                None,
                json!({"identifier": "ip:127.0.0.1", "password": "wrong password"}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let account_limited = fixture
        .post(
            "/api/host/login",
            None,
            json!({"identifier": "ip:127.0.0.1", "password": "wrong password"}),
        )
        .await;
    assert_eq!(account_limited.status(), StatusCode::TOO_MANY_REQUESTS);
    for index in 0..10 {
        let refused = fixture
            .post(
                "/api/host/login",
                None,
                json!({
                    "identifier": format!("other-missing-{index}"),
                    "password": "wrong password",
                }),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    }
    let signed_in = fixture
        .post(
            "/api/host/login",
            None,
            json!({"identifier": "alice", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(signed_in.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn sqlite_discovery_failure_returns_503_without_changing_the_password() {
    let fixture = LocalFixture::start().await;
    let (root_cookie, account) = fixture.set_up().await;
    let account_id: Id = account["id"].as_str().unwrap().parse().unwrap();
    let mut sessions = fixture
        .hosting
        .cp
        .store()
        .sessions_for(account_id)
        .await
        .unwrap();
    let session = sessions.remove(0);
    let old_hash = fixture
        .hosting
        .cp
        .store()
        .account_password_hash(account_id)
        .await
        .unwrap();
    let database = fixture._directory.path().join("host/host.db");
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(database.to_str().expect("the Host database path"))
        .await
        .expect("the Host database");
    sqlx::query("DROP TABLE host_spaces")
        .execute(&pool)
        .await
        .expect("the unavailable Space directory");
    pool.close().await;

    let response = fixture
        .client
        .post(format!("{}/api/host/password/change", fixture.base))
        .header(reqwest::header::HOST, "localhost")
        .header(reqwest::header::ORIGIN, &fixture.origin)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({
            "current": "correct horse battery",
            "new": "replacement password",
        }))
        .send()
        .await
        .expect("the revoke response");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.json::<Value>().await.unwrap()["code"],
        json!("account_directory_unavailable")
    );
    assert!(
        fixture
            .hosting
            .cp
            .store()
            .session_active(session.id)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .hosting
            .cp
            .store()
            .account_password_hash(account_id)
            .await
            .unwrap(),
        old_hash
    );
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
}

#[tokio::test]
async fn credential_fields_report_their_own_error_codes() {
    let local = LocalFixture::start().await;
    let short = local
        .post(
            "/api/host/setup",
            None,
            json!({
                "token": "b".repeat(43),
                "username": "ada",
                "password": "short",
            }),
        )
        .await;
    assert_eq!(short.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        short.json::<Value>().await.unwrap()["code"],
        json!("password_too_short")
    );

    let bad_username = local
        .post(
            "/api/host/setup",
            None,
            json!({
                "token": "b".repeat(43),
                "username": " ada ",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(bad_username.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_username.json::<Value>().await.unwrap()["code"],
        json!("invalid_username")
    );

    let bad_name = local
        .post(
            "/api/host/setup",
            None,
            json!({
                "token": "b".repeat(43),
                "username": "ada",
                "display_name": "x".repeat(65),
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(bad_name.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_name.json::<Value>().await.unwrap()["code"],
        json!("invalid_display_name")
    );

    // A refused field never spends the one-use setup token.
    local.set_up().await;

    let hosted = Fixture::start().await;
    let bad_email = hosted
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "not-an-email", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(bad_email.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        bad_email.json::<Value>().await.unwrap()["code"],
        json!("invalid_email")
    );
}
