//! The deployment's root domain and one Space, through the real listener.

use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::routing::{delete, post};
use futures_util::{SinkExt as _, StreamExt as _};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventKind};
use neha::seq::Seq;
use neha::surface::{ClientFrame, CommandCall, PROTOCOL_VERSION, ServerFrame};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::{Config, HostAccount, Hosting, Mailer, RunningHosting};

const DOMAIN: &str = "neha.test";
const ORIGIN: &str = "https://neha.test";
const CLIENT_RELEASE: &str = "hosting-test";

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
        Self::start_with_options(worker_config, None).await
    }

    async fn start_with_mailer(mailer: Mailer) -> Self {
        Self::start_with_options(None, Some(mailer)).await
    }

    async fn start_with_options(
        worker_config: Option<crate::workers::WorkerConfig>,
        mailer: Option<Mailer>,
    ) -> Self {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let ui = directory.path().join("ui");
        std::fs::create_dir_all(ui.join("assets")).expect("the client assets directory");
        std::fs::write(
            ui.join("index.html"),
            format!(
                "<!doctype html><title>Neha</title><meta name=\"neha-build\" content=\"{CLIENT_RELEASE}\">"
            ),
        )
        .expect("the client entry point");
        std::fs::write(ui.join("assets/app.js"), "console.log('neha')").expect("a client asset");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a listener");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let running = Hosting::start(
            Config {
                root: directory.path().to_path_buf(),
                domain: DOMAIN.to_owned(),
                origin: ORIGIN.to_owned(),
                ui: Some(ui),
                multi_space: false,
                worker_config,
                mailer,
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

    async fn patch(
        &self,
        path: &str,
        host: &str,
        cookie: Option<&str>,
        body: serde_json::Value,
    ) -> reqwest::Response {
        let mut request = self
            .client
            .patch(format!("{}{path}", self.base))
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
        self.account_cookie_named(email, "Member", quota).await
    }

    async fn account_cookie_named(
        &self,
        email: &str,
        display_name: &str,
        quota: u32,
    ) -> (HostAccount, String) {
        let account = self
            ._running
            .hosting
            .store
            .create_account(email, display_name, "unused-password-hash", false, quota)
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

    async fn redeem_account(&self, root_cookie: &str, email: &str, quota: u32) -> (Value, String) {
        let created = self.create_invitation(root_cookie, quota).await;
        let redeemed = self
            .post(
                "/api/host/invitations/redeem",
                DOMAIN,
                None,
                json!({
                    "token": invitation_token(&created),
                    "email": email,
                    "display_name": "Member",
                    "password": "correct horse battery",
                }),
            )
            .await;
        assert_eq!(redeemed.status(), StatusCode::OK);
        let cookie = session_cookie(&redeemed, "__Host-neha_host");
        let account = redeemed.json::<Value>().await.expect("an Account");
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
        let space = self.create_space(root_cookie, name).await;
        let id = space["id"].as_str().expect("an id");
        let address = space["address"].as_str().expect("an address");
        self.enter_space(root_cookie, id, address).await
    }

    async fn create_space(&self, root_cookie: &str, name: &str) -> Value {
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
        created["space"].clone()
    }

    async fn create_space_with_address(
        &self,
        root_cookie: &str,
        name: &str,
        address: &str,
    ) -> reqwest::Response {
        self.post(
            "/api/host/spaces",
            DOMAIN,
            Some(root_cookie),
            json!({"name": name, "address": address}),
        )
        .await
    }

    async fn delete_space(&self, root_cookie: &str, id: &str, name: &str) -> reqwest::Response {
        self.post(
            &format!("/api/host/spaces/{id}/delete"),
            DOMAIN,
            Some(root_cookie),
            json!({"name": name}),
        )
        .await
    }

    async fn set_space_deleted_at(&self, id: &str, deleted_at: i64) {
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(self._directory.path().join("host/host.db"));
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("the host database");
        sqlx::query("UPDATE spaces SET deleted_at = ? WHERE id = ?")
            .bind(deleted_at)
            .bind(id)
            .execute(&pool)
            .await
            .expect("the aged deletion");
        pool.close().await;
    }

    async fn enter_space(&self, root_cookie: &str, id: &str, address: &str) -> (String, String) {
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
        self.exchange_handoff(&handoff, address).await
    }

    async fn exchange_handoff(&self, handoff: &reqwest::Url, address: &str) -> (String, String) {
        let code = handoff
            .query_pairs()
            .find(|(name, _)| name == "code")
            .map(|(_, value)| value.into_owned())
            .expect("a code");
        let host = format!("{address}.{DOMAIN}");
        let auth = self.get(&format!("/__auth?code={code}"), &host, None).await;
        assert!(
            auth.status().is_redirection(),
            "the handoff did not redirect: {} {:?}",
            auth.status(),
            auth.headers()
        );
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
            .unwrap_or_else(|| {
                panic!(
                    "a Space cookie; location={:?}",
                    auth.headers().get(reqwest::header::LOCATION)
                )
            });
        let cookie = session_cookie(&auth, &cookie_name);
        (host, cookie)
    }

    async fn create_space_invitation(&self, cookie: &str, space_id: &str) -> Value {
        let created = self
            .post(
                &format!("/api/host/spaces/{space_id}/invitations"),
                DOMAIN,
                Some(cookie),
                json!({}),
            )
            .await;
        assert_eq!(created.status(), StatusCode::OK);
        created.json::<Value>().await.expect("a Space invitation")
    }

    async fn list_space_invitations(
        &self,
        cookie: Option<&str>,
        space_id: &str,
    ) -> reqwest::Response {
        self.get(
            &format!("/api/host/spaces/{space_id}/space-invitations"),
            DOMAIN,
            cookie,
        )
        .await
    }

    async fn revoke_space_invitation(
        &self,
        cookie: &str,
        space_id: &str,
        invitation_id: &str,
    ) -> reqwest::Response {
        self.post(
            &format!("/api/host/spaces/{space_id}/space-invitations/{invitation_id}/revoke"),
            DOMAIN,
            Some(cookie),
            json!({}),
        )
        .await
    }

    async fn lookup_space_invitation(&self, token: &str) -> reqwest::Response {
        self.post(
            "/api/host/space-invitations/lookup",
            DOMAIN,
            None,
            json!({"token": token}),
        )
        .await
    }

    async fn verify_space_invitation(&self, token: &str, email: &str) -> reqwest::Response {
        self.post(
            "/api/host/space-invitations/verify",
            DOMAIN,
            None,
            json!({"token": token, "email": email}),
        )
        .await
    }

    async fn register_space_invitation(
        &self,
        token: &str,
        email: &str,
        display_name: &str,
        password: &str,
        code: Option<&str>,
        local_name: Option<&str>,
    ) -> reqwest::Response {
        let mut body = json!({
            "token": token,
            "email": email,
            "display_name": display_name,
            "password": password,
        });
        if let Some(code) = code {
            body["code"] = json!(code);
        }
        if let Some(local_name) = local_name {
            body["local_name"] = json!(local_name);
        }
        self.post("/api/host/space-invitations/register", DOMAIN, None, body)
            .await
    }

    async fn accept_space_invitation(&self, cookie: &str, token: &str) -> reqwest::Response {
        self.accept_space_invitation_named(cookie, token, None)
            .await
    }

    async fn accept_space_invitation_named(
        &self,
        cookie: &str,
        token: &str,
        display_name: Option<&str>,
    ) -> reqwest::Response {
        let mut body = json!({"token": token});
        if let Some(display_name) = display_name {
            body["display_name"] = json!(display_name);
        }
        self.post(
            "/api/host/space-invitations/accept",
            DOMAIN,
            Some(cookie),
            body,
        )
        .await
    }

    async fn list_space_members(&self, cookie: &str, space_id: &str) -> reqwest::Response {
        self.get(
            &format!("/api/host/spaces/{space_id}/members"),
            DOMAIN,
            Some(cookie),
        )
        .await
    }

    async fn remove_space_member(
        &self,
        cookie: &str,
        space_id: &str,
        account_id: Id,
    ) -> reqwest::Response {
        self.post(
            &format!("/api/host/spaces/{space_id}/members/{account_id}/remove"),
            DOMAIN,
            Some(cookie),
            json!({}),
        )
        .await
    }
}

type SpaceSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn next_space_frame(socket: &mut SpaceSocket) -> ServerFrame {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("a Space frame within ten seconds")
            .expect("the Space socket stays open")
            .expect("a WebSocket frame");
        let Message::Text(text) = message else {
            continue;
        };
        return serde_json::from_str(text.as_str()).expect("a Space frame");
    }
}

async fn authenticated_space_socket(fixture: &Fixture, host: &str, cookie: &str) -> SpaceSocket {
    let socket_url = format!(
        "{}/api/socket",
        fixture.base.replacen("http://", "ws://", 1)
    );
    let mut request = socket_url
        .into_client_request()
        .expect("a Space socket request");
    request
        .headers_mut()
        .insert("host", host.parse().expect("the Space host"));
    request
        .headers_mut()
        .insert("cookie", cookie.parse().expect("the Space session"));
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("a Space socket");
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            })
            .expect("a hello frame")
            .into(),
        ))
        .await
        .expect("the hello");
    assert_eq!(
        next_space_frame(&mut socket).await,
        ServerFrame::Hello {
            version: PROTOCOL_VERSION,
            capabilities: Vec::new(),
            release: Some(CLIENT_RELEASE.to_owned()),
        }
    );
    socket
}

async fn assert_space_session_revoked(socket: &mut SpaceSocket) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Some(Ok(frame)) = socket.next().await else {
                return;
            };
            let Message::Text(text) = frame else {
                continue;
            };
            let Ok(frame) = serde_json::from_str::<ServerFrame>(text.as_str()) else {
                continue;
            };
            if matches!(
                frame,
                ServerFrame::Error {
                    id: None,
                    code: ErrorCode::Unauthorized,
                    ..
                }
            ) {
                return;
            }
        }
    })
    .await
    .expect("the leave closes the Member's socket");
}

fn running_run(bot: Id, run_id: Id) -> crate::state::RunView {
    crate::state::RunView {
        id: run_id,
        chat: Id::new(),
        bot,
        acting: Id::new(),
        command: Id::new(),
        settles_command: false,
        allow_silent: false,
        origin: neha::record::RunOrigin::User,
        standing_work: None,
        quiet: false,
        standing_command: None,
        standing_interval: None,
        standing_generation: None,
        standing_scheduled_at: None,
        standing_manual: false,
        standing_instruction: None,
        session_time_zone: None,
        budget_deadline: None,
        message: Id::new(),
        seq: Seq::from_i64(1).expect("a run cursor"),
        started: Some(Seq::from_i64(2).expect("a start cursor")),
        started_at: Some(neha::time::Timestamp::now()),
        status: crate::state::RunStatus::Running,
        reply: None,
        usage: None,
        usage_seq: Seq::ZERO,
        error: None,
        approval: None,
        vault_request: None,
        question: None,
        cwd: None,
        cwd_writable: false,
        once_grant: None,
        computer: None,
        access: None,
        steps: Vec::new(),
        actions: Vec::new(),
        plan: Vec::new(),
        waiting: None,
    }
}

#[derive(Clone, Debug)]
struct RecordedMail {
    body: Value,
    authorization: Option<String>,
}

struct MailServer {
    calls: Arc<Mutex<Vec<RecordedMail>>>,
    task: tokio::task::JoinHandle<()>,
    url: String,
}

