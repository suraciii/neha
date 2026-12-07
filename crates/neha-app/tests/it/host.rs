//! The deployment CLI: root sign-in, Space selection, and a target.

use std::future::IntoFuture as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{
    HeaderMap, StatusCode,
    header::{COOKIE, ORIGIN, SET_COOKIE},
};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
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
    owner_email: String,
    created_at: i64,
}

#[derive(Clone)]
struct Account {
    id: String,
    email: String,
    display_name: String,
    is_operator: bool,
    space_quota: u32,
    status: String,
    created_at: i64,
}

#[derive(Clone)]
struct Host {
    spaces: Arc<Mutex<Vec<Space>>>,
    space_base: String,
    origin: String,
    invitations: Arc<Mutex<Vec<Invitation>>>,
    accounts: Arc<Mutex<Vec<Account>>>,
    admin_requests: Arc<Mutex<Vec<String>>>,
    sealed_addresses: Arc<Mutex<Vec<String>>>,
}

#[derive(Clone)]
struct Spaced {
    spaces: Arc<Mutex<Vec<Space>>>,
}

#[derive(Clone)]
struct Invitation {
    id: String,
    token: String,
    quota: u32,
    created_at: i64,
    expires_at: i64,
    used_at: Option<i64>,
    used_by: Option<String>,
}

const CREATED_AT: i64 = 1_764_112_704_000_000;
const EXPIRES_AT: i64 = 4_102_444_800_000_000;
const ACCEPTED_AT: i64 = CREATED_AT + 1_000_000;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deployment_login_lists_and_selects_spaces() {
    let spaces = Arc::new(Mutex::new(vec![Space {
        id: Id::new().to_string(),
        address: "work".to_owned(),
        name: "Work".to_owned(),
        status: "active".to_owned(),
        owner_email: "owner@example.com".to_owned(),
        created_at: CREATED_AT,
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
                origin: format!("http://{host_address}"),
                invitations: Arc::new(Mutex::new(Vec::new())),
                accounts: Arc::new(Mutex::new(Vec::new())),
                admin_requests: Arc::new(Mutex::new(Vec::new())),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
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

    let (standalone, _) = standalone_saved(&credential);
    let logout = cli(&credential, &["space", "logout"], None);
    assert!(logout.status.success());
    assert!(!credential.exists());
    assert!(
        !standalone.exists(),
        "a full sign-out also removes the saved standalone copy"
    );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_login_forgets_only_deployment_derived_spaces() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a host listener");
    let server = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(
        axum::serve(
            listener,
            host_router(Host {
                spaces: Arc::new(Mutex::new(Vec::new())),
                space_base: String::new(),
                origin: server.clone(),
                invitations: Arc::new(Mutex::new(Vec::new())),
                accounts: Arc::new(Mutex::new(Vec::new())),
                admin_requests: Arc::new(Mutex::new(Vec::new())),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .into_future(),
    );
    let directory = tempfile::tempdir().unwrap();
    let credential = directory.path().join("credential.json");
    let (standalone, standalone_bytes) = standalone_saved(&credential);
    let state = credential.with_file_name("credential.json.deployment");
    let spaces = state.join("spaces");
    let mut old: serde_json::Value = serde_json::from_slice(&standalone_bytes).unwrap();
    old["space_id"] = json!("old-deployment");
    std::fs::write(
        spaces.join("old-deployment.json"),
        serde_json::to_vec(&old).unwrap(),
    )
    .unwrap();

    let login = cli(
        &credential,
        &["login", "--server", &server, "--email", "owner@example.com"],
        None,
    );
    assert!(
        login.status.success(),
        "{}",
        String::from_utf8_lossy(&login.stderr)
    );
    assert!(!spaces.join("old-deployment.json").exists());
    assert_eq!(std::fs::read(&standalone).unwrap(), standalone_bytes);
    assert_eq!(std::fs::read(&credential).unwrap(), standalone_bytes);
    assert_eq!(
        std::fs::read_to_string(state.join("current-space")).unwrap(),
        "standalone-saved"
    );
}

/// Saves one standalone pairing in both the legacy file and the saved set.
fn standalone_saved(credential: &Path) -> (PathBuf, Vec<u8>) {
    let state = credential.with_file_name(format!(
        "{}.deployment",
        credential.file_name().unwrap().to_string_lossy()
    ));
    let spaces = state.join("spaces");
    std::fs::create_dir_all(&spaces).unwrap();
    let saved = spaces.join("standalone-saved.json");
    let bytes = serde_json::to_vec(&json!({
        "url": "https://standalone.example",
        "token": "standalone-token",
        "account": {
            "id": Id::new().to_string(),
            "display_name": "Standalone",
            "is_admin": true,
        },
    }))
    .unwrap();
    std::fs::write(&saved, &bytes).unwrap();
    std::fs::write(credential, &bytes).unwrap();
    std::fs::write(state.join("current-space"), "standalone-saved").unwrap();
    (saved, bytes)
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
        .route("/api/host/admin/accounts", get(host_admin_accounts))
        .route(
            "/api/host/admin/accounts/{id}",
            patch(host_set_account_disabled),
        )
        .route("/api/host/admin/spaces", get(host_admin_spaces))
        .route(
            "/api/host/admin/spaces/{id}",
            patch(host_set_space_disabled),
        )
        .route(
            "/api/host/admin/spaces/{id}/restore",
            post(host_restore_space),
        )
        .route(
            "/api/host/admin/spaces/release-address",
            post(host_release_address),
        )
        .route(
            "/api/host/invitations",
            get(host_invitations).post(host_invite),
        )
        .route("/api/host/invitations/accept", post(host_accept))
        .route("/api/host/invitations/{id}", delete(host_revoke))
        .route("/api/host/logout", post(host_logout))
        .with_state(host)
}

async fn host_login(Json(body): Json<Value>) -> impl IntoResponse {
    let member = body["email"].as_str() == Some("member@example.com");
    let cookie = if member {
        "neha_host=member-token"
    } else {
        "neha_host=host-token"
    };
    (
        StatusCode::OK,
        [(
            "set-cookie",
            format!("{cookie}; Path=/; HttpOnly; SameSite=Lax"),
        )],
        Json(json!({
            "id": if member { "member-account".to_owned() } else { Id::new().to_string() },
            "email": if member { "member@example.com" } else { "owner@example.com" },
            "display_name": if member { "Member" } else { "Owner" },
            "is_operator": !member,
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
        owner_email: "owner@example.com".to_owned(),
        created_at: CREATED_AT,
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

async fn host_admin_accounts(State(host): State<Host>, headers: HeaderMap) -> Response {
    host.record_admin_request("GET", "/api/host/admin/accounts")
        .await;
    if !host_operator(&headers) {
        return host_refused();
    }
    let accounts = host.accounts.lock().await;
    Json(json!({
        "accounts": accounts
            .iter()
            .map(admin_account_json)
            .collect::<Vec<_>>(),
    }))
    .into_response()
}

async fn host_set_account_disabled(
    State(host): State<Host>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let path = format!("/api/host/admin/accounts/{id}");
    host.record_admin_request("PATCH", &path).await;
    if !host_admin_write_allowed(&host, &headers) {
        return host_refused();
    }
    if id.parse::<Id>().is_err() {
        return host_not_found("no such Account");
    }
    let mut accounts = host.accounts.lock().await;
    let Some(account) = accounts.iter_mut().find(|account| account.id == id) else {
        return host_not_found("no such Account");
    };
    if account.is_operator {
        return host_refused();
    }
    account.status = if body["disabled"].as_bool().unwrap_or(false) {
        "disabled"
    } else {
        "active"
    }
    .to_owned();
    Json(admin_account_json(account)).into_response()
}

async fn host_admin_spaces(State(host): State<Host>, headers: HeaderMap) -> Response {
    host.record_admin_request("GET", "/api/host/admin/spaces")
        .await;
    if !host_operator(&headers) {
        return host_refused();
    }
    let spaces = host.spaces.lock().await;
    Json(json!({
        "spaces": spaces
            .iter()
            .map(admin_space_json)
            .collect::<Vec<_>>(),
    }))
    .into_response()
}

async fn host_set_space_disabled(
    State(host): State<Host>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let path = format!("/api/host/admin/spaces/{id}");
    host.record_admin_request("PATCH", &path).await;
    if !host_admin_write_allowed(&host, &headers) {
        return host_refused();
    }
    if id.parse::<Id>().is_err() {
        return host_not_found("no such Space");
    }
    let mut spaces = host.spaces.lock().await;
    let Some(space) = spaces.iter_mut().find(|space| space.id == id) else {
        return host_not_found("no such Space");
    };
    if !matches!(space.status.as_str(), "active" | "disabled") {
        return host_refused();
    }
    space.status = if body["disabled"].as_bool().unwrap_or(false) {
        "disabled"
    } else {
        "active"
    }
    .to_owned();
    Json(admin_space_json(space)).into_response()
}

async fn host_restore_space(
    State(host): State<Host>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/api/host/admin/spaces/{id}/restore");
    host.record_admin_request("POST", &path).await;
    if !host_admin_write_allowed(&host, &headers) {
        return host_refused();
    }
    let mut spaces = host.spaces.lock().await;
    let Some(space) = spaces.iter_mut().find(|space| space.id == id) else {
        return host_not_found("no such Space");
    };
    if space.status != "deleted" {
        return host_not_found("no such deleted Space");
    }
    if space.address == "cleanup-failed" {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "code": "conflict",
                "message": "old credentials could not be cleared; the Space is still deleted and can be retried",
            })),
        )
            .into_response();
    }
    space.status = "active".to_owned();
    StatusCode::NO_CONTENT.into_response()
}

async fn host_release_address(
    State(host): State<Host>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record_admin_request("POST", "/api/host/admin/spaces/release-address")
        .await;
    if !host_admin_write_allowed(&host, &headers) {
        return host_refused();
    }
    let address = body["address"].as_str().unwrap_or_default();
    let mut sealed = host.sealed_addresses.lock().await;
    let Some(index) = sealed.iter().position(|sealed| sealed == address) else {
        return host_not_found("no such reserved Space address");
    };
    sealed.remove(index);
    StatusCode::NO_CONTENT.into_response()
}

fn admin_account_json(account: &Account) -> Value {
    json!({
        "id": account.id,
        "email": account.email,
        "display_name": account.display_name,
        "is_operator": account.is_operator,
        "space_quota": account.space_quota,
        "status": account.status,
        "created_at": account.created_at,
    })
}

fn admin_space_json(space: &Space) -> Value {
    json!({
        "id": space.id,
        "address": space.address,
        "name": space.name,
        "owner_email": space.owner_email,
        "status": space.status,
        "created_at": space.created_at,
        "deleted_at": (space.status == "deleted").then_some(CREATED_AT),
    })
}

impl Host {
    async fn record_admin_request(&self, method: &str, path: &str) {
        self.admin_requests
            .lock()
            .await
            .push(format!("{method} {path}"));
    }
}

async fn host_invitations(State(host): State<Host>, headers: HeaderMap) -> Response {
    if !host_authenticated(&headers) {
        return host_refused();
    }
    let invitations = host.invitations.lock().await;
    Json(json!({
        "invitations": invitations
            .iter()
            .map(|invitation| json!({
                "id": invitation.id,
                "quota": invitation.quota,
                "created_by": "operator-account",
                "created_at": invitation.created_at,
                "expires_at": invitation.expires_at,
                "used_at": invitation.used_at,
                "used_by": invitation.used_by,
                "expires": false,
            }))
            .collect::<Vec<_>>(),
    }))
    .into_response()
}

async fn host_invite(
    State(host): State<Host>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !host_write_allowed(&host, &headers) {
        return host_refused();
    }
    let quota = body["quota"]
        .as_u64()
        .and_then(|quota| u32::try_from(quota).ok())
        .unwrap_or(3);
    let mut invitations = host.invitations.lock().await;
    let token = Id::new().to_string();
    let invitation = Invitation {
        id: Id::new().to_string(),
        token: token.clone(),
        quota,
        created_at: CREATED_AT,
        expires_at: EXPIRES_AT,
        used_at: None,
        used_by: None,
    };
    let id = invitation.id.clone();
    invitations.push(invitation);
    Json(json!({
        "url": format!("{}/invite#{}", host.origin, token),
        "invitation": {
            "id": id,
            "quota": quota,
            "created_by": "operator-account",
            "created_at": CREATED_AT,
            "expires_at": EXPIRES_AT,
            "used_at": null,
            "used_by": null,
        },
    }))
    .into_response()
}

async fn host_revoke(
    State(host): State<Host>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !host_write_allowed(&host, &headers) {
        return host_refused();
    }
    let mut invitations = host.invitations.lock().await;
    if let Some(index) = invitations
        .iter()
        .position(|invitation| invitation.id == id)
    {
        invitations.remove(index);
        StatusCode::NO_CONTENT.into_response()
    } else {
        host_refused()
    }
}

async fn host_accept(
    State(host): State<Host>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !host_write_allowed(&host, &headers) {
        return host_refused();
    }
    let token = body["token"].as_str().unwrap_or_default();
    let is_operator =
        headers.get(COOKIE).and_then(|value| value.to_str().ok()) == Some("neha_host=host-token");
    let mut invitations = host.invitations.lock().await;
    let Some(invitation) = invitations
        .iter_mut()
        .find(|invitation| invitation.token == token && invitation.used_at.is_none())
    else {
        return host_refused();
    };
    invitation.used_at = Some(ACCEPTED_AT);
    invitation.used_by = Some("existing-account".to_owned());
    Json(json!({
        "account": {
            "id": "existing-account",
            "email": "member@example.com",
            "display_name": "Member",
            "is_operator": is_operator,
            "space_quota": invitation.quota,
        },
        "consumed": true,
    }))
    .into_response()
}

fn host_authenticated(headers: &HeaderMap) -> bool {
    matches!(
        headers.get(COOKIE).and_then(|value| value.to_str().ok()),
        Some("neha_host=host-token" | "neha_host=member-token")
    )
}

fn host_operator(headers: &HeaderMap) -> bool {
    headers.get(COOKIE).and_then(|value| value.to_str().ok()) == Some("neha_host=host-token")
}

fn host_write_allowed(host: &Host, headers: &HeaderMap) -> bool {
    host_authenticated(headers)
        && headers.get(ORIGIN).and_then(|value| value.to_str().ok()) == Some(host.origin.as_str())
}

fn host_admin_write_allowed(host: &Host, headers: &HeaderMap) -> bool {
    host_operator(headers)
        && headers.get(ORIGIN).and_then(|value| value.to_str().ok()) == Some(host.origin.as_str())
}

fn host_refused() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({"code": "forbidden", "message": "the request is not allowed"})),
    )
        .into_response()
}

fn host_not_found(message: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"code": "not_found", "message": message})),
    )
        .into_response()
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
        owner_email: "owner@example.com".to_owned(),
        created_at: CREATED_AT,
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
                origin: format!("http://{address}"),
                invitations: Arc::new(Mutex::new(Vec::new())),
                accounts: Arc::new(Mutex::new(Vec::new())),
                admin_requests: Arc::new(Mutex::new(Vec::new())),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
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

#[derive(Clone)]
struct PasswordResetHost {
    origin: String,
    requests: Arc<Mutex<Vec<Value>>>,
    request_status: StatusCode,
    reset_status: StatusCode,
}

fn password_reset_router(host: PasswordResetHost) -> Router {
    Router::new()
        .route("/api/host/password/request", post(password_reset_request))
        .route("/api/host/password/reset", post(password_reset))
        .with_state(host)
}

async fn password_reset_server(
    request_status: StatusCode,
    reset_status: StatusCode,
) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a password-reset listener");
    let address = listener.local_addr().expect("an address");
    let origin = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            password_reset_router(PasswordResetHost {
                origin: origin.clone(),
                requests: Arc::clone(&requests),
                request_status,
                reset_status,
            }),
        )
        .into_future(),
    );
    (origin, requests)
}

