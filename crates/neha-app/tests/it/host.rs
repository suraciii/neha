//! The deployment CLI: root sign-in, Space selection, and a target.

use std::future::IntoFuture as _;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use neha::id::Id;
use serde_json::{Value, json};
use tokio::sync::Mutex;

const BIN: &str = env!("CARGO_BIN_EXE_neha");

#[derive(Clone)]
struct Space {
    id: String,
    address: String,
    name: String,
    status: String,
}

#[derive(Clone)]
struct Host {
    spaces: Arc<Mutex<Vec<Space>>>,
    space_base: String,
}

#[derive(Clone)]
struct Spaced {
    spaces: Arc<Mutex<Vec<Space>>>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deployment_login_lists_and_selects_spaces() {
    let spaces = Arc::new(Mutex::new(vec![Space {
        id: Id::new().to_string(),
        address: "work".to_owned(),
        name: "Work".to_owned(),
        status: "active".to_owned(),
    }]));
    let space_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Space listener");
    let space_address = space_listener.local_addr().expect("an address");
    let space_base = format!("http://{space_address}");
    tokio::spawn(
        axum::serve(
            space_listener,
            space_router(Spaced {
                spaces: Arc::clone(&spaces),
            }),
        )
        .into_future(),
    );

    let host_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a host listener");
    let host_address = host_listener.local_addr().expect("an address");
    tokio::spawn(
        axum::serve(
            host_listener,
            host_router(Host {
                spaces: Arc::clone(&spaces),
                space_base,
            }),
        )
        .into_future(),
    );

    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    // A Local Computer ticket lives under the configuration directory and
    // must survive a deployment sign-out.
    let ticket = directory.path().join("spaces").join("keep");
    std::fs::create_dir_all(&ticket).expect("a ticket directory");
    std::fs::write(ticket.join("ticket"), "keep me").expect("a ticket");
    let server = format!("http://{host_address}");

    let login = cli(
        &credential,
        &["login", "--server", &server, "--email", "owner@example.com"],
        None,
    );
    assert!(
        login.status.success(),
        "login failed: {}",
        String::from_utf8_lossy(&login.stderr)
    );
    assert!(String::from_utf8_lossy(&login.stdout).contains("Now using Work"));

    let listed = cli(&credential, &["space", "list"], None);
    assert!(listed.status.success());
    let stdout = String::from_utf8_lossy(&listed.stdout);
    assert!(
        stdout.contains("work") && stdout.contains("Work"),
        "{stdout}"
    );

    let created = cli(
        &credential,
        &["space", "create", "Home", "--address", "home"],
        None,
    );
    assert!(
        created.status.success(),
        "create failed: {}",
        String::from_utf8_lossy(&created.stderr)
    );

    let opened = cli(&credential, &["space", "use", "home"], None);
    assert!(
        opened.status.success(),
        "use failed: {}",
        String::from_utf8_lossy(&opened.stderr)
    );
    assert!(String::from_utf8_lossy(&opened.stdout).contains("Now using Home"));

    let home = cli(&credential, &["whoami"], None);
    assert!(home.status.success());
    assert!(String::from_utf8_lossy(&home.stdout).contains("Account: Home"));

    let work = cli(&credential, &["whoami"], Some("work"));
    assert!(work.status.success());
    assert!(String::from_utf8_lossy(&work.stdout).contains("Account: Work"));

    let targeted = cli(&credential, &["--target", "work", "whoami"], None);
    assert!(targeted.status.success());
    assert!(String::from_utf8_lossy(&targeted.stdout).contains("Account: Work"));

    // A new deployment Session invalidates every Space cached from the old one.
    let relogin = cli(
        &credential,
        &["login", "--server", &server, "--email", "owner@example.com"],
        None,
    );
    assert!(relogin.status.success());
    let unselected = cli(&credential, &["whoami"], None);
    assert!(!unselected.status.success());
    assert!(
        String::from_utf8_lossy(&unselected.stderr).contains("no Space selected"),
        "{}",
        String::from_utf8_lossy(&unselected.stderr)
    );
    let reopened = cli(&credential, &["space", "use", "work"], None);
    assert!(reopened.status.success());

    let mistyped = cli(&credential, &["--target", "missing", "whoami"], None);
    assert!(!mistyped.status.success());
    let still_home = cli(&credential, &["whoami"], None);
    assert!(
        String::from_utf8_lossy(&still_home.stdout).contains("Account: Work"),
        "a mistyped target must leave the selected Space alone"
    );
    let mistyped_logout = cli(&credential, &["--target", "missing", "logout"], None);
    assert!(!mistyped_logout.status.success());
    let still_home = cli(&credential, &["whoami"], None);
    assert!(String::from_utf8_lossy(&still_home.stdout).contains("Account: Work"));

    let renamed = cli(&credential, &["space", "rename", "work", "Team"], None);
    assert!(
        renamed.status.success(),
        "rename failed: {}",
        String::from_utf8_lossy(&renamed.stderr)
    );
    let listed = cli(&credential, &["space", "list"], None);
    assert!(String::from_utf8_lossy(&listed.stdout).contains("Team"));

    let logout = cli(&credential, &["space", "logout"], None);
    assert!(logout.status.success());
    assert!(!credential.exists());
    let state = credential.with_file_name(format!(
        "{}.deployment",
        credential.file_name().unwrap().to_string_lossy()
    ));
    assert!(!state.join("host.json").exists());
    assert!(
        ticket.join("ticket").exists(),
        "a Local Computer ticket survives"
    );
}

fn cli(credential: &Path, arguments: &[&str], target: Option<&str>) -> std::process::Output {
    let mut command = Command::new(BIN);
    command
        .args(arguments)
        .env("NEHA_CREDENTIAL", credential)
        .env("NEHA_PASSWORD", "correct horse battery");
    if let Some(target) = target {
        command.env("NEHA_TARGET", target);
    }
    command.output().expect("the CLI runs")
}

fn host_router(host: Host) -> Router {
    Router::new()
        .route("/api/host/login", post(host_login))
        .route("/api/host/spaces", get(host_spaces).post(host_create))
        .route("/api/host/spaces/{id}", patch(host_rename))
        .route("/api/host/spaces/{id}/enter", post(host_enter))
        .route("/api/host/logout", post(host_logout))
        .with_state(host)
}

async fn host_login() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(
            "set-cookie",
            "neha_host=host-token; Path=/; HttpOnly; SameSite=Lax",
        )],
        Json(json!({
            "id": Id::new().to_string(),
            "email": "owner@example.com",
            "display_name": "Owner",
            "is_operator": true,
            "space_quota": 3,
        })),
    )
}

