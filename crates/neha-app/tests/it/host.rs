//! The deployment CLI: root sign-in, Space selection, and a target.

use std::future::IntoFuture as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, RawQuery, State};
use axum::http::{
    HeaderMap, StatusCode,
    header::{COOKIE, ORIGIN},
};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use neha::id::Id;
use serde_json::{Value, json};
use tokio::sync::Mutex;

const BIN: &str = env!("CARGO_BIN_EXE_neha");
const OWNER_ACCOUNT: &str = "01900000-0000-7000-8000-000000000001";
const MEMBER_ACCOUNT: &str = "01900000-0000-7000-8000-000000000002";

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
    received: Arc<Mutex<Vec<ReceivedInvitation>>>,
    accept_requests: Arc<Mutex<Vec<Value>>>,
    accounts: Arc<Mutex<Vec<Account>>>,
    admin_requests: Arc<Mutex<Vec<String>>>,
    sealed_addresses: Arc<Mutex<Vec<String>>>,
}

#[derive(Clone)]
struct Spaced {
    spaces: Arc<Mutex<Vec<Space>>>,
    base: String,
    requests: Arc<Mutex<Vec<Value>>>,
    invitations: Arc<Mutex<Vec<Value>>>,
}

static ENTERED_SPACES: std::sync::LazyLock<Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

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

#[derive(Clone)]
struct ReceivedInvitation {
    id: String,
    space_id: String,
    space_address: String,
    space_name: String,
    inviter: String,
    created_at: i64,
    expires_at: i64,
    taken_name: Option<String>,
    refusal: Option<InvitationRefusal>,
}

#[derive(Clone)]
struct InvitationRefusal {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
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
                base: space_base.clone(),
                requests: Arc::new(Mutex::new(Vec::new())),
                invitations: Arc::new(Mutex::new(Vec::new())),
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
                received: Arc::new(Mutex::new(Vec::new())),
                accept_requests: Arc::new(Mutex::new(Vec::new())),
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
        &["login", "--url", &server, "--name", "owner@example.com"],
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
    assert!(
        String::from_utf8_lossy(&home.stdout).contains("Space name: Home"),
        "{home:?}"
    );

    let work = cli(&credential, &["whoami"], Some("work"));
    assert!(work.status.success());
    assert!(String::from_utf8_lossy(&work.stdout).contains("Space name: Work"));

    let targeted = cli(&credential, &["--target", "work", "whoami"], None);
    assert!(targeted.status.success());
    assert!(String::from_utf8_lossy(&targeted.stdout).contains("Space name: Work"));

    // A new Host Session keeps a selected Space that is still reachable.
    let relogin = cli(
        &credential,
        &["login", "--url", &server, "--name", "owner@example.com"],
        None,
    );
    assert!(relogin.status.success());
    let preserved = cli(&credential, &["whoami"], None);
    assert!(preserved.status.success(), "{preserved:?}");
    assert!(
        String::from_utf8_lossy(&preserved.stdout).contains("Space name: Home"),
        "a still-available selection survives sign-in"
    );
    let reopened = cli(&credential, &["space", "use", "work"], None);
    assert!(reopened.status.success());

    let mistyped = cli(&credential, &["--target", "missing", "whoami"], None);
    assert!(!mistyped.status.success());
    let still_home = cli(&credential, &["whoami"], None);
    assert!(
        String::from_utf8_lossy(&still_home.stdout).contains("Space name: Work"),
        "a mistyped target must leave the selected Space alone"
    );
    let renamed = cli(&credential, &["space", "rename", "work", "Team"], None);
    assert!(
        renamed.status.success(),
        "rename failed: {}",
        String::from_utf8_lossy(&renamed.stderr)
    );
    let listed = cli(&credential, &["space", "list"], None);
    assert!(String::from_utf8_lossy(&listed.stdout).contains("Team"));

    let logout = cli(&credential, &["logout"], None);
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
        .route(
            "/api/host/config",
            get(|State(host): State<Host>| async move {
                Json(json!({
                    "initialized": true,
                    "ux_mode": "multi",
                    "address_mode": "subdomain",
                    "require_email": true,
                    "email_delivery": false,
                    "email_otp_enabled": false,
                    "registration_mode": "invite_only",
                    "default_space_quota": 1,
                    "initial_credit_enabled": false,
                    "passkey_enabled": false,
                    "default_space_id": null,
                    "root_origin": host.origin,
                    "domain": "localhost",
                    "deployment_mode": "standalone",
                    "account": null,
                }))
            }),
        )
        .route("/api/host/login", post(host_login))
        .route("/api/host/me", get(host_me))
        .route("/api/host/spaces", get(host_spaces).post(host_create))
        .route("/api/host/spaces/{id}", patch(host_rename))
        .route("/api/host/spaces/{id}/enter", post(host_enter))
        .route("/api/host/admin/accounts", get(host_admin_accounts))
        .route(
            "/api/host/admin/accounts/{id}",
            patch(host_set_account_disabled),
        )
        .route("/api/host/admin/spaces", get(host_admin_spaces))
        .route("/api/host/admin/usage", get(host_admin_usage))
        .route(
            "/api/host/admin/spaces/{id}",
            patch(host_set_space_disabled),
        )
        .route("/api/host/admin/mail/test", post(host_mail_test))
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
        .route(
            "/api/host/space-invitations/received",
            get(host_received_invitations),
        )
        .route(
            "/api/host/space-invitations/received/{id}/accept",
            post(host_received_accept),
        )
        .route(
            "/api/host/space-invitations/received/{id}/decline",
            post(host_received_decline),
        )
        .route("/api/host/logout", post(host_logout))
        .with_state(host)
}

async fn host_login(Json(body): Json<Value>) -> impl IntoResponse {
    let identifier = body["identifier"].as_str().or(body["email"].as_str());
    let member = identifier == Some("member@example.com");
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
            "id": if member { MEMBER_ACCOUNT.to_owned() } else { OWNER_ACCOUNT.to_owned() },
            "email": if member { "member@example.com" } else { "owner@example.com" },
            "display_name": if member { "Member" } else { "Owner" },
            "is_operator": !member,
            "space_quota": 3,
        })),
    )
}

async fn host_me(headers: HeaderMap) -> Json<Value> {
    let member = host_token(&headers) == Some("member-token");
    Json(json!({
        "id": if member { MEMBER_ACCOUNT } else { OWNER_ACCOUNT },
        "email": if member { "member@example.com" } else { "owner@example.com" },
        "username": null,
        "email_verified": true,
        "display_name": if member { "Member" } else { "Owner" },
        "is_operator": !member,
        "space_quota": 3,
        "status": "active",
        "created_at": CREATED_AT,
        "has_authenticator": false,
        "has_password": true,
    }))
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
                "owner_account_id": OWNER_ACCOUNT,
                "status": space.status,
                "created_at": CREATED_AT,
                "deleted_at": null,
                "role": "owner",
                "url": host.space_base,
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
            "owner_account_id": OWNER_ACCOUNT,
            "status": space.status,
            "created_at": CREATED_AT,
            "deleted_at": null,
            "url": host.space_base,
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
    ENTERED_SPACES
        .lock()
        .await
        .insert(host.space_base.clone(), id.clone());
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

/// Answers the Operator usage report, filtered by `kind` the way the real
/// Deployment does, and records the request it was asked with.
async fn host_admin_usage(State(host): State<Host>, RawQuery(query): RawQuery) -> Json<Value> {
    let query = query.unwrap_or_default();
    host.record_admin_request("GET", &format!("/api/host/admin/usage?{query}"))
        .await;
    let kind = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("kind="))
        .unwrap_or("all");
    let (model, compute, seconds, sessions) = match kind {
        "model" => (1_000_000, 0, 0, 0),
        "compute" => (0, 4_200_000, 45_300, 8),
        _ => (1_000_000, 4_200_000, 45_300, 8),
    };
    Json(json!({
        "period": "month",
        "kind": kind,
        "total_cost_micro_usd": model + compute,
        "model_cost_micro_usd": model,
        "compute_cost_micro_usd": compute,
        "compute_seconds": seconds,
        "compute_sessions": sessions,
        "cache_savings_micro_usd": 0,
        "calls": 2,
        "active_remaining_exposure_micro_usd": 0,
        "usage": {
            "uncached_input": 0,
            "cache_read": 0,
            "cache_write": 0,
            "output": 0,
            "reasoning": 0,
        },
        "daily": [],
        "by_space": [],
        "by_computer": [],
        "by_model": [],
    }))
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

async fn host_mail_test(
    State(host): State<Host>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record_admin_request("POST", "/api/host/admin/mail/test")
        .await;
    if !host_admin_write_allowed(&host, &headers) {
        return host_refused();
    }
    if !body["to"].as_str().is_some_and(|to| to.contains('@')) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "code": "invalid_email",
                "message": "enter an email address, such as you@example.com",
            })),
        )
            .into_response();
    }
    Json(json!({"sent": true})).into_response()
}

