//! Exercises the built CLI against a real Space and a fake Provider.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use axum::Router;
use axum::response::Response;
use axum::routing::{get, post};
use neha::time::Timestamp;
use serde_json::json;

mod approvals;
mod attention;
mod bots;
mod groups;
mod identity;
mod models;
mod skills;

mod files_access;

mod local_computers;
#[cfg(target_os = "linux")]
mod local_stop;

mod questions;
mod standing_work;
mod subagents;

async fn question_bot() -> (QuestionBot, Script) {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");
    let bot = first_word(&field(&created, "Created Bot "));
    let computer = field(&created, "Computer:");

    (
        QuestionBot {
            _server: server,
            home,
            credential,
            chat,
            bot,
            computer,
            provider_task,
            _directory: directory,
        },
        script,
    )
}

const PASSWORD: &str = "correct horse battery";
/// The value the Vault tests put in `NEHA_VAULT_VALUE`.
const VAULT_VALUE: &str = "deploy-key-4f2c-9a11";
const BIN: &str = env!("CARGO_BIN_EXE_neha");

/// A running `neha serve`, kept alive until it drops.
pub(crate) struct SpaceProcess {
    child: Child,
    lines: mpsc::Receiver<String>,
    output: String,
}

impl SpaceProcess {
    /// Reads this Space's stdout until it prints this line.
    fn expect_line(&mut self, expected: &str) {
        let mut output = std::mem::take(&mut self.output);
        if output.lines().any(|line| line == expected) {
            self.output = output;
            return;
        }
        read_until_matching(&self.lines, &mut output, &format!("`{expected}`"), |line| {
            line == expected
        });
        self.output = output;
    }
}

impl Drop for SpaceProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts `neha serve` and waits for its address, and its invitation on a
/// fresh Space.
pub(crate) fn serve(home: &Path) -> (SpaceProcess, String, Option<String>) {
    serve_on(home, 0)
}

/// Starts `neha serve` on one loopback port, so a test can restart a Space at
/// the address its Computers already saved; port 0 picks a free one.
///
/// A Space that printed its address and then died would fail a test's next
/// command with a bare "Connection refused", so its health endpoint is probed
/// before the fixture is handed back. A start that fails is retried; when
/// every attempt fails, the panic carries the Space's own stderr.
pub(crate) fn serve_on(home: &Path, port: u16) -> (SpaceProcess, String, Option<String>) {
    serve_on_with(home, port, None)
}

/// Starts a Space whose `PATH` does not contain `bubblewrap`, to exercise the
/// Hosted Computer's availability check.
fn serve_without_bwrap(home: &Path) -> (SpaceProcess, String, Option<String>) {
    serve_on_with(home, 0, Some(std::ffi::OsStr::new("/nonexistent")))
}

/// Starts `neha serve` and asserts it refuses, without opening the home.
fn refused_serve(environment: &[(&str, &str)]) -> String {
    let directory = tempfile::tempdir().unwrap();
    // A refused start must not open the home: this file would be cleared if it
    // did.
    let marker = directory.path().join("tmp").join("marker");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, b"keep").unwrap();
    let stderr = refused_serve_at(directory.path(), environment);
    assert!(marker.is_file(), "the refused start opened the Space home");
    stderr
}

/// Runs the real CLI with one home and asserts it never prints a listener.
fn refused_serve_at(home: &Path, environment: &[(&str, &str)]) -> String {
    refused_serve_on_port_at(home, 0, environment)
}

/// Runs the real CLI on one port and asserts it never prints a listener.
fn refused_serve_on_port_at(home: &Path, port: u16, environment: &[(&str, &str)]) -> String {
    let port = port.to_string();
    let mut command = Command::new(BIN);
    command
        .args(["serve", "--port", port.as_str()])
        .env("NEHA_HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env_remove("NEHA_PUBLIC_URL")
        .env_remove("NEHA_DOMAIN")
        .env_remove("NEHA_TRUSTED_PROXIES");
    for name in [
        "NEHA_DEPLOYMENT_MODE",
        "NEHA_DATABASE_URL",
        "NEHA_PG_INIT_DATABASE_URL",
        "NEHA_PG_RUNTIME_ROLE",
        "NEHA_KEK",
        "NEHA_KEK_FILE",
        "NEHA_MASTER_KEY",
        "NEHA_MAIL_URL",
        "NEHA_MAIL_TOKEN",
        "NEHA_MAIL_FROM",
        "NEHA_SMTP_URL",
        "NEHA_TEST_ALLOW_SQLITE_CLUSTER",
    ] {
        command.env_remove(name);
    }
    for (name, value) in environment {
        command.env(name, value);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                panic!("neha serve did not refuse the configuration");
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let output = child.wait_with_output().unwrap();
    assert!(!status.success());
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("Neha is listening"),
        "a refused start printed a listener"
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_listener_beyond_loopback_refuses_to_start_without_a_public_origin() {
    let stderr = refused_serve(&[("NEHA_BIND", "0.0.0.0")]);
    assert!(
        stderr.contains("loopback development listener"),
        "unexpected refusal: {stderr}"
    );
}

#[test]
fn a_plain_public_origin_refuses_before_the_home_opens() {
    let stderr = refused_serve(&[
        ("NEHA_BIND", "0.0.0.0"),
        ("NEHA_PUBLIC_URL", "http://space.example.com"),
    ]);
    assert!(
        stderr.contains("loopback development listener"),
        "unexpected refusal: {stderr}"
    );
}

#[test]
fn an_unusable_proxy_list_refuses_before_the_home_opens() {
    let stderr = refused_serve(&[("NEHA_TRUSTED_PROXIES", "not a host")]);
    assert!(
        stderr.contains("NEHA_TRUSTED_PROXIES"),
        "unexpected refusal: {stderr}"
    );
}

#[test]
fn two_mail_transports_refuse_to_start() {
    let directory = tempfile::tempdir().unwrap();
    let stderr = refused_serve_at(
        directory.path(),
        &[
            ("NEHA_MAIL_URL", "https://api.resend.com/emails"),
            ("NEHA_SMTP_URL", "smtp://127.0.0.1:1025"),
        ],
    );
    assert!(
        stderr.contains("set NEHA_MAIL_URL or NEHA_SMTP_URL, not both"),
        "unexpected refusal: {stderr}"
    );
}

#[test]
fn a_malformed_mail_transport_refuses_before_an_occupied_port_is_bound() {
    let directory = tempfile::tempdir().unwrap();
    // Occupy the port the CLI is asked to serve on: only a configuration
    // check that runs before the bind can report the mail refusal.
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("an occupied port");
    let port = occupied.local_addr().expect("the occupied port").port();
    let stderr = refused_serve_on_port_at(
        directory.path(),
        port,
        &[
            ("NEHA_MAIL_URL", "https://api.resend.com/emails"),
            ("NEHA_SMTP_URL", "smtp://127.0.0.1:1025"),
        ],
    );
    assert!(
        stderr.contains("set NEHA_MAIL_URL or NEHA_SMTP_URL, not both"),
        "unexpected refusal: {stderr}"
    );
    assert!(
        !stderr.contains("cannot bind"),
        "the mail configuration is reported before the listener binds: {stderr}"
    );

    let stderr = refused_serve_on_port_at(
        directory.path(),
        port,
        &[("NEHA_SMTP_URL", "https://relay.example.com:465")],
    );
    assert!(
        stderr.contains("the SMTP URL must be an smtp or smtps URL"),
        "unexpected refusal: {stderr}"
    );
    assert!(
        !stderr.contains("cannot bind"),
        "the mail configuration is reported before the listener binds: {stderr}"
    );
}

#[test]
fn a_misconfigured_smtp_transport_refuses_to_start() {
    let directory = tempfile::tempdir().unwrap();
    let stderr = refused_serve_at(
        directory.path(),
        &[(
            "NEHA_SMTP_URL",
            "https://relay-user:relay-secret@example.com",
        )],
    );
    assert!(
        stderr.contains("the SMTP URL must be an smtp or smtps URL"),
        "unexpected refusal: {stderr}"
    );
    assert!(
        !stderr.contains("relay-secret"),
        "the relay password stayed out of stderr: {stderr}"
    );

    let stderr = refused_serve_at(
        directory.path(),
        &[
            (
                "NEHA_SMTP_URL",
                "smtp://relay-user:relay-secret@smtp.example.com:587",
            ),
            ("NEHA_MAIL_FROM", "not a mailbox"),
        ],
    );
    assert!(
        stderr.contains("the email From address is not valid"),
        "unexpected refusal: {stderr}"
    );
    assert!(
        !stderr.contains("relay-secret"),
        "the relay password stayed out of stderr: {stderr}"
    );
}

/// A deployment configured with an SMTP relay starts and serves its health
/// endpoint, so the env wiring accepts the loopback relay and the From value.
#[test]
fn an_smtp_transport_starts_the_deployment() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let (_space, url, _invite) = serve_with_environment(
        &home,
        &[
            ("NEHA_SMTP_URL", "smtp://127.0.0.1:1025"),
            ("NEHA_MAIL_FROM", "Neha <no-reply@example.com>"),
        ],
    );
    assert!(
        url.starts_with("http://127.0.0.1:"),
        "the SMTP-configured deployment serves its address: {url}"
    );
}

#[test]
fn a_cluster_requires_a_valid_kek_before_the_home_opens() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("config.toml"),
        "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n\
         endpoint = \"http://127.0.0.1:8333\"\n",
    )
    .unwrap();
    let stderr = refused_serve_at(
        directory.path(),
        &[
            ("NEHA_DEPLOYMENT_MODE", "cluster"),
            (
                "NEHA_DATABASE_URL",
                "postgres://user:password@127.0.0.1:1/neha",
            ),
        ],
    );
    assert!(
        stderr.contains("requires NEHA_KEK or NEHA_KEK_FILE"),
        "unexpected refusal: {stderr}"
    );

    let stderr = refused_serve_at(
        directory.path(),
        &[
            ("NEHA_DEPLOYMENT_MODE", "cluster"),
            (
                "NEHA_DATABASE_URL",
                "postgres://user:password@127.0.0.1:1/neha",
            ),
            ("NEHA_KEK", "not-a-key"),
        ],
    );
    assert!(stderr.contains("NEHA_KEK must be 32 bytes"), "{stderr}");
    assert!(!stderr.contains("not-a-key"), "{stderr}");
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread")]
async fn a_postgres_deployment_with_a_valid_kek_enforces_master_key_rls() {
    let Some(database_url) = neha_space::test_support::postgres::test_database_url() else {
        eprintln!("skipping PostgreSQL startup: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let admin = sqlx::PgPool::connect(&database_url).await.unwrap();
    let suffix = neha::id::Id::new().to_string().replace('-', "");
    let schema = format!("neha_cli_{suffix}");
    let role = format!("neha_cli_{suffix}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE ROLE {role} LOGIN PASSWORD 'neha_test'"
    )))
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&admin)
        .await
        .unwrap();

    let mut owner_url = reqwest::Url::parse(&database_url).unwrap();
    owner_url
        .query_pairs_mut()
        .append_pair("options", &format!("-c search_path={schema},public"));
    let mut runtime_url = owner_url.clone();
    runtime_url.set_username(&role).unwrap();
    runtime_url.set_password(Some("neha_test")).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        "[storage]\nbackend = \"s3\"\nbucket = \"neha\"\nregion = \"us-east-1\"\n\
         endpoint = \"http://127.0.0.1:1\"\n",
    )
    .unwrap();
    let kek = "42".repeat(32);
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let public_url = format!("http://127.0.0.1:{port}");
    let (server, _url, _invite) = serve_on_with_environment(
        &home,
        port,
        None,
        &[
            ("NEHA_DEPLOYMENT_MODE", "standalone"),
            ("NEHA_PUBLIC_URL", public_url.as_str()),
            ("NEHA_DATABASE_URL", runtime_url.as_str()),
            ("NEHA_PG_INIT_DATABASE_URL", owner_url.as_str()),
            ("NEHA_PG_RUNTIME_ROLE", role.as_str()),
            ("NEHA_KEK", kek.as_str()),
            ("NEHA_WORKERS_DISABLED", "true"),
            ("NEHA_GATEWAY_SECRET", "cluster-test-secret"),
            ("NEHA_BIND", "127.0.0.1"),
            ("NEHA_LOG", "off"),
            ("AWS_ACCESS_KEY_ID", "neha"),
            ("AWS_SECRET_ACCESS_KEY", "neha-secret"),
            ("AWS_ENDPOINT_URL", "http://127.0.0.1:1"),
        ],
    );
    let pool = sqlx::PgPool::connect(owner_url.as_str()).await.unwrap();
    let version: i64 = sqlx::query_scalar("SELECT version FROM neha_schema")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(version, neha_space::SCHEMA_VERSION);
    let (enabled, forced): (bool, bool) = sqlx::query_as(
        "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
         WHERE oid = 'space_master_keys'::regclass",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(enabled && forced);
    let policy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_policies WHERE schemaname = current_schema() \
         AND tablename = 'space_master_keys' AND policyname = 'neha_space_isolation')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(policy);
    drop(server);
    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
}

/// Records the Supervisor create request for one Hosted Computer.
async fn record_worker_request(
    axum::extract::State(requests): axum::extract::State<Arc<Mutex<Vec<serde_json::Value>>>>,
    headers: axum::http::HeaderMap,
    body: String,
) -> axum::http::StatusCode {
    requests
        .lock()
        .expect("the supervisor probe")
        .push(serde_json::json!({
            "path": "/v1/workers",
            "authorization": headers
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
            "body": serde_json::from_str::<serde_json::Value>(&body)
                .unwrap_or(serde_json::Value::Null),
        }));
    axum::http::StatusCode::OK
}

/// Starts a fake Supervisor that records every worker create request.
async fn fake_supervisor() -> (
    String,
    Arc<Mutex<Vec<serde_json::Value>>>,
    tokio::task::JoinHandle<()>,
) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/workers", post(record_worker_request))
        .with_state(Arc::clone(&requests));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the fake Supervisor listens");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (url, requests, task)
}

/// A Space started from the CLI must use the Supervisor its deployment names.
#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_computer_asks_the_configured_supervisor() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (supervisor_url, requests, supervisor_task) = fake_supervisor().await;
    let (server, _url, invite) = serve_with_environment(
        &home,
        &[
            ("NEHA_WORKER_SUPERVISOR_URL", supervisor_url.as_str()),
            ("NEHA_WORKER_SUPERVISOR_TOKEN", "test-supervisor-token"),
        ],
    );
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &["computer", "create", "--name", "Build Box"],
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !requests.lock().expect("the supervisor probe").is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            panic!("the Space never asked the Supervisor named by its environment");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let request = requests.lock().expect("the supervisor probe").remove(0);
    assert_eq!(request["path"], "/v1/workers");
    assert_eq!(request["authorization"], "Bearer test-supervisor-token");
    assert!(
        request["body"]["computer"].is_string(),
        "the create request names no Computer: {request}"
    );
    drop(server);
    supervisor_task.abort();
}

/// Starts `neha serve` with one loopback port and extra environment.
fn serve_with_environment(
    home: &Path,
    environment: &[(&str, &str)],
) -> (SpaceProcess, String, Option<String>) {
    serve_on_with_environment(home, 0, None, environment)
}

/// Starts `neha serve` on one loopback port with an optional `PATH` override.
fn serve_on_with(
    home: &Path,
    port: u16,
    path: Option<&std::ffi::OsStr>,
) -> (SpaceProcess, String, Option<String>) {
    serve_on_with_environment(home, port, path, &[])
}

fn serve_on_with_environment(
    home: &Path,
    port: u16,
    path: Option<&std::ffi::OsStr>,
    environment: &[(&str, &str)],
) -> (SpaceProcess, String, Option<String>) {
    let mut failures = String::new();
    for attempt in 1..=3 {
        match serve_once(home, port, path, environment) {
            Ok(space) => return space,
            Err(error) => {
                eprintln!("neha serve failed on start {attempt}:\n{error}");
                failures.push_str(&format!("start {attempt}:\n{error}\n"));
            }
        }
    }

    panic!("neha serve did not start after 3 attempts:\n{failures}");
}

/// Returns the loopback port a Space URL names.
fn space_port(url: &str) -> u16 {
    url.rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("the Space URL has no port: {url}"))
}

/// Returns the stable Local origin behind the loopback listener address.
fn canonical_local_origin(home: &Path, url: &str) -> String {
    format!(
        "http://{}:{}",
        neha_host::local_domain(home),
        space_port(url)
    )
}

/// Returns the selected Space's home inside the unified Deployment layout.
fn deployed_space_home(home: &Path, credential: &Path) -> PathBuf {
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(credential).expect("the saved credential"))
            .expect("the credential JSON");
    let id = saved["space_id"].as_str().expect("the selected Space id");
    home.join("spaces").join(id)
}

/// Starts one `neha serve` and waits until it answers on its own address.
fn serve_once(
    home: &Path,
    port: u16,
    path: Option<&std::ffi::OsStr>,
    environment: &[(&str, &str)],
) -> Result<(SpaceProcess, String, Option<String>), String> {
    let mut command = Command::new(BIN);
    command
        .args(["serve", "--port", &port.to_string()])
        .env("NEHA_HOME", home)
        // The Space writes its one-use pairing ticket into the per-user
        // configuration directory; keep that inside the fixture.
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        // A fixture's worker mode is the test's choice, not the host's.
        .env_remove("NEHA_WORKER_SUPERVISOR_URL")
        .env_remove("NEHA_WORKER_SUPERVISOR_TOKEN")
        .env_remove("NEHA_WORKER_ALWAYS_ON")
        .env_remove("NEHA_WORKER_IDLE_SECONDS")
        // A fixture's mail transport is the test's choice, not the host's.
        .env_remove("NEHA_MAIL_URL")
        .env_remove("NEHA_MAIL_TOKEN")
        .env_remove("NEHA_MAIL_FROM")
        .env_remove("NEHA_SMTP_URL")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in environment {
        command.env(name, value);
    }
    // Keep the Space from finding the fixture's bubblewrap when a test asks
    // for a machine that cannot provide Hosted.
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot run neha serve: {error}"))?;
    let received = line_reader(child.stdout.take().unwrap());
    // The Space's stderr is kept, so a start that fails can report why.
    let errors = Arc::new(Mutex::new(Vec::new()));
    {
        let stderr = child.stderr.take().unwrap();
        let errors = Arc::clone(&errors);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                errors.lock().expect("the stderr buffer").push(line);
            }
        });
    }

    let mut url = None;
    let mut invite = None;
    let mut output = String::new();
    while url.is_none() || invite.is_none() {
        let line = match received.recv_timeout(Duration::from_secs(10)) {
            Ok(line) => line,
            Err(error) => {
                return Err(serve_failure(
                    &mut child,
                    &errors,
                    format!("it did not print its address and invitation: {error}"),
                ));
            }
        };
        output.push_str(&line);
        output.push('\n');
        if let Some(address) = line.strip_prefix("Neha is listening on ") {
            url = Some(address.to_owned());
        }
        if let Some(link) = line.strip_prefix("Setup: ") {
            invite = Some(link.to_owned());
        }
        if url.is_some() && invite.is_none() {
            // A Space that already has its Admin prints no invitation.
            match received.recv_timeout(Duration::from_millis(300)) {
                Ok(next) if next.starts_with("Setup: ") => {
                    invite = Some(next.trim_start_matches("Setup: ").to_owned());
                }
                Ok(next) => {
                    output.push_str(&next);
                    output.push('\n');
                    break;
                }
                Err(_) => break,
            }
        }
    }
    let url = url.expect("the address was read");

    // A Space that printed its address may still die before it serves; prove
    // the port answers before a test's first command can race it.
    if !serves_health(&mut child, &url) {
        return Err(serve_failure(
            &mut child,
            &errors,
            format!("it did not answer /healthz on {url}"),
        ));
    }

    Ok((
        SpaceProcess {
            child,
            lines: received,
            output,
        },
        url,
        invite,
    ))
}