async fn password_reset_request(
    State(host): State<PasswordResetHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record_password_reset("POST", "/api/host/password/request", &headers, body)
        .await;
    if headers.get(ORIGIN).and_then(|value| value.to_str().ok()) != Some(host.origin.as_str()) {
        return host_refused();
    }
    if !host.request_status.is_success() {
        return (
            host.request_status,
            Json(json!({
                "code": "unavailable",
                "message": "email delivery is not configured",
            })),
        )
            .into_response();
    }
    Json(json!({"sent": true})).into_response()
}

async fn password_reset(
    State(host): State<PasswordResetHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record_password_reset("POST", "/api/host/password/reset", &headers, body)
        .await;
    if headers.get(ORIGIN).and_then(|value| value.to_str().ok()) != Some(host.origin.as_str()) {
        return host_refused();
    }
    if !host.reset_status.is_success() {
        return (
            host.reset_status,
            Json(json!({
                "code": "invalid_argument",
                "message": "the email code is not valid or has expired",
            })),
        )
            .into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}

impl PasswordResetHost {
    async fn record_password_reset(
        &self,
        method: &str,
        path: &str,
        headers: &HeaderMap,
        body: Value,
    ) {
        self.requests.lock().await.push(json!({
            "method": method,
            "path": path,
            "body": body,
            "origin": headers.get(ORIGIN).and_then(|value| value.to_str().ok()),
        }));
    }
}

#[derive(Clone)]
struct EmailVerificationHost {
    origin: String,
    requests: Arc<Mutex<Vec<Value>>>,
    request_status: StatusCode,
    verify_status: StatusCode,
}

fn email_verification_router(host: EmailVerificationHost) -> Router {
    Router::new()
        .route(
            "/api/host/email/verify/request",
            post(email_verification_request),
        )
        .route("/api/host/email/verify", post(email_verification_verify))
        .with_state(host)
}

async fn email_verification_server(
    request_status: StatusCode,
    verify_status: StatusCode,
) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("an email-verification listener");
    let address = listener.local_addr().expect("an address");
    let origin = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            email_verification_router(EmailVerificationHost {
                origin: origin.clone(),
                requests: Arc::clone(&requests),
                request_status,
                verify_status,
            }),
        )
        .into_future(),
    );
    (origin, requests)
}

async fn email_verification_request(
    State(host): State<EmailVerificationHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record_email_verification("POST", "/api/host/email/verify/request", &headers, body)
        .await;
    if !host.write_allowed(&headers) {
        return host_refused();
    }
    if !host.request_status.is_success() {
        return (
            host.request_status,
            Json(json!({
                "code": "unavailable",
                "message": "email delivery is not configured",
            })),
        )
            .into_response();
    }
    Json(json!({"sent": true})).into_response()
}

async fn email_verification_verify(
    State(host): State<EmailVerificationHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record_email_verification("POST", "/api/host/email/verify", &headers, body)
        .await;
    if !host.write_allowed(&headers) {
        return host_refused();
    }
    if !host.verify_status.is_success() {
        return (
            host.verify_status,
            Json(json!({
                "code": "invalid_argument",
                "message": "the email code is not valid or has expired",
            })),
        )
            .into_response();
    }
    Json(json!({
        "id": "owner-account",
        "email": "owner@example.com",
        "email_verified": true,
        "display_name": "Owner",
        "is_operator": true,
        "space_quota": 3,
        "status": "active",
        "created_at": CREATED_AT,
    }))
    .into_response()
}

impl EmailVerificationHost {
    fn write_allowed(&self, headers: &HeaderMap) -> bool {
        host_authenticated(headers)
            && headers.get(ORIGIN).and_then(|value| value.to_str().ok())
                == Some(self.origin.as_str())
    }

    async fn record_email_verification(
        &self,
        method: &str,
        path: &str,
        headers: &HeaderMap,
        body: Value,
    ) {
        self.requests.lock().await.push(json!({
            "method": method,
            "path": path,
            "body": body,
            "origin": headers.get(ORIGIN).and_then(|value| value.to_str().ok()),
            "cookie": headers.get(COOKIE).and_then(|value| value.to_str().ok()),
        }));
    }
}

fn saved_deployment(credential: &Path, server: &str) -> (PathBuf, PathBuf) {
    let state = credential.with_file_name(format!(
        "{}.deployment",
        credential.file_name().unwrap().to_string_lossy()
    ));
    let host = state.join("host.json");
    let spaces = state.join("spaces");
    std::fs::create_dir_all(&spaces).expect("a saved Spaces directory");
    std::fs::write(
        &host,
        serde_json::to_vec(&json!({
            "url": server,
            "token": "host-token",
            "account": {
                "id": "owner-account",
                "email": "owner@example.com",
                "display_name": "Owner",
                "is_operator": true,
                "space_quota": 3,
            },
        }))
        .expect("a saved deployment credential"),
    )
    .expect("write the deployment credential");
    std::fs::write(spaces.join("saved.json"), "{}").expect("a saved Space credential");
    std::fs::write(state.join("current-space"), "saved").expect("the selected Space");
    (host, spaces)
}