impl MailServer {
    async fn start() -> Self {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&calls);
        let router = Router::new().route(
            "/mail",
            post(
                move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let recorded = Arc::clone(&recorded);
                    async move {
                        recorded.lock().unwrap().push(RecordedMail {
                            body,
                            authorization: headers
                                .get(reqwest::header::AUTHORIZATION)
                                .and_then(|value| value.to_str().ok())
                                .map(str::to_owned),
                        });
                        StatusCode::NO_CONTENT
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a mail gateway listener");
        let address = listener.local_addr().expect("a mail gateway address");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            calls,
            task,
            url: format!("http://{address}/mail"),
        }
    }

    fn url(&self) -> &str {
        &self.url
    }

    fn messages(&self) -> Vec<RecordedMail> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for MailServer {
    fn drop(&mut self) {
        self.task.abort();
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

fn space_invitation_token(created: &Value) -> String {
    let url = reqwest::Url::parse(created["url"].as_str().expect("an invitation URL"))
        .expect("an invitation URL");
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some(DOMAIN));
    assert_eq!(url.path(), "/space-invite");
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

fn email_code(mail: &RecordedMail) -> String {
    email_code_text(mail.body["text"].as_str().expect("the message text"))
}

fn email_code_text(text: &str) -> String {
    text.split_whitespace()
        .find(|word| word.len() == 6 && word.bytes().all(|byte| byte.is_ascii_digit()))
        .expect("a six-digit code")
        .to_owned()
}

fn different_email_code(code: &str) -> String {
    let number: u32 = code.parse().expect("a numeric code");
    format!("{:06}", (number + 1) % 1_000_000)
}

async fn wait_for_recorded<T: Clone>(count: usize, read: impl Fn() -> Vec<T>) -> Vec<T> {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let records = read();
            if records.len() >= count {
                return records;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the asynchronous mail request completed")
}

async fn wait_for_messages(mail: &MailServer, count: usize) -> Vec<RecordedMail> {
    wait_for_recorded(count, || mail.messages()).await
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
    assert_eq!(account["email_verified"], json!(false));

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
async fn an_existing_account_accepts_a_space_invitation_and_becomes_a_member() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let space = fixture.create_space(&root_cookie, "Shared Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let private = fixture.create_space(&root_cookie, "Owner Only").await;
    let private_id = private["id"].as_str().expect("another Space id");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let owner_key: Id = owner["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .unwrap();

    let first = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let second = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let invitation = &first["invitation"];
    assert_eq!(invitation["space_id"], space_id);
    assert_eq!(invitation["created_by"], owner["id"]);
    assert_eq!(invitation["used_at"], Value::Null);
    assert_eq!(invitation["used_by"], Value::Null);
    assert!(invitation.get("token").is_none());
    assert_eq!(
        invitation["expires_at"].as_i64().unwrap() - invitation["created_at"].as_i64().unwrap(),
        7 * 24 * 60 * 60 * 1_000_000
    );
    let token = space_invitation_token(&first);
    assert_ne!(token, space_invitation_token(&second));

    let lookup = fixture.lookup_space_invitation(&token).await;
    assert_eq!(lookup.status(), StatusCode::OK);
    assert_eq!(
        lookup.json::<Value>().await.expect("the invitation lookup"),
        json!({
            "space_name": "Shared Work",
            "space_address": address,
            "inviter": "Owner",
            "role": "member",
        })
    );

    let (member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    assert_eq!(
        fixture.lookup_space_invitation(&token).await.status(),
        StatusCode::NOT_FOUND
    );
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    assert_eq!(
        handoff.host_str(),
        Some(format!("{address}.{DOMAIN}").as_str())
    );
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(space_me.status(), StatusCode::OK);
    let space_me = space_me
        .json::<Value>()
        .await
        .expect("the Space Membership");
    assert!(space_me["id"].is_string());
    assert_eq!(space_me["display_name"], json!("Member"));
    assert_eq!(space_me["is_admin"], json!(false));
    assert_eq!(space_me["role"], json!("member"));
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, owner_key)
            .await
            .expect("the Owner Membership")
            .as_deref(),
        Some("owner")
    );
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the Account's Spaces");
    let spaces = listed["spaces"].as_array().expect("Spaces");
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0]["id"], space_id);
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{private_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let retry = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(retry.status(), StatusCode::OK);
    assert!(retry.json::<Value>().await.expect("the retry")["url"].is_string());
    let (_, other_cookie) = fixture
        .account_cookie_named("other@example.com", "Other", 1)
        .await;
    let reused = fixture.accept_space_invitation(&other_cookie, &token).await;
    assert_eq!(reused.status(), StatusCode::BAD_REQUEST);

    // An existing Member does not consume a fresh invitation, so another
    // Account can still use it.
    let pending_token = space_invitation_token(&second);
    let already_member = fixture
        .accept_space_invitation(&member_cookie, &pending_token)
        .await;
    assert_eq!(already_member.status(), StatusCode::OK);
    let other_accepted = fixture
        .accept_space_invitation(&other_cookie, &pending_token)
        .await;
    assert_eq!(other_accepted.status(), StatusCode::OK);
    let member_after = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member after joining");
    assert_eq!(member_after["space_quota"], json!(1));
    let owner_after = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner after inviting");
    assert_eq!(owner_after["space_quota"], json!(3));

    let logout = fixture
        .client
        .post(format!("{}/api/logout", fixture.base))
        .header(reqwest::header::HOST, &space_host)
        .header(reqwest::header::ORIGIN, format!("https://{space_host}"))
        .header(reqwest::header::COOKIE, &space_cookie)
        .json(&json!({"all": true}))
        .send()
        .await
        .expect("the Space logout");
    assert_eq!(logout.status(), StatusCode::OK);
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_space_invitation_can_retry_with_another_display_name() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Shared Names").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);
    let (first, first_cookie) = fixture.account_cookie("first@example.com", 1).await;
    let (second, second_cookie) = fixture.account_cookie("second@example.com", 1).await;

    let too_long = "x".repeat(65);
    for invalid in ["", "   ", too_long.as_str()] {
        let rejected = fixture
            .accept_space_invitation_named(&first_cookie, &token, Some(invalid))
            .await;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            fixture
                ._running
                .hosting
                .store()
                .space_membership(space_key, first.id)
                .await
                .expect("the Membership"),
            None,
            "an invalid display name must not consume the invitation"
        );
    }

    let accepted = fixture.accept_space_invitation(&first_cookie, &token).await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the first handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (first_host, first_space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let first_me = fixture
        .get("/api/me", &first_host, Some(&first_space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the first Space Member");
    assert_eq!(first_me["display_name"], json!("Member"));

    let second_invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let second_token = space_invitation_token(&second_invitation);
    let conflict = fixture
        .accept_space_invitation(&second_cookie, &second_token)
        .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert_eq!(
        conflict.json::<Value>().await.expect("the name conflict"),
        json!({
            "code": "name_taken",
            "message": "choose another name for this Space",
        })
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, second.id)
            .await
            .expect("the committed Membership")
            .as_deref(),
        Some("member")
    );

    let retried = fixture
        .accept_space_invitation_named(&second_cookie, &second_token, Some("  Second Member  "))
        .await;
    assert_eq!(retried.status(), StatusCode::OK);
    let retried = retried.json::<Value>().await.expect("the retried handoff");
    let handoff = reqwest::Url::parse(retried["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (second_host, second_space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let second_me = fixture
        .get("/api/me", &second_host, Some(&second_space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the second Space Member");
    assert_eq!(second_me["display_name"], json!("Second Member"));
    assert_eq!(second_me["role"], json!("member"));

    let host_me = fixture
        .get("/api/host/me", DOMAIN, Some(&second_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Host Account");
    assert_eq!(host_me["display_name"], json!("Member"));
}

#[tokio::test]
async fn delegated_member_provisioning_is_idempotent_and_repairs_a_missing_join() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Host Owner");
    let owner_id: Id = owner["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    let space = fixture.create_space(&root_cookie, "Provisioning").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    fixture.enter_space(&root_cookie, space_id, address).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let server = &runtime.server;
    let owner_subject = fixture._running.hosting.subject(space_key, owner_id);
    let local_owner = server
        .identity
        .delegated_account(crate::server::DELEGATED_ISSUER, &owner_subject)
        .await
        .expect("the delegated Owner")
        .expect("the Owner Membership");
    let owner_joins = join_count(server, local_owner.id).await;
    assert_eq!(owner_joins, 1);
    let owner_again = server
        .provision_delegated_owner(&owner_subject, "Owner")
        .await
        .expect("the repeated Owner provision");
    assert_eq!(owner_again.id, local_owner.id);
    assert_eq!(join_count(server, local_owner.id).await, owner_joins);

    let accounts_before = server.identity.account_ids().await.expect("the Accounts");
    let (first, second) = tokio::join!(
        server.provision_delegated_member("concurrent-subject", "Concurrent Member"),
        server.provision_delegated_member("concurrent-subject", "Concurrent Member"),
    );
    let first = first.expect("the first provision");
    let second = second.expect("the second provision");
    assert_eq!(first.id, second.id);
    assert_eq!(
        server
            .identity
            .account_ids()
            .await
            .expect("the Accounts")
            .len(),
        accounts_before.len() + 1
    );
    assert_eq!(join_count(server, first.id).await, 1);
    assert_eq!(
        server
            .state
            .lock()
            .expect("the Space state")
            .user_order
            .iter()
            .filter(|user| **user == first.id)
            .count(),
        1
    );

    let interrupted = server
        .identity
        .create_delegated_account(
            crate::server::DELEGATED_ISSUER,
            "interrupted-subject",
            "Interrupted Member",
            neha::role::Role::Member,
        )
        .await
        .expect("the identity created before an interrupted join");
    assert!(
        !server
            .state
            .lock()
            .expect("the Space state")
            .users
            .contains_key(&interrupted.id)
    );
    assert_eq!(join_count(server, interrupted.id).await, 0);

    let repaired = server
        .provision_delegated_member("interrupted-subject", "Interrupted Member")
        .await
        .expect("the repaired provision");
    assert_eq!(repaired.id, interrupted.id);
    assert!(
        server
            .state
            .lock()
            .expect("the Space state")
            .users
            .contains_key(&interrupted.id)
    );
    assert_eq!(join_count(server, interrupted.id).await, 1);
    let retried = server
        .provision_delegated_member("interrupted-subject", "Interrupted Member")
        .await
        .expect("the repeated repaired provision");
    assert_eq!(retried.id, interrupted.id);
    assert_eq!(join_count(server, interrupted.id).await, 1);
}

async fn join_count(server: &crate::server::SpaceServer, account: Id) -> usize {
    server
        .store
        .events_from(Seq::ZERO, 1000)
        .await
        .expect("the Space record")
        .events
        .iter()
        .filter(|event| {
            event.kind == EventKind::UserJoined
                && matches!(event.author, Author::User(author) if author == account)
        })
        .count()
}

#[tokio::test]
async fn delegated_space_settings_include_hosting_and_keep_general_updates() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Settings").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let _ = fixture.enter_space(&root_cookie, space_id, address).await;

    let (member, member_cookie) = fixture
        .account_cookie_named("settings-member@example.com", "Settings Member", 1)
        .await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the Member handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let _ = fixture.exchange_handoff(&handoff, address).await;

    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let server = &runtime.server;
    let owner_local = server
        .identity
        .owner_account()
        .await
        .expect("the Owner identity")
        .expect("the local Owner");
    let subject = fixture._running.hosting.subject(space_key, member.id);
    let member_local = server
        .identity
        .delegated_account(crate::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Member identity")
        .expect("the local Member");
    assert!(owner_local.owns());
    assert_eq!(member_local.role, neha::role::Role::Member);

    let assert_settings = |settings: &Value, welcome_bot: bool, standing_work_paused: bool| {
        assert_eq!(settings["welcome_bot"], welcome_bot);
        assert_eq!(settings["standing_work_paused"], standing_work_paused);
        assert_eq!(settings["hosted"], true);
        assert_eq!(settings["your_spaces_url"], ORIGIN);
    };
    let owner_settings = execute_test_command(server, &owner_local, CommandCall::SpaceSettings)
        .await
        .expect("the Owner settings");
    let member_settings = execute_test_command(server, &member_local, CommandCall::SpaceSettings)
        .await
        .expect("the Member settings");
    assert_settings(&owner_settings, true, false);
    assert_settings(&member_settings, true, false);

    execute_test_command(
        server,
        &owner_local,
        CommandCall::SpaceUpdate {
            welcome_bot: false,
            standing_work_paused: true,
        },
    )
    .await
    .expect("the delegated General update");
    let owner_after = execute_test_command(server, &owner_local, CommandCall::SpaceSettings)
        .await
        .expect("the Owner settings after the update");
    let member_after = execute_test_command(server, &member_local, CommandCall::SpaceSettings)
        .await
        .expect("the Member settings after the update");
    assert_settings(&owner_after, false, true);
    assert_settings(&member_after, false, true);
}

#[tokio::test]
async fn delegated_spaces_apply_role_and_ownership_and_sync_host_directory() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Authority").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("socket-member@example.com", 1).await;
    let (third, third_cookie) = fixture
        .account_cookie_named("socket-third@example.com", "Socket Third", 1)
        .await;
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the Member handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, address).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let server = Arc::clone(&runtime.server);
    let owner_local = server
        .identity
        .owner_account()
        .await
        .expect("the Owner identity")
        .expect("the local Owner");
    let subject = fixture._running.hosting.subject(space_key, member.id);
    let member_local = server
        .identity
        .delegated_account(crate::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Member identity")
        .expect("the local Member");

    execute_test_command(
        &server,
        &owner_local,
        CommandCall::UserSetRole {
            user: member_local.id,
            role: neha::role::Role::Admin,
        },
    )
    .await
    .expect("the delegated role change");
    let members = fixture
        .get(
            &format!("/api/host/spaces/{space_id}/members"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(members.status(), StatusCode::OK);
    let members = members.json::<Value>().await.expect("the Member directory");
    let member_row = members["members"]
        .as_array()
        .expect("Member rows")
        .iter()
        .find(|row| row["account_id"] == json!(member.id.to_string()))
        .expect("the promoted Member");
    assert_eq!(member_row["role"], json!("admin"));
    let invited = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/invitations"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    let invited_status = invited.status();
    let invited_body = invited.text().await.expect("the invitation answer");
    assert_eq!(
        invited_status,
        StatusCode::OK,
        "an Admin may invite a Member: {invited_body}"
    );
    let third_invitation = fixture
        .create_space_invitation(&member_cookie, space_id)
        .await;
    let third_token = space_invitation_token(&third_invitation);
    let third_accepted = fixture
        .accept_space_invitation(&third_cookie, &third_token)
        .await;
    let third_status = third_accepted.status();
    let third_body = third_accepted.text().await.expect("the third answer");
    assert_eq!(third_status, StatusCode::OK, "{third_body}");
    let third_accepted: Value = serde_json::from_str(&third_body).expect("the third handoff");
    let third_handoff = reqwest::Url::parse(third_accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (_third_host, _third_space_cookie) =
        fixture.exchange_handoff(&third_handoff, address).await;
    let third_subject = fixture._running.hosting.subject(space_key, third.id);
    let third_local = server
        .identity
        .delegated_account(crate::server::DELEGATED_ISSUER, &third_subject)
        .await
        .expect("the third identity")
        .expect("the local third Member");

    execute_test_command(
        &server,
        &owner_local,
        CommandCall::UserTransfer {
            user: member_local.id,
        },
    )
    .await
    .expect("the delegated ownership transfer");
    // The Your Spaces list is the first host read: it must reconcile before
    // authorizing anything else.
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    assert!(
        listed
            .json::<Value>()
            .await
            .expect("the new Owner's Spaces")["spaces"]
            .as_array()
            .expect("Spaces")
            .iter()
            .any(|entry| entry["id"] == json!(space_id))
    );
    let members = fixture
        .get(
            &format!("/api/host/spaces/{space_id}/members"),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(members.status(), StatusCode::OK);
    let stored = fixture
        ._running
        .hosting
        .store()
        .space(space_key)
        .await
        .expect("the host Space")
        .expect("the Space row");
    assert_eq!(stored.owner_account_id, member.id);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_role(space_key, member.id)
            .await
            .expect("the new Owner role"),
        Some("owner".to_owned())
    );
    execute_test_command(
        &server,
        &member_local,
        CommandCall::UserSetRole {
            user: third_local.id,
            role: neha::role::Role::Admin,
        },
    )
    .await
    .expect("the new Owner promotes the third Admin");
    let forbidden = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/members/{}/remove", third.id),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(
        forbidden.status(),
        StatusCode::FORBIDDEN,
        "an Admin cannot remove another Admin"
    );
    let removed = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/members/{}/remove", third.id),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);

    let reinvited = fixture
        .create_space_invitation(&member_cookie, space_id)
        .await;
    let rejoin_token = space_invitation_token(&reinvited);
    let rejoined = fixture
        .accept_space_invitation(&third_cookie, &rejoin_token)
        .await;
    assert_eq!(rejoined.status(), StatusCode::OK);
    let rejoined = rejoined.json::<Value>().await.expect("the rejoin handoff");
    let rejoin_handoff = reqwest::Url::parse(rejoined["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (rejoin_host, rejoin_cookie) = fixture.exchange_handoff(&rejoin_handoff, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &rejoin_host, Some(&rejoin_cookie))
            .await
            .json::<Value>()
            .await
            .expect("the rejoined Member")["role"],
        json!("member")
    );

    let old_owner_delete = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/delete"),
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Authority"}),
        )
        .await;
    assert!(
        old_owner_delete.status().is_client_error(),
        "the previous Owner cannot delete after transfer"
    );
}

#[tokio::test]
async fn space_invitations_enforce_ownership_validity_and_space_status() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let space = fixture.create_space(&root_cookie, "Private Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let (member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let forbidden = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/invitations"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::NOT_FOUND);
    let anonymous = fixture
        .post(
            "/api/host/space-invitations/accept",
            DOMAIN,
            None,
            json!({"token": "invalid"}),
        )
        .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        fixture.lookup_space_invitation("invalid").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, "invalid")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let owner_key: Id = owner["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .unwrap();
    let (expired, _) = fixture
        ._running
        .hosting
        .store()
        .create_space_invitation(owner_key, space_key, Duration::ZERO)
        .await
        .expect("an expired invitation");
    assert_eq!(
        fixture.lookup_space_invitation(&expired).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &expired)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the Membership")
            .is_none()
    );

    let valid = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&valid);
    let disabled = fixture
        .patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    assert_eq!(
        fixture.lookup_space_invitation(&token).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &token)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{space_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the Membership")
            .is_none()
    );
    let member_after = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member");
    assert_eq!(member_after["space_quota"], json!(1));
    assert_eq!(member_after["id"], member.id.to_string());
}

#[tokio::test]
async fn space_invitation_list_is_owner_only_metadata_and_revoked_links_are_invalid() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"].as_str().unwrap().parse().unwrap();
    let space = fixture.create_space(&root_cookie, "Invitation List").await;
    let space_id = space["id"].as_str().unwrap();
    let space_key: Id = space_id.parse().unwrap();
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let pending = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let pending_token = space_invitation_token(&pending);
    let revoked = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let revoked_token = space_invitation_token(&revoked);
    let revoked_id = revoked["invitation"]["id"].as_str().unwrap();
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, revoked_id)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let (expired_token, _expired) = fixture
        ._running
        .hosting
        .store()
        .create_space_invitation(owner_id, space_key, Duration::ZERO)
        .await
        .expect("an expired invitation");
    let used = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let used_token = space_invitation_token(&used);
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &used_token)
            .await
            .status(),
        StatusCode::OK
    );

    let listed = fixture
        .list_space_invitations(Some(&root_cookie), space_id)
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the invitation list");
    let rows = listed["invitations"].as_array().expect("invitation rows");
    assert_eq!(rows.len(), 4);
    let mut statuses = rows
        .iter()
        .map(|row| row["status"].as_str().unwrap())
        .collect::<Vec<_>>();
    statuses.sort_unstable();
    assert_eq!(statuses, ["expired", "pending", "revoked", "used"]);
    for row in rows {
        let object = row.as_object().expect("an invitation object");
        assert_eq!(object.len(), 7, "{row}");
        for field in [
            "id",
            "created_by",
            "created_at",
            "expires_at",
            "used_at",
            "revoked_at",
            "status",
        ] {
            assert!(object.contains_key(field), "{row} lacks {field}");
        }
        assert_eq!(row["created_by"], owner_id.to_string());
        assert!(row["created_at"].as_i64().is_some());
        assert!(row["expires_at"].as_i64().is_some());
    }
    let serialized = listed.to_string();
    for token in [&pending_token, &revoked_token, &expired_token, &used_token] {
        assert!(
            !serialized.contains(token),
            "the list exposed a bearer token"
        );
    }
    assert!(!serialized.contains("token_hash"));
    assert!(!serialized.contains("secret"));
    assert_eq!(
        fixture
            .list_space_invitations(Some(&member_cookie), space_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .list_space_invitations(None, space_id)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .lookup_space_invitation(&revoked_token)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .live_space_invitation(&revoked_token)
            .await
            .expect("the live lookup")
            .is_none()
    );
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &revoked_token)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .verify_space_invitation(&revoked_token, "new@example.com")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .register_space_invitation(
                &revoked_token,
                "new@example.com",
                "New Member",
                "correct horse battery",
                None,
                None,
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .list_space_invitations(space_key)
            .await
            .expect("the stored list")
            .len(),
        4
    );
}

#[tokio::test]
async fn space_invitation_revoke_enforces_pending_state_ownership_and_origin() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"].as_str().unwrap().parse().unwrap();
    let space = fixture
        .create_space(&root_cookie, "Invitation Revoke")
        .await;
    let space_id = space["id"].as_str().unwrap();
    let space_key: Id = space_id.parse().unwrap();
    let (_member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let pending = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let pending_id = pending["invitation"]["id"].as_str().unwrap();
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, pending_id)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, pending_id)
            .await
            .status(),
        StatusCode::CONFLICT
    );

    let used = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let used_token = space_invitation_token(&used);
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &used_token)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .revoke_space_invitation(
                &root_cookie,
                space_id,
                used["invitation"]["id"].as_str().unwrap(),
            )
            .await
            .status(),
        StatusCode::CONFLICT
    );

    let (_expired_token, expired) = fixture
        ._running
        .hosting
        .store()
        .create_space_invitation(owner_id, space_key, Duration::ZERO)
        .await
        .expect("an expired invitation");
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, &expired.id.to_string())
            .await
            .status(),
        StatusCode::NO_CONTENT,
        "an expired unused invitation may be marked revoked"
    );

    let (_other_owner, other_cookie) = fixture.account_cookie("other@example.com", 1).await;
    let other_space = fixture.create_space(&other_cookie, "Other Space").await;
    let other_space_id = other_space["id"].as_str().unwrap();
    let other_invitation = fixture
        .create_space_invitation(&other_cookie, other_space_id)
        .await;
    let other_invitation_id = other_invitation["invitation"]["id"].as_str().unwrap();
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, other_invitation_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .list_space_invitations(Some(&other_cookie), space_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, &Id::new().to_string())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .revoke_space_invitation(&root_cookie, space_id, "not-an-id")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let foreign = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let foreign_id = foreign["invitation"]["id"].as_str().unwrap();
    let refused = fixture
        .client
        .post(format!(
            "{}/api/host/spaces/{space_id}/space-invitations/{foreign_id}/revoke",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://other.test")
        .header(reqwest::header::COOKIE, &root_cookie)
        .send()
        .await
        .expect("the foreign-origin response");
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space(space_key)
            .await
            .expect("the Space")
            .expect("the Space")
            .owner_account_id,
        owner_id
    );
}

#[tokio::test]
async fn a_space_invitation_can_retry_after_opening_the_space_fails() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Retry Work").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);
    let (member, member_cookie) = fixture.account_cookie("member@example.com", 1).await;

    let path = fixture._running.hosting.space_path(space_key);
    let backup = path.with_extension("backup");
    std::fs::rename(&path, &backup).expect("move the Space home aside");
    std::fs::write(&path, b"not a directory").expect("make the Space home unopenable");
    drop(
        fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .remove(&space_key),
    );

    let failed = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the committed Membership")
            .as_deref(),
        Some("member")
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .space_invitation_info(&token)
            .await
            .expect("the invitation")
            .expect("the consumed invitation")
            .3
    );

    std::fs::remove_file(&path).expect("remove the blocking file");
    std::fs::rename(&backup, &path).expect("restore the Space home");
    fixture
        ._running
        .hosting
        .retry_pending_member_cleanups()
        .await
        .expect("the background cleanup retry");
    let retried = fixture
        .accept_space_invitation(&member_cookie, &token)
        .await;
    assert_eq!(retried.status(), StatusCode::OK);
    let retried = retried.json::<Value>().await.expect("the retried handoff");
    let handoff = reqwest::Url::parse(retried["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<Value>().await.expect("the Space Member");
    assert_eq!(me["display_name"], json!("Member"));
    assert_eq!(me["role"], json!("member"));
}

#[tokio::test]
async fn self_test_space_invitation_registration_creates_an_account_without_a_code() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    let space = fixture
        .create_space(&root_cookie, "Invite Registration")
        .await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);

    let existing_verify = fixture
        .verify_space_invitation(&token, "OWNER@example.com")
        .await;
    assert_eq!(existing_verify.status(), StatusCode::CONFLICT);
    assert_eq!(
        existing_verify
            .json::<Value>()
            .await
            .expect("the existing email"),
        json!({
            "code": "account_exists",
            "message": "an Account already uses that email; sign in to accept the invitation",
        })
    );
    let existing_register = fixture
        .register_space_invitation(
            &token,
            "owner@example.com",
            "Owner Again",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(existing_register.status(), StatusCode::CONFLICT);
    assert_eq!(
        existing_register
            .json::<Value>()
            .await
            .expect("the existing Account")["code"],
        json!("account_exists")
    );

    let unknown = "x".repeat(43);
    assert_eq!(
        fixture
            .verify_space_invitation(&unknown, "new@example.com")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .register_space_invitation(
                &unknown,
                "new@example.com",
                "New Member",
                "correct horse battery",
                None,
                None,
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let (expired, _) = fixture
        ._running
        .hosting
        .store()
        .create_space_invitation(owner_id, space_key, Duration::ZERO)
        .await
        .expect("an expired invitation");
    assert_eq!(
        fixture
            .verify_space_invitation(&expired, "new@example.com")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .register_space_invitation(
                &expired,
                "new@example.com",
                "New Member",
                "correct horse battery",
                None,
                None,
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    for (display_name, password, local_name) in [
        ("", "correct horse battery", None),
        ("New Member", "short", None),
        ("New Member", "correct horse battery", Some("  ")),
    ] {
        let refused = fixture
            .register_space_invitation(
                &token,
                "new@example.com",
                display_name,
                password,
                None,
                local_name,
            )
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .all_accounts()
            .await
            .expect("the Accounts")
            .len(),
        1,
        "refused registrations must not create an Account"
    );
    assert!(
        !fixture
            ._running
            .hosting
            .store()
            .space_invitation_info(&token)
            .await
            .expect("the invitation")
            .expect("the invitation row")
            .3
    );

    let verified = fixture
        .verify_space_invitation(&token, "  New@Example.COM  ")
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified
            .json::<Value>()
            .await
            .expect("self-test verification"),
        json!({"verification_required": false})
    );
    let registered = fixture
        .register_space_invitation(
            &token,
            "  New@Example.COM  ",
            "  New Member  ",
            "correct horse battery",
            None,
            Some("  Space Member  "),
        )
        .await;
    assert_eq!(registered.status(), StatusCode::OK);
    let member_cookie = session_cookie(&registered, "__Host-neha_host");
    let registered = registered.json::<Value>().await.expect("the registration");
    let account = &registered["account"];
    assert_eq!(account["email"], json!("new@example.com"));
    assert_eq!(account["display_name"], json!("New Member"));
    assert_eq!(account["email_verified"], json!(false));
    assert_eq!(account["space_quota"], json!(0));
    assert_eq!(account["is_operator"], json!(false));
    let account_id: Id = account["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    let me = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the root Session");
    assert_eq!(me["id"], account["id"]);

    let handoff = reqwest::Url::parse(registered["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    assert_eq!(
        handoff.host_str(),
        Some(format!("{address}.{DOMAIN}").as_str())
    );
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Space Membership");
    assert_eq!(space_me["display_name"], json!("Space Member"));
    assert_eq!(space_me["role"], json!("member"));
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, account_id)
            .await
            .expect("the Membership")
            .as_deref(),
        Some("member")
    );
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Account's Spaces");
    assert_eq!(listed["spaces"].as_array().expect("Spaces").len(), 1);
    assert_eq!(listed["spaces"][0]["id"], space_id);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_invitation_used_by(&token)
            .await
            .expect("the invitation consumer"),
        Some(account_id)
    );
    let owner_after = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner after the join");
    assert_eq!(owner_after["space_quota"], json!(3));

    let replay = fixture
        .register_space_invitation(
            &token,
            "new@example.com",
            "New Member",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        fixture
            .register_space_invitation(
                &token,
                "another@example.com",
                "Another Member",
                "correct horse battery",
                None,
                None,
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fixture
            .verify_space_invitation(&token, "new@example.com")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn space_invitation_codes_are_attempt_limited_and_bound_to_one_invitation() {
    let mail = MailServer::start().await;
    let fixture = Fixture::start_with_mailer(Mailer {
        url: mail.url().to_owned(),
        token: None,
        from: "no-reply@neha.test".to_owned(),
    })
    .await;
    let root_cookie = fixture.set_up().await;
    let space = fixture
        .create_space(&root_cookie, "Verified Invitation")
        .await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let first = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let second = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let first_token = space_invitation_token(&first);
    let second_token = space_invitation_token(&second);

    let verified = fixture
        .verify_space_invitation(&first_token, "  Member@Example.COM  ")
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified.json::<Value>().await.expect("verification"),
        json!({"verification_required": true})
    );
    let messages = wait_for_messages(&mail, 1).await;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].body["to"], json!("member@example.com"));
    assert_eq!(messages[0].body["subject"], json!("Space invitation code"));
    assert!(
        messages[0].body["text"]
            .as_str()
            .expect("the message")
            .contains("5 minutes")
    );
    let first_code = email_code(&messages[0]);
    let wrong = different_email_code(&first_code);
    for _ in 0..5 {
        let refused = fixture
            .register_space_invitation(
                &first_token,
                "member@example.com",
                "Member",
                "correct horse battery",
                Some(&wrong),
                None,
            )
            .await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.json::<Value>().await.expect("the wrong code"),
            json!({
                "code": "invalid_email_code",
                "message": "the email code is not valid or has expired",
            })
        );
    }
    let locked = fixture
        .register_space_invitation(
            &first_token,
            "member@example.com",
            "Member",
            "correct horse battery",
            Some(&first_code),
            None,
        )
        .await;
    assert_eq!(locked.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .all_accounts()
            .await
            .expect("the Accounts")
            .len(),
        1
    );

    assert_eq!(
        fixture
            .verify_space_invitation(&first_token, "member@example.com")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .verify_space_invitation(&second_token, "member@example.com")
            .await
            .status(),
        StatusCode::OK
    );
    let messages = wait_for_messages(&mail, 3).await;
    let replacement = email_code(&messages[1]);
    let second_code = email_code(&messages[2]);
    let limited = fixture
        .verify_space_invitation(&first_token, "member@example.com")
        .await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        limited.json::<Value>().await.expect("the rate limit")["code"],
        json!("rate_limited")
    );
    assert_eq!(mail.messages().len(), 3);

    let wrong_invitation = fixture
        .register_space_invitation(
            &second_token,
            "member@example.com",
            "Member",
            "correct horse battery",
            Some(&replacement),
            None,
        )
        .await;
    assert_eq!(wrong_invitation.status(), StatusCode::BAD_REQUEST);
    let registered = fixture
        .register_space_invitation(
            &second_token,
            "MEMBER@example.com",
            "Mail Member",
            "correct horse battery",
            Some(&second_code),
            Some("Space Member"),
        )
        .await;
    assert_eq!(registered.status(), StatusCode::OK);
    let member_cookie = session_cookie(&registered, "__Host-neha_host");
    let registered = registered.json::<Value>().await.expect("the registration");
    let account = &registered["account"];
    assert_eq!(account["email"], json!("member@example.com"));
    assert_eq!(account["email_verified"], json!(true));
    assert_eq!(account["space_quota"], json!(0));
    let account_id: Id = account["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert!(
        !fixture
            ._running
            .hosting
            .store()
            .space_invitation_info(&first_token)
            .await
            .expect("the first invitation")
            .expect("the first invitation row")
            .3
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_invitation_used_by(&second_token)
            .await
            .expect("the second invitation consumer"),
        Some(account_id)
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, account_id)
            .await
            .expect("the Membership")
            .as_deref(),
        Some("member")
    );
    let handoff = reqwest::Url::parse(registered["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Space Membership");
    assert_eq!(space_me["display_name"], json!("Space Member"));
    assert_eq!(space_me["role"], json!("member"));
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Account's Spaces");
    assert_eq!(listed["spaces"].as_array().expect("Spaces").len(), 1);
    assert_eq!(listed["spaces"][0]["id"], space_id);
}