fn admin_account_json(account: &Account) -> Value {
    json!({
        "id": account.id,
        "email": account.email,
        "username": null,
        "email_verified": true,
        "display_name": account.display_name,
        "is_operator": account.is_operator,
        "space_quota": account.space_quota,
        "status": account.status,
        "created_at": account.created_at,
        "has_authenticator": false,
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
                "created_by": OWNER_ACCOUNT,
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
            "created_by": OWNER_ACCOUNT,
            "created_at": CREATED_AT,
            "expires_at": EXPIRES_AT,
            "used_at": null,
            "used_by": null,
            "expires": false,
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
    let is_operator = host_token(&headers) == Some("host-token");
    let mut invitations = host.invitations.lock().await;
    let Some(invitation) = invitations
        .iter_mut()
        .find(|invitation| invitation.token == token && invitation.used_at.is_none())
    else {
        return host_refused();
    };
    invitation.used_at = Some(ACCEPTED_AT);
    invitation.used_by = Some(MEMBER_ACCOUNT.to_owned());
    Json(json!({
        "account": {
            "id": MEMBER_ACCOUNT,
            "email": "member@example.com",
            "username": null,
            "email_verified": true,
            "display_name": "Member",
            "is_operator": is_operator,
            "space_quota": invitation.quota,
            "status": "active",
            "created_at": CREATED_AT,
        },
        "consumed": true,
    }))
    .into_response()
}

fn unverified_email() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({
            "code": "email_unverified",
            "message": "verify your email address before managing invitations",
        })),
    )
        .into_response()
}

fn received_invitation_json(invitation: &ReceivedInvitation) -> Value {
    json!({
        "id": invitation.id,
        "space_id": invitation.space_id,
        "space_name": invitation.space_name,
        "space_address": invitation.space_address,
        "inviter": invitation.inviter,
        "role": "member",
        "created_at": invitation.created_at,
        "expires_at": invitation.expires_at,
    })
}

async fn host_received_invitations(State(host): State<Host>, headers: HeaderMap) -> Response {
    if !host_authenticated(&headers) {
        return host_refused();
    }
    if host_token(&headers) == Some("member-token") {
        return unverified_email();
    }
    let received = host.received.lock().await;
    Json(json!({
        "invitations": received.iter().map(received_invitation_json).collect::<Vec<_>>(),
    }))
    .into_response()
}

async fn host_received_accept(
    State(host): State<Host>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Response {
    if !host_write_allowed(&host, &headers) {
        return host_refused();
    }
    if host_token(&headers) == Some("member-token") {
        return unverified_email();
    }
    let body = body.map(|Json(body)| body).unwrap_or(Value::Null);
    let provided_name = body
        .get("display_name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    host.accept_requests.lock().await.push(json!({
        "id": id.clone(),
        "body": body,
    }));
    let mut received = host.received.lock().await;
    let Some(index) = received.iter().position(|invitation| invitation.id == id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"code": "not_found", "message": "no such invitation"})),
        )
            .into_response();
    };
    if let Some(refusal) = received[index].refusal.clone() {
        return (
            refusal.status,
            Json(json!({
                "code": refusal.code,
                "message": refusal.message,
            })),
        )
            .into_response();
    }
    if let Some(taken_name) = received[index].taken_name.clone()
        && provided_name
            .as_deref()
            .is_none_or(|name| name == taken_name.as_str())
    {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "code": "name_taken",
                "message": "choose another name for this Space",
            })),
        )
            .into_response();
    }
    let invitation = received.remove(index);
    drop(received);
    let space = Space {
        id: invitation.space_id.clone(),
        address: invitation.space_address.clone(),
        name: invitation.space_name.clone(),
        status: "active".to_owned(),
        owner_email: "owner@example.com".to_owned(),
        created_at: CREATED_AT,
    };
    host.spaces.lock().await.push(space.clone());
    ENTERED_SPACES
        .lock()
        .await
        .insert(host.space_base.clone(), space.id.clone());
    Json(json!({
        "space": {
            "id": space.id,
            "address": space.address,
            "name": space.name,
            "owner_account_id": OWNER_ACCOUNT,
            "status": space.status,
            "created_at": CREATED_AT,
            "deleted_at": null,
            "role": "member",
            "url": host.space_base,
        },
        "url": format!("{}/__auth?code={}", host.space_base, space.id),
    }))
    .into_response()
}

async fn host_received_decline(
    State(host): State<Host>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !host_write_allowed(&host, &headers) {
        return host_refused();
    }
    if host_token(&headers) == Some("member-token") {
        return unverified_email();
    }
    let mut received = host.received.lock().await;
    if let Some(index) = received.iter().position(|invitation| invitation.id == id) {
        received.remove(index);
        StatusCode::NO_CONTENT.into_response()
    } else {
        (
            StatusCode::CONFLICT,
            Json(json!({
                "code": "invitation_not_pending",
                "message": "the invitation is no longer pending",
            })),
        )
            .into_response()
    }
}

fn host_authenticated(headers: &HeaderMap) -> bool {
    matches!(host_token(headers), Some("host-token" | "member-token"))
}

fn host_operator(headers: &HeaderMap) -> bool {
    host_token(headers) == Some("host-token")
}

fn recorded_host_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get(COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .or_else(|| {
            headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(|token| format!("neha_host={token}"))
        })
}

fn host_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get(COOKIE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("neha_host="))
        })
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
        .route(
            "/api/space/invitations",
            get(space_list_invitations).post(space_create_invitation),
        )
        .with_state(space)
}

async fn space_list_invitations(State(space): State<Spaced>) -> Json<Value> {
    Json(Value::Array(space.invitations.lock().await.clone()))
}

async fn space_create_invitation(
    State(space): State<Spaced>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let recipient = body["recipient"].as_str().map(str::to_owned);
    let max_uses = body["max_uses"].as_u64().unwrap_or(1);
    let label = body["label"].clone();
    space.requests.lock().await.push(body);
    let direct = recipient.is_some();
    let invitation = json!({
        "id": Id::new().to_string(),
        "created_at": CREATED_AT,
        "expires_at": EXPIRES_AT,
        "status": "pending",
        "label": label,
        "max_uses": max_uses,
        "use_count": 0,
        "kind": if direct { "direct" } else { "link" },
        "recipient": recipient,
    });
    space.invitations.lock().await.push(invitation.clone());
    Json(json!({
        "url": (!direct).then(|| format!("{}/space-invite#one-time", space.base)),
        "invitation": invitation,
    }))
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
    let id = ENTERED_SPACES
        .lock()
        .await
        .get(&space.base)
        .cloned()
        .unwrap_or_else(|| token.trim_start_matches("space-token-").to_owned());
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
                received: Arc::new(Mutex::new(Vec::new())),
                accept_requests: Arc::new(Mutex::new(Vec::new())),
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
        &["login", "--url", &server, "--name", "owner@example.com"],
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
        "id": OWNER_ACCOUNT,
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
            "cookie": recorded_host_cookie(headers),
        }));
    }
}