fn password_reset_cli_with_input(
    credential: &Path,
    arguments: &[&str],
    input: &str,
) -> std::process::Output {
    let mut child = Command::new(BIN)
        .args(arguments)
        .env("NEHA_CREDENTIAL", credential)
        .env_remove("NEHA_RESET_CODE")
        .env_remove("NEHA_NEW_PASSWORD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the password-reset CLI starts");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write the reset code and password");
    child
        .wait_with_output()
        .expect("the password-reset CLI runs")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_password_reset_uses_the_saved_root_and_clears_sessions() {
    let (server, requests) = password_reset_server(StatusCode::OK, StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let (host, spaces) = saved_deployment(&credential, &server);
    let state = credential.with_file_name("credential.json.deployment");

    let reset = Command::new(BIN)
        .args([
            "password",
            "reset",
            "--email",
            "owner@example.com",
            "--code",
            "123456",
        ])
        .env("NEHA_CREDENTIAL", &credential)
        .env("NEHA_NEW_PASSWORD", "a replacement password")
        .output()
        .expect("the password-reset CLI runs");
    assert!(
        reset.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&reset.stdout),
        String::from_utf8_lossy(&reset.stderr)
    );
    assert_eq!(
        *requests.lock().await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/password/request",
                "body": {"email": "owner@example.com"},
                "origin": server,
            }),
            json!({
                "method": "POST",
                "path": "/api/host/password/reset",
                "body": {
                    "email": "owner@example.com",
                    "code": "123456",
                    "password": "a replacement password",
                },
                "origin": server,
            }),
        ]
    );
    assert!(
        !host.exists(),
        "the revoked deployment session is forgotten"
    );
    assert!(!spaces.exists(), "the revoked Space sessions are forgotten");
    assert!(!state.join("current-space").exists());
    assert!(
        String::from_utf8_lossy(&reset.stdout).contains("to sign in again"),
        "the successful reset says how to sign in"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_password_reset_reports_unconfigured_email_without_forgetting_sessions() {
    let (server, requests) =
        password_reset_server(StatusCode::SERVICE_UNAVAILABLE, StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let (host, spaces) = saved_deployment(&credential, &server);

    let reset = Command::new(BIN)
        .args([
            "password",
            "reset",
            "--email",
            "owner@example.com",
            "--server",
            &server,
        ])
        .env("NEHA_CREDENTIAL", &credential)
        .env_remove("NEHA_RESET_CODE")
        .env_remove("NEHA_NEW_PASSWORD")
        .output()
        .expect("the password-reset CLI runs");
    assert!(!reset.status.success(), "{reset:?}");
    assert!(
        String::from_utf8_lossy(&reset.stderr).contains("email delivery is not configured"),
        "{reset:?}"
    );
    assert_eq!(
        *requests.lock().await,
        vec![json!({
            "method": "POST",
            "path": "/api/host/password/request",
            "body": {"email": "owner@example.com"},
            "origin": server,
        })]
    );
    assert!(
        host.exists(),
        "a failed request keeps the saved deployment session"
    );
    assert!(spaces.join("saved.json").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_password_reset_reads_stdin_and_reports_an_invalid_code() {
    let (server, requests) = password_reset_server(StatusCode::OK, StatusCode::BAD_REQUEST).await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let (host, spaces) = saved_deployment(&credential, &server);

    let reset = password_reset_cli_with_input(
        &credential,
        &[
            "password",
            "reset",
            "--email",
            "owner@example.com",
            "--server",
            &server,
        ],
        "654321\na replacement password\n",
    );
    assert!(!reset.status.success(), "{reset:?}");
    assert!(
        String::from_utf8_lossy(&reset.stderr)
            .contains("the email code is not valid or has expired"),
        "{reset:?}"
    );
    assert_eq!(
        *requests.lock().await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/password/request",
                "body": {"email": "owner@example.com"},
                "origin": server,
            }),
            json!({
                "method": "POST",
                "path": "/api/host/password/reset",
                "body": {
                    "email": "owner@example.com",
                    "code": "654321",
                    "password": "a replacement password",
                },
                "origin": server,
            }),
        ]
    );
    assert!(
        host.exists(),
        "an invalid code keeps the saved deployment session"
    );
    assert!(spaces.join("saved.json").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_email_verification_updates_the_saved_account_and_skips_a_verified_one() {
    let (server, requests) = email_verification_server(StatusCode::OK, StatusCode::OK).await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let (host, spaces) = saved_deployment(&credential, &server);

    let verified = Command::new(BIN)
        .args(["email", "verify", "--code", "123456"])
        .env("NEHA_CREDENTIAL", &credential)
        .env_remove("NEHA_EMAIL_CODE")
        .output()
        .expect("the email-verification CLI runs");
    assert!(
        verified.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&verified.stdout),
        String::from_utf8_lossy(&verified.stderr)
    );
    let stdout = String::from_utf8_lossy(&verified.stdout);
    assert!(
        stdout.contains("Sent a verification code to owner@example.com."),
        "{stdout}"
    );
    assert!(stdout.contains("Verified owner@example.com."), "{stdout}");
    assert_eq!(
        *requests.lock().await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/email/verify/request",
                "body": {},
                "origin": server,
                "cookie": "neha_host=host-token",
            }),
            json!({
                "method": "POST",
                "path": "/api/host/email/verify",
                "body": {"code": "123456"},
                "origin": server,
                "cookie": "neha_host=host-token",
            }),
        ]
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&host).expect("the saved deployment credential"))
            .expect("the saved deployment JSON");
    assert_eq!(saved["account"]["email_verified"], json!(true));
    assert_eq!(saved["account"]["id"], json!("owner-account"));
    assert_eq!(saved["account"]["email"], json!("owner@example.com"));
    assert_eq!(saved["url"], json!(server));
    assert_eq!(saved["token"], json!("host-token"));
    assert!(spaces.join("saved.json").exists());

    let already = cli(&credential, &["email", "verify"], None);
    assert!(already.status.success(), "{already:?}");
    assert!(
        String::from_utf8_lossy(&already.stdout).contains("already verified"),
        "{already:?}"
    );
    assert_eq!(
        requests.lock().await.len(),
        2,
        "an already verified Account sends no request"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_email_verification_reads_the_environment_code() {
    let (server, requests) = email_verification_server(StatusCode::OK, StatusCode::OK).await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let (host, _) = saved_deployment(&credential, &server);

    let verified = Command::new(BIN)
        .args(["email", "verify"])
        .env("NEHA_CREDENTIAL", &credential)
        .env("NEHA_EMAIL_CODE", "654321")
        .output()
        .expect("the email-verification CLI runs");
    assert!(verified.status.success(), "{verified:?}");
    assert_eq!(
        *requests.lock().await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/email/verify/request",
                "body": {},
                "origin": server,
                "cookie": "neha_host=host-token",
            }),
            json!({
                "method": "POST",
                "path": "/api/host/email/verify",
                "body": {"code": "654321"},
                "origin": server,
                "cookie": "neha_host=host-token",
            }),
        ]
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&host).expect("the saved deployment credential"))
            .expect("the saved deployment JSON");
    assert_eq!(saved["account"]["email_verified"], json!(true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_email_verification_reports_an_unconfigured_mailer_unchanged() {
    let (server, requests) =
        email_verification_server(StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK).await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let (host, spaces) = saved_deployment(&credential, &server);
    let before = std::fs::read(&host).expect("the saved deployment credential");

    let refused = Command::new(BIN)
        .args(["email", "verify", "--code", "123456"])
        .env("NEHA_CREDENTIAL", &credential)
        .env_remove("NEHA_EMAIL_CODE")
        .output()
        .expect("the email-verification CLI runs");
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr)
            .contains("the deployment refused (unavailable): email delivery is not configured"),
        "{refused:?}"
    );
    assert_eq!(
        *requests.lock().await,
        vec![json!({
            "method": "POST",
            "path": "/api/host/email/verify/request",
            "body": {},
            "origin": server,
            "cookie": "neha_host=host-token",
        })]
    );
    assert_eq!(
        std::fs::read(&host).expect("the saved deployment credential"),
        before,
        "a failed request leaves the saved deployment credential unchanged"
    );
    assert!(spaces.join("saved.json").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_email_verification_requires_a_saved_deployment() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    std::fs::write(&credential, b"{}").expect("a non-deployment credential");

    let refused = cli(&credential, &["email", "verify", "--code", "123456"], None);
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not signed in to a deployment"), "{stderr}");
    assert!(stderr.contains("neha login --email"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operators_create_list_revoke_and_accept_account_invitations() {
    let expired = Invitation {
        id: Id::new().to_string(),
        token: "expired-token".to_owned(),
        quota: 2,
        created_at: 1,
        expires_at: 2,
        used_at: None,
        used_by: None,
    };
    let invitations = Arc::new(Mutex::new(vec![expired.clone()]));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a host listener");
    let address = listener.local_addr().expect("an address");
    let server = format!("http://{address}");
    tokio::spawn(
        axum::serve(
            listener,
            host_router(Host {
                spaces: Arc::new(Mutex::new(Vec::new())),
                space_base: "http://127.0.0.1:9".to_owned(),
                origin: server.clone(),
                invitations: Arc::clone(&invitations),
                accounts: Arc::new(Mutex::new(Vec::new())),
                admin_requests: Arc::new(Mutex::new(Vec::new())),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .into_future(),
    );

    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let login = cli(
        &credential,
        &["login", "--server", &server, "--email", "owner@example.com"],
        None,
    );
    assert!(login.status.success(), "{login:?}");

    let invited = cli(&credential, &["operator", "invite", "--quota", "6"], None);
    assert!(invited.status.success(), "{invited:?}");
    let stdout = String::from_utf8_lossy(&invited.stdout);
    assert!(stdout.contains("Quota: 6"), "{stdout}");
    let created = latest_invitation(&invitations).await;
    assert!(
        stdout.contains(&format!("/invite#{}", created.token)),
        "{stdout}"
    );

    let listed = cli(&credential, &["operator", "invitations"], None);
    assert!(listed.status.success(), "{listed:?}");
    let stdout = String::from_utf8_lossy(&listed.stdout);
    let created_row = stdout
        .lines()
        .find(|line| line.starts_with(&created.id))
        .expect("the created invitation is listed by its full id");
    let fields: Vec<_> = created_row.split_whitespace().collect();
    assert_eq!(fields[0], created.id);
    assert_eq!(fields[1], "6");
    assert_eq!(fields[2], "pending");
    assert!(
        stdout.lines().any(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            fields.first() == Some(&expired.id.as_str()) && fields.get(2) == Some(&"expired")
        }),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            &neha::time::Timestamp::from_microseconds(CREATED_AT)
                .unwrap()
                .to_string()
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            &neha::time::Timestamp::from_microseconds(EXPIRES_AT)
                .unwrap()
                .to_string()
        ),
        "{stdout}"
    );

    let revoked = cli(&credential, &["operator", "revoke", &created.id], None);
    assert!(revoked.status.success(), "{revoked:?}");
    let listed = cli(&credential, &["operator", "invitations"], None);
    assert!(listed.status.success(), "{listed:?}");
    assert!(!String::from_utf8_lossy(&listed.stdout).contains(&created.id));

    let invited = cli(&credential, &["operator", "invite"], None);
    assert!(invited.status.success(), "{invited:?}");
    let stdout = String::from_utf8_lossy(&invited.stdout);
    assert!(stdout.contains("Quota: 3"), "{stdout}");
    let accepted_invitation = latest_invitation(&invitations).await;
    let link = format!("{}/invite#{}", server, accepted_invitation.token);
    let accepted = cli(&credential, &["operator", "accept", &link], None);
    assert!(accepted.status.success(), "{accepted:?}");
    assert!(
        String::from_utf8_lossy(&accepted.stdout).contains("New Space quota: 3"),
        "{accepted:?}"
    );

    let invited = cli(&credential, &["operator", "invite", "--quota", "7"], None);
    assert!(invited.status.success(), "{invited:?}");
    let token_invitation = latest_invitation(&invitations).await;
    let accepted = cli(
        &credential,
        &["operator", "accept", &token_invitation.token],
        None,
    );
    assert!(accepted.status.success(), "{accepted:?}");
    assert!(
        String::from_utf8_lossy(&accepted.stdout).contains("New Space quota: 7"),
        "{accepted:?}"
    );

    let listed = cli(&credential, &["operator", "invitations"], None);
    assert!(listed.status.success(), "{listed:?}");
    let stdout = String::from_utf8_lossy(&listed.stdout);
    for invitation in [accepted_invitation, token_invitation] {
        assert!(
            stdout.lines().any(|line| {
                let fields: Vec<_> = line.split_whitespace().collect();
                fields.first() == Some(&invitation.id.as_str()) && fields.get(2) == Some(&"used")
            }),
            "{stdout}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operator_management_is_operator_only_but_a_member_can_accept() {
    let invitations = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a host listener");
    let address = listener.local_addr().expect("an address");
    let server = format!("http://{address}");
    tokio::spawn(
        axum::serve(
            listener,
            host_router(Host {
                spaces: Arc::new(Mutex::new(Vec::new())),
                space_base: "http://127.0.0.1:9".to_owned(),
                origin: server.clone(),
                invitations: Arc::clone(&invitations),
                accounts: Arc::new(Mutex::new(Vec::new())),
                admin_requests: Arc::new(Mutex::new(Vec::new())),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .into_future(),
    );

    let owner_directory = tempfile::tempdir().expect("an owner directory");
    let owner = owner_directory.path().join("credential.json");
    let login = cli(
        &owner,
        &["login", "--server", &server, "--email", "owner@example.com"],
        None,
    );
    assert!(login.status.success(), "{login:?}");
    let invited = cli(&owner, &["operator", "invite", "--quota", "8"], None);
    assert!(invited.status.success(), "{invited:?}");
    let invitation = latest_invitation(&invitations).await;

    let member_directory = tempfile::tempdir().expect("a member directory");
    let member = member_directory.path().join("credential.json");
    let login = cli(
        &member,
        &[
            "login",
            "--server",
            &server,
            "--email",
            "member@example.com",
        ],
        None,
    );
    assert!(login.status.success(), "{login:?}");

    let unknown_id = Id::new().to_string();
    for arguments in [
        vec!["operator", "invite"],
        vec!["operator", "invitations"],
        vec!["operator", "revoke", invitation.id.as_str()],
        vec!["operator", "accounts"],
        vec!["operator", "spaces"],
        vec!["operator", "account", "disable", unknown_id.as_str()],
        vec!["operator", "account", "resume", "member@example.com"],
        vec!["operator", "space", "disable", "work"],
        vec!["operator", "space", "resume", unknown_id.as_str()],
        vec!["operator", "space", "restore", "work"],
        vec!["operator", "address", "release", "work"],
    ] {
        let refused = cli(&member, &arguments, None);
        assert!(!refused.status.success(), "{refused:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("only an Operator"),
            "{refused:?}"
        );
    }
    assert_eq!(invitations.lock().await.len(), 1);

    let link = format!("{}/invite#{}", server, invitation.token);
    let accepted = cli(&member, &["operator", "accept", &link], None);
    assert!(accepted.status.success(), "{accepted:?}");
    assert!(
        String::from_utf8_lossy(&accepted.stdout).contains("New Space quota: 8"),
        "{accepted:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operators_list_and_freeze_accounts_and_spaces() {
    let member = Account {
        id: Id::new().to_string(),
        email: "member@example.com".to_owned(),
        display_name: "Member".to_owned(),
        is_operator: false,
        space_quota: 3,
        status: "active".to_owned(),
        created_at: CREATED_AT,
    };
    let frozen = Account {
        id: Id::new().to_string(),
        email: "frozen@example.com".to_owned(),
        display_name: "Frozen".to_owned(),
        is_operator: false,
        space_quota: 2,
        status: "disabled".to_owned(),
        created_at: CREATED_AT,
    };
    let accounts = Arc::new(Mutex::new(vec![
        Account {
            id: Id::new().to_string(),
            email: "owner@example.com".to_owned(),
            display_name: "Owner".to_owned(),
            is_operator: true,
            space_quota: 10,
            status: "active".to_owned(),
            created_at: CREATED_AT,
        },
        member.clone(),
        frozen.clone(),
    ]));
    let work = Space {
        id: Id::new().to_string(),
        address: "work".to_owned(),
        name: "Work".to_owned(),
        status: "active".to_owned(),
        owner_email: "member@example.com".to_owned(),
        created_at: CREATED_AT,
    };
    let archive = Space {
        id: Id::new().to_string(),
        address: "archive".to_owned(),
        name: "Archive".to_owned(),
        status: "disabled".to_owned(),
        owner_email: "frozen@example.com".to_owned(),
        created_at: CREATED_AT,
    };
    let cleanup_failed = Space {
        id: Id::new().to_string(),
        address: "cleanup-failed".to_owned(),
        name: "Cleanup-Failed".to_owned(),
        status: "deleted".to_owned(),
        owner_email: "member@example.com".to_owned(),
        created_at: CREATED_AT,
    };
    let spaces = Arc::new(Mutex::new(vec![
        work.clone(),
        archive.clone(),
        cleanup_failed.clone(),
    ]));
    let admin_requests = Arc::new(Mutex::new(Vec::new()));
    let sealed_addresses = Arc::new(Mutex::new(vec!["old-address".to_owned()]));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a host listener");
    let address = listener.local_addr().expect("an address");
    let server = format!("http://{address}");
    tokio::spawn(
        axum::serve(
            listener,
            host_router(Host {
                spaces: Arc::clone(&spaces),
                space_base: "http://127.0.0.1:9".to_owned(),
                origin: server.clone(),
                invitations: Arc::new(Mutex::new(Vec::new())),
                accounts: Arc::clone(&accounts),
                admin_requests: Arc::clone(&admin_requests),
                sealed_addresses: Arc::clone(&sealed_addresses),
            }),
        )
        .into_future(),
    );

    let directory = tempfile::tempdir().expect("an operator directory");
    let credential = directory.path().join("credential.json");
    let login = cli(
        &credential,
        &["login", "--server", &server, "--email", "owner@example.com"],
        None,
    );
    assert!(login.status.success(), "{login:?}");

    let listed = cli(&credential, &["operator", "accounts"], None);
    assert!(listed.status.success(), "{listed:?}");
    let stdout = String::from_utf8_lossy(&listed.stdout);
    let member_row = listed_row(&stdout, &member.id);
    let fields: Vec<_> = member_row.split_whitespace().collect();
    assert_eq!(
        fields,
        vec![
            member.id.as_str(),
            member.email.as_str(),
            member.display_name.as_str(),
            "member",
            "active",
            "3",
        ]
    );
    let frozen_row = listed_row(&stdout, &frozen.id);
    assert_eq!(frozen_row.split_whitespace().nth(4), Some("disabled"));
    assert!(
        stdout
            .lines()
            .any(|line| line.split_whitespace().nth(3) == Some("operator")),
        "{stdout}"
    );

    let listed = cli(&credential, &["operator", "spaces"], None);
    assert!(listed.status.success(), "{listed:?}");
    let stdout = String::from_utf8_lossy(&listed.stdout);
    let work_row = listed_row(&stdout, &work.id);
    assert_eq!(
        work_row.split_whitespace().collect::<Vec<_>>(),
        vec![
            work.id.as_str(),
            work.address.as_str(),
            work.name.as_str(),
            work.owner_email.as_str(),
            "active",
        ]
    );
    let deleted_fields: Vec<_> = listed_row(&stdout, &cleanup_failed.id)
        .split_whitespace()
        .collect();
    assert_eq!(deleted_fields[4], "deleted");
    assert!(deleted_fields.get(5).is_some_and(|value| !value.is_empty()));
    assert_eq!(
        listed_row(&stdout, &archive.id).split_whitespace().nth(4),
        Some("disabled")
    );

    take_admin_requests(&admin_requests).await;
    let disabled = cli(
        &credential,
        &["operator", "account", "disable", &member.id],
        None,
    );
    assert!(disabled.status.success(), "{disabled:?}");
    assert!(
        String::from_utf8_lossy(&disabled.stdout).contains("Disabled Account member@example.com"),
        "{disabled:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec![format!("PATCH /api/host/admin/accounts/{}", member.id)]
    );
    let listed = cli(&credential, &["operator", "accounts"], None);
    assert!(listed.status.success(), "{listed:?}");
    assert_eq!(
        listed_row(&String::from_utf8_lossy(&listed.stdout), &member.id)
            .split_whitespace()
            .nth(4),
        Some("disabled")
    );

    take_admin_requests(&admin_requests).await;
    let resumed = cli(
        &credential,
        &["operator", "account", "resume", &member.email],
        None,
    );
    assert!(resumed.status.success(), "{resumed:?}");
    assert!(
        String::from_utf8_lossy(&resumed.stdout).contains("Resumed Account member@example.com"),
        "{resumed:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec![
            "GET /api/host/admin/accounts".to_owned(),
            format!("PATCH /api/host/admin/accounts/{}", member.id),
        ]
    );

    take_admin_requests(&admin_requests).await;
    let unknown = cli(
        &credential,
        &["operator", "account", "disable", "missing@example.com"],
        None,
    );
    assert!(!unknown.status.success(), "{unknown:?}");
    assert!(
        String::from_utf8_lossy(&unknown.stderr)
            .contains("no Account with identifier missing@example.com"),
        "{unknown:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec!["GET /api/host/admin/accounts".to_owned()]
    );

    let unknown_id = Id::new().to_string();
    let unknown = cli(
        &credential,
        &["operator", "account", "disable", &unknown_id],
        None,
    );
    assert!(!unknown.status.success(), "{unknown:?}");
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("no such Account"),
        "{unknown:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec![format!("PATCH /api/host/admin/accounts/{unknown_id}")]
    );

    take_admin_requests(&admin_requests).await;
    let disabled = cli(
        &credential,
        &["operator", "space", "disable", &work.address],
        None,
    );
    assert!(disabled.status.success(), "{disabled:?}");
    assert!(
        String::from_utf8_lossy(&disabled.stdout).contains("Disabled Space work"),
        "{disabled:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec![
            "GET /api/host/admin/spaces".to_owned(),
            format!("PATCH /api/host/admin/spaces/{}", work.id),
        ]
    );
    let listed = cli(&credential, &["operator", "spaces"], None);
    assert!(listed.status.success(), "{listed:?}");
    assert_eq!(
        listed_row(&String::from_utf8_lossy(&listed.stdout), &work.id)
            .split_whitespace()
            .nth(4),
        Some("disabled")
    );

    take_admin_requests(&admin_requests).await;
    let resumed = cli(
        &credential,
        &["operator", "space", "resume", &work.id],
        None,
    );
    assert!(resumed.status.success(), "{resumed:?}");
    assert!(
        String::from_utf8_lossy(&resumed.stdout).contains("Resumed Space work"),
        "{resumed:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec![
            "GET /api/host/admin/spaces".to_owned(),
            format!("PATCH /api/host/admin/spaces/{}", work.id),
        ]
    );

    take_admin_requests(&admin_requests).await;
    let unknown = cli(
        &credential,
        &["operator", "space", "disable", "missing"],
        None,
    );
    assert!(!unknown.status.success(), "{unknown:?}");
    assert!(
        String::from_utf8_lossy(&unknown.stderr)
            .contains("no Space with address or identifier missing"),
        "{unknown:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec!["GET /api/host/admin/spaces".to_owned()]
    );

    let unknown = cli(
        &credential,
        &["operator", "space", "disable", &unknown_id],
        None,
    );
    assert!(!unknown.status.success(), "{unknown:?}");
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("no such Space"),
        "{unknown:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec![
            "GET /api/host/admin/spaces".to_owned(),
            format!("PATCH /api/host/admin/spaces/{unknown_id}"),
        ]
    );

    let help = cli(
        &credential,
        &["operator", "space", "restore", "--help"],
        None,
    );
    assert!(help.status.success(), "{help:?}");
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(
        help.contains("7 days") && help.contains("credentials"),
        "{help}"
    );

    take_admin_requests(&admin_requests).await;
    let cleanup_failed = cli(
        &credential,
        &["operator", "space", "restore", &cleanup_failed.id],
        None,
    );
    assert!(!cleanup_failed.status.success(), "{cleanup_failed:?}");
    assert!(
        String::from_utf8_lossy(&cleanup_failed.stderr)
            .contains("still deleted and can be retried"),
        "{cleanup_failed:?}"
    );

    take_admin_requests(&admin_requests).await;
    let active = cli(
        &credential,
        &["operator", "space", "restore", &work.id],
        None,
    );
    assert!(!active.status.success(), "{active:?}");
    assert!(
        String::from_utf8_lossy(&active.stderr).contains("no such deleted Space"),
        "{active:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec![
            "GET /api/host/admin/spaces".to_owned(),
            format!("POST /api/host/admin/spaces/{}/restore", work.id),
        ]
    );

    spaces
        .lock()
        .await
        .iter_mut()
        .find(|space| space.id == work.id)
        .expect("Work")
        .status = "deleted".to_owned();
    take_admin_requests(&admin_requests).await;
    let restored = cli(
        &credential,
        &["operator", "space", "restore", &work.address],
        None,
    );
    assert!(restored.status.success(), "{restored:?}");
    let stdout = String::from_utf8_lossy(&restored.stdout);
    assert!(stdout.contains("Restored Space") && stdout.contains("Old credentials remain invalid"));
    assert!(
        !stdout.contains("host-token") && !stdout.contains("space-token"),
        "{stdout}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec![
            "GET /api/host/admin/spaces".to_owned(),
            format!("POST /api/host/admin/spaces/{}/restore", work.id),
        ]
    );

    let released = cli(
        &credential,
        &["operator", "address", "release", "old-address"],
        None,
    );
    assert!(released.status.success(), "{released:?}");
    assert!(String::from_utf8_lossy(&released.stdout).contains("Released address old-address"));
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec!["POST /api/host/admin/spaces/release-address".to_owned()]
    );
    let missing = cli(
        &credential,
        &["operator", "address", "release", "missing"],
        None,
    );
    assert!(!missing.status.success(), "{missing:?}");
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("no such reserved Space address"),
        "{missing:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_routes_require_an_operator_cookie_and_writes_require_origin() {
    let account = Account {
        id: Id::new().to_string(),
        email: "member@example.com".to_owned(),
        display_name: "Member".to_owned(),
        is_operator: false,
        space_quota: 3,
        status: "active".to_owned(),
        created_at: CREATED_AT,
    };
    let space = Space {
        id: Id::new().to_string(),
        address: "work".to_owned(),
        name: "Work".to_owned(),
        status: "active".to_owned(),
        owner_email: account.email.clone(),
        created_at: CREATED_AT,
    };
    let accounts = Arc::new(Mutex::new(vec![account.clone()]));
    let spaces = Arc::new(Mutex::new(vec![space.clone()]));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a host listener");
    let address = listener.local_addr().expect("an address");
    let server = format!("http://{address}");
    tokio::spawn(
        axum::serve(
            listener,
            host_router(Host {
                spaces: Arc::clone(&spaces),
                space_base: "http://127.0.0.1:9".to_owned(),
                origin: server.clone(),
                invitations: Arc::new(Mutex::new(Vec::new())),
                accounts: Arc::clone(&accounts),
                admin_requests: Arc::new(Mutex::new(Vec::new())),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .into_future(),
    );

    let client = reqwest::Client::new();
    for path in [
        "/api/host/admin/accounts".to_owned(),
        "/api/host/admin/spaces".to_owned(),
    ] {
        let anonymous = client
            .get(format!("{server}{path}"))
            .send()
            .await
            .expect("the anonymous request runs");
        assert_eq!(anonymous.status(), StatusCode::FORBIDDEN);
        let member = client
            .get(format!("{server}{path}"))
            .header(COOKIE, "neha_host=member-token")
            .send()
            .await
            .expect("the member request runs");
        assert_eq!(member.status(), StatusCode::FORBIDDEN);
    }

    for (path, cookie, origin) in [
        (
            format!("/api/host/admin/accounts/{}", account.id),
            "neha_host=host-token",
            None,
        ),
        (
            format!("/api/host/admin/accounts/{}", account.id),
            "neha_host=host-token",
            Some("http://other.example"),
        ),
        (
            format!("/api/host/admin/accounts/{}", account.id),
            "neha_host=member-token",
            Some(server.as_str()),
        ),
        (
            format!("/api/host/admin/accounts/{}", account.id),
            "neha_host=wrong-token",
            Some(server.as_str()),
        ),
        (
            format!("/api/host/admin/spaces/{}", space.id),
            "neha_host=host-token",
            None,
        ),
        (
            format!("/api/host/admin/spaces/{}", space.id),
            "neha_host=host-token",
            Some("http://other.example"),
        ),
        (
            format!("/api/host/admin/spaces/{}", space.id),
            "neha_host=member-token",
            Some(server.as_str()),
        ),
    ] {
        let mut request = client
            .patch(format!("{server}{path}"))
            .header(COOKIE, cookie)
            .json(&json!({"disabled": true}));
        if let Some(origin) = origin {
            request = request.header(ORIGIN, origin);
        }
        let refused = request.send().await.expect("the write request runs");
        assert_eq!(refused.status(), StatusCode::FORBIDDEN, "{path}");
    }

    // Reads need the Operator cookie, not a matching Origin.
    for path in [
        "/api/host/admin/accounts".to_owned(),
        "/api/host/admin/spaces".to_owned(),
    ] {
        let response = client
            .get(format!("{server}{path}"))
            .header(COOKIE, "neha_host=host-token")
            .header(ORIGIN, "http://other.example")
            .send()
            .await
            .expect("the Operator read runs");
        assert!(response.status().is_success(), "{path}");
        let body: Value = response.json().await.expect("a directory answer");
        let records = body
            .as_object()
            .and_then(|body| body.values().next())
            .and_then(Value::as_array)
            .expect("the directory list");
        assert_eq!(records.len(), 1, "{path}");
        assert_eq!(records[0]["status"], json!("active"));
    }
    assert_eq!(accounts.lock().await[0].status, "active");
    assert_eq!(spaces.lock().await[0].status, "active");
}

async fn latest_invitation(invitations: &Arc<Mutex<Vec<Invitation>>>) -> Invitation {
    invitations
        .lock()
        .await
        .last()
        .expect("an invitation")
        .clone()
}

fn listed_row<'a>(stdout: &'a str, id: &str) -> &'a str {
    stdout
        .lines()
        .find(|line| line.split_whitespace().next() == Some(id))
        .unwrap_or_else(|| panic!("{id} is not listed in:\n{stdout}"))
}

async fn take_admin_requests(requests: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    std::mem::take(&mut *requests.lock().await)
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

#[derive(Clone)]
struct SpaceInvitationHost {
    origin: String,
    space_id: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

async fn space_invitation_server() -> (String, String, Arc<Mutex<Vec<Value>>>) {
    let space_id = Id::new().to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Space-invitation listener");
    let address = listener.local_addr().expect("an address");
    let origin = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            space_invitation_router(SpaceInvitationHost {
                origin: origin.clone(),
                space_id: space_id.clone(),
                requests: Arc::clone(&requests),
            }),
        )
        .into_future(),
    );
    (origin, space_id, requests)
}

fn space_invitation_router(host: SpaceInvitationHost) -> Router {
    Router::new()
        .route("/api/host/spaces", get(space_invitation_spaces))
        .route(
            "/api/host/spaces/{id}/invitations",
            post(space_invitation_create),
        )
        .route(
            "/api/host/space-invitations/lookup",
            post(space_invitation_lookup),
        )
        .route(
            "/api/host/space-invitations/accept",
            post(space_invitation_accept),
        )
        .route("/__auth", get(space_invitation_handoff))
        .with_state(host)
}

async fn space_invitation_spaces(
    State(host): State<SpaceInvitationHost>,
    headers: HeaderMap,
) -> Json<Value> {
    host.record("GET", "/api/host/spaces", &headers, Value::Null)
        .await;
    Json(json!({
        "spaces": [{
            "id": host.space_id,
            "address": "shared",
            "name": "Shared Work",
            "owner_account_id": "owner-account",
            "status": "active",
            "created_at": CREATED_AT,
        }],
    }))
}

async fn space_invitation_create(
    State(host): State<SpaceInvitationHost>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record(
        "POST",
        &format!("/api/host/spaces/{id}/invitations"),
        &headers,
        body,
    )
    .await;
    if headers.get(COOKIE).and_then(|value| value.to_str().ok()) != Some("neha_host=owner-token")
        || headers.get(ORIGIN).and_then(|value| value.to_str().ok()) != Some(host.origin.as_str())
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "code": "forbidden",
                "message": "only the Space Owner can create invitations",
            })),
        )
            .into_response();
    }
    if id != host.space_id {
        return host_not_found("no such Space");
    }
    Json(json!({
        "url": format!("{}/space-invite#space-token", host.origin),
        "invitation": {
            "id": Id::new().to_string(),
            "space_id": host.space_id,
            "created_by": "owner-account",
            "created_at": CREATED_AT,
            "expires_at": EXPIRES_AT,
            "used_at": null,
            "used_by": null,
        },
    }))
    .into_response()
}

