//! The deployment's root domain and one Space, through the real listener.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::routing::post;
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::{Config, HostAccount, Hosting, RunningHosting};

const DOMAIN: &str = "neha.test";
const ORIGIN: &str = "https://neha.test";

struct Fixture {
    _directory: TempDir,
    _running: RunningHosting,
    base: String,
    client: reqwest::Client,
}

impl Fixture {
    async fn start() -> Self {
        Self::start_with(None).await
    }

    async fn start_with(worker_config: Option<crate::workers::WorkerConfig>) -> Self {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let running = Hosting::start(
            Config {
                root: directory.path().to_path_buf(),
                domain: DOMAIN.to_owned(),
                origin: ORIGIN.to_owned(),
                ui: None,
                multi_space: false,
                worker_config,
            },
            listener,
        )
        .await
        .expect("the deployment starts");
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("a client");

        Self {
            _directory: directory,
            _running: running,
            base,
            client,
        }
    }

    async fn get(&self, path: &str, host: &str, cookie: Option<&str>) -> reqwest::Response {
        let mut request = self
            .client
            .get(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host);
        if path.starts_with("/__auth") {
            request = request.header(reqwest::header::REFERER, ORIGIN);
        }
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn post(
        &self,
        path: &str,
        host: &str,
        cookie: Option<&str>,
        body: serde_json::Value,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .post(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host)
            .json(&body);
        if host == DOMAIN {
            request = request.header(reqwest::header::ORIGIN, ORIGIN);
        }
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn delete(&self, path: &str, host: &str, cookie: Option<&str>) -> reqwest::Response {
        let mut request = self
            .client
            .delete(format!("{}{path}", self.base))
            .header(reqwest::header::HOST, host);
        if host == DOMAIN {
            request = request.header(reqwest::header::ORIGIN, ORIGIN);
        }
        if let Some(cookie) = cookie {
            request = request.header(reqwest::header::COOKIE, cookie);
        }
        request.send().await.expect("a response")
    }

    async fn create_invitation(&self, cookie: &str, quota: u32) -> Value {
        let created = self
            .post(
                "/api/host/invitations",
                DOMAIN,
                Some(cookie),
                json!({"quota": quota}),
            )
            .await;
        assert_eq!(created.status(), StatusCode::OK);
        created.json::<Value>().await.expect("an invitation")
    }

    async fn list_invitations(&self, cookie: &str) -> Value {
        let listed = self
            .get("/api/host/invitations", DOMAIN, Some(cookie))
            .await;
        assert_eq!(listed.status(), StatusCode::OK);
        listed.json::<Value>().await.expect("invitations")
    }

    async fn account_cookie(&self, email: &str, quota: u32) -> (HostAccount, String) {
        let account = self
            ._running
            .hosting
            .store
            .create_account(email, "Member", "unused-password-hash", false, quota)
            .await
            .expect("an account");
        let token = self
            ._running
            .hosting
            .issue_host_session(account.id, "browser", "")
            .await
            .expect("a session");
        let cookie = self._running.hosting.session_cookie(&token);
        (account, cookie)
    }

    fn token(&self) -> String {
        std::fs::read_to_string(self._directory.path().join("host/operator-token"))
            .expect("the operator token file")
            .trim()
            .to_owned()
    }
}

impl Fixture {
    async fn set_up(&self) -> String {
        let setup = self
            .post(
                "/api/host/setup",
                DOMAIN,
                None,
                json!({
                    "token": self.token(),
                    "email": "owner@example.com",
                    "display_name": "Owner",
                    "password": "correct horse battery",
                }),
            )
            .await;
        assert_eq!(setup.status(), StatusCode::OK);
        session_cookie(&setup, "__Host-neha_host")
    }

    async fn open_space(&self, root_cookie: &str, name: &str) -> (String, String) {
        let created = self
            .post(
                "/api/host/spaces",
                DOMAIN,
                Some(root_cookie),
                json!({"name": name}),
            )
            .await;
        assert_eq!(created.status(), StatusCode::OK);
        let created = created.json::<serde_json::Value>().await.expect("a Space");
        let id = created["space"]["id"].as_str().expect("an id").to_owned();
        let address = created["space"]["address"]
            .as_str()
            .expect("an address")
            .to_owned();
        let entered = self
            .post(
                &format!("/api/host/spaces/{id}/enter"),
                DOMAIN,
                Some(root_cookie),
                json!({}),
            )
            .await;
        assert_eq!(entered.status(), StatusCode::OK);
        let entered = entered
            .json::<serde_json::Value>()
            .await
            .expect("a handoff");
        let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
        let code = handoff
            .query_pairs()
            .find(|(name, _)| name == "code")
            .map(|(_, value)| value.into_owned())
            .expect("a code");
        let host = format!("{address}.{DOMAIN}");
        let auth = self.get(&format!("/__auth?code={code}"), &host, None).await;
        assert!(auth.status().is_redirection());
        let cookie_name = auth
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|cookie| {
                let (name, _) = cookie.split_once('=')?;
                name.starts_with("__Host-neha_space_")
                    .then_some(name.to_owned())
            })
            .expect("a Space cookie");
        let cookie = session_cookie(&auth, &cookie_name);
        (host, cookie)
    }
}

fn session_cookie(response: &reqwest::Response, name: &str) -> String {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (cookie_name, value) = cookie.split_once('=')?;
            (cookie_name == name).then(|| {
                let value = value.split(';').next().unwrap_or("");
                format!("{cookie_name}={value}")
            })
        })
        .expect("a session cookie")
}