/// How a mock deployment answers an Account's email-change request.
#[derive(Clone, Copy, Default)]
struct EmailChangeSetup {
    has_password: bool,
    has_authenticator: bool,
    /// Answer the request with the changed Account instead of a sent code.
    immediate: bool,
    /// Answer the confirm with `202 {"notification": "pending"}`.
    confirm_pending: bool,
}

#[derive(Clone)]
struct EmailChangeHost {
    origin: String,
    requests: Arc<Mutex<Vec<Value>>>,
    account: Arc<Mutex<Value>>,
    setup: EmailChangeSetup,
}

fn email_change_router(host: EmailChangeHost) -> Router {
    Router::new()
        .route("/api/host/me", get(email_change_me))
        .route("/api/host/email/change/request", post(email_change_request))
        .route("/api/host/email/change/confirm", post(email_change_confirm))
        .with_state(host)
}

async fn email_change_server(setup: EmailChangeSetup) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("an email-change listener");
    let address = listener.local_addr().expect("an address");
    let origin = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            email_change_router(EmailChangeHost {
                origin: origin.clone(),
                requests: Arc::clone(&requests),
                account: Arc::new(Mutex::new(email_change_account("owner@example.com", false))),
                setup,
            }),
        )
        .into_future(),
    );
    (origin, requests)
}

fn email_change_account(email: &str, email_verified: bool) -> Value {
    json!({
        "id": OWNER_ACCOUNT,
        "email": email,
        "username": null,
        "email_verified": email_verified,
        "display_name": "Owner",
        "is_operator": true,
        "space_quota": 3,
        "status": "active",
        "created_at": CREATED_AT,
    })
}

async fn email_change_me(State(host): State<EmailChangeHost>, headers: HeaderMap) -> Response {
    host.record("GET", "/api/host/me", &headers, Value::Null)
        .await;
    if !host_authenticated(&headers) {
        return host_refused();
    }
    let mut me = host.account.lock().await.clone();
    me["has_password"] = json!(host.setup.has_password);
    me["has_authenticator"] = json!(host.setup.has_authenticator);
    Json(me).into_response()
}

async fn email_change_request(
    State(host): State<EmailChangeHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record(
        "POST",
        "/api/host/email/change/request",
        &headers,
        body.clone(),
    )
    .await;
    if !host.write_allowed(&headers) {
        return host_refused();
    }
    if host.setup.immediate {
        let account = email_change_account(body["email"].as_str().unwrap_or_default(), false);
        *host.account.lock().await = account.clone();
        return Json(json!({"sent": false, "account": account})).into_response();
    }
    Json(json!({"sent": true})).into_response()
}

async fn email_change_confirm(
    State(host): State<EmailChangeHost>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    host.record(
        "POST",
        "/api/host/email/change/confirm",
        &headers,
        body.clone(),
    )
    .await;
    if !host.write_allowed(&headers) {
        return host_refused();
    }
    let account = email_change_account(body["email"].as_str().unwrap_or_default(), true);
    *host.account.lock().await = account.clone();
    if host.setup.confirm_pending {
        return (
            StatusCode::ACCEPTED,
            Json(json!({"notification": "pending"})),
        )
            .into_response();
    }
    Json(account).into_response()
}

impl EmailChangeHost {
    fn write_allowed(&self, headers: &HeaderMap) -> bool {
        host_authenticated(headers)
            && headers.get(ORIGIN).and_then(|value| value.to_str().ok())
                == Some(self.origin.as_str())
    }

    async fn record(&self, method: &str, path: &str, headers: &HeaderMap, body: Value) {
        self.requests.lock().await.push(json!({
            "method": method,
            "path": path,
            "body": body,
            "origin": headers.get(ORIGIN).and_then(|value| value.to_str().ok()),
            "cookie": recorded_host_cookie(headers),
        }));
    }
}

fn saved_deployment(credential: &Path, server: &str) -> (PathBuf, PathBuf) {
    let state = credential.with_file_name(format!(
        "{}.deployment",
        credential.file_name().unwrap().to_string_lossy()
    ));
    let host = credential.to_path_buf();
    let spaces = state.join("spaces");
    std::fs::create_dir_all(&spaces).expect("a saved Spaces directory");
    std::fs::write(
        &host,
        serde_json::to_vec(&json!({
            "version": 1,
            "kind": "host",
            "url": server,
            "token": "host-token",
            "account": {
                "id": OWNER_ACCOUNT,
                "email": "owner@example.com",
                "display_name": "Owner",
                "is_operator": true,
                "space_quota": 3,
            },
            "space_id": "saved",
            "spaces": [{
                "id": "saved",
                "address": "work",
                "name": "Work",
                "url": server,
                "role": "owner",
            }],
        }))
        .expect("a saved deployment credential"),
    )
    .expect("write the deployment credential");
    std::fs::write(spaces.join("saved.json"), "{}").expect("a saved Space credential");
    std::fs::write(state.join("current-space"), "saved").expect("the selected Space");
    (host, spaces)
}