async fn space_invitation_lookup(
    State(host): State<SpaceInvitationHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record(
        "POST",
        "/api/host/space-invitations/lookup",
        &headers,
        body.clone(),
    )
    .await;
    if !matches!(
        body["token"].as_str(),
        Some("space-token" | "conflict-token")
    ) {
        return host_not_found("the Space invitation is not valid or has expired");
    }
    Json(json!({
        "space_name": "Shared Work",
        "space_address": "shared",
        "inviter": "Owner",
        "role": "member",
    }))
    .into_response()
}

async fn space_invitation_accept(
    State(host): State<SpaceInvitationHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record(
        "POST",
        "/api/host/space-invitations/accept",
        &headers,
        body.clone(),
    )
    .await;
    if !host_authenticated(&headers)
        || headers.get(ORIGIN).and_then(|value| value.to_str().ok()) != Some(host.origin.as_str())
    {
        return host_refused();
    }
    let token = body["token"].as_str().unwrap_or_default();
    if !matches!(token, "space-token" | "conflict-token") {
        return host_not_found("the Space invitation is not valid or has expired");
    }
    if token == "conflict-token" && body["display_name"].as_str().is_none() {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "code": "name_taken",
                "message": "choose another name for this Space",
            })),
        )
            .into_response();
    }
    Json(json!({
        "url": format!("{}/__auth?code=handoff-code", host.origin),
    }))
    .into_response()
}

