//! Real PostgreSQL Cluster channel delivery across two Space Pods.
//!
//! These tests drive the production channel manager against a real
//! `cluster_nodes` / `space_leases` / `channel_connections` schema. The Pod id
//! is a UUID while `pod_addr` is `IP:port`, so a poller only ever claims a row
//! by matching the UUID text the election returns. The mock iLink below stands
//! in for WeChat's protocol endpoint; the manager, the signed internal
//! `channel-inbound` route, the Space handler, and the poller leases are the
//! real ones.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode as AxumStatus;
use axum::response::IntoResponse;
use axum::{Json, response::Response};
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{BotComputer, BotCreate, CommandCall};
use neha_crypto::kek::{EnvKek, KekProvider};
use neha_deployment::test_support::hosting as hosting_test;
use neha_deployment::test_support::postgres as pg_test;
use neha_deployment::{Hosting, RunningHosting};
use neha_host::{Config, Role};
use neha_record_sql::postgres::drop_test_schema;
use neha_record_sql::store::AppendRequest;
use neha_space::config::Storage;
use neha_space::server::SpaceServer;
use neha_space::server::test_support as server_test;
use reqwest::StatusCode;
use serde_json::{Value, json};
use sqlx::postgres::PgPool;
use tempfile::TempDir;
use tokio::sync::Notify;
use uuid::Uuid;

const DOMAIN: &str = "neha.test";
const ORIGIN: &str = "https://neha.test";
const GATEWAY_SECRET: &str = "channel-pg-test-secret";
const PASSWORD: &str = "correct horse battery";
const WAIT: Duration = Duration::from_secs(30);

fn channel_config(enabled: bool, api_base: &str) -> hosting_test::ChannelRuntimeConfig {
    hosting_test::ChannelRuntimeConfig::for_test()
        .with_enabled(enabled)
        // The production cadence bounds staleness; a test that waits for a
        // takeover does not need to pay it.
        .with_reconcile_interval(Duration::from_millis(100))
        .with_weixin_api_base(api_base.to_owned())
}

fn test_kek() -> Arc<dyn KekProvider> {
    Arc::new(EnvKek::from_bytes([0x42; 32]))
}