#[tokio::test]
async fn a_space_invitation_name_conflict_keeps_the_session_and_retries_acceptance() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Name Conflict").await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);

    let conflict = fixture
        .register_space_invitation(
            &token,
            "new@example.com",
            "New Member",
            "correct horse battery",
            None,
            Some("Owner"),
        )
        .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert!(
        conflict
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .is_some(),
        "the committed root Session must be returned with the name conflict"
    );
    let member_cookie = session_cookie(&conflict, "__Host-neha_host");
    let conflict = conflict.json::<Value>().await.expect("the name conflict");
    assert_eq!(conflict["code"], json!("name_taken"));
    assert_eq!(
        conflict["message"],
        json!("choose another name for this Space")
    );
    assert_eq!(conflict["account"]["email"], json!("new@example.com"));
    assert_eq!(conflict["account"]["space_quota"], json!(0));
    let signed_in = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await;
    assert_eq!(signed_in.status(), StatusCode::OK);
    let signed_in = signed_in
        .json::<Value>()
        .await
        .expect("the signed-in Account");
    assert_eq!(signed_in["email"], json!("new@example.com"));
    assert_eq!(signed_in["space_quota"], json!(0));
    let (account, _) = fixture
        ._running
        .hosting
        .store()
        .account_by_email("new@example.com")
        .await
        .expect("the committed Account")
        .expect("the Account");
    assert_eq!(account.space_quota, 0);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .session_ids(account.id)
            .await
            .expect("the root Sessions")
            .len(),
        1
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, account.id)
            .await
            .expect("the committed Membership")
            .as_deref(),
        Some("member")
    );
    let replay = fixture
        .register_space_invitation(
            &token,
            "new@example.com",
            "New Member",
            "correct horse battery",
            None,
            Some("Another Name"),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);

    let accepted = fixture
        .accept_space_invitation_named(&member_cookie, &token, Some("  Another Name  "))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the retried handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the repaired Space Membership");
    assert_eq!(space_me["display_name"], json!("Another Name"));
    assert_eq!(space_me["role"], json!("member"));
}

#[tokio::test]
async fn a_space_invitation_registration_recovers_after_the_space_fails_to_open() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture
        .create_space(&root_cookie, "Interrupted Registration")
        .await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);
    let path = fixture._running.hosting.space_path(space_key);
    let backup = path.with_extension("backup");
    std::fs::rename(&path, &backup).expect("move the Space home aside");
    std::fs::write(&path, b"not a directory").expect("make the Space home unopenable");
    drop(
        fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .remove(&space_key),
    );

    let failed = fixture
        .register_space_invitation(
            &token,
            "recover@example.com",
            "Recovered Member",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let (account, _) = fixture
        ._running
        .hosting
        .store()
        .account_by_email("recover@example.com")
        .await
        .expect("the committed Account")
        .expect("the Account");
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .session_ids(account.id)
            .await
            .expect("the committed root Session")
            .len(),
        1
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, account.id)
            .await
            .expect("the committed Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_invitation_used_by(&token)
            .await
            .expect("the consumed invitation"),
        Some(account.id)
    );
    let replay = fixture
        .register_space_invitation(
            &token,
            "recover@example.com",
            "Recovered Member",
            "correct horse battery",
            None,
            None,
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);

    std::fs::remove_file(&path).expect("remove the blocking file");
    std::fs::rename(&backup, &path).expect("restore the Space home");
    let login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({"email": "recover@example.com", "password": "correct horse battery"}),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let member_cookie = session_cookie(&login, "__Host-neha_host");
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Account's Spaces");
    assert_eq!(listed["spaces"].as_array().expect("Spaces").len(), 1);
    assert_eq!(listed["spaces"][0]["id"], space_id);
    let (space_host, space_cookie) = fixture.enter_space(&member_cookie, space_id, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the repaired Space Membership");
    assert_eq!(space_me["display_name"], json!("Recovered Member"));
    assert_eq!(space_me["role"], json!("member"));
}

#[tokio::test]
async fn concurrent_space_invitation_registrations_admit_only_one_account() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture
        .create_space(&root_cookie, "Concurrent Registration")
        .await;
    let space_id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_key: Id = space_id.parse().expect("a Space identifier");
    let created = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let token = space_invitation_token(&created);

    let (first, second) = tokio::join!(
        fixture.register_space_invitation(
            &token,
            "first@example.com",
            "First Member",
            "correct horse battery",
            None,
            None,
        ),
        fixture.register_space_invitation(
            &token,
            "second@example.com",
            "Second Member",
            "correct horse battery",
            None,
            None,
        ),
    );
    let (winner, loser) = match (first.status(), second.status()) {
        (StatusCode::OK, StatusCode::BAD_REQUEST) => (first, second),
        (StatusCode::BAD_REQUEST, StatusCode::OK) => (second, first),
        (first, second) => panic!("one registration must win, got {first} and {second}"),
    };
    let member_cookie = session_cookie(&winner, "__Host-neha_host");
    let winner = winner
        .json::<Value>()
        .await
        .expect("the winning registration");
    let account = &winner["account"];
    let account_id: Id = account["id"]
        .as_str()
        .expect("an Account id")
        .parse()
        .expect("an Account identifier");
    assert_eq!(
        loser
            .json::<Value>()
            .await
            .expect("the losing registration")["code"],
        json!("invalid_argument")
    );
    let loser_email = if account["email"] == json!("first@example.com") {
        "second@example.com"
    } else {
        "first@example.com"
    };
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .all_accounts()
            .await
            .expect("the Accounts")
            .len(),
        2
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .account_by_email(loser_email)
            .await
            .expect("the losing Account lookup")
            .is_none()
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, account_id)
            .await
            .expect("the winning Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .session_ids(account_id)
            .await
            .expect("the winning root Session")
            .len(),
        1
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_invitation_used_by(&token)
            .await
            .expect("the invitation consumer"),
        Some(account_id)
    );
    let handoff =
        reqwest::Url::parse(winner["url"].as_str().expect("a handoff URL")).expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let space_me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the winning Space Membership");
    assert_eq!(space_me["role"], json!("member"));
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::OK
    );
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
async fn self_test_mode_skips_email_codes_and_reports_reset_unavailable() {
    let fixture = Fixture::start().await;
    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(config["email_verification"], json!(false));

    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;
    let verified = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&created),
                "email": "member@example.com",
            }),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified.json::<Value>().await.expect("verification"),
        json!({"verification_required": false})
    );

    let requested = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    assert_eq!(requested.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        requested.json::<Value>().await.expect("the reset request"),
        json!({
            "code": "unavailable",
            "message": "email delivery is not configured",
        })
    );
    let reset = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            None,
            json!({
                "email": "owner@example.com",
                "code": "123456",
                "password": "a replacement password",
            }),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::SERVICE_UNAVAILABLE);

    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&created),
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
}

#[tokio::test]
async fn invitation_email_codes_are_checked_once_and_bound_to_the_address() {
    let mail = MailServer::start().await;
    let fixture = Fixture::start_with_mailer(Mailer {
        url: mail.url().to_owned(),
        token: Some("mail-token".to_owned()),
        from: "Neha <no-reply@neha.test>".to_owned(),
    })
    .await;
    let config = fixture
        .get("/api/host/config", DOMAIN, None)
        .await
        .json::<Value>()
        .await
        .expect("config");
    assert_eq!(config["email_verification"], json!(true));
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;
    let token = invitation_token(&created);
    let verified = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "  Member@Example.COM  ",
            }),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified.json::<Value>().await.expect("verification"),
        json!({"verification_required": true})
    );
    let messages = wait_for_messages(&mail, 1).await;
    assert_eq!(messages.len(), 1);
    let message = &messages[0];
    assert_eq!(message.authorization.as_deref(), Some("Bearer mail-token"));
    assert_eq!(message.body["from"], json!("Neha <no-reply@neha.test>"));
    assert_eq!(message.body["to"], json!("member@example.com"));
    assert_eq!(message.body["subject"], json!("Your Neha invitation code"));
    assert!(
        message.body["text"]
            .as_str()
            .expect("the message")
            .contains("5 minutes")
    );
    let code = email_code(message);
    let number: u32 = code.parse().expect("a numeric code");
    let wrong = format!("{:06}", (number + 1) % 1_000_000);

    let refused = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
                "code": wrong,
            }),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json::<Value>().await.expect("the wrong code"),
        json!({
            "code": "invalid_email_code",
            "message": "the email code is not valid or has expired",
        })
    );
    assert!(fixture.list_invitations(&root_cookie).await["invitations"][0]["used_at"].is_null());

    for _ in 0..4 {
        let repeated = fixture
            .post(
                "/api/host/invitations/redeem",
                DOMAIN,
                None,
                json!({
                    "token": token,
                    "email": "member@example.com",
                    "display_name": "Member",
                    "password": "correct horse battery",
                    "code": wrong,
                }),
            )
            .await;
        assert_eq!(repeated.status(), StatusCode::BAD_REQUEST);
    }
    let locked = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
                "code": code,
            }),
        )
        .await;
    assert_eq!(locked.status(), StatusCode::BAD_REQUEST);

    let verified_again = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({"token": token, "email": "member@example.com"}),
        )
        .await;
    assert_eq!(verified_again.status(), StatusCode::OK);
    let messages = wait_for_messages(&mail, 2).await;
    let code = email_code(&messages[1]);

    let redeemed = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": token,
                "email": "MEMBER@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
                "code": code,
            }),
        )
        .await;
    assert_eq!(redeemed.status(), StatusCode::OK);
    let account = redeemed
        .json::<Value>()
        .await
        .expect("the verified Account");
    assert_eq!(account["email_verified"], json!(true));

    let second = fixture.create_invitation(&root_cookie, 2).await;
    let replay = fixture
        .post(
            "/api/host/invitations/redeem",
            DOMAIN,
            None,
            json!({
                "token": invitation_token(&second),
                "email": "member@example.com",
                "display_name": "Member Again",
                "password": "correct horse battery",
                "code": code,
            }),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        replay.json::<Value>().await.expect("the reused code"),
        json!({
            "code": "invalid_email_code",
            "message": "the email code is not valid or has expired",
        })
    );
}