async fn take_space_invitation_requests(requests: &Arc<Mutex<Vec<Value>>>) -> Vec<Value> {
    std::mem::take(&mut *requests.lock().await)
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
    assert_eq!(saved["account"]["id"], json!(OWNER_ACCOUNT));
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
    let refused = cli(&credential, &["email", "verify", "--code", "123456"], None);
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not signed in to a deployment"), "{stderr}");
    assert!(stderr.contains("neha login --url"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_email_change_sends_a_code_with_the_current_password() {
    let (server, requests) = email_change_server(EmailChangeSetup {
        has_password: true,
        confirm_pending: true,
        ..EmailChangeSetup::default()
    })
    .await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let (host, spaces) = saved_deployment(&credential, &server);

    let changed = cli(
        &credential,
        &[
            "email",
            "change",
            "new@example.com",
            "--password",
            "correct horse battery",
            "--code",
            "123456",
        ],
        None,
    );
    assert!(
        changed.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&changed.stdout),
        String::from_utf8_lossy(&changed.stderr)
    );
    let stdout = String::from_utf8_lossy(&changed.stdout);
    assert!(
        stdout.contains("Sent a code to new@example.com."),
        "{stdout}"
    );
    assert!(
        stdout.contains("Changed the email to new@example.com. Other sessions were ended."),
        "{stdout}"
    );
    assert_eq!(
        *requests.lock().await,
        vec![
            json!({
                "method": "GET",
                "path": "/api/host/me",
                "body": null,
                "origin": null,
                "cookie": "neha_host=host-token",
            }),
            json!({
                "method": "POST",
                "path": "/api/host/email/change/request",
                "body": {
                    "email": "new@example.com",
                    "password": "correct horse battery",
                },
                "origin": server,
                "cookie": "neha_host=host-token",
            }),
            json!({
                "method": "POST",
                "path": "/api/host/email/change/confirm",
                "body": {"email": "new@example.com", "code": "123456"},
                "origin": server,
                "cookie": "neha_host=host-token",
            }),
            json!({
                "method": "GET",
                "path": "/api/host/me",
                "body": null,
                "origin": null,
                "cookie": "neha_host=host-token",
            }),
        ],
        "a pending confirmation still refreshes the Account from /api/host/me"
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&host).expect("the saved deployment credential"))
            .expect("the saved deployment JSON");
    assert_eq!(saved["account"]["email"], json!("new@example.com"));
    assert_eq!(saved["account"]["email_verified"], json!(true));
    assert_eq!(saved["token"], json!("host-token"));
    assert!(spaces.join("saved.json").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_email_change_without_a_mailer_asks_for_no_code() {
    let (server, requests) = email_change_server(EmailChangeSetup {
        has_authenticator: true,
        immediate: true,
        ..EmailChangeSetup::default()
    })
    .await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    let (host, _) = saved_deployment(&credential, &server);

    let changed = cli(
        &credential,
        &["email", "change", "new@example.com", "--totp", "123456"],
        None,
    );
    assert!(
        changed.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&changed.stdout),
        String::from_utf8_lossy(&changed.stderr)
    );
    let stdout = String::from_utf8_lossy(&changed.stdout);
    assert!(
        stdout.contains("Changed the email to new@example.com."),
        "{stdout}"
    );
    assert!(!stdout.contains("Sent a code"), "{stdout}");
    assert_eq!(
        *requests.lock().await,
        vec![
            json!({
                "method": "GET",
                "path": "/api/host/me",
                "body": null,
                "origin": null,
                "cookie": "neha_host=host-token",
            }),
            json!({
                "method": "POST",
                "path": "/api/host/email/change/request",
                "body": {"email": "new@example.com", "totp": "123456"},
                "origin": server,
                "cookie": "neha_host=host-token",
            }),
        ],
        "an immediate change confirms no code"
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&host).expect("the saved deployment credential"))
            .expect("the saved deployment JSON");
    assert_eq!(saved["account"]["email"], json!("new@example.com"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deployment_email_change_refuses_the_address_it_already_has() {
    let (server, requests) = email_change_server(EmailChangeSetup {
        has_password: true,
        ..EmailChangeSetup::default()
    })
    .await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    saved_deployment(&credential, &server);

    let refused = cli(&credential, &["email", "change", "Owner@Example.com"], None);
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("that is already this Account's email"),
        "{stderr}"
    );
    assert_eq!(
        requests.lock().await.len(),
        1,
        "the unchanged address sends no request after the security read"
    );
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
                received: Arc::new(Mutex::new(Vec::new())),
                accept_requests: Arc::new(Mutex::new(Vec::new())),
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
        &["login", "--url", &server, "--name", "owner@example.com"],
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
async fn operators_send_one_mail_delivery_test() {
    let admin_requests = Arc::new(Mutex::new(Vec::new()));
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
                invitations: Arc::new(Mutex::new(Vec::new())),
                received: Arc::new(Mutex::new(Vec::new())),
                accept_requests: Arc::new(Mutex::new(Vec::new())),
                accounts: Arc::new(Mutex::new(Vec::new())),
                admin_requests: Arc::clone(&admin_requests),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .into_future(),
    );

    let directory = tempfile::tempdir().expect("a credential directory");
    let credential = directory.path().join("credential.json");
    let login = cli(
        &credential,
        &["login", "--url", &server, "--name", "owner@example.com"],
        None,
    );
    assert!(login.status.success(), "{login:?}");

    let sent = cli(
        &credential,
        &["operator", "mail", "test", "ops@example.test"],
        None,
    );
    assert!(sent.status.success(), "{sent:?}");
    assert!(
        String::from_utf8_lossy(&sent.stdout).contains("Sent a test email to ops@example.test."),
        "{sent:?}"
    );
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec!["POST /api/host/admin/mail/test"]
    );

    let raw = cli(
        &credential,
        &["operator", "mail", "test", "ops@example.test", "--json"],
        None,
    );
    assert!(raw.status.success(), "{raw:?}");
    let answer: Value =
        serde_json::from_str(String::from_utf8_lossy(&raw.stdout).trim()).expect("a JSON answer");
    assert_eq!(answer, json!({"sent": true}));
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
                received: Arc::new(Mutex::new(Vec::new())),
                accept_requests: Arc::new(Mutex::new(Vec::new())),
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
        &["login", "--url", &server, "--name", "owner@example.com"],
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
        &["login", "--url", &server, "--name", "member@example.com"],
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
        vec!["operator", "mail", "test", "ops@example.test"],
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
async fn a_new_owner_refreshes_a_stale_non_operator_credential() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a host listener");
    let address = listener.local_addr().expect("an address");
    let server = format!("http://{address}");
    let accounts = Arc::new(Mutex::new(vec![Account {
        id: OWNER_ACCOUNT.to_owned(),
        email: "owner@example.com".to_owned(),
        display_name: "Owner".to_owned(),
        is_operator: true,
        space_quota: 3,
        status: "active".to_owned(),
        created_at: CREATED_AT,
    }]));
    tokio::spawn(
        axum::serve(
            listener,
            host_router(Host {
                spaces: Arc::new(Mutex::new(Vec::new())),
                space_base: "http://127.0.0.1:9".to_owned(),
                origin: server.clone(),
                invitations: Arc::new(Mutex::new(Vec::new())),
                received: Arc::new(Mutex::new(Vec::new())),
                accept_requests: Arc::new(Mutex::new(Vec::new())),
                accounts,
                admin_requests: Arc::new(Mutex::new(Vec::new())),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .into_future(),
    );
    let directory = tempfile::tempdir().expect("a credential directory");
    let credential = saved_deployment_with_token(
        &directory.path().join("credential.json"),
        &server,
        "host-token",
        false,
    );
    let output = cli(&credential, &["operator", "accounts"], None);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("owner@example.com"));
    let saved: Value = serde_json::from_slice(&std::fs::read(&credential).unwrap()).unwrap();
    assert_eq!(saved["account"]["is_operator"], json!(true));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_list_propagates_an_expired_host_session_instead_of_printing_cache() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a host listener");
    let address = listener.local_addr().expect("an address");
    let server = format!("http://{address}");
    let app = axum::Router::new().route(
        "/api/host/spaces",
        axum::routing::get(|| async {
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"code": "unauthorized", "message": "expired"})),
            )
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let directory = tempfile::tempdir().expect("a credential directory");
    let credential = saved_deployment_with_token(
        &directory.path().join("credential.json"),
        &server,
        "expired-token",
        false,
    );
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&credential).unwrap()).unwrap();
    saved["spaces"] = json!([{
        "id": "space-1",
        "address": "cached",
        "name": "Cached",
        "url": "http://cached.localhost:7337",
        "role": "owner",
    }]);
    std::fs::write(&credential, serde_json::to_vec(&saved).unwrap()).unwrap();
    let output = cli(&credential, &["space", "list"], None);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no longer valid"), "{stderr}");
    assert!(stderr.contains("neha login --url"), "{stderr}");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Cached"));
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
                received: Arc::new(Mutex::new(Vec::new())),
                accept_requests: Arc::new(Mutex::new(Vec::new())),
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
        &["login", "--url", &server, "--name", "owner@example.com"],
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

/// `neha operator usage --kind` asks the Deployment for that family, so the
/// text report and `--json` describe the same filtered usage.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn operator_usage_passes_the_family_to_the_deployment() {
    let admin_requests = Arc::new(Mutex::new(Vec::new()));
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
                invitations: Arc::new(Mutex::new(Vec::new())),
                received: Arc::new(Mutex::new(Vec::new())),
                accept_requests: Arc::new(Mutex::new(Vec::new())),
                accounts: Arc::new(Mutex::new(Vec::new())),
                admin_requests: Arc::clone(&admin_requests),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .into_future(),
    );

    let directory = tempfile::tempdir().expect("an operator directory");
    let credential = directory.path().join("credential.json");
    let login = cli(
        &credential,
        &["login", "--url", &server, "--name", "owner@example.com"],
        None,
    );
    assert!(login.status.success(), "{login:?}");
    take_admin_requests(&admin_requests).await;

    let compute = cli(
        &credential,
        &["operator", "usage", "--kind", "compute"],
        None,
    );
    assert!(compute.status.success(), "{compute:?}");
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec!["GET /api/host/admin/usage?period=month&kind=compute".to_owned()]
    );
    let stdout = String::from_utf8_lossy(&compute.stdout);
    assert!(
        stdout.contains("Total cost:                $4.20"),
        "{stdout}"
    );
    assert!(!stdout.contains("Models $"), "{stdout}");
    assert!(!stdout.contains("Calls:"), "{stdout}");

    let model = cli(
        &credential,
        &["operator", "usage", "--kind", "model", "--json"],
        None,
    );
    assert!(model.status.success(), "{model:?}");
    assert_eq!(
        take_admin_requests(&admin_requests).await,
        vec!["GET /api/host/admin/usage?period=month&kind=model".to_owned()]
    );
    let summary: Value = serde_json::from_slice(&model.stdout).expect("the filtered JSON summary");
    assert_eq!(summary["model_cost_micro_usd"], json!(1_000_000));
    assert_eq!(summary["compute_cost_micro_usd"], json!(0));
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
                received: Arc::new(Mutex::new(Vec::new())),
                accept_requests: Arc::new(Mutex::new(Vec::new())),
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
        OWNER_ACCOUNT
    } else {
        MEMBER_ACCOUNT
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
            "owner_account_id": OWNER_ACCOUNT,
            "status": "active",
            "created_at": CREATED_AT,
            "url": host.origin,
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
    if host_token(&headers) != Some("owner-token")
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
            "cookie": recorded_host_cookie(headers),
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
            "owner_account_id": OWNER_ACCOUNT,
            "status": "active",
            "created_at": CREATED_AT,
            "deleted_at": null,
            "url": host.origin,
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
    if host_token(&headers) != Some("member-token")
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
            "cookie": recorded_host_cookie(headers),
        }));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn space_leave_cli_leaves_by_address_or_id_and_updates_the_unified_credential() {
    let (server, space_id, requests) = space_leave_server(StatusCode::NO_CONTENT).await;
    let directory = tempfile::tempdir().expect("a member directory");
    let member = directory.path().join("member.json");
    let host = saved_deployment_with_token(&member, &server, "member-token", false);

    for target in ["work", space_id.as_str()] {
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
        assert!(stdout.contains("private Pages were deleted"), "{stdout}");
        assert!(stdout.contains("new invitation"), "{stdout}");
        assert!(!stdout.contains("member-token"), "{stdout}");
        let saved: Value = serde_json::from_slice(&std::fs::read(&host).unwrap()).unwrap();
        assert!(saved["spaces"].as_array().unwrap().is_empty(), "{saved}");
        assert!(saved["space_id"].is_null(), "{saved}");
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
        let host = saved_deployment_with_token(&member, &server, "member-token", false);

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
        let saved: Value = serde_json::from_slice(&std::fs::read(&host).unwrap()).unwrap();
        assert_eq!(saved["spaces"][0]["address"], json!("work"), "{saved}");
        assert_eq!(saved["space_id"], json!("saved"), "{saved}");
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
    let origin = format!("http://{}", listener.local_addr().expect("an address"));
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            space_member_router(SpaceMemberHost {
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
        .route("/api/space/members", get(space_member_list))
        .route(
            "/api/space/members/{local_user_id}/remove-impact",
            get(space_member_impact),
        )
        .route(
            "/api/space/members/{local_user_id}/remove",
            post(space_member_remove),
        )
        .with_state(host)
}

async fn space_member_list(State(host): State<SpaceMemberHost>, headers: HeaderMap) -> Response {
    host.record("GET", "/api/space/members", &headers).await;
    Json(json!([{
        "local_user_id": "01900000-0000-7000-8000-0000000000aa",
        "account_id": OWNER_ACCOUNT,
        "email": "owner@example.com",
        "username": null,
        "display_name": "Owner",
        "role": "owner",
        "joined_at": CREATED_AT,
        "is_owner": true,
        "is_operator": true,
        "has_authenticator": false,
    }, {
        "local_user_id": host.member_id,
        "account_id": MEMBER_ACCOUNT,
        "email": "member@example.com",
        "username": null,
        "display_name": "Member",
        "role": "member",
        "joined_at": CREATED_AT,
        "is_owner": false,
        "is_operator": false,
        "has_authenticator": false,
    }]))
    .into_response()
}

async fn space_member_impact(
    State(host): State<SpaceMemberHost>,
    AxumPath(local_user_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    host.record(
        "GET",
        &format!("/api/space/members/{local_user_id}/remove-impact"),
        &headers,
    )
    .await;
    Json(json!({
        "owned_bots": 1,
        "shared_bots": 0,
        "affected_other_standing_work": 0,
        "shared_pages_to_archive": 0,
        "private_pages_deleted": 2,
        "groups_needing_successor": 0,
    }))
    .into_response()
}

async fn space_member_remove(
    State(host): State<SpaceMemberHost>,
    AxumPath(local_user_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    host.record(
        "POST",
        &format!("/api/space/members/{local_user_id}/remove"),
        &headers,
    )
    .await;
    if host_token(&headers) != Some("owner-token") {
        return host_refused();
    }
    if local_user_id != host.member_id {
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
            "authorization": headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
        }));
    }
}

async fn take_requests(requests: &Arc<Mutex<Vec<Value>>>) -> Vec<Value> {
    std::mem::take(&mut *requests.lock().await)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn user_list_and_remove_use_the_selected_space_routes() {
    let (server, _space_id, member_id, requests) = space_member_server(SpaceMemberReply {
        status: StatusCode::NO_CONTENT,
        code: "removed",
        message: "removed",
    })
    .await;
    let directory = tempfile::tempdir().expect("an owner directory");
    let owner = directory.path().join("owner.json");
    saved_deployment_with_token(&owner, &server, "owner-token", true);

    let listed = cli(&owner, &["user", "list"], None);
    assert!(listed.status.success(), "{listed:?}");
    let stdout = String::from_utf8_lossy(&listed.stdout);
    assert!(
        stdout.contains("owner") && stdout.contains("Owner"),
        "{stdout}"
    );
    assert!(
        stdout.contains("member") && stdout.contains("Member"),
        "{stdout}"
    );
    assert!(!stdout.contains("owner-token"), "{stdout}");
    assert_eq!(
        take_requests(&requests).await,
        vec![json!({
            "method": "GET",
            "path": "/api/space/members",
            "authorization": "Bearer owner-token",
        })]
    );

    let removed = cli(
        &owner,
        &["user", "remove", "member@example.com", "--yes"],
        None,
    );
    assert!(removed.status.success(), "{removed:?}");
    let stdout = String::from_utf8_lossy(&removed.stdout);
    assert!(
        stdout.contains("Removed Member (member@example.com)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("access and sessions in this Space have ended"),
        "{stdout}"
    );
    assert!(stdout.contains("private Pages were deleted"), "{stdout}");
    assert!(!stdout.contains("owner-token"), "{stdout}");
    assert_eq!(
        take_requests(&requests).await,
        vec![
            json!({"method": "GET", "path": "/api/space/members", "authorization": "Bearer owner-token"}),
            json!({"method": "GET", "path": "/api/space/members", "authorization": "Bearer owner-token"}),
            json!({"method": "GET", "path": format!("/api/space/members/{member_id}/remove-impact"), "authorization": "Bearer owner-token"}),
            json!({"method": "POST", "path": format!("/api/space/members/{member_id}/remove"), "authorization": "Bearer owner-token"}),
        ]
    );

    let member_directory = tempfile::tempdir().expect("a Member directory");
    let member = member_directory.path().join("member.json");
    saved_deployment_with_token(&member, &server, "member-token", false);
    let refused = cli(
        &member,
        &["user", "remove", "member@example.com", "--yes"],
        None,
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("the deployment refused (forbidden)"),
        "{refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn user_remove_treats_pending_cleanup_as_success_and_preserves_refusals() {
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
    ] {
        let (server, _space_id, _member_id, requests) = space_member_server(reply).await;
        let directory = tempfile::tempdir().expect("an owner directory");
        let owner = directory.path().join("owner.json");
        saved_deployment_with_token(&owner, &server, "owner-token", true);
        let removed = cli(
            &owner,
            &["user", "remove", "member@example.com", "--yes"],
            None,
        );
        let stdout = String::from_utf8_lossy(&removed.stdout);
        let stderr = String::from_utf8_lossy(&removed.stderr);
        if reply.code == "cleanup_pending" {
            assert!(removed.status.success(), "{removed:?}");
            assert!(stdout.contains("Removed Member"), "{stdout}");
            assert!(stdout.contains("成员已移除，清理将在后台完成"), "{stdout}");
        } else {
            assert!(!removed.status.success(), "{removed:?}");
            assert!(!stdout.contains("Removed Member"), "{stdout}");
            assert!(stderr.contains(reply.message), "{stderr}");
        }
        assert_eq!(take_requests(&requests).await.len(), 4);
    }
}

fn pending_received(
    id: &str,
    space_id: &str,
    space_name: &str,
    space_address: &str,
) -> ReceivedInvitation {
    ReceivedInvitation {
        id: id.to_owned(),
        space_id: space_id.to_owned(),
        space_address: space_address.to_owned(),
        space_name: space_name.to_owned(),
        inviter: "Owner".to_owned(),
        created_at: CREATED_AT,
        expires_at: EXPIRES_AT,
        taken_name: None,
        refusal: None,
    }
}

async fn received_host(
    received: Vec<ReceivedInvitation>,
) -> (
    String,
    Arc<Mutex<Vec<ReceivedInvitation>>>,
    Arc<Mutex<Vec<Value>>>,
) {
    let received = Arc::new(Mutex::new(received));
    let accept_requests = Arc::new(Mutex::new(Vec::new()));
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
                // Nothing listens here, so the best-effort Space entry fails
                // without changing the accepted invitation's outcome.
                space_base: "http://127.0.0.1:9".to_owned(),
                origin: server.clone(),
                invitations: Arc::new(Mutex::new(Vec::new())),
                received: Arc::clone(&received),
                accept_requests: Arc::clone(&accept_requests),
                accounts: Arc::new(Mutex::new(Vec::new())),
                admin_requests: Arc::new(Mutex::new(Vec::new())),
                sealed_addresses: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .into_future(),
    );
    (server, received, accept_requests)
}

async fn take_accept_requests(requests: &Arc<Mutex<Vec<Value>>>) -> Vec<Value> {
    std::mem::take(&mut *requests.lock().await)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_invitation_sends_its_recipient_and_prints_no_link() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Space listener");
    let address = listener.local_addr().expect("an address");
    let base = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            space_router(Spaced {
                spaces: Arc::new(Mutex::new(Vec::new())),
                base: base.clone(),
                requests: Arc::clone(&requests),
                invitations: Arc::new(Mutex::new(Vec::new())),
            }),
        )
        .into_future(),
    );
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    saved_deployment_with_token(&credential, &base, "host-token", true);

    let empty = cli(&credential, &["invitation", "create", "--to", "  "], None);
    assert!(!empty.status.success(), "{empty:?}");
    assert!(
        String::from_utf8_lossy(&empty.stderr).contains("--to needs an email address"),
        "{empty:?}"
    );

    let created = cli(
        &credential,
        &[
            "invitation",
            "create",
            "--to",
            "Teammate@Example.com",
            "--for",
            "Teammate",
        ],
        None,
    );
    assert!(created.status.success(), "{created:?}");
    let stdout = String::from_utf8_lossy(&created.stdout);
    assert!(
        stdout.contains("Invitation sent to Teammate@Example.com"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("/space-invite#"),
        "a direct invitation prints no link: {stdout}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({
            "label": "Teammate",
            "max_uses": 1,
            "recipient": "Teammate@Example.com",
        })],
        "the recipient goes to the Space verbatim"
    );

    let printed = cli(
        &credential,
        &[
            "invitation",
            "create",
            "--to",
            "teammate@example.com",
            "--json",
        ],
        None,
    );
    assert!(printed.status.success(), "{printed:?}");
    let printed_json: Value = serde_json::from_slice(&printed.stdout).expect("the invitation JSON");
    assert!(
        printed_json["url"].is_null(),
        "a direct invitation has no link: {printed_json}"
    );
    let invitation = &printed_json["invitation"];
    assert!(invitation["id"].is_string(), "{printed_json}");
    let direct_id = invitation["id"]
        .as_str()
        .expect("the direct invitation id")
        .to_owned();
    assert_eq!(invitation["kind"], json!("direct"));
    assert_eq!(invitation["recipient"], json!("teammate@example.com"));
    assert_eq!(invitation["status"], json!("pending"));
    assert_eq!(invitation["max_uses"], json!(1));
    let direct = take_space_invitation_requests(&requests).await;
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0]["recipient"], json!("teammate@example.com"));

    let refused = cli(
        &credential,
        &[
            "invitation",
            "create",
            "--to",
            "teammate@example.com",
            "--max-uses",
            "2",
        ],
        None,
    );
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("--max-uses") && stderr.contains("--to"),
        "the CLI refuses a direct invitation with --max-uses: {stderr}"
    );
    assert!(
        take_space_invitation_requests(&requests).await.is_empty(),
        "the refusal sends no request"
    );

    let linked = cli(
        &credential,
        &["invitation", "create", "--for", "Teammate"],
        None,
    );
    assert!(linked.status.success(), "{linked:?}");
    let stdout = String::from_utf8_lossy(&linked.stdout);
    assert!(
        stdout.contains(&format!("Invitation: {base}/space-invite#one-time")),
        "{stdout}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({"label": "Teammate", "max_uses": 1})]
    );

    let linked_json = cli(
        &credential,
        &["invitation", "create", "--for", "Link JSON", "--json"],
        None,
    );
    assert!(linked_json.status.success(), "{linked_json:?}");
    let created_link: Value = serde_json::from_slice(&linked_json.stdout).expect("the link JSON");
    assert_eq!(
        created_link["url"],
        json!(format!("{base}/space-invite#one-time")),
        "a link invitation keeps its one-time URL in --json"
    );
    let link = &created_link["invitation"];
    let link_id = link["id"]
        .as_str()
        .expect("the link invitation id")
        .to_owned();
    assert_eq!(link["kind"], json!("link"));
    assert_eq!(link["label"], json!("Link JSON"));
    assert!(
        link.get("recipient").is_none(),
        "a link invitation names no recipient: {created_link}"
    );
    assert_eq!(
        take_space_invitation_requests(&requests).await,
        vec![json!({"label": "Link JSON", "max_uses": 1})]
    );

    let listed = cli(&credential, &["invitation", "list"], None);
    assert!(listed.status.success(), "{listed:?}");
    let stdout = String::from_utf8_lossy(&listed.stdout);
    let direct_row = listed_row(&stdout, &direct_id);
    assert!(direct_row.contains("direct"), "{direct_row}");
    assert!(
        direct_row.contains("recipient teammate@example.com"),
        "{direct_row}"
    );
    assert!(direct_row.contains("pending"), "{direct_row}");
    let link_row = listed_row(&stdout, &link_id);
    assert!(link_row.contains("link"), "{link_row}");
    assert!(link_row.contains("for Link JSON"), "{link_row}");
    assert!(!link_row.contains("recipient"), "{link_row}");
}

