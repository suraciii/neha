//! Two stateless Hosting replicas share authentication and control state.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, post};
use futures_util::{SinkExt as _, StreamExt as _};
use hmac::{Hmac, KeyInit as _, Mac as _};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{ClientFrame, CommandCall, PROTOCOL_VERSION, ServerFrame};
use neha_deployment::test_support::postgres as pg_test;
use neha_deployment::{Hosting, RunningHosting};
use neha_host::{Config, Mailer, Role};
use neha_record_sql::postgres::drop_test_schema;
use neha_record_sql::store::AppendRequest;
use neha_space::config::Storage;
use neha_space::server::test_support as server_test;
use neha_supervisor_client::WorkerConfig;
use reqwest::StatusCode as HttpStatus;
use serde_json::{Value, json};
use sha2::Sha256;
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const DOMAIN: &str = "neha.test";
const ORIGIN: &str = "https://neha.test";
const SECRET: &str = "t4-2-test-secret";

struct Node {
    _directory: TempDir,
    running: RunningHosting,
    base: String,
    client: reqwest::Client,
}

impl Node {
    async fn start(
        directory: TempDir,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        role: Role,
        worker_config: Option<WorkerConfig>,
        mailer: Option<Mailer>,
    ) -> Self {
        Self::start_with_storage(
            directory,
            pool,
            control,
            role,
            worker_config,
            mailer,
            Storage::Local,
        )
        .await
    }

    async fn start_with_storage(
        directory: TempDir,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        role: Role,
        worker_config: Option<WorkerConfig>,
        mailer: Option<Mailer>,
        storage: Storage,
    ) -> Self {
        Self::start_with_multi(
            directory,
            pool,
            control,
            role,
            worker_config,
            mailer,
            (storage, true),
        )
        .await
    }

    async fn start_single(
        directory: TempDir,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        role: Role,
    ) -> Self {
        Self::start_with_multi(
            directory,
            pool,
            control,
            role,
            None,
            None,
            (Storage::Local, false),
        )
        .await
    }

    async fn start_single_with_ui(
        directory: TempDir,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        role: Role,
        ui: Option<std::path::PathBuf>,
    ) -> Self {
        let root = directory.path().to_path_buf();
        Self::start_with_config(
            directory,
            pool,
            control,
            role,
            Config {
                root,
                storage: Storage::Local,
                domain: DOMAIN.to_owned(),
                origin: ORIGIN.to_owned(),
                external_origin: None,
                ui,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
        )
        .await
    }

    async fn start_with_multi(
        directory: TempDir,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        role: Role,
        worker_config: Option<WorkerConfig>,
        mailer: Option<Mailer>,
        mode: (Storage, bool),
    ) -> Self {
        let (storage, multi_space) = mode;
        let root = directory.path().to_path_buf();
        Self::start_with_config(
            directory,
            pool,
            control,
            role,
            Config {
                root,
                storage,
                domain: DOMAIN.to_owned(),
                origin: ORIGIN.to_owned(),
                external_origin: None,
                ui: None,
                multi_space,
                worker_config,
                mailer,
            },
        )
        .await
    }

    async fn start_with_config(
        directory: TempDir,
        pool: sqlx::PgPool,
        control: sqlx::PgPool,
        role: Role,
        config: Config,
    ) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let running = Hosting::start_postgres_for_test(
            config,
            listener,
            role,
            pool,
            control,
            [1; 32],
            SECRET,
            "127.0.0.1/32",
        )
        .await
        .expect("Cluster Hosting starts");
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_only(std::iter::empty())
            .build()
            .unwrap();
        Self {
            _directory: directory,
            running,
            base,
            client,
        }
    }

    async fn root_post(&self, path: &str, cookie: Option<&str>, body: Value) -> reqwest::Response {
        let mut request = self
            .client
            .post(format!("{}{path}", self.base))
            .header("host", DOMAIN)
            .header("origin", ORIGIN)
            .json(&body);
        if let Some(cookie) = cookie {
            request = request.header("cookie", cookie);
        }
        request.send().await.unwrap()
    }

    async fn root_patch(&self, path: &str, cookie: &str, body: Value) -> reqwest::Response {
        self.client
            .patch(format!("{}{path}", self.base))
            .header("host", DOMAIN)
            .header("origin", ORIGIN)
            .header("cookie", cookie)
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    async fn root_get(&self, path: &str) -> reqwest::Response {
        self.client
            .get(format!("{}{path}", self.base))
            .header("host", DOMAIN)
            .send()
            .await
            .unwrap()
    }

    async fn root_get_authed(&self, path: &str, cookie: &str) -> reqwest::Response {
        self.client
            .get(format!("{}{path}", self.base))
            .header("host", DOMAIN)
            .header("cookie", cookie)
            .send()
            .await
            .unwrap()
    }

    async fn space_get(&self, path: &str, host: &str) -> reqwest::Response {
        self.client
            .get(format!("{}{path}", self.base))
            .header("host", host)
            .send()
            .await
            .unwrap()
    }

    fn authority(&self) -> &str {
        self.base.strip_prefix("http://").unwrap()
    }
}

#[derive(Clone)]
struct MailState {
    messages: Arc<Mutex<Vec<Value>>>,
}

struct MailServer {
    base: String,
    state: MailState,
    task: tokio::task::JoinHandle<()>,
}

impl MailServer {
    async fn start() -> Self {
        let state = MailState {
            messages: Arc::new(Mutex::new(Vec::new())),
        };
        let app = Router::new()
            .route(
                "/send",
                post(
                    |State(state): State<MailState>, Json(body): Json<Value>| async move {
                        state.messages.lock().unwrap().push(body);
                        StatusCode::OK
                    },
                ),
            )
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { base, state, task }
    }

    fn mailer(&self) -> Mailer {
        Mailer::http(format!("{}/send", self.base), None, "neha@example.com")
    }

    fn last_code(&self) -> String {
        let messages = self.state.messages.lock().unwrap();
        let text = messages.last().expect("a sent email")["text"]
            .as_str()
            .expect("email text");
        text.split_whitespace()
            .find(|word| word.len() == 6 && word.bytes().all(|byte| byte.is_ascii_digit()))
            .expect("a six-digit email code")
            .to_owned()
    }

    /// Returns the newest six-digit code mailed to one address with a subject
    /// that names its purpose, or `None` when none arrived yet.
    fn code_matching(&self, to: &str, subject: &str) -> Option<String> {
        let messages = self.state.messages.lock().unwrap();
        messages
            .iter()
            .rev()
            .filter(|message| message["to"] == json!(to))
            .filter(|message| {
                message["subject"]
                    .as_str()
                    .is_some_and(|value| value.contains(subject))
            })
            .filter_map(|message| message["text"].as_str())
            .find_map(|text| {
                text.split_whitespace()
                    .find(|word| word.len() == 6 && word.bytes().all(|byte| byte.is_ascii_digit()))
                    .map(str::to_owned)
            })
    }

    /// Waits for the delivery of the code for one address and purpose, because
    /// the sign-in and reset requests deliver asynchronously.
    async fn wait_for_code_matching(&self, to: &str, subject: &str) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(code) = self.code_matching(to, subject) {
                return code;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no code to {to} with subject {subject:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}

impl Drop for MailServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct SupervisorState {
    epochs: Arc<Mutex<Vec<String>>>,
    keep_data: Arc<Mutex<Vec<bool>>>,
    fail_next: Arc<AtomicBool>,
    changed: Arc<Notify>,
}

struct Supervisor {
    _task: tokio::task::JoinHandle<()>,
    state: SupervisorState,
    url: String,
}

impl Supervisor {
    async fn start() -> Self {
        let state = SupervisorState {
            epochs: Arc::new(Mutex::new(Vec::new())),
            keep_data: Arc::new(Mutex::new(Vec::new())),
            fail_next: Arc::new(AtomicBool::new(false)),
            changed: Arc::new(Notify::new()),
        };
        let app = Router::new()
            .route(
                "/v1/spaces/{space}/workers",
                delete(
                    |State(state): State<SupervisorState>,
                     Path(_space): Path<String>,
                     Query(query): Query<std::collections::HashMap<String, String>>,
                     headers: HeaderMap| async move {
                        let epoch = headers
                            .get("x-neha-epoch")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        state.epochs.lock().unwrap().push(epoch);
                        state
                            .keep_data
                            .lock()
                            .unwrap()
                            .push(query.get("keep_data").is_some_and(|value| value == "true"));
                        let failed = state.fail_next.load(Ordering::SeqCst);
                        state.changed.notify_one();
                        if failed {
                            StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            StatusCode::NO_CONTENT
                        }
                    },
                ),
            )
            .route(
                "/v1/workers/{computer}/stop",
                post(
                    |State(state): State<SupervisorState>,
                     Path(_computer): Path<String>,
                     headers: HeaderMap| async move {
                        let epoch = headers
                            .get("x-neha-epoch")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        state.epochs.lock().unwrap().push(epoch);
                        state.keep_data.lock().unwrap().push(false);
                        let failed = state.fail_next.load(Ordering::SeqCst);
                        state.changed.notify_one();
                        if failed {
                            StatusCode::SERVICE_UNAVAILABLE
                        } else {
                            StatusCode::NO_CONTENT
                        }
                    },
                ),
            )
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            _task: task,
            state,
            url,
        }
    }

    fn config(&self) -> WorkerConfig {
        WorkerConfig::for_test(&self.url, "secret", false, Duration::from_secs(1))
    }

    async fn wait_for_calls(&self, count: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if self.state.epochs.lock().unwrap().len() >= count {
                    break;
                }
                self.state.changed.notified().await;
            }
        })
        .await
        .expect("the Supervisor receives the cleanup request");
    }
}

type SpaceSocket = WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn space_socket(node: &Node, host: &str, cookie: &str) -> SpaceSocket {
    let url = format!("{}/api/socket", node.base.replacen("http://", "ws://", 1));
    let mut request = url.into_client_request().unwrap();
    request.headers_mut().insert("host", host.parse().unwrap());
    request
        .headers_mut()
        .insert("cookie", cookie.parse().unwrap());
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
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .expect("a hello answer")
        .expect("the socket stays open")
        .expect("a WebSocket frame");
    socket
}

async fn assert_socket_ended(socket: &mut SpaceSocket) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(frame)) = socket.next().await {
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
    .expect("the revoked Session's socket ends");
}

fn cookie(response: &reqwest::Response, prefix: &str) -> String {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| {
            let (name, value) = value.split_once('=')?;
            name.starts_with(prefix)
                .then(|| format!("{name}={}", value.split(';').next().unwrap_or("")))
        })
        .expect("a session cookie")
}

fn token(url: &str) -> String {
    reqwest::Url::parse(url)
        .unwrap()
        .fragment()
        .expect("an invitation token")
        .to_owned()
}

fn internal_signature(method: &str, path: &str, host: &str) -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(format!("{method} {path}\n{timestamp}\n{host}").as_bytes());
    let digest = mac.finalize().into_bytes();
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("t={timestamp},v={hex}")
}

async fn exchange_handoff(node: &Node, address: &str, url: &str) -> String {
    let url = reqwest::Url::parse(url).unwrap();
    let code = url
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .unwrap();
    let host = format!("{address}.{DOMAIN}");
    let response = node
        .client
        .get(format!("{}/__auth?code={code}", node.base))
        .header("host", &host)
        .header("referer", ORIGIN)
        .send()
        .await
        .unwrap();
    assert!(response.status().is_redirection());
    cookie(&response, "__Host-neha_space_")
}

