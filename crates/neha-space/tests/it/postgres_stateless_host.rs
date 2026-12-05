//! Two stateless Hosting replicas share authentication and control state.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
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
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let running = Hosting::start_postgres_for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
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
        };
        let app = Router::new()
            .route(
                "/v1/spaces/{space}/workers",
                delete(
                    |State(state): State<SupervisorState>,
                     Path(_space): Path<String>,
                     headers: HeaderMap| async move {
                        let epoch = headers
                            .get("x-neha-epoch")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        state.epochs.lock().unwrap().push(epoch);
                        StatusCode::NO_CONTENT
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
                        StatusCode::NO_CONTENT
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
    neha_space::hosting::set_multi_space_for_test(true);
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
    let root_cookie = setup_cookie.unwrap();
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
            json!({}),
        )
        .await
        .json::<Value>()
        .await
        .unwrap();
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
        server_test::state(&server).lock().unwrap().runs[&run].status,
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
            json!({"email": "owner@example.com", "password": "correct horse battery"}),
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