/// Sends `GET /healthz` to one advertised address until it answers.
///
/// The probe is a bounded blocking socket, so it proves the port accepts a
/// connection before a test's first command needs it. It gives up when the
/// Space exits or the attempts run out.
fn serves_health(child: &mut Child, url: &str) -> bool {
    use std::io::{Read as _, Write as _};

    let address = url.strip_prefix("http://").unwrap_or(url);
    let request = format!("GET /healthz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    for _ in 0..50 {
        if child.try_wait().is_ok_and(|status| status.is_some()) {
            return false;
        }
        if std::net::TcpStream::connect(address).is_ok_and(|mut stream| {
            if stream.write_all(request.as_bytes()).is_err() {
                return false;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut response = String::new();
            stream.read_to_string(&mut response).is_ok_and(|_| {
                response.starts_with("HTTP/1.1 200") || response.starts_with("HTTP/1.1 307")
            })
        }) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    false
}

/// Kills one failed Space and explains why it failed, with its stderr.
fn serve_failure(
    child: &mut Child,
    errors: &Mutex<Vec<String>>,
    reason: impl std::fmt::Display,
) -> String {
    let exited = child
        .try_wait()
        .ok()
        .flatten()
        .map(|status| format!(" (it exited: {status})"))
        .unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    let stderr = errors.lock().expect("the stderr buffer").join("\n");
    if stderr.is_empty() {
        format!("{reason}{exited}")
    } else {
        format!("{reason}{exited}\nstderr:\n{stderr}")
    }
}

pub(crate) fn cli(home: &Path, credential: &Path, arguments: &[&str]) -> Output {
    cli_in(None, home, credential, arguments)
}

/// Runs the CLI with extra environment variables.
pub(crate) fn cli_with_env(
    home: &Path,
    credential: &Path,
    arguments: &[&str],
    environment: &[(&str, &str)],
) -> Output {
    let mut command = cli_command(home, credential);
    command.args(arguments).envs(environment.iter().copied());
    command.output().expect("neha runs")
}

/// The environment every CLI command in these tests runs with.
fn cli_command(home: &Path, credential: &Path) -> Command {
    let mut command = Command::new(BIN);
    command
        .env("NEHA_HOME", home)
        .env("NEHA_CREDENTIAL", credential)
        .env("NEHA_PROVIDER_KEY", "sk-test")
        .env("NEHA_PASSWORD", PASSWORD)
        // An SSH Computer test names its own sources and target; a
        // developer's shell environment must not pick them.
        .env_remove("NEHA_SSH_KEY_FILE")
        .env_remove("NEHA_SSH_PASSPHRASE")
        .env_remove("NEHA_SSH_PASSWORD");

    command
}

/// Runs the CLI, optionally from another directory than this test's.
fn cli_in(directory: Option<&Path>, home: &Path, credential: &Path, arguments: &[&str]) -> Output {
    let mut command = cli_command(home, credential);
    command.args(arguments);
    if let Some(directory) = directory {
        command.current_dir(directory);
    }

    command.output().expect("neha runs")
}

/// Runs the CLI with a Vault value in its environment, as a script supplies
/// one.
fn cli_with_vault_value(home: &Path, credential: &Path, value: &str, arguments: &[&str]) -> Output {
    let mut command = cli_command(home, credential);
    command.args(arguments).env("NEHA_VAULT_VALUE", value);

    command.output().expect("neha runs")
}

/// Runs a Vault command with a value in the environment and returns its stdout.
fn run_with_vault_value(home: &Path, credential: &Path, value: &str, arguments: &[&str]) -> String {
    let output = cli_with_vault_value(home, credential, value, arguments);
    assert!(
        output.status.success(),
        "`neha {}` failed:\nstdout: {}\nstderr: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8_lossy(&output.stdout).into_owned()
}

pub(crate) fn run(home: &Path, credential: &Path, arguments: &[&str]) -> String {
    let output = cli(home, credential, arguments);
    assert!(
        output.status.success(),
        "`neha {}` failed:\nstdout: {}\nstderr: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Reads a piped stream line by line on its own thread, and hands the lines
/// over until the receiving end goes away.
fn line_reader(stream: impl std::io::Read + Send + 'static) -> mpsc::Receiver<String> {
    let (lines, received) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });

    received
}

/// Reads a daemon's stderr, echoing each line so a failure stays diagnosable.
fn error_reader(stream: impl std::io::Read + Send + 'static) -> mpsc::Receiver<String> {
    let (lines, received) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            eprintln!("[computer stderr] {line}");
            if lines.send(line).is_err() {
                break;
            }
        }
    });

    received
}

/// Starts the CLI in the background and returns readers of its stdout and
/// stderr.
fn spawn_cli(
    home: &Path,
    credential: &Path,
    arguments: &[&str],
) -> (Child, mpsc::Receiver<String>, mpsc::Receiver<String>) {
    let mut child = cli_command(home, credential)
        .args(arguments)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("neha runs");
    let stdout = line_reader(child.stdout.take().unwrap());
    let stderr = line_reader(child.stderr.take().unwrap());

    (child, stdout, stderr)
}

/// Reads a background CLI's stdout until it prints this line, appending to
/// `output`.
fn read_until(lines: &mpsc::Receiver<String>, output: &mut String, expected: &str) {
    read_until_matching(lines, output, &format!("`{expected}`"), |line| {
        line == expected
    });
}

/// Reads a background CLI's stdout until a line satisfies `matches`, appends
/// every line it read to `output`, and returns the matching line.
fn read_until_matching(
    lines: &mpsc::Receiver<String>,
    output: &mut String,
    describe: &str,
    matches: impl Fn(&str) -> bool,
) -> String {
    loop {
        let line = lines
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("the CLI did not print {describe}:\n{output}"));
        output.push_str(&line);
        output.push('\n');
        if matches(&line) {
            return line;
        }
    }
}

/// Returns the first word of a field a command printed.
fn first_word(field: &str) -> String {
    field
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Returns the File id under the Bot Message whose text is `text`.
fn bot_file_id(read: &str, text: &str) -> String {
    let lines: Vec<&str> = read.lines().collect();
    let position = lines
        .iter()
        .position(|line| line.contains("Bot:") && line.contains(text))
        .unwrap_or_else(|| panic!("no Bot Message says {text:?}:\n{read}"));
    lines[position + 1]
        .trim()
        .strip_prefix("file ")
        .unwrap_or_else(|| panic!("the Message after {text:?} names no File:\n{read}"))
        .to_owned()
}

/// Waits for a background CLI and returns whether it succeeded and all stdout.
fn finish(mut child: Child, lines: mpsc::Receiver<String>, output: String) -> (bool, String) {
    let status = child.wait().expect("neha exits");
    let mut output = output;
    while let Ok(line) = lines.recv_timeout(Duration::from_secs(10)) {
        output.push_str(&line);
        output.push('\n');
    }

    (status.success(), output)
}

fn field(output: &str, prefix: &str) -> String {
    output
        .lines()
        .find_map(|line| line.trim().strip_prefix(prefix))
        .unwrap_or_else(|| panic!("`{output}` has no line starting with `{prefix}`"))
        .trim()
        .to_owned()
}

async fn fake_provider() -> (String, tokio::task::JoinHandle<()>) {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from fake\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n",
    );
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || async move {
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(body))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task)
}

/// A Space that serves one File's bytes and names it in no header.
async fn unnamed_file_server(bytes: &'static [u8]) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route("/api/files/{file}", get(move || async move { bytes }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}"), task)
}

#[derive(Clone, Debug)]
enum ScriptedReply {
    Text(String),
    /// Answers once the test releases it, so a run can be held open.
    Hold(String),
    Tool {
        name: String,
        arguments: serde_json::Value,
    },
    /// One assistant message with several tool calls, in order.
    Tools(Vec<(String, serde_json::Value)>),
    Fail,
    /// Refuses the next request as larger than the Model's context, so the run
    /// compacts the Chat and retries.
    TooLarge,
}

/// The SSE body that answers a request with one text.
fn text_body(text: &str) -> String {
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}}}}]}}\n\ndata: [DONE]\n\n",
        serde_json::to_string(text).unwrap()
    )
}

/// The SSE body that answers a request with several tool calls in one step.
fn tool_body(index: usize, calls: &[(String, serde_json::Value)]) -> String {
    let mut body = String::new();
    for (position, (name, arguments)) in calls.iter().enumerate() {
        let chunk = serde_json::json!({"choices":[{"delta":{"tool_calls":[{
            "index": position,
            "id": format!("call-{index}-{position}"),
            "type": "function",
            "function": {
                "name": name,
                "arguments": serde_json::to_string(arguments).unwrap(),
            }
        }]}}]});
        body.push_str(&format!("data: {chunk}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    body
}

/// Lets each held reply finish when the test releases it.
#[derive(Clone)]
struct Gate(Arc<tokio::sync::Semaphore>);

impl Gate {
    fn new() -> Self {
        Self(Arc::new(tokio::sync::Semaphore::new(0)))
    }

    /// Lets one held reply finish.
    fn release(&self) {
        self.0.add_permits(1);
    }

    async fn wait(&self) {
        // Spend the permit: one release lets one held reply finish.
        if let Ok(permit) = self.0.acquire().await {
            permit.forget();
        }
    }
}

/// The replies a fake Provider gives, one per request in the order queued.
#[derive(Clone)]
struct Script {
    replies: tokio::sync::mpsc::UnboundedSender<ScriptedReply>,
    gate: Gate,
    requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Script {
    fn push(&self, reply: ScriptedReply) {
        self.replies
            .send(reply)
            .expect("the fake Provider is still running");
    }

    /// Answers the next request with this text.
    fn say(&self, text: &str) {
        self.push(ScriptedReply::Text(text.to_owned()));
    }

    /// Answers the next request with one tool call.
    fn call(&self, name: &str, arguments: serde_json::Value) {
        self.push(ScriptedReply::Tool {
            name: name.to_owned(),
            arguments,
        });
    }

    /// Answers the next request with several tool calls in one step.
    fn calls(&self, calls: &[(&str, serde_json::Value)]) {
        self.push(ScriptedReply::Tools(
            calls
                .iter()
                .map(|(name, arguments)| ((*name).to_owned(), arguments.clone()))
                .collect(),
        ));
    }

    /// Refuses the next request, so its run fails.
    fn fail(&self) {
        self.push(ScriptedReply::Fail);
    }

    /// Refuses the next request as larger than the Model's context.
    fn too_large(&self) {
        self.push(ScriptedReply::TooLarge);
    }

    /// Answers the next request with this text, once the test releases it.
    fn hold(&self, text: &str) {
        self.push(ScriptedReply::Hold(text.to_owned()));
    }

    /// Lets the oldest held reply finish.
    fn release(&self) {
        self.gate.release();
    }

    /// How many requests the fake Provider has received.
    fn requests(&self) -> usize {
        self.requests.load(std::sync::atomic::Ordering::SeqCst)
    }
}

async fn scripted_provider() -> (String, Script, tokio::task::JoinHandle<()>) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (replies, queued) = tokio::sync::mpsc::unbounded_channel::<ScriptedReply>();
    let queued = Arc::new(tokio::sync::Mutex::new(queued));
    let requests = Arc::new(AtomicUsize::new(0));
    let script_requests = Arc::clone(&requests);
    let gate = Gate::new();
    let script_gate = gate.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let queued = Arc::clone(&queued);
            let requests = Arc::clone(&requests);
            let gate = gate.clone();
            async move {
                let index = requests.fetch_add(1, Ordering::SeqCst);
                let reply =
                    tokio::time::timeout(Duration::from_secs(10), queued.lock().await.recv())
                        .await
                        .expect("the fake Provider got more requests than the script answers")
                        .expect("the script is closed");
                let body = match reply {
                    ScriptedReply::Text(text) => text_body(&text),
                    ScriptedReply::Hold(text) => {
                        gate.wait().await;
                        text_body(&text)
                    }
                    ScriptedReply::Fail => {
                        // A rejected request is not retried, so the run fails once.
                        return Response::builder()
                            .status(400)
                            .body(axum::body::Body::from("the fake Provider refused"))
                            .unwrap();
                    }
                    ScriptedReply::TooLarge => {
                        // The model client reads a 413 as "the input is too
                        // large", which makes the run compact and retry.
                        return Response::builder()
                            .status(413)
                            .header("content-type", "application/json")
                            .body(axum::body::Body::from(
                                "{\"error\":\"context length exceeded\"}",
                            ))
                            .unwrap();
                    }
                    ScriptedReply::Tool { name, arguments } => {
                        tool_body(index, &[(name, arguments)])
                    }
                    ScriptedReply::Tools(calls) => tool_body(index, &calls),
                };
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (
        format!("http://{addr}/v1"),
        Script {
            replies,
            gate: script_gate,
            requests: script_requests,
        },
        task,
    )
}

/// Serves a model list for one Provider's discovery, as its endpoint would.
fn models_endpoint(models: &'static str) -> (String, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let body = format!(r#"{{"data":{models}}}"#);
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                break;
            };
            let mut request = [0_u8; 8192];
            let _ = std::io::Read::read(&mut stream, &mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
        }
    });
    (format!("http://{addr}/v1"), handle)
}

/// Runs a Local-Computer test only where this machine can fence a Bot.
///
/// `NEHA_TEST_BWRAP` is the gate, as for the runtime's own fence tests. Once
/// it is set, a sandbox that cannot start makes the test fail with
/// bubblewrap's own error: CI promises the real path, so a broken sandbox
/// must be red instead of silently skipped.
fn local_computer_ready() -> bool {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping the Local-Computer test: NEHA_TEST_BWRAP is not set");
        return false;
    }
    let probe = tempfile::tempdir().unwrap();
    if let Err(error) = neha_computer::LocalRuntime::machine(probe.path().join("probe")) {
        panic!("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox: {error}");
    }

    true
}

/// Waits up to ten seconds for a state the real processes reach on their own.
///
/// The wait is bounded and re-checks the condition; it never opens a window a
/// later assertion depends on.
fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits for `computer list` to show one Local Computer online, and returns
/// the listing that showed it.
fn wait_for_computer_online(home: &Path, credential: &Path, computer: &str) -> String {
    let mut listing = String::new();
    wait_until("the Computer to come online", || {
        listing = run(home, credential, &["computer", "list"]);
        listing.lines().any(|line| {
            line.starts_with(&format!("{computer}  "))
                && line.contains("  local  ")
                && line.contains("  online  ")
        })
    });

    listing
}

/// Waits for `computer list` to show one Local Computer offline.
fn wait_for_computer_offline(home: &Path, credential: &Path, computer: &str) {
    wait_until("the Computer to go offline", || {
        run(home, credential, &["computer", "list"])
            .lines()
            .any(|line| {
                line.starts_with(&format!("{computer}  "))
                    && line.contains("  local  ")
                    && line.contains("  offline  ")
            })
    });
}

/// The machine-side environment one `neha computer` command resolves its
/// defaults from: the Space home (the pairing ticket lives there), the machine
/// user's home (the default Workspace root lives there), and the configuration
/// directory.
struct MachineEnv {
    space_home: PathBuf,
    user_home: PathBuf,
    computer_home: PathBuf,
}

impl MachineEnv {
    /// A machine whose directories all live under `machine`.
    fn under(space_home: &Path, machine: &Path) -> Self {
        Self {
            space_home: space_home.to_path_buf(),
            user_home: machine.join("user"),
            computer_home: machine.join("config"),
        }
    }

    /// The Workspace root this machine saved for one Space.
    fn saved_workspace(&self, space_url: &str) -> PathBuf {
        let saved: serde_json::Value = serde_json::from_slice(
            &std::fs::read(self.config_path()).expect("the machine saved its pairing"),
        )
        .expect("the saved pairing is JSON");
        let spaces = saved["spaces"]
            .as_array()
            .expect("the saved pairing is version 2");
        let space = spaces
            .iter()
            .find(|space| space["space_url"] == space_url || space["space_key"] == space_url)
            .expect("the pairing saved this Space's Workspace");
        PathBuf::from(
            space["workspace"]
                .as_str()
                .expect("the pairing names its Workspace"),
        )
    }

    /// The pairing this machine saved.
    fn config_path(&self) -> PathBuf {
        self.computer_home.join("computer.json")
    }

    /// Adds this machine's directories to a command.
    fn apply(&self, command: &mut Command) {
        command
            .env("NEHA_HOME", &self.space_home)
            .env("HOME", &self.user_home)
            .env("NEHA_COMPUTER_HOME", &self.computer_home)
            // The Space and this machine are the same machine, so they share
            // one configuration tree; pairing finds the Space's ticket there.
            // The fixture's own HOME also isolates the machine-wide physical
            // control lock, which every daemon of one user shares in production.
            .env("XDG_CONFIG_HOME", self.space_home.join("xdg"));
    }
}

/// Runs one machine-side `neha computer` command for a machine, and returns
/// both of its streams.
fn computer_command(machine: &MachineEnv, credential: &Path, arguments: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.args(arguments).env("NEHA_CREDENTIAL", credential);
    machine.apply(&mut command);
    command.output().expect("neha computer runs")
}

/// Returns every pairing ticket a Space wrote under its configuration tree.
///
/// The fixture gives `neha serve` an `XDG_CONFIG_HOME` under the Space's home,
/// and the Space writes `$XDG_CONFIG_HOME/neha/spaces/<space-key>/local-computer.ticket`.
fn space_tickets(space_home: &Path) -> Vec<PathBuf> {
    let spaces = space_home.join("xdg").join("neha").join("spaces");
    let Ok(entries) = std::fs::read_dir(spaces) else {
        return Vec::new();
    };
    let mut tickets: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path().join("local-computer.ticket"))
        .filter(|path| path.is_file())
        .collect();
    tickets.sort();
    tickets
}

/// Returns the one pairing ticket waiting for this Space.
fn ticket_path(space_home: &Path) -> PathBuf {
    let tickets = space_tickets(space_home);
    assert_eq!(
        tickets.len(),
        1,
        "the Space must write exactly one pairing ticket: {tickets:?}"
    );
    tickets.into_iter().next().expect("the ticket was counted")
}

/// A machine-side `neha computer pair` or `neha computer run`, killed on drop.
struct ComputerDaemon {
    child: Option<Child>,
    lines: mpsc::Receiver<String>,
    output: String,
    errors: mpsc::Receiver<String>,
    error_output: String,
}

impl ComputerDaemon {
    /// Starts a machine-side command for one machine.
    fn spawn(machine: &MachineEnv, credential: &Path, arguments: &[&str]) -> Self {
        Self::spawn_with_env(machine, credential, arguments, &[])
    }

    /// Starts a machine-side command with extra environment variables.
    fn spawn_with_env(
        machine: &MachineEnv,
        credential: &Path,
        arguments: &[&str],
        environment: &[(&str, &str)],
    ) -> Self {
        let mut command = Command::new(BIN);
        command
            .args(arguments)
            .env("NEHA_CREDENTIAL", credential)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        machine.apply(&mut command);
        for (name, value) in environment {
            command.env(name, value);
        }
        let mut child = command.spawn().expect("neha computer starts");
        let lines = line_reader(child.stdout.take().unwrap());
        let errors = error_reader(child.stderr.take().unwrap());

        Self {
            child: Some(child),
            lines,
            output: String::new(),
            errors,
            error_output: String::new(),
        }
    }

    /// Reads this daemon's stdout until it prints this line.
    fn expect_line(&mut self, expected: &str) {
        let mut output = std::mem::take(&mut self.output);
        read_until_matching(&self.lines, &mut output, &format!("`{expected}`"), |line| {
            line == expected
        });
        self.output = output;
    }

    /// Reads this daemon's stderr until its structured event says `event` for
    /// `reason`, and returns that event record.
    ///
    /// The daemon reports a refused channel as a JSON diagnostic line;
    /// matching its fields proves the refusal was handled without depending on
    /// human-readable wording.
    fn expect_error_event(&mut self, event: &str, reason: &str) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "the daemon did not report event {event:?} reason {reason:?}; stderr:\n{}",
                self.error_output
            );
            match self
                .errors
                .recv_timeout(remaining.min(Duration::from_millis(500)))
            {
                Ok(line) => {
                    let record = serde_json::from_str::<serde_json::Value>(&line).ok();
                    self.error_output.push_str(&line);
                    self.error_output.push('\n');
                    if let Some(record) = record
                        && record["target"] == "neha::computer"
                        && record["event"] == event
                        && record["reason"] == reason
                    {
                        return record;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!(
                        "the daemon's stderr closed before event {event:?}; stderr:\n{}",
                        self.error_output
                    );
                }
            }
        }
    }

    /// Stops the daemon and waits for it to go.
    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Whether the daemon process is still running.
    fn is_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }
}

impl Drop for ComputerDaemon {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Starts a Space with an Admin and, when asked, a Provider, then restarts it
/// on the same port.
///
/// Only a Space that already has an Admin writes the zero-code pairing ticket,
/// so the restart is what a User does after signing in; keeping the address is
/// what lets the saved CLI credential keep working.
fn space_with_admin(directory: &Path, provider: Option<&str>) -> (SpaceProcess, String) {
    let home = directory.join("home");
    let credential = directory.join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    if let Some(provider) = provider {
        run(
            &home,
            &credential,
            &[
                "provider",
                "add",
                "--base-url",
                provider,
                "--model",
                "test-model",
            ],
        );
    }

    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&credential).expect("the saved unified credential"))
            .expect("the credential JSON");
    let url = saved["url"]
        .as_str()
        .expect("the saved deployment origin")
        .to_owned();
    let port = space_port(&url);
    drop(server);
    let (mut server, restarted_url, _invite) = serve_on(&home, port);
    assert_eq!(
        space_port(&restarted_url),
        port,
        "the Space restarts on the port its Computers save"
    );
    let tickets = space_tickets(&home);
    assert_eq!(
        tickets.len(),
        1,
        "a Space with an Admin writes one zero-code pairing ticket: {tickets:?}"
    );
    server.expect_line("Pair this PC: neha computer pair");

    (server, url)
}

/// One Local Computer paired into a Space, with its daemon running.
struct PairedComputer {
    daemon: ComputerDaemon,
    machine: MachineEnv,
    computer: String,
    /// The default Workspace root this machine resolves to.
    workspace: PathBuf,
    /// What `computer pair` printed.
    paired: String,
    /// The `computer list` line that showed it online.
    listed: String,
}

/// Pairs one more machine into a running Space and starts its daemon.
///
/// The first pairing consumes the ticket file `neha serve` wrote; a later
/// machine asks the Space for its own ticket through the signed-in CLI.
fn pair_computer(home: &Path, credential: &Path, url: &str, machine: &Path) -> PairedComputer {
    pair_computer_to(home, credential, url, machine, None)
}