/// Installs a tracing subscriber only when the developer asked for logs; CI
/// leaves `RUST_LOG` unset so the shared test binary stays quiet.
fn init_test_tracing() {
    if std::env::var_os("RUST_LOG").is_none() {
        return;
    }
    let filter = tracing_subscriber::EnvFilter::from_default_env();
    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

struct Pod {
    directory: TempDir,
    running: RunningHosting,
    base: String,
    client: reqwest::Client,
}

impl Pod {
    async fn start(
        directory: TempDir,
        pool: &PgPool,
        control: &PgPool,
        role: Role,
        kek: &Arc<dyn KekProvider>,
        channels: hosting_test::ChannelRuntimeConfig,
    ) -> Self {
        std::fs::create_dir_all(directory.path()).expect("the Pod directory");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a Pod listener");
        let base = format!("http://{}", listener.local_addr().expect("a Pod address"));
        let running = Hosting::start_postgres_for_test_with_kek_and_channels(
            Config {
                root: directory.path().to_path_buf(),
                storage: Storage::Local,
                domain: DOMAIN.to_owned(),
                origin: ORIGIN.to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            listener,
            role,
            pool.clone(),
            control.clone(),
            [1; 32],
            GATEWAY_SECRET,
            "127.0.0.1/32",
            Some(Arc::clone(kek)),
            channels,
        )
        .await
        .expect("the Cluster Pod starts");
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .tls_certs_only(std::iter::empty())
            .build()
            .expect("a client");
        Self {
            directory,
            running,
            base,
            client,
        }
    }

    async fn shutdown(self) {
        self.running.shutdown().await;
    }

    fn pod_id(&self) -> Option<String> {
        hosting_test::pod_id_for_test(&self.running)
    }
}

/// One Space created on the Host plane, owned by `owner`.
struct Space {
    id: Id,
    address: String,
}

async fn setup_host(pod: &Pod) -> String {
    let token = std::fs::read_to_string(pod.directory.path().join("host/operator-token"))
        .expect("the operator token file");
    let setup = pod
        .client
        .post(format!("{}/api/host/setup", pod.base))
        .header("host", DOMAIN)
        .header("origin", ORIGIN)
        .json(&json!({
            "token": token.trim(),
            "email": "owner@example.com",
            "display_name": "Owner",
            "password": PASSWORD,
        }))
        .send()
        .await
        .expect("the setup response");
    assert!(
        setup.status().is_success(),
        "host setup returned {}",
        setup.status()
    );
    cookie(&setup, "__Host-neha_host")
}

async fn create_space(pod: &Pod, host_cookie: &str) -> Space {
    let created = pod
        .client
        .post(format!("{}/api/host/spaces", pod.base))
        .header("host", DOMAIN)
        .header("origin", ORIGIN)
        .header("cookie", host_cookie)
        .json(&json!({"name": "Home", "address": "home"}))
        .send()
        .await
        .expect("the create-Space response");
    assert!(
        created.status().is_success(),
        "create Space returned {}",
        created.status()
    );
    let created: Value = created.json().await.expect("the created Space");
    Space {
        id: created["space"]["id"]
            .as_str()
            .expect("a Space id")
            .parse()
            .expect("a Space id"),
        address: created["space"]["address"]
            .as_str()
            .expect("a Space address")
            .to_owned(),
    }
}

fn cookie(response: &reqwest::Response, prefix: &str) -> String {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with(prefix))
        .map(|value| value.split(';').next().expect("a cookie pair").to_owned())
        .unwrap_or_else(|| panic!("no {prefix} cookie in {response:?}"))
}

/// Exchanges the Host handoff on the Space Pod that currently owns the Space.
async fn enter_space(host: &Pod, owner: &Pod, space: &Space, host_cookie: &str) -> String {
    let entered = host
        .client
        .post(format!("{}/api/host/spaces/{}/enter", host.base, space.id))
        .header("host", DOMAIN)
        .header("origin", ORIGIN)
        .header("cookie", host_cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("the enter response");
    assert!(
        entered.status().is_success(),
        "enter Space returned {}",
        entered.status()
    );
    let entered: Value = entered.json().await.expect("the handoff");
    let url = reqwest::Url::parse(entered["url"].as_str().expect("a handoff URL"))
        .expect("a handoff URL");
    let code = url
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .expect("a handoff code");
    let response = owner
        .client
        .get(format!("{}/__auth?code={code}", owner.base))
        .header("host", format!("{}.{DOMAIN}", space.address))
        .header("referer", ORIGIN)
        .send()
        .await
        .expect("the handoff exchange");
    assert!(
        response.status().is_redirection(),
        "handoff exchange returned {}",
        response.status()
    );
    cookie(&response, "__Host-neha_space_")
}

/// Creates the Bot the channel posts to and makes it the Owner's Primary Bot.
async fn create_primary_bot(server: &Arc<SpaceServer>) -> Id {
    let account = server_test::identity(server)
        .test_account_by_name("Owner")
        .await
        .expect("the Owner lookup")
        .expect("the Owner membership");
    // A Bot needs a Computer; channel delivery never runs it, so a process
    // local Computer keeps the fixture off the container backend.
    let computer = Id::new();
    server_test::append_for_test(
        server,
        AppendRequest::new(
            Id::new(),
            format!("test-fixture:{}", Id::new()),
            vec![EventDraft::new(
                EventKind::ComputerCreated,
                Author::User(account.id),
                json!({
                    "computer": computer,
                    "owner": account.id,
                    "kind": "local",
                    "workspace": "/tmp/channel-pg-worker",
                    "name": "Channel Worker",
                    "sharing": "exclusive",
                    "space": false,
                }),
            )],
        ),
    )
    .await
    .expect("the hosted Computer");
    let created = server_test::execute_command(
        server,
        &account,
        CommandCall::BotCreate(BotCreate {
            description: None,
            name: "WeChat Bot".to_owned(),
            computer: Some(BotComputer::Id(computer)),
            thinking: None,
            model: None,
            picture: None,
            instructions: None,
        }),
    )
    .await
    .expect("the Bot");
    let bot: Id = created["bot"]["id"]
        .as_str()
        .expect("a Bot id")
        .parse()
        .expect("a Bot id");
    bot
}

/// Confirms one QR login over the Space HTTP API and returns the connection id.
async fn bind_channel(pod: &Pod, space: &Space, cookie: &str) -> Id {
    let authority = format!("{}.{DOMAIN}", space.address);
    let origin = format!("https://{authority}");
    let started = pod
        .client
        .post(format!("{}/api/channels/weixin/auth/start", pod.base))
        .header("host", &authority)
        .header("origin", &origin)
        .header("cookie", cookie)
        .json(&json!({}))
        .send()
        .await
        .expect("the channel login start");
    let started_status = started.status();
    let started_body = started.text().await.expect("the started body");
    assert_eq!(
        started_status,
        StatusCode::OK,
        "channel login start returned {started_status}: {started_body}"
    );
    let started: Value = serde_json::from_str(&started_body).expect("the started login");
    let auth: Id = started["auth_id"]
        .as_str()
        .expect("an auth id")
        .parse()
        .expect("an auth id");
    let confirmed = pod
        .client
        .get(format!("{}/api/channels/weixin/auth/{auth}", pod.base))
        .header("host", &authority)
        .header("cookie", cookie)
        .send()
        .await
        .expect("the channel login poll");
    let confirmed_status = confirmed.status();
    let confirmed_body = confirmed.text().await.expect("the confirmed body");
    assert_eq!(
        confirmed_status,
        StatusCode::OK,
        "channel login poll returned {confirmed_status}: {confirmed_body}"
    );
    let confirmed: Value = serde_json::from_str(&confirmed_body).expect("the confirmed login");
    assert_eq!(confirmed["status"], "confirmed", "{confirmed}");
    let server = pod
        .running
        .space_server_for_test(space.id)
        .await
        .expect("the owner runtime is open");
    server
        .channels
        .connections()
        .first()
        .map(|connection| connection.id)
        .expect("one confirmed connection")
}

#[derive(Default)]
struct MockIlink {
    batches: std::sync::Mutex<std::collections::VecDeque<Vec<Value>>>,
    sent: std::sync::Mutex<Vec<Value>>,
    sent_notify: Notify,
    base: std::sync::Mutex<String>,
    updates: AtomicU64,
    sends: AtomicU64,
    completed: AtomicU64,
    completed_notify: Notify,
    /// When non-zero, an empty long poll waits this long before answering so
    /// a test can fence the poller while its request is in flight.
    longpoll_ms: AtomicU64,
}

impl MockIlink {
    fn push_help(&self, message_id: &str, seq: u64) {
        self.batches.lock().expect("batches").push_back(vec![json!({
            "seq": seq,
            "message_id": message_id,
            "from_user_id": "wx-user",
            "message_type": 1,
            "context_token": format!("context-{seq}"),
            "create_time_ms": 1_700_000_000_000u64 + seq,
            "item_list": [{"type": 1, "text_item": {"text": "/help"}}],
        })]);
    }

    fn sent_texts(&self) -> Vec<String> {
        self.sent
            .lock()
            .expect("sent")
            .iter()
            .filter_map(|body| {
                body.pointer("/msg/item_list/0/text_item/text")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect()
    }
}

async fn mock_ilink(
    State(state): State<Arc<MockIlink>>,
    request: axum::extract::Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let body = axum::body::to_bytes(request.into_body(), 1024 * 1024)
        .await
        .unwrap_or_default();
    match path.as_str() {
        "/ilink/bot/get_bot_qrcode" => Json(json!({
            "qrcode": "mock-qr",
            "qrcode_img_content": "https://liteapp.weixin.qq.com/q/mock",
        }))
        .into_response(),
        "/ilink/bot/get_qrcode_status" => {
            let base = state.base.lock().expect("base").clone();
            Json(json!({
                "status": "confirmed",
                "bot_token": "mock-bot-token",
                "ilink_bot_id": "mock-bot",
                "ilink_user_id": "wx-user",
                "baseurl": base,
            }))
            .into_response()
        }
        "/ilink/bot/getconfig" => {
            Json(json!({"ret": 0, "typing_ticket": "mock-typing-ticket"})).into_response()
        }
        "/ilink/bot/sendtyping" => Json(json!({"ret": 0})).into_response(),
        "/ilink/bot/sendmessage" => {
            let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            state.sent.lock().expect("sent").push(value);
            state.sends.fetch_add(1, Ordering::SeqCst);
            state.sent_notify.notify_waiters();
            Json(json!({"ret": 0})).into_response()
        }
        "/ilink/bot/getupdates" => {
            struct CompleteOnDrop(Arc<MockIlink>);
            impl Drop for CompleteOnDrop {
                fn drop(&mut self) {
                    self.0.completed.fetch_add(1, Ordering::SeqCst);
                    self.0.completed_notify.notify_waiters();
                }
            }
            // Count completion even when a fenced poller cancels the in-flight
            // HTTP request mid-sleep so hyper drops this handler future.
            state.updates.fetch_add(1, Ordering::SeqCst);
            let _complete = CompleteOnDrop(Arc::clone(&state));
            let batch = state
                .batches
                .lock()
                .expect("batches")
                .pop_front()
                .unwrap_or_default();
            if batch.is_empty() {
                let configured = state.longpoll_ms.load(Ordering::SeqCst);
                let delay = if configured == 0 { 100 } else { configured };
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            Json(json!({
                "ret": 0,
                "msgs": batch,
                "get_updates_buf": "mock-cursor",
                "longpolling_timeout_ms": 100,
            }))
            .into_response()
        }
        _ => AxumStatus::NOT_FOUND.into_response(),
    }
}

async fn start_mock_ilink() -> (Arc<MockIlink>, tokio::task::JoinHandle<()>, String) {
    let ilink = Arc::new(MockIlink::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock iLink listener");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    *ilink.base.lock().expect("base") = base.clone();
    let router = Router::new()
        .fallback(mock_ilink)
        .with_state(Arc::clone(&ilink));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (ilink, server, base)
}

async fn wait_for_sent(ilink: &Arc<MockIlink>, count: usize, within: Duration) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let sent = ilink.sent_texts();
        if sent.len() >= count {
            return sent;
        }
        if tokio::time::Instant::now() >= deadline {
            return sent;
        }
        let _ =
            tokio::time::timeout(Duration::from_millis(200), ilink.sent_notify.notified()).await;
    }
}

async fn wait_for<T, F, Fut>(mut read: F, within: Duration) -> Option<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if let Some(value) = read().await {
            return Some(value);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// One channel-connections row read directly from PostgreSQL.
#[derive(Debug)]
struct ConnectionRow {
    poller_pod_id: Option<String>,
    poller_lease_until: Option<i64>,
    last_inbound_at: Option<i64>,
}

async fn connection_row(
    admin: &PgPool,
    connection: Id,
) -> Result<Option<ConnectionRow>, sqlx::Error> {
    sqlx::query_as::<_, (Option<String>, Option<i64>, Option<i64>)>(
        "SELECT poller_pod_id, poller_lease_until, last_inbound_at \
         FROM channel_connections WHERE id = $1",
    )
    .bind(connection.to_string())
    .fetch_optional(admin)
    .await
    .map(|row| {
        row.map(
            |(poller_pod_id, poller_lease_until, last_inbound_at)| ConnectionRow {
                poller_pod_id,
                poller_lease_until,
                last_inbound_at,
            },
        )
    })
}

async fn receipt_action(admin: &PgPool, message_id: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT action FROM channel_inbound_messages WHERE message_id = $1")
        .bind(message_id)
        .fetch_optional(admin)
        .await
}

async fn node_identities(admin: &PgPool) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as("SELECT pod_id::text, pod_addr FROM cluster_nodes ORDER BY pod_addr")
        .fetch_all(admin)
        .await
}

async fn lease_owner(admin: &PgPool, space: Id) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
        .bind(space.as_uuid())
        .fetch_one(admin)
        .await
}

/// A PG Cluster Space Pod registers the Pod UUID in `cluster_nodes.pod_id` and
/// its `IP:port` in `pod_addr`. The manager must claim the connection under the
/// UUID text, long-poll the mock iLink, deliver the message, and record the
/// receipt — never elect on `pod_addr`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres_pod_claims_by_uuid_and_completes_the_getupdates_loop() {
    init_test_tracing();
    let Some(database_url) = pg_test::test_database_url() else {
        eprintln!("skipping PostgreSQL channel loop test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (ilink, mock_server, api_base) = start_mock_ilink().await;
    let kek = test_kek();
    let (pool, schema) = pg_test::test_pool_isolated(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();

    let host = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Host,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    let owner = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Space,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    let host_cookie = setup_host(&host).await;
    let space = create_space(&host, &host_cookie).await;
    let server = owner
        .running
        .open_runtime_for_test(&space.address)
        .await
        .expect("the owner Pod opens the Space");
    create_primary_bot(&server).await;
    let cookie = enter_space(&host, &owner, &space, &host_cookie).await;
    let connection = bind_channel(&owner, &space, &cookie).await;
    let owner_pod_id = owner.pod_id().expect("the owner Pod UUID");

    // The manager's first pass ran before the connection existed, so the claim
    // lands on the next five-second pass.
    let claimed = wait_for(
        || async {
            connection_row(&admin, connection)
                .await
                .ok()
                .flatten()
                .filter(|row| row.poller_pod_id.is_some())
        },
        WAIT,
    )
    .await
    .expect("the manager claims the connection");
    assert_eq!(
        claimed.poller_pod_id.as_deref(),
        Some(owner_pod_id.as_str()),
        "the only live Space Pod claims by its UUID text"
    );
    assert!(
        claimed.poller_lease_until.is_some_and(|until| until > 0),
        "the claim records a database-clock lease: {claimed:?}"
    );

    // A second live Space Pod joins. Its manager must not steal a fresh lease.
    let second = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Space,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    let second_pod_id = second.pod_id().expect("the second Pod UUID");
    // Give the second manager several reconciliation passes before asserting
    // it leaves the fresh lease alone.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let nodes = node_identities(&admin).await.unwrap();
    assert_eq!(nodes.len(), 2, "two Space Pods are registered: {nodes:?}");
    for (pod_id, pod_addr) in &nodes {
        assert!(
            Uuid::parse_str(pod_id).is_ok(),
            "pod_id is a UUID, not an address: {pod_id}"
        );
        assert_ne!(
            pod_id, pod_addr,
            "PG Cluster stores pod_id and pod_addr as different identities"
        );
        assert!(
            pod_addr.starts_with("127.0.0.1:"),
            "pod_addr is the listening address: {pod_addr}"
        );
    }

    ilink.push_help("message-help", 1);
    let sent = wait_for_sent(&ilink, 1, WAIT).await;
    if !sent.iter().any(|text| text.contains("你可以这样回复")) {
        let row = connection_row(&admin, connection).await.ok().flatten();
        let receipt = receipt_action(&admin, "message-help").await.ok().flatten();
        let open = owner
            .running
            .space_server_for_test(space.id)
            .await
            .is_some();
        panic!(
            "the Space answered the inbound /help from the projections: {sent:?}; \
             updates={} row={row:?} receipt={receipt:?} open={open}",
            ilink.updates.load(Ordering::SeqCst)
        );
    }
    assert!(
        ilink.updates.load(Ordering::SeqCst) >= 1,
        "the poller long-polled the mock iLink"
    );

    let receipt = wait_for(
        || async {
            receipt_action(&admin, "message-help")
                .await
                .ok()
                .flatten()
                .filter(|action| action == "routed")
        },
        Duration::from_secs(10),
    )
    .await
    .expect("the inbound receipt advanced to routed");
    assert_eq!(receipt, "routed", "the receipt advanced to routed");

    let row = connection_row(&admin, connection)
        .await
        .unwrap()
        .expect("the connection row");
    assert_eq!(
        row.poller_pod_id.as_deref(),
        Some(owner_pod_id.as_str()),
        "the second Pod does not steal a live poller lease"
    );
    assert!(
        row.last_inbound_at.is_some(),
        "the connection records the inbound time"
    );
    let connections = owner
        .running
        .space_server_for_test(space.id)
        .await
        .expect("the owner runtime stays open")
        .channels
        .connections();
    assert!(
        connections
            .iter()
            .any(|current| current.id == connection && current.last_inbound_at.is_some()),
        "the open runtime advanced its connection state"
    );
    assert_ne!(second_pod_id, owner_pod_id);

    mock_server.abort();
    second.shutdown().await;
    owner.shutdown().await;
    host.shutdown().await;
    control.close().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

/// A Pod that used to own the Space answers `421` and points at its real new
/// owner, the way a handoff that committed between the poller's Owner lookup
/// and its request does.
#[derive(Clone)]
struct StaleOwner {
    admin: PgPool,
    space: Uuid,
    owner_pod: Uuid,
    owner_addr: String,
    requests: Arc<AtomicU64>,
}

async fn stale_owner(
    State(state): State<StaleOwner>,
    _request: axum::extract::Request,
) -> Response {
    state.requests.fetch_add(1, Ordering::SeqCst);
    sqlx::query(
        "UPDATE space_leases SET owner_pod_id = $1, heartbeat_at = now() \
         WHERE space_id = $2",
    )
    .bind(state.owner_pod)
    .bind(state.space)
    .execute(&state.admin)
    .await
    .expect("the stale Owner records the handoff");
    axum::response::Response::builder()
        .status(AxumStatus::MISDIRECTED_REQUEST)
        .header(neha::cluster::OWNER_ADDR_HEADER, state.owner_addr.clone())
        .body(axum::body::Body::empty())
        .expect("the 421 response")
}

/// Poller Pod and Owner Pod are different processes. The poller claims the
/// connection, forwards the signed internal `channel-inbound` request to the
/// Owner, and when that Owner answers `421` with `X-Neha-Owner-Addr` it
/// refreshes the Owner from PostgreSQL and retries once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres_poller_forwards_to_the_owner_and_retries_once_after_a_421() {
    init_test_tracing();
    let Some(database_url) = pg_test::test_database_url() else {
        eprintln!("skipping PostgreSQL cross-Pod channel test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (ilink, mock_server, api_base) = start_mock_ilink().await;
    let kek = test_kek();
    let (pool, schema) = pg_test::test_pool_isolated(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();

    let host = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Host,
        &kek,
        channel_config(false, &api_base),
    )
    .await;
    let owner = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Space,
        &kek,
        channel_config(false, &api_base),
    )
    .await;
    let host_cookie = setup_host(&host).await;
    let space = create_space(&host, &host_cookie).await;
    let server = owner
        .running
        .open_runtime_for_test(&space.address)
        .await
        .expect("the Owner Pod opens the Space");
    create_primary_bot(&server).await;
    let cookie = enter_space(&host, &owner, &space, &host_cookie).await;
    let connection = bind_channel(&owner, &space, &cookie).await;

    // The Owner keeps serving the Space it already holds while it drains, but
    // it stops competing in the poller election. The second Pod is the only
    // elected candidate.
    hosting_test::drain_pod_for_test(&owner.running)
        .await
        .expect("the Owner Pod drains");
    assert!(
        owner
            .running
            .space_server_for_test(space.id)
            .await
            .is_some(),
        "a draining Pod keeps serving the Space it already holds"
    );
    let owner_pod = Uuid::parse_str(&owner.pod_id().expect("the Owner Pod UUID")).expect("a UUID");
    let owner_addr = owner.running.addr.to_string();

    let poller = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Space,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    let poller_pod_id = poller.pod_id().expect("the poller Pod UUID");
    let claimed = wait_for(
        || async {
            connection_row(&admin, connection)
                .await
                .ok()
                .flatten()
                .filter(|row| row.poller_pod_id.as_deref() == Some(poller_pod_id.as_str()))
        },
        WAIT,
    )
    .await
    .expect("the elected poller claims the connection");
    assert!(
        claimed.poller_lease_until.is_some_and(|until| until > 0),
        "the claim records a lease: {claimed:?}"
    );

    // The internal route rejects a request without the Gateway signature.
    let internal_path = format!("/internal/spaces/{}/channel-inbound", space.id);
    let unsigned = owner
        .client
        .post(format!("{}{internal_path}", owner.base))
        .header("host", format!("{}.{DOMAIN}", space.address))
        .send()
        .await
        .expect("the unsigned response");
    assert_eq!(
        unsigned.status(),
        StatusCode::FORBIDDEN,
        "an unsigned internal request never reaches the handler"
    );

    ilink.push_help("message-cross-pod", 1);
    let sent = wait_for_sent(&ilink, 1, WAIT).await;
    assert!(
        sent.iter().any(|text| text.contains("你可以这样回复")),
        "the Owner Pod answered the forwarded message: {sent:?}"
    );
    assert!(
        poller
            .running
            .space_server_for_test(space.id)
            .await
            .is_none(),
        "the poller forwards to the Owner instead of opening the Space"
    );
    let delivered = owner
        .running
        .space_server_for_test(space.id)
        .await
        .expect("the Owner runtime")
        .channels
        .connection(connection)
        .and_then(|connection| connection.last_inbound_at);
    assert!(
        delivered.is_some(),
        "the Owner recorded the forwarded inbound message"
    );
    let receipt = wait_for(
        || async {
            receipt_action(&admin, "message-cross-pod")
                .await
                .ok()
                .flatten()
                .filter(|action| action == "routed")
        },
        Duration::from_secs(10),
    )
    .await
    .expect("the poller finalized the forwarded delivery");
    assert_eq!(receipt, "routed");

    // A handoff commits between the poller's Owner lookup and its request: the
    // Pod it names answers 421 and the real new Owner is the draining Owner.
    let stale_pod = Uuid::new_v4();
    let stale_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the stale Owner listener");
    let stale_addr = stale_listener.local_addr().expect("a stale Owner address");
    let requests = Arc::new(AtomicU64::new(0));
    let stale = Router::new().fallback(stale_owner).with_state(StaleOwner {
        admin: admin.clone(),
        space: *space.id.as_uuid(),
        owner_pod,
        owner_addr: owner_addr.clone(),
        requests: Arc::clone(&requests),
    });
    let stale_task = tokio::spawn(async move {
        let _ = axum::serve(stale_listener, stale).await;
    });
    sqlx::query(
        "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining) \
         VALUES ($1, $2, now(), false)",
    )
    .bind(stale_pod)
    .bind(stale_addr.to_string())
    .execute(&admin)
    .await
    .expect("the stale Pod membership");
    sqlx::query(
        "UPDATE space_leases SET owner_pod_id = $1, heartbeat_at = now() \
         WHERE space_id = $2",
    )
    .bind(stale_pod)
    .bind(*space.id.as_uuid())
    .execute(&admin)
    .await
    .expect("the stale Space lease");

    ilink.push_help("message-after-move", 2);
    let sent = wait_for_sent(&ilink, 2, WAIT).await;
    assert!(
        sent.iter()
            .filter(|text| text.contains("你可以这样回复"))
            .count()
            >= 2,
        "the retried delivery reached the new Owner: {sent:?}; requests={}",
        requests.load(Ordering::SeqCst)
    );
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "the poller tried the stale Owner once before refreshing"
    );
    assert_eq!(
        lease_owner(&admin, space.id).await.unwrap(),
        Some(owner_pod),
        "the retry reached the real Owner named by the 421 header"
    );
    let receipt = wait_for(
        || async {
            receipt_action(&admin, "message-after-move")
                .await
                .ok()
                .flatten()
                .filter(|action| action == "routed")
        },
        Duration::from_secs(10),
    )
    .await
    .expect("the retried delivery is recorded as routed");
    assert_eq!(receipt, "routed");

    stale_task.abort();
    mock_server.abort();
    poller.shutdown().await;
    owner.shutdown().await;
    host.shutdown().await;
    control.close().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

/// Waits until the mock iLink has served one more long poll.
async fn wait_for_updates(ilink: &Arc<MockIlink>, above: u64, within: Duration) {
    let deadline = tokio::time::Instant::now() + within;
    while ilink.updates.load(Ordering::SeqCst) <= above {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no Pod long-polled within {within:?}; updates={}",
            ilink.updates.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A draining Pod stops its poll tasks and releases its poller lease so the
/// next live Pod claims the connection; a fenced Pod stops fetching too and
/// only a real lease expiry lets a third Pod take over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres_draining_or_fenced_pod_hands_the_channel_lease_to_another_pod() {
    init_test_tracing();
    let Some(database_url) = pg_test::test_database_url() else {
        eprintln!("skipping PostgreSQL channel takeover test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (ilink, mock_server, api_base) = start_mock_ilink().await;
    let kek = test_kek();
    let (pool, schema) = pg_test::test_pool_isolated(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();

    let host = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Host,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    // The first Pod is the only live Space Pod while the connection appears,
    // so it is the elected poller.
    let first = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Space,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    let host_cookie = setup_host(&host).await;
    let space = create_space(&host, &host_cookie).await;
    let server = first
        .running
        .open_runtime_for_test(&space.address)
        .await
        .expect("the first Pod opens the Space");
    create_primary_bot(&server).await;
    let cookie = enter_space(&host, &first, &space, &host_cookie).await;
    let connection = bind_channel(&first, &space, &cookie).await;
    let first_pod = first.pod_id().expect("the first Pod UUID");
    let first_uuid = Uuid::parse_str(&first_pod).expect("a UUID");
    let claimed = wait_for(
        || async {
            connection_row(&admin, connection)
                .await
                .ok()
                .flatten()
                .filter(|row| row.poller_pod_id.as_deref() == Some(first_pod.as_str()))
        },
        WAIT,
    )
    .await
    .expect("the first Pod claims the channel");
    assert!(claimed.poller_lease_until.is_some_and(|until| until > 0));
    wait_for_updates(&ilink, 0, WAIT).await;

    // A second live Space Pod joins. A fresh lease is never stolen.
    let second = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Space,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    let second_pod = second.pod_id().expect("the second Pod UUID");
    assert_eq!(
        node_identities(&admin).await.unwrap().len(),
        2,
        "both Space Pods are registered"
    );
    let unchanged = connection_row(&admin, connection)
        .await
        .unwrap()
        .expect("the connection row");
    assert_eq!(
        unchanged.poller_pod_id.as_deref(),
        Some(first_pod.as_str()),
        "the second Pod does not steal a fresh poller lease"
    );

    // Drain the first Pod: its manager stops polling and releases the lease.
    hosting_test::drain_pod_for_test(&first.running)
        .await
        .expect("the first Pod drains");
    let taken = wait_for(
        || async {
            connection_row(&admin, connection)
                .await
                .ok()
                .flatten()
                .filter(|row| row.poller_pod_id.as_deref() == Some(second_pod.as_str()))
        },
        WAIT,
    )
    .await
    .expect("the second Pod claims the released poller lease");
    assert!(
        taken.poller_lease_until.is_some_and(|until| until > 0),
        "the takeover records a new lease: {taken:?}"
    );
    let draining: bool = sqlx::query_scalar("SELECT draining FROM cluster_nodes WHERE pod_id = $1")
        .bind(first_uuid)
        .fetch_one(&admin)
        .await
        .expect("the draining marker");
    assert!(draining, "the first Pod is marked draining in PostgreSQL");
    let updates = ilink.updates.load(Ordering::SeqCst);
    wait_for_updates(&ilink, updates, WAIT).await;

    // Fence the second Pod: its old identity keeps the lease until expiry, and
    // the Pod self-heals under a new identity below.
    let held = connection_row(&admin, connection)
        .await
        .unwrap()
        .expect("the connection row");
    assert_eq!(
        held.poller_pod_id.as_deref(),
        Some(second_pod.as_str()),
        "a fenced Pod keeps its poller lease"
    );
    assert!(held.poller_lease_until.is_some_and(|until| until > 0));
    hosting_test::fence_pod_for_test(&second.running);

    // The fenced Pod now self-heals under a new identity. Wait for that
    // rejoin and stop it before the third Pod starts: the stale lease still
    // belongs to the old identity and must remain until the database clock
    // expires it.
    wait_for(
        || async {
            match second.pod_id() {
                Some(current) if current != second_pod => Some(current),
                _ => None,
            }
        },
        Duration::from_secs(10),
    )
    .await
    .expect("the fenced Pod rejoins under a new identity");
    second.shutdown().await;
    let retained = connection_row(&admin, connection)
        .await
        .unwrap()
        .expect("the connection row");
    assert_eq!(
        retained.poller_pod_id.as_deref(),
        Some(second_pod.as_str()),
        "stopping the rejoined Pod leaves the stale lease to expire"
    );
    assert_eq!(
        retained.poller_lease_until, held.poller_lease_until,
        "a rejoined Pod neither renews nor releases the stale poller lease"
    );

    // Only the real lease expiry, judged by the database clock, admits the
    // third live Pod.
    let third = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Space,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    let third_pod = third.pod_id().expect("the third Pod UUID");
    sqlx::query("UPDATE channel_connections SET poller_lease_until = 0 WHERE id = $1")
        .bind(connection.to_string())
        .execute(&admin)
        .await
        .expect("the expired poller lease");
    let taken = wait_for(
        || async {
            connection_row(&admin, connection)
                .await
                .ok()
                .flatten()
                .filter(|row| row.poller_pod_id.as_deref() == Some(third_pod.as_str()))
        },
        WAIT,
    )
    .await
    .expect("the third Pod claims the expired poller lease");
    assert!(
        taken.poller_lease_until.is_some_and(|until| until > 0),
        "the expired lease is renewed: {taken:?}"
    );
    let updates = ilink.updates.load(Ordering::SeqCst);
    wait_for_updates(&ilink, updates, WAIT).await;

    mock_server.abort();
    third.shutdown().await;
    first.shutdown().await;
    host.shutdown().await;
    control.close().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres_a_rejoined_space_pod_stops_polling_under_the_old_identity() {
    init_test_tracing();
    let Some(database_url) = pg_test::test_database_url() else {
        eprintln!("skipping PostgreSQL channel rejoin test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (ilink, mock_server, api_base) = start_mock_ilink().await;
    ilink.longpoll_ms.store(400, Ordering::SeqCst);
    let kek = test_kek();
    let (pool, schema) = pg_test::test_pool_isolated(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();

    let host = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Host,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    let owner = Pod::start(
        tempfile::tempdir().unwrap(),
        &pool,
        &control,
        Role::Space,
        &kek,
        channel_config(true, &api_base),
    )
    .await;
    let host_cookie = setup_host(&host).await;
    let space = create_space(&host, &host_cookie).await;
    let server = owner
        .running
        .open_runtime_for_test(&space.address)
        .await
        .expect("the owner Pod opens the Space");
    create_primary_bot(&server).await;
    drop(server);
    let cookie = enter_space(&host, &owner, &space, &host_cookie).await;
    let connection = bind_channel(&owner, &space, &cookie).await;
    let old_pod = owner.pod_id().expect("the owner Pod id");
    let row = wait_for(
        || async {
            connection_row(&admin, connection)
                .await
                .ok()
                .flatten()
                .filter(|row| row.poller_pod_id.as_deref() == Some(old_pod.as_str()))
        },
        WAIT,
    )
    .await
    .expect("the first identity claims the channel");
    assert!(row.poller_lease_until.is_some_and(|until| until > 0));
    wait_for_updates(&ilink, 0, WAIT).await;
    let in_flight = ilink.updates.load(Ordering::SeqCst);
    assert!(
        in_flight >= 1,
        "the old identity issued a long poll before fencing"
    );

    // Switch to the production reconcile cadence and let the already-sleeping
    // 100ms reconcile loop tick once into the 5-second sleep before fencing, so
    // the Pod rejoins before the manager's next reconcile sees a fenced state.
    hosting_test::set_channel_reconcile_interval_for_test(
        &owner.running,
        neha_space::channel::RECONCILE_INTERVAL,
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    hosting_test::fence_pod_for_test(&owner.running);
    wait_for(
        || async {
            match owner.pod_id() {
                Some(current) if current != old_pod => Some(current),
                _ => None,
            }
        },
        Duration::from_secs(10),
    )
    .await
    .expect("the fenced Pod rejoins under a new identity");
    // The in-flight long poll returns after the rejoin; the dead identity must
    // not issue another request even though the current Pod is healthy.
    tokio::time::timeout(Duration::from_secs(10), async {
        while ilink.completed.load(Ordering::SeqCst) < in_flight {
            let notified = ilink.completed_notify.notified();
            if ilink.completed.load(Ordering::SeqCst) >= in_flight {
                break;
            }
            notified.await;
        }
    })
    .await
    .expect("the pre-fence long poll returns");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        ilink.updates.load(Ordering::SeqCst),
        in_flight,
        "the old Pod identity stops polling after its replacement is published"
    );

    mock_server.abort();
    owner.shutdown().await;
    host.shutdown().await;
    control.close().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

/// Regression test for Standalone + PostgreSQL without `NEHA_KEK`: the Space
/// keeps its master key on local disk (`secrets/master.key`, `space_master_keys`
/// empty), and the background channel poller MUST open the bot token read-only
/// from disk, claim the poller lease, and deliver inbound WeChat messages.
#[tokio::test]
async fn postgres_standalone_without_kek_polls_channel_and_delivers_messages() {
    init_test_tracing();
    let Some(database_url) = pg_test::test_database_url() else {
        eprintln!("skipping PostgreSQL standalone channel test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (ilink, mock_server, api_base) = start_mock_ilink().await;
    let (pool, schema) = pg_test::test_pool_isolated(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();

    let directory = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(directory.path()).expect("the Standalone directory");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Standalone listener");
    let base = format!("http://{}", listener.local_addr().expect("a local address"));
    let running = Hosting::start_standalone_postgres_for_test_with_channels(
        Config {
            root: directory.path().to_path_buf(),
            storage: Storage::Local,
            domain: DOMAIN.to_owned(),
            origin: ORIGIN.to_owned(),
            external_origin: None,
            ui: None,
            multi_space: true,
            worker_config: None,
            mailer: None,
        },
        listener,
        (*pool).clone(),
        control.clone(),
        [1; 32],
        None,
        channel_config(true, &api_base),
    )
    .await
    .expect("the Standalone PostgreSQL deployment starts");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(std::iter::empty())
        .build()
        .expect("a client");
    let pod = Pod {
        directory,
        running,
        base,
        client,
    };

    let host_cookie = setup_host(&pod).await;
    let space = create_space(&pod, &host_cookie).await;
    let server = pod
        .running
        .open_runtime_for_test(&space.address)
        .await
        .expect("Standalone opens the Space");
    create_primary_bot(&server).await;
    drop(server);

    // Confirm this Space is genuinely unenveloped (disk master.key, empty space_master_keys).
    let master_key_path = pod
        .directory
        .path()
        .join("spaces")
        .join(space.id.to_string())
        .join("secrets/master.key");
    assert!(
        master_key_path.exists(),
        "Standalone without KEK stores master.key on local disk"
    );
    let enveloped_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM space_master_keys")
        .fetch_one(&admin)
        .await
        .expect("space_master_keys count");
    assert_eq!(enveloped_rows, 0);

    let cookie = enter_space(&pod, &pod, &space, &host_cookie).await;
    let connection = bind_channel(&pod, &space, &cookie).await;
    let pod_id = pod.pod_id().expect("Standalone Pod id");
    let claimed = wait_for(
        || async {
            connection_row(&admin, connection)
                .await
                .ok()
                .flatten()
                .filter(|row| row.poller_pod_id.as_deref() == Some(pod_id.as_str()))
        },
        WAIT,
    )
    .await
    .expect("Standalone without KEK must claim the channel poller lease");
    assert!(claimed.poller_lease_until.is_some_and(|until| until > 0));

    // Deliver an inbound WeChat message and confirm the Space processes it
    // and replies end-to-end.
    ilink.push_help("wx-standalone-msg-1", 1);
    let replied = wait_for(
        || async {
            let texts = ilink.sent_texts();
            (!texts.is_empty()).then_some(texts)
        },
        WAIT,
    )
    .await
    .expect("Standalone poller must deliver inbound WeChat messages and reply");
    assert!(!replied.is_empty());
    let delivered = connection_row(&admin, connection)
        .await
        .unwrap()
        .expect("connection row");
    assert!(delivered.last_inbound_at.is_some());

    mock_server.abort();
    pod.shutdown().await;
    control.close().await;
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}
