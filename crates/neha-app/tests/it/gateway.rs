//! Real Gateway process tests with PostgreSQL and isolated mock Pod processes.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ws::{Message as AxumMessage, WebSocketUpgrade};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::{SinkExt as _, StreamExt as _};
use neha::id::Id;
use neha_deployment::test_support::postgres as pg_test;
use neha_gateway::rendezvous;
use sqlx::Connection as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Message as ClientMessage, Role};
use uuid::Uuid;

const BIN: &str = env!("CARGO_BIN_EXE_neha");
const WS_SPACE: &str = "01890a5d-ac96-774b-bcce-b302099a8061";
const EVIL_SPACE: &str = "01890a5d-ac96-774b-bcce-b302099a8062";
const TWICE_SPACE: &str = "01890a5d-ac96-774b-bcce-b302099a8063";
const WAKE_FAIL_SPACE: &str = "01890a5d-ac96-774b-bcce-b302099a8064";
const OWNER_HEADER: &str = "x-neha-owner-addr";

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_real_gateway_process_routes_retries_and_rejects_forged_owners() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!("skipping real Gateway process test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    ensure_gateway_role(&database_url).await;
    let directory = tempfile::tempdir().unwrap();
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let counts = directory.path().join("counts");
    std::fs::create_dir_all(&counts).unwrap();

    let mut children = Vec::new();
    let (_evil, evil_addr) = start_backend("evil", &counts, "", "", &mut children);
    let (_new, new_addr) = start_backend("new", &counts, "", "", &mut children);
    std::fs::write(counts.join("new.addr"), new_addr.to_string()).unwrap();
    let (_old, old_addr) = start_backend(
        "old",
        &counts,
        &new_addr.to_string(),
        &evil_addr.to_string(),
        &mut children,
    );
    let (_draining, draining_addr) = start_backend("draining", &counts, "", "", &mut children);

    let old_pod = Uuid::new_v4();
    let new_pod = Uuid::new_v4();
    let draining_pod = Uuid::new_v4();
    for (pod, addr, draining_node) in [
        (old_pod, old_addr, false),
        (new_pod, new_addr, false),
        (draining_pod, draining_addr, true),
    ] {
        sqlx::query(
            "INSERT INTO cluster_nodes(pod_id,pod_addr,last_heartbeat,draining) \
             VALUES ($1,$2,now(),$3)",
        )
        .bind(pod)
        .bind(addr.to_string())
        .bind(draining_node)
        .execute(&admin)
        .await
        .unwrap();
    }

    let nodes = [
        neha_gateway::ClusterNode {
            pod_id: old_pod,
            addr: old_addr,
            draining: false,
            compute_pool: "default".to_owned(),
        },
        neha_gateway::ClusterNode {
            pod_id: new_pod,
            addr: new_addr,
            draining: false,
            compute_pool: "default".to_owned(),
        },
        neha_gateway::ClusterNode {
            pod_id: draining_pod,
            addr: draining_addr,
            draining: true,
            compute_pool: "default".to_owned(),
        },
    ];
    let mut cold_space = Id::new();
    for _ in 0..1_000 {
        let candidate = Id::new();
        let winner = nodes
            .iter()
            .max_by_key(|node| rendezvous::score(&candidate.to_string(), node.addr));
        if winner.map(|node| node.addr) == Some(draining_addr) {
            cold_space = candidate;
            break;
        }
    }
    assert_eq!(
        nodes
            .iter()
            .max_by_key(|node| rendezvous::score(&cold_space.to_string(), node.addr))
            .map(|node| node.addr),
        Some(draining_addr)
    );

    for (space, address, owner) in [
        (WS_SPACE, "wsprobe", Some(old_pod)),
        (EVIL_SPACE, "evilprobe", Some(old_pod)),
        (TWICE_SPACE, "twice", Some(old_pod)),
        (WAKE_FAIL_SPACE, "wakefail", None),
        (&cold_space.to_string()[..], "cold", None),
    ] {
        sqlx::query(
            "INSERT INTO host_spaces(id,address,name,owner_account_id,status,created_at,deleted_at) \
             VALUES ($1,$2,'Gateway probe','owner','active',0,NULL)",
        )
        .bind(space)
        .bind(address)
        .execute(&admin)
        .await
        .unwrap();
        let mut transaction = admin.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space)
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_leases(space_id,owner_pod_id,fencing_token,heartbeat_at,draining) \
             VALUES ($1,$2,1,now(),false)",
        )
        .bind(space.parse::<Id>().unwrap().as_uuid())
        .bind(owner)
        .execute(&mut *transaction)
        .await
        .unwrap();
        transaction.commit().await.unwrap();
    }

    let log_path = directory.path().join("gateway.log");
    let log = std::fs::File::create(&log_path).unwrap();
    let mut gateway_url = reqwest::Url::parse(&database_url).unwrap();
    gateway_url.set_username("neha_gateway").unwrap();
    gateway_url.set_password(Some("neha_gateway")).unwrap();
    gateway_url
        .query_pairs_mut()
        .append_pair("options", &format!("-csearch_path={schema},public"));
    let mut gateway = ChildGuard(
        Command::new(BIN)
            .args(["serve", "--role", "gateway", "--port", "0"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env("NEHA_DEPLOYMENT_MODE", "cluster")
            .env("NEHA_DOMAIN", "Neha.Example")
            .env("NEHA_GATEWAY_ROOT_UPSTREAMS", "http://127.0.0.1:1")
            .env("NEHA_GATEWAY_SECRET", "gateway-test-secret")
            .env("NEHA_GATEWAY_TRUSTED_PROXIES", "127.0.0.1/32")
            .env("NEHA_PG_GATEWAY_ROLE", "neha_gateway")
            .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
            .env("NEHA_DATABASE_URL", gateway_url.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let gateway_addr = wait_for_gateway(&log_path, &mut gateway.0).await;
    let client = reqwest::Client::new();

    // First WebSocket crosses the stale Owner, retries once, and echoes.
    let mut first = raw_websocket(gateway_addr, "/api/socket", "wsprobe.neha.example").await;
    first
        .send(ClientMessage::Text("hello".into()))
        .await
        .unwrap();
    assert_eq!(
        first.next().await.unwrap().unwrap(),
        ClientMessage::Text("hello".into())
    );
    first.close(None).await.unwrap();
    assert_eq!(request_count(&counts, "old"), 1);
    assert_eq!(request_count(&counts, "new"), 1);

    // The validated Owner is cached for the next WebSocket.
    let mut second = raw_websocket(gateway_addr, "/api/socket", "wsprobe.neha.example").await;
    second
        .send(ClientMessage::Text("cached".into()))
        .await
        .unwrap();
    assert_eq!(
        second.next().await.unwrap().unwrap(),
        ClientMessage::Text("cached".into())
    );
    second.close(None).await.unwrap();
    assert_eq!(request_count(&counts, "old"), 1);
    assert_eq!(request_count(&counts, "new"), 2);

    // A forged Owner address is not in cluster_nodes and is never contacted.
    // The Gateway clears the stale owner, refreshes the directory once, and
    // reroutes to a legitimate Pod instead of passing the forgery through.
    let status = client
        .get(format!("http://{gateway_addr}/api/me"))
        .header("host", "evilprobe.neha.example")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(request_count(&counts, "evil"), 0);

    // The retry itself may answer 421; the Gateway does not retry a second time.
    let old_before = request_count(&counts, "old");
    let new_before = request_count(&counts, "new");
    let status = client
        .get(format!("http://{gateway_addr}/api/second"))
        .header("host", "twice.neha.example")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    assert_eq!(request_count(&counts, "old"), old_before + 1);
    assert_eq!(request_count(&counts, "new"), new_before + 1);

    // A failed cold-Space wake is a Gateway error, not a forwarded request.
    let wakes_before = request_count(&counts, "old") + request_count(&counts, "new");
    let status = client
        .get(format!("http://{gateway_addr}/api/me"))
        .header("host", "wakefail.neha.example")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        request_count(&counts, "old") + request_count(&counts, "new"),
        wakes_before + 1
    );

    // The draining Pod would win HRW if it were eligible, so it must stay idle.
    let status = client
        .get(format!("http://{gateway_addr}/api/me"))
        .header("host", "cold.neha.example")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(request_count(&counts, "draining"), 0);

    drop(gateway);
    drop(children);
    for (space, _) in [
        (WS_SPACE, "wsprobe"),
        (EVIL_SPACE, "evilprobe"),
        (TWICE_SPACE, "twice"),
        (WAKE_FAIL_SPACE, "wakefail"),
        (&cold_space.to_string()[..], "cold"),
    ] {
        let mut transaction = admin.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space)
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("DELETE FROM space_leases WHERE space_id=$1")
            .bind(space.parse::<Id>().unwrap().as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        sqlx::query("DELETE FROM host_spaces WHERE id=$1")
            .bind(space)
            .execute(&admin)
            .await
            .unwrap();
    }
    sqlx::query("DELETE FROM cluster_nodes WHERE pod_id=ANY($1)")
        .bind([old_pod, new_pod, draining_pod])
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
    drop(pool);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_directory_loads_only_local_compute_pool_nodes() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!(
            "skipping compute-pool Gateway directory test: NEHA_TEST_DATABASE_URL is not set"
        );
        return;
    };
    ensure_gateway_role(&database_url).await;
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let gateway_url = role_url(&database_url, &schema, "neha_gateway", "neha_gateway");

    let pod_a = Uuid::new_v4();
    let pod_b = Uuid::new_v4();
    for (pod, compute_pool) in [(pod_a, "pool-a"), (pod_b, "pool-b")] {
        sqlx::query(
            "INSERT INTO cluster_nodes(pod_id,pod_addr,last_heartbeat,draining,compute_pool) \
             VALUES ($1,'10.42.0.7:7337',now(),false,$2)",
        )
        .bind(pod)
        .bind(compute_pool)
        .execute(&admin)
        .await
        .unwrap();
    }
    let space_a = Id::new();
    let space_b = Id::new();
    for (space, address, compute_pool, pod) in [
        (space_a, "poolalpha", "pool-a", pod_a),
        (space_b, "poolbeta", "pool-b", pod_b),
    ] {
        sqlx::query(
            "INSERT INTO host_spaces \
             (id,address,name,owner_account_id,status,created_at,deleted_at,compute_pool) \
             VALUES ($1,$2,'Gateway pool probe','owner','active',0,NULL,$3)",
        )
        .bind(space.to_string())
        .bind(address)
        .bind(compute_pool)
        .execute(&admin)
        .await
        .unwrap();
        let mut transaction = admin.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO space_leases(space_id,owner_pod_id,fencing_token,heartbeat_at,draining) \
             VALUES ($1,$2,1,now(),false)",
        )
        .bind(space.as_uuid())
        .bind(pod)
        .execute(&mut *transaction)
        .await
        .unwrap();
        transaction.commit().await.unwrap();
    }

    let config = neha_gateway::GatewayDatabaseConfig::new(gateway_url.clone());
    let directory = neha_gateway::PostgresDirectory::connect_with_config_and_compute_pools(
        &config,
        &["pool-a".to_owned()],
    )
    .await
    .unwrap();
    let nodes = neha_gateway::ClusterDirectory::nodes_snapshot(&directory)
        .await
        .unwrap();
    assert_eq!(nodes.len(), 1, "only local compute-pool nodes are loaded");
    assert_eq!(nodes[0].pod_id, pod_a);
    assert_eq!(nodes[0].compute_pool, "pool-a");
    assert_eq!(
        nodes[0].addr,
        "10.42.0.7:7337".parse::<SocketAddr>().unwrap()
    );

    let alpha = neha_gateway::ClusterDirectory::lookup_space_by_address(&directory, "poolalpha")
        .await
        .unwrap()
        .expect("pool-a Space is publicly routable");
    assert_eq!(alpha.compute_pool, "pool-a");
    assert_eq!(alpha.owner, Some(nodes[0].addr));
    assert_eq!(alpha.owner_pod, Some(pod_a));
    let beta = neha_gateway::ClusterDirectory::lookup_space_by_address(&directory, "poolbeta")
        .await
        .unwrap()
        .expect("pool-b Space is found with its own pool");
    assert_eq!(beta.compute_pool, "pool-b");
    assert_eq!(
        beta.owner, None,
        "a pool-b owner never leaks into a pool-a Gateway snapshot"
    );
    assert_eq!(
        beta.owner_pod,
        Some(pod_b),
        "the placement keeps the lease owner_pod when local membership has not seen that Pod"
    );
    let beta_by_id = neha_gateway::ClusterDirectory::lookup_space_by_id(&directory, space_b)
        .await
        .unwrap()
        .expect("internal control still finds the remote Space placement");
    assert_eq!(beta_by_id.compute_pool, "pool-b");
    assert_eq!(beta_by_id.owner, None);
    assert_eq!(beta_by_id.owner_pod, Some(pod_b));

    // Pre-expand schemas keep routing every legacy row as the default pool.
    sqlx::query("DROP INDEX IF EXISTS cluster_nodes_compute_pool")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE cluster_nodes DROP COLUMN compute_pool")
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE host_spaces DROP COLUMN compute_pool")
        .execute(&admin)
        .await
        .unwrap();
    let legacy = neha_gateway::PostgresDirectory::connect_with_config_and_compute_pools(
        &config,
        &["default".to_owned()],
    )
    .await
    .unwrap();
    let legacy_nodes = neha_gateway::ClusterDirectory::nodes_snapshot(&legacy)
        .await
        .unwrap();
    assert_eq!(legacy_nodes.len(), 2);
    assert!(
        legacy_nodes
            .iter()
            .all(|node| node.compute_pool == "default")
    );
    let legacy_alpha =
        neha_gateway::ClusterDirectory::lookup_space_by_address(&legacy, "poolalpha")
            .await
            .unwrap()
            .expect("legacy Space remains routable");
    assert_eq!(legacy_alpha.compute_pool, "default");
    assert_eq!(legacy_alpha.owner, Some(nodes[0].addr));

    for (space, _) in [(space_a, "poolalpha"), (space_b, "poolbeta")] {
        let mut transaction = admin.begin().await.unwrap();
        sqlx::query("SELECT set_config('neha.space_id', $1, true)")
            .bind(space.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        sqlx::query("DELETE FROM space_leases WHERE space_id=$1")
            .bind(space.as_uuid())
            .execute(&mut *transaction)
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        sqlx::query("DELETE FROM host_spaces WHERE id=$1")
            .bind(space.to_string())
            .execute(&admin)
            .await
            .unwrap();
    }
    sqlx::query("DELETE FROM cluster_nodes WHERE pod_id=ANY($1)")
        .bind([pod_a, pod_b])
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
    drop(pool);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_real_cluster_space_use_handshake_crosses_the_gateway() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!("skipping real Cluster handshake: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    ensure_gateway_role(&database_url).await;
    let directory = tempfile::tempdir().unwrap();
    let (pool, schema) = pg_test::test_pool(&database_url).await.unwrap();
    let admin = pg_test::test_admin_pool(&database_url, &schema)
        .await
        .unwrap();
    let runtime_url = role_url(&database_url, &schema, "neha_runtime", "neha_runtime");
    let gateway_url = role_url(&database_url, &schema, "neha_gateway", "neha_gateway");
    let s3_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s3_addr = s3_listener.local_addr().unwrap();
    let s3 = tokio::spawn(async move {
        let app = Router::new().fallback(|| async { StatusCode::OK });
        let _ = axum::serve(s3_listener, app).await;
    });

    let (public_port, public_v6, public_v4) = bind_dual_stack_loopback().await;
    let host_home = directory.path().join("host-home");
    let space_home = directory.path().join("space-home");
    write_cluster_config(&host_home, &format!("http://{s3_addr}"));
    write_cluster_config(&space_home, &format!("http://{s3_addr}"));

    let host_log = directory.path().join("host.log");
    let host_err = directory.path().join("host.err");
    let mut host = ChildGuard(
        cluster_command("host", public_port, &host_home, &runtime_url, &gateway_url)
            .arg("--port")
            .arg("0")
            .stdout(Stdio::from(std::fs::File::create(&host_log).unwrap()))
            .stderr(Stdio::from(std::fs::File::create(&host_err).unwrap()))
            .spawn()
            .unwrap(),
    );
    let host_addr = wait_for_process(
        &host_log,
        &host_err,
        &mut host.0,
        "Neha is listening on http://",
    )
    .await;

    let gateway_log = directory.path().join("gateway.log");
    let gateway_err = directory.path().join("gateway.err");
    let mut gateway = ChildGuard(
        cluster_command(
            "gateway",
            public_port,
            &host_home,
            &runtime_url,
            &gateway_url,
        )
        .arg("--port")
        .arg("0")
        .env("NEHA_GATEWAY_ROOT_UPSTREAMS", format!("http://{host_addr}"))
        .env("NEHA_GATEWAY_SECRET", "gateway-test-secret")
        .env("NEHA_GATEWAY_TRUSTED_PROXIES", "::1/128,127.0.0.1/32")
        .stdout(Stdio::from(std::fs::File::create(&gateway_log).unwrap()))
        .stderr(Stdio::from(std::fs::File::create(&gateway_err).unwrap()))
        .spawn()
        .unwrap(),
    );
    let gateway_addr = wait_for_process(
        &gateway_log,
        &gateway_err,
        &mut gateway.0,
        "Neha Gateway is listening on http://",
    )
    .await;
    let v6_forwarder = spawn_tcp_forwarder(public_v6, gateway_addr);
    let v4_forwarder = spawn_tcp_forwarder(public_v4, gateway_addr);

    let space_log = directory.path().join("space.log");
    let space_err = directory.path().join("space.err");
    let mut space = ChildGuard(
        cluster_command(
            "space",
            public_port,
            &space_home,
            &runtime_url,
            &gateway_url,
        )
        .arg("--port")
        .arg("0")
        .stdout(Stdio::from(std::fs::File::create(&space_log).unwrap()))
        .stderr(Stdio::from(std::fs::File::create(&space_err).unwrap()))
        .spawn()
        .unwrap(),
    );
    let space_addr = wait_for_process(
        &space_log,
        &space_err,
        &mut space.0,
        "Neha is listening on http://",
    )
    .await;

    let token = wait_for_operator_token(&host_home).await;
    let root = format!("http://localhost:{public_port}");
    let direct_root = format!("http://[::1]:{public_port}");
    let client = reqwest::Client::new();
    let setup = client
        .post(format!("{direct_root}/api/host/setup"))
        .header("host", format!("localhost:{public_port}"))
        .header("origin", &root)
        .json(&serde_json::json!({
            "token": token,
            "email": "owner@example.com",
            "display_name": "Owner",
            "password": "correct horse battery staple",
        }))
        .send()
        .await
        .unwrap();
    assert!(
        setup.status().is_success(),
        "setup: {}",
        setup.text().await.unwrap()
    );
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
    let host_token = cookie.strip_prefix("neha_host=").unwrap();
    let account: serde_json::Value = setup.json().await.unwrap();
    let created = client
        .post(format!("{direct_root}/api/host/spaces"))
        .header("host", format!("localhost:{public_port}"))
        .header("origin", &root)
        .header("cookie", &cookie)
        .json(&serde_json::json!({"name": "Home", "address": "home"}))
        .send()
        .await
        .unwrap();
    assert!(
        created.status().is_success(),
        "create: {}",
        created.text().await.unwrap()
    );
    let space_body: serde_json::Value = created.json().await.unwrap();
    let space_id = space_body["space"]["id"].as_str().unwrap().to_owned();
    let mut transaction = admin.begin().await.unwrap();
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(&space_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    let cold_owner: bool =
        sqlx::query_scalar("SELECT owner_pod_id IS NULL FROM space_leases WHERE space_id=$1")
            .bind(space_id.parse::<Id>().unwrap().as_uuid())
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
    assert!(cold_owner, "Host create must leave the Space cold");
    transaction.commit().await.unwrap();

    let cli_home = directory.path().join("cli-home");
    let credential = cli_home.join("credential.json");
    let state = cli_home.join("credential.json.deployment");
    std::fs::create_dir_all(state.join("spaces")).unwrap();
    std::fs::write(
        state.join("host.json"),
        serde_json::to_vec(&serde_json::json!({
            "url": root,
            "token": host_token,
            "account": account,
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(state.join("spaces/saved.json"), "{}").unwrap();
    std::fs::write(state.join("current-space"), "saved").unwrap();
    let output = Command::new(BIN)
        .args(["space", "use", "home"])
        .env("NEHA_CREDENTIAL", &credential)
        .env("XDG_CONFIG_HOME", cli_home.join("xdg"))
        .env("NO_PROXY", "localhost,home.localhost,::1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "space use failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Now using Home (home)."));

    let nodes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cluster_nodes")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(nodes, 1, "only the Space Pod registers a Cluster node");
    let pod_addr: String = sqlx::query_scalar("SELECT pod_addr FROM cluster_nodes")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(pod_addr, space_addr.to_string());
    let mut transaction = admin.begin().await.unwrap();
    sqlx::query("SELECT set_config('neha.space_id', $1, true)")
        .bind(&space_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    let owner_pod: Uuid = sqlx::query_scalar("SELECT pod_id FROM cluster_nodes")
        .fetch_one(&mut *transaction)
        .await
        .unwrap();
    let active_owner: bool =
        sqlx::query_scalar("SELECT owner_pod_id=$1 FROM space_leases WHERE space_id=$2")
            .bind(owner_pod)
            .bind(space_id.parse::<Id>().unwrap().as_uuid())
            .fetch_one(&mut *transaction)
            .await
            .unwrap();
    assert!(active_owner);
    transaction.commit().await.unwrap();
    let inherited = space_home
        .join("spaces")
        .join(&space_id)
        .join("config.toml");
    assert_eq!(
        std::fs::read_to_string(inherited).unwrap(),
        std::fs::read_to_string(space_home.join("config.toml")).unwrap()
    );

    drop(space);
    drop(host);
    drop(gateway);
    v6_forwarder.abort();
    v4_forwarder.abort();
    s3.abort();
    admin.close().await;
    pool.close().await;
    neha_record_sql::postgres::drop_test_schema(&database_url, &schema)
        .await
        .unwrap();
    drop(pool);
}

fn role_url(base: &str, schema: &str, username: &str, password: &str) -> String {
    let mut url = reqwest::Url::parse(base).unwrap();
    url.set_username(username).unwrap();
    url.set_password(Some(password)).unwrap();
    url.query_pairs_mut()
        .append_pair("options", &format!("-csearch_path={schema},public"));
    url.to_string()
}

async fn bind_dual_stack_loopback() -> (u16, tokio::net::TcpListener, tokio::net::TcpListener) {
    for _ in 0..128 {
        let ipv6 = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
        let port = ipv6.local_addr().unwrap().port();
        if let Ok(ipv4) = tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            return (port, ipv6, ipv4);
        }
    }
    panic!("no port is free on both loopback address families")
}

fn spawn_tcp_forwarder(
    listener: tokio::net::TcpListener,
    target: SocketAddr,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                if let Ok(mut backend) = tokio::net::TcpStream::connect(target).await {
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut backend).await;
                }
            });
        }
    })
}

fn write_cluster_config(home: &Path, endpoint: &str) {
    std::fs::create_dir_all(home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!("[storage]\nbackend = \"s3\"\nbucket = \"gateway-test\"\nregion = \"us-east-1\"\nendpoint = \"{endpoint}\"\nprefix = \"spaces\"\n"),
    )
    .unwrap();
}

fn cluster_command(
    role: &str,
    public_port: u16,
    home: &Path,
    runtime_url: &str,
    gateway_database_url: &str,
) -> Command {
    let mut command = Command::new(BIN);
    command
        .args(["serve", "--role", role])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("NEHA_HOME", home)
        .env("NEHA_BIND", "::1")
        .env("NEHA_DEPLOYMENT_MODE", "cluster")
        .env("NEHA_MULTI_SPACE", "1")
        .env("NEHA_DOMAIN", "localhost")
        .env("NEHA_PUBLIC_HOST", "localhost")
        .env("NEHA_PUBLIC_URL", format!("http://localhost:{public_port}"))
        .env(
            "NEHA_DATABASE_URL",
            if role == "gateway" {
                gateway_database_url
            } else {
                runtime_url
            },
        )
        .env("NEHA_PG_RUNTIME_ROLE", "neha_runtime")
        .env("NEHA_PG_GATEWAY_ROLE", "neha_gateway")
        .env("NEHA_HOST_KEY", "11".repeat(32))
        .env("NEHA_KEK", "22".repeat(32))
        .env("NEHA_GATEWAY_SECRET", "gateway-test-secret")
        .env("NEHA_GATEWAY_URL", format!("http://[::1]:{public_port}"))
        .env("NEHA_TRUSTED_PROXIES", "::1/128,127.0.0.1/32")
        .env("AWS_ACCESS_KEY_ID", "test")
        .env("AWS_SECRET_ACCESS_KEY", "test")
        .env("NO_PROXY", "localhost,home.localhost,::1");
    if role == "space" {
        command.env("NEHA_WORKERS_DISABLED", "true");
    }
    command
}

async fn wait_for_operator_token(home: &Path) -> String {
    let path = home.join("host/operator-token");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        if let Ok(token) = std::fs::read_to_string(&path) {
            return token.trim().to_owned();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("operator token was not written");
}

async fn wait_for_process(
    stdout_path: &Path,
    stderr_path: &Path,
    child: &mut Child,
    marker: &str,
) -> SocketAddr {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(stdout_path)
            && let Some(addr) = parse_listening_addr(&text, marker)
        {
            return addr;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "process exited with {status}\nstdout:\n{}\nstderr:\n{}",
                std::fs::read_to_string(stdout_path).unwrap_or_default(),
                std::fs::read_to_string(stderr_path).unwrap_or_default(),
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "process did not become ready\nstdout:\n{}\nstderr:\n{}",
        std::fs::read_to_string(stdout_path).unwrap_or_default(),
        std::fs::read_to_string(stderr_path).unwrap_or_default(),
    );
}

fn parse_listening_addr(text: &str, marker: &str) -> Option<SocketAddr> {
    let rest = text.split_once(marker)?.1;
    let line = rest.split_once('\n')?.0.trim();
    line.parse::<SocketAddr>().ok()
}

async fn ensure_gateway_role(url: &str) {
    let mut connection = sqlx::postgres::PgConnection::connect(url).await.unwrap();
    let mut setup = connection.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(734_220_005)")
        .execute(&mut *setup)
        .await
        .unwrap();
    sqlx::query(
        "DO $$ BEGIN \
         IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname='neha_gateway') THEN \
         CREATE ROLE neha_gateway LOGIN PASSWORD 'neha_gateway'; \
         END IF; END $$",
    )
    .execute(&mut *setup)
    .await
    .unwrap();
    setup.commit().await.unwrap();
}

fn start_backend(
    mode: &str,
    counts: &Path,
    new_addr: &str,
    evil_addr: &str,
    children: &mut Vec<ChildGuard>,
) -> (usize, SocketAddr) {
    let port_file = counts.join(format!("{mode}.port"));
    let _ = std::fs::remove_file(&port_file);
    let mut child = ChildGuard(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "gateway::mock_backend_child", "--nocapture"])
            .env("NEHA_TEST_GATEWAY_MOCK", mode)
            .env("NEHA_TEST_GATEWAY_COUNTS", counts)
            .env("NEHA_TEST_GATEWAY_PORT_FILE", &port_file)
            .env("NEHA_TEST_GATEWAY_NEW_ADDR", new_addr)
            .env("NEHA_TEST_GATEWAY_EVIL_ADDR", evil_addr)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(text) = std::fs::read_to_string(&port_file)
            && let Ok(addr) = text.trim().parse::<SocketAddr>()
        {
            children.push(child);
            return (children.len() - 1, addr);
        }
        if let Some(status) = child.0.try_wait().unwrap() {
            panic!("mock backend {mode} exited with {status}");
        }
        if std::time::Instant::now() > deadline {
            panic!("mock backend {mode} did not become ready");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

async fn wait_for_gateway(path: &Path, child: &mut Child) -> SocketAddr {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some(addr) = text
                .lines()
                .find_map(|line| line.strip_prefix("Neha Gateway is listening on http://"))
        {
            return addr.parse().unwrap();
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "Gateway exited with {status}: {}",
                std::fs::read_to_string(path).unwrap()
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("Gateway did not become ready");
}

fn request_count(counts: &Path, mode: &str) -> usize {
    std::fs::read_to_string(counts.join(format!("{mode}.count")))
        .map(|text| text.lines().count())
        .unwrap_or(0)
}

fn record_request(mode: &str) {
    let counts = std::env::var("NEHA_TEST_GATEWAY_COUNTS").unwrap();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(Path::new(&counts).join(format!("{mode}.count")))
        .unwrap();
    writeln!(file, "1").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn mock_backend_child() {
    let Ok(mode) = std::env::var("NEHA_TEST_GATEWAY_MOCK") else {
        return;
    };
    let app = match mode.as_str() {
        "new" => Router::new()
            .route("/api/socket", get(mock_websocket))
            .fallback(mock_http),
        _ => Router::new().fallback(mock_http),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    std::fs::write(
        std::env::var("NEHA_TEST_GATEWAY_PORT_FILE").unwrap(),
        addr.to_string(),
    )
    .unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
    })
    .await
    .unwrap();
    server.abort();
}

async fn mock_websocket(websocket: WebSocketUpgrade) -> Response {
    record_request("new");
    websocket.on_upgrade(|mut socket| async move {
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, AxumMessage::Text(_) | AxumMessage::Binary(_))
                && socket.send(message).await.is_err()
            {
                break;
            }
        }
    })
}

async fn mock_http(request: Request<Body>) -> Response {
    let mode = std::env::var("NEHA_TEST_GATEWAY_MOCK").unwrap();
    record_request(&mode);
    let path = request.uri().path();
    let host = request
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if path.ends_with("/wake") {
        let failed = path.contains(WAKE_FAIL_SPACE);
        return if failed {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        } else {
            StatusCode::NO_CONTENT.into_response()
        };
    }
    match mode.as_str() {
        "old" => {
            let owner = if host.starts_with("evilprobe.") {
                std::env::var("NEHA_TEST_GATEWAY_EVIL_ADDR").unwrap()
            } else {
                std::env::var("NEHA_TEST_GATEWAY_NEW_ADDR").unwrap()
            };
            Response::builder()
                .status(StatusCode::MISDIRECTED_REQUEST)
                .header(OWNER_HEADER, owner)
                .body(Body::empty())
                .unwrap()
        }
        "new" if host.starts_with("twice.") => Response::builder()
            .status(StatusCode::MISDIRECTED_REQUEST)
            .header(
                OWNER_HEADER,
                std::fs::read_to_string(
                    Path::new(&std::env::var("NEHA_TEST_GATEWAY_COUNTS").unwrap()).join("new.addr"),
                )
                .unwrap(),
            )
            .body(Body::empty())
            .unwrap(),
        _ => StatusCode::OK.into_response(),
    }
}

async fn raw_websocket(
    addr: SocketAddr,
    path: &str,
    host: &str,
) -> WebSocketStream<tokio::net::TcpStream> {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    while !response.ends_with(b"\r\n\r\n") {
        let mut byte = [0_u8; 1];
        stream.read_exact(&mut byte).await.unwrap();
        response.push(byte[0]);
        assert!(response.len() < 16 * 1024);
    }
    assert!(response.starts_with(b"HTTP/1.1 101"), "{response:?}");
    WebSocketStream::from_raw_socket(stream, Role::Client, None).await
}
