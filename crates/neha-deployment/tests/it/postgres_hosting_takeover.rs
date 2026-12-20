//! The Hosting claim path keeps a live draining Owner and takes over an expired one.

#![cfg(feature = "postgres")]

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use neha::id::Id;
use neha_deployment::test_support::hosting as hosting_test;
use neha_deployment::test_support::postgres as pg_test;
use neha_deployment::{Hosting, RunningHosting};
use neha_host::{Config, Role};
use neha_record_sql::postgres::drop_test_schema;
use neha_space::config::{S3Storage, Storage};
use neha_space::server::test_support as server_test;
use reqwest::Client;
use serde_json::json;
use sqlx::postgres::PgPool;
use tempfile::TempDir;
use uuid::Uuid;

struct Node {
    _directory: TempDir,
    running: RunningHosting,
}

impl Node {
    async fn start(
        directory: TempDir,
        pool: PgPool,
        control: PgPool,
        role: Role,
        s3: &str,
    ) -> Self {
        std::fs::create_dir_all(directory.path()).unwrap();
        std::fs::write(
            directory.path().join("config.toml"),
            format!(
                "[storage]\nbackend = \"s3\"\nbucket = \"takeover\"\nregion = \"us-east-1\"\nendpoint = \"{s3}\"\nprefix = \"spaces\"\n"
            ),
        )
        .unwrap();
        let storage = Storage::S3(S3Storage {
            bucket: "takeover".to_owned(),
            region: "us-east-1".to_owned(),
            prefix: "spaces".to_owned(),
            endpoint: s3.to_owned(),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let running = Hosting::start_postgres_for_test(
            Config {
                root: directory.path().to_path_buf(),
                storage,
                domain: "neha.test".to_owned(),
                origin: "https://neha.test".to_owned(),
                external_origin: None,
                ui: None,
                multi_space: true,
                worker_config: None,
                mailer: None,
            },
            listener,
            role,
            pool,
            control,
            [1; 32],
            "takeover-test-secret",
            "127.0.0.1/32",
        )
        .await
        .expect("Cluster Hosting starts");
        Self {
            _directory: directory,
            running,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hosting_keeps_a_live_draining_owner_and_takes_over_an_expired_one() {
    if std::env::var_os("NEHA_TEST_S3_CREDENTIALS").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "postgres_hosting_takeover::hosting_keeps_a_live_draining_owner_and_takes_over_an_expired_one",
                "--nocapture",
            ])
            .env("NEHA_TEST_S3_CREDENTIALS", "1")
            .env("AWS_ACCESS_KEY_ID", "test")
            .env("AWS_SECRET_ACCESS_KEY", "test")
            .env("AWS_EC2_METADATA_DISABLED", "true")
            .status()
            .unwrap();
        assert!(
            status.success(),
            "the credential-isolated takeover test failed"
        );
        return;
    }
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!("skipping Hosting takeover: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();

    let s3_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s3_addr = s3_listener.local_addr().unwrap();
    let s3_task = tokio::spawn(async move {
        let app = Router::new()
            .fallback(s3_mock)
            .with_state(S3State::default());
        let _ = axum::serve(s3_listener, app).await;
    });
    let s3 = format!("http://{s3_addr}");

    let host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
        &s3,
    )
    .await;
    let first = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Space,
        &s3,
    )
    .await;
    let second = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Space,
        &s3,
    )
    .await;
    let third = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::Space,
        &s3,
    )
    .await;

    let space = setup_owner_and_space(&host).await;

    let first_server = first.running.open_runtime_for_test("home").await.unwrap();
    let master_key = first
        ._directory
        .path()
        .join("spaces")
        .join(space.to_string())
        .join("secrets/master.key");
    for node in [&second, &third] {
        let target = node
            ._directory
            .path()
            .join("spaces")
            .join(space.to_string())
            .join("secrets/master.key");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(&master_key, target).unwrap();
    }
    let first_token = pg_test::fencing_token_for_test(&pool, space).await.unwrap();
    let first_owner: Uuid =
        sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
            .bind(space.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
    server_test::simulate_crash_for_test(&first_server).await;
    sqlx::query(
        "UPDATE cluster_nodes SET last_heartbeat = now() - interval '16 seconds' \
         WHERE pod_id = $1",
    )
    .bind(first_owner)
    .execute(&admin)
    .await
    .unwrap();

    let second_server = match second.running.open_runtime_for_test("home").await {
        Ok(server) => server,
        Err(status) => {
            let lease = sqlx::query(
                "SELECT owner_pod_id, fencing_token, draining, heartbeat_at::text \
                 FROM space_leases WHERE space_id = $1",
            )
            .bind(space.as_uuid())
            .fetch_all(&admin)
            .await
            .unwrap();
            let nodes = sqlx::query(
                "SELECT pod_id, pod_addr, draining, last_heartbeat::text \
                 FROM cluster_nodes ORDER BY last_heartbeat DESC",
            )
            .fetch_all(&admin)
            .await
            .unwrap();
            panic!("expired Owner claim returned {status}; lease={lease:?}; nodes={nodes:?}");
        }
    };
    let second_token = pg_test::fencing_token_for_test(&pool, space).await.unwrap();
    assert!(second_token > first_token, "the fencing token advances");
    let second_owner: Uuid =
        sqlx::query_scalar("SELECT owner_pod_id FROM space_leases WHERE space_id = $1")
            .bind(space.as_uuid())
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_ne!(second_owner, first_owner);

    server_test::simulate_crash_for_test(&second_server).await;
    sqlx::query(
        "UPDATE cluster_nodes SET draining = true \
         WHERE pod_id = $1",
    )
    .bind(second_owner)
    .execute(&admin)
    .await
    .unwrap();
    assert!(
        third.running.open_runtime_for_test("home").await.is_err(),
        "a draining Owner with a fresh heartbeat is not preempted"
    );
    let token_after_refusal = pg_test::fencing_token_for_test(&pool, space).await.unwrap();
    assert_eq!(
        token_after_refusal, second_token,
        "a refused acquire does not advance the fencing token"
    );

    sqlx::query(
        "UPDATE cluster_nodes SET last_heartbeat = now() - interval '16 seconds' WHERE pod_id = $1",
    )
    .bind(second_owner)
    .execute(&admin)
    .await
    .unwrap();
    let third_server = third
        .running
        .open_runtime_for_test("home")
        .await
        .expect("an expired draining Owner is preempted");
    let third_token = pg_test::fencing_token_for_test(&pool, space).await.unwrap();
    assert!(
        third_token > second_token,
        "taking over an expired draining Owner advances the fencing token"
    );
    drop(third_server);

    drop(second_server);
    second.running.shutdown().await;
    third.running.shutdown().await;
    first.running.shutdown().await;
    host.running.shutdown().await;
    s3_task.abort();
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

/// Runs an S3-backed test in a child process so the AWS credential variables
/// other tests observe are never polluted by this process.
fn rerun_isolated_s3_credentials(test_name: &str) -> bool {
    if std::env::var_os("NEHA_TEST_S3_CREDENTIALS").is_some() {
        return false;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("postgres_hosting_takeover::{test_name}"),
            "--nocapture",
        ])
        .env("NEHA_TEST_S3_CREDENTIALS", "1")
        .env("AWS_ACCESS_KEY_ID", "test")
        .env("AWS_SECRET_ACCESS_KEY", "test")
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .status()
        .unwrap();
    assert!(
        status.success(),
        "the credential-isolated {test_name} test failed"
    );
    true
}