#[tokio::test]
async fn mail_gateway_errors_are_hidden_and_redirects_are_not_followed() {
    use std::sync::atomic::{AtomicU8, Ordering};

    use axum::response::IntoResponse as _;

    let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let response_mode = Arc::new(AtomicU8::new(0));
    let mail_calls = Arc::clone(&calls);
    let mail_response_mode = Arc::clone(&response_mode);
    let redirected_calls = Arc::clone(&calls);
    let router = Router::new()
        .route(
            "/mail",
            post(move |Json(body): Json<Value>| {
                let calls = Arc::clone(&mail_calls);
                let response_mode = Arc::clone(&mail_response_mode);
                async move {
                    calls.lock().unwrap().push(body);
                    match response_mode.load(Ordering::Relaxed) {
                        0 => StatusCode::NO_CONTENT.into_response(),
                        1 => (
                            StatusCode::FOUND,
                            [(axum::http::header::LOCATION, "/redirected")],
                        )
                            .into_response(),
                        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
                    }
                }
            }),
        )
        .route(
            "/redirected",
            post(move || {
                let calls = Arc::clone(&redirected_calls);
                async move {
                    calls.lock().unwrap().push(json!({"redirected": true}));
                    StatusCode::NO_CONTENT
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a mail gateway listener");
    let address = listener.local_addr().expect("a mail gateway address");
    let task = tokio::spawn(axum::serve(listener, router).into_future());
    let fixture = Fixture::start_with_mailer(Mailer {
        url: format!("http://{address}/mail"),
        token: None,
        from: "no-reply@neha.test".to_owned(),
    })
    .await;
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;

    let verification_request = fixture
        .post(
            "/api/host/email/verify/request",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(verification_request.status(), StatusCode::OK);
    let verification_messages = wait_for_recorded(1, || calls.lock().unwrap().clone()).await;
    let verification_code = email_code_text(
        verification_messages[0]["text"]
            .as_str()
            .expect("the message"),
    );
    let verified = fixture
        .post(
            "/api/host/email/verify",
            DOMAIN,
            Some(&root_cookie),
            json!({"code": verification_code}),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified
            .json::<Value>()
            .await
            .expect("the verified Account")["email_verified"],
        json!(true)
    );

    for expected_calls in 2_usize..=3 {
        response_mode.store((expected_calls - 1) as u8, Ordering::Relaxed);
        let verified = fixture
            .post(
                "/api/host/invitations/verify",
                DOMAIN,
                None,
                json!({
                    "token": invitation_token(&created),
                    "email": "member@example.com",
                }),
            )
            .await;
        assert_eq!(verified.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            verified.json::<Value>().await.expect("the mail failure"),
            json!({
                "code": "invalid_argument",
                "message": "the email could not be sent",
            })
        );
        assert_eq!(
            wait_for_recorded(expected_calls, || calls.lock().unwrap().clone())
                .await
                .len(),
            expected_calls,
            "a redirect must never deliver the message to its target"
        );
    }
    response_mode.store(0, Ordering::Relaxed);
    for email in ["owner@example.com", "unknown@example.com"] {
        let requested = fixture
            .post(
                "/api/host/password/request",
                DOMAIN,
                None,
                json!({"email": email}),
            )
            .await;
        assert_eq!(requested.status(), StatusCode::OK);
        assert_eq!(
            requested.json::<Value>().await.expect("the reset request"),
            json!({"sent": true})
        );
    }
    assert_eq!(
        wait_for_recorded(4, || calls.lock().unwrap().clone())
            .await
            .len(),
        4
    );
    task.abort();
}

#[tokio::test]
async fn password_reset_is_uniform_and_revokes_root_and_space_sessions() {
    let mail = MailServer::start().await;
    let fixture = Fixture::start_with_mailer(Mailer {
        url: mail.url().to_owned(),
        token: None,
        from: "no-reply@neha.test".to_owned(),
    })
    .await;
    let root_cookie = fixture.set_up().await;
    let (space_host, space_cookie) = fixture.open_space(&root_cookie, "Owner Work").await;

    let existing = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    let unknown = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "unknown@example.com"}),
        )
        .await;
    assert_eq!(existing.status(), StatusCode::OK);
    assert_eq!(unknown.status(), existing.status());
    assert_eq!(
        existing
            .json::<Value>()
            .await
            .expect("the existing Account"),
        json!({"sent": true})
    );
    assert_eq!(
        unknown.json::<Value>().await.expect("the unknown Account"),
        json!({"sent": true})
    );
    assert!(
        mail.messages().is_empty(),
        "an unverified Account receives no reset mail"
    );
    let unverified_reset = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            None,
            json!({
                "email": "owner@example.com",
                "code": "123456",
                "password": "a replacement password",
            }),
        )
        .await;
    assert_eq!(unverified_reset.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        unverified_reset
            .json::<Value>()
            .await
            .expect("the unverified reset"),
        json!({
            "code": "invalid_email_code",
            "message": "the email code is not valid or has expired",
        })
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let anonymous = fixture
        .post("/api/host/email/verify/request", DOMAIN, None, json!({}))
        .await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let cross_site = fixture
        .client
        .post(format!("{}/api/host/email/verify/request", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("a response");
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);

    let verification_request = fixture
        .post(
            "/api/host/email/verify/request",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(verification_request.status(), StatusCode::OK);
    assert_eq!(
        verification_request
            .json::<Value>()
            .await
            .expect("the verification request"),
        json!({"sent": true})
    );
    let messages = wait_for_messages(&mail, 1).await;
    let verification_code = email_code(&messages[0]);
    let verified = fixture
        .post(
            "/api/host/email/verify",
            DOMAIN,
            Some(&root_cookie),
            json!({"code": verification_code}),
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert_eq!(
        verified
            .json::<Value>()
            .await
            .expect("the verified Account")["email_verified"],
        json!(true)
    );

    let existing = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    let unknown = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "unknown@example.com"}),
        )
        .await;
    assert_eq!(existing.status(), StatusCode::OK);
    assert_eq!(unknown.status(), existing.status());
    let messages = wait_for_messages(&mail, 2).await;
    assert_eq!(
        messages.len(),
        2,
        "only a verified Account receives reset mail"
    );
    assert_eq!(messages[0].body["to"], json!("owner@example.com"));
    assert!(messages[0].authorization.is_none());
    assert_eq!(messages[1].body["to"], json!("owner@example.com"));
    let code = email_code(&messages[1]);

    let refused = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            None,
            json!({
                "email": "owner@example.com",
                "code": "wrong",
                "password": "a replacement password",
            }),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    let reset = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            Some(&root_cookie),
            json!({
                "email": "OWNER@example.com",
                "code": code,
                "password": "a replacement password",
            }),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::NO_CONTENT);
    assert!(
        reset
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .any(|value| value.to_str().unwrap_or("").contains("Max-Age=0"))
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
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

    let replay = fixture
        .post(
            "/api/host/password/reset",
            DOMAIN,
            None,
            json!({
                "email": "owner@example.com",
                "code": code,
                "password": "another replacement password",
            }),
        )
        .await;
    assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn email_code_requests_share_the_per_address_budget() {
    let mail = MailServer::start().await;
    let fixture = Fixture::start_with_mailer(Mailer {
        url: mail.url().to_owned(),
        token: None,
        from: "no-reply@neha.test".to_owned(),
    })
    .await;
    let root_cookie = fixture.set_up().await;
    let created = fixture.create_invitation(&root_cookie, 2).await;
    let token = invitation_token(&created);

    let invitation = fixture
        .post(
            "/api/host/invitations/verify",
            DOMAIN,
            None,
            json!({"token": token, "email": "owner@example.com"}),
        )
        .await;
    assert_eq!(invitation.status(), StatusCode::OK);
    let reset = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    assert_eq!(reset.status(), StatusCode::OK);
    let verification = fixture
        .post(
            "/api/host/email/verify/request",
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(verification.status(), StatusCode::OK);

    let different = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "different@example.com"}),
        )
        .await;
    assert_eq!(different.status(), StatusCode::OK);
    let fourth = fixture
        .post(
            "/api/host/password/request",
            DOMAIN,
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    assert_eq!(fourth.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        fourth.json::<Value>().await.expect("the rate limit"),
        json!({
            "code": "rate_limited",
            "message": "too many requests",
        })
    );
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
    let space_id = created["space"]["id"].as_str().expect("a Space id");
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
    let login_url = format!("{ORIGIN}/login?space={space_id}");

    for path in ["/", "/chats/one"] {
        let page = fixture.get(path, &space_host, None).await;
        assert_eq!(page.status(), StatusCode::FOUND);
        assert_eq!(
            page.headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some(login_url.as_str())
        );
    }

    let asset = fixture.get("/assets/app.js", &space_host, None).await;
    assert_eq!(asset.status(), StatusCode::OK);
    assert_eq!(
        asset.text().await.expect("the client asset"),
        "console.log('neha')"
    );

    let direct = fixture
        .client
        .get(format!("{}/__auth?code={code}", fixture.base))
        .header(reqwest::header::HOST, &space_host)
        .send()
        .await
        .expect("a response");
    assert!(direct.status().is_redirection());
    assert_eq!(
        direct
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=failed")
    );
    assert!(
        direct
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .all(|value| !value.to_str().unwrap_or("").contains("neha_space_")),
        "a handoff without the deployment page must set no Space cookie"
    );

    let dropped = fixture.get("/?auth=ok", &space_host, None).await;
    assert_eq!(dropped.status(), StatusCode::FOUND);
    assert_eq!(
        dropped
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some(format!("{ORIGIN}/login?space={space_id}&failed=1").as_str())
    );

    let failed = fixture.get("/?auth=failed", &space_host, None).await;
    assert_eq!(failed.status(), StatusCode::FOUND);
    assert_eq!(
        failed
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some(format!("{ORIGIN}/login?space={space_id}&failed=1").as_str())
    );

    let auth = fixture
        .get(&format!("/__auth?code={code}"), &space_host, None)
        .await;
    assert!(auth.status().is_redirection(), "{}", auth.status());
    assert_eq!(
        auth.headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=ok")
    );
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

    let page = fixture
        .get("/chats/one", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(page.status(), StatusCode::OK);
    assert!(
        page.text()
            .await
            .expect("the Space page")
            .contains("<title>Neha")
    );

    let me = fixture
        .get("/api/me", &space_host, Some(&space_cookie))
        .await;
    assert_eq!(me.status(), StatusCode::OK);
    let me = me.json::<serde_json::Value>().await.expect("an account");
    assert_eq!(me["display_name"], json!("Owner"));

    let replay = fixture
        .get(&format!("/__auth?code={code}"), &space_host, None)
        .await;
    assert!(replay.status().is_redirection());
    assert_eq!(
        replay
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=failed")
    );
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
    let root = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(root.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn signing_out_one_space_keeps_the_root_and_other_spaces_signed_in() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (first, first_cookie) = fixture.open_space(&root_cookie, "Work").await;
    let (second, second_cookie) = fixture.open_space(&root_cookie, "Home").await;
    let spaces = fixture
        .get("/api/host/spaces", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Spaces");
    let first_id = spaces["spaces"]
        .as_array()
        .expect("Spaces")
        .iter()
        .find(|space| space["name"] == "Work")
        .and_then(|space| space["id"].as_str())
        .expect("the first Space id")
        .to_owned();
    let pending = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/enter"),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await
        .json::<Value>()
        .await
        .expect("a pending handoff");
    let pending = reqwest::Url::parse(pending["url"].as_str().expect("a URL")).expect("a URL");

    let logout = fixture
        .client
        .post(format!("{}/api/logout/space", fixture.base))
        .header(reqwest::header::HOST, &first)
        .header(reqwest::header::ORIGIN, format!("https://{first}"))
        .header(reqwest::header::COOKIE, &first_cookie)
        .json(&json!({}))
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
    assert_eq!(
        logout.json::<Value>().await.expect("the sign-out"),
        json!({"signed_out": true})
    );

    let refused = fixture
        .client
        .post(format!("{}/api/logout/space", fixture.base))
        .header(reqwest::header::HOST, &second)
        .header(reqwest::header::ORIGIN, format!("https://{second}"))
        .header(reqwest::header::COOKIE, &second_cookie)
        .json(&json!({"all": true}))
        .send()
        .await
        .expect("a response");
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    let first_me = fixture.get("/api/me", &first, Some(&first_cookie)).await;
    assert_eq!(first_me.status(), StatusCode::UNAUTHORIZED);
    let code = pending
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a handoff code");
    let replay = fixture
        .get(&format!("/__auth?code={code}"), &first, None)
        .await;
    assert!(replay.status().is_redirection());
    assert_eq!(
        replay
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/?auth=failed")
    );
    let root = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(root.status(), StatusCode::OK);
    let other = fixture.get("/api/me", &second, Some(&second_cookie)).await;
    assert_eq!(other.status(), StatusCode::OK);
}

#[tokio::test]
async fn admin_endpoints_are_operator_only_and_list_accounts_and_spaces() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let root = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");
    let (member, member_cookie) = fixture.account_cookie("member@example.com", 2).await;
    let other_operator = fixture
        ._running
        .hosting
        .store
        .create_account(
            "other-operator@example.com",
            "Other Operator",
            "unused-password-hash",
            true,
            3,
        )
        .await
        .expect("another Operator");
    let (_space_host, _space_cookie) = fixture.open_space(&member_cookie, "Member Space").await;

    let listed_spaces = fixture
        .get("/api/host/admin/spaces", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(listed_spaces.status(), StatusCode::OK);
    let listed_spaces = listed_spaces.json::<Value>().await.expect("admin Spaces");
    let spaces = listed_spaces["spaces"].as_array().expect("Spaces");
    assert_eq!(spaces.len(), 1);
    let space = &spaces[0];
    assert_eq!(space["name"], json!("Member Space"));
    assert_eq!(space["owner_email"], json!("member@example.com"));
    assert_eq!(space["status"], json!("active"));
    assert!(space["created_at"].is_number());
    assert!(space.get("owner_account_id").is_none());
    let space_id = space["id"].as_str().expect("a Space id");

    for path in [
        "/api/host/admin/accounts",
        "/api/host/admin/spaces",
        "/api/host/admin/invitations",
    ] {
        let refused = fixture.get(path, DOMAIN, Some(&member_cookie)).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let member_id = member.id.to_string();
    let refused = fixture
        .patch(
            &format!("/api/host/admin/accounts/{member_id}"),
            DOMAIN,
            Some(&member_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let refused = fixture
        .patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            DOMAIN,
            Some(&member_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    let cross_site = fixture
        .client
        .patch(format!(
            "{}/api/host/admin/accounts/{member_id}",
            fixture.base
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({"disabled": true}))
        .send()
        .await
        .expect("a response");
    assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);

    let listed_accounts = fixture
        .get("/api/host/admin/accounts", DOMAIN, Some(&root_cookie))
        .await;
    assert_eq!(listed_accounts.status(), StatusCode::OK);
    let listed_accounts = listed_accounts
        .json::<Value>()
        .await
        .expect("admin Accounts");
    let accounts = listed_accounts["accounts"].as_array().expect("Accounts");
    let emails: Vec<&str> = accounts
        .iter()
        .map(|account| account["email"].as_str().expect("an email"))
        .collect();
    assert_eq!(
        emails,
        [
            "owner@example.com",
            "member@example.com",
            "other-operator@example.com"
        ]
    );
    assert!(accounts.iter().all(|account| account["status"] == "active"));

    fixture.create_invitation(&root_cookie, 3).await;
    let admin_invitations = fixture
        .get("/api/host/admin/invitations", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin invitations");
    assert_eq!(
        admin_invitations,
        fixture.list_invitations(&root_cookie).await
    );

    let self_disable = fixture
        .patch(
            &format!("/api/host/admin/accounts/{}", root["id"].as_str().unwrap()),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(self_disable.status(), StatusCode::FORBIDDEN);
    let operator_disable = fixture
        .patch(
            &format!("/api/host/admin/accounts/{}", other_operator.id),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(operator_disable.status(), StatusCode::FORBIDDEN);
    let listed_accounts = fixture
        .get("/api/host/admin/accounts", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Accounts");
    assert!(
        listed_accounts["accounts"]
            .as_array()
            .expect("Accounts")
            .iter()
            .find(|account| account["id"] == other_operator.id.to_string())
            .expect("the other Operator")["status"]
            == "active"
    );

    for path in [
        format!("/api/host/admin/accounts/{}", Id::new()),
        format!("/api/host/admin/spaces/{}", Id::new()),
    ] {
        let missing = fixture
            .patch(&path, DOMAIN, Some(&root_cookie), json!({"disabled": true}))
            .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn disabling_an_account_stops_its_queued_run_before_sessions_return() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Freeze Run").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("freeze-run@example.com", 1).await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let server = Arc::clone(&runtime.server);
    let subject = fixture._running.hosting.subject(space_key, member.id);
    let (_local, run, work) = {
        let local = server
            .identity
            .delegated_account(crate::server::DELEGATED_ISSUER, &subject)
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let owner = server
            .identity
            .owner_account()
            .await
            .expect("the Owner identity")
            .expect("the local Owner");
        let computer = Id::new();
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "freeze-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(local.id),
                json!({
                    "computer": computer,
                    "owner": local.id,
                    "kind": "local",
                    "workspace": "/tmp/freeze",
                    "name": "Laptop",
                    "sharing": "shared",
                    "space": false,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Computer");
        let created = execute_test_command(
            &server,
            &local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                name: "Frozen".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,
            }),
        )
        .await
        .expect("the Bot");
        let bot: Id = created["bot"]["id"].as_str().unwrap().parse().unwrap();
        let chat: Id = created["chat"]["id"].as_str().unwrap().parse().unwrap();
        let run = Id::new();
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "freeze-queued-run".to_owned(),
            vec![
                neha::record::EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                        "settles_command": false,
                    }),
                )
                .acting(local.id),
            ],
            None,
            None,
        )
        .await
        .expect("the queued Run");
        let group = execute_test_command(
            &server,
            &local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Frozen group".to_owned(),
                users: vec![owner.id],
                bots: vec![bot],
                public: false,
            }),
        )
        .await
        .expect("the Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");
        let work = server
            .standing_ops()
            .create(
                Id::new(),
                "freeze-standing".to_owned(),
                bot,
                group,
                owner.id,
                "Frozen schedule".to_owned(),
                neha::record::StandingTrigger::Schedule(neha::record::StandingSchedule {
                    every_seconds: Some(300),
                    ..Default::default()
                }),
                "Do not run".to_owned(),
                "UTC".to_owned(),
            )
            .await
            .expect("the Standing Work")
            .work;
        (local, run, work)
    };

    assert!(
        crate::server::DelegatedAuth::member_active(
            fixture._running.hosting.as_ref(),
            space_id,
            &subject,
        )
        .await
        .unwrap()
    );
    let disabled = fixture
        .patch(
            &format!("/api/host/admin/accounts/{}", member.id),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    assert!(
        !crate::server::DelegatedAuth::member_active(
            fixture._running.hosting.as_ref(),
            space_id,
            &subject,
        )
        .await
        .unwrap()
    );
    {
        let state = server.state.lock().unwrap();
        assert_eq!(
            state.runs[&run].status,
            crate::state::RunStatus::Cancelled,
            "the frozen Account's queued Run must end"
        );
        assert!(!matches!(
            state.runs[&run].status,
            crate::state::RunStatus::Queued
                | crate::state::RunStatus::Running
                | crate::state::RunStatus::Waiting
        ));
    }
    let fired = server
        .standing_ops()
        .fire(
            work,
            neha::time::Timestamp::now(),
            true,
            Id::new(),
            None,
            None,
        )
        .await
        .expect("the frozen Firing");
    assert!(matches!(
        fired,
        crate::standing::FireResult::Fired(neha::record::StandingOutcome::Skipped {
            reason: neha::record::StandingSkipReason::AccountDisabled
        })
    ));
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn disabling_an_account_revokes_its_sessions_and_restore_allows_login() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (member, member_cookie) = fixture
        .redeem_account(&root_cookie, "member@example.com", 2)
        .await;
    assert_eq!(member["status"], json!("active"));
    let member_id = member["id"].as_str().expect("an Account id");
    let (space_host, space_cookie) = fixture.open_space(&member_cookie, "Member Work").await;
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let disabled = fixture
        .patch(
            &format!("/api/host/admin/accounts/{member_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    let disabled = disabled
        .json::<Value>()
        .await
        .expect("the disabled Account");
    assert_eq!(disabled["id"], member["id"]);
    assert_eq!(disabled["status"], json!("disabled"));
    assert_eq!(disabled["space_quota"], json!(2));

    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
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
    for password in ["correct horse battery", "wrong password"] {
        let login = fixture
            .post(
                "/api/host/login",
                DOMAIN,
                None,
                json!({"email": "member@example.com", "password": password}),
            )
            .await;
        assert_eq!(login.status(), StatusCode::UNAUTHORIZED);
        assert!(login.headers().get(reqwest::header::SET_COOKIE).is_none());
        assert_eq!(
            login.json::<Value>().await.expect("the login failure"),
            json!({
                "code": "unauthorized",
                "message": "the email or password is not correct"
            })
        );
    }
    let listed = fixture
        .get("/api/host/admin/accounts", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Accounts");
    assert!(
        listed["accounts"]
            .as_array()
            .expect("Accounts")
            .iter()
            .find(|account| account["id"] == member["id"])
            .expect("the Member")["status"]
            == "disabled"
    );

    let restored = fixture
        .patch(
            &format!("/api/host/admin/accounts/{member_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let restored = restored
        .json::<Value>()
        .await
        .expect("the restored Account");
    assert_eq!(restored["status"], json!("active"));
    assert_eq!(restored["space_quota"], json!(2));
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&member_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let login = fixture
        .post(
            "/api/host/login",
            DOMAIN,
            None,
            json!({
                "email": "member@example.com",
                "password": "correct horse battery"
            }),
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let new_cookie = session_cookie(&login, "__Host-neha_host");
    let login = login.json::<Value>().await.expect("the signed-in Account");
    assert_eq!(login["status"], json!("active"));
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&new_cookie))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn disabling_a_space_closes_it_and_restore_reopens_without_changing_quota() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let root = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");
    let quota = root["space_quota"].clone();
    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&root_cookie),
            json!({"name": "Freeze Me"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("a Space");
    let id = created["space"]["id"].as_str().expect("a Space id");
    let address = created["space"]["address"].as_str().expect("an address");
    let space_id: Id = id.parse().expect("a Space identifier");
    let (space_host, space_cookie) = fixture.enter_space(&root_cookie, id, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let disabled = fixture
        .patch(
            &format!("/api/host/admin/spaces/{id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    let disabled = disabled.json::<Value>().await.expect("the disabled Space");
    assert_eq!(disabled["id"], id);
    assert_eq!(disabled["name"], json!("Freeze Me"));
    assert_eq!(disabled["address"], address);
    assert_eq!(disabled["owner_email"], json!("owner@example.com"));
    assert_eq!(disabled["status"], json!("disabled"));
    assert_eq!(disabled["created_at"], created["space"]["created_at"]);
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{id}/enter"),
                DOMAIN,
                Some(&root_cookie),
                json!({})
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_id)
            .is_none()
    );
    let listed = fixture
        .get("/api/host/admin/spaces", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Spaces");
    assert_eq!(listed["spaces"][0]["status"], json!("disabled"));
    assert_eq!(
        listed["spaces"][0]["owner_email"],
        json!("owner@example.com")
    );
    let root_after = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");
    assert_eq!(root_after["space_quota"], quota);

    let restored = fixture
        .patch(
            &format!("/api/host/admin/spaces/{id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let restored = restored.json::<Value>().await.expect("the restored Space");
    assert_eq!(restored["status"], json!("active"));
    let (restored_host, restored_cookie) = fixture.enter_space(&root_cookie, id, address).await;
    assert_eq!(restored_host, space_host);
    assert_eq!(
        fixture
            .get("/api/me", &restored_host, Some(&restored_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    assert_eq!(
        fixture
            .patch(
                &format!("/api/host/admin/spaces/{id}"),
                DOMAIN,
                Some(&root_cookie),
                json!({"disabled": true})
            )
            .await
            .status(),
        StatusCode::OK
    );
    let path = fixture._running.hosting.space_path(space_id);
    std::fs::remove_dir_all(&path).expect("remove the closed Space home");
    std::fs::write(&path, b"not a directory").expect("make the Space home unopenable");
    let failed_restore = fixture
        .patch(
            &format!("/api/host/admin/spaces/{id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(failed_restore.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let listed = fixture
        .get("/api/host/admin/spaces", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Spaces");
    assert_eq!(listed["spaces"][0]["status"], json!("disabled"));
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{id}/enter"),
                DOMAIN,
                Some(&root_cookie),
                json!({})
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let root_after = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Operator");
    assert_eq!(root_after["space_quota"], quota);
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
            mailer: None,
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
            mailer: None,
        },
        listener,
    )
    .await
    .expect("a loopback http deployment");
    assert_eq!(running.domain(), "localhost");
    running.shutdown().await;
}

#[tokio::test]
async fn the_space_invite_page_serves_the_host_client() {
    let ui = tempfile::tempdir().expect("a browser client directory");
    std::fs::write(
        ui.path().join("host.html"),
        "<title>Space invitation</title>",
    )
    .expect("the host client");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a listener");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    let running = Hosting::start(
        Config {
            root: ui.path().join("data"),
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            ui: Some(ui.path().to_owned()),
            multi_space: false,
            worker_config: None,
            mailer: None,
        },
        listener,
    )
    .await
    .expect("the deployment starts");
    let page = reqwest::Client::new()
        .get(format!("{base}/space-invite"))
        .header(reqwest::header::HOST, DOMAIN)
        .send()
        .await
        .expect("the invitation page");
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(
        page.text().await.expect("the host client"),
        "<title>Space invitation</title>"
    );
    running.shutdown().await;
}

#[tokio::test]
async fn a_hosted_space_creates_its_worker_with_its_own_authority() {
    let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
    let recorded = Arc::clone(&calls);
    let batch_calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded_batches = Arc::clone(&batch_calls);
    let batch_status = Arc::new(AtomicU16::new(204));
    let answer = Arc::clone(&batch_status);
    let supervisor = Router::new()
        .route(
            "/v1/workers",
            post(move |Json(body): Json<Value>| {
                let recorded = Arc::clone(&recorded);
                async move {
                    recorded.lock().unwrap().push(body);
                    Json(json!({"container": "fake-worker"}))
                }
            }),
        )
        .route(
            "/v1/spaces/{space_id}/workers",
            delete(
                move |axum::extract::Path(space_id): axum::extract::Path<String>| {
                    let recorded_batches = Arc::clone(&recorded_batches);
                    let answer = Arc::clone(&answer);
                    async move {
                        recorded_batches.lock().unwrap().push(space_id);
                        StatusCode::from_u16(answer.load(Ordering::Relaxed)).unwrap()
                    }
                },
            ),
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
                supports_local_viewing: false,
                supports_local_control: false,
                screen_viewers: None,
                app_control: false,
                permissions: vec![],
                asleep: true,
                starting: false,
                supports_grants: true,
                supports_full_access: true,
                supports_cwd: true,
                path_style: Default::default(),
                sandboxed: None,
            },
        );

    for _ in 0..50 {
        if !calls.lock().expect("calls lock").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    {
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

    batch_status.store(502, Ordering::Relaxed);
    let deleted = fixture
        ._running
        .hosting
        .delete_space(&account, space.id, "Work")
        .await
        .expect("a worker cleanup failure does not undo the Space deletion");
    assert_eq!(deleted.status, "deleted");
    assert!(
        batch_calls
            .lock()
            .expect("the batch calls")
            .contains(&space.id.to_string()),
        "deleting a Space asks the Supervisor to remove all of its workers"
    );

    let failed_attempts = batch_calls.lock().expect("the batch calls").len();
    batch_status.store(204, Ordering::Relaxed);
    fixture
        ._running
        .hosting
        .purge_expired_spaces()
        .await
        .expect("the worker cleanup retry");
    assert!(
        batch_calls.lock().expect("the batch calls").len() > failed_attempts,
        "a sweep retries worker cleanup for a retained deleted Space"
    );
}

#[tokio::test]
async fn a_frozen_space_still_counts_against_its_owners_quota() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_member, member_cookie) = fixture.account_cookie("quota-one@example.com", 1).await;
    let created = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({"name": "Only Space"}),
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let created = created.json::<Value>().await.expect("a Space");
    let id = created["space"]["id"].as_str().expect("an id");

    let disabled = fixture
        .patch(
            &format!("/api/host/admin/spaces/{id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);

    let second = fixture
        .post(
            "/api/host/spaces",
            DOMAIN,
            Some(&member_cookie),
            json!({"name": "Second Space"}),
        )
        .await;
    assert_eq!(second.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn deleting_a_space_stops_it_hides_it_and_releases_quota_immediately() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (owner, owner_cookie) = fixture.account_cookie("delete-owner@example.com", 1).await;
    let (_other, other_cookie) = fixture.account_cookie("other@example.com", 1).await;
    let space = fixture.create_space(&owner_cookie, "Delete Me").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    let (space_host, space_cookie) = fixture.enter_space(&owner_cookie, id, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    let path = fixture._running.hosting.space_path(space_id);
    assert!(path.is_dir());
    assert!(
        !fixture
            ._running
            .hosting
            .store()
            .sealed_address(address)
            .await
            .expect("the address reservation")
    );

    let mismatch = fixture.delete_space(&owner_cookie, id, "delete me").await;
    assert_eq!(mismatch.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        mismatch
            .json::<Value>()
            .await
            .expect("the confirmation error")["code"],
        json!("confirmation_mismatch")
    );
    for name in ["", "   ", "  Delete Me  "] {
        assert_eq!(
            fixture.delete_space(&owner_cookie, id, name).await.status(),
            StatusCode::BAD_REQUEST,
            "the confirmation must match the name exactly"
        );
    }
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK,
        "a wrong confirmation must leave the Space serving"
    );
    for cookie in [&root_cookie, &other_cookie] {
        assert_eq!(
            fixture.delete_space(cookie, id, "Delete Me").await.status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{id}/delete"),
                DOMAIN,
                None,
                json!({"name": "Delete Me"}),
            )
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let deleted = fixture.delete_space(&owner_cookie, id, "Delete Me").await;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert!(
        fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_id)
            .is_none()
    );
    assert!(
        fixture
            ._running
            .hosting
            .opening
            .lock()
            .await
            .get(&space_id)
            .is_none()
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{id}/enter"),
                DOMAIN,
                Some(&owner_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&owner_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner's Spaces");
    assert!(listed["spaces"].as_array().expect("Spaces").is_empty());
    let admin_listed = fixture
        .get("/api/host/admin/spaces", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("admin Spaces");
    let admin_spaces = admin_listed["spaces"].as_array().expect("Spaces");
    assert_eq!(admin_spaces.len(), 1);
    assert_eq!(admin_spaces[0]["id"], json!(id));
    assert_eq!(admin_spaces[0]["status"], json!("deleted"));
    assert!(admin_spaces[0]["deleted_at"].as_i64().is_some());
    let stored = fixture
        ._running
        .hosting
        .store()
        .space(space_id)
        .await
        .expect("the deleted Space")
        .expect("the retained row");
    assert_eq!(stored.status, "deleted");
    assert!(stored.deleted_at.is_some());
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .active_owned(owner.id)
            .await
            .expect("the Owner's usage"),
        0
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .spaces_for_owner(owner.id)
            .await
            .expect("the Owner's Spaces")
            .is_empty()
    );
    assert!(
        path.is_dir(),
        "deletion keeps the directory during cold retention"
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .sealed_address(address)
            .await
            .expect("the sealed address")
    );
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, id, "Delete Me")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .patch(
                &format!("/api/host/spaces/{id}"),
                DOMAIN,
                Some(&owner_cookie),
                json!({"name": "Renamed"}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .patch(
                &format!("/api/host/admin/spaces/{id}"),
                DOMAIN,
                Some(&root_cookie),
                json!({"disabled": true}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .create_space_with_address(&owner_cookie, "Reused", address)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    let second = fixture.create_space(&owner_cookie, "Second Space").await;
    let second_id = second["id"].as_str().expect("the second Space id");
    assert_eq!(
        fixture
            .patch(
                &format!("/api/host/admin/spaces/{second_id}"),
                DOMAIN,
                Some(&root_cookie),
                json!({"disabled": true}),
            )
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, second_id, "Second Space")
            .await
            .status(),
        StatusCode::NO_CONTENT,
        "a disabled Space can still be deleted by its Owner"
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .active_owned(owner.id)
            .await
            .expect("the released quota"),
        0
    );
}

#[tokio::test]
async fn deleting_a_space_checks_the_name_before_stopping_its_runtime_and_runs() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Running Space").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    let (space_host, space_cookie) = fixture.enter_space(&root_cookie, id, address).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_id)
        .cloned()
        .expect("the open Space");
    let bot = Id::new();
    let run_id = Id::new();
    let run = running_run(bot, run_id);
    runtime
        .server
        .state
        .lock()
        .expect("the Space state")
        .runs
        .insert(run_id, run);
    let (reached, release) = crate::runs::pause_work_for_test(bot);
    let reached = reached.notified();
    runtime.server.runs.set_active(bot, run_id);
    runtime
        .server
        .runs
        .enqueue_deps(&runtime.server.run_deps(), bot);
    tokio::time::timeout(Duration::from_secs(2), reached)
        .await
        .expect("the Run pump reaches its pause");
    assert_eq!(runtime.server.runs.active_run(bot), Some(run_id));

    assert_eq!(
        fixture
            .delete_space(&root_cookie, id, "running space")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        runtime.server.runs.active_run(bot),
        Some(run_id),
        "a wrong confirmation must not shut down the Run pump"
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::OK,
        "a wrong confirmation must leave the Space socket serving"
    );

    assert_eq!(
        fixture
            .delete_space(&root_cookie, id, "Running Space")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        runtime.server.runs.active_run(bot),
        None,
        "deletion shuts down the pump instead of leaving an active Run behind"
    );
    release.notify_one();
}

#[tokio::test]
async fn deleting_a_space_while_it_opens_shuts_down_the_late_runtime() {
    let fixture = Fixture::start().await;
    let hosting = Arc::clone(&fixture._running.hosting);
    let account = hosting
        .store
        .create_account("open-delete@example.com", "Owner", "hash", false, 1)
        .await
        .expect("an account");
    let space_id = Id::new();
    let space = hosting
        .store
        .reserve_space(
            space_id,
            "open-delete",
            "Opening Space",
            account.id,
            1,
            None,
        )
        .await
        .expect("a reserved Space");
    hosting
        .store
        .activate_space(space_id)
        .await
        .expect("the active Space");
    // Pause after space() has read the active row and created its OnceCell, then
    // hold the serving map so deletion can commit before the runtime is published.
    let (open_reached, open_release) = super::pause_open_for_test(space_id);
    let open_reached = open_reached.notified();
    let opening_hosting = Arc::clone(&hosting);
    let address = space.address.clone();
    let opening = tokio::spawn(async move { opening_hosting.space(&address).await });
    tokio::time::timeout(Duration::from_secs(2), open_reached)
        .await
        .expect("space() reaches the open pause");
    let cell = hosting
        .opening
        .lock()
        .await
        .get(&space_id)
        .cloned()
        .expect("the opening cell");
    let spaces = hosting.spaces.lock().await;
    open_release.notify_one();
    let runtime = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match cell.get() {
                Some(Ok(runtime)) => break Arc::clone(runtime),
                Some(Err(error)) => panic!("the Space failed to open: {error}"),
                None => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("the Space opens");
    let bot = Id::new();
    let run_id = Id::new();
    runtime
        .server
        .state
        .lock()
        .expect("the Space state")
        .runs
        .insert(run_id, running_run(bot, run_id));
    let (reached, release) = crate::runs::pause_work_for_test(bot);
    let reached = reached.notified();
    runtime.server.runs.set_active(bot, run_id);
    runtime
        .server
        .runs
        .enqueue_deps(&runtime.server.run_deps(), bot);
    tokio::time::timeout(Duration::from_secs(2), reached)
        .await
        .expect("the Run pump reaches its pause");

    let deleting_hosting = Arc::clone(&hosting);
    let deleting_account = account.clone();
    let deleting = tokio::spawn(async move {
        deleting_hosting
            .delete_space(&deleting_account, space_id, "Opening Space")
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !hosting.opening.lock().await.contains_key(&space_id) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the deletion commits and starts stopping the runtime");
    drop(spaces);

    assert!(matches!(
        opening.await.expect("the open task"),
        Err(StatusCode::NOT_FOUND)
    ));
    let deleted = deleting
        .await
        .expect("the delete task")
        .expect("the Space deletion");
    assert_eq!(deleted.status, "deleted");
    assert!(runtime.server.is_closed());
    assert_eq!(runtime.server.runs.active_run(bot), None);
    assert!(!hosting.spaces.lock().await.contains_key(&space_id));
    assert!(!hosting.opening.lock().await.contains_key(&space_id));
    release.notify_one();
}

#[tokio::test]
async fn restoring_a_deleted_space_invalidates_only_its_old_credentials_without_opening_it() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (_owner, owner_cookie) = fixture.account_cookie("restore-owner@example.com", 2).await;
    let space = fixture.create_space(&owner_cookie, "Restore Me").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    let (space_host, space_cookie) = fixture.enter_space(&owner_cookie, id, address).await;
    let other = fixture.create_space(&owner_cookie, "Other Space").await;
    let other_id = other["id"].as_str().expect("the other Space id");
    let other_address = other["address"].as_str().expect("the other address");
    let (other_host, other_cookie) = fixture
        .enter_space(&owner_cookie, other_id, other_address)
        .await;
    let invitation = fixture.create_space_invitation(&owner_cookie, id).await;
    let invitation_token = space_invitation_token(&invitation);
    let handoff = fixture
        .post(
            &format!("/api/host/spaces/{id}/enter"),
            DOMAIN,
            Some(&owner_cookie),
            json!({}),
        )
        .await;
    assert_eq!(handoff.status(), StatusCode::OK);
    let handoff = handoff.json::<Value>().await.expect("an unused handoff");
    let handoff = reqwest::Url::parse(handoff["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let path = fixture._running.hosting.space_path(space_id);
    let worker_token = path.join("state/workers/worker.token");
    std::fs::create_dir_all(worker_token.parent().expect("the Worker directory"))
        .expect("the Worker directory");
    std::fs::write(&worker_token, "old-worker-token").expect("a Worker token");

    assert_eq!(
        fixture
            .delete_space(&owner_cookie, id, "Restore Me")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let deleted = fixture
        ._running
        .hosting
        .store()
        .deleted_spaces()
        .await
        .expect("deleted Spaces");
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].id, space_id);
    assert_eq!(deleted[0].address, address);
    assert!(deleted[0].deleted_at.is_some());

    let restore_path = format!("/api/host/admin/spaces/{id}/restore");
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&owner_cookie), json!({}))
            .await
            .status(),
        StatusCode::FORBIDDEN,
        "a non-Operator cannot restore a Space"
    );
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, None, json!({}))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let no_origin = fixture
        .client
        .post(format!("{}{restore_path}", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("a response");
    assert_eq!(no_origin.status(), StatusCode::FORBIDDEN);

    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(
        fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_id)
            .is_none(),
        "restoring must not start a runtime"
    );
    assert!(!worker_token.exists(), "old Worker tokens are removed");
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .sealed_address(address)
            .await
            .expect("the retained address reservation")
    );
    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&owner_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner's Spaces");
    assert!(
        listed["spaces"]
            .as_array()
            .expect("Spaces")
            .iter()
            .any(|space| space["id"] == json!(id) && space["status"] == json!("active"))
    );

    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED,
        "the old Space Session cookie is invalid"
    );
    let code = handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .expect("a code");
    let old_handoff = fixture
        .get(&format!("/__auth?code={}", code.1), &space_host, None)
        .await;
    assert!(old_handoff.status().is_redirection());
    assert!(
        old_handoff
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .all(|value| !value.to_str().unwrap_or("").contains("neha_space_")),
        "the old handoff must not issue a Space cookie"
    );
    assert_eq!(
        fixture
            .lookup_space_invitation(&invitation_token)
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "the old invitation is invalid"
    );
    assert_eq!(
        fixture
            .get("/api/me", &other_host, Some(&other_cookie))
            .await
            .status(),
        StatusCode::OK,
        "another Space's credentials are untouched"
    );
    let (_host, new_cookie) = fixture.enter_space(&owner_cookie, id, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&new_cookie))
            .await
            .status(),
        StatusCode::OK,
        "the restored Space can be entered normally"
    );
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "an active Space cannot be restored again"
    );
}

#[tokio::test]
async fn expired_purged_and_active_spaces_cannot_be_restored() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let expired = fixture.create_space(&root_cookie, "Expired").await;
    let expired_id = expired["id"].as_str().expect("an expired Space id");
    assert_eq!(
        fixture
            .delete_space(&root_cookie, expired_id, "Expired")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let old = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture.set_space_deleted_at(expired_id, old).await;
    let purged = fixture.create_space(&root_cookie, "Purged").await;
    let purged_id = purged["id"].as_str().expect("a purged Space id");
    assert_eq!(
        fixture
            .delete_space(&root_cookie, purged_id, "Purged")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    fixture.set_space_deleted_at(purged_id, old).await;
    fixture
        ._running
        .hosting
        .purge_expired_spaces()
        .await
        .expect("the purge");
    let active = fixture.create_space(&root_cookie, "Active").await;
    let active_id = active["id"].as_str().expect("an active Space id");

    for id in [expired_id, purged_id, active_id] {
        assert_eq!(
            fixture
                .post(
                    &format!("/api/host/admin/spaces/{id}/restore"),
                    DOMAIN,
                    Some(&root_cookie),
                    json!({})
                )
                .await
                .status(),
            StatusCode::NOT_FOUND,
            "{id} is not restorable"
        );
    }
}

#[tokio::test]
async fn a_failed_restore_cleanup_leaves_the_space_deleted_and_retryable() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Retry Restore").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    fixture.enter_space(&root_cookie, id, address).await;
    assert_eq!(
        fixture
            .delete_space(&root_cookie, id, "Retry Restore")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let path = fixture._running.hosting.space_path(space_id);
    let blocked_token = path.join("state/workers/blocked.token");
    std::fs::create_dir_all(blocked_token.parent().expect("the Worker directory"))
        .expect("the Worker directory");
    std::fs::create_dir(&blocked_token).expect("make Worker token removal fail");
    let restore_path = format!("/api/host/admin/spaces/{id}/restore");
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space(space_id)
            .await
            .expect("the Space")
            .expect("the retained row")
            .status,
        "deleted",
        "a credential cleanup failure must not activate the Space"
    );
    let database = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&format!(
            "sqlite://{}",
            path.join("db/neha.sqlite3").display()
        ))
        .await
        .expect("the Space database after credential cleanup");
    let sessions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sessions")
        .fetch_one(&database)
        .await
        .expect("the cleared Space Sessions");
    assert_eq!(
        sessions, 0,
        "Space credentials are cleared before Worker token removal"
    );
    database.close().await;

    let backup_path = path.with_extension("restore-backup");
    std::fs::rename(&path, &backup_path).expect("move the Space directory aside");
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "the Space directory must exist to restore"
    );
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().expect("an outside directory");
        std::os::unix::fs::symlink(outside.path(), &path).expect("the unsafe symlink");
        assert_eq!(
            fixture
                .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
                .await
                .status(),
            StatusCode::NOT_FOUND,
            "a symlink is not a Space directory"
        );
        std::fs::remove_file(&path).expect("remove the unsafe symlink");
    }
    std::fs::rename(&backup_path, &path).expect("repair the Space directory");
    std::fs::remove_dir(&blocked_token).expect("repair Worker token removal");
    assert_eq!(
        fixture
            .post(&restore_path, DOMAIN, Some(&root_cookie), json!({}))
            .await
            .status(),
        StatusCode::NO_CONTENT,
        "the same restore succeeds after the path is repaired"
    );
}

#[tokio::test]
async fn releasing_an_address_never_reuses_one_still_owned_by_a_space_row() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let (owner, owner_cookie) = fixture.account_cookie("release-owner@example.com", 3).await;
    let retained = fixture
        .create_space(&owner_cookie, "Retained Address")
        .await;
    let retained_id = retained["id"].as_str().expect("a retained Space id");
    let retained_address = retained["address"].as_str().expect("a retained address");
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, retained_id, "Retained Address")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let release = |address: &str| json!({"address": address});
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&owner_cookie),
                release(retained_address)
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release(retained_address)
            )
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert!(
        !fixture
            ._running
            .hosting
            .store()
            .address_free(retained_address)
            .await
            .expect("the address"),
        "the Space row still owns the address"
    );
    assert_eq!(
        fixture
            .create_space_with_address(&owner_cookie, "Too Early", retained_address)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/admin/spaces/{retained_id}/restore"),
                DOMAIN,
                Some(&root_cookie),
                json!({})
            )
            .await
            .status(),
        StatusCode::NO_CONTENT,
        "releasing the reservation does not prevent restoring its Space"
    );
    fixture
        .enter_space(&owner_cookie, retained_id, retained_address)
        .await;

    let purged = fixture.create_space(&owner_cookie, "Purged Address").await;
    let purged_id = purged["id"].as_str().expect("a purged Space id");
    let purged_address = purged["address"].as_str().expect("a purged address");
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, purged_id, "Purged Address")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let old = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture.set_space_deleted_at(purged_id, old).await;
    fixture
        ._running
        .hosting
        .purge_expired_spaces()
        .await
        .expect("the purge");
    assert_eq!(
        fixture
            .create_space_with_address(&owner_cookie, "Before Release", purged_address)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release(purged_address)
            )
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let reused = fixture
        .create_space_with_address(&owner_cookie, "After Release", purged_address)
        .await;
    assert_eq!(reused.status(), StatusCode::OK);
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release(purged_address)
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release("missing")
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                "/api/host/admin/spaces/release-address",
                DOMAIN,
                Some(&root_cookie),
                release("not a domain label!")
            )
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .active_owned(owner.id)
            .await
            .expect("the Owner's usage"),
        2
    );
}

#[tokio::test]
async fn purging_a_deleted_space_removes_its_directory_but_keeps_its_address_sealed() {
    let fixture = Fixture::start().await;
    let (owner, owner_cookie) = fixture.account_cookie("purge-owner@example.com", 1).await;
    let space = fixture.create_space(&owner_cookie, "Cold Space").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, id, "Cold Space")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let path = fixture._running.hosting.space_path(space_id);
    assert!(path.is_dir());
    assert!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the immediate sweep")
            .is_empty()
    );
    assert!(path.is_dir(), "a new deletion is retained for seven days");

    let expired = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture.set_space_deleted_at(id, expired).await;

    assert_eq!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the expired sweep"),
        [(space_id, address.to_owned())]
    );
    assert!(!path.exists());
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .space(space_id)
            .await
            .expect("the purged Space")
            .is_none()
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .sealed_address(address)
            .await
            .expect("the permanent address reservation")
    );
    assert_eq!(
        fixture
            .create_space_with_address(&owner_cookie, "Reused", address)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .active_owned(owner.id)
            .await
            .expect("the unused quota"),
        0
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_purge_keeps_the_row_and_retries_after_the_path_is_repaired() {
    let fixture = Fixture::start().await;
    let (_owner, owner_cookie) = fixture.account_cookie("retry-owner@example.com", 1).await;
    let space = fixture.create_space(&owner_cookie, "Retry Purge").await;
    let id = space["id"].as_str().expect("a Space id");
    let address = space["address"].as_str().expect("a Space address");
    let space_id: Id = id.parse().expect("a Space identifier");
    assert_eq!(
        fixture
            .delete_space(&owner_cookie, id, "Retry Purge")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let expired = neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000;
    fixture.set_space_deleted_at(id, expired).await;

    let path = fixture._running.hosting.space_path(space_id);
    let backup = path.with_extension("backup");
    let outside = tempfile::tempdir().expect("an outside directory");
    let marker = outside.path().join("keep");
    std::fs::write(&marker, b"keep").expect("the outside marker");
    std::fs::rename(&path, &backup).expect("move the cold directory aside");
    std::os::unix::fs::symlink(outside.path(), &path).expect("the unsafe symlink");

    assert!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the refused sweep")
            .is_empty()
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .space(space_id)
            .await
            .expect("the retained Space")
            .is_some(),
        "a directory failure must not delete the row"
    );
    assert!(path.is_symlink());
    assert!(marker.exists(), "the symlink target must not be removed");

    std::fs::remove_file(&path).expect("remove the unsafe symlink");
    std::fs::remove_dir_all(&backup).expect("remove the cold directory");
    assert_eq!(
        fixture
            ._running
            .hosting
            .purge_expired_spaces()
            .await
            .expect("the retry"),
        [(space_id, address.to_owned())]
    );
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .space(space_id)
            .await
            .expect("the purged Space")
            .is_none()
    );
    assert!(marker.exists());
    assert!(
        fixture
            ._running
            .hosting
            .store()
            .sealed_address(address)
            .await
            .expect("the permanent address reservation")
    );
}

#[tokio::test]
async fn an_owner_lists_active_space_members_and_a_member_cannot_read_them() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let space = fixture.create_space(&root_cookie, "Roster").await;
    let space_id = space["id"].as_str().expect("the Space id");

    let (member, member_cookie) = fixture
        .account_cookie_named("roster-member@example.com", "Roster Member", 1)
        .await;
    let (other, other_cookie) = fixture
        .account_cookie_named("roster-other@example.com", "Roster Other", 1)
        .await;
    let (left, left_cookie) = fixture
        .account_cookie_named("roster-left@example.com", "Roster Left", 1)
        .await;
    for cookie in [&member_cookie, &other_cookie, &left_cookie] {
        let invitation = fixture
            .create_space_invitation(&root_cookie, space_id)
            .await;
        let accepted = fixture
            .accept_space_invitation(cookie, &space_invitation_token(&invitation))
            .await;
        assert_eq!(accepted.status(), StatusCode::OK);
    }
    let departed = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&left_cookie),
            json!({}),
        )
        .await;
    assert_eq!(departed.status(), StatusCode::NO_CONTENT);

    let listed = fixture.list_space_members(&root_cookie, space_id).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the Member roster");
    let members = listed["members"].as_array().expect("Members");
    assert_eq!(members.len(), 3);
    assert_eq!(members[0]["account_id"], owner["id"]);
    assert_eq!(members[0]["email"], json!("owner@example.com"));
    assert_eq!(members[0]["display_name"], json!("Owner"));
    assert_eq!(members[0]["role"], json!("owner"));
    assert!(members[0]["joined_at"].as_i64().is_some());
    for (account, email, display_name) in [
        (member.id, "roster-member@example.com", "Roster Member"),
        (other.id, "roster-other@example.com", "Roster Other"),
    ] {
        let entry = members
            .iter()
            .find(|entry| entry["account_id"] == account.to_string())
            .expect("the active Member");
        assert_eq!(entry["email"], json!(email));
        assert_eq!(entry["display_name"], json!(display_name));
        assert_eq!(entry["role"], json!("member"));
        assert!(entry["joined_at"].as_i64().is_some());
    }
    assert!(
        members
            .iter()
            .all(|entry| entry["account_id"] != left.id.to_string())
    );

    for cookie in [&member_cookie, &other_cookie, &left_cookie] {
        assert_eq!(
            fixture.list_space_members(cookie, space_id).await.status(),
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        fixture
            .list_space_members(&root_cookie, "not-a-space")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .get(
                &format!("/api/host/spaces/{space_id}/members"),
                DOMAIN,
                None,
            )
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn an_owner_removes_one_member_without_touching_other_spaces() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let owner = fixture
        .get("/api/host/me", DOMAIN, Some(&root_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Owner");
    let owner_id: Id = owner["id"].as_str().expect("the Owner id").parse().unwrap();
    let first = fixture.create_space(&root_cookie, "Remove First").await;
    let second = fixture.create_space(&root_cookie, "Keep Second").await;
    let first_id = first["id"].as_str().expect("the first Space id");
    let first_address = first["address"].as_str().expect("the first address");
    let second_id = second["id"].as_str().expect("the second Space id");
    let second_address = second["address"].as_str().expect("the second address");

    let (member, member_cookie) = fixture
        .account_cookie_named("removed@example.com", "Removed Member", 2)
        .await;
    let (successor, successor_cookie) = fixture
        .account_cookie_named("successor@example.com", "Successor", 1)
        .await;
    let (outsider, outsider_cookie) = fixture
        .account_cookie_named("other-space@example.com", "Other Space", 1)
        .await;
    for (space_id, cookie) in [
        (first_id, &member_cookie),
        (second_id, &member_cookie),
        (first_id, &successor_cookie),
        (second_id, &outsider_cookie),
    ] {
        let invitation = fixture
            .create_space_invitation(&root_cookie, space_id)
            .await;
        let accepted = fixture
            .accept_space_invitation(cookie, &space_invitation_token(&invitation))
            .await;
        assert_eq!(accepted.status(), StatusCode::OK);
    }
    let (first_host, first_cookie) = fixture
        .enter_space(&member_cookie, first_id, first_address)
        .await;
    let (second_host, second_cookie) = fixture
        .enter_space(&member_cookie, second_id, second_address)
        .await;
    let (_, successor_space_cookie) = fixture
        .enter_space(&successor_cookie, first_id, first_address)
        .await;
    let (_, outsider_space_cookie) = fixture
        .enter_space(&outsider_cookie, second_id, second_address)
        .await;
    let mut socket = authenticated_space_socket(&fixture, &first_host, &first_cookie).await;

    let entered = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/enter"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(entered.status(), StatusCode::OK);
    let old_handoff = entered.json::<Value>().await.expect("an old handoff");
    let old_handoff = reqwest::Url::parse(old_handoff["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let before = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member before removal");
    let root_sessions = fixture
        ._running
        .hosting
        .store()
        .session_ids(member.id)
        .await
        .expect("the root Sessions");

    assert_eq!(
        fixture
            .remove_space_member(&root_cookie, first_id, owner_id)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .remove_space_member(&member_cookie, first_id, successor.id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .remove_space_member(&root_cookie, first_id, outsider.id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .remove_space_member(&root_cookie, first_id, Id::new())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let wrong_origin = fixture
        .client
        .post(format!(
            "{}/api/host/spaces/{first_id}/members/{}/remove",
            fixture.base, member.id
        ))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &root_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("the cross-origin removal");
    assert_eq!(wrong_origin.status(), StatusCode::FORBIDDEN);

    let stale_invitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let removed = fixture
        .remove_space_member(&root_cookie, first_id, member.id)
        .await;
    assert_eq!(removed.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        fixture
            .accept_space_invitation(&member_cookie, &space_invitation_token(&stale_invitation))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_space_session_revoked(&mut socket).await;
    assert_eq!(
        fixture
            .list_space_members(&member_cookie, first_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{first_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&first_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let old_code = old_handoff
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("the old code");
    let refused = fixture
        .get(&format!("/__auth?code={old_code}"), &first_host, None)
        .await;
    assert!(refused.status().is_redirection());
    assert!(
        refused
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("auth=failed"))
    );

    assert_eq!(
        fixture
            .get("/api/me", &second_host, Some(&second_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &second_host, Some(&outsider_space_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&successor_space_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{second_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::OK
    );
    let after = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member after removal");
    assert_eq!(after["space_quota"], before["space_quota"]);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .session_ids(member.id)
            .await
            .expect("the root Sessions after removal"),
        root_sessions
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK
    );

    let listed = fixture.list_space_members(&root_cookie, first_id).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the remaining Members");
    let members = listed["members"].as_array().expect("Members");
    assert_eq!(members.len(), 2);
    assert_eq!(members[0]["account_id"], owner["id"]);
    assert_eq!(members[1]["account_id"], successor.id.to_string());
    assert_eq!(
        fixture
            .remove_space_member(&root_cookie, first_id, member.id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    let reinvitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&reinvitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the new handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (_, new_cookie) = fixture.exchange_handoff(&handoff, first_address).await;
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&new_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&first_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .get("/api/me", &second_host, Some(&second_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    let listed = fixture.list_space_members(&root_cookie, first_id).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed = listed.json::<Value>().await.expect("the restored roster");
    assert!(
        listed["members"]
            .as_array()
            .expect("Members")
            .iter()
            .any(|entry| entry["account_id"] == member.id.to_string())
    );
}

#[tokio::test]
async fn concurrent_removals_are_safe_and_revoke_access_before_cleanup_finishes() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture
        .create_space(&root_cookie, "Concurrent Remove")
        .await;
    let space_id = space["id"].as_str().expect("the Space id").to_owned();
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture
        .account_cookie_named("concurrent-remove@example.com", "Concurrent Remove", 1)
        .await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, &space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let member_local = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        runtime
            .server
            .identity
            .delegated_account(
                crate::server::DELEGATED_ISSUER,
                &fixture._running.hosting.subject(space_key, member.id),
            )
            .await
            .expect("the Member identity")
            .expect("the local Member")
    };
    let (reached, release) =
        crate::commands::member_leave::pause_member_leave_for_test(member_local.id);
    let path = format!("/api/host/spaces/{space_id}/members/{}/remove", member.id);
    let first = {
        let client = fixture.client.clone();
        let base = fixture.base.clone();
        let cookie = root_cookie.clone();
        let path = path.clone();
        tokio::spawn(async move {
            client
                .post(format!("{base}{path}"))
                .header(reqwest::header::HOST, DOMAIN)
                .header(reqwest::header::ORIGIN, ORIGIN)
                .header(reqwest::header::COOKIE, cookie)
                .json(&json!({}))
                .send()
                .await
                .expect("the first removal")
        })
    };
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the removal pauses inside Space cleanup");
    let spaces = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member's remaining Spaces");
    assert_eq!(
        fixture
            .list_space_members(&member_cookie, &space_id)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        spaces["spaces"]
            .as_array()
            .expect("Spaces")
            .iter()
            .all(|space| space["id"] != space_id)
    );
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&space_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let second = {
        let client = fixture.client.clone();
        let base = fixture.base.clone();
        let cookie = root_cookie.clone();
        tokio::spawn(async move {
            client
                .post(format!("{base}{path}"))
                .header(reqwest::header::HOST, DOMAIN)
                .header(reqwest::header::ORIGIN, ORIGIN)
                .header(reqwest::header::COOKIE, cookie)
                .json(&json!({}))
                .send()
                .await
                .expect("the second removal")
        })
    };
    release.notify_one();
    let first = first.await.expect("the first removal task");
    let second = second.await.expect("the second removal task");
    let mut statuses = [first.status(), second.status()];
    statuses.sort_by_key(|status| status.as_u16());
    assert_eq!(statuses, [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND]);
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{space_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .get("/api/host/me", DOMAIN, Some(&root_cookie))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_member_leaves_one_space_without_revoking_other_spaces() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let first = fixture.create_space(&root_cookie, "Leave First").await;
    let second = fixture.create_space(&root_cookie, "Keep Second").await;
    let first_id = first["id"].as_str().expect("the first Space id");
    let first_address = first["address"].as_str().expect("the first address");
    let second_id = second["id"].as_str().expect("the second Space id");
    let second_address = second["address"].as_str().expect("the second address");
    let first_key: Id = first_id.parse().expect("the first Space key");
    let second_key: Id = second_id.parse().expect("the second Space key");

    let (member, member_cookie) = fixture.account_cookie("leaving@example.com", 2).await;
    let (outsider, outsider_cookie) = fixture.account_cookie("outsider@example.com", 1).await;
    let before = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member before leaving");
    let root_sessions = fixture
        ._running
        .hosting
        .store()
        .session_ids(member.id)
        .await
        .expect("the root Sessions");

    let first_invitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let first_token = space_invitation_token(&first_invitation);
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &first_token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the first handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (first_host, first_cookie) = fixture.exchange_handoff(&handoff, first_address).await;

    let second_invitation = fixture
        .create_space_invitation(&root_cookie, second_id)
        .await;
    let second_token = space_invitation_token(&second_invitation);
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &second_token)
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the second handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (second_host, second_cookie) = fixture.exchange_handoff(&handoff, second_address).await;

    let mut old_handoffs = Vec::new();
    for _ in 0..2 {
        let entered = fixture
            .post(
                &format!("/api/host/spaces/{first_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await;
        assert_eq!(entered.status(), StatusCode::OK);
        let entered = entered.json::<Value>().await.expect("an unused handoff");
        old_handoffs.push(
            reqwest::Url::parse(entered["url"].as_str().expect("a handoff URL"))
                .expect("a handoff URL"),
        );
    }
    let mut socket = authenticated_space_socket(&fixture, &first_host, &first_cookie).await;

    let owner_leave = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/leave"),
            DOMAIN,
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(owner_leave.status(), StatusCode::FORBIDDEN);
    let outsider_leave = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/leave"),
            DOMAIN,
            Some(&outsider_cookie),
            json!({}),
        )
        .await;
    assert_eq!(outsider_leave.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(first_key, outsider.id)
            .await
            .expect("the outsider Membership"),
        None
    );
    let wrong_origin = fixture
        .client
        .post(format!("{}/api/host/spaces/{first_id}/leave", fixture.base))
        .header(reqwest::header::HOST, DOMAIN)
        .header(reqwest::header::ORIGIN, "https://evil.test")
        .header(reqwest::header::COOKIE, &member_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("the cross-origin leave");
    assert_eq!(wrong_origin.status(), StatusCode::FORBIDDEN);

    let path = format!("/api/host/spaces/{first_id}/leave");
    let (first_leave, second_leave) = tokio::join!(
        fixture.post(&path, DOMAIN, Some(&member_cookie), json!({})),
        fixture.post(&path, DOMAIN, Some(&member_cookie), json!({}))
    );
    assert_eq!(first_leave.status(), StatusCode::NO_CONTENT);
    assert_eq!(second_leave.status(), StatusCode::NO_CONTENT);
    assert_space_session_revoked(&mut socket).await;

    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&first_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .get("/api/me", &second_host, Some(&second_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .post(
                &format!("/api/host/spaces/{first_id}/enter"),
                DOMAIN,
                Some(&member_cookie),
                json!({}),
            )
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let old_handoff = old_handoffs[0]
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("the old code");
    let refused = fixture
        .get(&format!("/__auth?code={old_handoff}"), &first_host, None)
        .await;
    assert!(refused.status().is_redirection());
    assert!(
        refused
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("auth=failed"))
    );

    let listed = fixture
        .get("/api/host/spaces", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the remaining Spaces");
    let spaces = listed["spaces"].as_array().expect("Spaces");
    assert_eq!(spaces.len(), 1);
    assert_eq!(spaces[0]["id"], second_id);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(first_key, member.id)
            .await
            .expect("the left Membership"),
        None
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .session_ids(member.id)
            .await
            .expect("the root Sessions after leaving"),
        root_sessions
    );
    let after = fixture
        .get("/api/host/me", DOMAIN, Some(&member_cookie))
        .await
        .json::<Value>()
        .await
        .expect("the Member after leaving");
    assert_eq!(after["space_quota"], before["space_quota"]);

    let database = format!(
        "sqlite:{}",
        fixture._directory.path().join("host/host.db").display()
    );
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database)
        .await
        .expect("the host database");
    let left: Option<i64> = sqlx::query_scalar(
        "SELECT left_at FROM space_members WHERE space_id = ? AND account_id = ?",
    )
    .bind(first_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the retained Membership");
    assert!(left.is_some());
    let cleaned: Option<i64> = sqlx::query_scalar(
        "SELECT cleanup_completed_at FROM space_members WHERE space_id = ? AND account_id = ?",
    )
    .bind(first_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the cleanup marker");
    assert!(cleaned.is_some());
    let first_sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_sessions WHERE space_id = ? AND account_id = ?",
    )
    .bind(first_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the first Space sessions");
    let second_sessions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_sessions WHERE space_id = ? AND account_id = ?",
    )
    .bind(second_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the second Space sessions");
    assert_eq!(first_sessions, 0);
    assert_eq!(second_sessions, 1);
    pool.close().await;

    let reinvitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let reinvited = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&reinvitation))
        .await;
    assert_eq!(reinvited.status(), StatusCode::OK);
    let reinvited = reinvited.json::<Value>().await.expect("the new handoff");
    let handoff = reqwest::Url::parse(reinvited["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (_, new_first_cookie) = fixture.exchange_handoff(&handoff, first_address).await;
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&new_first_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .get("/api/me", &first_host, Some(&first_cookie))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let old_handoff = old_handoffs[1]
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("the second old code");
    let still_refused = fixture
        .get(&format!("/__auth?code={old_handoff}"), &first_host, None)
        .await;
    assert!(still_refused.status().is_redirection());
    assert!(
        still_refused
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("auth=failed"))
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(first_key, member.id)
            .await
            .expect("the restored Membership")
            .as_deref(),
        Some("member")
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(second_key, member.id)
            .await
            .expect("the untouched Membership")
            .as_deref(),
        Some("member")
    );

    let successor_invitation = fixture
        .create_space_invitation(&root_cookie, first_id)
        .await;
    let accepted = fixture
        .accept_space_invitation_named(
            &outsider_cookie,
            &space_invitation_token(&successor_invitation),
            Some("Outsider"),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted
        .json::<Value>()
        .await
        .expect("the successor handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, first_address).await;
    let (group, member_local, outsider_local) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&first_key)
            .cloned()
            .expect("the restored Space");
        let server = &runtime.server;
        let member_local = server
            .identity
            .delegated_account(
                crate::server::DELEGATED_ISSUER,
                &fixture._running.hosting.subject(first_key, member.id),
            )
            .await
            .expect("the restored Member identity")
            .expect("the restored local Member");
        let outsider_local = server
            .identity
            .delegated_account(
                crate::server::DELEGATED_ISSUER,
                &fixture._running.hosting.subject(first_key, outsider.id),
            )
            .await
            .expect("the successor identity")
            .expect("the local successor");
        let group = execute_test_command(
            server,
            &member_local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Second Membership".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                public: false,
            }),
        )
        .await
        .expect("the second Membership's Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");
        execute_test_command(
            server,
            &member_local,
            CommandCall::GroupMemberAdd {
                group,
                member: neha::record::GroupMemberRef::User {
                    id: outsider_local.id,
                },
            },
        )
        .await
        .expect("the Group successor");
        (group, member_local, outsider_local)
    };
    let second_leave = fixture
        .post(
            &format!("/api/host/spaces/{first_id}/leave"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(second_leave.status(), StatusCode::NO_CONTENT);
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&first_key)
        .cloned()
        .expect("the Space after the second leave");
    let state = runtime.server.state.lock().unwrap();
    assert!(!state.users.contains_key(&member_local.id));
    assert_eq!(state.groups[&group].owner, outsider_local.id);
    assert!(!state.groups[&group].members.iter().any(|member| {
        member.member
            == neha::record::GroupMemberRef::User {
                id: member_local.id,
            }
    }));
}

async fn execute_test_command(
    server: &crate::server::SpaceServer,
    account: &crate::identity::Account,
    command: CommandCall,
) -> Result<Value, crate::server::ApiError> {
    let session = crate::identity::Session {
        id: Id::new(),
        kind: "test".to_owned(),
        name: String::new(),
        created_at: 0,
        last_seen: 0,
    };
    crate::commands::execute(
        &server.command_context(),
        account,
        &session,
        Id::new(),
        command,
    )
    .await
    .map(|outcome| outcome.result)
}

async fn append_test_page(
    server: &crate::server::SpaceServer,
    bot: Id,
    chat: Id,
    owner: Id,
    page: Id,
    title: &str,
) {
    let created = neha::record::EventDraft::new(
        EventKind::PageCreated,
        Author::Bot(bot),
        json!({
            "page": page,
            "owner": owner,
            "bot": bot,
            "source_chat": chat,
            "title": title,
        }),
    )
    .acting(owner);
    crate::commands::append(
        &server.store,
        &server.state,
        Id::new(),
        "test-page-created".to_owned(),
        vec![created],
        None,
        None,
    )
    .await
    .expect("the Page creation");
    let saved = neha::record::EventDraft::new(
        EventKind::PageSaved,
        Author::Bot(bot),
        json!({
            "page": page,
            "version": 1,
            "sha256": "a".repeat(64),
            "size": 3,
            "media_type": neha::record::PAGE_MEDIA_TYPE,
        }),
    )
    .acting(owner);
    crate::commands::append(
        &server.store,
        &server.state,
        Id::new(),
        "test-page-saved".to_owned(),
        vec![saved],
        None,
        None,
    )
    .await
    .expect("the Page save");
}

#[tokio::test]
async fn leaving_disposes_member_resources_and_replays_the_same_state() {
    member_departure_disposes_resources_and_replays_the_same_state(false).await;
}

#[tokio::test]
async fn removing_disposes_member_resources_and_replays_the_same_state() {
    member_departure_disposes_resources_and_replays_the_same_state(true).await;
}

async fn member_departure_disposes_resources_and_replays_the_same_state(owner_removes: bool) {
    let deleted_workers = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = Arc::clone(&deleted_workers);
    let supervisor = Router::new()
        .route("/v1/workers", post(|| async { StatusCode::NO_CONTENT }))
        .route(
            "/v1/workers/{computer}",
            delete(
                move |axum::extract::Path(computer): axum::extract::Path<String>| {
                    let recorded = Arc::clone(&recorded);
                    async move {
                        recorded.lock().unwrap().push(computer);
                        StatusCode::NO_CONTENT
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Supervisor listener");
    let supervisor_address = listener.local_addr().expect("a Supervisor address");
    let supervisor_task = tokio::spawn(async move {
        let _ = axum::serve(listener, supervisor).await;
    });
    let config = crate::workers::WorkerConfig::for_test(
        format!("http://{supervisor_address}"),
        "supervisor-token",
        false,
        Duration::from_secs(600),
    );
    let fixture = Fixture::start_with(Some(config)).await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Resource Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (owner_host, owner_cookie) = fixture.enter_space(&root_cookie, space_id, address).await;

    let (member, member_cookie) = fixture.account_cookie("resources@example.com", 1).await;
    let (other, other_root_cookie) = fixture
        .account_cookie_named("successor@example.com", "Successor", 1)
        .await;
    let member_invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&member_invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the Member handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, space_cookie) = fixture.exchange_handoff(&handoff, address).await;
    let other_invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(
            &other_root_cookie,
            &space_invitation_token(&other_invitation),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted
        .json::<Value>()
        .await
        .expect("the successor handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (other_host, other_space_cookie) = fixture.exchange_handoff(&handoff, address).await;

    let (
        member_local_id,
        shared_page,
        private_page,
        shared_bot_page,
        shared_bot_private_page,
        transferred_group,
        empty_group,
        other_group,
        history,
        space_computer,
    ) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let member_subject = fixture._running.hosting.subject(space_key, member.id);
        let other_subject = fixture._running.hosting.subject(space_key, other.id);
        let member_local = server
            .identity
            .delegated_account(crate::server::DELEGATED_ISSUER, &member_subject)
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let other_local = server
            .identity
            .delegated_account(crate::server::DELEGATED_ISSUER, &other_subject)
            .await
            .expect("the successor identity")
            .expect("the local successor");
        let owner_local = server
            .identity
            .owner_account()
            .await
            .expect("the Owner identity")
            .expect("the local Owner");

        let pairing = server
            .identity
            .begin_pairing(
                "Laptop",
                "/tmp/neha-leave-laptop",
                "local-computer-token",
                "poll-secret",
            )
            .await
            .expect("the pairing");
        let local = execute_test_command(
            server,
            &member_local,
            CommandCall::ComputerAdd { code: pairing.code },
        )
        .await
        .expect("the Local Computer");
        let local_id: Id = local["id"]
            .as_str()
            .expect("the Local Computer id")
            .parse()
            .expect("a Local Computer identifier");
        assert_eq!(
            server
                .identity
                .authenticate_computer("local-computer-token")
                .await
                .expect("the Local credential"),
            Some(local_id)
        );

        let hosted = execute_test_command(
            server,
            &member_local,
            CommandCall::ComputerCreate(neha::surface::ComputerCreate {
                name: "Desktop".to_owned(),
                sharing: neha::record::ComputerSharing::Exclusive,
            }),
        )
        .await
        .expect("the Hosted Computer");
        let hosted_id: Id = hosted["id"]
            .as_str()
            .expect("the Hosted Computer id")
            .parse()
            .expect("a Hosted Computer identifier");
        let hosted_workspace =
            std::path::PathBuf::from(hosted["workspace"].as_str().expect("the Workspace"));
        assert!(hosted_workspace.is_dir());
        let space_computer = Id::new();
        let space_workspace = server.home.workspace_dir(space_computer);
        std::fs::create_dir_all(&space_workspace).expect("the Space Computer Workspace");
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "test-space-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(member_local.id),
                json!({
                    "computer": space_computer,
                    "owner": member_local.id,
                    "kind": "hosted",
                    "workspace": space_workspace,
                    "name": "Space Computer",
                    "sharing": "shared",
                    "space": true,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Space Computer");

        let bot = execute_test_command(
            server,
            &member_local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                name: "Worker".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(local_id)),
                thinking: None,
                model: None,
                picture: None,
            }),
        )
        .await
        .expect("the Bot");
        let bot_id: Id = bot["bot"]["id"]
            .as_str()
            .expect("the Bot id")
            .parse()
            .expect("a Bot identifier");
        let chat_id: Id = bot["chat"]["id"]
            .as_str()
            .expect("the Chat id")
            .parse()
            .expect("a Chat identifier");
        execute_test_command(
            server,
            &member_local,
            CommandCall::BotSharing(neha::surface::BotSharing {
                bot: bot_id,
                access: neha::record::BotAccess::Named {
                    users: vec![other_local.id],
                },
            }),
        )
        .await
        .expect("the shared Bot");
        let other_chat =
            execute_test_command(server, &other_local, CommandCall::ChatOpen { bot: bot_id })
                .await
                .expect("the other User's Chat");
        let other_chat_id: Id = other_chat["chat"]["id"]
            .as_str()
            .expect("the other Chat id")
            .parse()
            .expect("a Chat identifier");
        let shared_bot_page = Id::new();
        append_test_page(
            server,
            bot_id,
            other_chat_id,
            other_local.id,
            shared_bot_page,
            "Belongs to the other User",
        )
        .await;
        execute_test_command(
            server,
            &other_local,
            CommandCall::PageSharing {
                page: shared_bot_page,
                access: neha::record::PageAccess::Space,
            },
        )
        .await
        .expect("the other User's shared Page");
        let shared_bot_private_page = Id::new();
        append_test_page(
            server,
            bot_id,
            other_chat_id,
            other_local.id,
            shared_bot_private_page,
            "Private archived Page",
        )
        .await;

        let vault = execute_test_command(
            server,
            &member_local,
            CommandCall::VaultSet(neha::surface::VaultSet {
                kind: neha::vault::VaultKind::Secret,
                name: "resource-key".to_owned(),
                label: "Resource key".to_owned(),
                hint: "for the resource test".to_owned(),
                value: "resource-secret".to_owned().into(),
            }),
        )
        .await
        .expect("the Vault entry");
        let vault_entry: Id = vault["entry"]
            .as_str()
            .expect("the Vault entry id")
            .parse()
            .expect("a Vault entry identifier");
        assert_eq!(
            server
                .store
                .vault_values_for(&[vault_entry])
                .await
                .expect("the sealed Vault value")
                .len(),
            1
        );

        let space_mcp = execute_test_command(
            server,
            &owner_local,
            CommandCall::McpAdd(neha::surface::McpAdd {
                name: "space-mcp".to_owned(),
                url: "https://example.com/space".to_owned(),
                scope: neha::record::McpScope::Space,
                credential: None,
                probe_only: false,
            }),
        )
        .await
        .expect("the Space MCP server");
        let space_mcp_id: Id = space_mcp["server"]
            .as_str()
            .expect("the Space MCP id")
            .parse()
            .expect("an MCP identifier");
        server
            .secrets
            .store_mcp_credential(space_mcp_id, None, "space-secret")
            .expect("the Space credential");
        server
            .secrets
            .store_mcp_credential(space_mcp_id, Some(member_local.id), "member-secret")
            .expect("the Member credential");
        let personal_mcp = execute_test_command(
            server,
            &member_local,
            CommandCall::McpAdd(neha::surface::McpAdd {
                name: "member-mcp".to_owned(),
                url: "https://example.com/personal".to_owned(),
                scope: neha::record::McpScope::User,
                credential: None,
                probe_only: false,
            }),
        )
        .await
        .expect("the personal MCP server");
        let personal_mcp_id: Id = personal_mcp["server"]
            .as_str()
            .expect("the personal MCP id")
            .parse()
            .expect("an MCP identifier");
        server
            .secrets
            .store_mcp_credential(personal_mcp_id, Some(member_local.id), "personal-secret")
            .expect("the personal credential");

        let standing = crate::standing::StandingOps {
            store: &server.store,
            state: &server.state,
            events: &server.events,
            runs: &server.runs,
            links: &server.links,
            expiry: &server.expiry,
            control: &server.standing,
            server: None,
        }
        .create(
            Id::new(),
            "test-standing-create".to_owned(),
            bot_id,
            chat_id,
            member_local.id,
            "Daily".to_owned(),
            neha::record::StandingTrigger::Schedule(neha::record::StandingSchedule {
                every_seconds: Some(3600),
                ..Default::default()
            }),
            "do the daily work".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .expect("the Standing Work");

        let shared_page = Id::new();
        append_test_page(
            server,
            bot_id,
            chat_id,
            member_local.id,
            shared_page,
            "Shared",
        )
        .await;
        execute_test_command(
            server,
            &member_local,
            CommandCall::PageSharing {
                page: shared_page,
                access: neha::record::PageAccess::Space,
            },
        )
        .await
        .expect("the shared Page");
        let private_page = Id::new();
        append_test_page(
            server,
            bot_id,
            chat_id,
            member_local.id,
            private_page,
            "Private",
        )
        .await;

        let transferred_group = execute_test_command(
            server,
            &member_local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Transferred".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                public: false,
            }),
        )
        .await
        .expect("the transferred Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");
        execute_test_command(
            server,
            &member_local,
            CommandCall::GroupMemberAdd {
                group: transferred_group,
                member: neha::record::GroupMemberRef::User { id: other_local.id },
            },
        )
        .await
        .expect("the Group successor");
        let history = Id::new();
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "test-group-history".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::MessageAdded,
                Author::User(member_local.id),
                json!({"message": history, "chat": transferred_group, "text": "keep this history"}),
            )],
            None,
            None,
        )
        .await
        .expect("the Group history");
        let empty_group = execute_test_command(
            server,
            &member_local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Empty".to_owned(),
                users: Vec::new(),
                bots: Vec::new(),
                public: false,
            }),
        )
        .await
        .expect("the empty Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");
        let other_group = execute_test_command(
            server,
            &other_local,
            CommandCall::GroupCreate(neha::surface::GroupCreate {
                name: "Other Owner".to_owned(),
                users: vec![member_local.id],
                bots: Vec::new(),
                public: false,
            }),
        )
        .await
        .expect("the other Group")["group"]
            .as_str()
            .expect("the Group id")
            .parse::<Id>()
            .expect("a Group identifier");

        assert!(
            server
                .state
                .lock()
                .unwrap()
                .standing_work
                .contains_key(&standing.work)
        );
        assert!(server.state.lock().unwrap().bots.contains_key(&bot_id));
        assert!(
            server
                .state
                .lock()
                .unwrap()
                .pages
                .contains_key(&private_page)
        );
        assert!(
            server
                .state
                .lock()
                .unwrap()
                .pages
                .contains_key(&shared_page)
        );
        assert_eq!(
            server
                .secrets
                .mcp_credential(personal_mcp_id, Some(member_local.id))
                .expect("the personal credential before leaving"),
            Some("personal-secret".to_owned())
        );
        server
            .push
            .subscribe(
                member_local.id,
                Id::new(),
                "https://push.example.com/leaving-member".to_owned(),
                "BLn9b-VR0ca83knDNZ32dCHGyjJp-1riX9ZTN40MqV8K_LpQmLqxC_DoHvqvFXO_nGdAB4W9dogZb_sM-uV4JbY".to_owned(),
                "_ordMnz7uTCmrpBTeUV4Bw".to_owned(),
                None,
            )
            .expect("the old push subscription");
        assert!(
            server
                .push
                .has_account_subscription_for_test(member_local.id)
        );
        server.push.fail_account_cleanup_for_test();
        let bot_token = server
            .state
            .lock()
            .unwrap()
            .issue_bot_token(crate::state::BotToken {
                bot: bot_id,
                chat: chat_id,
                run: Id::new(),
                acting: member_local.id,
                expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
            });
        let mut socket = authenticated_space_socket(&fixture, &space_host, &space_cookie).await;

        let left = if owner_removes {
            fixture
                .remove_space_member(&root_cookie, space_id, member.id)
                .await
        } else {
            fixture
                .post(
                    &format!("/api/host/spaces/{space_id}/leave"),
                    DOMAIN,
                    Some(&member_cookie),
                    json!({}),
                )
                .await
        };
        assert_eq!(left.status(), StatusCode::SERVICE_UNAVAILABLE);
        let pending_message = if owner_removes {
            "成员已移除，清理将在后台完成"
        } else {
            "你已离开，清理将在后台完成"
        };
        assert_eq!(
            left.json::<Value>().await.expect("the pending cleanup"),
            json!({"code": "cleanup_pending", "message": pending_message})
        );
        assert_space_session_revoked(&mut socket).await;
        assert!(
            server
                .push
                .has_account_subscription_for_test(member_local.id)
        );
        assert_eq!(
            fixture
                .get("/api/me", &owner_host, Some(&owner_cookie))
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            fixture
                .get("/api/me", &other_host, Some(&other_space_cookie))
                .await
                .status(),
            StatusCode::OK
        );
        fixture
            ._running
            .hosting
            .retry_pending_member_cleanups()
            .await
            .expect("the still-failing background retry");
        assert_eq!(
            fixture
                .get("/api/me", &owner_host, Some(&owner_cookie))
                .await
                .status(),
            StatusCode::OK
        );
        server.push.clear_account_cleanup_failure_for_test();
        fixture
            ._running
            .hosting
            .retry_pending_member_cleanups()
            .await
            .expect("the successful background retry");
        assert!(
            !server
                .push
                .has_account_subscription_for_test(member_local.id)
        );
        let refused_bot = fixture
            .client
            .post(format!("{}/api/bot/messages", fixture.base))
            .header(reqwest::header::HOST, &space_host)
            .header(reqwest::header::ORIGIN, format!("https://{space_host}"))
            .header(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {bot_token}"),
            )
            .json(&json!({"chat": chat_id, "text": "must not send"}))
            .send()
            .await
            .expect("the departed Member's Bot token");
        assert_eq!(refused_bot.status(), StatusCode::UNAUTHORIZED);

        {
            let state = server.state.lock().unwrap();
            assert!(!state.users.contains_key(&member_local.id));
            assert!(!state.bots.contains_key(&bot_id));
            assert!(!state.computers.contains_key(&local_id));
            assert!(!state.computers.contains_key(&hosted_id));
            assert!(!state.computers.contains_key(&space_computer));
            assert!(!state.standing_work.contains_key(&standing.work));
            assert!(!state.pages.contains_key(&private_page));
            let page = state.pages.get(&shared_page).expect("the transferred Page");
            assert_eq!(page.view.owner, owner_local.id);
            assert!(page.view.read_only);
            assert_eq!(page.view.access, neha::record::PageAccess::Space);
            let other_page = state
                .pages
                .get(&shared_bot_page)
                .expect("the other User's Page survives the Bot");
            assert_eq!(other_page.view.owner, other_local.id);
            assert!(other_page.view.read_only);
            assert_eq!(other_page.view.access, neha::record::PageAccess::Space);
            assert!(state.reads_page(shared_bot_page, other_local.id).is_some());
            assert!(state.pages[&shared_bot_private_page].view.read_only);
            assert_eq!(
                state.pages[&shared_bot_private_page].view.access,
                neha::record::PageAccess::OwnerOnly
            );
            assert_eq!(
                state
                    .groups
                    .get(&transferred_group)
                    .expect("the Group")
                    .owner,
                other_local.id
            );
            assert!(!state.groups.contains_key(&empty_group));
            assert_eq!(
                state
                    .groups
                    .get(&other_group)
                    .expect("the other Group")
                    .owner,
                other_local.id
            );
            assert!(
                !state
                    .groups
                    .values()
                    .any(|group| group.members.iter().any(|member| member.member
                        == neha::record::GroupMemberRef::User {
                            id: member_local.id
                        }))
            );
            assert!(state.messages.iter().any(|message| message.id == history));
            assert!(
                state
                    .mcps
                    .iter()
                    .all(|server| server.server != personal_mcp_id)
            );
            assert!(
                state
                    .mcps
                    .iter()
                    .any(|server| server.server == space_mcp_id)
            );
        }

        assert_eq!(
            server
                .identity
                .authenticate_computer("local-computer-token")
                .await
                .expect("the revoked Local credential"),
            None
        );
        assert!(
            server
                .store
                .vault_values_for(&[vault_entry])
                .await
                .expect("the removed Vault values")
                .is_empty()
        );
        assert_eq!(
            server
                .secrets
                .mcp_credential(personal_mcp_id, Some(member_local.id))
                .expect("the removed personal credential"),
            None
        );
        assert_eq!(
            server
                .secrets
                .mcp_credential(space_mcp_id, Some(member_local.id))
                .expect("the removed Member slot"),
            None
        );
        assert_eq!(
            server
                .secrets
                .mcp_credential(space_mcp_id, None)
                .expect("the retained Space credential"),
            Some("space-secret".to_owned())
        );
        assert!(!hosted_workspace.exists());
        assert!(!space_workspace.exists());
        assert!(
            deleted_workers
                .lock()
                .unwrap()
                .contains(&hosted_id.to_string())
        );
        assert!(
            deleted_workers
                .lock()
                .unwrap()
                .contains(&space_computer.to_string())
        );
        assert!(
            execute_test_command(
                server,
                &owner_local,
                CommandCall::PageRename {
                    page: shared_page,
                    title: "Changed".to_owned(),
                },
            )
            .await
            .is_ok()
        );

        (
            member_local.id,
            shared_page,
            private_page,
            shared_bot_page,
            shared_bot_private_page,
            transferred_group,
            empty_group,
            other_group,
            history,
            space_computer,
        )
    };

    let old_runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .remove(&space_key);
    drop(
        fixture
            ._running
            .hosting
            .opening
            .lock()
            .await
            .remove(&space_key),
    );
    drop(old_runtime);
    fixture.enter_space(&root_cookie, space_id, address).await;
    {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_key)
            .cloned()
            .expect("the replayed Space");
        let state = runtime.server.state.lock().unwrap();
        assert!(state.pages.contains_key(&shared_page));
        assert!(!state.pages.contains_key(&private_page));
        assert!(!state.computers.contains_key(&space_computer));
        assert!(state.pages[&shared_page].view.read_only);
        assert!(state.pages[&shared_bot_page].view.read_only);
        assert_eq!(
            state.pages[&shared_bot_page].view.access,
            neha::record::PageAccess::Space
        );
        assert_eq!(
            state.groups[&transferred_group].owner,
            state
                .users
                .values()
                .find(|user| user.display_name == "Successor")
                .expect("the successor User")
                .id
        );
        assert!(!state.groups.contains_key(&empty_group));
        assert!(state.groups.contains_key(&other_group));
        assert!(state.messages.iter().any(|message| message.id == history));
    }
    let other_left = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&other_root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(other_left.status(), StatusCode::NO_CONTENT);
    {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_key)
            .cloned()
            .expect("the Space after the second leave");
        let state = runtime.server.state.lock().unwrap();
        assert!(!state.pages.contains_key(&shared_bot_private_page));
    }
    let reinvitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&reinvitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the new handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (_, new_cookie) = fixture.exchange_handoff(&handoff, address).await;
    assert_eq!(
        fixture
            .get("/api/me", &space_host, Some(&new_cookie))
            .await
            .status(),
        StatusCode::OK
    );
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_key)
        .cloned()
        .expect("the re-invited Space");
    assert!(
        !runtime
            .server
            .push
            .has_account_subscription_for_test(member_local_id)
    );
    supervisor_task.abort();
}

#[tokio::test]
async fn an_unreadable_space_directory_refuses_leave_without_revoking_membership() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Retry Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("retry-leave@example.com", 1).await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, address).await;

    let path = fixture._running.hosting.space_path(space_key);
    let backup = path.with_extension("backup");
    drop(
        fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .remove(&space_key),
    );
    drop(
        fixture
            ._running
            .hosting
            .opening
            .lock()
            .await
            .remove(&space_key),
    );
    std::fs::rename(&path, &backup).expect("move the Space home aside");
    std::fs::write(&path, b"not a directory").expect("block the Space open");

    let failed = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    let failed_status = failed.status();
    let failed_body = failed.text().await.expect("the response body");
    assert_eq!(
        failed_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{failed_body}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&failed_body).expect("JSON body"),
        json!({
            "code": "space_directory_unavailable",
            "message": "the Space directory is unavailable; try again",
        })
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the retained Membership")
            .as_deref(),
        Some("member"),
        "an unverifiable directory must not revoke the Host Membership"
    );

    std::fs::remove_file(&path).expect("remove the blocking file");
    std::fs::rename(&backup, &path).expect("restore the Space home");
    let retried = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(retried.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the left Membership"),
        None
    );

    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, address).await;

    let database = format!(
        "sqlite:{}",
        fixture._directory.path().join("host/host.db").display()
    );
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database)
        .await
        .expect("the host database");
    let left: Option<i64> = sqlx::query_scalar(
        "SELECT left_at FROM space_members WHERE space_id = ? AND account_id = ?",
    )
    .bind(space_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the Membership history");
    assert!(left.is_none(), "the re-invitation starts a new Membership");
    let cleaned: Option<i64> = sqlx::query_scalar(
        "SELECT cleanup_completed_at FROM space_members WHERE space_id = ? AND account_id = ?",
    )
    .bind(space_id)
    .bind(member.id.to_string())
    .fetch_one(&pool)
    .await
    .expect("the cleanup marker");
    assert!(
        cleaned.is_none(),
        "the re-invitation starts a new cleanup generation"
    );
    pool.close().await;
}

#[tokio::test]
async fn leaving_a_disabled_space_defers_cleanup_without_starting_it() {
    let worker_calls = Arc::new(Mutex::new(0_usize));
    let recorded = Arc::clone(&worker_calls);
    let supervisor = Router::new().route(
        "/v1/workers",
        post(move || {
            let recorded = Arc::clone(&recorded);
            async move {
                *recorded.lock().unwrap() += 1;
                StatusCode::NO_CONTENT
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Supervisor listener");
    let address = listener.local_addr().expect("a Supervisor address");
    let supervisor_task = tokio::spawn(async move {
        let _ = axum::serve(listener, supervisor).await;
    });
    let config = crate::workers::WorkerConfig::for_test(
        format!("http://{address}"),
        "supervisor-token",
        false,
        Duration::from_secs(600),
    );
    let fixture = Fixture::start_with(Some(config)).await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Disabled Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let space_address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture
        .account_cookie("disabled-leave@example.com", 1)
        .await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, space_address).await;
    let member_local = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let local = server
            .identity
            .delegated_account(
                crate::server::DELEGATED_ISSUER,
                &fixture._running.hosting.subject(space_key, member.id),
            )
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let computer = Id::new();
        let workspace = server.home.workspace_dir(computer);
        std::fs::create_dir_all(&workspace).expect("the Workspace");
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "disabled-leave-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(local.id),
                json!({
                    "computer": computer,
                    "owner": local.id,
                    "kind": "hosted",
                    "workspace": workspace,
                    "name": "Disabled Desktop",
                    "sharing": "exclusive",
                    "space": false,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Hosted Computer");
        local
    };
    let disabled = fixture
        .patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    assert!(
        !fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .contains_key(&space_key)
    );
    let calls_before = *worker_calls.lock().unwrap();
    let left = fixture
        .post(
            &format!("/api/host/spaces/{space_id}/leave"),
            DOMAIN,
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(left.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        left.json::<Value>().await.expect("the deferred cleanup"),
        json!({"code": "cleanup_pending", "message": "你已离开，清理将在后台完成"})
    );
    assert_eq!(*worker_calls.lock().unwrap(), calls_before);
    assert!(
        !fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .contains_key(&space_key)
    );
    assert_eq!(
        fixture
            ._running
            .hosting
            .store()
            .space_membership(space_key, member.id)
            .await
            .expect("the left Membership"),
        None
    );
    let restored = fixture
        .patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            DOMAIN,
            Some(&root_cookie),
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(restored.status(), StatusCode::OK);
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_key)
        .cloned()
        .expect("the restored Space");
    assert!(
        !runtime
            .server
            .state
            .lock()
            .unwrap()
            .users
            .contains_key(&member_local.id)
    );
    assert!(
        runtime
            .server
            .state
            .lock()
            .unwrap()
            .computers
            .values()
            .all(|computer| { computer.owner != member_local.id })
    );
    supervisor_task.abort();
}

#[tokio::test]
async fn a_page_made_private_during_leave_is_not_transferred() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Page Race").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("page-race@example.com", 1).await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, address).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let server = Arc::clone(&runtime.server);
    let subject = fixture._running.hosting.subject(space_key, member.id);
    let (member_local, owner_local, page) = {
        let member_local = server
            .identity
            .delegated_account(crate::server::DELEGATED_ISSUER, &subject)
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let owner_local = server
            .identity
            .owner_account()
            .await
            .expect("the Owner identity")
            .expect("the local Owner");
        let computer = Id::new();
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "page-race-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(member_local.id),
                json!({
                    "computer": computer,
                    "owner": member_local.id,
                    "kind": "local",
                    "workspace": "/tmp/page-race",
                    "name": "Laptop",
                    "sharing": "shared",
                    "space": false,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Local Computer");
        let bot = execute_test_command(
            &server,
            &member_local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                name: "Page Bot".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,
            }),
        )
        .await
        .expect("the Bot");
        let bot_id: Id = bot["bot"]["id"].as_str().unwrap().parse().unwrap();
        let chat_id: Id = bot["chat"]["id"].as_str().unwrap().parse().unwrap();
        let page = Id::new();
        append_test_page(&server, bot_id, chat_id, member_local.id, page, "Race").await;
        execute_test_command(
            &server,
            &member_local,
            CommandCall::PageSharing {
                page,
                access: neha::record::PageAccess::Space,
            },
        )
        .await
        .expect("the shared Page");
        (member_local, owner_local, page)
    };
    let (reached, release) =
        crate::commands::member_leave::pause_page_transfer_for_test(member_local.id);
    let leaving_server = Arc::clone(&server);
    let leaving =
        tokio::spawn(async move { leaving_server.remove_delegated_member(&subject, 1).await });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the leave pauses before Page transfer");
    execute_test_command(
        &server,
        &member_local,
        CommandCall::PageSharing {
            page,
            access: neha::record::PageAccess::OwnerOnly,
        },
    )
    .await
    .expect("the Page becomes private");
    release.notify_one();
    leaving
        .await
        .expect("the leave task")
        .expect("the leave finishes");
    let state = server.state.lock().unwrap();
    assert!(!state.pages.contains_key(&page));
    assert!(state.reads_page(page, owner_local.id).is_none());
}

#[tokio::test]
async fn departure_previews_count_the_members_resources_without_names() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Impact").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("impact@example.com", 1).await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, address).await;
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let server = Arc::clone(&runtime.server);
    let subject = fixture._running.hosting.subject(space_key, member.id);
    let member_local = server
        .identity
        .delegated_account(crate::server::DELEGATED_ISSUER, &subject)
        .await
        .expect("the Member identity")
        .expect("the local Member");
    let owner_local = server
        .identity
        .owner_account()
        .await
        .expect("the Owner identity")
        .expect("the local Owner");
    let computer = Id::new();
    crate::commands::append(
        &server.store,
        &server.state,
        Id::new(),
        "impact-computer".to_owned(),
        vec![neha::record::EventDraft::new(
            EventKind::ComputerCreated,
            Author::User(member_local.id),
            json!({
                "computer": computer,
                "owner": member_local.id,
                "kind": "local",
                "workspace": "/tmp/impact",
                "name": "Secret Computer",
                "sharing": "shared",
                "space": false,
            }),
        )],
        None,
        None,
    )
    .await
    .expect("the Computer");
    let created = execute_test_command(
        &server,
        &member_local,
        CommandCall::BotCreate(neha::surface::BotCreate {
            name: "Secret Bot".to_owned(),
            computer: Some(neha::surface::BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
        }),
    )
    .await
    .expect("the Bot");
    let bot: Id = created["bot"]["id"].as_str().unwrap().parse().unwrap();
    let chat: Id = created["chat"]["id"].as_str().unwrap().parse().unwrap();
    execute_test_command(
        &server,
        &member_local,
        CommandCall::BotSharing(neha::surface::BotSharing {
            bot,
            access: neha::record::BotAccess::Everyone,
        }),
    )
    .await
    .expect("the shared Bot");
    let shared_page = Id::new();
    append_test_page(
        &server,
        bot,
        chat,
        member_local.id,
        shared_page,
        "Secret Shared Page",
    )
    .await;
    execute_test_command(
        &server,
        &member_local,
        CommandCall::PageSharing {
            page: shared_page,
            access: neha::record::PageAccess::Space,
        },
    )
    .await
    .expect("the shared Page");
    let private_page = Id::new();
    append_test_page(
        &server,
        bot,
        chat,
        member_local.id,
        private_page,
        "Secret Private Page",
    )
    .await;
    let group = execute_test_command(
        &server,
        &member_local,
        CommandCall::GroupCreate(neha::surface::GroupCreate {
            name: "Secret Group".to_owned(),
            users: vec![owner_local.id],
            bots: vec![bot],
            public: false,
        }),
    )
    .await
    .expect("the Group")["group"]
        .as_str()
        .expect("the Group id")
        .parse::<Id>()
        .expect("a Group identifier");
    let work = server
        .standing_ops()
        .create(
            Id::new(),
            "impact-standing".to_owned(),
            bot,
            group,
            owner_local.id,
            "Secret Standing".to_owned(),
            neha::record::StandingTrigger::Schedule(neha::record::StandingSchedule {
                every_seconds: Some(300),
                ..Default::default()
            }),
            "Keep this private".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .expect("the other Member's Standing Work")
        .work;
    let owner_chat = execute_test_command(&server, &owner_local, CommandCall::ChatOpen { bot })
        .await
        .expect("the Owner Chat")["chat"]["id"]
        .as_str()
        .expect("the Chat id")
        .parse::<Id>()
        .expect("a Chat identifier");
    let chat_work = server
        .standing_ops()
        .create(
            Id::new(),
            "impact-chat-standing".to_owned(),
            bot,
            owner_chat,
            owner_local.id,
            "Private Standing".to_owned(),
            neha::record::StandingTrigger::Schedule(neha::record::StandingSchedule {
                every_seconds: Some(300),
                ..Default::default()
            }),
            "Keep this private too".to_owned(),
            "UTC".to_owned(),
        )
        .await
        .expect("the Chat Standing Work")
        .work;
    assert!(
        server
            .state
            .lock()
            .unwrap()
            .standing_work
            .contains_key(&work)
    );

    let leave = fixture
        .get(
            &format!("/api/host/spaces/{space_id}/leave-impact"),
            DOMAIN,
            Some(&member_cookie),
        )
        .await;
    assert_eq!(leave.status(), StatusCode::OK);
    let leave_text = leave.text().await.expect("the leave impact");
    let leave: Value = serde_json::from_str(&leave_text).expect("leave impact JSON");
    assert_eq!(leave["owned_bots"], json!(1));
    assert_eq!(leave["shared_bots"], json!(1));
    assert_eq!(leave["shared_pages_to_archive"], json!(1));
    assert_eq!(leave["private_pages_deleted"], json!(1));
    assert_eq!(leave["groups_needing_successor"], json!(1));
    assert_eq!(leave["affected_other_standing_work"], json!(2));

    let remove = fixture
        .get(
            &format!(
                "/api/host/spaces/{space_id}/members/{}/remove-impact",
                member.id
            ),
            DOMAIN,
            Some(&root_cookie),
        )
        .await;
    assert_eq!(remove.status(), StatusCode::OK);
    assert_eq!(remove.json::<Value>().await.expect("remove impact"), leave);
    let refused = fixture
        .get(
            &format!(
                "/api/host/spaces/{space_id}/members/{}/remove-impact",
                member.id
            ),
            DOMAIN,
            Some(&member_cookie),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    for name in [
        "Secret Bot",
        "Secret Shared Page",
        "Secret Private Page",
        "Secret Group",
    ] {
        assert!(!leave_text.contains(name), "the preview names {name}");
    }

    server
        .remove_delegated_member(&subject, 1)
        .await
        .expect("the Member cleanup");
    {
        let state = server.state.lock().unwrap();
        assert!(!state.standing_work.contains_key(&work));
        assert!(!state.standing_work.contains_key(&chat_work));
        let notice = state
            .messages
            .iter()
            .find(|message| {
                message.text.contains(
                    "A Standing Work you created stopped because its Bot's owner left this Space.",
                )
            })
            .expect("the affected creator is told");
        assert!(notice.mentions.is_empty());
        assert_eq!(notice.chat, group);
    }
    let events = server
        .store
        .events_from(neha::seq::Seq::ZERO, 2000)
        .await
        .expect("the record")
        .events;
    for stopped in [work, chat_work] {
        assert!(events.iter().any(|event| {
            event.kind == EventKind::StandingWorkStopped
                && event.data["work"].as_str() == Some(&stopped.to_string())
        }));
    }
}

#[tokio::test]
async fn a_left_members_existing_computer_channel_stops_on_its_next_frame() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Channel Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("channel-leave@example.com", 1).await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let (space_host, _) = fixture.exchange_handoff(&handoff, address).await;
    let (computer, token) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let local = server
            .identity
            .delegated_account(
                crate::server::DELEGATED_ISSUER,
                &fixture._running.hosting.subject(space_key, member.id),
            )
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let pairing = server
            .identity
            .begin_pairing(
                "Laptop",
                "/tmp/channel-leave",
                "channel-token",
                "poll-secret",
            )
            .await
            .expect("the pairing");
        let added = execute_test_command(
            server,
            &local,
            CommandCall::ComputerAdd { code: pairing.code },
        )
        .await
        .expect("the Local Computer");
        let computer: Id = added["id"].as_str().unwrap().parse().unwrap();
        (computer, "channel-token".to_owned())
    };
    let mut request = format!(
        "ws://{}/api/computer/socket",
        fixture.base.trim_start_matches("http://")
    )
    .into_client_request()
    .expect("a Computer socket request");
    request
        .headers_mut()
        .insert("host", space_host.parse().expect("the Space host"));
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {token}")
            .parse()
            .expect("the Computer token"),
    );
    let (mut device, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("the Computer channel");
    let hello = neha_computer::channel::DeviceFrame::Hello {
        version: neha_computer::channel::CHANNEL_VERSION,
        computer: computer.to_string(),
        workspace: "/tmp/channel-leave".to_owned(),
        sandbox: true,
        supports_screen: None,
        supports_local_viewing: false,
        supports_local_control: false,
        supports_app_control: false,
        permissions: vec![],
        supports_grants: Some(crate::computer_link::AccessCapabilities::SUPPORTED.grants),
        supports_full_access: Some(crate::computer_link::AccessCapabilities::SUPPORTED.full_access),
        supports_cwd: Some(crate::computer_link::AccessCapabilities::SUPPORTED.supports_cwd),
        path_style: Some(crate::computer_link::AccessCapabilities::SUPPORTED.path_style),
        origin: None,
    };
    device
        .send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .expect("the Computer hello");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Some(Ok(Message::Text(text))) = device.next().await else {
                panic!("the Computer channel closed before Welcome");
            };
            if serde_json::from_str::<neha_computer::channel::HostFrame>(text.as_str())
                .is_ok_and(|frame| frame == neha_computer::channel::HostFrame::Welcome)
            {
                break;
            }
        }
    })
    .await
    .expect("the Computer Welcome");
    fixture
        ._running
        .hosting
        .store()
        .leave_space(space_key, member.id)
        .await
        .expect("the Membership leaves");
    device
        .send(Message::Text(
            serde_json::to_string(&neha_computer::channel::DeviceFrame::Pong)
                .unwrap()
                .into(),
        ))
        .await
        .expect("the next Computer frame");
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(message)) = device.next().await {
            if matches!(message, Message::Close(_)) {
                return;
            }
        }
    })
    .await
    .expect("the departed Member's Computer channel closes");
}

#[tokio::test]
async fn a_queued_run_ends_instead_of_spinning_after_its_member_leaves() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Queue Leave").await;
    let space_id = space["id"].as_str().expect("the Space id");
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (member, member_cookie) = fixture.account_cookie("queue-leave@example.com", 1).await;
    let invitation = fixture
        .create_space_invitation(&root_cookie, space_id)
        .await;
    let accepted = fixture
        .accept_space_invitation(&member_cookie, &space_invitation_token(&invitation))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = accepted.json::<Value>().await.expect("the handoff");
    let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    fixture.exchange_handoff(&handoff, address).await;
    let (run, bot, _device) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let local = server
            .identity
            .delegated_account(
                crate::server::DELEGATED_ISSUER,
                &fixture._running.hosting.subject(space_key, member.id),
            )
            .await
            .expect("the Member identity")
            .expect("the local Member");
        let pairing = server
            .identity
            .begin_pairing("Laptop", "/tmp/queue-leave", "queue-token", "poll-secret")
            .await
            .expect("the pairing");
        let added = execute_test_command(
            server,
            &local,
            CommandCall::ComputerAdd { code: pairing.code },
        )
        .await
        .expect("the Local Computer");
        let computer: Id = added["id"].as_str().unwrap().parse().unwrap();
        let created = execute_test_command(
            server,
            &local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                name: "Queued".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,
            }),
        )
        .await
        .expect("the Bot");
        let bot: Id = created["bot"]["id"].as_str().unwrap().parse().unwrap();
        let chat: Id = created["chat"]["id"].as_str().unwrap().parse().unwrap();
        let mut request = format!(
            "ws://{}/api/computer/socket",
            fixture.base.trim_start_matches("http://")
        )
        .into_client_request()
        .expect("a Computer socket request");
        request
            .headers_mut()
            .insert("host", format!("{address}.{DOMAIN}").parse().unwrap());
        request
            .headers_mut()
            .insert("authorization", "Bearer queue-token".parse().unwrap());
        let (mut device, _) = tokio_tungstenite::connect_async(request)
            .await
            .expect("the Computer channel");
        let hello = neha_computer::channel::DeviceFrame::Hello {
            version: neha_computer::channel::CHANNEL_VERSION,
            computer: computer.to_string(),
            workspace: "/tmp/queue-leave".to_owned(),
            sandbox: true,
            supports_screen: None,
            supports_local_viewing: false,
            supports_local_control: false,
            supports_app_control: false,
            permissions: vec![],
            supports_grants: Some(crate::computer_link::AccessCapabilities::SUPPORTED.grants),
            supports_full_access: Some(
                crate::computer_link::AccessCapabilities::SUPPORTED.full_access,
            ),
            supports_cwd: Some(crate::computer_link::AccessCapabilities::SUPPORTED.supports_cwd),
            path_style: Some(crate::computer_link::AccessCapabilities::SUPPORTED.path_style),
            origin: None,
        };
        device
            .send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
            .await
            .expect("the Computer hello");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let Some(Ok(Message::Text(text))) = device.next().await else {
                    panic!("the Computer channel closed before Welcome");
                };
                if serde_json::from_str::<neha_computer::channel::HostFrame>(text.as_str())
                    .is_ok_and(|frame| frame == neha_computer::channel::HostFrame::Welcome)
                {
                    break;
                }
            }
        })
        .await
        .expect("the Computer Welcome");
        tokio::time::timeout(Duration::from_secs(5), async {
            while !server.links.online(computer) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the Computer channel is online");
        let run = Id::new();
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "queued-run".to_owned(),
            vec![
                neha::record::EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": Id::new(),
                        "message": Id::new(),
                        "settles_command": false,
                    }),
                )
                .acting(local.id),
            ],
            None,
            None,
        )
        .await
        .expect("the queued Run");
        fixture
            ._running
            .hosting
            .store()
            .leave_space(space_key, member.id)
            .await
            .expect("the Membership leaves");
        let run_view = server.state.lock().unwrap().runs[&run].clone();
        let deps = server.run_deps();
        let resumed = crate::commands::resume_run(
            &server.store,
            &server.state,
            &server.home,
            &server.blobs,
            server.instructions_only,
            &server.model,
            &server.secrets,
            &server.events,
            server.tool_timeout,
            &server.links,
            &server.screens,
            &server.approvals,
            &server.groups,
            &deps,
            &server.provider_commit,
            &run_view,
            &server.runs,
            &server.expiry,
            &server.standing,
            &server.plane,
        )
        .await;
        assert!(
            matches!(resumed, Err(ref error) if error.code() == neha::error::ErrorCode::Forbidden)
        );
        server.runs.enqueue_deps(&server.run_deps(), bot);
        (run, bot, device)
    };
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let done = fixture
                ._running
                .hosting
                .spaces
                .lock()
                .await
                .get(&space_key)
                .cloned()
                .expect("the open Space")
                .server
                .state
                .lock()
                .unwrap()
                .runs
                .get(&run)
                .is_some_and(|run| {
                    matches!(
                        run.status,
                        crate::state::RunStatus::Succeeded
                            | crate::state::RunStatus::Failed
                            | crate::state::RunStatus::Cancelled
                    )
                });
            if done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the queued Run ends");
    let runtime = fixture
        ._running
        .hosting
        .spaces
        .lock()
        .await
        .get(&space_key)
        .cloned()
        .expect("the open Space");
    let state = runtime.server.state.lock().unwrap();
    assert_eq!(state.runs[&run].status, crate::state::RunStatus::Failed);
    assert!(state.runs[&run].started.is_none());
    assert!(state.bots.contains_key(&bot));
}