#[tokio::test(flavor = "multi_thread")]
async fn two_hosting_replicas_share_auth_and_cross_pod_control() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL stateless Host test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let mail = MailServer::start().await;
    let supervisor = Supervisor::start().await;
    let first = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::All,
        Some(supervisor.config()),
        Some(mail.mailer()),
    )
    .await;
    let operator_token =
        std::fs::read_to_string(first._directory.path().join("host/operator-token"))
            .unwrap()
            .trim()
            .to_owned();
    let setup = first
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": operator_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    let setup_cookie =
        (setup.status() == HttpStatus::OK).then(|| cookie(&setup, "__Host-neha_host"));
    let setup_status = setup.status();
    let setup_body = setup.text().await.unwrap();
    assert_eq!(setup_status, HttpStatus::OK, "{setup_body}");
    let setup_account: Value = serde_json::from_str(&setup_body).unwrap();
    assert_eq!(setup_account["email"], json!("owner@example.com"));
    assert_eq!(setup_account["username"], Value::Null);
    let root_cookie = setup_cookie.unwrap();
    let config = first
        .root_get("/api/host/config")
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(config["initialized"], json!(true));
    assert_eq!(config["ux_mode"], json!("multi"));
    assert_eq!(config["address_mode"], json!("subdomain"));
    assert_eq!(config["require_email"], json!(true));
    assert_eq!(config["email_delivery"], json!(true));
    assert_eq!(config["passkey_enabled"], json!(true));
    assert_eq!(config["default_space_id"], Value::Null);
    assert_eq!(config["root_origin"], json!(ORIGIN));
    assert_eq!(config["account"], Value::Null);
    let second = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::All,
        Some(supervisor.config()),
        Some(mail.mailer()),
    )
    .await;

    // An email code created on A is redeemed on B.
    let invitation = first
        .root_post(
            "/api/host/invitations",
            Some(&root_cookie),
            json!({"quota": 1}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let invitation_token = token(invitation["url"].as_str().unwrap());
    let verification = second
        .root_post(
            "/api/host/invitations/verify",
            None,
            json!({"token": invitation_token, "email": "member@example.com"}),
        )
        .await;
    assert_eq!(verification.status(), HttpStatus::OK);
    let member = second
        .root_post(
            "/api/host/invitations/redeem",
            None,
            json!({
                "token": invitation_token,
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
                "code": mail.last_code(),
            }),
        )
        .await;
    assert_eq!(member.status(), HttpStatus::OK, "{member:?}");
    let member_cookie = cookie(&member, "__Host-neha_host");
    let member_id = member.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();

    // The Operator's verification code is requested on A and spent on B.
    let requested = first
        .root_post(
            "/api/host/email/verify/request",
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(requested.status(), HttpStatus::OK);
    let verified = second
        .root_post(
            "/api/host/email/verify",
            Some(&root_cookie),
            json!({"code": mail.last_code()}),
        )
        .await;
    assert_eq!(verified.status(), HttpStatus::OK);

    // Failed sign-ins share one account budget across both replicas.
    for index in 0..5 {
        let node = if index % 2 == 0 { &first } else { &second };
        let response = node
            .root_post(
                "/api/host/login",
                None,
                json!({"email": "rate@example.com", "password": "wrong password"}),
            )
            .await;
        assert_eq!(response.status(), HttpStatus::UNAUTHORIZED);
    }
    let limited = second
        .root_post(
            "/api/host/login",
            None,
            json!({"email": "rate@example.com", "password": "wrong password"}),
        )
        .await;
    assert_eq!(limited.status(), HttpStatus::TOO_MANY_REQUESTS);

    let created = first
        .root_post(
            "/api/host/spaces",
            Some(&root_cookie),
            json!({"name": "HA Space"}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id = created["space"]["id"].as_str().unwrap().to_owned();
    let address = created["space"]["address"].as_str().unwrap().to_owned();
    let space_host = format!("{address}.{DOMAIN}");

    // B learns the real Owner address instead of opening a second writer.
    let misdirected = second.space_get("/healthz", &space_host).await;
    assert_eq!(misdirected.status(), HttpStatus::MISDIRECTED_REQUEST);
    assert_eq!(
        misdirected.headers().get("x-neha-owner-addr").unwrap(),
        first.authority()
    );
    sqlx::query("UPDATE cluster_nodes SET draining = true WHERE pod_addr = $1")
        .bind(first.authority())
        .execute(&*pool)
        .await
        .unwrap();
    let draining_owner = second.space_get("/healthz", &space_host).await;
    assert_eq!(draining_owner.status(), HttpStatus::MISDIRECTED_REQUEST);
    assert_eq!(
        draining_owner.headers().get("x-neha-owner-addr").unwrap(),
        first.authority()
    );
    sqlx::query("UPDATE cluster_nodes SET draining = false WHERE pod_addr = $1")
        .bind(first.authority())
        .execute(&*pool)
        .await
        .unwrap();
    assert_eq!(
        first.space_get("/healthz", &space_host).await.status(),
        HttpStatus::OK
    );

    let space_invitation = first
        .running
        .create_space_invitation_for_test(&root_cookie, &space_id, Some("For Member"))
        .await
        .expect("the invitation");
    assert_eq!(space_invitation["invitation"]["label"], json!("For Member"));
    let accepted = second
        .root_post(
            "/api/host/space-invitations/accept",
            Some(&member_cookie),
            json!({"token": token(space_invitation["url"].as_str().unwrap())}),
        )
        .await;
    let accepted_status = accepted.status();
    if accepted_status != HttpStatus::OK {
        panic!(
            "invitation accept failed: {accepted_status} {}",
            accepted.text().await.unwrap()
        );
    }
    let handoff = accepted.json::<Value>().await.unwrap();
    let member_space_cookie =
        exchange_handoff(&first, &address, handoff["url"].as_str().unwrap()).await;

    let server = first
        .running
        .space_server_for_test(space_id.parse().unwrap())
        .await
        .unwrap();
    let local = server_test::identity(&server)
        .test_account_by_name("Member")
        .await
        .unwrap()
        .unwrap();
    let computer = Id::new();
    server_test::append_for_test(
        &server,
        AppendRequest::new(
            Id::new(),
            format!("test-fixture:{}", Id::new()),
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(local.id),
                json!({
                    "computer": computer,
                    "owner": local.id,
                    "kind": "hosted",
                    "workspace": "/tmp/t4-2-worker",
                    "name": "Member Worker",
                    "sharing": "exclusive",
                    "space": false,
                }),
            )],
        ),
    )
    .await
    .unwrap();
    let bot = server_test::execute_command(
        &server,
        &local,
        CommandCall::BotCreate(neha::surface::BotCreate {
            description: None,
            name: "Frozen Bot".to_owned(),
            computer: Some(neha::surface::BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,

            instructions: None,
        }),
    )
    .await
    .unwrap();
    let bot_id = bot["bot"]["id"].as_str().unwrap().parse::<Id>().unwrap();
    let chat_id = bot["chat"]["id"].as_str().unwrap().parse::<Id>().unwrap();
    let remote_impact = second
        .client
        .get(format!(
            "{}/api/host/spaces/{space_id}/leave-impact",
            second.base
        ))
        .header("host", DOMAIN)
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(remote_impact.status(), HttpStatus::OK, "{remote_impact:?}");
    let remote_impact = remote_impact.json::<Value>().await.unwrap();
    assert_eq!(remote_impact["owned_bots"], json!(1));
    assert!(
        second
            .running
            .space_server_for_test(space_id.parse().unwrap())
            .await
            .is_none()
    );
    let remote_lease = pg_test::lease_for_test(&pool, space_id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        remote_lease.0,
        server_test::pod_id_for_test(&server),
        "the impact preview must not move the lease"
    );
    let run = Id::new();
    server_test::append_for_test(
        &server,
        AppendRequest::new(
            Id::new(),
            format!("test-fixture:{}", Id::new()),
            vec![
                EventDraft::new(
                    EventKind::RunQueued,
                    Author::Bot(bot_id),
                    json!({
                        "run": run,
                        "chat": chat_id,
                        "bot": bot_id,
                        "command": Id::new(),
                        "message": Id::new(),
                        "settles_command": false,
                    }),
                )
                .acting(local.id),
            ],
        ),
    )
    .await
    .unwrap();

    let mut member_socket = space_socket(&first, &space_host, &member_space_cookie).await;
    let disabled = second
        .root_patch(
            &format!("/api/host/admin/accounts/{member_id}"),
            &root_cookie,
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(disabled.status(), HttpStatus::OK, "{disabled:?}");
    assert_socket_ended(&mut member_socket).await;
    assert_eq!(
        server_test::run_status_for_test(&server, run).await,
        Some(neha_record::state::RunStatus::Cancelled)
    );
    {
        let epochs = supervisor.state.epochs.lock().unwrap();
        assert_eq!(epochs.len(), 1, "the Account's dedicated Worker stops once");
        assert_eq!(
            epochs[0],
            server_test::fencing_token_for_test(&server).to_string()
        );
    }

    // A root Session revoked on B closes its socket on A.
    let entered = first
        .root_post(
            &format!("/api/host/spaces/{space_id}/enter"),
            Some(&root_cookie),
            json!({}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let owner_space_cookie =
        exchange_handoff(&first, &address, entered["url"].as_str().unwrap()).await;
    let mut owner_socket = space_socket(&first, &space_host, &owner_space_cookie).await;
    let sessions = first
        .client
        .get(format!("{}/api/host/sessions", first.base))
        .header("host", DOMAIN)
        .header("cookie", &root_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(sessions.status(), HttpStatus::OK);
    let sessions = sessions.json::<Value>().await.unwrap();
    assert_eq!(sessions.as_array().unwrap().len(), 1);
    assert_eq!(sessions[0]["kind"], json!("browser"));
    assert_eq!(sessions[0]["name"], json!(""));
    assert_eq!(sessions[0]["current"], json!(true));
    assert!(sessions[0].get("address").is_none());
    let logout = second
        .root_post("/api/host/logout", Some(&root_cookie), json!({}))
        .await;
    assert_eq!(logout.status(), HttpStatus::OK);
    assert_socket_ended(&mut owner_socket).await;

    // Freeze crosses from B to A, then a repeated cold control request is a
    // no-op and never activates the Space again.
    let login = second
        .root_post(
            "/api/host/login",
            None,
            json!({
                "identifier": "OWNER@example.com",
                "password": "correct horse battery",
                "client": {"kind": " cli ", "name": " Replica B "},
            }),
        )
        .await;
    assert_eq!(login.status(), HttpStatus::OK);
    let root_cookie = cookie(&login, "__Host-neha_host");
    let frozen_epoch = server_test::fencing_token_for_test(&server) + 1;
    let frozen = second
        .root_patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            &root_cookie,
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(frozen.status(), HttpStatus::OK, "{frozen:?}");
    assert!(
        first
            .running
            .space_server_for_test(space_id.parse().unwrap())
            .await
            .is_none()
    );
    let path = format!("/internal/spaces/{space_id}/freeze");
    let host = first.authority().to_owned();
    let cold = first
        .client
        .post(format!("{}{path}", first.base))
        .header("host", &host)
        .header(
            "x-neha-gateway-signature",
            internal_signature("POST", &path, &host),
        )
        .json(&json!({"epoch": frozen_epoch}))
        .send()
        .await
        .unwrap();
    assert_eq!(cold.status(), HttpStatus::NO_CONTENT);
    assert!(
        first
            .running
            .space_server_for_test(space_id.parse().unwrap())
            .await
            .is_none()
    );

    first.running.shutdown().await;
    second.running.shutdown().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn cluster_single_origin_bootstraps_the_default_and_authenticates_owner_control() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL SingleOrigin Host test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    struct RestoreMetricsToken;
    impl Drop for RestoreMetricsToken {
        fn drop(&mut self) {
            neha_space::metrics::restore_token_for_test();
        }
    }
    let _metrics_token = RestoreMetricsToken;
    neha_space::metrics::set_token_for_test(Some("cluster-single-metrics-token"));
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();

    for origin in [
        "http://neha.test",
        "https://localhost",
        "https://neha-abc.localhost",
        "https://127.0.0.1",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let result = Hosting::start_postgres_for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: reqwest::Url::parse(origin)
                    .unwrap()
                    .host_str()
                    .unwrap()
                    .to_owned(),
                origin: origin.to_owned(),
                external_origin: None,
                ui: None,
                multi_space: false,
                worker_config: None,
                mailer: None,
            },
            listener,
            Role::Host,
            (*pool).clone(),
            control.clone(),
            [1; 32],
            SECRET,
            "127.0.0.1/32",
        )
        .await;
        assert!(
            result.is_err(),
            "Cluster SingleOrigin accepted Local origin {origin}"
        );
    }

    let host = Node::start_single(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
    )
    .await;
    let owner = Node::start_single(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Space,
    )
    .await;
    let other_owner = Node::start_single(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Space,
    )
    .await;
    let setup_url = host.running.setup_url().expect("a SingleOrigin setup URL");
    let setup_token = reqwest::Url::parse(setup_url)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let setup = host
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": setup_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK, "{setup:?}");
    let root_cookie = cookie(&setup, "__Host-neha_host");
    assert!(
        setup
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .all(|value| !value.starts_with("neha_host_"))
    );
    let config = host
        .root_get("/api/host/config")
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(config["initialized"], json!(true));
    assert_eq!(config["ux_mode"], json!("single"));
    assert_eq!(config["address_mode"], json!("single_origin"));
    assert_eq!(config["require_email"], json!(true));
    let space_id = config["default_space_id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    assert!(
        owner
            .running
            .space_server_for_test(space_id)
            .await
            .is_none(),
        "the stateless Host only provisions the cold default Space"
    );
    assert_eq!(
        owner.root_get("/api/host/config").await.status(),
        HttpStatus::NOT_FOUND
    );

    let me = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &root_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), HttpStatus::OK, "{me:?}");
    let server = owner.running.space_server_for_test(space_id).await.unwrap();
    let misdirected = other_owner
        .client
        .get(format!("{}/api/me", other_owner.base))
        .header("host", DOMAIN)
        .header("cookie", &root_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(misdirected.status(), HttpStatus::MISDIRECTED_REQUEST);
    assert_eq!(
        misdirected.headers().get("x-neha-owner-addr").unwrap(),
        owner.authority()
    );
    let invitation = host
        .running
        .create_space_invitation_for_test(&root_cookie, &space_id, Some("Cluster member"))
        .await
        .expect("the invitation");
    let registered = host
        .root_post(
            "/api/host/space-invitations/register",
            None,
            json!({
                "token": token(invitation["url"].as_str().unwrap()),
                "email": "member@example.com",
                "display_name": "Member",
                "local_name": "Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(registered.status(), HttpStatus::OK, "{registered:?}");
    let member_cookie = cookie(&registered, "__Host-neha_host");
    let member_me = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(member_me.status(), HttpStatus::OK, "{member_me:?}");
    let member_me = member_me.json::<Value>().await.unwrap();
    assert_eq!(member_me["display_name"], json!("Member"));
    let _member_socket = space_socket(&owner, DOMAIN, &member_cookie).await;
    let second_invitation = host
        .running
        .create_space_invitation_for_test(&root_cookie, &space_id, Some("Same Host name"))
        .await
        .expect("the invitation");
    let second_member = host
        .root_post(
            "/api/host/space-invitations/register",
            None,
            json!({
                "token": token(second_invitation["url"].as_str().unwrap()),
                "email": "member-two@example.com",
                "display_name": "Member",
                "local_name": "Other",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(second_member.status(), HttpStatus::OK, "{second_member:?}");
    let second_member_cookie = cookie(&second_member, "__Host-neha_host");
    let second_me = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &second_member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(second_me.status(), HttpStatus::OK, "{second_me:?}");
    assert_eq!(
        second_me.json::<Value>().await.unwrap()["display_name"],
        json!("Other")
    );
    let conflict_invitation = host
        .running
        .create_space_invitation_for_test(&root_cookie, &space_id, Some("Name conflict"))
        .await
        .expect("the invitation");
    let conflict_token = token(conflict_invitation["url"].as_str().unwrap());
    let conflict = host
        .root_post(
            "/api/host/space-invitations/register",
            None,
            json!({
                "token": conflict_token,
                "email": "member-three@example.com",
                "display_name": "Third",
                "local_name": "Member",
                "password": "correct horse battery",
            }),
        )
        .await;
    let conflict_status = conflict.status();
    let conflict_cookie = cookie(&conflict, "__Host-neha_host");
    assert_eq!(conflict_status, HttpStatus::CONFLICT, "{conflict:?}");
    assert_eq!(
        conflict.json::<Value>().await.unwrap()["code"],
        json!("name_taken")
    );
    let renamed = host
        .root_post(
            "/api/host/space-invitations/accept",
            Some(&conflict_cookie),
            json!({"token": conflict_token, "display_name": "Renamed"}),
        )
        .await;
    assert_eq!(renamed.status(), HttpStatus::OK, "{renamed:?}");
    let renamed_me = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &conflict_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(renamed_me.status(), HttpStatus::OK, "{renamed_me:?}");
    assert_eq!(
        renamed_me.json::<Value>().await.unwrap()["display_name"],
        json!("Renamed")
    );
    let owner_local = server_test::identity(&server)
        .owner_account()
        .await
        .unwrap()
        .unwrap();
    let member_local = server_test::identity(&server)
        .test_account_by_name("Member")
        .await
        .unwrap()
        .unwrap();
    server_test::execute_command(
        &server,
        &owner_local,
        CommandCall::UserSetRole {
            user: member_local.id,
            role: neha::role::Role::Admin,
        },
    )
    .await
    .unwrap();
    let removed = owner
        .client
        .post(format!(
            "{}/api/space/members/{}/remove",
            owner.base, member_local.id
        ))
        .header("host", DOMAIN)
        .header("cookie", &root_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(removed.status(), HttpStatus::NO_CONTENT, "{removed:?}");
    let reinvitation = host
        .running
        .create_space_invitation_for_test(&root_cookie, &space_id, Some("Reinvite former Admin"))
        .await
        .expect("the invitation");
    let accepted = host
        .root_post(
            "/api/host/space-invitations/accept",
            Some(&member_cookie),
            json!({"token": token(reinvitation["url"].as_str().unwrap())}),
        )
        .await;
    assert_eq!(accepted.status(), HttpStatus::OK, "{accepted:?}");
    let repaired = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(repaired.status(), HttpStatus::OK, "{repaired:?}");
    assert_eq!(
        server_test::state(&server)
            .read()
            .unwrap()
            .users
            .get(&member_local.id)
            .unwrap()
            .role,
        neha::role::Role::Member
    );
    let _repaired_socket = space_socket(&owner, DOMAIN, &member_cookie).await;
    let owner_metrics = owner
        .client
        .get(format!("{}/metrics", owner.base))
        .header("host", DOMAIN)
        .bearer_auth("cluster-single-metrics-token")
        .send()
        .await
        .unwrap();
    assert_eq!(owner_metrics.status(), HttpStatus::OK);
    let owner_metrics = owner_metrics.text().await.unwrap();
    assert!(
        owner_metrics.contains("neha_record_seq "),
        "{owner_metrics}"
    );
    assert!(
        owner_metrics.contains("neha_ws_clients 1"),
        "{owner_metrics}"
    );
    let host_metrics = host
        .client
        .get(format!("{}/metrics", host.base))
        .header("host", DOMAIN)
        .bearer_auth("cluster-single-metrics-token")
        .send()
        .await
        .unwrap();
    assert_eq!(host_metrics.status(), HttpStatus::OK);
    let ticket = owner
        .client
        .post(format!("{}/api/computer/ticket", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &root_cookie)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(ticket.status(), HttpStatus::FORBIDDEN);

    let internal_path = format!("/internal/spaces/{space_id}/freeze");
    let unsigned = owner
        .client
        .post(format!("{}{internal_path}", owner.base))
        .header("host", DOMAIN)
        .json(&json!({"epoch": server_test::fencing_token_for_test(&server) + 1}))
        .send()
        .await
        .unwrap();
    assert_eq!(unsigned.status(), HttpStatus::FORBIDDEN);

    let before_refresh = server_test::store(&server).last_seq().await.unwrap();
    host.running
        .create_space_invitation_for_test(&root_cookie, &space_id, Some("Cluster SingleOrigin"))
        .await
        .expect("the invitation");
    let after_refresh = server_test::store(&server).last_seq().await.unwrap();
    assert!(
        after_refresh > before_refresh,
        "the Host's InvitationRefresh reaches the remote Owner"
    );

    let login = host
        .root_post(
            "/api/host/login",
            None,
            json!({
                "identifier": "owner@example.com",
                "password": "correct horse battery",
                "client": {"kind": "cli", "name": "revoke-me"},
            }),
        )
        .await;
    assert_eq!(login.status(), HttpStatus::OK);
    let revoked_cookie = cookie(&login, "__Host-neha_host");
    let sessions = host
        .client
        .get(format!("{}/api/host/sessions", host.base))
        .header("host", DOMAIN)
        .header("cookie", &root_cookie)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let revoked_session = sessions
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["name"] == json!("revoke-me"))
        .expect("the second Session")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut socket = space_socket(&owner, DOMAIN, &revoked_cookie).await;
    let revoked = host
        .client
        .delete(format!("{}/api/host/sessions/{revoked_session}", host.base))
        .header("host", DOMAIN)
        .header("cookie", &root_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), HttpStatus::NO_CONTENT, "{revoked:?}");
    assert_socket_ended(&mut socket).await;

    drop(server);
    other_owner.running.shutdown().await;
    owner.running.shutdown().await;
    host.running.shutdown().await;
    control.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn cluster_cold_invitation_entry_retries_with_the_requested_space_name() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let host = Node::start_single(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
    )
    .await;
    let owner = Node::start_single(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::Space,
    )
    .await;
    let gateway_directory = Arc::new(neha_gateway::MemoryDirectory::default());
    gateway_directory.set(neha_gateway::ClusterSnapshot {
        active: std::collections::HashMap::new(),
        by_id: std::collections::HashMap::new(),
        nodes: vec![neha_gateway::ClusterNode {
            pod_id: uuid::Uuid::new_v4(),
            addr: owner.running.addr,
            draining: false,
            compute_pool: "default".to_owned(),
        }],
    });
    let gateway_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(
        neha_gateway::Config {
            domain: DOMAIN.to_owned(),
            root_upstreams: vec![host.authority().to_owned()],
            single_space_address: Some("default".to_owned()),
            public_pages_origin: None,
            secret: SECRET.as_bytes().to_vec(),
            trusted_proxies: vec!["127.0.0.1/32".parse().unwrap()],
            connect_timeout: Duration::from_millis(750),
            cold_wake_timeout: Duration::from_secs(2),
            response_header_timeout: Duration::from_secs(30),
            refresh_interval: Duration::from_secs(1),
            websocket_idle_timeout: Duration::from_secs(300),
            unknown_rate_limit: 2,
            unknown_rate_window: Duration::from_secs(10),
            local_compute_pools: vec!["default".to_owned()],
            compute_pool_gateways: std::collections::HashMap::new(),
            pool_only: false,
            allow_custom_space_domains: false,
        },
        gateway_listener,
        gateway_directory.clone(),
    )
    .await
    .unwrap();
    host.running
        .set_gateway_url_for_test(format!("http://{}", gateway.addr));
    let setup_url = host.running.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup_url)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let setup = host
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": setup_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK, "{setup:?}");
    let root_cookie = cookie(&setup, "__Host-neha_host");
    let config = host
        .root_get("/api/host/config")
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id = config["default_space_id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    let placement = neha_gateway::SpacePlacement {
        id: space_id,
        owner: None,
        owner_pod: None,
        active: true,
        compute_pool: "default".to_owned(),
    };
    gateway_directory.set(neha_gateway::ClusterSnapshot {
        active: std::collections::HashMap::from([("default".to_owned(), placement.clone())]),
        by_id: std::collections::HashMap::from([(space_id, placement)]),
        nodes: vec![neha_gateway::ClusterNode {
            pod_id: uuid::Uuid::new_v4(),
            addr: owner.running.addr,
            draining: false,
            compute_pool: "default".to_owned(),
        }],
    });
    gateway.refresh().await.unwrap();
    let invitation = host
        .running
        .create_space_invitation_for_test(&root_cookie, &space_id, Some("Cold entry"))
        .await
        .expect("the invitation");
    let invitation_token = token(invitation["url"].as_str().unwrap());
    let registered = host
        .root_post(
            "/api/host/space-invitations/register",
            None,
            json!({
                "token": invitation_token,
                "email": "member@example.com",
                "display_name": "Member",
                "local_name": "Chosen",
                "password": "correct horse battery",
            }),
        )
        .await;
    if registered.status() != HttpStatus::OK {
        let status = registered.status();
        let body = registered.text().await.unwrap_or_default();
        panic!("register returned {status}: {body}");
    }
    let member_cookie = cookie(&registered, "__Host-neha_host");
    let me = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), HttpStatus::OK, "{me:?}");
    assert_eq!(
        me.json::<Value>().await.unwrap()["display_name"],
        json!("Chosen")
    );
    gateway.shutdown().await;
    owner.running.shutdown().await;
    host.running.shutdown().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn cluster_cold_invitation_entry_waits_out_a_slow_owner_open() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let host = Node::start_single(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
    )
    .await;
    let setup_url = host.running.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup_url)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let setup = host
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": setup_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK, "{setup:?}");
    let root_cookie = cookie(&setup, "__Host-neha_host");
    let config = host
        .root_get("/api/host/config")
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id = config["default_space_id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    let invitation = host
        .running
        .create_space_invitation_for_test(&root_cookie, &space_id, Some("Slow cold entry"))
        .await
        .expect("the invitation");
    let invitation_token = token(invitation["url"].as_str().unwrap());

    // Hold the Owner Pod's first runtime open until after the Gateway's
    // injected 50 ms wake timeout, so the invitation entry must retry the
    // idempotent provision instead of surfacing a transient pending state.
    let (open_reached, open_release) =
        neha_deployment::test_support::hosting::pause_open_for_test(space_id);
    let owner = Node::start_single(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::Space,
    )
    .await;
    let gateway_directory = Arc::new(neha_gateway::MemoryDirectory::default());
    gateway_directory.set(neha_gateway::ClusterSnapshot {
        active: std::collections::HashMap::from([(
            "default".to_owned(),
            neha_gateway::SpacePlacement {
                id: space_id,
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
        )]),
        by_id: std::collections::HashMap::from([(
            space_id,
            neha_gateway::SpacePlacement {
                id: space_id,
                owner: None,
                owner_pod: None,
                active: true,
                compute_pool: "default".to_owned(),
            },
        )]),
        nodes: vec![neha_gateway::ClusterNode {
            pod_id: uuid::Uuid::new_v4(),
            addr: owner.running.addr,
            draining: false,
            compute_pool: "default".to_owned(),
        }],
    });
    let gateway_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(
        neha_gateway::Config {
            domain: DOMAIN.to_owned(),
            root_upstreams: vec![host.authority().to_owned()],
            single_space_address: Some("default".to_owned()),
            public_pages_origin: None,
            secret: SECRET.as_bytes().to_vec(),
            trusted_proxies: vec!["127.0.0.1/32".parse().unwrap()],
            connect_timeout: Duration::from_millis(750),
            cold_wake_timeout: Duration::from_millis(50),
            response_header_timeout: Duration::from_secs(30),
            refresh_interval: Duration::from_secs(1),
            websocket_idle_timeout: Duration::from_secs(300),
            unknown_rate_limit: 2,
            unknown_rate_window: Duration::from_secs(10),
            local_compute_pools: vec!["default".to_owned()],
            compute_pool_gateways: std::collections::HashMap::new(),
            pool_only: false,
            allow_custom_space_domains: false,
        },
        gateway_listener,
        gateway_directory.clone(),
    )
    .await
    .unwrap();
    host.running
        .set_gateway_url_for_test(format!("http://{}", gateway.addr));
    gateway.refresh().await.unwrap();

    let client = host.client.clone();
    let base = host.base.clone();
    let registered = tokio::spawn(async move {
        client
            .post(format!("{base}/api/host/space-invitations/register"))
            .header("host", DOMAIN)
            .header("origin", ORIGIN)
            .json(&json!({
                "token": invitation_token,
                "email": "member@example.com",
                "display_name": "Member",
                "local_name": "Chosen",
                "password": "correct horse battery",
            }))
            .send()
            .await
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(60), open_reached.notified())
        .await
        .expect("the Owner Pod starts the paused open");
    // Longer than the Gateway's 50 ms cold-wake timeout: the first wake has
    // failed while the Owner is still opening, and the Host retry budget
    // (5 s injected) still has room to observe the finished open below.
    tokio::time::sleep(Duration::from_millis(100)).await;
    open_release.notify_one();
    let registered = registered.await.unwrap();
    if registered.status() != HttpStatus::OK {
        let status = registered.status();
        let body = registered.text().await.unwrap_or_default();
        panic!("register returned {status}: {body}");
    }
    let member_cookie = cookie(&registered, "__Host-neha_host");
    let me = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), HttpStatus::OK, "{me:?}");
    assert_eq!(
        me.json::<Value>().await.unwrap()["display_name"],
        json!("Chosen")
    );
    gateway.shutdown().await;
    owner.running.shutdown().await;
    host.running.shutdown().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn cluster_member_provision_pending_survives_a_lease_release_race() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let host = Node::start_single(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
    )
    .await;
    let owner = Node::start_single(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::Space,
    )
    .await;
    let gateway_directory = Arc::new(neha_gateway::MemoryDirectory::default());
    gateway_directory.set(neha_gateway::ClusterSnapshot {
        active: std::collections::HashMap::new(),
        by_id: std::collections::HashMap::new(),
        nodes: vec![neha_gateway::ClusterNode {
            pod_id: uuid::Uuid::new_v4(),
            addr: owner.running.addr,
            draining: false,
            compute_pool: "default".to_owned(),
        }],
    });
    let gateway_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(
        neha_gateway::Config {
            domain: DOMAIN.to_owned(),
            root_upstreams: vec![host.authority().to_owned()],
            single_space_address: Some("default".to_owned()),
            public_pages_origin: None,
            secret: SECRET.as_bytes().to_vec(),
            trusted_proxies: vec!["127.0.0.1/32".parse().unwrap()],
            connect_timeout: Duration::from_millis(750),
            cold_wake_timeout: Duration::from_millis(250),
            response_header_timeout: Duration::from_secs(30),
            refresh_interval: Duration::from_secs(1),
            websocket_idle_timeout: Duration::from_secs(300),
            unknown_rate_limit: 2,
            unknown_rate_window: Duration::from_secs(10),
            local_compute_pools: vec!["default".to_owned()],
            compute_pool_gateways: std::collections::HashMap::new(),
            pool_only: false,
            allow_custom_space_domains: false,
        },
        gateway_listener,
        gateway_directory.clone(),
    )
    .await
    .unwrap();
    let host = Arc::new(host);
    host.running
        .set_gateway_url_for_test(format!("http://{}", gateway.addr));
    let setup_url = host.running.setup_url().unwrap().to_owned();
    let setup_token = reqwest::Url::parse(&setup_url)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let setup = host
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": setup_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK, "{setup:?}");
    let root_cookie = cookie(&setup, "__Host-neha_host");
    let config = host
        .root_get("/api/host/config")
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id = config["default_space_id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    let placement = neha_gateway::SpacePlacement {
        id: space_id,
        owner: None,
        owner_pod: None,
        active: true,
        compute_pool: "default".to_owned(),
    };
    gateway_directory.set(neha_gateway::ClusterSnapshot {
        active: std::collections::HashMap::from([("default".to_owned(), placement.clone())]),
        by_id: std::collections::HashMap::from([(space_id, placement)]),
        nodes: vec![neha_gateway::ClusterNode {
            pod_id: uuid::Uuid::new_v4(),
            addr: owner.running.addr,
            draining: false,
            compute_pool: "default".to_owned(),
        }],
    });
    gateway.refresh().await.unwrap();
    let opened = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &root_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(opened.status(), HttpStatus::OK, "{opened:?}");
    let owner_server = owner
        .running
        .space_server_for_test(space_id)
        .await
        .expect("the open Owner Space");
    let owner_local = server_test::identity(&owner_server)
        .owner_account()
        .await
        .unwrap()
        .expect("the local Owner");
    let board: Id = server_test::execute_command(
        &owner_server,
        &owner_local,
        CommandCall::BoardCreate {
            name: "Cluster Roadmap".to_owned(),
            description: None,
            users: Vec::new(),
            bots: Vec::new(),
            claimants: Vec::new(),
            tags: Vec::new(),
            public: false,
        },
    )
    .await
    .expect("the Cluster Board")["board"]
        .as_str()
        .expect("a Board id")
        .parse()
        .expect("a Board identifier");
    // The test must not hold the old runtime across the lease-release retry:
    // its home lock would keep the reopened Owner Pod from claiming it.
    drop(owner_server);
    let invitation = host
        .running
        .create_space_invitation_with_landing_for_test(
            &root_cookie,
            &space_id,
            Some("Lease race"),
            Some("board"),
            Some(board),
        )
        .await
        .expect("the invitation");
    let invitation_token = token(invitation["url"].as_str().unwrap());
    let (reached, release) =
        neha_deployment::test_support::hosting::pause_member_provision_for_test(space_id);
    let previous_wait = host
        .running
        .set_member_provision_wait_for_test(Duration::from_millis(200));
    let registering_host = Arc::clone(&host);
    let registering_token = invitation_token.clone();
    let registering = tokio::spawn(async move {
        registering_host
            .root_post(
                "/api/host/space-invitations/register",
                None,
                json!({
                    "token": registering_token,
                    "email": "member@example.com",
                    "display_name": "Member",
                    "local_name": "Chosen",
                    "password": "correct horse battery",
                }),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), reached.notified())
        .await
        .expect("the Owner receives MemberProvision before rechecking its lease");
    sqlx::query(
        "UPDATE space_leases SET owner_id = NULL, owner_pod_id = NULL, heartbeat_at = NULL, draining = false WHERE space_id = $1",
    )
    .bind(*space_id.as_uuid())
    .execute(&admin)
    .await
    .unwrap();
    release.notify_one();
    let pending = registering.await.unwrap();
    assert_eq!(
        pending.status(),
        HttpStatus::SERVICE_UNAVAILABLE,
        "{pending:?}"
    );
    let member_cookie = cookie(&pending, "__Host-neha_host");
    assert_eq!(
        pending.json::<Value>().await.unwrap()["code"],
        json!("member_provision_pending")
    );
    host.running
        .set_member_provision_wait_for_test(previous_wait);
    owner.running.stop_runtime_for_test(space_id).await;
    // The lease release and the stopped Owner runtime converge asynchronously:
    // the Host can still observe the previous Owner, or one that has not
    // finished reopening the Space, and answer the documented retryable
    // `member_provision_pending` response. Retry the consumed invitation as the
    // same Account until the Space serves provisioning again, bound by a
    // deadline so a real regression still fails the test.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let retried = loop {
        // The deadline bounds the whole attempt: a response whose status
        // arrives in time but whose body stalls must not outlive the retry
        // bound either.
        let (status, body) = tokio::time::timeout_at(deadline, async {
            let response = host
                .root_post(
                    "/api/host/space-invitations/accept",
                    Some(&member_cookie),
                    json!({"token": invitation_token, "display_name": "Chosen"}),
                )
                .await;
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            (status, body)
        })
        .await
        .expect("the accept retry answers within the retry bound");
        if status == HttpStatus::OK {
            break (status, body);
        }
        let code = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|body| body["code"].as_str().map(str::to_owned));
        assert_eq!(
            (status, code.as_deref()),
            (
                HttpStatus::SERVICE_UNAVAILABLE,
                Some("member_provision_pending")
            ),
            "retried accept failed: {body}"
        );
        assert!(
            tokio::time::Instant::now() < deadline,
            "the Space did not provision the Member within the retry bound: {body}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(retried.0, HttpStatus::OK, "{retried:?}");
    let me = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), HttpStatus::OK, "{me:?}");
    assert_eq!(
        me.json::<Value>().await.unwrap()["display_name"],
        json!("Chosen")
    );
    let owner_server = owner
        .running
        .space_server_for_test(space_id)
        .await
        .expect("the reopened Owner Space");
    let member_local = server_test::identity(&owner_server)
        .test_account_by_name("Chosen")
        .await
        .unwrap()
        .expect("the provisioned Member");
    let board_member_roles = |state: &neha_record::state::State| -> Vec<neha::record::GroupRole> {
        state.boards[&board]
            .members
            .iter()
            .filter_map(|member| match member.member {
                neha::record::GroupMemberRef::User { id } if id == member_local.id => {
                    Some(member.role)
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        board_member_roles(&server_test::state(&owner_server).read().unwrap()),
        vec![neha::record::GroupRole::Post],
        "the Owner Pod applies the accepted invitation's Board landing exactly once"
    );
    // Retrying the consumed acceptance is safe and remains idempotent.
    let retried_again = host
        .root_post(
            "/api/host/space-invitations/accept",
            Some(&member_cookie),
            json!({"token": invitation_token, "display_name": "Chosen"}),
        )
        .await;
    assert_eq!(
        retried_again.status(),
        HttpStatus::OK,
        "a consumed invitation retry still answers OK"
    );
    assert_eq!(
        board_member_roles(&server_test::state(&owner_server).read().unwrap()),
        vec![neha::record::GroupRole::Post],
        "a retried acceptance neither duplicates nor downgrades the Board Grant"
    );
    let owner_local = server_test::identity(&owner_server)
        .owner_account()
        .await
        .unwrap()
        .unwrap();
    // A Member who already holds Board Manage keeps it when a landing
    // invitation is accepted (and retried).
    server_test::execute_command(
        &owner_server,
        &owner_local,
        CommandCall::BoardGrantSet {
            board,
            principal: neha::record::GroupPrincipal::User {
                id: member_local.id,
            },
            role: neha::record::GroupRole::Manage,
        },
    )
    .await
    .expect("grant Board Manage");
    let no_downgrade = host
        .running
        .create_space_invitation_with_landing_for_test(
            &root_cookie,
            &space_id,
            Some("No downgrade"),
            Some("board"),
            Some(board),
        )
        .await
        .expect("the no-downgrade invitation");
    let no_downgrade_token = token(no_downgrade["url"].as_str().unwrap());
    for _ in 0..2 {
        let accepted = host
            .root_post(
                "/api/host/space-invitations/accept",
                Some(&member_cookie),
                json!({"token": no_downgrade_token}),
            )
            .await;
        assert_eq!(accepted.status(), HttpStatus::OK, "{accepted:?}");
        assert_eq!(
            board_member_roles(&server_test::state(&owner_server).read().unwrap()),
            vec![neha::record::GroupRole::Manage],
            "an existing higher Board Grant is never downgraded by a landing"
        );
    }
    // A deleted landing target skips its Grant without blocking the invitee's
    // entry through the Owner Pod.
    let deleted_board: Id = server_test::execute_command(
        &owner_server,
        &owner_local,
        CommandCall::BoardCreate {
            name: "Deleted target".to_owned(),
            description: None,
            users: Vec::new(),
            bots: Vec::new(),
            claimants: Vec::new(),
            tags: Vec::new(),
            public: false,
        },
    )
    .await
    .expect("the deleted Board")["board"]
        .as_str()
        .expect("a Board id")
        .parse()
        .expect("a Board identifier");
    let deleted_invitation = host
        .running
        .create_space_invitation_with_landing_for_test(
            &root_cookie,
            &space_id,
            Some("Deleted target"),
            Some("board"),
            Some(deleted_board),
        )
        .await
        .expect("the deleted-target invitation");
    server_test::execute_command(
        &owner_server,
        &owner_local,
        CommandCall::BoardDelete {
            board: deleted_board,
        },
    )
    .await
    .expect("delete the landing Board");
    let registered = host
        .root_post(
            "/api/host/space-invitations/register",
            None,
            json!({
                "token": token(deleted_invitation["url"].as_str().unwrap()),
                "email": "second@example.com",
                "display_name": "Second Member",
                "local_name": "Second",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(registered.status(), HttpStatus::OK, "{registered:?}");
    let second_cookie = cookie(&registered, "__Host-neha_host");
    let second_me = owner
        .client
        .get(format!("{}/api/me", owner.base))
        .header("host", DOMAIN)
        .header("cookie", &second_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(second_me.status(), HttpStatus::OK, "{second_me:?}");
    assert_eq!(
        second_me.json::<Value>().await.unwrap()["display_name"],
        json!("Second")
    );
    gateway.shutdown().await;
    owner.running.shutdown().await;
    let host = Arc::try_unwrap(host).ok().unwrap();
    host.running.shutdown().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn gateway_serves_real_single_origin_roles_before_and_after_setup() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!("skipping Gateway SingleOrigin role test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let host_directory = tempfile::tempdir().unwrap();
    let host_ui = host_directory.path().join("ui");
    std::fs::create_dir_all(host_ui.join("assets")).unwrap();
    std::fs::write(
        host_ui.join("index.html"),
        "<!doctype html><title>Host shell</title>",
    )
    .unwrap();
    std::fs::write(host_ui.join("assets/app.js"), "host asset").unwrap();
    let host = Node::start_single_with_ui(
        host_directory,
        (*pool).clone(),
        control.clone(),
        Role::Host,
        Some(host_ui),
    )
    .await;
    let owner_directory = tempfile::tempdir().unwrap();
    let owner_ui = owner_directory.path().join("ui");
    std::fs::create_dir_all(owner_ui.join("assets")).unwrap();
    std::fs::write(
        owner_ui.join("index.html"),
        "<!doctype html><title>Space shell</title>",
    )
    .unwrap();
    std::fs::write(owner_ui.join("assets/app.js"), "space asset").unwrap();
    let owner = Node::start_single_with_ui(
        owner_directory,
        (*pool).clone(),
        control,
        Role::Space,
        Some(owner_ui),
    )
    .await;
    let direct_shell = host
        .client
        .get(format!("{}/", host.base))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(direct_shell.status(), HttpStatus::OK, "{direct_shell:?}");

    let directory = Arc::new(neha_gateway::MemoryDirectory::default());
    directory.set(neha_gateway::ClusterSnapshot::default());
    let gateway_config = neha_gateway::Config {
        domain: DOMAIN.to_owned(),
        root_upstreams: vec![host.authority().to_owned()],
        single_space_address: Some("default".to_owned()),
        public_pages_origin: None,
        secret: SECRET.as_bytes().to_vec(),
        trusted_proxies: Vec::new(),
        connect_timeout: Duration::from_millis(750),
        cold_wake_timeout: Duration::from_secs(2),
        response_header_timeout: Duration::from_secs(30),
        refresh_interval: Duration::from_secs(1),
        websocket_idle_timeout: Duration::from_secs(300),
        unknown_rate_limit: 2,
        unknown_rate_window: Duration::from_secs(10),
        local_compute_pools: vec!["default".to_owned()],
        compute_pool_gateways: std::collections::HashMap::new(),
        pool_only: false,
        allow_custom_space_domains: false,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = neha_gateway::serve_with_directory(gateway_config, listener, directory.clone())
        .await
        .unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(std::iter::empty())
        .build()
        .unwrap();
    for (path, expected) in [("/", "Host shell"), ("/assets/app.js", "host asset")] {
        let response = client
            .get(format!("http://{}{path}", gateway.addr))
            .header("host", DOMAIN)
            .send()
            .await
            .unwrap();
        if response.status() != HttpStatus::OK {
            panic!(
                "{path} failed: {} {}",
                response.status(),
                response.text().await.unwrap()
            );
        }
        assert!(response.text().await.unwrap().contains(expected), "{path}");
    }

    let setup_url = host.running.setup_url().unwrap();
    let setup_token = reqwest::Url::parse(setup_url)
        .unwrap()
        .fragment()
        .unwrap()
        .to_owned();
    let setup = client
        .post(format!("http://{}/api/host/setup", gateway.addr))
        .header("host", DOMAIN)
        .header("origin", ORIGIN)
        .json(&json!({
            "token": setup_token,
            "email": "owner@example.com",
            "display_name": "Owner",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(setup.status(), HttpStatus::OK, "{setup:?}");
    let root_cookie = cookie(&setup, "__Host-neha_host");
    let config = client
        .get(format!("http://{}/api/host/config", gateway.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(config.status(), HttpStatus::OK);
    let config = config.json::<Value>().await.unwrap();
    let space_id = config["default_space_id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    let placement = neha_gateway::SpacePlacement {
        id: space_id,
        owner: Some(owner.running.addr),
        owner_pod: None,
        active: true,
        compute_pool: "default".to_owned(),
    };
    directory.set(neha_gateway::ClusterSnapshot {
        active: std::collections::HashMap::from([("default".to_owned(), placement.clone())]),
        by_id: std::collections::HashMap::from([(space_id, placement)]),
        nodes: vec![neha_gateway::ClusterNode {
            pod_id: uuid::Uuid::new_v4(),
            addr: owner.running.addr,
            draining: false,
            compute_pool: "default".to_owned(),
        }],
    });
    gateway.refresh().await.unwrap();

    for (path, expected) in [("/", "Space shell"), ("/assets/app.js", "space asset")] {
        let response = client
            .get(format!("http://{}{path}", gateway.addr))
            .header("host", DOMAIN)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), HttpStatus::OK, "{path}");
        assert!(response.text().await.unwrap().contains(expected), "{path}");
    }
    let boot = client
        .get(format!("http://{}/api/host/config", gateway.addr))
        .header("host", DOMAIN)
        .send()
        .await
        .unwrap();
    assert_eq!(boot.status(), HttpStatus::OK);
    let me = client
        .get(format!("http://{}/api/me", gateway.addr))
        .header("host", DOMAIN)
        .header("cookie", &root_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), HttpStatus::OK, "{me:?}");
    assert_eq!(
        host.client
            .get(format!("{}/api/me", host.base))
            .header("host", DOMAIN)
            .send()
            .await
            .unwrap()
            .status(),
        HttpStatus::NOT_FOUND
    );
    gateway.shutdown().await;
    owner.running.shutdown().await;
    host.running.shutdown().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn split_role_space_pod_shares_direct_invitation_capability_through_postgres() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!(
            "skipping PostgreSQL direct-invitation capability test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let mail = MailServer::start().await;

    // The Host Pod holds the mailer; the Space Pod holds no mail or IdP secrets.
    let host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
        None,
        Some(mail.mailer()),
    )
    .await;
    let space = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Space,
        None,
        None,
    )
    .await;
    let operator_token =
        std::fs::read_to_string(host._directory.path().join("host/operator-token"))
            .unwrap()
            .trim()
            .to_owned();
    let setup = host
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": operator_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK, "{setup:?}");
    let root_cookie = cookie(&setup, "__Host-neha_host");

    // Verify the Owner so it can receive a direct invitation.
    let requested = host
        .root_post(
            "/api/host/email/verify/request",
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(requested.status(), HttpStatus::OK, "{requested:?}");
    let verified = host
        .root_post(
            "/api/host/email/verify",
            Some(&root_cookie),
            json!({
                "code": mail
                    .wait_for_code_matching("owner@example.com", "email verification")
                    .await,
            }),
        )
        .await;
    assert_eq!(verified.status(), HttpStatus::OK, "{verified:?}");

    // The Owner's own Space is where it reads the received-invitation badge.
    let inbox = host
        .root_post(
            "/api/host/spaces",
            Some(&root_cookie),
            json!({"name": "Inbox", "address": "inbox"}),
        )
        .await;
    assert_eq!(inbox.status(), HttpStatus::OK, "{inbox:?}");
    let inbox = inbox.json::<Value>().await.unwrap();
    let inbox_id = inbox["space"]["id"].as_str().unwrap().to_owned();
    let inbox_address = inbox["space"]["address"].as_str().unwrap().to_owned();
    let inbox_host = format!("{inbox_address}.{DOMAIN}");

    // A verified second Account owns the Space that sends a direct invitation.
    let invitation = host
        .root_post(
            "/api/host/invitations",
            Some(&root_cookie),
            json!({"quota": 1}),
        )
        .await;
    assert_eq!(invitation.status(), HttpStatus::OK, "{invitation:?}");
    let invitation = invitation.json::<Value>().await.unwrap();
    let invitation_token = token(invitation["url"].as_str().unwrap());
    let invitation_verified = host
        .root_post(
            "/api/host/invitations/verify",
            None,
            json!({"token": invitation_token, "email": "inviter@example.com"}),
        )
        .await;
    assert_eq!(
        invitation_verified.status(),
        HttpStatus::OK,
        "{invitation_verified:?}"
    );
    let inviter = host
        .root_post(
            "/api/host/invitations/redeem",
            None,
            json!({
                "token": invitation_token,
                "email": "inviter@example.com",
                "display_name": "Inviter",
                "password": "correct horse battery",
                "code": mail
                    .wait_for_code_matching("inviter@example.com", "invitation code")
                    .await,
            }),
        )
        .await;
    assert_eq!(inviter.status(), HttpStatus::OK, "{inviter:?}");
    let inviter_cookie = cookie(&inviter, "__Host-neha_host");
    let target = host
        .root_post(
            "/api/host/spaces",
            Some(&inviter_cookie),
            json!({"name": "Target", "address": "target"}),
        )
        .await;
    assert_eq!(target.status(), HttpStatus::OK, "{target:?}");
    let target = target.json::<Value>().await.unwrap();
    let target_id = target["space"]["id"].as_str().unwrap().to_owned();
    let target_address = target["space"]["address"].as_str().unwrap().to_owned();
    let target_host = format!("{target_address}.{DOMAIN}");

    // The Inviter enters the Target through the Host Pod; the handoff lands on
    // the Space Pod, which opens the Target's runtime there.
    let entered = host
        .root_post(
            &format!("/api/host/spaces/{target_id}/enter"),
            Some(&inviter_cookie),
            json!({}),
        )
        .await;
    assert_eq!(entered.status(), HttpStatus::OK, "{entered:?}");
    let entered = entered.json::<Value>().await.unwrap();
    let inviter_space_cookie =
        exchange_handoff(&space, &target_address, entered["url"].as_str().unwrap()).await;

    // The Space Pod has no mailer, yet the Host Pod's shared capability enables
    // direct invitations for its bootstrap and create route.
    let bootstrap: Value = space
        .space_get("/api/space/bootstrap", &target_host)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(bootstrap["direct_invitations"], json!(true), "{bootstrap}");
    let created = space
        .client
        .post(format!("{}/api/space/invitations", space.base))
        .header("host", &target_host)
        .header("cookie", &inviter_space_cookie)
        .json(&json!({"recipient": "owner@example.com", "label": "Direct to owner"}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), HttpStatus::OK);
    let created: Value = created.json().await.unwrap();
    assert_eq!(created["url"], Value::Null);
    assert_eq!(created["invitation"]["kind"], json!("direct"));
    assert_eq!(created["invitation"]["status"], json!("pending"));
    assert_eq!(
        created["invitation"]["recipient"],
        json!("owner@example.com")
    );

    // The Owner reads the same pending count from the Space Pod badge and the
    // Host Pod config.
    let entered_inbox = host
        .root_post(
            &format!("/api/host/spaces/{inbox_id}/enter"),
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(entered_inbox.status(), HttpStatus::OK, "{entered_inbox:?}");
    let entered_inbox = entered_inbox.json::<Value>().await.unwrap();
    let owner_space_cookie = exchange_handoff(
        &space,
        &inbox_address,
        entered_inbox["url"].as_str().unwrap(),
    )
    .await;
    let space_count = space
        .client
        .get(format!(
            "{}/api/space/invitations/received-count",
            space.base
        ))
        .header("host", &inbox_host)
        .header("cookie", &owner_space_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(space_count.status(), HttpStatus::OK);
    let space_count: Value = space_count.json().await.unwrap();
    assert_eq!(space_count["pending_count"], json!(1));
    let host_config: Value = host
        .root_get_authed("/api/host/config", &root_cookie)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(host_config["direct_invitations"], json!(true));
    assert_eq!(
        host_config["console"]["invitations"]["received"],
        json!(true)
    );
    assert_eq!(
        host_config["console"]["invitations"]["pending_count"],
        space_count["pending_count"]
    );

    // Restarting the Host Pod without a mailer (and no OIDC provider) publishes
    // the capability off; the still-running Space Pod fails closed at once.
    let Node { running, .. } = host;
    running.shutdown().await;
    let host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
        None,
        None,
    )
    .await;
    let bootstrap: Value = space
        .space_get("/api/space/bootstrap", &target_host)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        bootstrap["direct_invitations"],
        json!(false),
        "the restarted Host Pod publishes direct invitations off: {bootstrap}"
    );
    let refused = space
        .client
        .post(format!("{}/api/space/invitations", space.base))
        .header("host", &target_host)
        .header("cookie", &inviter_space_cookie)
        .json(&json!({"recipient": "member@example.com"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), HttpStatus::BAD_REQUEST);
    let refused: Value = refused.json().await.unwrap();
    assert_eq!(
        refused["code"],
        json!("direct_invitations_unavailable"),
        "{refused}"
    );
    let host_config: Value = host
        .root_get_authed("/api/host/config", &root_cookie)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(host_config["direct_invitations"], json!(false));
    assert_eq!(
        host_config["console"]["invitations"]["received"],
        json!(false)
    );
    assert_eq!(
        host_config["console"]["invitations"]["pending_count"],
        json!(0)
    );

    // A stale shared "1" cannot turn the Host's own capability back on; the
    // Space Pod's shared reader still sees it.
    let updated = sqlx::query(
        "UPDATE auth_state SET value = $1 \
         WHERE kind = 'deployment_capability' AND key = 'direct_space_invitations'",
    )
    .bind(b"1".to_vec())
    .execute(&*pool)
    .await
    .unwrap();
    assert_eq!(updated.rows_affected(), 1);
    let host_config: Value = host
        .root_get_authed("/api/host/config", &root_cookie)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        host_config["direct_invitations"],
        json!(false),
        "the Host ignores a stale shared capability: {host_config}"
    );
    assert_eq!(
        host_config["console"]["invitations"]["received"],
        json!(false)
    );
    assert_eq!(
        host_config["console"]["invitations"]["pending_count"],
        json!(0)
    );
    let bootstrap: Value = space
        .space_get("/api/space/bootstrap", &target_host)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(
        bootstrap["direct_invitations"],
        json!(true),
        "the Space Pod reads the shared capability: {bootstrap}"
    );

    space.running.shutdown().await;
    host.running.shutdown().await;
    control.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn host_and_space_roles_keep_their_request_planes() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let all = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::All,
        None,
        None,
    )
    .await;
    let operator_token = std::fs::read_to_string(all._directory.path().join("host/operator-token"))
        .unwrap()
        .trim()
        .to_owned();
    let setup = all
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": operator_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK);
    let root_cookie = cookie(&setup, "__Host-neha_host");
    let created = all
        .root_post(
            "/api/host/spaces",
            Some(&root_cookie),
            json!({"name": "Role Space"}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id = created["space"]["id"].as_str().unwrap();
    let space_host = format!("{}.{DOMAIN}", created["space"]["address"].as_str().unwrap());
    let nodes_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cluster_nodes")
        .fetch_one(&*pool)
        .await
        .unwrap();

    let host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
        None,
        None,
    )
    .await;
    assert_eq!(
        host.root_get("/api/host/config").await.status(),
        HttpStatus::OK
    );
    let misdirected = host.space_get("/healthz", &space_host).await;
    assert_eq!(misdirected.status(), HttpStatus::MISDIRECTED_REQUEST);
    assert_eq!(
        misdirected.headers().get("x-neha-owner-addr").unwrap(),
        all.authority()
    );
    let nodes_after_host: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cluster_nodes")
        .fetch_one(&*pool)
        .await
        .unwrap();
    assert_eq!(
        nodes_after_host, nodes_before,
        "Host Pods are not Space Owners"
    );

    let space = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::Space,
        None,
        None,
    )
    .await;
    assert_eq!(
        space.root_get("/api/host/config").await.status(),
        HttpStatus::NOT_FOUND
    );
    let misdirected = space.space_get("/healthz", &space_host).await;
    assert_eq!(misdirected.status(), HttpStatus::MISDIRECTED_REQUEST);
    assert_eq!(
        misdirected.headers().get("x-neha-owner-addr").unwrap(),
        all.authority()
    );
    let internal = space
        .client
        .post(format!("{}/internal/spaces/{space_id}/freeze", space.base))
        .header("host", DOMAIN)
        .json(&json!({"epoch": 1}))
        .send()
        .await
        .unwrap();
    assert_eq!(internal.status(), HttpStatus::FORBIDDEN);
    let nodes_after_space: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cluster_nodes")
        .fetch_one(&*pool)
        .await
        .unwrap();
    assert_eq!(nodes_after_space, nodes_before + 1);

    all.running.shutdown().await;
    host.running.shutdown().await;
    space.running.shutdown().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn host_role_completes_lifecycle_through_space_pods() {
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "postgres_stateless_host::host_role_completes_lifecycle_through_space_pods_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("NEHA_H2_CHILD", "1")
        .env("NEHA_TEST_S3_CREDENTIALS", "1")
        .env("AWS_ACCESS_KEY_ID", "test")
        .env("AWS_SECRET_ACCESS_KEY", "test")
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(120), child.output())
        .await
        .expect("the Host lifecycle acceptance child finishes")
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "Host lifecycle acceptance child failed:\n{stdout}\n{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run by the isolated Host lifecycle acceptance parent"]
async fn host_role_completes_lifecycle_through_space_pods_child() {
    if std::env::var_os("NEHA_H2_CHILD").is_none() {
        return;
    }
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let mail = MailServer::start().await;
    let supervisor = Supervisor::start().await;
    let s3 = S3Server::start().await;
    let host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
        None,
        Some(mail.mailer()),
    )
    .await;
    let space = Node::start_with_storage(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::Space,
        Some(supervisor.config()),
        None,
        s3.storage(),
    )
    .await;

    let operator_token =
        std::fs::read_to_string(host._directory.path().join("host/operator-token"))
            .unwrap()
            .trim()
            .to_owned();
    let setup = host
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": operator_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK, "{setup:?}");
    let root_cookie = cookie(&setup, "__Host-neha_host");

    let created = host
        .root_post(
            "/api/host/spaces",
            Some(&root_cookie),
            json!({"name": "Lifecycle", "address": "lifecycle"}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id = created["space"]["id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    let address = created["space"]["address"].as_str().unwrap().to_owned();
    assert!(host.running.space_server_for_test(space_id).await.is_none());

    let invitation = host
        .root_post(
            "/api/host/invitations",
            Some(&root_cookie),
            json!({"quota": 1}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let invitation_token = token(invitation["url"].as_str().unwrap());
    assert_eq!(
        host.root_post(
            "/api/host/invitations/verify",
            None,
            json!({"token": invitation_token, "email": "member@example.com"}),
        )
        .await
        .status(),
        HttpStatus::OK
    );
    let member = host
        .root_post(
            "/api/host/invitations/redeem",
            None,
            json!({
                "token": invitation_token,
                "email": "member@example.com",
                "display_name": "Member",
                "password": "correct horse battery",
                "code": mail.last_code(),
            }),
        )
        .await;
    assert_eq!(member.status(), HttpStatus::OK, "{member:?}");
    let member_cookie = cookie(&member, "__Host-neha_host");
    let space_invitation = host
        .running
        .create_space_invitation_for_test(&root_cookie, &space_id, None)
        .await
        .expect("the invitation");
    let space_invitation_token = token(space_invitation["url"].as_str().unwrap());
    let mut accepted = host
        .root_post(
            "/api/host/space-invitations/accept",
            Some(&member_cookie),
            json!({"token": space_invitation_token}),
        )
        .await;
    if accepted.status() == HttpStatus::SERVICE_UNAVAILABLE {
        space
            .running
            .open_runtime_for_test(&address)
            .await
            .expect("the Space Owner opens");
        accepted = host
            .root_post(
                "/api/host/space-invitations/accept",
                Some(&member_cookie),
                json!({"token": space_invitation_token}),
            )
            .await;
    }
    assert_eq!(accepted.status(), HttpStatus::OK, "{accepted:?}");
    let handoff = accepted.json::<Value>().await.unwrap();

    let registration_invitation = host
        .running
        .create_space_invitation_for_test(&root_cookie, &space_id, None)
        .await
        .expect("the invitation");
    let registration_token = token(registration_invitation["url"].as_str().unwrap());
    assert_eq!(
        host.root_post(
            "/api/host/space-invitations/verify",
            None,
            json!({"token": registration_token, "email": "new-member@example.com"}),
        )
        .await
        .status(),
        HttpStatus::OK
    );
    let registered = host
        .root_post(
            "/api/host/space-invitations/register",
            None,
            json!({
                "token": registration_token,
                "email": "new-member@example.com",
                "display_name": "New Member",
                "password": "correct horse battery",
                "code": mail.last_code(),
            }),
        )
        .await;
    assert_eq!(registered.status(), HttpStatus::OK, "{registered:?}");
    let registered = registered.json::<Value>().await.unwrap();
    assert!(host.running.space_server_for_test(space_id).await.is_none());
    let new_member_space_cookie =
        exchange_handoff(&space, &address, registered["url"].as_str().unwrap()).await;
    assert!(
        space
            .running
            .space_server_for_test(space_id)
            .await
            .is_some()
    );
    let new_member_logout = space
        .client
        .post(format!("{}/api/logout/space", space.base))
        .header("host", format!("{address}.{DOMAIN}"))
        .header("cookie", &new_member_space_cookie)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(new_member_logout.status(), HttpStatus::OK);

    let impact_path = format!("/api/host/spaces/{space_id}/leave-impact");
    let cold_impact = host
        .client
        .get(format!("{}{impact_path}", host.base))
        .header("host", DOMAIN)
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(cold_impact.status(), HttpStatus::OK, "{cold_impact:?}");
    assert!(host.running.space_server_for_test(space_id).await.is_none());

    let _member_space_cookie =
        exchange_handoff(&space, &address, handoff["url"].as_str().unwrap()).await;
    assert!(
        space
            .running
            .space_server_for_test(space_id)
            .await
            .is_some()
    );
    let hot_impact = host
        .client
        .get(format!("{}{impact_path}", host.base))
        .header("host", DOMAIN)
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(hot_impact.status(), HttpStatus::OK, "{hot_impact:?}");
    assert!(host.running.space_server_for_test(space_id).await.is_none());

    let cold_created = host
        .root_post(
            "/api/host/spaces",
            Some(&root_cookie),
            json!({"name": "Cold", "address": "cold"}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let cold_id = cold_created["space"]["id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    let mut calls = supervisor.state.epochs.lock().unwrap().len();
    let frozen_cold = host
        .root_patch(
            &format!("/api/host/admin/spaces/{cold_id}"),
            &root_cookie,
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(frozen_cold.status(), HttpStatus::OK, "{frozen_cold:?}");
    assert!(space.running.space_server_for_test(cold_id).await.is_none());
    calls += 1;
    supervisor.wait_for_calls(calls).await;
    assert_eq!(
        supervisor.state.keep_data.lock().unwrap().last(),
        Some(&true)
    );
    let stopped_epoch = supervisor
        .state
        .epochs
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(
        stopped_epoch,
        pg_test::fencing_token_for_test(&pool, cold_id)
            .await
            .unwrap()
            .to_string()
    );

    let frozen_hot = host
        .root_patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            &root_cookie,
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(frozen_hot.status(), HttpStatus::OK, "{frozen_hot:?}");
    calls += 1;
    supervisor.wait_for_calls(calls).await;
    assert!(
        space
            .running
            .space_server_for_test(space_id)
            .await
            .is_none()
    );

    supervisor.state.fail_next.store(true, Ordering::SeqCst);
    let failed_retry = host
        .root_patch(
            &format!("/api/host/admin/spaces/{cold_id}"),
            &root_cookie,
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(failed_retry.status(), HttpStatus::INTERNAL_SERVER_ERROR);
    calls += 4;
    supervisor.wait_for_calls(calls).await;
    supervisor.state.fail_next.store(false, Ordering::SeqCst);
    calls += 1;
    supervisor.wait_for_calls(calls).await;
    assert_eq!(
        supervisor.state.keep_data.lock().unwrap().last(),
        Some(&true)
    );
    let retried_epoch = supervisor
        .state
        .epochs
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(
        retried_epoch,
        pg_test::fencing_token_for_test(&pool, cold_id)
            .await
            .unwrap()
            .to_string()
    );

    let leave = host
        .root_post(
            &format!("/api/host/spaces/{space_id}/leave"),
            Some(&member_cookie),
            json!({}),
        )
        .await;
    assert_eq!(leave.status(), HttpStatus::SERVICE_UNAVAILABLE);
    let unfrozen = host
        .root_patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            &root_cookie,
            json!({"disabled": false}),
        )
        .await;
    if unfrozen.status() != HttpStatus::OK {
        let status = unfrozen.status();
        let body = unfrozen.text().await.unwrap_or_default();
        panic!("unfreeze returned {status}: {body}");
    }
    assert!(host.running.space_server_for_test(space_id).await.is_none());
    assert!(
        space
            .running
            .space_server_for_test(space_id)
            .await
            .is_some()
    );
    let cleaned: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_members \
         WHERE space_id = $1 AND cleanup_completed_at IS NOT NULL",
    )
    .bind(space_id.to_string())
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(cleaned, 1);

    let mut calls = supervisor.state.epochs.lock().unwrap().len();
    let deleted = host
        .root_post(
            &format!("/api/host/spaces/{space_id}/delete"),
            Some(&root_cookie),
            json!({"name": "Lifecycle"}),
        )
        .await;
    assert_eq!(deleted.status(), HttpStatus::NO_CONTENT, "{deleted:?}");
    calls += 1;
    supervisor.wait_for_calls(calls).await;

    sqlx::query(
        "INSERT INTO computer_tokens (space_id, token_hash, computer_id, created_at) \
         VALUES ($1, $2, 'old-computer', 0)",
    )
    .bind(space_id.as_uuid())
    .bind([2_u8; 32].as_slice())
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO computer_codes (space_id, device_id, code_hash, poll_hash, token_hash, \
         machine, workspace, created_at, expires_at, tries) \
         VALUES ($1, 'old-device', $2, $3, $4, 'machine', 'workspace', 0, 1, 0)",
    )
    .bind(space_id.as_uuid())
    .bind([4_u8; 32].as_slice())
    .bind([5_u8; 32].as_slice())
    .bind([6_u8; 32].as_slice())
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO computer_tickets (space_id, ticket_hash, owner, created_at, expires_at) \
         VALUES ($1, $2, $3, 0, 1)",
    )
    .bind(space_id.as_uuid())
    .bind([7_u8; 32].as_slice())
    .bind([8_u8; 32].as_slice())
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO space_secrets (space_id, name, ciphertext, updated_at) \
         VALUES ($1, 'worker:old', $2, 0)",
    )
    .bind(space_id.as_uuid())
    .bind([3_u8; 32].as_slice())
    .execute(&admin)
    .await
    .unwrap();

    let owner_pod: uuid::Uuid =
        sqlx::query_scalar("SELECT pod_id FROM cluster_nodes WHERE pod_addr = $1")
            .bind(space.authority())
            .fetch_one(&admin)
            .await
            .unwrap();
    sqlx::query(
        "UPDATE space_leases SET owner_pod_id = $1, heartbeat_at = now(), draining = false \
         WHERE space_id = $2",
    )
    .bind(owner_pod)
    .bind(space_id.as_uuid())
    .execute(&admin)
    .await
    .unwrap();
    let refused = host
        .root_post(
            &format!("/api/host/admin/spaces/{space_id}/restore"),
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(refused.status(), HttpStatus::CONFLICT, "{refused:?}");
    for table in ["computer_tokens", "computer_codes", "computer_tickets"] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
        )))
        .bind(space_id.as_uuid())
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(count, 1, "a live Owner must preserve {table}");
    }
    sqlx::query(
        "UPDATE space_leases SET owner_pod_id = NULL, heartbeat_at = NULL WHERE space_id = $1",
    )
    .bind(space_id.as_uuid())
    .execute(&admin)
    .await
    .unwrap();

    let restored = host
        .root_post(
            &format!("/api/host/admin/spaces/{space_id}/restore"),
            Some(&root_cookie),
            json!({}),
        )
        .await;
    assert_eq!(restored.status(), HttpStatus::NO_CONTENT, "{restored:?}");
    calls += 1;
    supervisor.wait_for_calls(calls).await;
    for table in ["computer_tokens", "computer_codes", "computer_tickets"] {
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM {table} WHERE space_id = $1"
        )))
        .bind(space_id.as_uuid())
        .fetch_one(&admin)
        .await
        .unwrap();
        assert_eq!(count, 0, "{table} credentials survive restore");
    }
    let worker_secrets: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM space_secrets WHERE space_id = $1 AND name LIKE 'worker:%'",
    )
    .bind(space_id.as_uuid())
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(worker_secrets, 0);
    assert!(host.running.space_server_for_test(space_id).await.is_none());
    assert!(
        space
            .running
            .space_server_for_test(space_id)
            .await
            .is_none()
    );

    let deleted_again = host
        .root_post(
            &format!("/api/host/spaces/{space_id}/delete"),
            Some(&root_cookie),
            json!({"name": "Lifecycle"}),
        )
        .await;
    assert_eq!(
        deleted_again.status(),
        HttpStatus::NO_CONTENT,
        "{deleted_again:?}"
    );
    calls += 1;
    supervisor.wait_for_calls(calls).await;
    sqlx::query("UPDATE host_spaces SET deleted_at = $2 WHERE id = $1")
        .bind(space_id.to_string())
        .bind(neha::time::Timestamp::now().as_microseconds() - 8 * 24 * 60 * 60 * 1_000_000)
        .execute(&admin)
        .await
        .unwrap();
    let object = format!("spaces/spaces/{space_id}/proof");
    s3.state
        .objects
        .lock()
        .await
        .insert(object.clone(), b"proof".to_vec());
    let purged = space.running.purge_expired_spaces_for_test().await.unwrap();
    assert!(purged.iter().any(|(id, _)| *id == space_id));
    calls += 1;
    supervisor.wait_for_calls(calls).await;
    assert_eq!(
        supervisor.state.keep_data.lock().unwrap().last(),
        Some(&false)
    );
    let host_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM host_spaces WHERE id = $1")
        .bind(space_id.to_string())
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(host_rows, 0);
    let cursors: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_cursors WHERE space_id = $1")
        .bind(space_id.as_uuid())
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(cursors, 0);
    assert!(s3.state.deleted.lock().await.contains(&object));

    space.running.shutdown().await;
    let failed_unfreeze = host
        .root_patch(
            &format!("/api/host/admin/spaces/{cold_id}"),
            &root_cookie,
            json!({"disabled": false}),
        )
        .await;
    assert_eq!(failed_unfreeze.status(), HttpStatus::SERVICE_UNAVAILABLE);
    let status: String = sqlx::query_scalar("SELECT status FROM host_spaces WHERE id = $1")
        .bind(cold_id.to_string())
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(status, "disabled");
    host.running.shutdown().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn cluster_startup_refuses_missing_required_configuration() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = pg_test::test_pool_shared_host(&database_url).await.unwrap();
    let mut runtime_url = reqwest::Url::parse(&database_url).unwrap();
    runtime_url.set_username("neha_runtime").unwrap();
    runtime_url.set_password(Some("neha_runtime")).unwrap();
    runtime_url
        .query_pairs_mut()
        .append_pair("options", &format!("-c search_path={schema},public"));
    for case in ["host-key", "worker-missing", "worker-conflict"] {
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "postgres_stateless_host::cluster_startup_refuses_missing_required_configuration_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("NEHA_H2_STARTUP_CHILD", "1")
            .env("NEHA_H2_CASE", case)
            .env("NEHA_DATABASE_URL", runtime_url.as_str())
            .env("NEHA_DEPLOYMENT_MODE", "cluster")
            .env("NEHA_GATEWAY_SECRET", SECRET)
            .env("NEHA_TRUSTED_PROXIES", "127.0.0.1/32")
            .env("NEHA_HOST_KEY", "11".repeat(32))
            .env("NEHA_KEK", "22".repeat(32))
            .env_remove("NEHA_WORKER_SUPERVISOR_URL")
            .env_remove("NEHA_WORKERS_DISABLED")
            .env_remove("NEHA_MASTER_KEY")
            .kill_on_drop(true);
        if case == "host-key" {
            child.env_remove("NEHA_HOST_KEY");
            child.env_remove("NEHA_KEK");
        } else if case == "worker-conflict" {
            child
                .env("NEHA_WORKER_SUPERVISOR_URL", "http://supervisor:8787")
                .env("NEHA_WORKERS_DISABLED", "true");
        }
        let output = tokio::time::timeout(Duration::from_secs(30), child.output())
            .await
            .expect("the startup refusal child finishes")
            .unwrap();
        assert!(
            output.status.success(),
            "{case} startup child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    pool.close().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by the isolated startup refusal parent"]
async fn cluster_startup_refuses_missing_required_configuration_child() {
    if std::env::var_os("NEHA_H2_STARTUP_CHILD").is_none() {
        return;
    }
    let case = std::env::var("NEHA_H2_CASE").unwrap();
    let directory = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let storage = Storage::S3(neha_space::config::S3Storage {
        bucket: "startup".to_owned(),
        region: "us-east-1".to_owned(),
        prefix: "spaces".to_owned(),
        endpoint: "http://127.0.0.1:1".to_owned(),
        profile: None,
        virtual_host: false,
        sse_kms_key_id: None,
    });
    let error = Hosting::start_with_role(
        Config {
            root: directory.path().to_path_buf(),
            storage,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        listener,
        if case == "host-key" {
            Role::Host
        } else {
            Role::Space
        },
    )
    .await
    .expect_err("the invalid Cluster configuration refuses startup");
    let message = error.to_string();
    match case.as_str() {
        "host-key" => assert!(message.contains("NEHA_HOST_KEY"), "{message}"),
        "worker-missing" => {
            assert!(message.contains("NEHA_WORKER_SUPERVISOR_URL"), "{message}");
        }
        "worker-conflict" => {
            assert!(message.contains("mutually exclusive"), "{message}");
        }
        _ => unreachable!(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durable_worker_cleanup_survives_host_restart_and_expired_queue_entries() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let supervisor = Supervisor::start().await;
    supervisor.state.fail_next.store(true, Ordering::SeqCst);
    let host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
        None,
        None,
    )
    .await;
    let space = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::Space,
        Some(supervisor.config()),
        None,
    )
    .await;
    let operator_token =
        std::fs::read_to_string(host._directory.path().join("host/operator-token"))
            .unwrap()
            .trim()
            .to_owned();
    let setup = host
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": operator_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK, "{setup:?}");
    let root_cookie = cookie(&setup, "__Host-neha_host");
    let created = host
        .root_post(
            "/api/host/spaces",
            Some(&root_cookie),
            json!({"name": "Durable", "address": "durable"}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id = created["space"]["id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    let failed = host
        .root_patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            &root_cookie,
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(failed.status(), HttpStatus::INTERNAL_SERVER_ERROR);
    supervisor.wait_for_calls(4).await;
    let persisted: (i64, bool) =
        sqlx::query_as("SELECT epoch, keep_data FROM space_worker_cleanups WHERE space_id = $1")
            .bind(space_id.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(
        persisted.0 as u64,
        pg_test::fencing_token_for_test(&pool, space_id)
            .await
            .unwrap()
    );
    assert!(persisted.1);

    host.running.shutdown().await;
    sqlx::query("UPDATE space_worker_cleanups SET created_at = $2 WHERE space_id = $1")
        .bind(space_id.as_uuid())
        .bind(neha::time::Timestamp::now().as_microseconds() - 2 * 60 * 60 * 1_000_000)
        .execute(&admin)
        .await
        .unwrap();
    let restarted_host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        pg_test::control_pool_from(&pool).await.unwrap(),
        Role::Host,
        None,
        None,
    )
    .await;
    let calls_before = supervisor.state.epochs.lock().unwrap().len();
    supervisor.state.fail_next.store(false, Ordering::SeqCst);
    assert!(
        space.running.maintenance_round_for_test().await.unwrap(),
        "maintenance round must acquire its lock and run"
    );
    supervisor.wait_for_calls(calls_before + 1).await;
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_worker_cleanups WHERE space_id = $1")
            .bind(space_id.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(remaining, 0);
    assert_eq!(
        supervisor.state.keep_data.lock().unwrap().last(),
        Some(&true)
    );
    assert_eq!(
        supervisor.state.epochs.lock().unwrap().last().unwrap(),
        &persisted.0.to_string()
    );

    restarted_host.running.shutdown().await;
    space.running.shutdown().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timed_out_unfreeze_compensates_with_a_durable_freeze() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let supervisor = Supervisor::start().await;
    let host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
        None,
        None,
    )
    .await;
    let space = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::Space,
        Some(supervisor.config()),
        None,
    )
    .await;
    let operator_token =
        std::fs::read_to_string(host._directory.path().join("host/operator-token"))
            .unwrap()
            .trim()
            .to_owned();
    let setup = host
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": operator_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": "correct horse battery",
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK, "{setup:?}");
    let root_cookie = cookie(&setup, "__Host-neha_host");
    let created = host
        .root_post(
            "/api/host/spaces",
            Some(&root_cookie),
            json!({"name": "Timeout", "address": "timeout"}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_id = created["space"]["id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();
    let frozen = host
        .root_patch(
            &format!("/api/host/admin/spaces/{space_id}"),
            &root_cookie,
            json!({"disabled": true}),
        )
        .await;
    assert_eq!(frozen.status(), HttpStatus::OK, "{frozen:?}");
    supervisor.wait_for_calls(1).await;

    let member = Id::new();
    let now = neha::time::Timestamp::now().as_microseconds();
    sqlx::query(
        "INSERT INTO host_accounts (id, email, display_name, password_hash, is_operator, \
         space_quota, created_at) VALUES ($1, $2, 'Member', 'unused', 0, 1, $3)",
    )
    .bind(member.to_string())
    .bind(format!("{member}@example.com"))
    .bind(now)
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO space_members (space_id, account_id, role, created_at, left_at) \
         VALUES ($1, $2, 'member', $3, $3)",
    )
    .bind(space_id.to_string())
    .bind(member.to_string())
    .bind(now)
    .execute(&admin)
    .await
    .unwrap();

    let (reached, release) =
        neha_deployment::test_support::pause_unfreeze_cleanup_for_test(space_id);
    let done = neha_deployment::test_support::unfreeze_done_for_test(space_id);
    // The Host's unfreeze timeout starts before the Owner can open the Space
    // and would otherwise race the delayed cleanup and the assertion against a
    // second Pod. Hold that boundary and fire it below, where the test needs
    // the Host to compensate for a timed-out unfreeze.
    let unfreeze_timeout = neha_deployment::test_support::hold_unfreeze_timeout_for_test(space_id);
    let client = host.client.clone();
    let base = host.base.clone();
    let cookie = root_cookie.clone();
    let path = format!("/api/host/admin/spaces/{space_id}");
    let response = tokio::spawn(async move {
        client
            .patch(format!("{base}{path}"))
            .header("host", DOMAIN)
            .header("origin", ORIGIN)
            .header("cookie", cookie)
            .json(&json!({"disabled": false}))
            .send()
            .await
            .unwrap()
    });
    // This wait includes a cold Owner open. The Host's held timeout is longer
    // than the production budget, so a slow but legitimate open must not fail
    // the test before the scheduled timeout fires below.
    tokio::time::timeout(Duration::from_secs(60), reached.notified())
        .await
        .expect("the Space reaches synchronous unfreeze cleanup");
    let other_space = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        pg_test::control_pool_from(&pool).await.unwrap(),
        Role::Space,
        None,
        None,
    )
    .await;
    let internal_path = format!("/internal/spaces/{space_id}/unfreeze");
    let internal_host = other_space.authority();
    let misdirected = other_space
        .client
        .post(format!("{}{internal_path}", other_space.base))
        .header("host", internal_host)
        .header(
            "x-neha-gateway-signature",
            internal_signature("POST", &internal_path, internal_host),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(misdirected.status(), HttpStatus::MISDIRECTED_REQUEST);
    assert_eq!(
        misdirected.headers().get("x-neha-owner-addr").unwrap(),
        space.authority()
    );
    other_space.running.shutdown().await;
    unfreeze_timeout.expire();
    let response = tokio::time::timeout(Duration::from_secs(15), response)
        .await
        .expect("the Host times out and compensates")
        .unwrap();
    assert_eq!(response.status(), HttpStatus::SERVICE_UNAVAILABLE);
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(15), done.notified())
        .await
        .expect("the delayed unfreeze handler leaves after compensation");
    supervisor.wait_for_calls(2).await;
    let status: String = sqlx::query_scalar("SELECT status FROM host_spaces WHERE id = $1")
        .bind(space_id.to_string())
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(status, "disabled");
    assert!(
        space
            .running
            .space_server_for_test(space_id)
            .await
            .is_none()
    );
    assert_eq!(
        supervisor.state.keep_data.lock().unwrap().last(),
        Some(&true)
    );
    let cleanups: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM space_worker_cleanups WHERE space_id = $1")
            .bind(space_id.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(cleanups, 0);

    host.running.shutdown().await;
    space.running.shutdown().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[derive(Clone, Default)]
struct S3State {
    objects: Arc<tokio::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    deleted: Arc<tokio::sync::Mutex<Vec<String>>>,
}

struct S3Server {
    state: S3State,
    url: String,
    _task: tokio::task::JoinHandle<()>,
}

impl S3Server {
    async fn start() -> Self {
        let state = S3State::default();
        let app = Router::new().fallback(s3_mock).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            state,
            url,
            _task: task,
        }
    }

    fn storage(&self) -> Storage {
        Storage::S3(neha_space::config::S3Storage {
            bucket: "lifecycle".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "spaces".to_owned(),
            endpoint: self.url.clone(),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        })
    }
}

impl Drop for S3Server {
    fn drop(&mut self) {
        self._task.abort();
    }
}

async fn s3_mock(
    State(state): State<S3State>,
    request: axum::extract::Request,
) -> axum::response::Response {
    use axum::body::to_bytes;
    use axum::http::Method;
    let method = request.method().clone();
    let uri = request.uri().clone();
    let path = uri.path().trim_start_matches('/');
    let path = path.strip_prefix("lifecycle/").unwrap_or(path).to_owned();
    if method == Method::GET
        && uri
            .query()
            .is_some_and(|query| query.contains("list-type=2"))
    {
        let objects = state.objects.lock().await;
        let keys = objects
            .keys()
            .map(|key| {
                format!(
                    "<Contents><Key>{key}</Key><LastModified>2026-01-01T00:00:00.000Z</LastModified>\
                     <ETag>\"0\"</ETag><Size>5</Size></Contents>"
                )
            })
            .collect::<Vec<_>>()
            .join("");
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
             <Name>lifecycle</Name><KeyCount>{}</KeyCount><IsTruncated>false</IsTruncated>{keys}</ListBucketResult>",
            objects.len()
        );
        return axum::response::Response::builder()
            .header("content-type", "application/xml")
            .body(body.into())
            .unwrap();
    }
    let body = to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    match method {
        Method::PUT => {
            state.objects.lock().await.insert(path, body.to_vec());
            axum::response::Response::builder()
                .header("etag", "\"0\"")
                .body(String::new().into())
                .unwrap()
        }
        Method::GET => {
            let objects = state.objects.lock().await;
            match objects.get(&path) {
                Some(value) => axum::response::Response::new(value.clone().into()),
                None => axum::response::Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(String::new().into())
                    .unwrap(),
            }
        }
        Method::HEAD => axum::response::Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(String::new().into())
            .unwrap(),
        Method::DELETE => {
            state.objects.lock().await.remove(&path);
            state.deleted.lock().await.push(path);
            axum::response::Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(String::new().into())
                .unwrap()
        }
        _ => axum::response::Response::new(String::new().into()),
    }
}

/// Email change on the PostgreSQL backend keeps proofs and competing owners
/// consistent, and reports the Sessions it revoked.
#[tokio::test(flavor = "multi_thread")]
async fn postgres_email_change_keeps_proofs_and_competing_owners_consistent() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL email-change test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();
    let mail = MailServer::start().await;
    let node = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::All,
        None,
        Some(mail.mailer()),
    )
    .await;
    let operator_token =
        std::fs::read_to_string(node._directory.path().join("host/operator-token"))
            .unwrap()
            .trim()
            .to_owned();
    let password = "correct horse battery";
    let setup = node
        .root_post(
            "/api/host/setup",
            None,
            json!({
                "token": operator_token,
                "email": "owner@example.com",
                "display_name": "Owner",
                "password": password,
            }),
        )
        .await;
    assert_eq!(setup.status(), HttpStatus::OK);
    let owner_cookie = cookie(&setup, "__Host-neha_host");
    let owner: Value = setup.json().await.unwrap();
    let owner_id = owner["id"].as_str().unwrap().to_owned();

    // Verify the owner's address so every later change runs the code path.
    let requested = node
        .root_post(
            "/api/host/email/verify/request",
            Some(&owner_cookie),
            json!({}),
        )
        .await;
    assert_eq!(requested.status(), HttpStatus::OK);
    let verified = node
        .root_post(
            "/api/host/email/verify",
            Some(&owner_cookie),
            json!({"code": mail.wait_for_code_matching("owner@example.com", "email verification").await}),
        )
        .await;
    assert_eq!(verified.status(), HttpStatus::OK);
    assert_eq!(
        verified.json::<Value>().await.unwrap()["email_verified"],
        json!(true)
    );

    // Proofs requested for the current address must not survive the change.
    let otp_requested = node
        .root_post(
            "/api/host/login/code/request",
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    assert_eq!(otp_requested.status(), HttpStatus::OK);
    let old_otp = mail
        .wait_for_code_matching("owner@example.com", "sign-in code")
        .await;
    let reset_requested = node
        .root_post(
            "/api/host/password/request",
            None,
            json!({"email": "owner@example.com"}),
        )
        .await;
    assert_eq!(reset_requested.status(), HttpStatus::OK);
    let old_reset = mail
        .wait_for_code_matching("owner@example.com", "password reset")
        .await;

    // A second Session, with a Space credential, must die with the change.
    let second_login = node
        .root_post(
            "/api/host/login",
            None,
            json!({"email": "owner@example.com", "password": password}),
        )
        .await;
    assert_eq!(second_login.status(), HttpStatus::OK);
    let second_cookie = cookie(&second_login, "__Host-neha_host");
    let created = node
        .root_post(
            "/api/host/spaces",
            Some(&owner_cookie),
            json!({"name": "Changed Space"}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let address = created["space"]["address"].as_str().unwrap().to_owned();
    let space_host = format!("{address}.{DOMAIN}");
    let space_id = created["space"]["id"].as_str().unwrap().to_owned();
    let entered = node
        .root_post(
            &format!("/api/host/spaces/{space_id}/enter"),
            Some(&second_cookie),
            json!({}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let space_cookie = exchange_handoff(&node, &address, entered["url"].as_str().unwrap()).await;
    let mut socket = space_socket(&node, &space_host, &space_cookie).await;

    // Another Account proves the invitation code at sign-up.
    let invitation = node
        .root_post(
            "/api/host/invitations",
            Some(&owner_cookie),
            json!({"quota": 1}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let invitation_token = token(invitation["url"].as_str().unwrap());
    let verified = node
        .root_post(
            "/api/host/invitations/verify",
            None,
            json!({"token": invitation_token, "email": "member@example.com"}),
        )
        .await;
    assert_eq!(verified.status(), HttpStatus::OK);
    let member = node
        .root_post(
            "/api/host/invitations/redeem",
            None,
            json!({
                "token": invitation_token,
                "email": "member@example.com",
                "display_name": "Member",
                "password": password,
                "code": mail.wait_for_code_matching("member@example.com", "invitation code").await,
            }),
        )
        .await;
    assert_eq!(member.status(), HttpStatus::OK);
    let member_cookie = cookie(&member, "__Host-neha_host");

    // A wrong code commits its attempt count and leaves the code spendable:
    // the address is unchanged and the right code still works afterwards.
    let requested = node
        .root_post(
            "/api/host/email/change/request",
            Some(&owner_cookie),
            json!({"email": "owner-new@example.com", "password": password}),
        )
        .await;
    assert_eq!(requested.status(), HttpStatus::OK);
    assert_eq!(
        requested.json::<Value>().await.unwrap(),
        json!({"sent": true, "account": null})
    );
    let code = mail
        .wait_for_code_matching("owner-new@example.com", "email change")
        .await;
    let wrong = format!("{:06}", (code.parse::<u32>().unwrap() + 1) % 1_000_000);
    let refused = node
        .root_post(
            "/api/host/email/change/confirm",
            Some(&owner_cookie),
            json!({"email": "owner-new@example.com", "code": wrong}),
        )
        .await;
    assert_eq!(refused.status(), HttpStatus::BAD_REQUEST);
    let refused: Value = refused.json().await.unwrap();
    assert_eq!(refused["code"], json!("invalid_email_code"));
    let me: Value = node
        .root_get_authed("/api/host/me", &owner_cookie)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(me["email"], json!("owner@example.com"));
    let attempts: i64 = sqlx::query_scalar(
        "SELECT attempts FROM email_codes \
         WHERE purpose = $1 AND email = $2 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(format!("email-change:{owner_id}"))
    .bind("owner-new@example.com")
    .fetch_one(&*pool)
    .await
    .unwrap();
    assert_eq!(attempts, 1, "a wrong code commits its attempt count");

    let changed = node
        .root_post(
            "/api/host/email/change/confirm",
            Some(&owner_cookie),
            json!({"email": "owner-new@example.com", "code": code}),
        )
        .await;
    assert_eq!(changed.status(), HttpStatus::OK);
    let changed: Value = changed.json().await.unwrap();
    assert_eq!(changed["email"], json!("owner-new@example.com"));
    assert_eq!(changed["email_verified"], json!(true));

    // The other Session and its Space credential were revoked.
    let revoked = node.root_get_authed("/api/host/me", &second_cookie).await;
    assert_eq!(revoked.status(), HttpStatus::UNAUTHORIZED);
    assert_socket_ended(&mut socket).await;
    assert_eq!(
        node.root_get_authed("/api/host/me", &owner_cookie)
            .await
            .status(),
        HttpStatus::OK,
        "the calling Session survives the change"
    );

    // The old address no longer authorizes a sign-in or a reset.
    let stale_otp = node
        .root_post(
            "/api/host/login/code/verify",
            None,
            json!({"email": "owner@example.com", "code": old_otp}),
        )
        .await;
    assert_eq!(stale_otp.status(), HttpStatus::BAD_REQUEST);
    assert!(
        stale_otp
            .headers()
            .get(reqwest::header::SET_COOKIE)
            .is_none(),
        "a stale Email code issues no Session"
    );
    let stale_reset = node
        .root_post(
            "/api/host/password/reset",
            None,
            json!({
                "email": "owner@example.com",
                "code": old_reset,
                "password": "another correct horse",
            }),
        )
        .await;
    assert_eq!(stale_reset.status(), HttpStatus::BAD_REQUEST);
    assert_eq!(
        node.root_post(
            "/api/host/login",
            None,
            json!({"email": "owner-new@example.com", "password": password}),
        )
        .await
        .status(),
        HttpStatus::OK,
        "a stale reset proof never changes the password"
    );

    // The previous address no longer signs in with its password either.
    assert_eq!(
        node.root_post(
            "/api/host/login",
            None,
            json!({"email": "owner@example.com", "password": password}),
        )
        .await
        .status(),
        HttpStatus::UNAUTHORIZED,
        "the released address holds no Account"
    );

    // Reassignment: a fresh proof names the Account that asked for it, so it
    // cannot authorize the address's next owner.
    let member_id: String = sqlx::query_scalar("SELECT id FROM host_accounts WHERE email = $1")
        .bind("member@example.com")
        .fetch_one(&*pool)
        .await
        .unwrap();
    for path in ["/api/host/login/code/request", "/api/host/password/request"] {
        let asked = node
            .root_post(path, None, json!({"email": "member@example.com"}))
            .await;
        assert_eq!(asked.status(), HttpStatus::OK, "{path}");
    }
    mail.wait_for_code_matching("member@example.com", "sign-in code")
        .await;
    mail.wait_for_code_matching("member@example.com", "password reset")
        .await;
    let purposes: Vec<String> =
        sqlx::query_scalar("SELECT purpose FROM email_codes WHERE email = $1 ORDER BY purpose")
            .bind("member@example.com")
            .fetch_all(&*pool)
            .await
            .unwrap();
    assert!(
        purposes.contains(&format!("email_otp:{member_id}")),
        "the sign-in proof is bound to the Account: {purposes:?}"
    );
    assert!(
        purposes.contains(&format!("reset:{member_id}")),
        "the reset proof is bound to the Account: {purposes:?}"
    );
    assert!(
        !purposes
            .iter()
            .any(|purpose| purpose == "reset" || purpose == "email_otp"),
        "no proof is keyed by the address alone: {purposes:?}"
    );

    let live: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM email_codes WHERE email = $1 AND used_at IS NULL")
            .bind("owner@example.com")
            .fetch_one(&*pool)
            .await
            .unwrap();
    assert_eq!(
        live, 0,
        "the change drops every live proof for the released address"
    );

    // A verified row cannot move without proof: a Deployment without delivery
    // reports the unconfigured address change instead of changing it.
    let plain = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::All,
        None,
        None,
    )
    .await;
    let unproved = plain
        .root_post(
            "/api/host/email/change/request",
            Some(&owner_cookie),
            json!({"email": "owner-plain@example.com", "password": password}),
        )
        .await;
    assert_eq!(unproved.status(), HttpStatus::SERVICE_UNAVAILABLE);
    let unproved: Value = unproved.json().await.unwrap();
    assert_eq!(unproved["code"], json!("unavailable"));

    // Two Accounts prove the same address: the later commit is refused by the
    // store's unique constraint and changes nothing.
    let owner_request = node
        .root_post(
            "/api/host/email/change/request",
            Some(&owner_cookie),
            json!({"email": "shared@example.com", "password": password}),
        )
        .await;
    assert_eq!(owner_request.status(), HttpStatus::OK);
    let owner_code = mail
        .wait_for_code_matching("shared@example.com", "email change")
        .await;
    let member_request = node
        .root_post(
            "/api/host/email/change/request",
            Some(&member_cookie),
            json!({"email": "shared@example.com", "password": password}),
        )
        .await;
    assert_eq!(member_request.status(), HttpStatus::OK);
    let member_code = mail
        .wait_for_code_matching("shared@example.com", "email change")
        .await;

    let (owner_changed, member_changed) = tokio::join!(
        node.root_post(
            "/api/host/email/change/confirm",
            Some(&owner_cookie),
            json!({"email": "shared@example.com", "code": owner_code}),
        ),
        node.root_post(
            "/api/host/email/change/confirm",
            Some(&member_cookie),
            json!({"email": "shared@example.com", "code": member_code}),
        ),
    );
    let (owner_status, owner_text, member_status, member_text) = (
        owner_changed.status(),
        owner_changed.text().await.unwrap(),
        member_changed.status(),
        member_changed.text().await.unwrap(),
    );
    let statuses = [owner_status, member_status];
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == HttpStatus::OK)
            .count(),
        1,
        "exactly one holder wins the race: owner {owner_status} {owner_text} / member {member_status} {member_text}"
    );
    // The loser either finds the address claimed or finds its own proof
    // dropped by the winner's change; both are truthful refusals, and exactly
    // one is neither.
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == HttpStatus::BAD_REQUEST || **status == HttpStatus::CONFLICT)
            .count(),
        1,
        "the other holder is refused: owner {owner_status} {owner_text} / member {member_status} {member_text}"
    );
    let owner_won = owner_status == HttpStatus::OK;
    let winner_cookie = if owner_won {
        &owner_cookie
    } else {
        &member_cookie
    };
    let loser_cookie = if owner_won {
        &member_cookie
    } else {
        &owner_cookie
    };
    let refused: Value =
        serde_json::from_str(if owner_won { &member_text } else { &owner_text }).unwrap();
    let refused_code = refused["code"].as_str().unwrap_or_default();
    assert!(
        matches!(refused_code, "email_taken" | "invalid_email_code"),
        "the loser reports a truthful refusal: {refused:?}"
    );
    assert_eq!(
        node.root_get_authed("/api/host/me", winner_cookie)
            .await
            .json::<Value>()
            .await
            .unwrap()["email"],
        json!("shared@example.com"),
        "the winner holds the address"
    );
    let loser_email = if owner_won {
        "member@example.com"
    } else {
        "owner-new@example.com"
    };
    let loser: Value = node
        .root_get_authed("/api/host/me", loser_cookie)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(loser["email"], json!(loser_email));
    assert_eq!(loser["email_verified"], json!(true));
    plain.running.shutdown().await;
    node.running.shutdown().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}
