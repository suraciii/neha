//! The Hosting claim path keeps a live draining Owner and takes over an expired one.

#![cfg(feature = "postgres")]

use std::collections::HashMap;

use axum::Router;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use neha::id::Id;
use neha_deployment::test_support::postgres as pg_test;
use neha_deployment::{Hosting, RunningHosting};
use neha_host::{Config, Role};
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
    let space = space["space"]["id"]
        .as_str()
        .unwrap()
        .parse::<Id>()
        .unwrap();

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
    server_test::simulate_crash_for_test(&first_server);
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

    server_test::simulate_crash_for_test(&second_server);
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