async fn space_invitation_handoff(
    State(host): State<SpaceInvitationHost>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> StatusCode {
    host.record(
        "GET",
        &format!("/__auth?{}", query.get("code").cloned().unwrap_or_default()),
        &HeaderMap::new(),
        Value::Null,
    )
    .await;
    StatusCode::NO_CONTENT
}

impl SpaceInvitationHost {
    async fn record(&self, method: &str, path: &str, headers: &HeaderMap, body: Value) {
        self.requests.lock().await.push(json!({
            "method": method,
            "path": path,
            "body": body,
            "origin": headers.get(ORIGIN).and_then(|value| value.to_str().ok()),
            "cookie": headers.get(COOKIE).and_then(|value| value.to_str().ok()),
        }));
    }
}

fn saved_deployment_with_token(
    credential: &Path,
    server: &str,
    token: &str,
    is_operator: bool,
) -> PathBuf {
    let (host, _) = saved_deployment(credential, server);
    let mut saved: Value =
        serde_json::from_slice(&std::fs::read(&host).expect("the saved deployment credential"))
            .expect("the saved deployment JSON");
    saved["token"] = json!(token);
    saved["account"]["id"] = json!(if is_operator {
        "owner-account"
    } else {
        "member-account"
    });
    saved["account"]["is_operator"] = json!(is_operator);
    saved["account"]["email"] = json!(if is_operator {
        "owner@example.com"
    } else {
        "member@example.com"
    });
    saved["account"]["display_name"] = json!(if is_operator { "Owner" } else { "Member" });
    std::fs::write(
        &host,
        serde_json::to_vec(&saved).expect("the deployment credential JSON"),
    )
    .expect("write the deployment credential");
    host
}

async fn take_space_invitation_requests(requests: &Arc<Mutex<Vec<Value>>>) -> Vec<Value> {
    std::mem::take(&mut *requests.lock().await)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_invitation_cli_invites_looks_up_and_accepts_without_opening_the_space() {
    let (server, space_id, requests) = space_invitation_server().await;
    let directory = tempfile::tempdir().expect("an owner directory");
    let owner = directory.path().join("owner.json");
    saved_deployment_with_token(&owner, &server, "owner-token", true);
    let member_directory = tempfile::tempdir().expect("a member directory");
    let member = member_directory.path().join("member.json");
    saved_deployment_with_token(&member, &server, "member-token", false);

    let invited = cli(&owner, &["space", "invite", &space_id], None);
    assert!(
        invited.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&invited.stdout),
        String::from_utf8_lossy(&invited.stderr)
    );
    let link = format!("{server}/space-invite#space-token");
    let stdout = String::from_utf8_lossy(&invited.stdout);
    assert!(
        stdout.contains(&format!("Space invitation: {link}")),
        "{stdout}"
    );
    assert!(stdout.contains("shown only once"), "{stdout}");
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![
            json!({
                "method": "GET",
                "path": "/api/host/spaces",
                "body": null,
                "origin": null,
                "cookie": "neha_host=owner-token",
            }),
            json!({
                "method": "POST",
                "path": format!("/api/host/spaces/{space_id}/invitations"),
                "body": {},
                "origin": server,
                "cookie": "neha_host=owner-token",
            }),
        ]
    );

    let accepted = cli(&member, &["space", "accept", &link], None);
    assert!(
        accepted.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&accepted.stdout),
        String::from_utf8_lossy(&accepted.stderr)
    );
    let stdout = String::from_utf8_lossy(&accepted.stdout);
    assert!(stdout.contains("Space: Shared Work (shared)"), "{stdout}");
    assert!(stdout.contains("Inviter: Owner"), "{stdout}");
    assert!(stdout.contains("Role: member"), "{stdout}");
    assert!(
        stdout.contains(&format!("Open {server} and choose Open for")),
        "{stdout}"
    );
    assert!(!stdout.contains("__auth?code"), "{stdout}");
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/lookup",
                "body": {"token": "space-token"},
                "origin": null,
                "cookie": "neha_host=member-token",
            }),
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/accept",
                "body": {"token": "space-token"},
                "origin": server,
                "cookie": "neha_host=member-token",
            }),
        ],
        "accept prints the handoff without fetching it"
    );

    let raw = cli(&member, &["space", "accept", "space-token"], None);
    assert!(raw.status.success(), "{raw:?}");
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/lookup",
                "body": {"token": "space-token"},
                "origin": null,
                "cookie": "neha_host=member-token",
            }),
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/accept",
                "body": {"token": "space-token"},
                "origin": server,
                "cookie": "neha_host=member-token",
            }),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_invitation_cli_handles_name_conflicts_and_validates_local_names() {
    let (server, _, requests) = space_invitation_server().await;
    let directory = tempfile::tempdir().expect("a member directory");
    let member = directory.path().join("member.json");
    saved_deployment_with_token(&member, &server, "member-token", false);

    let conflict = cli(&member, &["space", "accept", "conflict-token"], None);
    assert!(!conflict.status.success(), "{conflict:?}");
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        stderr.contains("this Space already has a Member with that name; retry with --name"),
        "{stderr}"
    );
    let stdout = String::from_utf8_lossy(&conflict.stdout);
    assert!(!stdout.contains("Accepted."), "{stdout}");
    assert!(!stdout.contains("Open this invitation page"), "{stdout}");
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/lookup",
                "body": {"token": "conflict-token"},
                "origin": null,
                "cookie": "neha_host=member-token",
            }),
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/accept",
                "body": {"token": "conflict-token"},
                "origin": server,
                "cookie": "neha_host=member-token",
            }),
        ]
    );

    let longest = "x".repeat(64);
    for (argument, expected) in [
        ("  Local Member  ", "Local Member"),
        (longest.as_str(), longest.as_str()),
    ] {
        let accepted = cli(
            &member,
            &["space", "accept", "conflict-token", "--name", argument],
            None,
        );
        assert!(
            accepted.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&accepted.stdout),
            String::from_utf8_lossy(&accepted.stderr)
        );
        let stdout = String::from_utf8_lossy(&accepted.stdout);
        assert!(stdout.contains("Accepted."), "{stdout}");
        assert!(
            stdout.contains(&format!("Open {server} and choose Open for")),
            "{stdout}"
        );
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![
                json!({
                    "method": "POST",
                    "path": "/api/host/space-invitations/lookup",
                    "body": {"token": "conflict-token"},
                    "origin": null,
                    "cookie": "neha_host=member-token",
                }),
                json!({
                    "method": "POST",
                    "path": "/api/host/space-invitations/accept",
                    "body": {"token": "conflict-token", "display_name": expected},
                    "origin": server,
                    "cookie": "neha_host=member-token",
                }),
            ]
        );
    }

    let too_long = "x".repeat(65);
    for invalid in ["", "   ", too_long.as_str()] {
        let rejected = cli(
            &member,
            &["space", "accept", "space-token", "--name", invalid],
            None,
        );
        assert!(!rejected.status.success(), "{rejected:?}");
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            stderr.contains("a display name is 1 to 64 characters"),
            "{stderr}"
        );
        assert!(
            !String::from_utf8_lossy(&rejected.stdout).contains("Accepted."),
            "{rejected:?}"
        );
        assert!(
            take_space_invitation_requests(&requests).await.is_empty(),
            "an invalid local name must not send a request"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_invitation_cli_rejects_foreign_links_and_preserves_server_errors() {
    let (server, space_id, requests) = space_invitation_server().await;
    let directory = tempfile::tempdir().expect("a deployment directory");
    let owner = directory.path().join("owner.json");
    saved_deployment_with_token(&owner, &server, "owner-token", true);
    let member = directory.path().join("member.json");
    saved_deployment_with_token(&member, &server, "member-token", false);

    let foreign = cli(
        &owner,
        &[
            "space",
            "accept",
            "https://other.example/space-invite#space-token",
        ],
        None,
    );
    assert!(!foreign.status.success(), "{foreign:?}");
    assert!(
        String::from_utf8_lossy(&foreign.stderr).contains("another deployment"),
        "{foreign:?}"
    );
    assert!(take_space_invitation_requests(&requests).await.is_empty());

    let unknown = cli(&owner, &["space", "invite", "missing"], None);
    assert!(!unknown.status.success(), "{unknown:?}");
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("no Space named missing"),
        "{unknown:?}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({
            "method": "GET",
            "path": "/api/host/spaces",
            "body": null,
            "origin": null,
            "cookie": "neha_host=owner-token",
        })]
    );

    let forbidden = cli(&member, &["space", "invite", "shared"], None);
    assert!(!forbidden.status.success(), "{forbidden:?}");
    assert!(
        String::from_utf8_lossy(&forbidden.stderr).contains(
            "the deployment refused (forbidden): only the Space Owner can create invitations"
        ),
        "{forbidden:?}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![
            json!({
                "method": "GET",
                "path": "/api/host/spaces",
                "body": null,
                "origin": null,
                "cookie": "neha_host=member-token",
            }),
            json!({
                "method": "POST",
                "path": format!("/api/host/spaces/{space_id}/invitations"),
                "body": {},
                "origin": server,
                "cookie": "neha_host=member-token",
            }),
        ]
    );

    let expired = cli(&member, &["space", "accept", "expired-token"], None);
    assert!(!expired.status.success(), "{expired:?}");
    assert!(
        String::from_utf8_lossy(&expired.stderr).contains(
            "the deployment refused (not_found): the Space invitation is not valid or has expired"
        ),
        "{expired:?}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({
            "method": "POST",
            "path": "/api/host/space-invitations/lookup",
            "body": {"token": "expired-token"},
            "origin": null,
            "cookie": "neha_host=member-token",
        })]
    );

    let anonymous = directory.path().join("anonymous.json");
    std::fs::write(&anonymous, b"{}").expect("a non-deployment credential");
    let signed_out = cli(&anonymous, &["space", "invite", "shared"], None);
    assert!(!signed_out.status.success(), "{signed_out:?}");
    assert!(
        String::from_utf8_lossy(&signed_out.stderr).contains("not signed in to a deployment"),
        "{signed_out:?}"
    );
    assert!(take_space_invitation_requests(&requests).await.is_empty());
}

#[derive(Clone, Copy)]
struct SpaceRegistrationReplies {
    verification_required: bool,
    cookie: bool,
}

#[derive(Clone)]
struct SpaceRegistrationHost {
    origin: String,
    requests: Arc<Mutex<Vec<Value>>>,
    replies: SpaceRegistrationReplies,
}

async fn space_registration_server(
    replies: SpaceRegistrationReplies,
) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Space-registration listener");
    let address = listener.local_addr().expect("an address");
    let origin = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            space_registration_router(SpaceRegistrationHost {
                origin: origin.clone(),
                requests: Arc::clone(&requests),
                replies,
            }),
        )
        .into_future(),
    );
    (origin, requests)
}

fn space_registration_router(host: SpaceRegistrationHost) -> Router {
    Router::new()
        .route(
            "/api/host/space-invitations/verify",
            post(space_registration_verify),
        )
        .route(
            "/api/host/space-invitations/register",
            post(space_registration_register),
        )
        .with_state(host)
}

async fn space_registration_verify(
    State(host): State<SpaceRegistrationHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record_registration(
        "POST",
        "/api/host/space-invitations/verify",
        &headers,
        body.clone(),
    )
    .await;
    if headers.get(ORIGIN).and_then(|value| value.to_str().ok()) != Some(host.origin.as_str()) {
        return host_refused();
    }
    match body["token"].as_str() {
        Some("existing-token") => registration_account_exists(),
        Some("rate-token") => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"code": "rate_limited", "message": "too many requests"})),
        )
            .into_response(),
        Some(
            "space-token" | "code-token" | "conflict-token" | "race-token" | "no-cookie-token",
        ) => Json(json!({
            "verification_required": host.replies.verification_required,
        }))
        .into_response(),
        _ => host_not_found("the Space invitation is not valid or has expired"),
    }
}

async fn space_registration_register(
    State(host): State<SpaceRegistrationHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record_registration(
        "POST",
        "/api/host/space-invitations/register",
        &headers,
        body.clone(),
    )
    .await;
    if headers.get(ORIGIN).and_then(|value| value.to_str().ok()) != Some(host.origin.as_str()) {
        return host_refused();
    }
    match body["token"].as_str() {
        Some("existing-token" | "race-token") => registration_account_exists(),
        Some("conflict-token") => (
            StatusCode::CONFLICT,
            [(
                SET_COOKIE,
                "neha_host=registered-token; Path=/; HttpOnly; SameSite=Lax",
            )],
            Json(json!({
                "code": "name_taken",
                "message": "choose another name for this Space",
                "account": {
                    "id": "new-account",
                    "email": "new@example.com",
                    "email_verified": true,
                    "display_name": "New Member",
                    "is_operator": false,
                    "space_quota": 0,
                },
            })),
        )
            .into_response(),
        Some("space-token" | "code-token" | "no-cookie-token") => {
            let email = body["email"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let display_name = body["display_name"].as_str().unwrap_or("New Member");
            let mut response = (
                StatusCode::OK,
                [(
                    SET_COOKIE,
                    "neha_host=registered-token; Path=/; HttpOnly; SameSite=Lax",
                )],
                Json(json!({
                    "account": {
                        "id": "new-account",
                        "email": email,
                        "email_verified": host.replies.verification_required,
                        "display_name": display_name,
                        "is_operator": false,
                        "space_quota": 0,
                    },
                    "url": format!("{}/__auth?code=handoff-code", host.origin),
                })),
            )
                .into_response();
            if !host.replies.cookie {
                response.headers_mut().remove(SET_COOKIE);
            }
            response
        }
        _ => host_not_found("the Space invitation is not valid or has expired"),
    }
}

fn registration_account_exists() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "code": "account_exists",
            "message": "an Account already uses that email; sign in to accept the Space or Account invitation",
        })),
    )
        .into_response()
}

impl SpaceRegistrationHost {
    async fn record_registration(
        &self,
        method: &str,
        path: &str,
        headers: &HeaderMap,
        body: Value,
    ) {
        self.requests.lock().await.push(json!({
            "method": method,
            "path": path,
            "body": body,
            "origin": headers.get(ORIGIN).and_then(|value| value.to_str().ok()),
            "cookie": headers.get(COOKIE).and_then(|value| value.to_str().ok()),
        }));
    }
}

fn space_registration_cli(credential: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::new(BIN);
    command
        .args(arguments)
        .env("NEHA_CREDENTIAL", credential)
        .env_remove("NEHA_NEW_PASSWORD")
        .env_remove("NEHA_SPACE_CODE");
    command
}