/// Like [`pair_computer`], with an explicit Workspace root when one is given.
///
/// `None` leaves the root at the machine's default for that Space
/// (`$HOME/.neha/computer-workspaces/<slug>`); `Some` proves `--workspace`
/// overrides it.
fn pair_computer_to(
    home: &Path,
    credential: &Path,
    url: &str,
    machine: &Path,
    workspace: Option<&Path>,
) -> PairedComputer {
    let machine = MachineEnv::under(home, machine);
    // The CLI scans the configuration tree for the ticket the Space wrote, so
    // the first machine spends it; a later machine finds none and asks the
    // Space for one through its signed-in CLI.
    let mut arguments = vec!["computer", "pair", "--yes", "--space", url];
    if let Some(workspace) = workspace {
        arguments.push("--workspace");
        arguments.push(workspace.to_str().unwrap());
    }
    let output = computer_command(&machine, credential, &arguments);
    assert!(
        output.status.success(),
        "`neha computer pair --yes` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let paired = String::from_utf8_lossy(&output.stdout).into_owned();
    let computer = first_word(&field(&paired, "Paired Computer "));
    let saved = machine.saved_workspace(url);
    let workspace = std::fs::canonicalize(workspace.unwrap_or(&saved))
        .expect("pairing created the Workspace root");

    // Pairing only saves the configuration; serving the Space is its own
    // command, exactly as a User starts it.
    let mut daemon = ComputerDaemon::spawn(&machine, credential, &["computer", "run"]);
    daemon.expect_line(&format!("Computer {computer} is running for {url}."));
    daemon.expect_line(&format!("Workspace root: {}", workspace.display()));
    let listed = wait_for_computer_online(home, credential, &computer);

    PairedComputer {
        daemon,
        machine,
        computer,
        workspace,
        paired,
        listed,
    }
}

/// A Space with a paired Local Computer, its running daemon, and one Bot on it.
///
/// The daemon is declared first so it is stopped before the Space it serves:
/// dropping the Space under a connected daemon would print a channel failure.
struct LocalComputer {
    daemon: ComputerDaemon,
    /// The Space the Computer is paired to; dropping it stops the Space.
    server: Option<SpaceProcess>,
    home: PathBuf,
    credential: PathBuf,
    machine: MachineEnv,
    /// The machine's Workspace root, resolved as the daemon resolved it.
    workspace: PathBuf,
    url: String,
    /// What pairing and the first commands printed.
    paired: String,
    listed: String,
    created: String,
    computer: String,
    bot: String,
    chat: String,
    /// Holds the fixture's scratch directory until the processes are gone.
    directory: tempfile::TempDir,
}

impl LocalComputer {
    /// Returns the fixture's scratch directory.
    fn path(&self) -> &Path {
        self.directory.path()
    }

    /// Stops the Space and starts it again on the same address, without
    /// waiting for the Computer to reconnect.
    fn restart_space_only(&mut self) {
        let port = space_port(&self.url);
        drop(self.server.take());
        let (server, url, _invite) = serve_on(&self.home, port);
        assert_eq!(
            space_port(&url),
            space_port(&self.url),
            "the Space restarts on its own port"
        );
        self.server = Some(server);
    }

    /// Stops the Space and starts it again on the same address.
    ///
    /// The daemon reconnects by itself, as it does for a User restarting
    /// `neha serve`; the saved CLI session keeps working because the address
    /// does not change.
    fn restart_space(&mut self) {
        let port = space_port(&self.url);
        drop(self.server.take());
        let (server, url, _invite) = serve_on(&self.home, port);
        assert_eq!(
            space_port(&url),
            space_port(&self.url),
            "the Space restarts on its own port"
        );
        self.server = Some(server);
        wait_for_computer_online(&self.home, &self.credential, &self.computer);
    }
}

/// Quotes one argument for the shell line `script` runs.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// One interactive `neha` command on a pseudo-terminal.
///
/// The approval card is only printed when stdin is a terminal; `script(1)`
/// gives the child a pty and forwards a test's answer to it, so a test reads
/// the real card and answers it exactly as a User does.
struct TtyCli {
    child: Option<Child>,
    stdin: Option<std::process::ChildStdin>,
    lines: mpsc::Receiver<String>,
    errors: mpsc::Receiver<String>,
    output: String,
}

/// Returns whether this machine can give a command a pseudo-terminal.
fn tty_available() -> bool {
    Command::new("script")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

impl TtyCli {
    /// Starts one CLI command on a pseudo-terminal.
    fn spawn(home: &Path, credential: &Path, arguments: &[&str]) -> Self {
        let line = std::iter::once(BIN.to_owned())
            .chain(arguments.iter().map(|argument| shell_quote(argument)))
            .collect::<Vec<_>>()
            .join(" ");
        let mut child = Command::new("script")
            .args(["-qec", &line, "/dev/null"])
            .env("NEHA_HOME", home)
            .env("NEHA_CREDENTIAL", credential)
            .env("NEHA_PROVIDER_KEY", "sk-test")
            .env("NEHA_PASSWORD", PASSWORD)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("script runs");
        let lines = line_reader(child.stdout.take().unwrap());
        let errors = line_reader(child.stderr.take().unwrap());
        let stdin = child.stdin.take();

        Self {
            child: Some(child),
            stdin,
            lines,
            errors,
            output: String::new(),
        }
    }

    /// Reads the terminal until a line contains `needle`, and returns that line.
    fn expect_containing(&mut self, needle: &str) -> String {
        let mut output = std::mem::take(&mut self.output);
        let line = read_until_matching(
            &self.lines,
            &mut output,
            &format!("a line containing `{needle}`"),
            |line| line.contains(needle),
        );
        self.output = output;

        line
    }

    /// Answers the card with one line of input.
    fn answer(&mut self, answer: &str) {
        use std::io::Write as _;
        let stdin = self.stdin.as_mut().expect("the terminal is open");
        writeln!(stdin, "{answer}").expect("the terminal takes the answer");
        stdin.flush().expect("the terminal takes the answer");
    }

    /// Waits for the command to end, and returns its success and all output.
    fn finish(mut self) -> (bool, String) {
        // Closing the input does not end the command; the child exits on its
        // own after its final line, and `script` follows it.
        drop(self.stdin.take());
        let mut output = std::mem::take(&mut self.output);
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(10)) {
            output.push_str(&line);
            output.push('\n');
        }
        let status = self.child.take().expect("the terminal runs").wait();
        while let Ok(line) = self.errors.recv_timeout(Duration::from_millis(50)) {
            output.push_str(&line);
            output.push('\n');
        }

        (status.is_ok_and(|status| status.success()), output)
    }
}

impl Drop for TtyCli {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Waits until `run show` reports one run in `status`, and returns that view.
fn wait_for_run_status(home: &Path, credential: &Path, run_id: &str, status: &str) -> String {
    let mut shown = String::new();
    wait_until("the run to change status", || {
        shown = run(home, credential, &["run", "show", run_id]);
        shown
            .lines()
            .any(|line| line == format!("Run {run_id}: {status}"))
    });

    shown
}

/// Returns the run and approval ids a non-TTY `chat send` left waiting.
fn waiting_run(sent: &str) -> (String, String) {
    let advice = sent
        .lines()
        .find(|line| line.starts_with("run ") && line.contains("is waiting for approval"))
        .unwrap_or_else(|| panic!("`chat send` must report the waiting run:\n{sent}"));
    let run_id = advice
        .split_whitespace()
        .nth(1)
        .expect("the waiting line names the run")
        .to_owned();
    let approval = advice
        .split_once("is waiting for approval ")
        .expect("the waiting line names the approval")
        .1
        .split(|character: char| character == ';' || character.is_whitespace())
        .next()
        .expect("the waiting line names the approval")
        .to_owned();

    (run_id, approval)
}

/// Returns the run and Question ids a non-TTY `chat send` left waiting.
fn waiting_question(sent: &str) -> (String, String) {
    let advice = sent
        .lines()
        .find(|line| line.starts_with("run ") && line.contains("is waiting for question"))
        .unwrap_or_else(|| panic!("`chat send` must report the waiting Question:\n{sent}"));
    let run_id = advice
        .split_whitespace()
        .nth(1)
        .expect("the waiting line names the run")
        .to_owned();
    let question = advice
        .split_once("is waiting for question ")
        .expect("the waiting line names the Question")
        .1
        .split(|character: char| character == ';' || character.is_whitespace())
        .next()
        .expect("the waiting line names the Question")
        .to_owned();

    (run_id, question)
}

/// Returns the run and credential request ids a non-TTY `chat send` left
/// waiting.
fn waiting_credential(sent: &str) -> (String, String) {
    let advice = sent
        .lines()
        .find(|line| line.starts_with("run ") && line.contains("is waiting for credential request"))
        .unwrap_or_else(|| {
            panic!("`chat send` must report the waiting credential request:\n{sent}")
        });
    let run_id = advice
        .split_whitespace()
        .nth(1)
        .expect("the waiting line names the run")
        .to_owned();
    let request = advice
        .split_once("is waiting for credential request ")
        .expect("the waiting line names the credential request")
        .1
        .split(|character: char| character == ';' || character.is_whitespace())
        .next()
        .expect("the waiting line names the credential request")
        .to_owned();

    (run_id, request)
}

/// Answers the first-use approval a Bot on a Local Computer asks for.
///
/// The first Computer action of a Bot on a Local Computer always asks, whatever
/// rules exist, so the fixture spends it on a harmless command: tests that use
/// [`local_computer`] then act as a User who has already approved the first use.
fn approve_first_use(home: &Path, credential: &Path, chat: &str, script: &Script) {
    script.call("shell", serde_json::json!({"command": "printf first-use"}));
    script.say("The first use is approved.");
    let sent = run(
        home,
        credential,
        &["chat", "send", "--chat", chat, "first use"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let allowed = run(home, credential, &["approval", "allow", &approval]);
    assert!(
        allowed.contains(&format!("Allowed {approval} for run {run_id}.")),
        "{allowed}"
    );
    wait_for_run_status(home, credential, &run_id, "succeeded");
}

/// Pairs a Local Computer into a fresh Space and creates one Bot on it, then
/// approves the Bot's first use of the Computer.
fn local_computer(directory: tempfile::TempDir, provider: &str, script: &Script) -> LocalComputer {
    let computer = bare_local_computer(directory, provider);
    approve_first_use(&computer.home, &computer.credential, &computer.chat, script);

    computer
}

/// Pairs a Local Computer into a fresh Space and creates one Bot on it.
///
/// The pairing and the Bot creation take the paths a User takes, and the Bot
/// names the Local Computer explicitly because a new Bot defaults to Hosted.
/// A `directory` outside `/tmp` keeps the sandbox's fresh `/tmp` out of a
/// fence assertion.
fn bare_local_computer(directory: tempfile::TempDir, provider: &str) -> LocalComputer {
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url) = space_with_admin(directory.path(), Some(provider));
    let paired = pair_computer(&home, &credential, &url, &directory.path().join("machine"));
    let created = run(
        &home,
        &credential,
        &["bot", "create", "Scout", "--computer", "local"],
    );
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");
    assert_eq!(
        field(&created, "Computer:"),
        paired.computer,
        "an explicit Local Computer creates the Bot there"
    );
    assert!(
        paired.listed.lines().any(|line| {
            line.starts_with(&format!("{}  ", paired.computer))
                && line.contains("  local  ")
                && line.contains("  online  ")
        }),
        "`computer list` shows the paired Local Computer: {}",
        paired.listed
    );

    LocalComputer {
        daemon: paired.daemon,
        server: Some(server),
        home,
        credential,
        machine: paired.machine,
        workspace: paired.workspace,
        url,
        paired: paired.paired,
        listed: paired.listed,
        created,
        computer: paired.computer,
        bot,
        chat,
        directory,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_works_on_its_computer_with_tools() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "write_file",
        serde_json::json!({"path": "hello.txt", "content": "hello neha"}),
    );
    script.call("read_file", serde_json::json!({"path": "hello.txt"}));
    script.say("The file says hello neha.");
    script.call("shell", serde_json::json!({"command": "printf 42"}));
    script.say("The command printed 42.");

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let computer = field(&created, "Computer:");
    let chat = field(&created, "Chat:");

    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "make hello.txt"],
    );
    assert!(sent.contains("The file says hello neha."), "{sent}");
    let run_id = field(&sent, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(shown.contains("write_file"), "{shown}");
    assert!(shown.contains("read_file"), "{shown}");
    assert!(shown.contains("hello neha"), "{shown}");
    let workspace = deployed_space_home(&home, &credential)
        .join("workspaces")
        .join(&computer)
        .join(&bot);
    assert_eq!(
        std::fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "hello neha"
    );

    let followed = cli(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "--follow", "run printf 42"],
    );
    let stdout = String::from_utf8_lossy(&followed.stdout);
    let stderr = String::from_utf8_lossy(&followed.stderr);
    assert!(followed.status.success(), "stderr: {stderr}");
    assert!(stdout.contains("The command printed 42."), "{stdout}");
    assert!(stderr.contains("shell"), "stderr: {stderr}");
    let second_run = field(&stdout, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let shown = run(&home, &credential, &["run", "show", &second_run]);
    assert!(shown.contains("shell"), "{shown}");
    assert!(shown.contains("42"), "{shown}");

    let _ = chat;
    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_plan_prints_what_the_bot_planned() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "plan",
        serde_json::json!({"entries": [
            {"title": "Read the receipts", "state": "done"},
            {"title": "Buy the pass", "state": "doing"},
        ]}),
    );
    script.call(
        "plan",
        serde_json::json!({"entries": [
            {"title": "Read the receipts", "state": "done"},
            {"title": "Buy the pass", "state": "done"},
            {"title": "Email finance", "state": "pending"},
        ]}),
    );
    script.say("Done.");

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    run(&home, &credential, &["bot", "create", "Scout"]);

    let sent = run(&home, &credential, &["chat", "send", "do the work"]);
    assert!(sent.contains("Done."), "{sent}");
    let run_id = field(&sent, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();

    // `run plan` prints the newest list the record holds, with each line's
    // state; it writes nothing, so a second read prints the same answer.
    let plan = run(&home, &credential, &["run", "plan", &run_id]);
    assert!(
        plan.starts_with(&format!("Plan for run {run_id}: 2 of 3 done\n")),
        "{plan}"
    );
    assert!(plan.contains("  [done] Read the receipts"), "{plan}");
    assert!(plan.contains("  [done] Buy the pass"), "{plan}");
    assert!(plan.contains("  [pending] Email finance"), "{plan}");
    let again = run(&home, &credential, &["run", "plan", &run_id]);
    assert_eq!(again, plan, "the command changes nothing");

    // A Run that kept no plan says so.
    script.say("No plan needed.");
    let plain = run(&home, &credential, &["chat", "send", "just answer"]);
    let plain_id = field(&plain, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let plan = run(&home, &credential, &["run", "plan", &plain_id]);
    assert!(plan.contains(": no plan"), "{plan}");

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_runs_a_space_and_chats_with_a_bot() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (provider, provider_task) = fake_provider().await;

    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");

    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    assert!(run(&home, &credential, &["whoami"]).contains("Ada"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&credential).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &provider,
            "--model",
            "test-model",
        ],
    );
    assert!(run(&home, &credential, &["model", "list"]).contains("test-model"));

    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = field(&created, "Created Bot ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let chat = field(&created, "Chat:");
    assert!(run(&home, &credential, &["bot", "list"]).contains("Scout"));
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("workspace"), "{shown}");

    // The Bot the test made is the one `chat send` uses without an identifier.
    run(&home, &credential, &["bot", "primary", "set", &bot]);
    let sent = run(&home, &credential, &["chat", "send", "hello"]);
    assert!(sent.contains("Hello from fake"), "{sent}");

    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains("User: hello"), "{read}");
    assert!(read.contains("Bot: Hello from fake"), "{read}");

    let run_id = field(&sent, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let shown_run = run(&home, &credential, &["run", "show", &run_id]);
    assert!(shown_run.contains("succeeded"), "{shown_run}");

    drop(server);

    let (restarted, new_url, _) = serve(&home);
    let root = canonical_local_origin(&home, &new_url);
    std::fs::remove_file(&credential).unwrap();
    run(
        &home,
        &credential,
        &["login", "--name", "Ada", "--url", &root],
    );
    let read_again = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read_again.contains("Hello from fake"), "{read_again}");

    // The sealed Provider key and the recorded history still work after a
    // restart.
    let sent_again = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "again"],
    );
    assert!(sent_again.contains("Hello from fake"), "{sent_again}");
    drop(restarted);

    provider_task.abort();
    assert!(!url.is_empty());
}

/// The code an Authenticator shows for a base32 key at a time step (RFC
/// 6238), worked out here from the specification rather than the Space's own
/// code.
fn authenticator_code_at(secret: &str, step: u64) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    let seed = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .unwrap();
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(&seed).unwrap();
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let binary = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    format!("{:06}", binary % 1_000_000)
}

/// The current time step.
fn now_step() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 30
}

/// A code the Space has not seen: the nearest step within its skew that is
/// past every step `used` holds, which it then records. A code passes once,
/// and the Space never takes a step older than the last one it took.
fn fresh_code(secret: &str, used: &mut Vec<u64>) -> String {
    let now = now_step();
    let step = [now, now + 1]
        .into_iter()
        .find(|step| used.iter().all(|taken| taken < step))
        .expect("a step ahead of the last used one");
    used.push(step);
    authenticator_code_at(secret, step)
}

/// A code the seed never shows at the current step: the fresh one with its
/// first digit flipped.
fn wrong_code(secret: &str) -> String {
    let right = authenticator_code_at(secret, now_step());
    format!(
        "{}{}",
        if right.starts_with('0') { '1' } else { '0' },
        &right[1..]
    )
}