fn invitation_token(created: &Value) -> String {
    let url = reqwest::Url::parse(created["url"].as_str().expect("an invitation URL"))
        .expect("an invitation URL");
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some(DOMAIN));
    assert_eq!(url.path(), "/invite");
    let token = url.fragment().expect("a token fragment").to_owned();
    assert_eq!(token.len(), 43, "32 random bytes encode without padding");
    assert!(
        token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "the token is URL-safe and has no padding"
    );
    token
}

#[tokio::test]
async fn operators_create_list_and_revoke_account_invitations() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");

    let created = fixture.create_invitation(&root_cookie, 5).await;
    let invitation = &created["invitation"];
    assert_eq!(invitation["quota"], json!(5));
    assert_eq!(invitation["created_by"], me["id"]);
    assert_eq!(invitation["used_at"], Value::Null);
    assert_eq!(invitation["used_by"], Value::Null);
    assert_eq!(invitation["expires"], json!(false));
    assert!(invitation.get("token").is_none());
    let _token = invitation_token(&created);

    let listed = fixture.list_invitations(&root_cookie).await;
    let invitations = listed["invitations"].as_array().expect("invitations");
    assert_eq!(invitations.len(), 1);
    assert_eq!(invitations[0]["id"], invitation["id"]);
    assert_eq!(invitations[0]["quota"], json!(5));
    assert!(invitations[0].get("token").is_none());

    let id = invitation["id"].as_str().expect("an invitation id");
    let revoked = fixture
        .delete(
            &format!("/api/host/invitations/{id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    let missing = fixture
        .delete(
            &format!("/api/host/invitations/{id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert!(
        fixture.list_invitations(&root_cookie).await["invitations"]
            .as_array()
            .expect("invitations")
            .is_empty()
    );

    for quota in [0, 101] {
        let refused = fixture
            .post(
                "/api/host/invitations",
                DOMAIN,
                Some(&root_cookie),
                json!({"quota": quota}),
            )
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn redeeming_an_account_invitation_creates_one_account_and_session() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 4).await;
    let token = invitation_token(&created);
    let invitation_id = created["invitation"]["id"].as_str().expect("an id");

    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "new@example.com",
                "display_name": "New Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    let member_cookie = session_cookie(&redeemed, "__Host-neha_host");
    let account = redeemed.json::<Value>().await.expect("an account");
    assert_eq!(account["email"], json!("new@example.com"));
    assert_eq!(account["space_quota"], json!(4));
    assert_eq!(account["is_operator"], json!(false));

    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<Value>().await.expect("the new Account");
    assert_eq!(me["id"], account["id"]);

    let listed = fixture.list_invitations(&root_cookie).await;
    let invitation = listed["invitations"]
        .as_array()
        .expect("invitations")
        .iter()
        .find(|invitation| invitation["id"] == invitation_id)
        .expect("the invitation");
    assert!(invitation["used_at"].is_number());
    assert_eq!(invitation["used_by"], account["id"]);
    let used_revoke = fixture
        .delete(
            &format!("/api/host/invitations/{invitation_id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(used_revoke.status(), StatusCode::NOT_FOUND);

    let replay = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "another@example.com",
                "display_name": "Another Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);

    let second = fixture.create_invitation(&root_cookie, 2).await;
    let duplicate = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&second),
                "email": "new@example.com",
                "display_name": "Duplicate",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(duplicate.status(), StatusCode::FORBIDDEN);
    let second_id = second["invitation"]["id"].as_str().expect("an id");
    let listed = fixture.list_invitations(&root_cookie).await;
    assert_eq!(listed["invitations"][0]["id"], second_id);
    let second = listed["invitations"]
        .as_array()
        .expect("invitations")
        .iter()
        .find(|invitation| invitation["id"] == second_id)
        .expect("the second invitation");
    assert_eq!(second["used_at"], Value::Null);
}

#[tokio::test]
async fn an_existing_account_accepts_an_invitation_without_lowering_its_quota() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (account, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let created = fixture.create_invitation(&root_cookie, 4).await;
    let token = invitation_token(&created);
    let accepted = fixture
        .post(
            "/api/host/invitations/accept",
            DOMAIN,
            Some(&member_cookie),
            json!({"token": token}),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the Account");
    assert_eq!(accepted["consumed"], json!(true));
    assert_eq!(accepted["account"]["id"], json!(account.id.to_string()));
    assert_eq!(accepted["account"]["space_quota"], json!(4));

    let listed = fixture.list_invitations(&root_cookie).await;
    assert_eq!(
        listed["invitations"][0]["used_by"],
        accepted["account"]["id"].clone()
    );
    assert!(listed["invitations"][0]["used_at"].is_number());

    let replay = fixture
        .post(
            "/api/host/invitations/accept",
            DOMAIN,
            Some(&member_cookie),
            json!({"token": token}),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);

    let lower = fixture.create_invitation(&root_cookie, 2).await;
    let unchanged = fixture
        .post(
            "/api/host/invitations/accept",
            DOMAIN,
            Some(&member_cookie),
            json!({"token": invitation_token(&lower)}),
        )
        .await;
    assert_eq!(unchanged.status(), StatusCode::OK);
    let unchanged = unchanged.json::<Value>().await.expect("the Account");
    assert_eq!(unchanged["consumed"], json!(false));
    assert_eq!(unchanged["account"]["space_quota"], json!(4));
    let lower_id = lower["invitation"]["id"].as_str().expect("an id");
    let listed = fixture.list_invitations(&root_cookie).await;
    let lower = listed["invitations"]
        .as_array()
        .expect("invitations")
        .iter()
        .find(|invitation| invitation["id"] == lower_id)
        .expect("the lower invitation");
    assert_eq!(lower["used_at"], Value::Null);
    assert_eq!(lower["used_by"], Value::Null);
}

#[tokio::test]
async fn invitation_management_is_operator_only_and_revoked_invitations_fail() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let listed = fixture
        .get("/api/host/invitations", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(listed.status(), StatusCode::FORBIDDEN);
    let created = fixture
        .post(
            "/api/host/invitations",
            DOMAIN,
            Some(&member_cookie),
            json!({"quota": 3}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::FORBIDDEN);

    let created = fixture.create_invitation(&root_cookie, 3).await;
    let token = invitation_token(&created);
    let id = created["invitation"]["id"].as_str().expect("an id");
    let forbidden = fixture
        .delete(
            &format!("/api/host/invitations/{id}"),
            DOMAIN,
            Some(&member_cookie),
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let revoked = fixture
        .delete(
            &format!("/api/host/invitations/{id}"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);

    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "revoked@example.com",
                "display_name": "Revoked",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_deployment_signs_in_makes_spaces_and_keeps_them_apart() {
    let fixture = Fixture::start().await;

    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<serde_json::Value>()
        .await
        .expect("config");
    assert_eq!(config["initialized"], json!(false));

    let setup = fixture
        .post(
            "/api/host/setup",
            DOMAIN,
            None,
            json!({
                "token": fixture.token(),
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), StatusCode::OK);
    let root_cookie = session_cookie(&setup, "__Host-neha_host");

    let cross_site = fixture
        .client
        .post(format!("{}/api/host/spaces", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({"name": "Cross"}))
        .send()
        .await
        .expect("a response");
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);

    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Work"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<serde_json::Value>().await.expect("a Space");
    let address = created["space"]["address"].as_str().expect("an address");
    assert_eq!(created["space"]["name"], json!("Work"));

    let entered = fixture
        .post(
            &format!(
                "/api/host/spaces/{}/enter",
                created["space"]["id"].as_str().unwrap()
            ),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(entered.status(), StatusCode::OK);
    let entered = entered
        .json::<serde_json::Value>()
        .await
        .expect("a handoff");
    let handoff = reqwest::Url::parse(entered["url"].as_str().expect("a URL")).expect("a URL");
    let code = handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a code");
    let space_host = format!("{address}.{DOMAIN}");

    let direct = fixture
        .client
        .get(format!("{}/__auth?code={code}", fixture.base))
        .header(reqwest::header::HOST, &space_host)
        .send()
        .await
        .expect("a response");
    assert!(direct.status().is_redirection());
    assert!(
        direct
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .all(|value| !value.to_str().unwrap_or("").contains("neha_space_")),
        "a handoff without the deployment page must set no Space cookie"
    );

    let auth = fixture
        .get(&format!("/__auth?code={code}"), &space_host, None)
        .await;
    assert!(auth.status().is_redirection(), "{}", auth.status());
    let cookie_name = auth
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            let (name, _) = cookie.split_once('=')?;
            name.starts_with("__Host-neha_space_")
                .then_some(name.to_owned())
        })
        .expect("a Space cookie");
    let space_cookie = session_cookie(&auth, &cookie_name);

    let me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<serde_json::Value>().await.expect("an account");
    assert_eq!(me["display_name"], json!("Owner"));

    let page = fixture.get("/", &space_host, None).await;
    assert!(page.status().is_redirection());
    assert_eq!(
        page.headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some(ORIGIN)
    );

    let replay = fixture
        .get(&format!("/__auth?code={code}"), &space_host, None)
        .await;
    assert!(replay.status().is_redirection());
    assert!(
        replay
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .all(|value| !value.to_str().unwrap_or("").contains("neha_space_")),
        "a consumed handoff must set no Space cookie"
    );

    // The Space does not offer a local sign-in.
    let local_login = fixture
        .post(
            "/api/login",
            &space_host,
            None,
            json!({"display_name": "Owner", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(local_login.status(), StatusCode::NOT_FOUND);

    // A second Space never accepts the first Space's credential.
    let second = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Home", "address": "home"}),
        )
        .await;
    assert_eq!(second.status(), StatusCode::OK);
    let second_me = fixture
        .get("/api/me", &format!("home.{DOMAIN}"), Some(&space_cookie))
        .await;
    assert_eq!(second_me.status(), StatusCode::UNAUTHORIZED);
    let token = space_cookie
        .split_once('=')
        .map(|(_, value)| value)
        .expect("a token");
    let bearer = fixture
        .client
        .get(format!("{}/api/me", fixture.base))
        .header(reqwest::header::HOST, format!("home.{DOMAIN}"))
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {token}"))
        .send()
        .await
        .expect("a response");
    assert_eq!(bearer.status(), StatusCode::UNAUTHORIZED);

    // Ending the root session ends the derivative Space session too.
    let logout = fixture
        .post("/api/host/logout", DOMAIN, Some(&root_cookie), json!({}))
        .await;
    assert_eq!(logout.status(), StatusCode::OK);
    let after = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(after.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn signing_out_of_one_space_ends_the_others_too() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (first, first_cookie) = fixture.open_space(&root_cookie, "Work").await;
    let (second, second_cookie) = fixture.open_space(&root_cookie, "Home").await;

    let logout = fixture
        .client
        .post(format!("{}/api/logout", fixture.base))
        .header(reqwest::header::HOST, &first)
        .header(reqwest::header::ORIGIN, format!("https://{first}"))
        .header(reqwest::header::COOKIE, &first_cookie)
        .json(&json!({"all": true}))
        .send()
        .await
        .expect("a response");
    assert_eq!(logout.status(), StatusCode::OK);
    assert!(
        logout
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .any(|value| value.to_str().unwrap_or("").contains("Max-Age=0")),
        "signing out clears the Space cookie"
    );

    let other = fixture.get("/api/me", &second, Some(&second_cookie)).await;
    assert_eq!(other.status(), StatusCode::UNAUTHORIZED);
    let root = fixture
        .get("/api/host/config", DOMAIN, Some(&root_cookie))
        .await;
    let root = root.json::<serde_json::Value>().await.expect("config");
    assert_eq!(root["account"], serde_json::Value::Null);
}

#[tokio::test]
async fn signing_out_ends_the_space_session_and_clears_its_cookie() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (host, cookie) = fixture.open_space(&root_cookie, "Work").await;

    let logout = fixture
        .client
        .post(format!("{}/api/logout", fixture.base))
        .header(reqwest::header::HOST, &host)
        .header(reqwest::header::ORIGIN, format!("https://{host}"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"all": false}))
        .send()
        .await
        .expect("a response");
    assert_eq!(logout.status(), StatusCode::OK);
    let me = fixture.get("/api/me", &host, Some(&cookie)).await;
    assert_eq!(me.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_http_origin_is_only_for_a_loopback_development_listener() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let refused = Hosting::start(
        Config {
            root: directory.path().to_path_buf(),
            domain: "neha.test".to_owned(),
            origin: "http://neha.test".to_owned(),
            ui: None,
            multi_space: false,
            worker_config: None,
        },
        listener,
    )
    .await;
    assert!(refused.is_err(), "a public http origin must be refused");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let port = listener.local_addr().expect("an address").port();
    let running = Hosting::start(
        Config {
            root: directory.path().to_path_buf(),
            domain: "localhost".to_owned(),
            origin: format!("http://localhost:{port}"),
            ui: None,
            multi_space: false,
            worker_config: None,
        },
        listener,
    )
    .await
    .expect("a loopback http deployment");
    assert_eq!(running.domain(), "localhost");
    running.shutdown().await;
}

#[tokio::test]
async fn a_hosted_space_creates_its_worker_with_its_own_authority() {
    let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorded = Arc::clone(&calls);
    let supervisor = Router::new().route(
        "/v1/workers",
        post(move |Json(body): Json<Value>| {
            let recorded = Arc::clone(&recorded);
            async move {
                recorded.lock().unwrap().push(body);
                Json(json!({"container": "fake-worker"}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Supervisor listener");
    let address = listener.local_addr().expect("an address");
    tokio::spawn(axum::serve(listener, supervisor).into_future());

    let config = crate::workers::WorkerConfig::for_test(
        format!("http://{address}"),
        "supervisor-token",
        false,
        Duration::from_millis(100),
    );
    let fixture = Fixture::start_with(Some(config)).await;
    let account = fixture
        ._running
        .hosting
        .store
        .create_account("worker@example.com", "Worker", "hash", false, 10)
        .await
        .expect("an account");
    let space = fixture
        ._running
        .hosting
        .create_space(&account, "Work", None)
        .await
        .expect("a Space");
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space.id)
        .cloned()
        .expect("the open Space");
    let expected_origin = format!("https://{}.{}", space.address, DOMAIN);
    assert_eq!(
        runtime
            .server
            .state
            .lock()
            .expect("state lock")
            .url
            .as_deref(),
        Some(expected_origin.as_str())
    );
    assert_eq!(
        runtime.server.links.public_host().as_deref(),
        Some(expected_origin.trim_start_matches("https://"))
    );
    let computer = neha::id::Id::new();
    runtime
        .server
        .state
        .lock()
        .expect("state lock")
        .computers
        .insert(
            computer,
            crate::state::ComputerView {
                id: computer,
                owner: account.id,
                kind: "hosted".to_owned(),
                online: false,
                workspace: format!("workspaces/{computer}"),
                name: "Worker".to_owned(),
                sharing: neha::record::ComputerSharing::Exclusive,
                space: true,
                screen: false,
                asleep: true,
                starting: false,
                supports_grants: true,
                supports_full_access: true,
                sandboxed: None,
            },
        );

    for _ in 0..50 {
        if !calls.lock().expect("calls lock").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let calls = calls.lock().expect("calls lock");
    let body = calls.first().expect("the worker was created");
    assert_eq!(body["space_id"], json!(space.id.to_string()));
    assert_eq!(
        body["public_host"],
        json!(format!("{}.{}", space.address, DOMAIN))
    );
    assert_eq!(
        body["workspace"],
        json!(format!("spaces/{}/workspaces/{computer}", space.id))
    );
}
