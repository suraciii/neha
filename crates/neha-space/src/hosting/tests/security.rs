use neha::id::Id;
use serde_json::{Value, json};
use std::sync::Arc;
use tempfile::TempDir;
use tokio::task::JoinHandle;

use super::*;

struct LocalFixture {
    _directory: TempDir,
    hosting: Arc<Hosting>,
    base: String,
    origin: String,
    client: reqwest::Client,
    task: JoinHandle<()>,
}

impl LocalFixture {
    async fn start() -> Self {
        let directory = tempfile::tempdir().expect("a temporary directory");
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
                &crate::hosting::store::hash_token(&setup_token),
                neha::time::Timestamp::now().as_microseconds() + 60_000_000,
            )
            .await
            .expect("the setup token");
        let hosting = Hosting::for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: "localhost".to_owned(),
                origin: origin.clone(),
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            store,
        );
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
}

impl Drop for LocalFixture {
    fn drop(&mut self) {
        self.task.abort();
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
            "require_email": false,
            "email_delivery": false,
            "passkey_enabled": true,
            "default_space_id": null,
            "root_origin": fixture.origin,
            "domain": "localhost",
            "origin": fixture.origin,
            "email_verification": false,
            "account": null,
        })
    );
    let (root_cookie, account) = fixture.set_up().await;
    assert_eq!(account["email"], Value::Null);
    assert_eq!(account["username"], json!("alice"));
    assert_eq!(account["display_name"], json!("Alice"));
    let account_id: Id = account["id"].as_str().unwrap().parse().unwrap();
    let space_id = Id::new();
    fixture
        .hosting
        .store()
        .reserve_space(space_id, "default", "Default", account_id, 3, None)
        .await
        .expect("the default Space");
    fixture
        .hosting
        .store()
        .activate_space(space_id)
        .await
        .expect("the active default Space");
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
    let fixture = Fixture::start_multi().await;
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
            "require_email": true,
            "email_delivery": false,
            "passkey_enabled": true,
            "default_space_id": null,
            "root_origin": ORIGIN,
            "domain": DOMAIN,
            "origin": ORIGIN,
            "email_verification": false,
            "account": null,
        })
    );
    let root_cookie = fixture.set_up().await;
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
    let now = crate::auth_state::unix_micros_now();
    for _ in 0..5 {
        let permit = fixture
            ._running
            .hosting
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
            "code": "invalid_argument",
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
    let path = format!("/api/host/spaces/{space_id}/invitations");
    let created = fixture
        .post(
            &path,
            DOMAIN,
            Some(&root_cookie),
            json!({"label": "  For Ada  "}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("the invitation");
    assert_eq!(created["invitation"]["label"], json!("For Ada"));
    let url = created["url"].as_str().unwrap();
    assert!(!url.contains("For Ada") && !url.contains("For%20Ada"));
    let listed = fixture
        .get(
            &format!("/api/host/spaces/{space_id}/space-invitations"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await
        .json::<Value>()
        .await
        .expect("the invitation list");
    assert_eq!(listed["invitations"][0]["label"], json!("For Ada"));
    let empty = fixture
        .post(&path, DOMAIN, Some(&root_cookie), json!({"label": "   "}))
        .await;
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        empty.json::<Value>().await.unwrap()["code"],
        json!("invalid_argument")
    );
    let absent = fixture
        .client
        .post(format!("{}{path}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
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
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::COOKIE, &root_cookie)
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
            .post(&path, DOMAIN, Some(&root_cookie), json!({"label": label}))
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
    let (root_cookie, account) = fixture.set_up().await;
    let account_id: Id = account["id"].as_str().unwrap().parse().unwrap();
    let owner = fixture
        .hosting
        .store()
        .account(account_id)
        .await
        .unwrap()
        .unwrap();
    let accounts_before = fixture.hosting.store().all_accounts().await.unwrap().len();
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
        fixture.hosting.store().all_accounts().await.unwrap().len(),
        accounts_before
    );
    assert!(
        fixture
            .hosting
            .store()
            .live_invitation_quota(&token)
            .await
            .unwrap()
            .is_some()
    );

    let space = fixture
        .hosting
        .create_space(&owner, "Local Space", None)
        .await
        .expect("the Local Space");
    let created = fixture
        .post(
            &format!("/api/host/spaces/{}/invitations", space.id),
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.unwrap();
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
        fixture.hosting.store().all_accounts().await.unwrap().len(),
        accounts_before
    );
    assert!(
        !fixture
            .hosting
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
    let hash = crate::identity::hash_password("correct horse battery").unwrap();
    fixture
        .hosting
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
        .store()
        .sessions_for(account_id)
        .await
        .unwrap();
    let session = sessions.remove(0);
    let old_hash = fixture
        .hosting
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
    sqlx::query("DROP TABLE spaces")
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
            .store()
            .session_active(session.id)
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .hosting
            .store()
            .account_password_hash(account_id)
            .await
            .unwrap(),
        old_hash
    );
    assert!(fixture.hosting.control_retries.lock().await.is_empty());
}