async fn host_spaces(State(host): State<Host>) -> Json<Value> {
    let spaces = host.spaces.lock().await;
    Json(json!({
        "spaces": spaces
            .iter()
            .map(|space| json!({
                "id": space.id,
                "address": space.address,
                "name": space.name,
                "status": space.status,
            }))
            .collect::<Vec<_>>(),
    }))
}

async fn host_create(State(host): State<Host>, Json(body): Json<Value>) -> Json<Value> {
    let name = body["name"].as_str().unwrap_or("Space").to_owned();
    let address = body["address"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| name.to_ascii_lowercase());
    let space = Space {
        id: Id::new().to_string(),
        address,
        name,
        status: "active".to_owned(),
    };
    host.spaces.lock().await.push(space.clone());
    Json(json!({
        "space": {
            "id": space.id,
            "address": space.address,
            "name": space.name,
            "status": space.status,
        },
    }))
}

async fn host_rename(
    State(host): State<Host>,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> StatusCode {
    let mut spaces = host.spaces.lock().await;
    if let Some(space) = spaces.iter_mut().find(|space| space.id == id) {
        space.name = body["name"].as_str().unwrap_or(&space.name).to_owned();
    }
    StatusCode::OK
}

async fn host_enter(State(host): State<Host>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    Json(json!({
        "url": format!("{}/__auth?code={id}", host.space_base),
    }))
}

async fn host_logout() -> StatusCode {
    StatusCode::OK
}

fn space_router(space: Spaced) -> Router {
    Router::new()
        .route("/__auth", get(space_auth))
        .route("/api/me", get(space_me))
        .with_state(space)
}

async fn space_auth(
    State(space): State<Spaced>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let id = query.get("code").cloned().unwrap_or_default();
    let cookie = format!("neha_space_{id}=space-token-{id}; Path=/; HttpOnly");
    let _ = space.spaces.lock().await;
    (StatusCode::SEE_OTHER, [("set-cookie", cookie)])
}

async fn space_me(State(space): State<Spaced>, headers: HeaderMap) -> Json<Value> {
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let id = token.trim_start_matches("space-token-");
    let spaces = space.spaces.lock().await;
    let name = spaces
        .iter()
        .find(|space| space.id == id)
        .map(|space| space.name.clone())
        .unwrap_or_else(|| "Unknown".to_owned());
    Json(json!({
        "id": id,
        "display_name": name,
        "is_admin": true,
        "role": "owner",
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_handoff_does_not_print_its_code() {
    let spaces = Arc::new(Mutex::new(vec![Space {
        id: Id::new().to_string(),
        address: "work".to_owned(),
        name: "Work".to_owned(),
        status: "active".to_owned(),
    }]));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a host listener");
    let address = listener.local_addr().expect("an address");
    tokio::spawn(
        axum::serve(
            listener,
            host_router(Host {
                spaces,
                // Nothing listens here, so the handoff request fails before
                // the code can be consumed.
                space_base: "http://127.0.0.1:9".to_owned(),
            }),
        )
        .into_future(),
    );

    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let server = format!("http://{address}");
    let login = cli(
        &credential,
        &["login", "--server", &server, "--email", "owner@example.com"],
        None,
    );
    assert!(login.status.success());
    assert!(
        String::from_utf8_lossy(&login.stdout).contains("could not be opened"),
        "{login:?}"
    );

    let opened = cli(&credential, &["space", "use", "work"], None);
    assert!(!opened.status.success());
    let stderr = String::from_utf8_lossy(&opened.stderr);
    assert!(
        !stderr.contains("code="),
        "the handoff code leaked: {stderr}"
    );
    assert!(
        !stderr.contains("__auth"),
        "the handoff URL leaked: {stderr}"
    );
}

#[test]
fn a_localhost_subdomain_is_loopback() {
    assert!(neha_app::computer::test_support::is_loopback_space_url(
        "http://work.localhost:7337"
    ));
    assert!(!neha_app::computer::test_support::is_loopback_space_url(
        "http://work.example.com"
    ));
}

#[test]
fn a_shared_master_key_is_refused_by_a_deployment() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let refused = Command::new(BIN)
        .args([
            "serve",
            "--multi-space",
            "--domain",
            "neha.test",
            "--port",
            "0",
        ])
        .env("NEHA_HOME", directory.path().join("home"))
        .env("NEHA_MASTER_KEY", "shared-key-must-not-span-spaces")
        .output()
        .expect("neha runs");
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("master key per Space"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
}