fn space_registration_cli_with_input(
    credential: &Path,
    arguments: &[&str],
    input: &str,
) -> std::process::Output {
    let mut child = space_registration_cli(credential, arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the Space-registration CLI starts");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write the registration code and passwords");
    child
        .wait_with_output()
        .expect("the Space-registration CLI runs")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_registration_cli_verifies_registers_and_saves_the_root_session() {
    let (server, requests) = space_registration_server(SpaceRegistrationReplies {
        verification_required: false,
        cookie: true,
    })
    .await;
    let directory = tempfile::tempdir().expect("a new Account directory");
    let credential = directory.path().join("credential.json");
    let link = format!("{server}/space-invite#space-token");
    let (standalone, standalone_bytes) = standalone_saved(&credential);

    let registered = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            &link,
            "--email",
            "  New@Example.COM  ",
            "--name",
            "  New Member  ",
            "--local-name",
            "  Space Member  ",
        ],
    )
    .env("NEHA_NEW_PASSWORD", "correct horse battery")
    .output()
    .expect("the Space-registration CLI runs");
    assert!(
        registered.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&registered.stdout),
        String::from_utf8_lossy(&registered.stderr)
    );
    let stdout = String::from_utf8_lossy(&registered.stdout);
    assert!(
        stdout.contains("Registered New Member (new@example.com)."),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("Signed in to {server} as New Member.")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "Open {server} and choose Open for the invited Space in Your Spaces."
        )),
        "{stdout}"
    );
    for secret in [
        "space-token",
        "registered-token",
        "handoff-code",
        "__auth?code",
    ] {
        assert!(
            !stdout.contains(secret),
            "the handoff or token leaked: {stdout}"
        );
    }
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/verify",
                "body": {"token": "space-token", "email": "New@Example.COM"},
                "origin": server,
                "cookie": null,
            }),
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/register",
                "body": {
                    "token": "space-token",
                    "email": "New@Example.COM",
                    "display_name": "New Member",
                    "password": "correct horse battery",
                    "local_name": "Space Member",
                },
                "origin": server,
                "cookie": null,
            }),
        ]
    );
    let state = credential.with_file_name("credential.json.deployment");
    assert_eq!(std::fs::read(&standalone).unwrap(), standalone_bytes);
    assert_eq!(std::fs::read(&credential).unwrap(), standalone_bytes);
    assert_eq!(
        std::fs::read_to_string(state.join("current-space")).unwrap(),
        "standalone-saved"
    );
    let saved: Value = serde_json::from_slice(
        &std::fs::read(state.join("host.json")).expect("the saved deployment credential"),
    )
    .expect("the saved deployment JSON");
    assert_eq!(saved["url"], json!(server));
    assert_eq!(saved["token"], json!("registered-token"));
    assert_eq!(saved["account"]["id"], json!("new-account"));
    assert_eq!(saved["account"]["email"], json!("new@example.com"));
    assert_eq!(saved["account"]["display_name"], json!("New Member"));
    assert_eq!(saved["account"]["email_verified"], json!(false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_registration_cli_reads_the_email_code_from_a_prompt_environment_or_argument() {
    let (server, requests) = space_registration_server(SpaceRegistrationReplies {
        verification_required: true,
        cookie: true,
    })
    .await;
    let directory = tempfile::tempdir().expect("a new Account directory");
    let credential = directory.path().join("credential.json");
    let link = format!("{server}/space-invite#code-token");
    let arguments = [
        "space",
        "register",
        &link,
        "--email",
        "member@example.com",
        "--name",
        "Member",
    ];

    let prompted = space_registration_cli_with_input(
        &credential,
        &arguments,
        "012345\ncorrect horse battery\ncorrect horse battery\n",
    );
    assert!(prompted.status.success(), "{prompted:?}");
    let stdout = String::from_utf8_lossy(&prompted.stdout);
    assert!(
        stdout.contains("Sent a verification code to member@example.com."),
        "{stdout}"
    );
    assert!(stdout.contains("Space invitation code: "), "{stdout}");
    assert!(stdout.contains("Password: "), "{stdout}");
    assert!(stdout.contains("Password again: "), "{stdout}");
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/verify",
                "body": {"token": "code-token", "email": "member@example.com"},
                "origin": server,
                "cookie": null,
            }),
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/register",
                "body": {
                    "token": "code-token",
                    "email": "member@example.com",
                    "display_name": "Member",
                    "password": "correct horse battery",
                    "code": "012345",
                },
                "origin": server,
                "cookie": null,
            }),
        ]
    );

    let environment = space_registration_cli(&credential, &arguments)
        .env("NEHA_SPACE_CODE", "654321")
        .env("NEHA_NEW_PASSWORD", "correct horse battery")
        .output()
        .expect("the environment-code registration runs");
    assert!(environment.status.success(), "{environment:?}");
    let request_log = take_space_invitation_requests(&requests).await;
    assert_eq!(request_log.len(), 1, "{request_log:?}");
    assert_eq!(request_log[0]["body"]["code"], json!("654321"));

    let explicit = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            &link,
            "--email",
            "member@example.com",
            "--name",
            "Member",
            "--code",
            "123456",
        ],
    )
    .env("NEHA_NEW_PASSWORD", "correct horse battery")
    .output()
    .expect("the explicit-code registration runs");
    assert!(explicit.status.success(), "{explicit:?}");
    let request_log = take_space_invitation_requests(&requests).await;
    assert_eq!(request_log.len(), 1, "{request_log:?}");
    assert_eq!(request_log[0]["body"]["code"], json!("123456"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_registration_cli_explains_existing_accounts_name_conflicts_and_rate_limits() {
    let (server, requests) = space_registration_server(SpaceRegistrationReplies {
        verification_required: false,
        cookie: true,
    })
    .await;
    let directory = tempfile::tempdir().expect("a registration directory");
    let credential = directory.path().join("credential.json");
    let existing_link = format!("{server}/space-invite#existing-token");
    let race_link = format!("{server}/space-invite#race-token");
    let conflict_link = format!("{server}/space-invite#conflict-token");
    let rate_link = format!("{server}/space-invite#rate-token");

    let existing = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            &existing_link,
            "--email",
            "member@example.com",
            "--name",
            "Member",
        ],
    )
    .output()
    .expect("the existing-Account registration runs");
    assert!(!existing.status.success(), "{existing:?}");
    let stderr = String::from_utf8_lossy(&existing.stderr);
    assert!(
        stderr.contains("an Account already uses member@example.com"),
        "{stderr}"
    );
    assert!(stderr.contains("neha space accept"), "{stderr}");
    assert!(
        stderr.contains("neha login --email member@example.com"),
        "{stderr}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({
            "method": "POST",
            "path": "/api/host/space-invitations/verify",
            "body": {"token": "existing-token", "email": "member@example.com"},
            "origin": server,
            "cookie": null,
        })]
    );

    let race = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            &race_link,
            "--email",
            "member@example.com",
            "--name",
            "Member",
        ],
    )
    .env("NEHA_NEW_PASSWORD", "correct horse battery")
    .output()
    .expect("the racing registration runs");
    assert!(!race.status.success(), "{race:?}");
    assert!(
        String::from_utf8_lossy(&race.stderr).contains("neha space accept"),
        "{race:?}"
    );
    assert_eq!(take_space_invitation_requests(&requests).await.len(), 2);

    let conflict = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            &conflict_link,
            "--email",
            "new@example.com",
            "--name",
            "New Member",
        ],
    )
    .env("NEHA_NEW_PASSWORD", "correct horse battery")
    .output()
    .expect("the name-conflict registration runs");
    assert!(conflict.status.success(), "{conflict:?}");
    let stdout = String::from_utf8_lossy(&conflict.stdout);
    assert!(stdout.contains("The Account was created"), "{stdout}");
    assert!(
        stdout.contains("neha space accept <space-invitation> --name"),
        "{stdout}"
    );
    assert!(stdout.contains("Registered New Member"), "{stdout}");
    assert_eq!(take_space_invitation_requests(&requests).await.len(), 2);

    let limited = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            &rate_link,
            "--email",
            "new@example.com",
            "--name",
            "New Member",
        ],
    )
    .output()
    .expect("the rate-limited registration runs");
    assert!(!limited.status.success(), "{limited:?}");
    assert!(
        String::from_utf8_lossy(&limited.stderr).contains("too many requests"),
        "{limited:?}"
    );
    assert_eq!(take_space_invitation_requests(&requests).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_registration_cli_validates_links_names_passwords_and_codes() {
    let (server, requests) = space_registration_server(SpaceRegistrationReplies {
        verification_required: false,
        cookie: true,
    })
    .await;
    let directory = tempfile::tempdir().expect("a registration directory");
    let credential = directory.path().join("credential.json");
    let token_link = format!("{server}/space-invite#space-token");
    let base = [
        "space",
        "register",
        &token_link,
        "--email",
        "new@example.com",
        "--name",
        "New Member",
    ];

    for link in [
        "https://other.example/space-invite#space-token".to_owned(),
        format!("{server}/invite#space-token"),
        format!("{server}/space-invite?token=space-token#space-token"),
        format!("{server}/space-invite"),
        "ftp://neha.example/space-invite#space-token".to_owned(),
    ] {
        let mut arguments = base;
        arguments[2] = &link;
        let refused = space_registration_cli(&credential, &arguments)
            .env("NEHA_NEW_PASSWORD", "correct horse battery")
            .output()
            .expect("the invalid-link registration runs");
        assert!(!refused.status.success(), "{refused:?}");
        assert!(take_space_invitation_requests(&requests).await.is_empty());
    }

    let too_long = "x".repeat(65);
    for name in ["", "   ", too_long.as_str()] {
        let refused = space_registration_cli(
            &credential,
            &[
                "space",
                "register",
                "space-token",
                "--email",
                "new@example.com",
                "--name",
                name,
            ],
        )
        .env("NEHA_NEW_PASSWORD", "correct horse battery")
        .output()
        .expect("the invalid-name registration runs");
        assert!(!refused.status.success(), "{refused:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr)
                .contains("a display name is 1 to 64 characters"),
            "{refused:?}"
        );
        assert!(take_space_invitation_requests(&requests).await.is_empty());
    }

    let invalid_code = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            &token_link,
            "--email",
            "new@example.com",
            "--name",
            "New Member",
            "--code",
            "12345",
        ],
    )
    .env("NEHA_NEW_PASSWORD", "correct horse battery")
    .output()
    .expect("the invalid-code registration runs");
    assert!(!invalid_code.status.success(), "{invalid_code:?}");
    assert!(
        String::from_utf8_lossy(&invalid_code.stderr).contains("the email code must be six digits"),
        "{invalid_code:?}"
    );
    assert!(take_space_invitation_requests(&requests).await.is_empty());

    let short = space_registration_cli(&credential, &base)
        .env("NEHA_NEW_PASSWORD", "short")
        .output()
        .expect("the short-password registration runs");
    assert!(!short.status.success(), "{short:?}");
    assert!(
        String::from_utf8_lossy(&short.stderr).contains("a password is at least 8 characters"),
        "{short:?}"
    );
    assert_eq!(take_space_invitation_requests(&requests).await.len(), 1);

    let mismatch =
        space_registration_cli_with_input(&credential, &base, "one password\nanother password\n");
    assert!(!mismatch.status.success(), "{mismatch:?}");
    assert!(
        String::from_utf8_lossy(&mismatch.stderr).contains("the new passwords do not match"),
        "{mismatch:?}"
    );
    assert_eq!(take_space_invitation_requests(&requests).await.len(), 1);

    let unsigned = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            "raw-token",
            "--email",
            "new@example.com",
            "--name",
            "New Member",
        ],
    )
    .env("NEHA_NEW_PASSWORD", "correct horse battery")
    .output()
    .expect("the raw-token registration runs");
    assert!(!unsigned.status.success(), "{unsigned:?}");
    assert!(
        String::from_utf8_lossy(&unsigned.stderr)
            .contains("pass the Space invitation link instead"),
        "{unsigned:?}"
    );
    assert!(take_space_invitation_requests(&requests).await.is_empty());

    let (code_server, code_requests) = space_registration_server(SpaceRegistrationReplies {
        verification_required: true,
        cookie: true,
    })
    .await;
    let code_link = format!("{code_server}/space-invite#code-token");
    let invalid_environment_code = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            &code_link,
            "--email",
            "new@example.com",
            "--name",
            "New Member",
        ],
    )
    .env("NEHA_SPACE_CODE", "abcdef")
    .env("NEHA_NEW_PASSWORD", "correct horse battery")
    .output()
    .expect("the invalid environment-code registration runs");
    assert!(
        !invalid_environment_code.status.success(),
        "{invalid_environment_code:?}"
    );
    assert!(
        String::from_utf8_lossy(&invalid_environment_code.stderr)
            .contains("the email code must be six digits"),
        "{invalid_environment_code:?}"
    );
    let code_requests = take_space_invitation_requests(&code_requests).await;
    assert!(code_requests.is_empty(), "{code_requests:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_registration_cli_uses_a_saved_root_for_a_raw_token_and_reports_a_missing_cookie() {
    let (server, requests) = space_registration_server(SpaceRegistrationReplies {
        verification_required: false,
        cookie: false,
    })
    .await;
    let directory = tempfile::tempdir().expect("a saved deployment directory");
    let credential = directory.path().join("credential.json");
    let host = saved_deployment_with_token(&credential, &server, "old-token", false);
    let spaces = credential
        .with_file_name("credential.json.deployment")
        .join("spaces");
    let before = std::fs::read(&host).expect("the previous deployment credential");

    let registered = space_registration_cli(
        &credential,
        &[
            "space",
            "register",
            "no-cookie-token",
            "--email",
            "new@example.com",
            "--name",
            "New Member",
        ],
    )
    .env("NEHA_NEW_PASSWORD", "correct horse battery")
    .output()
    .expect("the raw-token registration runs");
    assert!(registered.status.success(), "{registered:?}");
    let stdout = String::from_utf8_lossy(&registered.stdout);
    assert!(
        stdout.contains("Registered New Member (new@example.com)."),
        "{stdout}"
    );
    assert!(stdout.contains("did not save a sign-in cookie"), "{stdout}");
    assert!(
        stdout.contains("neha login --email new@example.com"),
        "{stdout}"
    );
    assert!(stdout.contains("Your Spaces"), "{stdout}");
    assert!(!stdout.contains("Signed in to"), "{stdout}");
    assert!(!stdout.contains("handoff-code"), "{stdout}");
    assert_eq!(
        std::fs::read(&host).expect("the unchanged deployment credential"),
        before,
        "without a new cookie the previous sign-in stays intact"
    );
    assert!(spaces.join("saved.json").exists());
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/verify",
                "body": {"token": "no-cookie-token", "email": "new@example.com"},
                "origin": server,
                "cookie": null,
            }),
            json!({
                "method": "POST",
                "path": "/api/host/space-invitations/register",
                "body": {
                    "token": "no-cookie-token",
                    "email": "new@example.com",
                    "display_name": "New Member",
                    "password": "correct horse battery",
                },
                "origin": server,
                "cookie": null,
            }),
        ]
    );
}