/// The CLI turns an Authenticator on with a code and signs in with one after
/// the password. Removal needs a code as well; the Space's own test covers it,
/// as a third code would wait for the next step.
#[test]
fn the_cli_turns_on_an_authenticator_and_signs_in_with_a_code() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    // The key appears once, and one code turns the Authenticator on.
    let setup = run(&home, &credential, &["authenticator", "setup"]);
    let secret = setup
        .lines()
        .find_map(|line| line.strip_prefix("Key: "))
        .expect("the setup prints a key")
        .to_owned();
    assert!(setup.contains("otpauth://totp/Ada?secret="), "{setup}");
    let mut used = Vec::new();
    let confirmed = run(
        &home,
        &credential,
        &["authenticator", "confirm", &fresh_code(&secret, &mut used)],
    );
    assert!(confirmed.contains("Authenticator is on"), "{confirmed}");

    // A password alone no longer signs in; a wrong code is refused, and the
    // code from the app signs the terminal in.
    let root = canonical_local_origin(&home, &url);
    let login = ["login", "--name", "Ada", "--url", &root];
    let without_code = cli_command(&home, &credential)
        .args(login)
        .env_remove("NEHA_AUTHENTICATOR_CODE")
        .output()
        .unwrap();
    assert!(
        !without_code.status.success(),
        "a password alone earns no session: {}",
        String::from_utf8_lossy(&without_code.stdout)
    );
    let refused = cli_command(&home, &credential)
        .args(login)
        .env("NEHA_AUTHENTICATOR_CODE", wrong_code(&secret))
        .output()
        .unwrap();
    assert!(!refused.status.success(), "a wrong code is refused");
    let signed_in = cli_command(&home, &credential)
        .args(login)
        .env("NEHA_AUTHENTICATOR_CODE", fresh_code(&secret, &mut used))
        .output()
        .unwrap();
    assert!(
        signed_in.status.success(),
        "{}",
        String::from_utf8_lossy(&signed_in.stderr)
    );
    assert!(
        String::from_utf8_lossy(&signed_in.stdout).contains("Signed in"),
        "the code signs the terminal in"
    );
    let who = run(&home, &credential, &["whoami"]);
    assert!(who.contains("Ada"), "{who}");

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_message_queues_behind_the_run_in_progress_and_prints_its_place() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    // The test holds the runs open, so each Message sees the place the Space
    // recorded for it instead of racing a timer.
    script.hold("First reply.");
    script.hold("Second reply.");
    script.say("Third reply.");

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    run(&home, &credential, &["bot", "create", "Scout"]);

    // The first request starts and holds the Bot while the Provider answers.
    let (first, first_lines, _) = spawn_cli(&home, &credential, &["chat", "send", "first"]);
    let mut first_output = String::new();
    read_until(&first_lines, &mut first_output, "running");
    // `running` only says the Run's start is recorded. Wait until it has asked
    // the Provider so the held reply is in flight.
    wait_until("the first run to ask the Provider", || {
        script.requests() >= 1
    });

    // A Message sent with `--queue` waits behind the working Run without
    // stopping it.
    let (second, second_lines, _) =
        spawn_cli(&home, &credential, &["chat", "send", "--queue", "second"]);
    let mut second_output = String::new();
    read_until(&second_lines, &mut second_output, "queued (position 2)");
    // The first Run keeps its held reply and answers before the second starts.
    script.release();
    read_until(&first_lines, &mut first_output, "First reply.");
    read_until(&second_lines, &mut second_output, "running");
    wait_until("the second run to ask the Provider", || {
        script.requests() >= 2
    });

    // A third Message queues behind the second Run the same way.
    let (third, third_lines, _) =
        spawn_cli(&home, &credential, &["chat", "send", "--queue", "third"]);
    let mut third_output = String::new();
    read_until(&third_lines, &mut third_output, "queued (position 2)");
    script.release();

    let (first_ok, first_output) = finish(first, first_lines, first_output);
    let (second_ok, second_output) = finish(second, second_lines, second_output);
    let (third_ok, third_output) = finish(third, third_lines, third_output);

    assert!(first_ok, "the first send failed:\n{first_output}");
    assert!(first_output.contains("First reply."), "{first_output}");
    assert!(second_ok, "the second send failed:\n{second_output}");
    assert!(second_output.contains("Second reply."), "{second_output}");
    assert!(third_ok, "the third send failed:\n{third_output}");
    assert!(third_output.contains("Third reply."), "{third_output}");
    assert_eq!(
        script.requests(),
        3,
        "three Runs asked the Provider once each"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steer_command_joins_the_run_in_progress() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    script.hold("First reply.");
    script.say("Reply after the steer.");

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    run(&home, &credential, &["bot", "create", "Scout"]);

    let (first, first_lines, _) = spawn_cli(&home, &credential, &["chat", "send", "first"]);
    let mut first_output = String::new();
    read_until(&first_lines, &mut first_output, "running");
    wait_until("the first run to ask the Provider", || {
        script.requests() >= 1
    });

    // `--steer` joins the working Run; the command says so and then follows
    // that same Run to its answer.
    let (second, second_lines, _) =
        spawn_cli(&home, &credential, &["chat", "send", "--steer", "second"]);
    let mut second_output = String::new();
    read_until(&second_lines, &mut second_output, "steered");
    script.release();

    let (first_ok, first_output) = finish(first, first_lines, first_output);
    let (second_ok, second_output) = finish(second, second_lines, second_output);
    assert!(first_ok, "the first send failed:\n{first_output}");
    assert!(second_ok, "the steered send failed:\n{second_output}");
    assert!(
        first_output.contains("Reply after the steer."),
        "{first_output}"
    );
    assert!(
        second_output.contains("Reply after the steer."),
        "{second_output}"
    );
    assert!(
        !second_output.contains("queued"),
        "a steer starts no Run: {second_output}"
    );
    assert_eq!(
        script.requests(),
        2,
        "the steered Run asks the Provider once more"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_run_reports_its_error_and_fails_the_command() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    script.fail();

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    run(&home, &credential, &["bot", "create", "Scout"]);

    let failed = cli(&home, &credential, &["chat", "send", "please fail"]);
    let stdout = String::from_utf8_lossy(&failed.stdout);
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(!failed.status.success(), "stdout: {stdout}");
    assert!(stdout.contains("(failed)"), "stdout: {stdout}");
    assert!(stderr.contains("could not answer"), "stderr: {stderr}");

    drop(server);
    provider_task.abort();
}

#[test]
fn an_invitation_without_a_secret_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let output = cli(
        directory.path(),
        &directory.path().join("session").join("credential.json"),
        &["join", "http://127.0.0.1:1/invite", "--name", "Ada"],
    );

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no token"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_revokes_a_local_computer_and_its_daemon_stops() {
    if !local_computer_ready() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let mut computer = bare_local_computer(directory, "http://127.0.0.1:1");
    let id = computer.computer.clone();

    let revoked = run(
        &computer.home,
        &computer.credential,
        &["computer", "revoke", &id],
    );
    assert!(
        revoked.contains(&format!("Revoked Computer {id}")),
        "{revoked}"
    );

    let listed = run(&computer.home, &computer.credential, &["computer", "list"]);
    let listed_line = listed
        .lines()
        .find(|line| line.starts_with(&format!("{id}  ")))
        .unwrap_or_else(|| panic!("the record stays listed: {listed}"));
    assert!(listed_line.contains("  offline  "), "{listed}");
    assert!(listed_line.contains("  local  "), "{listed}");

    // The daemon's next reconnect is refused with 401, so it exits rather
    // than retrying forever.
    let daemon = &mut computer.daemon;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if daemon
            .child
            .as_mut()
            .unwrap()
            .try_wait()
            .expect("the daemon's status")
            .is_some()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the daemon must stop after a revoke"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // Revoking again is idempotent.
    let again = run(
        &computer.home,
        &computer.credential,
        &["computer", "revoke", &id],
    );
    assert!(again.contains(&format!("Revoked Computer {id}")), "{again}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_shares_a_bot_and_a_member_uses_it() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member_credential = directory.path().join("member").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (base, script, provider_task) = scripted_provider().await;
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );

    // The invited person joins from the same machine with its own credential.
    let invitation = run(&home, &credential, &["invitation", "create"]);
    let link = invitation
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .unwrap_or_else(|| panic!("no invitation link:\n{invitation}"))
        .to_owned();
    run(&home, &member_credential, &["join", &link, "--name", "Eve"]);

    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));

    // The Chat the listing says this caller has with the Bot.
    let viewer_chat = |listing: &str| -> String {
        listing
            .lines()
            .find(|line| line.split_whitespace().nth(1) == Some("Scout"))
            .and_then(|line| line.rsplit("chat ").next())
            .unwrap_or_else(|| panic!("no Bot Scout in:\n{listing}"))
            .trim()
            .to_owned()
    };

    // A Bot starts with its owner alone, and the owner's listing shows its own
    // Chat. The member sees nothing yet.
    let owned = run(&home, &credential, &["bot", "list"]);
    assert!(owned.contains("owner only"), "{owned}");
    assert_ne!(viewer_chat(&owned), "-", "{owned}");
    assert!(
        !run(&home, &member_credential, &["bot", "list"]).contains("Scout"),
        "the Bot is its owner's alone"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("sharing: owner only"), "{shown}");
    assert!(shown.contains("full access: off"), "{shown}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("full access: off"), "{access}");

    // A name no User holds names nobody.
    let refused = cli(
        &home,
        &credential,
        &["bot", "share", &bot, "--user", "Nobody"],
    );
    assert!(!refused.status.success(), "an unknown name is refused");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("no User is named Nobody"),
        "stderr: {stderr}"
    );

    // Naming a User reads a display name, and the member's listing names it.
    // The member has no Chat of its own yet, so its column is `-`.
    let named = run(&home, &credential, &["bot", "share", &bot, "--user", "Eve"]);
    assert!(
        named.contains(&format!("Sharing {bot} (Scout): Eve")),
        "{named}"
    );
    let member_list = run(&home, &member_credential, &["bot", "list"]);
    assert!(member_list.contains("Eve"), "{member_list}");
    assert_eq!(viewer_chat(&member_list), "-", "{member_list}");
    let member_show = run(&home, &member_credential, &["bot", "show", &bot]);
    assert!(member_show.contains("sharing: Eve"), "{member_show}");
    assert!(member_show.contains("Chat: -"), "{member_show}");
    // The member never reads the owner's file access as fact.
    assert!(
        member_show.contains("file access: the owner's"),
        "{member_show}"
    );
    assert!(!member_show.contains("full access:"), "{member_show}");
    let member_access = run(&home, &member_credential, &["bot", "access", &bot]);
    assert!(
        member_access.contains("file access: the owner's"),
        "{member_access}"
    );
    assert!(!member_access.contains("full access:"), "{member_access}");

    // The member writes to the Bot, which opens a Chat of its own: it is not
    // the owner's.
    let note_file = directory.path().join("notes.txt");
    std::fs::write(&note_file, "retained notes").unwrap();
    script.say("Hello from the member.");
    let sent = run(
        &home,
        &member_credential,
        &[
            "chat",
            "send",
            "--bot",
            &bot,
            "--file",
            note_file.to_str().unwrap(),
            "hello",
        ],
    );
    assert!(sent.contains("Hello from the member."), "{sent}");
    let opened = run(&home, &member_credential, &["bot", "list"]);
    assert_ne!(viewer_chat(&opened), "-", "{opened}");
    assert_ne!(viewer_chat(&opened), viewer_chat(&owned), "{opened}");

    // The member reads the Bot's memory, which answers for an allowed User.
    let memory = run(&home, &member_credential, &["bot", "memory", &bot]);
    assert!(memory.contains("No memory entries."), "{memory}");

    // Only the owner changes the sharing.
    let refused = cli(
        &home,
        &member_credential,
        &["bot", "share", &bot, "--everyone"],
    );
    assert!(!refused.status.success(), "a member shares no Bot");
    assert!(
        run(&home, &credential, &["bot", "show", &bot]).contains("sharing: Eve"),
        "the refused share changed nothing"
    );

    // A share names one sharing: both options, or neither, are refused.
    for arguments in [
        vec!["bot", "share", &bot, "--everyone", "--user", "Eve"],
        vec!["bot", "share", &bot],
    ] {
        let refused = cli(&home, &credential, &arguments);
        assert!(!refused.status.success(), "{arguments:?} must be refused");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains("--everyone"), "stderr: {stderr}");
    }

    // Taking the named User out leaves the owner alone, and the member loses
    // the Bot and its memory.
    let unshared = run(
        &home,
        &credential,
        &["bot", "unshare", &bot, "--user", "Eve"],
    );
    assert!(
        unshared.contains(&format!("Sharing {bot} (Scout): owner only")),
        "{unshared}"
    );
    assert!(
        !run(&home, &member_credential, &["bot", "list"]).contains("Scout"),
        "the member no longer sees the Bot"
    );
    let files = run(&home, &member_credential, &["chat", "files", "--bot", &bot]);
    assert!(files.contains("notes.txt"), "{files}");
    for arguments in [
        vec!["chat", "send", "--bot", &bot, "hello"],
        vec!["bot", "memory", &bot],
    ] {
        let refused = cli(&home, &member_credential, &arguments);
        assert!(!refused.status.success(), "{arguments:?} must be refused");
    }

    // Everyone shares with the whole Space. The member's Chat comes back with
    // the access, and a share that repeats is the same answer.
    let everyone = run(&home, &credential, &["bot", "share", &bot, "--everyone"]);
    assert!(
        everyone.contains(&format!("Sharing {bot} (Scout): everyone")),
        "{everyone}"
    );
    assert!(
        run(&home, &credential, &["bot", "list"]).contains("everyone"),
        "the listing shows the sharing"
    );
    let returned = run(&home, &member_credential, &["bot", "list"]);
    assert_eq!(viewer_chat(&returned), viewer_chat(&opened), "{returned}");
    let again = run(&home, &credential, &["bot", "share", &bot, "--everyone"]);
    assert_eq!(again, everyone, "a repeated share is idempotent");

    // An `everyone` list has no named User to take out, so unshare refuses it
    // instead of quietly putting the Bot back to its owner alone.
    let refused = cli(
        &home,
        &credential,
        &["bot", "unshare", &bot, "--user", "Eve"],
    );
    assert!(!refused.status.success(), "an everyone list has no names");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("shared with everyone"), "stderr: {stderr}");
    assert!(
        run(&home, &member_credential, &["bot", "list"]).contains("Scout"),
        "the refusal changed nothing"
    );

    // Without a `--user` the Bot goes back to its owner alone.
    let reset = run(&home, &credential, &["bot", "unshare", &bot]);
    assert!(
        reset.contains(&format!("Sharing {bot} (Scout): owner only")),
        "{reset}"
    );
    assert!(
        !run(&home, &member_credential, &["bot", "list"]).contains("Scout"),
        "the Bot is its owner's alone again"
    );

    provider_task.abort();
    drop(server);
}

/// Waits until `approval list` shows an approval for one run, and returns it.
fn wait_for_approval_of_run(home: &Path, credential: &Path, run_id: &str) -> String {
    let mut found = String::new();
    wait_until("the run to ask for another approval", || {
        let listed = run(home, credential, &["approval", "list"]);
        let approval = listed.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            let approval = fields.next()?;
            (fields.next() == Some(run_id)).then(|| approval.to_owned())
        });
        found = approval.unwrap_or_default();
        !found.is_empty()
    });

    found
}

#[test]
fn a_move_to_an_unknown_or_same_computer_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    // With no Local Computer paired, a Bot created without one is Hosted.
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let hosted = field(&created, "Computer:");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {hosted} (Hosted, online: true)")),
        "a Bot without a Local Computer is Hosted:\n{shown}"
    );

    // A Computer this User does not own, or one that never existed, is refused.
    let unknown = neha::id::Id::new().to_string();
    let refused = cli(
        &home,
        &credential,
        &["bot", "move", &bot, "--computer", &unknown],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such Computer"), "stderr: {stderr}");

    // A Bot cannot move to the Computer it already uses.
    let refused = cli(
        &home,
        &credential,
        &["bot", "move", &bot, "--computer", &hosted],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("already works on that Computer"),
        "stderr: {stderr}"
    );

    // A refused move leaves the Bot where it was.
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {hosted} (Hosted, online: true)")),
        "a refused move must not move the Bot:\n{shown}"
    );

    drop(server);
}

#[test]
fn a_user_creates_and_shares_a_hosted_computer() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    let created = run(
        &home,
        &credential,
        &["computer", "create", "--name", "Build Box"],
    );
    let computer = first_word(&field(&created, "Created Computer "));
    assert!(created.contains("Build Box, exclusive"), "{created}");

    let listed = run(&home, &credential, &["computer", "list"]);
    assert!(
        listed
            .lines()
            .any(|line| line.contains("Build Box  hosted  exclusive  ")),
        "{listed}"
    );

    // A Space that refuses a command is its own answer: the CLI exits 2 so a
    // script can tell it from a failure of the command itself.
    let refused = cli(&home, &credential, &["computer", "wake", &computer]);
    assert_eq!(
        refused.status.code(),
        Some(2),
        "a refused wake exits 2:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr),
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("does not run managed Desktops"),
        "stderr: {}",
        String::from_utf8_lossy(&refused.stderr)
    );

    let explicit = run(
        &home,
        &credential,
        &["computer", "create", "--name", "Solo", "--exclusive"],
    );
    assert!(explicit.contains("Solo, exclusive"), "{explicit}");
    let both = cli(
        &home,
        &credential,
        &[
            "computer",
            "create",
            "--name",
            "Contradiction",
            "--shared",
            "--exclusive",
        ],
    );
    assert!(!both.status.success());
    assert!(
        String::from_utf8_lossy(&both.stderr).contains("at most one of --shared or --exclusive"),
        "stderr: {}",
        String::from_utf8_lossy(&both.stderr)
    );

    let updated = run(
        &home,
        &credential,
        &["computer", "update", &computer, "--shared"],
    );
    assert!(updated.contains("is now shared"), "{updated}");
    let listed = run(&home, &credential, &["computer", "list"]);
    assert!(
        listed
            .lines()
            .any(|line| line.contains("Build Box  hosted  shared  ")),
        "{listed}"
    );

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_created_with_computer_hosted_works_in_the_space() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (base, script, provider_task) = scripted_provider().await;
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );

    // `--computer hosted` is a keyword naming a fresh Hosted Computer.
    let explicit = run(
        &home,
        &credential,
        &["bot", "create", "Other", "--computer", "hosted"],
    );
    let bot = first_word(&field(&explicit, "Created Bot "));
    let chat = field(&explicit, "Chat:");
    let hosted = field(&explicit, "Computer:");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {hosted} (Hosted, online: true)")),
        "{shown}"
    );
    let workspace = deployed_space_home(&home, &credential)
        .join("workspaces")
        .join(&hosted);
    assert!(
        shown.contains(&format!("Workspace: {}", workspace.display())),
        "a Hosted Computer names its workspace:\n{shown}"
    );
    let listing = run(&home, &credential, &["computer", "list"]);
    assert!(
        listing
            .lines()
            .any(|line| line.starts_with(&format!("{hosted}  Computer  hosted  exclusive  "))),
        "`computer list` shows the Hosted Computer:\n{listing}"
    );
    let row = listing
        .lines()
        .find(|line| line.starts_with(&format!("{hosted}  Computer  hosted  exclusive  ")))
        .expect("the Hosted Computer row");
    assert!(
        row.contains("  online  "),
        "a process-local Hosted Computer is online, not awake or asleep:\n{row}"
    );
    assert!(
        !row.contains("[default]"),
        "a process-local Space names no Default Computer:\n{row}"
    );

    // A Hosted shell runs in its own minimal rootfs and can call the CLI a
    // Bot skill needs. The workspace is the only place that survives.
    script.call(
        "shell",
        serde_json::json!({"command": "neha --help >/dev/null && printf hosted > hosted.txt"}),
    );
    script.say("I ran the shell on my Hosted Computer.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "run the hosted check", "--chat", &chat],
    );
    assert!(
        sent.contains("I ran the shell on my Hosted Computer."),
        "{sent}"
    );
    let bot_dir = workspace.join(&bot);
    let hosted_file = bot_dir.join("hosted.txt");
    assert_eq!(std::fs::read_to_string(&hosted_file).unwrap(), "hosted");

    let reset = run(&home, &credential, &["computer", "reset", &hosted]);
    assert!(
        reset.contains(&format!("Reset Computer {hosted} (hosted).")),
        "{reset}"
    );
    assert!(!bot_dir.exists(), "reset clears every Bot directory");
    assert!(workspace.is_dir(), "reset keeps the workspace root itself");

    // A Hosted run works only in its Workspace: a named host directory is
    // refused before a Provider request.
    let cwd = cli(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--cwd",
            "/tmp",
            "elsewhere",
        ],
    );
    assert!(!cwd.status.success(), "Hosted must refuse a host cwd");
    let stderr = String::from_utf8_lossy(&cwd.stderr);
    assert!(
        stderr.contains("works only in its Workspace"),
        "stderr: {stderr}"
    );

    // Without a Local Computer paired, the default is Hosted as well.
    let fallback = run(&home, &credential, &["bot", "create", "Default"]);
    let fallback_bot = first_word(&field(&fallback, "Created Bot "));
    let fallback_computer = field(&fallback, "Computer:");
    assert_ne!(
        fallback_computer, hosted,
        "every Hosted Bot has its own Computer"
    );
    let shown = run(&home, &credential, &["bot", "show", &fallback_bot]);
    assert!(
        shown.contains(&format!(
            "Computer: {fallback_computer} (Hosted, online: true)"
        )),
        "a Bot without a Local Computer gets a Hosted one:\n{shown}"
    );

    // `--computer local` explains how to get one.
    let refused = cli(
        &home,
        &credential,
        &["bot", "create", "Local", "--computer", "local"],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("there is no Local Computer; run `neha computer pair` on this machine"),
        "stderr: {stderr}"
    );

    provider_task.abort();
    drop(server);
}

#[test]
fn usage_reports_take_a_kind_and_carry_the_compute_fields() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    let personal = run(
        &home,
        &credential,
        &["usage", "me", "--kind", "compute", "--json"],
    );
    let personal: serde_json::Value = serde_json::from_str(&personal).expect("usage JSON");
    assert!(
        personal.get("compute_cost_micro_usd").is_some(),
        "the answer names Hosted Compute cost: {personal}"
    );
    assert!(
        personal.get("compute_rate_micro_usd_per_hour").is_some(),
        "the answer names the effective rate: {personal}"
    );

    let compute = run(&home, &credential, &["usage", "me", "--kind", "compute"]);
    assert!(compute.contains("Hosted Compute: 0s"), "{compute}");
    assert!(!compute.contains("Tokens:"), "{compute}");

    let models = run(&home, &credential, &["usage", "me", "--kind", "model"]);
    assert!(models.contains("Tokens:"), "{models}");
    assert!(!models.contains("Hosted Compute:"), "{models}");

    let space = run(
        &home,
        &credential,
        &["usage", "space", "--kind", "compute", "--json"],
    );
    let space: serde_json::Value = serde_json::from_str(&space).expect("Space usage JSON");
    assert!(
        space.get("compute_sessions").is_some(),
        "the Space answer names Hosted Compute sessions: {space}"
    );

    drop(server);
}

#[test]
fn a_hosted_bot_is_refused_when_bubblewrap_is_missing() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve_without_bwrap(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    let refused = cli(&home, &credential, &["bot", "create", "Scout"]);
    assert!(!refused.status.success(), "Hosted must not fall back");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("cannot provide an isolated Hosted Computer"),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("--computer local"),
        "the error names the alternative: {stderr}"
    );

    drop(server);
}

#[test]
fn an_older_pairing_is_refused_until_the_machine_pairs_again() {
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(directory.path(), &directory.path().join("machine"));
    // An older release saved the pairing beside the user's home; it is not
    // migrated, and the current configuration directory stays empty.
    std::fs::create_dir_all(machine.user_home.join(".neha")).unwrap();
    std::fs::write(
        machine.user_home.join(".neha").join("computer.json"),
        serde_json::json!({
            "space_url": "http://127.0.0.1:1",
            "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
            "token": "machine-token",
            "workspace": machine.user_home.join(".neha").join("workspaces"),
        })
        .to_string(),
    )
    .unwrap();
    let credential = directory.path().join("session").join("credential.json");

    for arguments in [
        vec!["computer", "run"],
        vec!["computer", "pair", "--yes", "--space", "http://127.0.0.1:1"],
    ] {
        let output = computer_command(&machine, &credential, &arguments);
        assert!(
            !output.status.success(),
            "`neha {}` must refuse an older pairing: {}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("an older pairing is at ~/.neha/computer.json"),
            "`neha {}` must name the older pairing: {stderr}",
            arguments.join(" ")
        );
        assert!(
            stderr.contains("`neha computer pair` again"),
            "`neha {}` must say how to replace it: {stderr}",
            arguments.join(" ")
        );
    }
}