/// Sets up the first Account and creates one Space through the Host API.
async fn setup_owner_and_space(host: &Node) -> Id {
    let token =
        std::fs::read_to_string(host._directory.path().join("host/operator-token")).unwrap();
    let client = Client::new();
    let root = format!("http://{}", host.running.addr);
    let setup = client
        .post(format!("{root}/api/host/setup"))
        .header("host", "neha.test")
        .header("origin", "https://neha.test")
        .json(&json!({
            "token": token.trim(),
            "email": "owner@example.com",
            "display_name": "Owner",
            "password": "correct horse battery staple",
        }))
        .send()
        .await
        .unwrap();
    assert!(setup.status().is_success(), "setup: {}", setup.status());
    let cookie = setup
        .headers()
        .get(axum::http::header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let created = client
        .post(format!("{root}/api/host/spaces"))
        .header("host", "neha.test")
        .header("origin", "https://neha.test")
        .header("cookie", &cookie)
        .json(&json!({"name": "Home", "address": "home"}))
        .send()
        .await
        .unwrap();
    assert!(
        created.status().is_success(),
        "create: {}",
        created.status()
    );
    let space: serde_json::Value = created.json().await.unwrap();
    space["space"]["id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fenced_space_pod_rejoins_under_a_new_pod_id_and_reopens_its_space() {
    if rerun_isolated_s3_credentials(
        "a_fenced_space_pod_rejoins_under_a_new_pod_id_and_reopens_its_space",
    ) {
        return;
    }
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!("skipping Hosting rejoin: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let control = pg_test::control_pool_from(&pool).await.unwrap();

    let s3_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s3_addr = s3_listener.local_addr().unwrap();
    let s3_task = tokio::spawn(async move {
        let app = Router::new()
            .fallback(s3_mock)
            .with_state(S3State::default());
        let _ = axum::serve(s3_listener, app).await;
    });
    let s3 = format!("http://{s3_addr}");

    let host = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control.clone(),
        Role::Host,
        &s3,
    )
    .await;
    let space_pod = Node::start(
        tempfile::tempdir().unwrap(),
        (*pool).clone(),
        control,
        Role::Space,
        &s3,
    )
    .await;
    let space = setup_owner_and_space(&host).await;

    let client = Client::new();
    let pod_probe = |path: &'static str| {
        let client = client.clone();
        let url = format!("http://{}{}", space_pod.running.addr, path);
        async move {
            client
                .get(url)
                .header("host", "neha.test")
                .send()
                .await
                .unwrap()
                .status()
        }
    };

    let first = space_pod
        .running
        .open_runtime_for_test("home")
        .await
        .expect("the Space opens on the first identity");
    let token_before = pg_test::fencing_token_for_test(&pool, space).await.unwrap();
    let old_pod_id = hosting_test::pod_id_for_test(&space_pod.running).expect("a Pod id");
    assert_eq!(pod_probe("/readyz").await, StatusCode::OK);
    assert_eq!(pod_probe("/healthz").await, StatusCode::OK);

    hosting_test::fence_pod_for_test(&space_pod.running);
    let deadline = Instant::now() + Duration::from_secs(10);
    let new_pod_id = loop {
        let current = hosting_test::pod_id_for_test(&space_pod.running).expect("a Pod id");
        if current != old_pod_id {
            break current;
        }
        assert!(
            Instant::now() < deadline,
            "the fenced Pod did not rejoin under a new identity within 10s"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(
        server_test::is_closed_for_test(&first),
        "the fenced Pod unloaded the Space"
    );
    drop(first);
    let old_pod_uuid = old_pod_id.parse::<Uuid>().unwrap();
    let new_pod_uuid = new_pod_id.parse::<Uuid>().unwrap();
    let rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cluster_nodes WHERE pod_id = ANY($1) \
         AND last_heartbeat >= now() - interval '16 seconds'",
    )
    .bind(vec![old_pod_uuid, new_pod_uuid])
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(
        rows, 2,
        "the fenced old row is retained until its TTL beside the new identity"
    );
    assert_eq!(
        pod_probe("/readyz").await,
        StatusCode::OK,
        "the rejoined Pod is Ready"
    );
    assert_eq!(pod_probe("/healthz").await, StatusCode::OK);

    pg_test::expire_pod_for_test(&pool, old_pod_uuid)
        .await
        .unwrap();
    let reopened = space_pod
        .running
        .open_runtime_for_test("home")
        .await
        .expect("the new identity reopens the Space");
    let token_after = pg_test::fencing_token_for_test(&pool, space).await.unwrap();
    assert!(
        token_after > token_before,
        "reopening advances the fencing token: {token_after} vs {token_before}"
    );
    drop(reopened);
    space_pod.running.shutdown().await;
    host.running.shutdown().await;
    s3_task.abort();
    admin.close().await;
    pool.close().await;
    drop_test_schema(&database_url, &schema).await.unwrap();
}

#[derive(Clone, Default)]
struct S3State {
    objects: std::sync::Arc<tokio::sync::Mutex<HashMap<String, Vec<u8>>>>,
}

async fn s3_mock(State(state): State<S3State>, request: Request) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let path = uri.path().trim_start_matches('/').to_owned();
    if method == axum::http::Method::GET
        && uri
            .query()
            .is_some_and(|query| query.contains("list-type=2"))
    {
        let objects = state.objects.lock().await;
        let count = objects.len();
        let keys = objects
            .iter()
            .map(|(key, value)| {
                format!(
                    "<Contents><Key>{key}</Key><Size>{}</Size></Contents>",
                    value.len()
                )
            })
            .collect::<Vec<_>>()
            .join("");
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <ListBucketResult><Name>takeover</Name><KeyCount>{}</KeyCount>\
             <IsTruncated>false</IsTruncated>{keys}</ListBucketResult>",
            count
        );
        return Response::builder()
            .header("content-type", "application/xml")
            .body(body.into())
            .unwrap();
    }
    let body = to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let mut objects = state.objects.lock().await;
    match method {
        axum::http::Method::PUT => {
            objects.insert(path, body.to_vec());
            Response::builder()
                .header("etag", "\"0\"")
                .body(String::new().into())
                .unwrap()
        }
        axum::http::Method::GET => match objects.get(&path) {
            Some(value) => Response::new(value.clone().into()),
            None => Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(String::new().into())
                .unwrap(),
        },
        axum::http::Method::HEAD => Response::builder()
            .status(if objects.contains_key(&path) {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            })
            .body(String::new().into())
            .unwrap(),
        axum::http::Method::DELETE => {
            objects.remove(&path);
            Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(String::new().into())
                .unwrap()
        }
        _ => Response::new(String::new().into()),
    }
}