#[derive(Clone)]
struct SpaceDeleteHost {
    origin: String,
    space_id: String,
    requests: Arc<Mutex<Vec<Value>>>,
    delete_status: StatusCode,
}

async fn space_delete_server(
    delete_status: StatusCode,
) -> (String, String, Arc<Mutex<Vec<Value>>>) {
    let space_id = Id::new().to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Space-deletion listener");
    let address = listener.local_addr().expect("an address");
    let origin = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            space_delete_router(SpaceDeleteHost {
                origin: origin.clone(),
                space_id: space_id.clone(),
                requests: Arc::clone(&requests),
                delete_status,
            }),
        )
        .into_future(),
    );
    (origin, space_id, requests)
}

fn space_delete_router(host: SpaceDeleteHost) -> Router {
    Router::new()
        .route("/api/host/spaces", get(space_delete_spaces))
        .route("/api/host/spaces/{id}/delete", post(space_delete))
        .with_state(host)
}

async fn space_delete_spaces(
    State(host): State<SpaceDeleteHost>,
    headers: HeaderMap,
) -> Json<Value> {
    host.record("GET", "/api/host/spaces", &headers, Value::Null)
        .await;
    Json(json!({
        "spaces": [{
            "id": host.space_id,
            "address": "work",
            "name": "Work",
            "owner_account_id": "owner-account",
            "status": "active",
            "created_at": CREATED_AT,
        }],
    }))
}

async fn space_delete(
    State(host): State<SpaceDeleteHost>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record(
        "POST",
        &format!("/api/host/spaces/{id}/delete"),
        &headers,
        body,
    )
    .await;
    if headers.get(COOKIE).and_then(|value| value.to_str().ok()) != Some("neha_host=owner-token")
        || headers.get(ORIGIN).and_then(|value| value.to_str().ok()) != Some(host.origin.as_str())
    {
        return host_refused();
    }
    if id != host.space_id {
        return host_not_found("no such Space");
    }
    match host.delete_status {
        StatusCode::NO_CONTENT => StatusCode::NO_CONTENT.into_response(),
        StatusCode::BAD_REQUEST => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "code": "confirmation_mismatch",
                "message": "the Space name does not match",
            })),
        )
            .into_response(),
        _ => host_not_found("no such Space"),
    }
}