#[test]
fn a_local_pairing_uses_the_space_ticket() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url) = space_with_admin(directory.path(), None);

    // The first machine names the ticket file the Space wrote, and pairing
    // spends it.
    let explicit = MachineEnv::under(&home, &directory.path().join("explicit"));
    let ticket = ticket_path(&home);
    let root = canonical_local_origin(&home, &url);
    let output = computer_command(
        &explicit,
        &credential,
        &[
            "computer",
            "pair",
            "--yes",
            "--space",
            &root,
            "--ticket-file",
            ticket.to_str().unwrap(),
        ],
    );
    assert!(
        output.status.success(),
        "pairing with an explicit ticket failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Paired Computer "),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!ticket.is_file(), "pairing spends the ticket file");
    assert!(space_tickets(&home).is_empty(), "no ticket is left waiting");

    // A fresh Space start writes a fresh per-Space ticket, which the CLI finds
    // on its own: zero-code pairing needs no path at all.
    let port = space_port(&url);
    drop(server);
    let (server, restarted, _) = serve_on(&home, port);
    assert_eq!(
        space_port(&restarted),
        space_port(&url),
        "the Space restarts on the port its Computers save"
    );
    let tickets = space_tickets(&home);
    assert_eq!(
        tickets.len(),
        1,
        "a restart writes one ticket under spaces/<space-key>: {tickets:?}"
    );
    let automatic = MachineEnv::under(&home, &directory.path().join("automatic"));
    let root = canonical_local_origin(&home, &url);
    let output = computer_command(
        &automatic,
        &credential,
        &["computer", "pair", "--yes", "--space", &root],
    );
    assert!(
        output.status.success(),
        "pairing by discovery failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Paired Computer "),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        space_tickets(&home).is_empty(),
        "the ticket the CLI found is gone after pairing"
    );

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_host_session_issues_the_desktop_pairing_ticket() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let machine = MachineEnv::under(&home, &directory.path().join("desktop"));
    std::fs::create_dir_all(home.join("db")).unwrap();
    std::fs::write(home.join("db").join("neha.sqlite3"), b"old record").unwrap();
    std::fs::create_dir_all(&machine.computer_home).unwrap();
    std::fs::write(
        machine.config_path(),
        json!({
            "space_url": "http://neha-old.localhost:7337",
            "computer": neha::id::Id::new().to_string(),
            "token": "old-machine-token",
            "workspace": machine.user_home.join(".neha").join("workspaces"),
        })
        .to_string(),
    )
    .unwrap();
    let archived_home = directory.path().join("home.alpha");
    let archived_computer = directory.path().join("desktop").join("config.alpha");
    std::fs::rename(&home, &archived_home).unwrap();
    std::fs::rename(&machine.computer_home, &archived_computer).unwrap();
    let (server, url, setup) = serve(&home);
    let setup = reqwest::Url::parse(&setup.expect("the Setup link")).unwrap();
    let origin = setup.origin().ascii_serialization();
    let host = setup.host_str().unwrap().to_owned();
    let socket = url
        .strip_prefix("http://")
        .unwrap()
        .parse::<std::net::SocketAddr>()
        .unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve(&host, socket)
        .build()
        .unwrap();
    let response = client
        .post(format!("{origin}/api/host/setup"))
        .header(reqwest::header::ORIGIN, &origin)
        .json(&serde_json::json!({
            "token": setup.fragment().unwrap(),
            "username": "Ada",
            "display_name": "Ada",
            "password": PASSWORD,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let cookie = response
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .expect("the unified Local Host cookie")
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    assert!(cookie.starts_with("neha_host="), "{cookie}");
    let token = cookie.trim_start_matches("neha_host=");

    // This is the Desktop flow: the trusted main process exchanges the Host
    // cookie for a ticket over loopback, writes it, and pairs with that file.
    let response = client
        .post(format!("http://{socket}/api/computer/ticket"))
        .bearer_auth(token)
        .header(reqwest::header::HOST, setup.authority())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let ticket: serde_json::Value = response.json().await.unwrap();
    let ticket_file = directory.path().join("desktop-ticket.json");
    std::fs::write(
        &ticket_file,
        serde_json::json!({"ticket": ticket["ticket"], "url": origin}).to_string(),
    )
    .unwrap();
    let output = computer_command(
        &machine,
        &directory.path().join("unused-credential.json"),
        &[
            "computer",
            "pair",
            "--yes",
            "--space",
            &origin,
            "--ticket-file",
            ticket_file.to_str().unwrap(),
            "--workspace",
            directory.path().join("desktop-workspace").to_str().unwrap(),
        ],
    );
    assert!(
        output.status.success(),
        "Desktop pairing failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Paired Computer "));
    assert!(machine.computer_home.join("computer.json").is_file());
    let pairing: serde_json::Value = serde_json::from_slice(
        &std::fs::read(machine.computer_home.join("computer.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        pairing["version"], 2,
        "the pairing document holds every Space"
    );
    assert_eq!(pairing["spaces"][0]["space_url"], origin);
    assert_eq!(
        std::fs::read(archived_home.join("db").join("neha.sqlite3")).unwrap(),
        b"old record"
    );
    assert!(
        std::fs::read_to_string(archived_computer.join("computer.json"))
            .unwrap()
            .contains("old-machine-token")
    );
    drop(server);
}

/// A Space and Hosted Bot whose scripted Provider can ask a Question.
struct QuestionBot {
    /// The Space; dropping it stops the Bot's runs.
    _server: SpaceProcess,
    /// The Space home the CLI commands use.
    home: PathBuf,
    /// The signed-in User's saved credential.
    credential: PathBuf,
    /// The User's Chat with the Bot.
    chat: String,
    /// The Bot identifier.
    bot: String,
    /// The Bot's Computer identifier.
    computer: String,
    /// The fake Provider; aborted before the Space stops.
    provider_task: tokio::task::JoinHandle<()>,
    /// Holds the fixture's scratch directory until its processes are gone.
    _directory: tempfile::TempDir,
}

impl Drop for QuestionBot {
    fn drop(&mut self) {
        self.provider_task.abort();
    }
}

/// Runs the CLI with one more environment variable than the shared helper.
fn cli_env(
    home: &Path,
    credential: &Path,
    arguments: &[&str],
    variable: &str,
    value: &str,
) -> Output {
    Command::new(BIN)
        .args(arguments)
        .env("NEHA_HOME", home)
        .env("NEHA_CREDENTIAL", credential)
        .env("NEHA_PROVIDER_KEY", "sk-test")
        .env("NEHA_PASSWORD", PASSWORD)
        .env(variable, value)
        .output()
        .expect("neha runs")
}

#[test]
fn the_cli_signs_out_and_out_everywhere() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let first = directory.path().join("first").join("credential.json");
    let second = directory.path().join("second").join("credential.json");
    let third = directory.path().join("third").join("credential.json");
    let (server, url, invite) = serve(&home);
    let root = canonical_local_origin(&home, &url);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &first, &["join", &invite, "--name", "Ada"]);
    run(&home, &second, &["login", "--name", "Ada", "--url", &root]);
    run(&home, &third, &["login", "--name", "Ada", "--url", &root]);

    // Signing out ends this client and leaves the other two.
    run(&home, &first, &["logout"]);
    assert!(!first.exists(), "signing out removes the saved credential");
    assert!(run(&home, &second, &["whoami"]).contains("Account: Ada"));
    assert!(run(&home, &third, &["whoami"]).contains("Account: Ada"));

    // Signing out everywhere ends the other clients too.
    run(&home, &second, &["logout", "--all"]);
    assert!(
        !second.exists(),
        "signing out everywhere removes this credential"
    );
    let refused = cli(&home, &third, &["whoami"]);
    assert!(
        !refused.status.success(),
        "logout --all ended the other session, not only the caller's"
    );
    // An ended session names itself rather than reading as an outage, over
    // HTTP and over the command socket.
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("the session has ended; run `neha login`"),
        "{stderr}"
    );
    let refused = cli(&home, &third, &["user", "list"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("the session has ended; run `neha login`"),
        "{stderr}"
    );
    // A File request carries the session too, and names its end the same way.
    let refused = cli(
        &home,
        &third,
        &["file", "get", &neha::id::Id::new().to_string()],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("the session has ended; run `neha login`"),
        "{stderr}"
    );

    // A credential the Space already ended must still be removable.
    run(&home, &third, &["logout"]);
    assert!(
        !third.exists(),
        "a revoked credential can be signed out and removed"
    );

    drop(server);
}

/// Returns the `vault list` row of one entry.
fn vault_row(listed: &str, entry: &str) -> String {
    listed
        .lines()
        .find(|line| line.starts_with(&format!("{entry}  ")))
        .unwrap_or_else(|| panic!("Vault entry {entry} is listed:\n{listed}"))
        .to_owned()
}

#[test]
fn the_cli_saves_lists_and_removes_a_vault_entry() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    assert!(
        run(&home, &credential, &["vault", "list"])
            .trim()
            .is_empty(),
        "a fresh Vault lists no entry"
    );

    // Without a terminal, the value must come from the environment; a prompt
    // would read nothing.
    let refused = cli(
        &home,
        &credential,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    assert!(!refused.status.success(), "a Vault value needs a source");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("NEHA_VAULT_VALUE"), "{stderr}");

    // Only a secret can be saved in this build.
    let refused = cli_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "login",
            "site-login",
            "--label",
            "Login",
            "--hint",
            "Use it",
        ],
    );
    assert!(!refused.status.success(), "a login entry is not available");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("secret"), "{stderr}");

    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));
    assert!(!entry.is_empty(), "{saved}");
    assert!(
        !saved.contains(VAULT_VALUE),
        "the saved output never carries the value: {saved}"
    );

    // The listing shows the metadata and the Bots that may use the entry, and
    // no value.
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = listed
        .lines()
        .find(|line| line.starts_with(&format!("{entry}  ")))
        .unwrap_or_else(|| panic!("the saved entry is listed:\n{listed}"));
    for shown in ["Deploy key", "secret", "Use it for deploys", "bots all"] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }
    assert!(!listed.contains(VAULT_VALUE), "{listed}");
    assert!(
        run(&home, &credential, &["vault", "requests"])
            .trim()
            .is_empty(),
        "a saved entry is no pending request"
    );

    let removed = run(&home, &credential, &["vault", "remove", &entry]);
    assert_eq!(
        removed.trim(),
        format!("Removed Vault entry {entry}."),
        "{removed}"
    );
    assert!(
        run(&home, &credential, &["vault", "list"])
            .trim()
            .is_empty(),
        "the removed entry is gone"
    );

    // A removed entry cannot be removed again, and an id that names no request
    // cannot be answered.
    let refused = cli(&home, &credential, &["vault", "remove", &entry]);
    assert!(
        !refused.status.success(),
        "a removed entry is not removed again"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such Vault entry"), "{stderr}");
    let refused = cli_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &["vault", "submit", &entry],
    );
    assert!(
        !refused.status.success(),
        "a request that ended is no request"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not waiting"), "{stderr}");

    drop(server);
}

#[test]
fn the_cli_changes_a_password_and_keeps_this_session() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let first = directory.path().join("first").join("credential.json");
    let second = directory.path().join("second").join("credential.json");
    let (server, url, invite) = serve(&home);
    let root = canonical_local_origin(&home, &url);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &first, &["join", &invite, "--name", "Ada"]);
    run(&home, &second, &["login", "--name", "Ada", "--url", &root]);

    let changed = cli_env(
        &home,
        &first,
        &["password"],
        "NEHA_NEW_PASSWORD",
        "a much better password",
    );
    assert!(
        changed.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&changed.stdout),
        String::from_utf8_lossy(&changed.stderr)
    );
    assert!(
        run(&home, &first, &["whoami"]).contains("Account: Ada"),
        "the client that changed the password stays signed in"
    );
    let refused = cli(&home, &second, &["whoami"]);
    assert!(!refused.status.success(), "the other client is signed out");

    // The old password no longer signs in; the new one does.
    let mut old = Command::new(BIN);
    old.args(["login", "--name", "Ada", "--url", &root])
        .env("NEHA_HOME", &home)
        .env(
            "NEHA_CREDENTIAL",
            directory.path().join("old").join("credential.json"),
        )
        .env("NEHA_PASSWORD", PASSWORD)
        .env("NEHA_PROVIDER_KEY", "sk-test");
    let old = old.output().expect("neha runs");
    assert!(!old.status.success(), "the old password is refused");
    let third = directory.path().join("third").join("credential.json");
    let new = Command::new(BIN)
        .args(["login", "--name", "Ada", "--url", &root])
        .env("NEHA_HOME", &home)
        .env("NEHA_CREDENTIAL", &third)
        .env("NEHA_PASSWORD", "a much better password")
        .env("NEHA_PROVIDER_KEY", "sk-test")
        .output()
        .expect("neha runs");
    assert!(
        new.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&new.stderr)
    );

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_credential_request_resumes_after_a_vault_submit() {
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "kind": "secret",
            "name": "site-api-key",
        }),
    );
    script.say("The deploy key is saved.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");

    // Without a terminal, the send shows the card and exits with the ids to
    // answer the request from a script.
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "deploy the site"],
    );
    assert!(sent.contains("Deploy key"), "{sent}");
    assert!(sent.contains("Deploy the site"), "{sent}");
    let (run_id, request) = waiting_credential(&sent);
    assert!(!sent.contains(VAULT_VALUE), "{sent}");

    // The pending request lists the Bot, the Chat, the label, and the purpose.
    let requests = run(&home, &credential, &["vault", "requests"]);
    let row = requests
        .lines()
        .find(|line| line.starts_with(&format!("{request}  ")))
        .unwrap_or_else(|| panic!("the pending request is listed:\n{requests}"));
    for shown in [
        format!("bot {bot}"),
        format!("chat {chat}"),
        "Deploy key".to_owned(),
        "Deploy the site".to_owned(),
    ] {
        assert!(row.contains(&shown), "the request row shows {shown}: {row}");
    }
    assert!(
        run(&home, &credential, &["vault", "list"])
            .trim()
            .is_empty(),
        "asking for a credential saves no entry"
    );

    // Answering the request saves the entry the Bot may use and resumes the
    // run, which finishes with the Bot's next Message.
    let submitted = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &["vault", "submit", &request],
    );
    let entry = first_word(&field(&submitted, "Saved Vault entry "));
    assert!(!entry.is_empty(), "{submitted}");
    assert!(
        submitted.contains(&format!("for request {request}")),
        "{submitted}"
    );
    assert!(
        submitted.contains(&format!("run {run_id} continues")),
        "{submitted}"
    );
    assert!(!submitted.contains(VAULT_VALUE), "{submitted}");
    wait_for_run_status(&home, &credential, &run_id, "succeeded");
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains("The deploy key is saved."), "{read}");
    assert!(!read.contains(VAULT_VALUE), "{read}");
    assert!(
        run(&home, &credential, &["vault", "requests"])
            .trim()
            .is_empty(),
        "an answered request is gone"
    );

    // The entry is the Bot's alone, and its purpose became the hint.
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = listed
        .lines()
        .find(|line| line.starts_with(&format!("{entry}  ")))
        .unwrap_or_else(|| panic!("the submitted entry is listed:\n{listed}"));
    for shown in [
        "Deploy key".to_owned(),
        "secret".to_owned(),
        "Deploy the site".to_owned(),
        format!("bots {bot}"),
    ] {
        assert!(row.contains(&shown), "the entry row shows {shown}: {row}");
    }
    assert!(!listed.contains(VAULT_VALUE), "{listed}");

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_is_stopped_from_the_cli() {
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "kind": "secret",
            "name": "site-api-key",
        }),
    );
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");

    // Without a terminal, the send names the Run it left waiting on a
    // credential, so a script can stop it by that id.
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "deploy the site"],
    );
    let (run_id, request) = waiting_credential(&sent);
    assert!(
        sent.contains(&format!("run {run_id} is waiting")),
        "the send names its waiting run:\n{sent}"
    );

    // The stop records the stopped end and prints it.
    let stopped = run(&home, &credential, &["run", "stop", &run_id]);
    assert_eq!(
        stopped.trim(),
        format!("Stopped run {run_id} (cancelled)."),
        "{stopped}"
    );
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.starts_with(&format!("Run {run_id}: cancelled")),
        "{shown}"
    );

    // The credential request no longer waits, so its answer is refused.
    let refused = cli_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &["vault", "submit", &request],
    );
    assert!(
        !refused.status.success(),
        "a stopped run's credential cannot be submitted:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("not waiting") || stderr.contains("no longer waiting"),
        "the refusal names the stopped request: {stderr}"
    );
    assert!(
        run(&home, &credential, &["vault", "requests"])
            .trim()
            .is_empty(),
        "the stopped run's request is not listed"
    );
    // The refused answers wrote no second end: the Run still reads stopped,
    // and a second stop answers the same way.
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.starts_with(&format!("Run {run_id}: cancelled")),
        "{shown}"
    );
    let again = run(&home, &credential, &["run", "stop", &run_id]);
    assert_eq!(
        again.trim(),
        format!("Stopped run {run_id} (cancelled)."),
        "{again}"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_chat_send_asks_for_a_credential_value() {
    if !tty_available() {
        eprintln!("skipping the TTY credential test: script(1) is not available");
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "kind": "secret",
            "name": "site-api-key",
        }),
    );
    script.say("The deploy key is saved.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");

    let mut tty = TtyCli::spawn(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "deploy the site"],
    );
    // The card names the request's label and purpose before the hidden prompt
    // asks for the value.
    let card = tty.expect_containing("Credential request ");
    assert!(card.contains("Deploy key"), "{card}");
    let purpose = tty.expect_containing("purpose: ");
    assert!(purpose.contains("Deploy the site"), "{purpose}");
    tty.answer(VAULT_VALUE);
    let (ok, output) = tty.finish();
    assert!(ok, "the interactive send must finish:\n{output}");
    assert!(
        output.contains("Value for Deploy key: "),
        "the prompt hides the value:\n{output}"
    );
    assert!(
        output.contains("The deploy key is saved."),
        "the run resumes after the prompt:\n{output}"
    );

    // The saved entry is the Bot's, and no Chat Message carries the value.
    let listed = run(&home, &credential, &["vault", "list"]);
    assert!(listed.contains(&format!("bots {bot}")), "{listed}");
    assert!(!listed.contains(VAULT_VALUE), "{listed}");
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains("The deploy key is saved."), "{read}");
    assert!(!read.contains(VAULT_VALUE), "{read}");

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_searches_the_record_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (provider, provider_task) = fake_provider().await;

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &provider,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = field(&created, "Created Bot ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let chat = field(&created, "Chat:");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "the budget is approved"],
    );
    assert!(sent.contains("Hello from fake"), "{sent}");
    // A second Bot and its Chat hold the word too, so a Chat narrowing can
    // leave a match out.
    let other = run(&home, &credential, &["bot", "create", "Quill"]);
    let other_chat = field(&other, "Chat:");
    let other_sent = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &other_chat,
            "the budget note is elsewhere",
        ],
    );
    assert!(other_sent.contains("Hello from fake"), "{other_sent}");
    let sheet = directory.path().join("budget.csv");
    std::fs::write(&sheet, "a,b\n").unwrap();
    run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--file",
            sheet.to_str().unwrap(),
            "read the budget sheet",
        ],
    );

    // The answer groups what the record holds, and says where each result is.
    let found = run(&home, &credential, &["search", "budget"]);
    assert!(found.contains("Messages"), "{found}");
    assert!(found.contains("the budget is approved"), "{found}");
    assert!(found.contains(&format!("in Chat {chat}")), "{found}");
    assert!(found.contains("Files"), "{found}");
    assert!(found.contains("budget.csv"), "{found}");

    // The words no Message carries find nothing.
    assert_eq!(
        run(&home, &credential, &["search", "xyzzy"]).trim(),
        "No matches."
    );

    // A Bot narrowing searches that Bot's Chat; a range ending before the
    // record holds nothing; a File narrowing holds only Messages with a File.
    let narrowed = run(&home, &credential, &["search", "budget", "--bot", &bot]);
    assert!(narrowed.contains("the budget is approved"), "{narrowed}");
    let early = run(
        &home,
        &credential,
        &["search", "budget", "--until", "2000-01-01T00:00:00Z"],
    );
    assert_eq!(early.trim(), "No matches.");
    let files = run(&home, &credential, &["search", "budget", "--file"]);
    assert!(!files.contains("the budget is approved"), "{files}");
    assert!(files.contains("budget.csv"), "{files}");

    // A Chat narrowing holds one Chat's record, and a widening that already
    // holds every match answers the same page.
    let scoped = run(&home, &credential, &["search", "budget", "--chat", &chat]);
    assert!(scoped.contains("the budget is approved"), "{scoped}");
    assert!(!scoped.contains("the budget note is elsewhere"), "{scoped}");
    let widened = run(&home, &credential, &["search", "budget", "--older"]);
    assert_eq!(
        widened.trim(),
        found.trim(),
        "a complete page reads the same"
    );
    assert!(!widened.contains("Older matches exist"), "{widened}");
    let from_beginning = run(
        &home,
        &credential,
        &["search", "budget", "--since", "2000-01-01T00:00:00Z"],
    );
    assert!(
        from_beginning.contains("the budget is approved"),
        "a range that reaches back to the beginning holds every match:\n{from_beginning}"
    );

    // A filter the command cannot read is refused before it reaches the Space.
    let refused = cli(
        &home,
        &credential,
        &["search", "budget", "--since", "yesterday"],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("RFC 3339"));
    drop(server);
    provider_task.abort();
}