fn space_invitation_refusal_router(host: SpaceInvitationRefusalHost) -> Router {
    Router::new()
        .route("/api/space/invitations", post(space_invitation_refusal))
        .route(
            "/api/space/invitations/{id}/revoke",
            post(space_invitation_refusal),
        )
        .with_state(host)
}

#[derive(Clone)]
struct SpaceInvitationRefusalHost {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    requests: Arc<Mutex<Vec<Value>>>,
}

async fn space_invitation_refusal(
    State(host): State<SpaceInvitationRefusalHost>,
    Json(body): Json<Value>,
) -> Response {
    host.requests.lock().await.push(body);
    (
        host.status,
        Json(json!({
            "code": host.code,
            "message": host.message,
        })),
    )
        .into_response()
}

async fn space_invitation_refusal_server(
    status: StatusCode,
    code: &'static str,
    message: &'static str,
) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a Space listener");
    let address = listener.local_addr().expect("an address");
    let server = format!("http://{address}");
    let requests = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(
        axum::serve(
            listener,
            space_invitation_refusal_router(SpaceInvitationRefusalHost {
                status,
                code,
                message,
                requests: Arc::clone(&requests),
            }),
        )
        .into_future(),
    );
    (server, requests)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_invitation_refusals_map_each_backend_code() {
    for (status, code, message, hint) in [
        (
            StatusCode::BAD_REQUEST,
            "direct_invitations_unavailable",
            "this deployment does not offer direct invitations",
            "create an invitation link instead",
        ),
        (
            StatusCode::CONFLICT,
            "already_member",
            "that Account is already a Member of this Space",
            "already a Member of this Space",
        ),
        (
            StatusCode::CONFLICT,
            "invitation_already_pending",
            "an invitation for that recipient is already pending",
            "already pending",
        ),
        (
            StatusCode::CONFLICT,
            "invitation_limit_reached",
            "this Space has too many pending direct invitations",
            "limit of pending direct invitations",
        ),
        (
            StatusCode::CONFLICT,
            "conflict",
            "the invitation is no longer pending",
            "the invitation is no longer pending; run `neha invitation list`",
        ),
        (
            StatusCode::NOT_FOUND,
            "not_found",
            "the invitation was not found",
            "the invitation was not found; run `neha invitation list`",
        ),
    ] {
        let (server, requests) = space_invitation_refusal_server(status, code, message).await;
        let directory = tempfile::tempdir().expect("a temporary directory");
        let credential = directory.path().join("credential.json");
        saved_deployment_with_token(&credential, &server, "host-token", true);

        let refused = cli(
            &credential,
            &["invitation", "create", "--to", "ghost"],
            None,
        );
        assert!(!refused.status.success(), "{code}: {refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        for expected in [code, message, hint] {
            assert!(stderr.contains(expected), "{code}: {stderr}");
        }
        assert!(
            !stderr.contains("/__auth") && !stderr.contains("code="),
            "{code}: {stderr}"
        );
        assert!(
            !stderr.contains("neha invitation received"),
            "{code}: {stderr}"
        );
        assert!(refused.stdout.is_empty(), "{code}: {refused:?}");
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![json!({"label": null, "max_uses": 1, "recipient": "ghost"})]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoking_an_invitation_refusal_maps_the_backend_code() {
    for (status, code, message, hint) in [
        (
            StatusCode::CONFLICT,
            "invitation_not_pending",
            "the invitation is no longer pending",
            "the invitation is no longer pending; run `neha invitation list`",
        ),
        (
            StatusCode::NOT_FOUND,
            "not_found",
            "the invitation was not found",
            "the invitation was not found; run `neha invitation list`",
        ),
        (
            StatusCode::CONFLICT,
            "conflict",
            "the invitation is no longer pending",
            "the invitation is no longer pending; run `neha invitation list`",
        ),
    ] {
        let (server, requests) = space_invitation_refusal_server(status, code, message).await;
        let directory = tempfile::tempdir().expect("a temporary directory");
        let credential = directory.path().join("credential.json");
        saved_deployment_with_token(&credential, &server, "host-token", true);

        let invitation_id = Id::new().to_string();
        let refused = cli(&credential, &["invitation", "revoke", &invitation_id], None);
        assert!(!refused.status.success(), "{code}: {refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        for expected in [code, message, hint] {
            assert!(stderr.contains(expected), "{code}: {stderr}");
        }
        assert!(
            !stderr.contains("neha invitation received"),
            "{code}: {stderr}"
        );
        assert!(refused.stdout.is_empty(), "{code}: {refused:?}");
        assert_eq!(
            take_space_invitation_requests(&requests).await,
            vec![json!({})]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn received_invitations_list_accept_and_select_the_space() {
    let invitation_id = Id::new().to_string();
    let studio_id = Id::new().to_string();
    let (server, received, accept_requests) = received_host(vec![pending_received(
        &invitation_id,
        &studio_id,
        "Studio",
        "studio",
    )])
    .await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    saved_deployment_with_token(&credential, &server, "host-token", true);

    let json = cli(&credential, &["invitation", "received", "--json"], None);
    assert!(json.status.success(), "{json:?}");
    let printed: Value = serde_json::from_slice(&json.stdout).expect("the received JSON");
    assert_eq!(
        printed,
        json!({
            "invitations": [{
                "id": invitation_id,
                "space_id": studio_id,
                "space_name": "Studio",
                "space_address": "studio",
                "inviter": "Owner",
                "role": "member",
                "created_at": CREATED_AT,
                "expires_at": EXPIRES_AT,
            }],
        })
    );
    let stdout = String::from_utf8_lossy(&json.stdout);
    assert!(
        stdout.contains("\n  \"invitations\""),
        "the answer is pretty JSON: {stdout}"
    );

    let listed = cli(&credential, &["invitation", "received"], None);
    assert!(listed.status.success(), "{listed:?}");
    let stdout = String::from_utf8_lossy(&listed.stdout);
    let header = stdout.lines().next().expect("the table header");
    for column in ["SPACE", "INVITER", "ROLE", "EXPIRES", "ID"] {
        assert!(header.contains(column), "{stdout}");
    }
    let row = stdout
        .lines()
        .find(|line| line.contains(&invitation_id))
        .expect("the invitation row");
    assert!(
        row.contains("Studio") && row.contains("Owner") && row.contains("member"),
        "{row}"
    );
    assert!(
        row.contains(
            &neha::time::Timestamp::from_microseconds(EXPIRES_AT)
                .expect("an expiry")
                .to_string()
        ),
        "{row}"
    );

    let accepted = cli(&credential, &["invitation", "accept", &invitation_id], None);
    assert!(accepted.status.success(), "{accepted:?}");
    let stdout = String::from_utf8_lossy(&accepted.stdout);
    assert!(stdout.contains("Joined Studio (studio)."), "{stdout}");
    assert!(stdout.contains("URL: http://127.0.0.1:9"), "{stdout}");
    assert!(
        !stdout.contains("/__auth") && !stdout.contains("code="),
        "the one-time handoff URL must not be printed: {stdout}"
    );
    assert_eq!(
        take_accept_requests(&accept_requests).await,
        vec![json!({"id": invitation_id, "body": {}})]
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&credential).expect("the saved credential"))
            .expect("the credential JSON");
    assert_eq!(saved["space_id"], json!(studio_id));
    let spaces = saved["spaces"].as_array().expect("the saved Spaces");
    let joined = spaces
        .iter()
        .find(|space| space["id"] == json!(studio_id))
        .expect("the joined Space is saved");
    assert_eq!(joined["address"], json!("studio"));
    assert_eq!(joined["name"], json!("Studio"));
    assert_eq!(joined["url"], json!("http://127.0.0.1:9"));
    assert_eq!(joined["role"], json!("member"));
    assert!(
        spaces.iter().any(|space| space["id"] == json!("saved")),
        "the previously saved Spaces remain"
    );

    let empty = cli(&credential, &["invitation", "received", "--json"], None);
    assert!(empty.status.success(), "{empty:?}");
    let printed: Value = serde_json::from_slice(&empty.stdout).expect("the empty JSON");
    assert_eq!(printed, json!({"invitations": []}));
    assert!(received.lock().await.is_empty());

    let second_id = Id::new().to_string();
    let lab_id = Id::new().to_string();
    received
        .lock()
        .await
        .push(pending_received(&second_id, &lab_id, "Lab", "lab"));
    let accepted = cli(
        &credential,
        &["invitation", "accept", &second_id, "--json"],
        None,
    );
    assert!(accepted.status.success(), "{accepted:?}");
    let stdout = String::from_utf8_lossy(&accepted.stdout);
    assert!(
        !stdout.contains("/__auth") && !stdout.contains("code="),
        "the one-time handoff URL must not be printed: {stdout}"
    );
    let answer: Value = serde_json::from_slice(&accepted.stdout).expect("the accepted JSON");
    assert_eq!(answer["space"]["id"], json!(lab_id));
    assert_eq!(answer["space"]["name"], json!("Lab"));
    assert_eq!(answer["url"], json!("http://127.0.0.1:9"), "{answer}");
    assert_eq!(answer["url"], answer["space"]["url"], "{answer}");
    assert_eq!(
        answer.as_object().expect("the accepted object").len(),
        2,
        "only the Space and its public URL are printed: {answer}"
    );
    assert_eq!(
        take_accept_requests(&accept_requests).await,
        vec![json!({"id": second_id, "body": {}})]
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&credential).expect("the saved credential"))
            .expect("the credential JSON");
    assert_eq!(saved["space_id"], json!(lab_id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepting_a_received_invitation_with_a_taken_name_asks_for_display_name() {
    let invitation_id = Id::new().to_string();
    let studio_id = Id::new().to_string();
    let mut pending = pending_received(&invitation_id, &studio_id, "Studio", "studio");
    pending.taken_name = Some("Member".to_owned());
    let (server, received, accept_requests) = received_host(vec![pending]).await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    saved_deployment_with_token(&credential, &server, "host-token", true);

    let refused = cli(&credential, &["invitation", "accept", &invitation_id], None);
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("name_taken"), "{stderr}");
    assert!(
        stderr.contains("choose another name for this Space"),
        "{stderr}"
    );
    assert!(stderr.contains("--display-name"), "{stderr}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    assert!(
        !stderr.contains("/__auth") && !stderr.contains("code=") && !stderr.contains("host-token"),
        "{stderr}"
    );
    assert_eq!(
        received.lock().await.len(),
        1,
        "the invitation stays pending"
    );
    assert_eq!(
        take_accept_requests(&accept_requests).await,
        vec![json!({"id": invitation_id, "body": {}})]
    );

    let accepted = cli(
        &credential,
        &[
            "invitation",
            "accept",
            &invitation_id,
            "--display-name",
            "Studio Member",
        ],
        None,
    );
    assert!(accepted.status.success(), "{accepted:?}");
    let stdout = String::from_utf8_lossy(&accepted.stdout);
    assert!(stdout.contains("Joined Studio (studio)."), "{stdout}");
    assert!(stdout.contains("URL: http://127.0.0.1:9"), "{stdout}");
    assert!(
        !stdout.contains("/__auth") && !stdout.contains("code="),
        "{stdout}"
    );
    assert_eq!(
        take_accept_requests(&accept_requests).await,
        vec![json!({"id": invitation_id, "body": {"display_name": "Studio Member"}})]
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&credential).expect("the saved credential"))
            .expect("the credential JSON");
    assert_eq!(saved["space_id"], json!(studio_id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn received_invitation_refusals_map_each_backend_code() {
    for (status, code, message, hint) in [
        (
            StatusCode::CONFLICT,
            "membership_cleanup_pending",
            "the previous Membership is still being cleaned up; try again",
            "wait a moment and run this command again",
        ),
        (
            StatusCode::CONFLICT,
            "already_member",
            "that Account is already a Member of this Space",
            "already a Member of this Space",
        ),
        (
            StatusCode::CONFLICT,
            "invitation_already_pending",
            "an invitation for that recipient is already pending",
            "already pending",
        ),
        (
            StatusCode::BAD_REQUEST,
            "direct_invitations_unavailable",
            "this deployment does not offer direct invitations",
            "create an invitation link instead",
        ),
        (
            StatusCode::CONFLICT,
            "invitation_limit_reached",
            "this Space has too many pending direct invitations",
            "limit of pending direct invitations",
        ),
        (
            StatusCode::CONFLICT,
            "conflict",
            "the invitation is no longer pending",
            "the invitation is no longer pending; run `neha invitation received`",
        ),
    ] {
        let invitation_id = Id::new().to_string();
        let mut pending =
            pending_received(&invitation_id, &Id::new().to_string(), "Studio", "studio");
        pending.refusal = Some(InvitationRefusal {
            status,
            code,
            message,
        });
        let (server, received, accept_requests) = received_host(vec![pending]).await;
        let directory = tempfile::tempdir().expect("a temporary directory");
        let credential = directory.path().join("credential.json");
        saved_deployment_with_token(&credential, &server, "host-token", true);

        let refused = cli(&credential, &["invitation", "accept", &invitation_id], None);
        assert!(!refused.status.success(), "{code}: {refused:?}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        for expected in [code, message, hint] {
            assert!(stderr.contains(expected), "{code}: {stderr}");
        }
        assert!(!stderr.contains("neha invitation list"), "{code}: {stderr}");
        assert!(
            !stderr.contains("/__auth")
                && !stderr.contains("code=")
                && !stderr.contains("host-token"),
            "{code}: {stderr}"
        );
        assert!(refused.stdout.is_empty(), "{code}: {refused:?}");
        assert_eq!(
            received.lock().await.len(),
            1,
            "{code}: the invitation stays pending"
        );
        assert_eq!(
            take_accept_requests(&accept_requests).await.len(),
            1,
            "{code}: the accept request was sent once"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn declining_a_received_invitation_clears_it_and_explains_a_stale_id() {
    let invitation_id = Id::new().to_string();
    let (server, received, _accept_requests) = received_host(vec![pending_received(
        &invitation_id,
        &Id::new().to_string(),
        "Studio",
        "studio",
    )])
    .await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    saved_deployment_with_token(&credential, &server, "host-token", true);

    let declined = cli(
        &credential,
        &["invitation", "decline", &invitation_id],
        None,
    );
    assert!(declined.status.success(), "{declined:?}");
    let stdout = String::from_utf8_lossy(&declined.stdout);
    assert!(
        stdout.contains(&format!("Declined the invitation {invitation_id}.")),
        "{stdout}"
    );
    assert!(received.lock().await.is_empty());

    let again = cli(
        &credential,
        &["invitation", "decline", &invitation_id],
        None,
    );
    assert!(!again.status.success(), "{again:?}");
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(stderr.contains("no longer pending"), "{stderr}");
    assert!(stderr.contains("invitation_not_pending"), "{stderr}");
    assert!(
        stderr.contains("run `neha invitation received`"),
        "{stderr}"
    );

    let missing_id = Id::new().to_string();
    let missing = cli(&credential, &["invitation", "accept", &missing_id], None);
    assert!(!missing.status.success(), "{missing:?}");
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("invitation was not found"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn received_invitation_commands_ask_an_unverified_account_to_verify_its_email() {
    let invitation_id = Id::new().to_string();
    let (server, received, _accept_requests) = received_host(vec![pending_received(
        &invitation_id,
        &Id::new().to_string(),
        "Studio",
        "studio",
    )])
    .await;
    let directory = tempfile::tempdir().expect("a temporary directory");
    let credential = directory.path().join("credential.json");
    saved_deployment_with_token(&credential, &server, "member-token", false);
    let id = invitation_id.as_str();
    for arguments in [
        vec!["invitation", "received"],
        vec!["invitation", "accept", id],
        vec!["invitation", "decline", id],
    ] {
        let output = cli(&credential, &arguments, None);
        assert!(!output.status.success(), "{arguments:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("neha email verify"),
            "{arguments:?}: {stderr}"
        );
        assert!(
            stderr.contains("email_unverified"),
            "{arguments:?}: {stderr}"
        );
        assert!(!stderr.contains("member-token"), "{arguments:?}: {stderr}");
        assert!(output.stdout.is_empty(), "{arguments:?}: {output:?}");
    }
    assert_eq!(
        received.lock().await.len(),
        1,
        "an unverified Account cannot consume the invitation"
    );
}