impl SpaceDeleteHost {
    async fn record(&self, method: &str, path: &str, headers: &HeaderMap, body: Value) {
        self.requests.lock().await.push(json!({
            "method": method,
            "path": path,
            "body": body,
            "origin": headers.get(ORIGIN).and_then(|value| value.to_str().ok()),
            "cookie": headers.get(COOKIE).and_then(|value| value.to_str().ok()),
        }));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_delete_cli_confirms_owned_spaces_and_reports_retention() {
    let (server, space_id, requests) = space_delete_server(StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("an owner directory");
    let owner = directory.path().join("owner.json");
    saved_deployment_with_token(&owner, &server, "owner-token", true);

    let missing = cli(
        &owner,
        &["space", "delete", "missing", "--name", "Work"],
        None,
    );
    assert!(!missing.status.success(), "{missing:?}");
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("no Space named missing"),
        "{missing:?}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({
            "method": "GET",
            "path": "/api/host/spaces",
            "body": null,
            "origin": null,
            "cookie": "neha_host=owner-token",
        })]
    );

    for target in ["work", space_id.as_str()] {
        let deleted = cli(&owner, &["space", "delete", target, "--name", "Work"], None);
        assert!(
            deleted.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&deleted.stdout),
            String::from_utf8_lossy(&deleted.stderr)
        );
        let stdout = String::from_utf8_lossy(&deleted.stdout);
        assert!(stdout.contains("Deleted Work (work)."), "{stdout}");
        assert!(stdout.contains("Space quota was released"), "{stdout}");
        assert!(
            stdout.contains("data will be permanently removed after 7 days"),
            "{stdout}"
        );
        assert!(
            stdout.contains("address work is permanently sealed and cannot be reused"),
            "{stdout}"
        );
        for secret in ["owner-token", "host-token"] {
            assert!(!stdout.contains(secret), "the token leaked: {stdout}");
            assert!(
                !String::from_utf8_lossy(&deleted.stderr).contains(secret),
                "the token leaked: {:?}",
                deleted.stderr
            );
        }
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![
                json!({
                    "method": "GET",
                    "path": "/api/host/spaces",
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
                json!({
                    "method": "POST",
                    "path": format!("/api/host/spaces/{space_id}/delete"),
                    "body": {"name": "Work"},
                    "origin": server,
                    "cookie": "neha_host=owner-token",
                }),
            ]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_delete_cli_refuses_a_member_without_a_delete_request() {
    let (server, _, requests) = space_delete_server(StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("a member directory");
    let member = directory.path().join("member.json");
    saved_deployment_with_token(&member, &server, "member-token", false);

    let refused = cli(
        &member,
        &["space", "delete", "work", "--name", "Work"],
        None,
    );
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("only the Owner can delete"), "{stderr}");
    assert!(
        !String::from_utf8_lossy(&refused.stdout).contains("Deleted"),
        "{refused:?}"
    );
    let recorded = take_space_invitation_requests(&requests).await;
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0]["method"], json!("GET"));
    assert_eq!(recorded[0]["path"], json!("/api/host/spaces"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_delete_cli_rejects_a_wrong_name_locally() {
    let (server, _, requests) = space_delete_server(StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("an owner directory");
    let owner = directory.path().join("owner.json");
    saved_deployment_with_token(&owner, &server, "owner-token", true);

    for name in ["work", " Work", "Work "] {
        let refused = cli(&owner, &["space", "delete", "work", "--name", name], None);
        assert!(!refused.status.success(), "{refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains("does not exactly match Work"), "{stderr}");
        assert!(stderr.contains("the Space was not deleted"), "{stderr}");
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![json!({
                "method": "GET",
                "path": "/api/host/spaces",
                "body": null,
                "origin": null,
                "cookie": "neha_host=owner-token",
            })],
            "a wrong name must not send a deletion request"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_delete_cli_requires_a_name_when_stdin_is_not_a_terminal() {
    let (server, _, requests) = space_delete_server(StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("an owner directory");
    let owner = directory.path().join("owner.json");
    saved_deployment_with_token(&owner, &server, "owner-token", true);

    let refused = cli(&owner, &["space", "delete", "work"], None);
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("stdin is not a terminal"), "{stderr}");
    assert!(stderr.contains("--name <space-name>"), "{stderr}");
    assert!(take_space_invitation_requests(&requests).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_delete_cli_preserves_server_confirmation_and_not_found_errors() {
    for (status, code, message) in [
        (
            StatusCode::BAD_REQUEST,
            "confirmation_mismatch",
            "the Space name does not match",
        ),
        (StatusCode::NOT_FOUND, "not_found", "no such Space"),
    ] {
        let (server, space_id, requests) = space_delete_server(status).await;
        let directory = tempfile::tempdir().expect("an owner directory");
        let owner = directory.path().join("owner.json");
        saved_deployment_with_token(&owner, &server, "owner-token", true);

        let refused = cli(&owner, &["space", "delete", "work", "--name", "Work"], None);
        assert!(!refused.status.success(), "{refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains(&format!("the deployment refused ({code}): {message}")),
            "{stderr}"
        );
        assert!(
            !String::from_utf8_lossy(&refused.stdout).contains("Deleted"),
            "{refused:?}"
        );
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![
                json!({
                    "method": "GET",
                    "path": "/api/host/spaces",
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
                json!({
                    "method": "POST",
                    "path": format!("/api/host/spaces/{space_id}/delete"),
                    "body": {"name": "Work"},
                    "origin": server,
                    "cookie": "neha_host=owner-token",
                }),
            ]
        );
    }
}

#[derive(Clone)]
struct SpaceLeaveHost {
    origin: String,
    space_id: String,
    requests: Arc<Mutex<Vec<Value>>>,
    leave_status: StatusCode,
}

async fn space_leave_server(leave_status: StatusCode) -> (String, String, Arc<Mutex<Vec<Value>>>) {
    let space_id = Id::new().to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Space-leave listener");
    let address = listener.local_addr().expect("an address");
    let origin = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            space_leave_router(SpaceLeaveHost {
                origin: origin.clone(),
                space_id: space_id.clone(),
                requests: Arc::clone(&requests),
                leave_status,
            }),
        )
        .into_future(),
    );
    (origin, space_id, requests)
}

fn space_leave_router(host: SpaceLeaveHost) -> Router {
    Router::new()
        .route("/api/host/spaces", get(space_leave_spaces))
        .route("/api/host/spaces/{id}/leave", post(space_leave))
        .with_state(host)
}

async fn space_leave_spaces(State(host): State<SpaceLeaveHost>, headers: HeaderMap) -> Json<Value> {
    host.record("GET", "/api/host/spaces", &headers).await;
    Json(json!({
        "spaces": [{
            "id": host.space_id,
            "address": "work",
            "name": "Work",
            "owner_account_id": "owner-account",
            "status": "active",
        }],
    }))
}

async fn space_leave(
    State(host): State<SpaceLeaveHost>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    host.record("POST", &format!("/api/host/spaces/{id}/leave"), &headers)
        .await;
    if headers.get(COOKIE).and_then(|value| value.to_str().ok()) != Some("neha_host=member-token")
        || headers.get(ORIGIN).and_then(|value| value.to_str().ok()) != Some(host.origin.as_str())
    {
        return host_refused();
    }
    if id != host.space_id {
        return host_not_found("no such Space");
    }
    match host.leave_status {
        StatusCode::NO_CONTENT => StatusCode::NO_CONTENT.into_response(),
        StatusCode::FORBIDDEN => (
            StatusCode::FORBIDDEN,
            Json(json!({
                "code": "forbidden",
                "message": "leaving this Space is refused",
            })),
        )
            .into_response(),
        _ => host_not_found("no such Space"),
    }
}

impl SpaceLeaveHost {
    async fn record(&self, method: &str, path: &str, headers: &HeaderMap) {
        self.requests.lock().await.push(json!({
            "method": method,
            "path": path,
            "body": null,
            "origin": headers.get(ORIGIN).and_then(|value| value.to_str().ok()),
            "cookie": headers.get(COOKIE).and_then(|value| value.to_str().ok()),
        }));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_leave_cli_leaves_by_address_or_id_and_forgets_only_that_credential() {
    let (server, space_id, requests) = space_leave_server(StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("a member directory");
    let member = directory.path().join("member.json");
    let host = saved_deployment_with_token(&member, &server, "member-token", false);
    let state = member.with_file_name("member.json.deployment");
    let spaces = state.join("spaces");
    let saved = spaces.join(format!("{space_id}.json"));
    let other = spaces.join("other.json");
    let current = state.join("current-space");

    for (target, selected) in [("work", true), (space_id.as_str(), false)] {
        std::fs::write(&saved, "{}").expect("a saved Space credential");
        std::fs::write(&other, "{}").expect("another saved Space credential");
        std::fs::write(&current, if selected { &space_id } else { "other" })
            .expect("the selected Space");

        let left = cli(&member, &["space", "leave", target, "--yes"], None);
        assert!(
            left.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&left.stdout),
            String::from_utf8_lossy(&left.stderr)
        );
        let stdout = String::from_utf8_lossy(&left.stdout);
        assert!(stdout.contains("Left Work (work)."), "{stdout}");
        assert!(stdout.contains("other Spaces are unchanged"), "{stdout}");
        assert!(stdout.contains("Computers were cleaned up"), "{stdout}");
        assert!(
            stdout.contains("Shared Pages moved to the Space Owner as read-only"),
            "{stdout}"
        );
        assert!(stdout.contains("private Pages were deleted"), "{stdout}");
        assert!(stdout.contains("new Space invitation"), "{stdout}");
        assert!(!stdout.contains("Type the Space name"), "{stdout}");
        for secret in ["member-token", "host-token"] {
            assert!(!stdout.contains(secret), "the token leaked: {stdout}");
            assert!(
                !String::from_utf8_lossy(&left.stderr).contains(secret),
                "the token leaked: {:?}",
                left.stderr
            );
        }
        assert!(
            !saved.exists(),
            "the departed Space credential is forgotten"
        );
        assert!(other.exists(), "another Space credential survives");
        assert!(host.exists(), "the deployment Session survives");
        if selected {
            assert!(!current.exists(), "the departed selection is cleared");
        } else {
            assert_eq!(std::fs::read_to_string(&current).unwrap(), "other");
        }
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![
                json!({
                    "method": "GET",
                    "path": "/api/host/spaces",
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=member-token",
                }),
                json!({
                    "method": "POST",
                    "path": format!("/api/host/spaces/{space_id}/leave"),
                    "body": null,
                    "origin": server,
                    "cookie": "neha_host=member-token",
                }),
            ]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_leave_cli_refuses_the_owner_without_a_leave_request() {
    let (server, _, requests) = space_leave_server(StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("an owner directory");
    let owner = directory.path().join("owner.json");
    saved_deployment_with_token(&owner, &server, "owner-token", true);

    let refused = cli(&owner, &["space", "leave", "work", "--yes"], None);
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("the Space Owner cannot leave"), "{stderr}");
    assert!(
        !String::from_utf8_lossy(&refused.stdout).contains("Left Work"),
        "{refused:?}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({
            "method": "GET",
            "path": "/api/host/spaces",
            "body": null,
            "origin": null,
            "cookie": "neha_host=owner-token",
        })]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_leave_cli_requires_yes_when_stdin_is_not_a_terminal() {
    let (server, _, requests) = space_leave_server(StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("a member directory");
    let member = directory.path().join("member.json");
    saved_deployment_with_token(&member, &server, "member-token", false);

    let refused = cli(&member, &["space", "leave", "work"], None);
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("stdin is not a terminal"), "{stderr}");
    assert!(stderr.contains("--yes"), "{stderr}");
    assert!(take_space_invitation_requests(&requests).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_leave_cli_preserves_server_refusals_and_the_local_credential() {
    for (status, code, message) in [
        (
            StatusCode::FORBIDDEN,
            "forbidden",
            "leaving this Space is refused",
        ),
        (StatusCode::NOT_FOUND, "not_found", "no such Space"),
    ] {
        let (server, space_id, requests) = space_leave_server(status).await;
        let directory = tempfile::tempdir().expect("a member directory");
        let member = directory.path().join("member.json");
        saved_deployment_with_token(&member, &server, "member-token", false);
        let state = member.with_file_name("member.json.deployment");
        let saved = state.join("spaces").join(format!("{space_id}.json"));
        std::fs::write(&saved, "{}").expect("a saved Space credential");
        std::fs::write(state.join("current-space"), &space_id).expect("the selected Space");

        let refused = cli(&member, &["space", "leave", "work", "--yes"], None);
        assert!(!refused.status.success(), "{refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains(&format!("the deployment refused ({code}): {message}")),
            "{stderr}"
        );
        assert!(
            !String::from_utf8_lossy(&refused.stdout).contains("Left Work"),
            "{refused:?}"
        );
        assert!(saved.exists(), "a refused leave keeps the local credential");
        assert!(state.join("current-space").exists());
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![
                json!({
                    "method": "GET",
                    "path": "/api/host/spaces",
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=member-token",
                }),
                json!({
                    "method": "POST",
                    "path": format!("/api/host/spaces/{space_id}/leave"),
                    "body": null,
                    "origin": server,
                    "cookie": "neha_host=member-token",
                }),
            ]
        );
    }
}

#[derive(Clone, Copy)]
struct SpaceMemberReply {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
}

#[derive(Clone)]
struct SpaceMemberHost {
    origin: String,
    space_id: String,
    member_id: String,
    requests: Arc<Mutex<Vec<Value>>>,
    reply: SpaceMemberReply,
}

async fn space_member_server(
    reply: SpaceMemberReply,
) -> (String, String, String, Arc<Mutex<Vec<Value>>>) {
    let space_id = Id::new().to_string();
    let member_id = Id::new().to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Space-Member listener");
    let address = listener.local_addr().expect("an address");
    let origin = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            space_member_router(SpaceMemberHost {
                origin: origin.clone(),
                space_id: space_id.clone(),
                member_id: member_id.clone(),
                requests: Arc::clone(&requests),
                reply,
            }),
        )
        .into_future(),
    );
    (origin, space_id, member_id, requests)
}

fn space_member_router(host: SpaceMemberHost) -> Router {
    Router::new()
        .route("/api/host/spaces", get(space_member_spaces))
        .route("/api/host/spaces/{id}/members", get(space_member_list))
        .route(
            "/api/host/spaces/{id}/members/{account_id}/remove",
            post(space_member_remove),
        )
        .with_state(host)
}

async fn space_member_spaces(State(host): State<SpaceMemberHost>, headers: HeaderMap) -> Response {
    host.record("GET", "/api/host/spaces", &headers).await;
    Json(json!({
        "spaces": [{
            "id": host.space_id,
            "address": "work",
            "name": "Work",
            "owner_account_id": "owner-account",
            "status": "active",
        }],
    }))
    .into_response()
}

async fn space_member_list(
    State(host): State<SpaceMemberHost>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    host.record("GET", &format!("/api/host/spaces/{id}/members"), &headers)
        .await;
    Json(json!({
        "members": [{
            "account_id": "owner-account",
            "email": "owner@example.com",
            "display_name": "Owner",
            "role": "owner",
            "joined_at": CREATED_AT,
        }, {
            "account_id": host.member_id,
            "email": "member@example.com",
            "display_name": "Member",
            "role": "member",
            "joined_at": ACCEPTED_AT,
        }],
    }))
    .into_response()
}

async fn space_member_remove(
    State(host): State<SpaceMemberHost>,
    AxumPath((id, account_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    host.record(
        "POST",
        &format!("/api/host/spaces/{id}/members/{account_id}/remove"),
        &headers,
    )
    .await;
    if headers.get(COOKIE).and_then(|value| value.to_str().ok()) != Some("neha_host=owner-token")
        || headers.get(ORIGIN).and_then(|value| value.to_str().ok()) != Some(host.origin.as_str())
    {
        return host_refused();
    }
    if id != host.space_id || account_id != host.member_id {
        return host_not_found("no such Member");
    }
    if host.reply.status.is_success() {
        return host.reply.status.into_response();
    }
    (
        host.reply.status,
        Json(json!({"code": host.reply.code, "message": host.reply.message})),
    )
        .into_response()
}

impl SpaceMemberHost {
    async fn record(&self, method: &str, path: &str, headers: &HeaderMap) {
        self.requests.lock().await.push(json!({
            "method": method,
            "path": path,
            "body": null,
            "origin": headers.get(ORIGIN).and_then(|value| value.to_str().ok()),
            "cookie": headers.get(COOKIE).and_then(|value| value.to_str().ok()),
        }));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_member_cli_lists_an_owned_space_by_address_or_id() {
    let (server, space_id, member_id, requests) = space_member_server(SpaceMemberReply {
        status: StatusCode::NO_CONTENT,
        code: "removed",
        message: "removed",
    })
    .await;
    let directory = tempfile::tempdir().expect("an owner directory");
    let owner = directory.path().join("owner.json");
    saved_deployment_with_token(&owner, &server, "owner-token", true);

    for target in ["work", space_id.as_str()] {
        let listed = cli(&owner, &["space", "members", target], None);
        assert!(
            listed.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&listed.stdout),
            String::from_utf8_lossy(&listed.stderr)
        );
        let stdout = String::from_utf8_lossy(&listed.stdout);
        assert_eq!(
            listed_row(&stdout, "owner-account")
                .split_whitespace()
                .collect::<Vec<_>>(),
            vec![
                "owner-account",
                "owner@example.com",
                "Owner",
                "owner",
                "yes"
            ]
        );
        assert_eq!(
            listed_row(&stdout, &member_id)
                .split_whitespace()
                .collect::<Vec<_>>(),
            vec![member_id.as_str(), "member@example.com", "Member", "member"]
        );
        assert!(
            !stdout.contains("owner-token"),
            "the token leaked: {stdout}"
        );
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![
                json!({
                    "method": "GET",
                    "path": "/api/host/spaces",
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
                json!({
                    "method": "GET",
                    "path": format!("/api/host/spaces/{space_id}/members"),
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
            ]
        );
    }

    let member_directory = tempfile::tempdir().expect("a Member directory");
    let member = member_directory.path().join("member.json");
    saved_deployment_with_token(&member, &server, "member-token", false);
    let refused = cli(&member, &["space", "members", "work"], None);
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("only the Space Owner"),
        "{refused:?}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({
            "method": "GET",
            "path": "/api/host/spaces",
            "body": null,
            "origin": null,
            "cookie": "neha_host=member-token",
        })],
        "a non-Owner never reads the roster"
    );

    let anonymous = directory.path().join("anonymous.json");
    std::fs::write(&anonymous, b"{}").expect("a non-deployment credential");
    let signed_out = cli(&anonymous, &["space", "members", "work"], None);
    assert!(!signed_out.status.success(), "{signed_out:?}");
    assert!(
        String::from_utf8_lossy(&signed_out.stderr).contains("not signed in to a deployment"),
        "{signed_out:?}"
    );
    assert!(take_space_invitation_requests(&requests).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_member_cli_resolves_the_target_and_removes_only_the_named_member() {
    let (server, space_id, member_id, requests) = space_member_server(SpaceMemberReply {
        status: StatusCode::NO_CONTENT,
        code: "removed",
        message: "removed",
    })
    .await;
    let directory = tempfile::tempdir().expect("an owner directory");
    let owner = directory.path().join("owner.json");
    saved_deployment_with_token(&owner, &server, "owner-token", true);

    for target in [member_id.as_str(), " MEMBER@EXAMPLE.COM "] {
        let removed = cli(
            &owner,
            &["space", "member", "remove", "work", target, "--yes"],
            None,
        );
        assert!(
            removed.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&removed.stdout),
            String::from_utf8_lossy(&removed.stderr)
        );
        let stdout = String::from_utf8_lossy(&removed.stdout);
        assert!(
            stdout.contains("Removed Member (member@example.com) from Work (work)."),
            "{stdout}"
        );
        assert!(
            stdout.contains("access and sessions in this Space have ended"),
            "{stdout}"
        );
        assert!(
            stdout.contains("Account and other Spaces are unchanged"),
            "{stdout}"
        );
        assert!(stdout.contains("Computers were cleaned up"), "{stdout}");
        assert!(stdout.contains("private Pages were deleted"), "{stdout}");
        assert!(
            stdout.contains("requires a new Space invitation"),
            "{stdout}"
        );
        assert!(!stdout.contains("Type the Member's email"), "{stdout}");
        for secret in ["owner-token", "host-token"] {
            assert!(!stdout.contains(secret), "the token leaked: {stdout}");
            assert!(
                !String::from_utf8_lossy(&removed.stderr).contains(secret),
                "the token leaked: {:?}",
                removed.stderr
            );
        }
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![
                json!({
                    "method": "GET",
                    "path": "/api/host/spaces",
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
                json!({
                    "method": "GET",
                    "path": format!("/api/host/spaces/{space_id}/members"),
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
                json!({
                    "method": "POST",
                    "path": format!("/api/host/spaces/{space_id}/members/{member_id}/remove"),
                    "body": null,
                    "origin": server,
                    "cookie": "neha_host=owner-token",
                }),
            ]
        );
    }

    for target in ["missing@example.com", "owner@example.com"] {
        let refused = cli(
            &owner,
            &["space", "member", "remove", "work", target, "--yes"],
            None,
        );
        assert!(!refused.status.success(), "{refused:?}");
        assert!(
            !String::from_utf8_lossy(&refused.stdout).contains("Removed Member"),
            "{refused:?}"
        );
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![
                json!({
                    "method": "GET",
                    "path": "/api/host/spaces",
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
                json!({
                    "method": "GET",
                    "path": format!("/api/host/spaces/{space_id}/members"),
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
            ],
            "an unknown or Owner target never sends a removal"
        );
    }

    let unconfirmed = cli(
        &owner,
        &["space", "member", "remove", "work", "member@example.com"],
        None,
    );
    assert!(!unconfirmed.status.success(), "{unconfirmed:?}");
    let stderr = String::from_utf8_lossy(&unconfirmed.stderr);
    assert!(stderr.contains("stdin is not a terminal"), "{stderr}");
    assert!(stderr.contains("--yes"), "{stderr}");
    assert!(take_space_invitation_requests(&requests).await.is_empty());

    let member_directory = tempfile::tempdir().expect("a Member directory");
    let member = member_directory.path().join("member.json");
    saved_deployment_with_token(&member, &server, "member-token", false);
    let refused = cli(
        &member,
        &[
            "space",
            "member",
            "remove",
            "work",
            "member@example.com",
            "--yes",
        ],
        None,
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("only the Space Owner"),
        "{refused:?}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({
            "method": "GET",
            "path": "/api/host/spaces",
            "body": null,
            "origin": null,
            "cookie": "neha_host=member-token",
        })]
    );

    let anonymous = directory.path().join("anonymous.json");
    std::fs::write(&anonymous, b"{}").expect("a non-deployment credential");
    let signed_out = cli(
        &anonymous,
        &[
            "space",
            "member",
            "remove",
            "work",
            "member@example.com",
            "--yes",
        ],
        None,
    );
    assert!(!signed_out.status.success(), "{signed_out:?}");
    assert!(
        String::from_utf8_lossy(&signed_out.stderr).contains("not signed in to a deployment"),
        "{signed_out:?}"
    );
    assert!(take_space_invitation_requests(&requests).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_member_cli_treats_pending_cleanup_as_success_and_preserves_refusals() {
    for reply in [
        SpaceMemberReply {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "cleanup_pending",
            message: "成员已移除，清理将在后台完成",
        },
        SpaceMemberReply {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "unavailable",
            message: "the Space could not be cleaned",
        },
        SpaceMemberReply {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: "no such Space",
        },
        SpaceMemberReply {
            status: StatusCode::FORBIDDEN,
            code: "forbidden",
            message: "only the Space Owner can remove Members",
        },
    ] {
        let (server, space_id, member_id, requests) = space_member_server(reply).await;
        let directory = tempfile::tempdir().expect("an owner directory");
        let owner = directory.path().join("owner.json");
        saved_deployment_with_token(&owner, &server, "owner-token", true);

        let removed = cli(
            &owner,
            &[
                "space",
                "member",
                "remove",
                "work",
                "member@example.com",
                "--yes",
            ],
            None,
        );
        let stdout = String::from_utf8_lossy(&removed.stdout);
        let stderr = String::from_utf8_lossy(&removed.stderr);
        if reply.status == StatusCode::SERVICE_UNAVAILABLE && reply.code == "cleanup_pending" {
            assert!(removed.status.success(), "{removed:?}");
            assert!(stdout.contains("Removed Member"), "{stdout}");
            assert!(stdout.contains("成员已移除，清理将在后台完成"), "{stdout}");
            assert!(!stdout.contains("were cleaned up"), "{stdout}");
        } else {
            assert!(!removed.status.success(), "{removed:?}");
            assert!(!stdout.contains("Removed Member"), "{stdout}");
            assert!(stderr.contains(reply.message), "{stderr}");
            if matches!(reply.status, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN) {
                assert!(
                    stderr.contains(&format!(
                        "the deployment refused ({}): {}",
                        reply.code, reply.message
                    )),
                    "{stderr}"
                );
            }
        }
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![
                json!({
                    "method": "GET",
                    "path": "/api/host/spaces",
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
                json!({
                    "method": "GET",
                    "path": format!("/api/host/spaces/{space_id}/members"),
                    "body": null,
                    "origin": null,
                    "cookie": "neha_host=owner-token",
                }),
                json!({
                    "method": "POST",
                    "path": format!("/api/host/spaces/{space_id}/members/{member_id}/remove"),
                    "body": null,
                    "origin": server,
                    "cookie": "neha_host=owner-token",
                }),
            ]
        );
    }
}