#[test]
fn the_cli_edits_a_vault_entry() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member = directory.path().join("member").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let first_bot = first_word(&field(&created, "Created Bot "));
    let created = run(&home, &credential, &["bot", "create", "Writer"]);
    let second_bot = first_word(&field(&created, "Created Bot "));

    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));
    assert_eq!(
        vault_row(&run(&home, &credential, &["vault", "list"]), &entry),
        format!(
            "{entry}  Deploy key  secret  site-api-key  Use it for deploys  bots all  env \
             SITE_API_KEY  never used"
        )
    );

    // A label edit changes only the label.
    let edited = run(
        &home,
        &credential,
        &["vault", "edit", &entry, "--label", "Deploy key v2"],
    );
    assert_eq!(
        edited.trim(),
        format!("Updated Vault entry {entry}."),
        "{edited}"
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    for shown in ["Deploy key v2", "Use it for deploys", "bots all"] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }

    // A hint edit leaves the label alone.
    run(
        &home,
        &credential,
        &["vault", "edit", &entry, "--hint", "Use it for releases"],
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    for shown in ["Deploy key v2", "Use it for releases", "bots all"] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }

    // --bot offers the entry to the named Bots alone, and repeating it names
    // more than one.
    run(
        &home,
        &credential,
        &[
            "vault",
            "edit",
            &entry,
            "--bot",
            &first_bot,
            "--bot",
            &second_bot,
        ],
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(
        row.contains(&format!("bots {first_bot},{second_bot}")),
        "the row names the chosen Bots: {row}"
    );

    // --all-bots offers it to every Bot again.
    run(&home, &credential, &["vault", "edit", &entry, "--all-bots"]);
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("bots all"), "the row names every Bot: {row}");

    // --no-bots records no Bot at all, and the row says so.
    run(&home, &credential, &["vault", "edit", &entry, "--no-bots"]);
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("bots none"), "the row names no Bot: {row}");
    assert!(!row.contains("bots all"), "{row}");

    // --no-bots contradicts --all-bots and --bot.
    for bots in [
        vec!["--no-bots", "--all-bots"],
        vec!["--no-bots", "--bot", first_bot.as_str()],
    ] {
        let mut arguments = vec!["vault", "edit", &entry];
        arguments.extend(bots);
        let refused = cli(&home, &credential, &arguments);
        assert!(
            !refused.status.success(),
            "--no-bots is refused with another Bots option"
        );
    }
    run(&home, &credential, &["vault", "edit", &entry, "--all-bots"]);

    // A single-value entry has no secret field to clear.
    let refused = cli(
        &home,
        &credential,
        &["vault", "replace", &entry, "--clear-secret", "value"],
    );
    assert!(!refused.status.success(), "a single value has no field");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("single value"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // An edit that names no change is refused and changes nothing.
    let refused = cli(&home, &credential, &["vault", "edit", &entry]);
    assert!(!refused.status.success(), "an empty edit is refused");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("--label") && stderr.contains("--bot"),
        "{stderr}"
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("Deploy key v2"), "{row}");
    assert!(row.contains("bots all"), "{row}");

    // --all-bots and --bot answer the same question two ways.
    let refused = cli(
        &home,
        &credential,
        &["vault", "edit", &entry, "--all-bots", "--bot", &first_bot],
    );
    assert!(
        !refused.status.success(),
        "--all-bots and --bot are refused together"
    );

    // An entry Ada does not hold is not found: an unknown id and another
    // User's entry answer the same way.
    let unknown = neha::id::Id::new().to_string();
    let refused = cli(
        &home,
        &credential,
        &["vault", "edit", &unknown, "--label", "x"],
    );
    assert!(!refused.status.success(), "an unknown entry is not found");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not found in your Vault"), "{stderr}");

    let created = run(&home, &credential, &["invitation", "create"]);
    let link = created
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .unwrap_or_else(|| panic!("no invitation link:\n{created}"))
        .to_owned();
    run(&home, &member, &["join", &link, "--name", "Eve"]);
    let refused = cli(
        &home,
        &member,
        &["vault", "edit", &entry, "--label", "not mine"],
    );
    assert!(
        !refused.status.success(),
        "another User's entry is not found"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not found in your Vault"), "{stderr}");
    // A refused edit changed nothing.
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("Deploy key v2"), "{row}");
    assert!(row.contains("Use it for releases"), "{row}");
    assert!(row.contains("bots all"), "{row}");

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cli_replaces_a_vault_value() {
    const OLD_VALUE: &str = "deploy-key-old-123456";
    const NEW_VALUE: &str = "rotated-key-9f2c";
    let (base, script, provider_task) = scripted_provider().await;
    // Each run prints the variable its action received. The second run also
    // prints the value's length, so the test can tell which value arrived
    // without either value being printed by the CLI.
    script.call(
        "shell",
        serde_json::json!({"command": "printf %s \"$SITE_API_KEY\""}),
    );
    script.say("The old key worked.");
    script.call(
        "shell",
        serde_json::json!({"command": "printf '%s %s' \"$SITE_API_KEY\" \"${#SITE_API_KEY}\""}),
    );
    script.say("The new key worked.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");

    let saved = run_with_vault_value(
        &home,
        &credential,
        OLD_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));

    // The saved value reaches the Bot's shell, and the recorded output carries
    // its redaction instead.
    let first = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "use the key"],
    );
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_stdout = String::from_utf8_lossy(&first.stdout);
    assert!(
        first_stdout.contains("The old key worked."),
        "{first_stdout}"
    );
    assert!(
        !first_stdout.contains(OLD_VALUE),
        "a reply never carries the value: {first_stdout}"
    );
    let first_run = first_word(&field(&first_stdout, "run "));
    let shown = run(&home, &credential, &["run", "show", &first_run]);
    assert!(
        shown.contains("[redacted]"),
        "the action's value is redacted: {shown}"
    );
    assert!(!shown.contains(OLD_VALUE), "{shown}");

    // The replacement prints neither value and keeps the entry's metadata.
    let replaced =
        cli_with_vault_value(&home, &credential, NEW_VALUE, &["vault", "replace", &entry]);
    assert!(
        replaced.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&replaced.stderr)
    );
    let stdout = String::from_utf8_lossy(&replaced.stdout);
    let stderr = String::from_utf8_lossy(&replaced.stderr);
    assert_eq!(
        stdout.trim(),
        format!("Replaced the value of Vault entry {entry}."),
        "{stdout}"
    );
    for value in [NEW_VALUE, OLD_VALUE] {
        assert!(
            !stdout.contains(value) && !stderr.contains(value),
            "no output prints the value {value:?}: {stdout}{stderr}"
        );
    }
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("Deploy key"), "{row}");
    assert!(row.contains("bots all"), "{row}");

    // The next action carries the new value: its recorded output is scrubbed,
    // and what remains is the new value's length, not the old one's.
    let second = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "use the new key"],
    );
    assert!(
        second.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second_stdout = String::from_utf8_lossy(&second.stdout);
    let second_stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        second_stdout.contains("The new key worked."),
        "{second_stdout}"
    );
    for value in [NEW_VALUE, OLD_VALUE] {
        assert!(
            !second_stdout.contains(value) && !second_stderr.contains(value),
            "a reply never carries the value {value:?}: {second_stdout}{second_stderr}"
        );
    }
    let second_run = first_word(&field(&second_stdout, "run "));
    let shown = run(&home, &credential, &["run", "show", &second_run]);
    assert!(
        shown.contains(&format!("[redacted] {}", NEW_VALUE.len())),
        "the new value arrived and was redacted: {shown}"
    );
    assert!(!shown.contains(NEW_VALUE), "{shown}");
    assert!(!shown.contains(OLD_VALUE), "{shown}");

    // A replacement for an entry the caller does not hold is not found.
    let unknown = neha::id::Id::new().to_string();
    let refused = cli_with_vault_value(
        &home,
        &credential,
        NEW_VALUE,
        &["vault", "replace", &unknown],
    );
    assert!(
        !refused.status.success(),
        "an unknown entry is not replaced"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not found"), "{stderr}");
    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_vault_entry_needs_attention_until_its_value_is_replaced() {
    const NEW_VALUE: &str = "rotated-key-9f2c";
    let (base, script, provider_task) = scripted_provider().await;
    // The one run in this test asks for the repaired value: the action prints
    // the variable and its length, so the test can tell the value arrived
    // without any command printing it.
    script.call(
        "shell",
        serde_json::json!({"command": "printf '%s %s' \"$SITE_API_KEY\" \"${#SITE_API_KEY}\""}),
    );
    script.say("The repaired key worked.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");

    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));

    // A readable entry prints without a marker.
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(!row.contains("needs attention"), "{row}");

    // Stop the Space so its home lock is free, then corrupt the row its record
    // names: the metadata still lists the entry, but the value cannot open.
    let port = space_port(&url);
    drop(server);
    {
        use sqlx::Connection as _;

        let resolved = neha_space::Home::resolve(deployed_space_home(&home, &credential))
            .expect("the test Space home resolves");
        let mut connection =
            sqlx::SqliteConnection::connect(resolved.db_path().to_string_lossy().as_ref())
                .await
                .expect("the record opens");
        sqlx::query("UPDATE vault_values SET ciphertext = x'00' WHERE entry = ?")
            .bind(&entry)
            .execute(&mut connection)
            .await
            .expect("the stored value is corrupted");
        connection.close().await.expect("the record closes");
    }
    let (server, _url, _invite) = serve_on(&home, port);

    // The listing marks the entry as needing attention and still prints its
    // metadata; no value or reason appears.
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = vault_row(&listed, &entry);
    for shown in [
        "Deploy key",
        "secret",
        "Use it for deploys",
        "bots all",
        "needs attention",
    ] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }
    assert!(!listed.contains(VAULT_VALUE), "{listed}");

    // Replacing the value repairs the entry.
    let replaced =
        cli_with_vault_value(&home, &credential, NEW_VALUE, &["vault", "replace", &entry]);
    assert!(
        replaced.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&replaced.stderr)
    );
    let stdout = String::from_utf8_lossy(&replaced.stdout);
    let stderr = String::from_utf8_lossy(&replaced.stderr);
    assert_eq!(
        stdout.trim(),
        format!("Replaced the value of Vault entry {entry}."),
        "{stdout}"
    );
    assert!(
        !stdout.contains(NEW_VALUE) && !stderr.contains(NEW_VALUE),
        "no output prints the new value: {stdout}{stderr}"
    );
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = vault_row(&listed, &entry);
    assert!(
        !row.contains("needs attention"),
        "the replacement clears the marker: {row}"
    );
    assert!(!listed.contains(NEW_VALUE), "{listed}");

    // The next action carries the repaired value, and the record scrubs it.
    let sent = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "use the key"],
    );
    assert!(
        sent.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&sent.stderr)
    );
    let sent_stdout = String::from_utf8_lossy(&sent.stdout);
    let sent_stderr = String::from_utf8_lossy(&sent.stderr);
    assert!(
        sent_stdout.contains("The repaired key worked."),
        "{sent_stdout}"
    );
    assert!(
        !sent_stdout.contains(NEW_VALUE) && !sent_stderr.contains(NEW_VALUE),
        "no output prints the repaired value: {sent_stdout}{sent_stderr}"
    );
    let run_id = first_word(&field(&sent_stdout, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains(&format!("[redacted] {}", NEW_VALUE.len())),
        "the repaired value arrived and was redacted: {shown}"
    );
    assert!(!shown.contains(NEW_VALUE), "{shown}");
    assert!(!shown.contains(VAULT_VALUE), "{shown}");

    drop(server);
    provider_task.abort();
}

/// Returns the record's latest `neha.vault.used` event for one Vault entry.
///
/// The event's timestamp is what a listing's last-use column derives from, so
/// the test can assert the CLI shows the record's own fact. The store is opened
/// for reading only; the running Space keeps the home lock.
async fn recorded_vault_use(home: &Path, credential: &Path, entry: &str) -> neha::record::Event {
    let home = neha_space::Home::resolve(deployed_space_home(home, credential))
        .expect("the test Space home resolves");
    let store = neha_space::store::Store::open(&home)
        .await
        .expect("the record opens for reading");
    let page = store
        .events_from(neha::seq::Seq::ZERO, 10_000)
        .await
        .expect("the record reads");

    page.events
        .into_iter()
        .rev()
        .find(|event| {
            event.kind == neha::record::EventKind::VaultUsed
                && event.data["entry"].as_str() == Some(entry)
        })
        .unwrap_or_else(|| panic!("the record holds a Vault use for entry {entry}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cli_shows_a_vault_entry_never_used_then_its_last_use() {
    let (base, script, provider_task) = scripted_provider().await;
    // The Bot's one action reads the entry; the recorded output keeps only its
    // redaction.
    script.call(
        "shell",
        serde_json::json!({"command": "printf %s \"$SITE_API_KEY\""}),
    );
    script.say("The key was used.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");

    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));

    // A fresh entry was never used, and the row still shows its metadata.
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = vault_row(&listed, &entry);
    assert!(
        row.ends_with("never used"),
        "a fresh entry says it was never used: {row}"
    );
    assert!(!row.contains("last used"), "{row}");
    assert!(!listed.contains(VAULT_VALUE), "{listed}");

    // A Bot action carries the entry: the Space records the use, and the
    // listing names the record's instant and the Bot's current name.
    let sent = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "use the key"],
    );
    assert!(
        sent.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&sent.stderr)
    );
    let sent_stdout = String::from_utf8_lossy(&sent.stdout);
    assert!(sent_stdout.contains("The key was used."), "{sent_stdout}");
    assert!(
        !sent_stdout.contains(VAULT_VALUE),
        "a reply never carries the value: {sent_stdout}"
    );

    let recorded = recorded_vault_use(&home, &credential, &entry).await;
    assert_eq!(
        recorded.data["bot"].as_str(),
        Some(bot.as_str()),
        "the recorded use names the Bot"
    );
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = vault_row(&listed, &entry);
    assert_eq!(
        row,
        format!(
            "{entry}  Deploy key  secret  site-api-key  Use it for deploys  bots all  env \
             SITE_API_KEY  last used {} by Scout",
            recorded.at
        ),
        "the row names the recorded instant and the Bot's current name"
    );
    assert!(!listed.contains(VAULT_VALUE), "{listed}");

    // Reading the same record again shows the same use.
    let again = run(&home, &credential, &["vault", "list"]);
    assert_eq!(vault_row(&again, &entry), row);

    drop(server);
    provider_task.abort();
}

/// A Vault key body no command may print.
const KEY_BODY: &str =
    "-----BEGIN OPENSSH PRIVATE KEY-----\nsecret-body\n-----END OPENSSH PRIVATE KEY-----\n";

#[test]
fn the_cli_saves_a_structured_vault_entry_with_files_fields_and_bots() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));

    // Without a terminal and without --secret-file, a structured entry is
    // refused, and the refusal names the source it needs.
    let refused = cli(
        &home,
        &credential,
        &[
            "vault",
            "set",
            "prod-bastion",
            "--label",
            "Production bastion",
            "--hint",
            "Reach the production host",
            "--template",
            "ssh",
            "--field",
            "host=10.0.1.5",
            "--field",
            "username=ubuntu",
        ],
    );
    assert!(
        !refused.status.success(),
        "a structured secret needs a source"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("--secret-file"), "{stderr}");

    // The SSH template carries public fields from --field and its key from a
    // file; the entry is offered to one Bot.
    let key = directory.path().join("id_ed25519");
    std::fs::write(&key, KEY_BODY).unwrap();
    let key_argument = format!("private_key={}", key.display());
    let saved = run(
        &home,
        &credential,
        &[
            "vault",
            "set",
            "prod-bastion",
            "--label",
            "Production bastion",
            "--hint",
            "Reach the production host",
            "--template",
            "ssh",
            "--field",
            "host=10.0.1.5",
            "--field",
            "port=2222",
            "--field",
            "username=ubuntu",
            "--secret-file",
            &key_argument,
            "--bot",
            &bot,
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));
    assert!(saved.contains("(prod-bastion, ssh)"), "{saved}");
    assert!(
        !saved.contains("secret-body"),
        "the output never carries the secret: {saved}"
    );

    // The listing names the template, the name, the public values, the
    // delivery variables, the Bots, and the state; never the key.
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = vault_row(&listed, &entry);
    for shown in [
        "Production bastion",
        "ssh",
        "prod-bastion",
        "host=10.0.1.5",
        "port=2222",
        "username=ubuntu",
        "file_env PROD_BASTION_PRIVATE_KEY_FILE",
        "env PROD_BASTION_PASSPHRASE",
        &format!("bots {bot}"),
        "never used",
    ] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }
    assert!(!listed.contains("secret-body"), "{listed}");
    assert!(
        run(&home, &credential, &["vault", "requests"])
            .trim()
            .is_empty(),
        "saving an entry answers no request"
    );

    // A save that omits a field stores the schema's default, and --no-bots
    // records that no Bot may use the entry.
    let defaulted = run(
        &home,
        &credential,
        &[
            "vault",
            "set",
            "prod-bastion-default",
            "--label",
            "Production bastion with defaults",
            "--hint",
            "Reach the production host",
            "--template",
            "ssh",
            "--field",
            "host=10.0.1.6",
            "--field",
            "username=ubuntu",
            "--secret-file",
            &key_argument,
            "--no-bots",
        ],
    );
    let defaulted_entry = first_word(&field(&defaulted, "Saved Vault entry "));
    let row = vault_row(
        &run(&home, &credential, &["vault", "list"]),
        &defaulted_entry,
    );
    for shown in ["port=22", "bots none"] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }

    // A public field changes on its own; a secret field never becomes a public
    // one through --field.
    let edited = run(
        &home,
        &credential,
        &["vault", "edit", &entry, "--field", "port=2223"],
    );
    assert_eq!(
        edited.trim(),
        format!("Updated Vault entry {entry}."),
        "{edited}"
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("port=2223"), "{row}");
    assert!(!row.contains("port=2222"), "{row}");
    let refused = cli(
        &home,
        &credential,
        &["vault", "edit", &entry, "--field", "private_key=x"],
    );
    assert!(!refused.status.success(), "a secret is no public field");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("secret"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // A structured replacement names only the secret field it changes, and
    // prints neither value.
    let rotated = directory.path().join("id_ed25519_rotated");
    std::fs::write(&rotated, KEY_BODY.replace("secret-body", "rotated-body")).unwrap();
    let rotated_argument = format!("private_key={}", rotated.display());
    let replaced = run(
        &home,
        &credential,
        &[
            "vault",
            "replace",
            &entry,
            "--secret-file",
            &rotated_argument,
        ],
    );
    assert_eq!(
        replaced.trim(),
        format!("Replaced the value of Vault entry {entry}."),
        "{replaced}"
    );
    assert!(
        !replaced.contains("rotated-body") && !replaced.contains("secret-body"),
        "the output never carries a secret: {replaced}"
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("ssh"), "{row}");
    assert!(!row.contains("needs attention"), "{row}");
    let refused = cli(&home, &credential, &["vault", "replace", &entry]);
    assert!(
        !refused.status.success(),
        "a structured replacement needs a source"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("--secret-file"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // A custom template reads its schema from a local JSON file.
    let schema = directory.path().join("schema.json");
    std::fs::write(
        &schema,
        r#"{
            "type": "object",
            "fields": [
                {"key": "endpoint", "title": "Endpoint", "type": "string"},
                {"key": "token", "title": "Token", "type": "string", "x-secret": true}
            ],
            "required": ["endpoint", "token"]
        }"#,
    )
    .unwrap();
    let token = directory.path().join("token");
    std::fs::write(&token, "hook-token-6f1c\n").unwrap();
    let token_argument = format!("token={}", token.display());
    let saved = run(
        &home,
        &credential,
        &[
            "vault",
            "set",
            "webhook-endpoint",
            "--label",
            "Webhook",
            "--hint",
            "Post the report to it",
            "--template",
            "custom",
            "--schema-file",
            schema.to_str().unwrap(),
            "--field",
            "endpoint=https://example.test/hook",
            "--secret-file",
            &token_argument,
        ],
    );
    let custom_entry = first_word(&field(&saved, "Saved Vault entry "));
    assert!(saved.contains("(webhook-endpoint, custom)"), "{saved}");
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &custom_entry);
    for shown in [
        "custom",
        "endpoint=https://example.test/hook",
        "env WEBHOOK_ENDPOINT_TOKEN",
    ] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }
    assert!(!row.contains("hook-token-6f1c"), "{row}");

    drop(server);
}