#[tokio::test]
async fn leaving_cancels_a_shared_bots_started_run_before_resource_cleanup() {
    let fixture = Fixture::start().await;
    let root_cookie = fixture.set_up().await;
    let space = fixture.create_space(&root_cookie, "Run Leave").await;
    let space_id = space["id"].as_str().expect("the Space id").to_owned();
    let address = space["address"].as_str().expect("the Space address");
    let space_key: Id = space_id.parse().expect("the Space key");
    let (owner, owner_cookie) = fixture.account_cookie("run-owner@example.com", 1).await;
    let (other, other_cookie) = fixture
        .account_cookie_named("run-other@example.com", "Run Other", 1)
        .await;
    for (_, cookie) in [(&owner, &owner_cookie), (&other, &other_cookie)] {
        let invitation = fixture
            .create_space_invitation(&root_cookie, &space_id)
            .await;
        let accepted = fixture
            .accept_space_invitation(cookie, &space_invitation_token(&invitation))
            .await;
        assert_eq!(accepted.status(), StatusCode::OK);
        let accepted = accepted.json::<Value>().await.expect("the handoff");
        let handoff = reqwest::Url::parse(accepted["url"].as_str().expect("a handoff URL"))
            .expect("a handoff URL");
        fixture.exchange_handoff(&handoff, address).await;
    }
    let (run, bot, owner_local) = {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let server = &runtime.server;
        let owner_local = server
            .identity
            .delegated_account(
                crate::server::DELEGATED_ISSUER,
                &fixture._running.hosting.subject(space_key, owner.id),
            )
            .await
            .expect("the Owner identity")
            .expect("the local Owner");
        let other_local = server
            .identity
            .delegated_account(
                crate::server::DELEGATED_ISSUER,
                &fixture._running.hosting.subject(space_key, other.id),
            )
            .await
            .expect("the other identity")
            .expect("the local other User");
        let computer = Id::new();
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "run-leave-computer".to_owned(),
            vec![neha::record::EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(owner_local.id),
                json!({
                    "computer": computer,
                    "owner": owner_local.id,
                    "kind": "local",
                    "workspace": "/tmp/run-leave",
                    "name": "Laptop",
                    "sharing": "shared",
                    "space": false,
                }),
            )],
            None,
            None,
        )
        .await
        .expect("the Local Computer");
        let created = execute_test_command(
            server,
            &owner_local,
            CommandCall::BotCreate(neha::surface::BotCreate {
                name: "Shared Run Bot".to_owned(),
                computer: Some(neha::surface::BotComputer::Id(computer)),
                thinking: None,
                model: None,
                picture: None,
            }),
        )
        .await
        .expect("the shared Bot");
        let bot: Id = created["bot"]["id"].as_str().unwrap().parse().unwrap();
        execute_test_command(
            server,
            &owner_local,
            CommandCall::BotSharing(neha::surface::BotSharing {
                bot,
                access: neha::record::BotAccess::Named {
                    users: vec![other_local.id],
                },
            }),
        )
        .await
        .expect("the Bot sharing");
        let other_chat = execute_test_command(server, &other_local, CommandCall::ChatOpen { bot })
            .await
            .expect("the other User's Chat");
        let chat: Id = other_chat["chat"]["id"].as_str().unwrap().parse().unwrap();
        let run = Id::new();
        let command = Id::new();
        let message = Id::new();
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "run-leave-queued".to_owned(),
            vec![
                neha::record::EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "command": command,
                        "message": message,
                        "settles_command": false,
                    }),
                )
                .acting(other_local.id),
            ],
            None,
            None,
        )
        .await
        .expect("the queued Run");
        crate::commands::append(
            &server.store,
            &server.state,
            Id::new(),
            "run-leave-started".to_owned(),
            vec![
                neha::record::EventDraft::new(
                    EventKind::RunStarted,
                    Author::Bot(bot),
                    json!({
                        "run": run,
                        "chat": chat,
                        "bot": bot,
                        "message": message,
                        "command": command,
                        "budget_deadline": null,
                    }),
                )
                .acting(other_local.id),
            ],
            None,
            None,
        )
        .await
        .expect("the started Run");
        (run, bot, owner_local)
    };
    let (reached, release) =
        crate::commands::member_leave::pause_member_leave_for_test(owner_local.id);
    let client = fixture.client.clone();
    let base = fixture.base.clone();
    let leave = tokio::spawn(async move {
        client
            .post(format!("{base}/api/host/spaces/{space_id}/leave"))
            .header(reqwest::header::HOST, DOMAIN)
            .header(reqwest::header::ORIGIN, ORIGIN)
            .header(reqwest::header::COOKIE, &owner_cookie)
            .send()
            .await
            .expect("the leave response")
    });
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
        .await
        .expect("the leave pauses after Run cancellation");
    {
        let runtime = fixture
            ._running
            .hosting
            .spaces
            .lock()
            .await
            .get(&space_key)
            .cloned()
            .expect("the open Space");
        let refused =
            execute_test_command(&runtime.server, &owner_local, CommandCall::BotList).await;
        assert!(
            matches!(refused, Err(ref error) if error.code() == neha::error::ErrorCode::Forbidden)
        );
        {
            let state = runtime.server.state.lock().unwrap();
            assert_eq!(state.runs[&run].status, crate::state::RunStatus::Cancelled);
            assert!(
                state.bots.contains_key(&bot),
                "resource cleanup has not started"
            );
            assert!(state.runs[&run].actions.is_empty());
        }
        let events = runtime
            .server
            .store
            .events_from(neha::seq::Seq::ZERO, 10_000)
            .await
            .expect("the record");
        assert!(!events.events.iter().any(|event| {
            event.kind == EventKind::ActionStarted && event.data["run"] == json!(run)
        }));
    }
    release.notify_one();
    let response = tokio::time::timeout(Duration::from_secs(5), leave)
        .await
        .expect("the leave task finishes")
        .expect("the leave task");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}
