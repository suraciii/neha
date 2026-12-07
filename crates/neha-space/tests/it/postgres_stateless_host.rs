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
use neha_space::config::Storage;
use neha_space::hosting::{Config, Hosting, Mailer, Role, RunningHosting};
use neha_space::server::test_support as server_test;
use neha_space::test_support::postgres as pg_test;
use neha_space::workers::WorkerConfig;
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
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let running = Hosting::start_postgres_for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage,
                domain: DOMAIN.to_owned(),
                origin: ORIGIN.to_owned(),
                ui: None,
                multi_space: true,
                worker_config,
                mailer,
            },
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
        Mailer {
            url: format!("{}/send", self.base),
            token: None,
            from: "neha@example.com".to_owned(),
        }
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
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "postgres_stateless_host::two_hosting_replicas_share_auth_and_cross_pod_control_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("NEHA_T42_CHILD", "1")
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(120), child.output())
        .await
        .expect("the replica acceptance child finishes")
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "replica acceptance child failed:\n{stdout}\n{stderr}"
    );
    assert!(
        format!("{stdout}{stderr}").contains("1 passed"),
        "the exact child test must run once:\n{stdout}\n{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by the isolated replica acceptance parent"]
async fn two_hosting_replicas_share_auth_and_cross_pod_control_child() {
    if std::env::var_os("NEHA_T42_CHILD").is_none() {
        return;
    }
    let Ok(database_url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        eprintln!("skipping PostgreSQL stateless Host test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, _schema) = pg_test::test_pool(&database_url).await.unwrap();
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
        .root_post(
            &format!("/api/host/spaces/{space_id}/invitations"),
            Some(&root_cookie),
            json!({"label": "For Member"}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(space_invitation["invitation"]["label"], json!("For Member"));
    let accepted = second
        .root_post(
            "/api/host/space-invitations/accept",
            Some(&member_cookie),
            json!({"token": token(space_invitation["url"].as_str().unwrap())}),
        )
        .await;
    assert_eq!(accepted.status(), HttpStatus::OK);
    let handoff = accepted.json::<Value>().await.unwrap();
    let member_space_cookie =
        exchange_handoff(&first, &address, handoff["url"].as_str().unwrap()).await;

    let server = first
        .running
        .space_server_for_test(space_id.parse().unwrap())
        .unwrap();
    let local = server_test::identity(&server)
        .account_by_name("Member")
        .await
        .unwrap()
        .unwrap();
    let computer = Id::new();
    neha_space::commands::test_support::append(
        server_test::store(&server),
        server_test::state(&server),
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
    )
    .await
    .unwrap();
    let bot = server_test::execute_command(
        &server,
        &local,
        CommandCall::BotCreate(neha::surface::BotCreate {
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
    neha_space::commands::test_support::append(
        server_test::store(&server),
        server_test::state(&server),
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
        server_test::state(&server).read().unwrap().runs[&run].status,
        neha_space::state::RunStatus::Cancelled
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
            .is_none()
    );

    first.running.shutdown().await;
    second.running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn host_and_space_roles_keep_their_request_planes() {
    let Ok(database_url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let (pool, _schema) = pg_test::test_pool(&database_url).await.unwrap();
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
    let Some(database_url) = std::env::var_os("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let database_url = database_url.to_string_lossy();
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
    assert!(host.running.space_server_for_test(space_id).is_none());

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
        .root_post(
            &format!("/api/host/spaces/{space_id}/invitations"),
            Some(&root_cookie),
            json!({}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
    let accepted = host
        .root_post(
            "/api/host/space-invitations/accept",
            Some(&member_cookie),
            json!({"token": token(space_invitation["url"].as_str().unwrap())}),
        )
        .await;
    assert_eq!(accepted.status(), HttpStatus::OK, "{accepted:?}");
    let handoff = accepted.json::<Value>().await.unwrap();

    let registration_invitation = host
        .root_post(
            &format!("/api/host/spaces/{space_id}/invitations"),
            Some(&root_cookie),
            json!({}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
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
    assert!(host.running.space_server_for_test(space_id).is_none());
    let new_member_space_cookie =
        exchange_handoff(&space, &address, registered["url"].as_str().unwrap()).await;
    assert!(space.running.space_server_for_test(space_id).is_some());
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
    assert!(host.running.space_server_for_test(space_id).is_none());

    let _member_space_cookie =
        exchange_handoff(&space, &address, handoff["url"].as_str().unwrap()).await;
    assert!(space.running.space_server_for_test(space_id).is_some());
    let hot_impact = host
        .client
        .get(format!("{}{impact_path}", host.base))
        .header("host", DOMAIN)
        .header("cookie", &member_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(hot_impact.status(), HttpStatus::OK, "{hot_impact:?}");
    assert!(host.running.space_server_for_test(space_id).is_none());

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
    assert!(space.running.space_server_for_test(cold_id).is_none());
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
    assert!(space.running.space_server_for_test(space_id).is_none());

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
    assert_eq!(unfrozen.status(), HttpStatus::OK, "{unfrozen:?}");
    assert!(host.running.space_server_for_test(space_id).is_none());
    assert!(space.running.space_server_for_test(space_id).is_some());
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
        "INSERT INTO sessions (space_id, id, token_hash, account_id, kind, name, created_at, last_seen) \
         VALUES ($1, 'old-session', $2, 'old-account', 'browser', 'old', 0, 0)",
    )
    .bind(space_id.as_uuid())
    .bind([1_u8; 32].as_slice())
    .execute(&admin)
    .await
    .unwrap();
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
        "INSERT INTO device_logins (space_id, device_id, code_hash, poll_hash, token_hash, \
         client, created_at, expires_at, tries) \
         VALUES ($1, 'old-login', $2, $3, $4, 'client', 0, 1, 0)",
    )
    .bind(space_id.as_uuid())
    .bind([9_u8; 32].as_slice())
    .bind([10_u8; 32].as_slice())
    .bind([11_u8; 32].as_slice())
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO invitations (space_id, id, secret_hash, created_by, created_at, expires_at) \
         VALUES ($1, 'old-invitation', $2, 'old-account', 0, 1)",
    )
    .bind(space_id.as_uuid())
    .bind([12_u8; 32].as_slice())
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO invitation_notices (space_id, command_id, event_command, author, created_at) \
         VALUES ($1, 'old-notice', 'old-event', 'old-account', 0)",
    )
    .bind(space_id.as_uuid())
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tokens (space_id, token_hash, account_id, created_at) \
         VALUES ($1, $2, 'old-account', 0)",
    )
    .bind(space_id.as_uuid())
    .bind([13_u8; 32].as_slice())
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
    for table in [
        "sessions",
        "computer_tokens",
        "computer_codes",
        "computer_tickets",
        "device_logins",
        "invitations",
        "invitation_notices",
        "tokens",
    ] {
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
    for table in [
        "sessions",
        "computer_tokens",
        "computer_codes",
        "computer_tickets",
        "device_logins",
        "invitations",
        "invitation_notices",
        "tokens",
    ] {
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
    assert!(host.running.space_server_for_test(space_id).is_none());
    assert!(space.running.space_server_for_test(space_id).is_none());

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
}

#[tokio::test(flavor = "multi_thread")]
async fn cluster_startup_refuses_missing_required_configuration() {
    let Some(database_url) = std::env::var_os("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let database_url = database_url.to_string_lossy();
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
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
    let Some(database_url) = std::env::var_os("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let database_url = database_url.to_string_lossy();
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
    supervisor.state.fail_next.store(false, Ordering::SeqCst);
    let restarted_host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        pg_test::control_pool_from(&pool).await.unwrap(),
        Role::Host,
        None,
        None,
    )
    .await;
    space.running.maintenance_round_for_test().await.unwrap();
    supervisor.wait_for_calls(5).await;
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
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timed_out_unfreeze_compensates_with_a_durable_freeze() {
    let Some(database_url) = std::env::var_os("NEHA_TEST_DATABASE_URL") else {
        return;
    };
    let database_url = database_url.to_string_lossy();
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

    let (reached, release) = neha_space::hosting::pause_unfreeze_cleanup_for_test(space_id);
    let done = neha_space::hosting::unfreeze_done_for_test(space_id);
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
    tokio::time::timeout(Duration::from_secs(5), reached.notified())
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
    let response = tokio::time::timeout(Duration::from_secs(5), response)
        .await
        .expect("the Host times out and compensates")
        .unwrap();
    assert_eq!(response.status(), HttpStatus::SERVICE_UNAVAILABLE);
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), done.notified())
        .await
        .expect("the delayed unfreeze handler leaves after compensation");
    supervisor.wait_for_calls(2).await;
    let status: String = sqlx::query_scalar("SELECT status FROM host_spaces WHERE id = $1")
        .bind(space_id.to_string())
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(status, "disabled");
    assert!(space.running.space_server_for_test(space_id).is_none());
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