/// A clear removes an optional field or secret; an unknown key, a secret named
/// as public, a required field, and one key named both ways are refused before
/// anything is sent.
#[test]
fn the_cli_clears_optional_vault_fields_and_secrets() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    let key = directory.path().join("id_ed25519");
    std::fs::write(&key, KEY_BODY).unwrap();
    let key_argument = format!("private_key={}", key.display());
    let passphrase = directory.path().join("passphrase");
    std::fs::write(&passphrase, "bastion-passphrase\n").unwrap();
    let passphrase_argument = format!("passphrase={}", passphrase.display());

    let saved = run(
        &home,
        &credential,
        &[
            "vault",
            "set",
            "prod-bastion",
            "--label",
            "Production bastion",
            "--hint",
            "Reach the production host",
            "--template",
            "ssh",
            "--field",
            "host=10.0.1.5",
            "--field",
            "port=2222",
            "--field",
            "username=ubuntu",
            "--secret-file",
            &key_argument,
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));

    // --clear-field removes one optional value and keeps the others.
    run(
        &home,
        &credential,
        &["vault", "edit", &entry, "--clear-field", "port"],
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(
        !row.contains("port="),
        "the cleared field is not listed: {row}"
    );
    assert!(row.contains("host=10.0.1.5"), "{row}");
    assert!(row.contains("username=ubuntu"), "{row}");

    // An unknown, a secret, and a required public field are refused, and a key
    // is never both set and cleared.
    for (arguments, expected) in [
        (vec!["--clear-field", "nope"], "no field"),
        (vec!["--clear-field", "private_key"], "secret"),
        (vec!["--clear-field", "host"], "required"),
        (
            vec!["--field", "port=2222", "--clear-field", "port"],
            "both --field and --clear-field",
        ),
    ] {
        let mut call = vec!["vault", "edit", entry.as_str()];
        call.extend(arguments);
        let refused = cli(&home, &credential, &call);
        assert!(!refused.status.success(), "an edit clear is refused");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains(expected), "expected {expected:?}: {stderr}");
    }

    // An unknown and a non-secret key are refused, and a secret is never both
    // set from a file and cleared.
    for (arguments, expected) in [
        (vec!["--clear-secret", "nope"], "no field"),
        (vec!["--clear-secret", "host"], "not secret"),
        (
            vec![
                "--secret-file",
                passphrase_argument.as_str(),
                "--clear-secret",
                "passphrase",
            ],
            "both --secret-file and --clear-secret",
        ),
    ] {
        let mut call = vec!["vault", "replace", entry.as_str()];
        call.extend(arguments);
        let refused = cli(&home, &credential, &call);
        assert!(!refused.status.success(), "a secret clear is refused");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains(expected), "expected {expected:?}: {stderr}");
    }

    // The SSH template requires no secret, so a required secret field is
    // refused against a custom entry's schema.
    let schema = directory.path().join("schema.json");
    std::fs::write(
        &schema,
        r#"{
            "type": "object",
            "fields": [
                {"key": "endpoint", "title": "Endpoint", "type": "string"},
                {"key": "token", "title": "Token", "type": "string", "x-secret": true}
            ],
            "required": ["endpoint", "token"]
        }"#,
    )
    .unwrap();
    let token = directory.path().join("token");
    std::fs::write(&token, "hook-token-6f1c\n").unwrap();
    let token_argument = format!("token={}", token.display());
    let saved = run(
        &home,
        &credential,
        &[
            "vault",
            "set",
            "webhook-endpoint",
            "--label",
            "Webhook",
            "--hint",
            "Post the report to it",
            "--template",
            "custom",
            "--schema-file",
            schema.to_str().unwrap(),
            "--field",
            "endpoint=https://example.test/hook",
            "--secret-file",
            &token_argument,
        ],
    );
    let custom_entry = first_word(&field(&saved, "Saved Vault entry "));
    let refused = cli(
        &home,
        &credential,
        &["vault", "replace", &custom_entry, "--clear-secret", "token"],
    );
    assert!(
        !refused.status.success(),
        "a required secret is not cleared"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("required"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // A `secret` template's one value is replaced, never cleared.
    let value = directory.path().join("value");
    std::fs::write(&value, "template-secret-3b7d\n").unwrap();
    let value_argument = format!("value={}", value.display());
    let saved = run(
        &home,
        &credential,
        &[
            "vault",
            "set",
            "templated-key",
            "--label",
            "Templated key",
            "--hint",
            "Use it for deploys",
            "--template",
            "secret",
            "--secret-file",
            &value_argument,
        ],
    );
    let templated = first_word(&field(&saved, "Saved Vault entry "));
    let refused = cli(
        &home,
        &credential,
        &["vault", "replace", &templated, "--clear-secret", "value"],
    );
    assert!(
        !refused.status.success(),
        "a single value has no secret field to clear"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("single value"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // A replacement clears one optional secret, sets one, or combines both.
    run(
        &home,
        &credential,
        &[
            "vault",
            "replace",
            &entry,
            "--secret-file",
            &passphrase_argument,
        ],
    );
    run(
        &home,
        &credential,
        &["vault", "replace", &entry, "--clear-secret", "passphrase"],
    );
    run(
        &home,
        &credential,
        &[
            "vault",
            "replace",
            &entry,
            "--secret-file",
            &passphrase_argument,
            "--clear-secret",
            "private_key",
        ],
    );

    // Clearing the last secret is the Space's refusal, and the CLI shows it.
    let refused = cli(
        &home,
        &credential,
        &["vault", "replace", &entry, "--clear-secret", "passphrase"],
    );
    assert!(!refused.status.success(), "the last secret is not cleared");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("secret"), "{stderr}");
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(!row.contains("needs attention"), "{row}");

    // A replacement restores the entry after the refusal.
    run(
        &home,
        &credential,
        &["vault", "replace", &entry, "--secret-file", &key_argument],
    );

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_vault_credential_request_is_answered_by_granting_an_entry() {
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "kind": "secret",
            "name": "deploy-key",
        }),
    );
    script.say("The deploy key is granted.");
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "Release key",
            "purpose": "Release the site",
            "kind": "secret",
            "name": "release-key",
        }),
    );
    script.say("The release key is granted for this run.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let scout = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");
    let created = run(&home, &credential, &["bot", "create", "Writer"]);
    let writer = first_word(&field(&created, "Created Bot "));

    // The entry is granted to Writer alone, so the grant's effect is visible.
    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "deploy-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
            "--bot",
            &writer,
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains(&format!("bots {writer}")), "{row}");
    assert!(
        !row.contains(&scout),
        "Scout is not granted the entry: {row}"
    );

    // The Bot asks for the same name: the User answers with the entry they
    // already hold, and the Run continues.
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "deploy the site"],
    );
    assert!(sent.contains("Deploy key"), "{sent}");
    let (run_id, request) = waiting_credential(&sent);
    let submitted = run(
        &home,
        &credential,
        &[
            "vault",
            "submit",
            &request,
            "--grant-entry",
            &entry,
            "--persistent",
        ],
    );
    assert!(
        submitted.contains(&format!(
            "Granted Vault entry {entry} for request {request}"
        )),
        "{submitted}"
    );
    assert!(
        submitted.contains(&format!("run {run_id} continues")),
        "{submitted}"
    );
    wait_for_run_status(&home, &credential, &run_id, "succeeded");
    assert!(
        run(&home, &credential, &["chat", "read", &chat]).contains("The deploy key is granted."),
        "the Run continues after the grant"
    );
    assert!(
        run(&home, &credential, &["vault", "requests"])
            .trim()
            .is_empty(),
        "an answered request is gone"
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(
        row.contains(&writer) && row.contains(&scout),
        "a persistent grant adds Scout to the entry: {row}"
    );

    // A one-off grant answers the request without changing who may use the
    // entry.
    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "release-key",
            "--label",
            "Release key",
            "--hint",
            "Use it for releases",
            "--bot",
            &writer,
        ],
    );
    let release = first_word(&field(&saved, "Saved Vault entry "));
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "release the site"],
    );
    let (run_id, request) = waiting_credential(&sent);
    let submitted = run(
        &home,
        &credential,
        &[
            "vault",
            "submit",
            &request,
            "--grant-entry",
            &release,
            "--ephemeral",
        ],
    );
    assert!(
        submitted.contains(&format!(
            "Granted Vault entry {release} for request {request}"
        )),
        "{submitted}"
    );
    wait_for_run_status(&home, &credential, &run_id, "succeeded");
    assert!(
        run(&home, &credential, &["chat", "read", &chat])
            .contains("The release key is granted for this run."),
        "the Run continues after the one-off grant"
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &release);
    assert!(row.contains(&writer), "{row}");
    assert!(
        !row.contains(&scout),
        "a one-off grant leaves the entry alone: {row}"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_one_off_vault_credential_ends_with_its_run() {
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "One-off key",
            "purpose": "Sign the build once",
            "kind": "secret",
            "name": "one-off-key",
        }),
    );
    script.say("The one-off key is gone.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");

    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "sign the build"],
    );
    let (run_id, request) = waiting_credential(&sent);
    let submitted = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &["vault", "submit", &request, "--ephemeral"],
    );
    let entry = first_word(&field(&submitted, "Saved one-off Vault entry "));
    assert!(!entry.is_empty(), "{submitted}");
    assert!(
        submitted.contains(&format!("it ends with run {run_id}")),
        "{submitted}"
    );
    assert!(!submitted.contains(VAULT_VALUE), "{submitted}");
    wait_for_run_status(&home, &credential, &run_id, "succeeded");
    assert!(
        run(&home, &credential, &["chat", "read", &chat]).contains("The one-off key is gone."),
        "the Run continues with the one-off credential"
    );
    assert!(
        run(&home, &credential, &["vault", "list"])
            .trim()
            .is_empty(),
        "a one-off entry never joins the listed Vault"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_declines_a_waiting_vault_credential_request_and_the_run_continues() {
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "kind": "secret",
            "name": "site-api-key",
        }),
    );
    script.say("The user declined the deploy key.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");

    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "deploy the site"],
    );
    let (run_id, request) = waiting_credential(&sent);
    let declined = run(&home, &credential, &["vault", "decline", &request]);
    assert_eq!(
        declined.trim(),
        format!("Declined credential request {request}; run {run_id} continues without it."),
        "{declined}"
    );
    wait_for_run_status(&home, &credential, &run_id, "succeeded");
    assert!(
        run(&home, &credential, &["chat", "read", &chat])
            .contains("The user declined the deploy key."),
        "a declined request leaves the Run running"
    );
    assert!(
        run(&home, &credential, &["vault", "requests"])
            .trim()
            .is_empty(),
        "a declined request is gone"
    );
    assert!(
        run(&home, &credential, &["vault", "list"])
            .trim()
            .is_empty(),
        "a declined request saves no entry"
    );

    drop(server);
    provider_task.abort();
}

/// The `vault_list` answer one fake Space gives, holding one waiting request.
///
/// A request written before templates existed names neither a template nor a
/// schema; a structured one names its template and the values its card starts
/// with.
fn fake_vault_list(
    request: neha::id::Id,
    run: neha::id::Id,
    chat: neha::id::Id,
    bot: neha::id::Id,
    template: Option<&str>,
    defaults: Option<serde_json::Value>,
) -> serde_json::Value {
    serde_json::json!({
        "entries": [],
        "requests": [{
            "request": request,
            "run": run,
            "chat": chat,
            "bot": bot,
            "kind": "secret",
            "name": "site-api-key",
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "replace": null,
            "template": template,
            "schema": null,
            "defaults": defaults,
            "granted_entry": null,
            "saved": false,
            "declined": false,
            "expired": null,
            "expires_at": null,
            "seq": null,
        }],
    })
}

/// The `vault_submit` answer one fake Space gives.
fn fake_vault_saved(
    request: neha::id::Id,
    entry: neha::id::Id,
    run: neha::id::Id,
) -> serde_json::Value {
    serde_json::json!({
        "request": request,
        "entry": entry,
        "run": run,
        "user": neha::id::Id::new(),
        "granted": false,
        "ephemeral": false,
    })
}

/// A legacy answer that is saved for good uses the old single-value command,
/// so a Space from before schemas still understands it.
#[tokio::test(flavor = "multi_thread")]
async fn a_legacy_vault_submit_uses_its_old_command_and_consumes_a_secret_file() {
    use neha::surface::CommandCall;

    let request = neha::id::Id::new();
    let entry = neha::id::Id::new();
    let run = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::VaultList { .. } => Ok(fake_vault_list(request, run, chat, bot, None, None)),
        CommandCall::VaultSubmit { .. } => Ok(fake_vault_saved(request, entry, run)),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let file = directory.path().join("value");
    std::fs::write(&file, "file-secret-4f2c\n").unwrap();
    let argument = format!("value={}", file.display());
    let request_id = request.to_string();
    let output = cli_with_vault_value(
        &home,
        &credential,
        "environment-secret-9a11",
        &["vault", "submit", &request_id, "--secret-file", &argument],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!("Saved Vault entry {entry} for request {request}")),
        "{stdout}"
    );

    // The file's bytes are the answer: the environment's different value is
    // never sent, and the scope-free old command is the one a permanent save
    // uses.
    let commands = commands.lock().unwrap();
    let values = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::VaultSubmit { value, .. } => Some(value.as_str().to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(values, ["file-secret-4f2c".to_owned()], "{commands:?}");
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, CommandCall::VaultSubmitScoped(..))),
        "a permanent single-value save stays on the old command: {commands:?}"
    );
    drop(commands);
    space.abort();
}

/// A one-off schema-shaped answer uses the scoped command, whose one-off
/// marker an older Space refuses instead of ignoring.
#[tokio::test(flavor = "multi_thread")]
async fn a_one_off_structured_vault_answer_uses_the_scoped_command() {
    use neha::surface::CommandCall;

    let request = neha::id::Id::new();
    let entry = neha::id::Id::new();
    let run = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::VaultList { .. } => Ok(fake_vault_list(
            request,
            run,
            chat,
            bot,
            Some("ssh"),
            Some(serde_json::json!({"host": "10.0.1.5", "username": "ubuntu"})),
        )),
        CommandCall::VaultSubmitScoped(..) => Ok(serde_json::json!({
            "request": request,
            "entry": entry,
            "run": run,
            "user": neha::id::Id::new(),
            "granted": false,
            "ephemeral": true,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let key = directory.path().join("id_ed25519");
    std::fs::write(
        &key,
        "-----BEGIN OPENSSH PRIVATE KEY-----\nsecret-body\n-----END OPENSSH PRIVATE KEY-----\n",
    )
    .unwrap();
    let argument = format!("private_key={}", key.display());
    let request_id = request.to_string();
    let output = cli(
        &home,
        &credential,
        &[
            "vault",
            "submit",
            &request_id,
            "--secret-file",
            &argument,
            "--ephemeral",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&format!(
            "Saved one-off Vault entry {entry} for request {request}"
        )),
        "{stdout}"
    );

    let commands = commands.lock().unwrap();
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, CommandCall::VaultSubmit { .. })),
        "a one-off save never uses the old command: {commands:?}"
    );
    let scoped = commands
        .iter()
        .find_map(|command| match command {
            CommandCall::VaultSubmitScoped(submission) => Some(submission),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the scoped command is sent: {commands:?}"));
    assert!(scoped.ephemeral, "the one-off marker reaches the Space");
    assert!(
        scoped.value.is_none(),
        "a schema-shaped answer names fields"
    );
    assert_eq!(
        scoped.values,
        Some(BTreeMap::from([
            ("host".to_owned(), serde_json::json!("10.0.1.5")),
            ("port".to_owned(), serde_json::json!(22)),
            ("username".to_owned(), serde_json::json!("ubuntu")),
        ])),
        "the card's values and the schema's default reach the Space"
    );
    assert_eq!(
        scoped.secrets.as_ref().unwrap()["private_key"].as_str(),
        "-----BEGIN OPENSSH PRIVATE KEY-----\nsecret-body\n-----END OPENSSH PRIVATE KEY-----\n",
        "the file's bytes are the secret field"
    );
    drop(commands);
    space.abort();
}

/// The card's own defaults win over the schema's, and an explicit `--field`
/// wins over both, so an answer carries the values the User saw.
#[tokio::test(flavor = "multi_thread")]
async fn a_vault_answer_merges_card_and_command_values() {
    use neha::surface::CommandCall;

    let request = neha::id::Id::new();
    let entry = neha::id::Id::new();
    let run = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::VaultList { .. } => Ok(fake_vault_list(
            request,
            run,
            chat,
            bot,
            Some("ssh"),
            Some(serde_json::json!({
                "host": "10.0.1.5",
                "port": 2200,
                "username": "ubuntu",
            })),
        )),
        CommandCall::VaultSubmitScoped(..) => Ok(serde_json::json!({
            "request": request,
            "entry": entry,
            "run": run,
            "user": neha::id::Id::new(),
            "granted": false,
            "ephemeral": true,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let key = directory.path().join("id_ed25519");
    std::fs::write(&key, KEY_BODY).unwrap();
    let argument = format!("private_key={}", key.display());
    let request_id = request.to_string();

    // Without --field the card's port is the answer.
    let output = cli(
        &home,
        &credential,
        &[
            "vault",
            "submit",
            &request_id,
            "--secret-file",
            &argument,
            "--ephemeral",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // With --field the command's port replaces both.
    let output = cli(
        &home,
        &credential,
        &[
            "vault",
            "submit",
            &request_id,
            "--secret-file",
            &argument,
            "--field",
            "port=2222",
            "--ephemeral",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let commands = commands.lock().unwrap();
    let ports = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::VaultSubmitScoped(submission) => submission
                .values
                .as_ref()
                .and_then(|values| values.get("port").cloned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        ports,
        [serde_json::json!(2200), serde_json::json!(2222),],
        "the card's default is used, and --field wins: {commands:?}"
    );
    drop(commands);
    space.abort();
}

/// A grant reuses an entry the User already holds, and its one-off flag keeps
/// the grant to the Run without turning it into a one-off save.
#[tokio::test(flavor = "multi_thread")]
async fn a_vault_grant_uses_the_scoped_command_and_keeps_its_grant_scope() {
    use neha::surface::CommandCall;

    let request = neha::id::Id::new();
    let entry = neha::id::Id::new();
    let run = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::VaultList { .. } => Ok(fake_vault_list(request, run, chat, bot, None, None)),
        CommandCall::VaultSubmitScoped(..) => Ok(serde_json::json!({
            "request": request,
            "entry": entry,
            "run": run,
            "user": neha::id::Id::new(),
            "granted": true,
            "ephemeral": false,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let request_id = request.to_string();
    let entry_id = entry.to_string();
    let output = cli(
        &home,
        &credential,
        &[
            "vault",
            "submit",
            &request_id,
            "--grant-entry",
            &entry_id,
            "--ephemeral",
        ],
    );
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(&format!(
            "Granted Vault entry {entry} for request {request}"
        )),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );

    let commands = commands.lock().unwrap();
    let scoped = commands
        .iter()
        .find_map(|command| match command {
            CommandCall::VaultSubmitScoped(submission) => Some(submission),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the scoped command is sent: {commands:?}"));
    let grant = scoped.grant.expect("the grant names its entry");
    assert_eq!(grant.entry, entry);
    assert!(!grant.persistent, "a one-off grant lasts for the Run");
    assert!(!scoped.ephemeral, "a grant saves no one-off entry");
    assert!(scoped.value.is_none() && scoped.secrets.is_none());
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, CommandCall::VaultSubmit { .. })),
        "a grant never uses the single-value command: {commands:?}"
    );
    drop(commands);
    space.abort();
}

/// Contradictory options are refused before anything is sent, and a legacy
/// request refuses a field it cannot take.
#[tokio::test(flavor = "multi_thread")]
async fn a_vault_answer_refuses_contradictory_options() {
    use neha::surface::CommandCall;

    let request = neha::id::Id::new();
    let entry = neha::id::Id::new();
    let run = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::VaultList { .. } => Ok(fake_vault_list(request, run, chat, bot, None, None)),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let file = directory.path().join("value");
    std::fs::write(&file, "file-secret-4f2c\n").unwrap();
    let request_id = request.to_string();
    let entry_id = entry.to_string();
    let file_argument = format!("value={}", file.display());
    let key_argument = format!("private_key={}", file.display());

    // A grant answers with an entry the User holds; a value would be ignored.
    let refused = cli(
        &home,
        &credential,
        &[
            "vault",
            "submit",
            &request_id,
            "--grant-entry",
            &entry_id,
            "--secret-file",
            &file_argument,
        ],
    );
    assert!(!refused.status.success(), "a grant takes no value");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("takes no"), "{stderr}");

    // A legacy request has no public field to fill.
    let refused = cli(
        &home,
        &credential,
        &["vault", "submit", &request_id, "--field", "host=x"],
    );
    assert!(!refused.status.success(), "a legacy request has no field");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no public field"), "{stderr}");

    // A legacy request names `value`, not a schema field.
    let refused = cli(
        &home,
        &credential,
        &[
            "vault",
            "submit",
            &request_id,
            "--secret-file",
            &key_argument,
        ],
    );
    assert!(!refused.status.success(), "a legacy request names value");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("value="), "{stderr}");

    // A refused answer sends no submit command at all.
    let commands = commands.lock().unwrap();
    assert!(
        commands
            .iter()
            .all(|command| matches!(command, CommandCall::VaultList { .. })),
        "a refused answer sends only the listing: {commands:?}"
    );
    drop(commands);
    space.abort();
}

/// An older Space refuses the scoped command outright, so a one-off or granted
/// answer fails instead of saving the wrong thing.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_space_refuses_a_scoped_vault_answer() {
    use neha::surface::CommandCall;

    let request = neha::id::Id::new();
    let run = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::VaultList { .. } => Ok(fake_vault_list(request, run, chat, bot, None, None)),
        // A Space from before schemas does not know the command.
        CommandCall::VaultSubmitScoped(..) => Err((
            neha::error::ErrorCode::InvalidArgument,
            "unknown command: vault_submit_scoped".to_owned(),
        )),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let request_id = request.to_string();
    let output = cli_with_vault_value(
        &home,
        &credential,
        "environment-secret-9a11",
        &["vault", "submit", &request_id, "--ephemeral"],
    );
    assert!(
        !output.status.success(),
        "an older Space refuses the one-off answer:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown command"), "{stderr}");
    assert!(stderr.contains("vault_submit_scoped"), "{stderr}");

    // The CLI sent the scoped command, so the refusal is explicit: it never
    // fell back to a command the old Space would accept and misread.
    let commands = commands.lock().unwrap();
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, CommandCall::VaultSubmitScoped(..))),
        "the one-off answer is scoped: {commands:?}"
    );
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, CommandCall::VaultSubmit { .. })),
        "no fallback to the single-value command: {commands:?}"
    );
    drop(commands);
    space.abort();
}

// The screen's control paths on the terminal: releasing a screen a User holds,
// and answering a Bot's takeover request. These tests serve a fake Space over
// the command socket, so they need no worker or desktop.

/// What a fake Space answers one command with.
type FakeAnswer = Result<serde_json::Value, (neha::error::ErrorCode, String)>;

/// Starts a fake Space that serves the CLI's command socket from `answer`.
///
/// Returns its origin, the commands it received in order, and its task.
fn fake_space(
    answer: impl Fn(neha::surface::CommandCall) -> FakeAnswer + Send + Sync + 'static,
) -> (
    String,
    Arc<Mutex<Vec<neha::surface::CommandCall>>>,
    tokio::task::JoinHandle<()>,
) {
    use futures_util::{SinkExt as _, StreamExt as _};
    use neha::surface::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
    use tokio_tungstenite::tungstenite::Message;

    let answer = Arc::new(answer);
    let commands = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&commands);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let answer = Arc::clone(&answer);
            let recorded = Arc::clone(&recorded);
            tokio::spawn(async move {
                let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(message)) = socket.next().await {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let Ok(frame) = serde_json::from_str::<ClientFrame>(&text) else {
                        continue;
                    };
                    match frame {
                        ClientFrame::Hello { .. } => {
                            let greeting = ServerFrame::Hello {
                                version: PROTOCOL_VERSION,
                                capabilities: Vec::new(),
                                release: None,
                            };
                            let text = serde_json::to_string(&greeting).unwrap();
                            let _ = socket.send(Message::Text(text.into())).await;
                        }
                        ClientFrame::Command { id, command } => {
                            recorded.lock().unwrap().push(command.clone());
                            let reply = match answer(command) {
                                Ok(result) => ServerFrame::Confirmed { id, result },
                                Err((code, message)) => ServerFrame::Error {
                                    id: Some(id),
                                    code,
                                    message,
                                },
                            };
                            let text = serde_json::to_string(&reply).unwrap();
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        ClientFrame::Subscribe { .. } => {}
                    }
                }
            });
        }
    });

    (format!("http://{address}"), commands, task)
}

/// Writes the credential that points the CLI at one fake Space.
fn fake_credential(directory: &Path, url: &str) -> PathBuf {
    let path = directory.join("credential.json");
    let credential = serde_json::json!({
        "version": 1,
        "kind": "host",
        "url": url,
        "token": "token",
        "account": {
            "id": neha::id::Id::new(),
            "display_name": "Ada",
            "is_operator": false,
        },
        "space_id": "space-1",
        "spaces": [{
            "id": "space-1",
            "address": "default",
            "name": "Ada",
            "url": url,
            "role": "member",
        }],
    });
    std::fs::write(&path, serde_json::to_vec(&credential).unwrap()).unwrap();

    path
}

/// A run view a fake Space serves while the run stands aside.
fn waiting_run_view(
    run: neha::id::Id,
    bot: neha::id::Id,
    waiting: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "id": run,
        "chat": neha::id::Id::new(),
        "bot": bot,
        "acting": neha::id::Id::new(),
        "command": neha::id::Id::new(),
        "origin": "user",
        "quiet": false,
        "message": neha::id::Id::new(),
        "delivered": false,
        "seq": "0",
        "status": "waiting",
        "reply": null,
        "usage": null,
        "usage_seq": "0",
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
        "waiting": waiting,
    })
}

/// A finished run view with its reply Message.
fn finished_run_view(run: neha::id::Id, reply: neha::id::Id) -> serde_json::Value {
    serde_json::json!({
        "id": run,
        "chat": neha::id::Id::new(),
        "bot": neha::id::Id::new(),
        "acting": neha::id::Id::new(),
        "command": neha::id::Id::new(),
        "origin": "user",
        "quiet": false,
        "message": neha::id::Id::new(),
        "delivered": false,
        "seq": "0",
        "status": "succeeded",
        "reply": reply,
        "usage": null,
        "usage_seq": "0",
        "error": null,
        "approval": null,
        "vault_request": null,
        "question": null,
        "cwd": null,
        "once_grant": null,
        "steps": [],
        "actions": [],
        "plan": [],
        "waiting": null,
    })
}

/// A Message a fake Space returns from a Chat or Conversation read.
fn message_view(message: neha::id::Id, text: &str) -> serde_json::Value {
    serde_json::json!({
        "id": message,
        "chat": neha::id::Id::new(),
        "author": {"kind": "bot", "id": neha::id::Id::new()},
        "acting": null,
        "text": text,
        "file": null,
        "at": "2026-12-11T00:00:00.000000Z",
        "seq": "0",
        "run": null,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_no_wait_send_prints_its_targets_and_skips_the_run() {
    use neha::surface::CommandCall;

    let target_run = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => Ok(serde_json::json!({
            "message": neha::id::Id::new(),
            "sender": neha::id::Id::new(),
            "targets": [{"kind": "queued", "bot": bot, "run": target_run, "position": 2}],
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--no-wait",
            "--chat",
            &chat.to_string(),
            "hello",
        ],
    );
    assert!(output.contains("queued (position 2)"), "{output}");
    assert!(output.contains(&format!("run {target_run}")), "{output}");
    assert!(output.contains(&format!("bot {bot}")), "{output}");
    let commands = commands.lock().unwrap();
    assert_eq!(
        commands.len(),
        1,
        "a no-wait send polls no Run: {commands:?}"
    );
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_replays_a_pre_receipt_result() {
    use neha::surface::CommandCall;

    let target_run = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => {
            Ok(serde_json::json!({"run": target_run, "status": "succeeded"}))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat.to_string(), "hello"],
    );
    assert!(
        output.contains(&format!("run {target_run} (succeeded)")),
        "{output}"
    );
    let commands = commands.lock().unwrap();
    assert_eq!(
        commands.len(),
        1,
        "the legacy result is terminal: {commands:?}"
    );
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_receipt_is_refused() {
    use neha::surface::CommandCall;

    let payloads = [
        serde_json::json!({
            "message": neha::id::Id::new(),
            "sender": neha::id::Id::new(),
            "targets": [{"kind": "bogus"}],
        }),
        serde_json::json!({"run": neha::id::Id::new(), "status": 17}),
        serde_json::json!({"runs": [null], "status": "bogus"}),
        serde_json::json!({
            "message": neha::id::Id::new(),
            "sender": neha::id::Id::new(),
        }),
    ];
    for payload in payloads {
        let (url, _commands, space) = fake_space({
            let payload = payload.clone();
            move |command| match command {
                CommandCall::MessageSend(_) => Ok(payload.clone()),
                other => Err((
                    neha::error::ErrorCode::InvalidArgument,
                    format!("the fake Space did not expect {other:?}"),
                )),
            }
        });
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("home");
        let credential = fake_credential(directory.path(), &url);
        let output = cli(
            &home,
            &credential,
            &[
                "chat",
                "send",
                "--chat",
                &neha::id::Id::new().to_string(),
                "hello",
            ],
        );
        assert!(
            !output.status.success(),
            "a malformed result must fail ({payload}): {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Message result") || stderr.contains("legacy"),
            "{payload}: {stderr}"
        );
        space.abort();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_send_follows_every_resumed_target() {
    use neha::surface::CommandCall;

    let first = neha::id::Id::new();
    let second = neha::id::Id::new();
    let first_reply = neha::id::Id::new();
    let second_reply = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => Ok(serde_json::json!({
            "message": neha::id::Id::new(),
            "sender": neha::id::Id::new(),
            "targets": [
                {"kind": "answered", "bot": bot, "run": first, "question": neha::id::Id::new()},
                {"kind": "answered", "bot": bot, "run": second, "question": neha::id::Id::new()},
            ],
        })),
        CommandCall::RunShow { run } => {
            let reply = if run == first {
                first_reply
            } else if run == second {
                second_reply
            } else {
                return Err((
                    neha::error::ErrorCode::InvalidArgument,
                    "the fake Space follows an unknown Run".to_owned(),
                ));
            };
            Ok(finished_run_view(run, reply))
        }
        CommandCall::ChatRead { .. } | CommandCall::ConversationRead { .. } => {
            Ok(serde_json::json!([
                message_view(first_reply, "first done"),
                message_view(second_reply, "second done"),
            ]))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat.to_string(), "answer"],
    );
    assert!(output.contains("first done"), "{output}");
    assert!(output.contains("second done"), "{output}");
    let commands = commands.lock().unwrap();
    let followed = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::RunShow { run } => Some(*run),
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(
        followed,
        [first, second].into_iter().collect(),
        "both resumed targets are followed: {commands:?}"
    );
    space.abort();
}

// A terminal answers a Bot's takeover request: the Card's sentence, then
// `n`, which the CLI sends as a declined decision, and the run continues.
#[tokio::test(flavor = "multi_thread")]
async fn a_takeover_request_is_answered_not_now_on_a_terminal() {
    use neha::surface::CommandCall;
    use std::sync::atomic::{AtomicBool, Ordering};

    if !tty_available() {
        eprintln!("skipping the takeover terminal test: script(1) is not available");
        return;
    }
    let run = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let reply = neha::id::Id::new();
    let request = neha::id::Id::new();
    let answered = Arc::new(AtomicBool::new(false));
    let (url, commands, space) = fake_space({
        let answered = Arc::clone(&answered);
        move |command| match command {
            CommandCall::MessageSend(_) => Ok(serde_json::json!({
                "message": neha::id::Id::new(),
                "sender": neha::id::Id::new(),
                "targets": [{"kind": "steered", "bot": bot, "run": run}],
            })),
            CommandCall::RunShow { .. } => {
                if answered.load(Ordering::SeqCst) {
                    Ok(finished_run_view(run, reply))
                } else {
                    Ok(waiting_run_view(
                        run,
                        bot,
                        serde_json::json!({
                            "reason": "takeover",
                            "text": "Sign in to the bank, then tell me.",
                            "request": request,
                        }),
                    ))
                }
            }
            CommandCall::TakeoverDecide {
                run: asked,
                request: answered_request,
                take_control,
            } => {
                assert_eq!(asked, run);
                assert_eq!(answered_request, request);
                assert!(!take_control, "the terminal only answers Not now");
                answered.store(true, Ordering::SeqCst);
                Ok(
                    serde_json::json!({"run": run, "user": neha::id::Id::new(), "status": "declined"}),
                )
            }
            CommandCall::ChatRead { .. } => Ok(serde_json::json!([message_view(
                reply,
                "The Bot signed in another way."
            )])),
            other => Err((
                neha::error::ErrorCode::InvalidArgument,
                format!("the fake Space did not expect {other:?}"),
            )),
        }
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let mut tty = TtyCli::spawn(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat.to_string(), "sign in"],
    );

    let sentence = tty.expect_containing("Sign in to the bank");
    assert!(
        sentence.contains("The Bot asks you to take control:"),
        "{sentence}"
    );
    tty.answer("n");
    let (ok, output) = tty.finish();
    assert!(ok, "the answered send must finish:\n{output}");
    assert!(
        output.contains("Take control in the web app, or type `n` for Not now:"),
        "{output}"
    );
    assert!(
        output.contains("The Bot signed in another way."),
        "{output}"
    );
    assert!(output.contains("(succeeded)"), "{output}");
    let commands = commands.lock().unwrap();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::TakeoverDecide {
                take_control: false,
                ..
            }
        )),
        "the terminal sends a declined takeover: {commands:?}"
    );
    assert!(
        !commands.iter().any(|command| matches!(
            command,
            CommandCall::TakeoverDecide {
                take_control: true,
                ..
            }
        )),
        "the terminal never takes control: {commands:?}"
    );
    space.abort();
}

// A run waiting for a User to give its screen back keeps following: the
// terminal says so and prints the reply when the run ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_waiting_for_control_keeps_following() {
    use neha::surface::CommandCall;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let run = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let reply = neha::id::Id::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let (url, commands, space) = fake_space({
        let polls = Arc::clone(&polls);
        move |command| match command {
            CommandCall::MessageSend(_) => Ok(serde_json::json!({
                "message": neha::id::Id::new(),
                "sender": neha::id::Id::new(),
                "targets": [{"kind": "steered", "bot": bot, "run": run}],
            })),
            CommandCall::RunShow { .. } => {
                if polls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok(waiting_run_view(
                        run,
                        bot,
                        serde_json::json!({"reason": "control"}),
                    ))
                } else {
                    Ok(finished_run_view(run, reply))
                }
            }
            CommandCall::ChatRead { .. } => Ok(serde_json::json!([message_view(
                reply,
                "The Bot continued after the User finished."
            ),])),
            other => Err((
                neha::error::ErrorCode::InvalidArgument,
                format!("the fake Space did not expect {other:?}"),
            )),
        }
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat.to_string(), "look again"],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "a wait for control is no failure:\nstdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("The User is using the Bot's screen"),
        "{stdout}"
    );
    // A terminal that cannot answer the wait still tells the User how to end
    // it from another one, naming the Bot whose screen it is.
    assert!(
        stdout.contains(&format!("neha computer control release {bot}")),
        "{stdout}"
    );
    assert!(
        stdout.contains("The Bot continued after the User finished."),
        "{stdout}"
    );
    let commands = commands.lock().unwrap();
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, CommandCall::ApprovalDecide { .. })),
        "a wait for control asks no approval: {commands:?}"
    );
    space.abort();
}

// `neha computer control release` sends one command and prints its answer.
#[tokio::test(flavor = "multi_thread")]
async fn computer_control_release_prints_the_space_answer() {
    use neha::surface::CommandCall;

    let bot = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ControlRelease { bot: asked } => Ok(serde_json::json!({
            "user": neha::id::Id::new(),
            "bot": asked,
            "computer": neha::id::Id::new(),
            "action": "released",
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = cli(
        &home,
        &credential,
        &["computer", "control", "release", &bot.to_string()],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout.trim(), format!("Released the screen of Bot {bot}."));
    let commands = commands.lock().unwrap();
    assert_eq!(
        commands.as_slice(),
        [CommandCall::ControlRelease { bot }],
        "the command names the Bot whose screen is released"
    );
    space.abort();
}

// A release the Space answers with a withdrawal says the request was
// withdrawn, not that a screen was given back.
#[tokio::test(flavor = "multi_thread")]
async fn computer_control_release_prints_a_withdrawn_takeover() {
    use neha::surface::CommandCall;

    let bot = neha::id::Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::ControlRelease { bot: asked } => Ok(serde_json::json!({
            "user": neha::id::Id::new(),
            "bot": asked,
            "computer": neha::id::Id::new(),
            "action": "withdrawn",
            "session": null,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = cli(
        &home,
        &credential,
        &["computer", "control", "release", &bot.to_string()],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout.trim(),
        format!("Withdrew the takeover request for Bot {bot}.")
    );
    space.abort();
}

// A Space that controls no screen for the Bot refuses the release, and the
// terminal prints the refusal.
#[tokio::test(flavor = "multi_thread")]
async fn computer_control_release_prints_the_refusal() {
    let bot = neha::id::Id::new();
    let (url, _commands, space) = fake_space(|_| {
        Err((
            neha::error::ErrorCode::Conflict,
            "you are not controlling this screen".to_owned(),
        ))
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = cli(
        &home,
        &credential,
        &["computer", "control", "release", &bot.to_string()],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("you are not controlling this screen"),
        "{stderr}"
    );
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn run_inspection_list_prints_the_space_answer() {
    use neha::surface::{CommandCall, RunList};

    let run_id = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::RunList(_) => Ok(serde_json::json!({
            "runs": [{
                "run": run_id,
                "chat": chat,
                "bot": bot,
                "message": neha::id::Id::new(),
                "origin": "standing_work",
                "status": "succeeded",
                "started_at": "2026-12-07T08:09:10Z",
                "duration_ms": 340,
                "action_count": 2,
                "has_reasoning": false,
                "has_details": true,
                "total_tokens": 12,
                "error": null,
            }],
            "next_cursor": null,
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = run(
        &home,
        &credential,
        &["run", "list", "--group", &chat.to_string(), "--limit", "2"],
    );
    assert!(
        output.contains(&format!("{run_id}  succeeded  standing_work")),
        "{output}"
    );
    assert!(output.contains("340ms  2 calls  12 tokens"), "{output}");
    let commands = commands.lock().unwrap();
    assert_eq!(
        commands.as_slice(),
        [CommandCall::RunList(RunList {
            bot: None,
            chat: Some(chat),
            thread: None,
            before_seq: None,
            limit: Some(2),
        })],
    );
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn run_inspection_show_json_merges_pages_and_loads_details() {
    use neha::surface::{CommandCall, RunItemDetail, RunItemTarget, TraceDirection};

    let run_id = neha::id::Id::new();
    let first_action = neha::id::Id::new();
    let second_action = neha::id::Id::new();
    let subagent = neha::id::Id::new();
    let header = serde_json::json!({
        "run": run_id,
        "chat": neha::id::Id::new(),
        "bot": neha::id::Id::new(),
        "message": neha::id::Id::new(),
        "origin": "user",
        "status": "succeeded",
        "duration_ms": 1_200,
        "action_count": 2,
        "has_reasoning": false,
        "has_details": true,
        "total_tokens": 9,
        "error": null,
    });
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::RunTrace(trace) if trace.step_cursor.is_none() => Ok(serde_json::json!({
            "run": header,
            "cwd": "/tmp/work",
            "steps": [{
                "step": 1,
                "omitted_actions": 0,
                "usage": null,
                "reasoning": null,
                "actions": [{
                    "action": first_action,
                    "tool": "shell",
                    "status": "succeeded",
                    "summary": "pwd",
                    "arguments": {
                        "text": "{\"command\":\"pwd\"}",
                        "inlined": true,
                        "bytes": 17,
                    },
                    "output": {"text": "/tmp\n", "inlined": true, "bytes": 5},
                    "error": null,
                    "truncated": false,
                    "omitted_bytes": 0,
                }],
            }],
            "has_earlier": false,
            "has_later": true,
            "subagents": [{
                "run": subagent,
                "chat": neha::id::Id::new(),
                "bot": neha::id::Id::new(),
                "message": neha::id::Id::new(),
                "origin": "user",
                "status": "succeeded",
                "action_count": 0,
                "has_reasoning": false,
                "has_details": false,
                "total_tokens": 0,
            }],
        })),
        CommandCall::RunTrace(trace) if trace.step_cursor == Some(2) => Ok(serde_json::json!({
            "run": header,
            "cwd": "/tmp/work",
            "steps": [{
                "step": 2,
                "omitted_actions": 0,
                "usage": null,
                "reasoning": null,
                "actions": [{
                    "action": second_action,
                    "tool": "shell",
                    "status": "succeeded",
                    "summary": "printf done",
                    "arguments": {"text": null, "inlined": false, "bytes": 28},
                    "output": {"text": null, "inlined": false, "bytes": 4},
                    "error": null,
                    "truncated": false,
                    "omitted_bytes": 0,
                }],
            }],
            "has_earlier": true,
            "has_later": false,
            "subagents": [],
        })),
        CommandCall::RunItemDetail(RunItemDetail {
            run,
            target: RunItemTarget::Action { action },
        }) if run == run_id && action == second_action => Ok(serde_json::json!({
            "run": run_id,
            "action": {
                "action": second_action,
                "tool": "shell",
                "arguments": {"command": "printf done"},
                "output": "done",
                "truncated": false,
                "omitted_bytes": 0,
            },
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = run(
        &home,
        &credential,
        &["run", "show", &run_id.to_string(), "--raw", "--json"],
    );
    let answer: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(answer.as_object().unwrap().len(), 3, "{output}");
    assert_eq!(answer["run"]["run"], run_id.to_string());
    assert_eq!(answer["steps"].as_array().unwrap().len(), 2, "{output}");
    assert_eq!(answer["subagents"][0]["run"], subagent.to_string());
    let action = &answer["steps"][1]["actions"][0];
    assert_eq!(action["arguments"]["text"], "{\"command\":\"printf done\"}");
    assert_eq!(action["arguments"]["inlined"], true);
    assert_eq!(action["output"]["text"], "done");
    assert_eq!(action["output"]["inlined"], true);

    let commands = commands.lock().unwrap();
    let traces = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::RunTrace(trace) => Some(trace),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(traces.len(), 2, "{commands:?}");
    assert_eq!(traces[0].step_cursor, None);
    assert_eq!(traces[1].step_cursor, Some(2));
    for trace in traces {
        assert_eq!(trace.run, run_id);
        assert_eq!(trace.direction, Some(TraceDirection::Forward));
        assert_eq!(trace.limit, Some(30));
        assert!(trace.include_internal, "--raw includes internal actions");
    }
    assert!(commands.iter().any(|command| matches!(
        command,
        CommandCall::RunItemDetail(RunItemDetail {
            target: RunItemTarget::Action { action },
            ..
        }) if *action == second_action
    )));
    space.abort();
}
